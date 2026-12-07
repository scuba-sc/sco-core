// Synthetic removal receiver with the real host registry and owner release.
#include "sco/host.h"
#include "sco/runtime.h"
#include "scosdk/game/entities_lifecycle.hpp"
#include "../src/game/services/entity_lifecycle.h"
#include <cstdio>
#include <map>

namespace life = sco::game::services::entity_lifecycle;
namespace {
unsigned failed = 0;
#define CHECK(x) do { if (!(x)) { ++failed; std::printf("FAIL line %d: %s\n", __LINE__, #x); } } while (0)
struct Spawn { const void* owner; uint64_t generation = 0; };
std::map<uint64_t, Spawn> ledger;
std::map<uint64_t, life::Removal> removals;
life::Receipts receipts;
life::Presence presence = life::Presence::Waiting;
sco_result capacity = SCO_OK;
unsigned admitted = 0;

auto Find(sco_plugin* self, uint64_t id) {
    auto e = ledger.find(id);
    return e != ledger.end() && e->second.owner == self ? e : ledger.end();
}
life::Presence Probe(uint64_t) { return presence; }
sco_result Observe(sco_plugin* self, uint64_t id, sc_entity_lifecycle_observation* out) {
    const auto e = Find(self, id);
    if (e == ledger.end()) return SCO_NOT_FOUND;
    return receipts.Observe(self, id, e->second.generation, Probe, out);
}
sco_result Request(sco_plugin* self, uint64_t id, uint64_t generation) {
    const auto e = Find(self, id);
    return receipts.Request(self, id, generation, e == ledger.end() ? 0 : e->second.generation,
        [e](uint64_t, uint64_t token) {
            if (capacity != SCO_OK) return capacity;
            ++admitted;
            removals.emplace(token, life::Removal::InProgress);
            ledger.erase(e);
            return SCO_OK;
        });
}
sco_result Status(sco_plugin* self, uint64_t id, uint64_t generation, sc_entity_lifecycle_observation* out) {
    const auto e = Find(self, id);
    return receipts.Status(self, id, generation, e == ledger.end() ? 0 : e->second.generation,
        Probe, [](uint64_t token) { return removals.at(token); }, out);
}
sco_result Release(sco_plugin* self, uint64_t id, uint64_t generation) {
    return receipts.Release(self, id, generation);
}
void ReleaseOwner(const void* owner) { receipts.DropOwner(owner); }

void TestNativeAdmission() {
    const life::NativeIdentity unstreamed{1, 0}, original{1, 42}, replacement{1, 82};
    bool full = false;
    unsigned reservations = 0, attempts = 0;
    uint64_t submitted = 0;
    const auto begin = [&](life::NativeIdentity spawned, life::NativeIdentity current) {
        return life::BeginTrackedRemoval(spawned, current,
            [&] {
                if (full) return false;
                ++reservations;
                return true;
            },
            [&](uint64_t handle) {
                CHECK(reservations == attempts + 1);
                ++attempts;
                submitted = handle;
            });
    };
    CHECK(life::NativePresence(unstreamed, unstreamed) == life::Presence::Waiting);
    CHECK(begin(unstreamed, unstreamed) == SCO_UNAVAILABLE);
    // The former ID later resolves positively, but to a different entity.
    CHECK(life::NativePresence(unstreamed, replacement) == life::Presence::Unavailable);
    CHECK(begin(unstreamed, replacement) == SCO_UNAVAILABLE);
    CHECK(begin(original, replacement) == SCO_UNAVAILABLE);
    CHECK(begin(original, {2, original.handle}) == SCO_UNAVAILABLE); // another entity system
    CHECK(attempts == 0 && reservations == 0);
    full = true;
    CHECK(begin(original, original) == SCO_TOO_MANY && attempts == 0);
    full = false;
    CHECK(life::NativePresence(original, original) == life::Presence::Streamed);
    CHECK(begin(original, original) == SCO_OK);
    // Stop can immediately discard follow-up work; no tick was needed to submit the attempt.
    CHECK(attempts == 1 && submitted == original.handle);
}
}

int main() {
    using sco::Result;
    TestNativeAdmission();
    sco::SetGameThread();
    const auto* api = sco::host::BuildApi({"synthetic-entities-lifecycle"});
    auto* owner = sco::host::NewPlugin("owner");
    auto* other = sco::host::NewPlugin("other");
    CHECK(api && owner && other);
    if (!api || !owner || !other) return 1;
    CHECK(sco::AddReleaseHook(ReleaseOwner) == Result::Ok);
    sc_entities_lifecycle_v1 table{sizeof(table), Observe, Request, Status, Release};
    CHECK(sco::host::ProvideGameService(SC_ENTITIES_LIFECYCLE_NAME, SC_ENTITIES_LIFECYCLE_VERSION_1_0, &table) == Result::Ok);
    sco::sdk::game::EntitiesLifecycle client, foreign;
    CHECK(client.Open(api, owner) == SCO_OK && foreign.Open(api, other) == SCO_OK);

    struct Extended { sc_entity_lifecycle_observation obs; uint64_t tail; } out{{sizeof(out), 99, 88, 77}, 55};
    ledger.emplace(1, Spawn{owner});
    CHECK(foreign.ObserveOwned(1, out.obs) == SCO_NOT_FOUND && out.obs.generation == 77);
    const uint32_t shortSize = static_cast<uint32_t>(offsetof(sc_entities_lifecycle_v1, observe_owned) + sizeof(table.observe_owned) - 1);
    table.size = shortSize;
    CHECK(client.ObserveOwned(1, out.obs) == SCO_UNAVAILABLE && out.obs.state == 99);
    table.size = sizeof(table);
    out.obs.size = sizeof(out.obs) - 1;
    CHECK(client.ObserveOwned(1, out.obs) == SCO_BAD_ARG && out.obs.generation == 77);
    out.obs.size = sizeof(out);
    CHECK(client.ObserveOwned(1, out.obs) == SCO_OK && out.obs.state == SC_ENTITY_LIFECYCLE_PENDING &&
          out.obs.entity_id == 1 && out.obs.size == sizeof(out) && out.obs.generation != 0 && out.tail == 55);
    const uint64_t first = out.obs.generation;
    CHECK(client.ObserveOwned(1, out.obs) == SCO_OK && out.obs.generation == first);
    CHECK(foreign.Status(1, first, out.obs) == SCO_NOT_FOUND);
    CHECK(foreign.RequestRemove(1, first) == SCO_NOT_FOUND);
    CHECK(foreign.ReleaseReceipt(1, first) == SCO_NOT_FOUND);
    CHECK(client.Status(2, first, out.obs) == SCO_NOT_FOUND);
    CHECK(client.Status(1, 0, out.obs) == SCO_BAD_ARG);

    presence = life::Presence::Unavailable;
    CHECK(client.Status(1, first, out.obs) == SCO_OK && out.obs.state == SC_ENTITY_LIFECYCLE_UNKNOWN);
    presence = life::Presence::Waiting;
    CHECK(client.Status(1, first, out.obs) == SCO_OK && out.obs.state == SC_ENTITY_LIFECYCLE_PENDING);
    presence = life::Presence::Streamed;
    CHECK(client.Status(1, first, out.obs) == SCO_OK && out.obs.state == SC_ENTITY_LIFECYCLE_STREAMED);
    presence = life::Presence::Waiting;
    CHECK(client.Status(1, first, out.obs) == SCO_OK && out.obs.state == SC_ENTITY_LIFECYCLE_UNKNOWN);
    capacity = SCO_TOO_MANY;
    CHECK(client.RequestRemove(1, first) == SCO_TOO_MANY && ledger.count(1) == 1 && !admitted);
    capacity = SCO_OK;
    CHECK(client.RequestRemove(1, first) == SCO_OK && !ledger.count(1));
    CHECK(client.RequestRemove(1, first) == SCO_OK && admitted == 1);
    CHECK(client.Status(1, first, out.obs) == SCO_OK && out.obs.state == SC_ENTITY_LIFECYCLE_RETIRED);
    removals.at(first) = life::Removal::Confirmed;
    CHECK(client.Status(1, first, out.obs) == SCO_OK && out.obs.state == SC_ENTITY_LIFECYCLE_CONFIRMED);

    ledger.emplace(1, Spawn{owner}); // same engine ID, new ownership generation
    CHECK(client.ObserveOwned(1, out.obs) == SCO_OK && out.obs.generation != first);
    const uint64_t second = out.obs.generation;
    CHECK(client.RequestRemove(1, first) == SCO_OK && admitted == 1 && ledger.count(1));
    CHECK(client.ReleaseReceipt(1, first) == SCO_OK);
    CHECK(client.RequestRemove(1, first) == SCO_NOT_FOUND);
    CHECK(client.ReleaseReceipt(1, second) == SCO_OK && ledger.count(1));
    CHECK(client.ObserveOwned(1, out.obs) == SCO_OK && out.obs.generation != second);
    const uint64_t third = out.obs.generation;
    CHECK(client.RequestRemove(1, third) == SCO_OK);
    removals.at(third) = life::Removal::Unproven;
    CHECK(client.Status(1, third, out.obs) == SCO_OK && out.obs.state == SC_ENTITY_LIFECYCLE_UNKNOWN);
    CHECK(client.RequestRemove(1, third) == SCO_OK && admitted == 2);

    for (uint64_t id = 2; id <= SC_ENTITY_LIFECYCLE_MAX_PER_OWNER; ++id) {
        ledger.emplace(id, Spawn{owner});
        CHECK(client.ObserveOwned(id, out.obs) == SCO_OK);
    }
    CHECK(client.ObserveOwned(2, out.obs) == SCO_OK);
    const uint64_t detached = out.obs.generation;
    CHECK(client.RequestRemove(2, detached) == SCO_OK);
    ledger.emplace(1000, Spawn{owner});
    CHECK(client.ObserveOwned(1000, out.obs) == SCO_TOO_MANY && out.obs.generation == detached);
    CHECK(client.ReleaseReceipt(2, detached) == SCO_OK && removals.at(detached) == life::Removal::InProgress);
    CHECK(client.ObserveOwned(1000, out.obs) == SCO_OK);
    const uint64_t afterUnload = out.obs.generation;
    CHECK(client.RequestRemove(1000, afterUnload) == SCO_OK);
    CHECK(sco::Release(owner) == Result::Ok);
    CHECK(client.Status(1000, afterUnload, out.obs) == SCO_NOT_FOUND);
    CHECK(removals.at(afterUnload) == life::Removal::InProgress);
    removals.at(afterUnload) = life::Removal::Confirmed; // provider, not the plugin, finishes the work

    ledger.emplace(1000, Spawn{other});
    receipts.Clear(); // pack restarts; do not recycle old generations
    CHECK(foreign.ObserveOwned(1000, out.obs) == SCO_OK && out.obs.generation > afterUnload && out.tail == 55);
    CHECK(foreign.RequestRemove(1000, afterUnload) == SCO_NOT_FOUND);
    CHECK(sco::Release(other) == Result::Ok);
    sco::RemoveReleaseHook(ReleaseOwner);
    sco::host::WithdrawGameService(SC_ENTITIES_LIFECYCLE_NAME);
    std::printf("entity lifecycle: %u failures (synthetic host, no game)\n", failed);
    return failed ? 1 : 0;
}
