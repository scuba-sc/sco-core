#pragma once
// Portable receipt logic shared by the game pack and the synthetic host. The
// caller supplies the generation from its existing ledger, never from raw IDs.
#include <sc_entities_lifecycle.h>
#include <array>
#include <limits>

namespace sco::game::services::entity_lifecycle {

enum class Presence { Waiting, Streamed, Unavailable };
enum class Removal { InProgress, Confirmed, Unproven };

struct NativeIdentity {
    uintptr_t system = 0;
    uint64_t handle = 0;

    bool Matches(const NativeIdentity& live) const {
        return system && handle && system == live.system && handle == live.handle;
    }
};

inline Presence NativePresence(const NativeIdentity& spawned, const NativeIdentity& live) {
    if (spawned.Matches(live)) return Presence::Streamed;
    if (spawned.system && spawned.system == live.system && !spawned.handle && !live.handle)
        return Presence::Waiting;
    return Presence::Unavailable;
}

// No late binding from a raw ID. Reserve the follow-up before making the
// first attempt synchronously; callers may never get another tick.
template<class Reserve, class Submit>
sco_result BeginTrackedRemoval(const NativeIdentity& spawned, const NativeIdentity& live,
                               Reserve reserve, Submit submit) {
    if (!spawned.Matches(live)) return SCO_UNAVAILABLE;
    if (!reserve()) return SCO_TOO_MANY;
    submit(spawned.handle);
    return SCO_OK;
}

class Receipts {
    struct Receipt {
        const void* owner = nullptr;
        uint64_t id = 0;
        uint64_t generation = 0;
        bool sawStream = false;
        bool accepted = false;
        Removal removal = Removal::InProgress;
    };
public:
    template<class Probe>
    sco_result Observe(const void* owner, uint64_t id, uint64_t& ownedGeneration,
                       Probe probe, sc_entity_lifecycle_observation* out) {
        if (!out || out->size < sizeof(*out) || !owner || !id) return SCO_BAD_ARG;
        auto* r = Find(owner, id, ownedGeneration);
        if (!r) {
            Receipt* free = nullptr;
            unsigned count = 0;
            for (auto& slot : slots_) {
                if (!slot.owner && !free) free = &slot;
                if (slot.owner == owner) ++count;
            }
            if (!free || count >= SC_ENTITY_LIFECYCLE_MAX_PER_OWNER ||
                next_ == std::numeric_limits<uint64_t>::max()) return SCO_TOO_MANY;
            ownedGeneration = next_++;
            *free = {owner, id, ownedGeneration, false, false};
            r = free;
        }
        Copy(*r, LiveState(*r, probe(id)), out);
        return SCO_OK;
    }

    template<class Queue>
    sco_result Request(const void* owner, uint64_t id, uint64_t generation, uint64_t ownedGeneration, Queue queue) {
        if (!owner || !id || !generation) return SCO_BAD_ARG;
        auto* r = Find(owner, id, generation);
        if (!r) return SCO_NOT_FOUND;
        if (r->accepted) return SCO_OK;
        if (ownedGeneration != generation) return SCO_NOT_FOUND;
        const auto result = queue(id, generation);
        if (result == SCO_OK) r->accepted = true;
        return result;
    }

    template<class Probe, class Outcome>
    sco_result Status(const void* owner, uint64_t id, uint64_t generation, uint64_t ownedGeneration,
                      Probe probe, Outcome outcome, sc_entity_lifecycle_observation* out) {
        if (!out || out->size < sizeof(*out) || !owner || !id || !generation) return SCO_BAD_ARG;
        auto* r = Find(owner, id, generation);
        if (!r) return SCO_NOT_FOUND;
        sc_entity_lifecycle_state state = SC_ENTITY_LIFECYCLE_UNKNOWN;
        if (r->accepted) {
            if (r->removal == Removal::InProgress) r->removal = outcome(generation);
            switch (r->removal) {
                case Removal::InProgress: state = SC_ENTITY_LIFECYCLE_RETIRED; break;
                case Removal::Confirmed: state = SC_ENTITY_LIFECYCLE_CONFIRMED; break;
                case Removal::Unproven: break;
            }
        } else if (ownedGeneration == generation) {
            state = LiveState(*r, probe(id));
        }
        Copy(*r, state, out);
        return SCO_OK;
    }

    sco_result Release(const void* owner, uint64_t id, uint64_t generation) {
        if (!owner || !id || !generation) return SCO_BAD_ARG;
        auto* r = Find(owner, id, generation);
        if (!r) return SCO_NOT_FOUND;
        *r = {};
        return SCO_OK;
    }

    void DropOwner(const void* owner) {
        for (auto& r : slots_) if (r.owner == owner) r = {};
    }

    // Do not recycle generation numbers across service restarts.
    void Clear() { slots_.fill({}); }

private:
    Receipt* Find(const void* owner, uint64_t id, uint64_t generation) {
        if (generation) for (auto& r : slots_)
            if (r.generation == generation && r.owner == owner && r.id == id) return &r;
        return nullptr;
    }

    static sc_entity_lifecycle_state LiveState(Receipt& r, Presence p) {
        if (p == Presence::Streamed) {
            r.sawStream = true;
            return SC_ENTITY_LIFECYCLE_STREAMED;
        }
        if (p == Presence::Waiting && !r.sawStream) return SC_ENTITY_LIFECYCLE_PENDING;
        return SC_ENTITY_LIFECYCLE_UNKNOWN;
    }

    static void Copy(const Receipt& r, sc_entity_lifecycle_state state, sc_entity_lifecycle_observation* out) {
        out->state = state;
        out->entity_id = r.id;
        out->generation = r.generation;
    }

    std::array<Receipt, SC_ENTITY_LIFECYCLE_MAX_RECEIPTS> slots_{};
    uint64_t next_ = 1;
};

} // namespace sco::game::services::entity_lifecycle
