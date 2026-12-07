// SPDX-License-Identifier: GPL-3.0-only
#include "sco/local_endpoint.h"
#include "sco/host.h"
#include "sco/net/udp.h"
#include "api/internal.h"
#include "api/owned_publication.h"
#include <array>
#include "retained_static.h"
#include <cstring>
#include <mutex>
#include <new>

namespace sco::local_endpoint {
namespace {

struct Datagram {
    uint8_t data[SCO_LOCAL_ENDPOINT_MAX_DATAGRAM];
    uint32_t bytes;
};

struct Queue {
    std::array<Datagram, SCO_LOCAL_ENDPOINT_QUEUE_DEPTH> items;
    uint32_t head = 0;
    uint32_t count = 0;

    bool Full() const { return count == items.size(); }
    Datagram& Front() { return items[head]; }
    Datagram& Tail() { return items[(head + count) % items.size()]; }
    void Pop() { head = (head + 1) % SCO_LOCAL_ENDPOINT_QUEUE_DEPTH; --count; }
};

struct Endpoint {
    std::unique_ptr<net::udp::Socket> socket;
    net::Endpoint peer;
    uint64_t id = 0;
    uint64_t rxDropped = 0;
    uint64_t txDropped = 0;
    Queue rx, tx;

    sco_local_endpoint_receipt Receipt(bool closed) const {
        return {sizeof(sco_local_endpoint_receipt), closed ? SCO_LOCAL_ENDPOINT_CLOSED : SCO_LOCAL_ENDPOINT_OPEN,
                closed ? 0u : rx.count, closed ? 0u : tx.count,
                rxDropped + (closed ? rx.count : 0u), txDropped + (closed ? tx.count : 0u)};
    }

    void Pump(Datagram& scratch) {
        while (tx.count) {
            const auto& pkt = tx.Front();
            if (!socket->Send(peer, pkt.data, pkt.bytes)) ++txDropped;
            tx.Pop();
        }
        for (uint32_t i = 0; i < SCO_LOCAL_ENDPOINT_QUEUE_DEPTH; ++i) {
            const bool full = rx.Full();
            auto& pkt = full ? scratch : rx.Tail();
            net::Endpoint from;
            size_t bytes;
            if (!socket->ReceiveOnce(&from, pkt.data, sizeof(pkt.data), &bytes)) break;
            if (full || from != peer || bytes == 0 || bytes > sizeof(pkt.data)) {
                ++rxDropped;
            } else {
                pkt.bytes = static_cast<uint32_t>(bytes);
                ++rx.count;
            }
        }
    }
};

struct Slot {
    const void* owner = nullptr;
    uint32_t port = 0;
    std::unique_ptr<Endpoint> endpoint;
};

// Only host-owned state under the mutex. Release hooks run outside the runtime's
// locks; checking Released under our lock closes the registration/release race.
std::mutex g_lock;
// Process-retained DLL shutdown must not run Winsock cleanup under loader lock.
auto& g_slots = detail::Held<std::array<Slot, kMaxSlots>, __LINE__>();
uint64_t g_nextId = 1;
bool g_published = false;
bool g_accepting = false;

Slot* FindSlot(const void* owner) {
    for (auto& slot : g_slots) if (slot.owner == owner) return &slot;
    return nullptr;
}

bool ValidPort(uint32_t port) { return port > 0 && port <= UINT16_MAX; }

bool Admitted(const detail::RuntimeLease& lease) {
    return lease && !lease.startup() && !detail::RuntimeStopping();
}

// Run only on host-owned memory. In particular, ABI buffers are copied outside
// this function: a bad plugin pointer may fault without stranding a host lock.
template<class F>
sco_result WithOwner(sco_plugin* self, F&& fn) {
    const detail::RuntimeLease lease;
    if (!Admitted(lease)) return SCO_UNAVAILABLE;
    if (!host::PluginId(self)) return SCO_BAD_ARG;
    const std::lock_guard hold(g_lock);
    if (!g_accepting) return SCO_UNAVAILABLE;
    if (detail::Released(self)) return SCO_BAD_ARG;
    return fn(FindSlot(self));
}

template<class F>
sco_result WithEndpoint(sco_plugin* self, uint64_t id, F&& fn) {
    return WithOwner(self, [&](Slot* slot) {
        if (!slot || !slot->endpoint || slot->endpoint->id != id) return SCO_NOT_FOUND;
        return fn(*slot);
    });
}

sco_result Attach(sco_plugin* self, const sco_local_endpoint_target* target, uint64_t* out) {
    if (!out) return SCO_BAD_ARG;
    *out = 0;
    if (!target || target->size < sizeof(*target)) return SCO_BAD_ARG;
    const uint32_t port = target->port;
    if (!ValidPort(port)) return SCO_BAD_ARG;
    uint64_t id = 0;
    const auto result = WithOwner(self, [&](Slot* slot) {
        if (!slot || slot->endpoint || slot->port != port) return SCO_UNAVAILABLE;
        if (g_nextId == 0) return SCO_TOO_MANY; // never reuse a handle, even across starts
        try {
            // Default-init: unused packet bytes need not be zeroed.
            std::unique_ptr<Endpoint> endpoint(new Endpoint);
            endpoint->socket = net::udp::Socket::Open(0, true, nullptr);
            if (endpoint->socket && endpoint->socket->Port() == port) {
                // A selected port can still be free. Keep it occupied only while
                // choosing a distinct ephemeral port, rather than sending to self.
                [[maybe_unused]] const auto collision = std::move(endpoint->socket);
                endpoint->socket = net::udp::Socket::Open(0, true, nullptr);
            }
            if (!endpoint->socket) return SCO_FAILED;
            endpoint->peer.family = net::Endpoint::kIpv4;
            endpoint->peer.addr[0] = 127;
            endpoint->peer.addr[3] = 1;
            endpoint->peer.port = static_cast<uint16_t>(slot->port);
            endpoint->id = id = g_nextId++;
            slot->endpoint = std::move(endpoint);
        } catch (const std::bad_alloc&) {
            return SCO_TOO_MANY;
        }
        return SCO_OK;
    });
    if (result == SCO_OK) *out = id;
    return result;
}

sco_result Send(sco_plugin* self, uint64_t id, const void* data, uint32_t bytes) {
    if (!data || !bytes || bytes > SCO_LOCAL_ENDPOINT_MAX_DATAGRAM) return SCO_BAD_ARG;
    Datagram copy;
    std::memcpy(copy.data, data, bytes);
    return WithEndpoint(self, id, [&](Slot& slot) {
        auto& q = slot.endpoint->tx;
        if (q.Full()) return SCO_TOO_MANY;
        auto& pkt = q.Tail();
        std::memcpy(pkt.data, copy.data, bytes);
        pkt.bytes = bytes;
        ++q.count;
        return SCO_OK;
    });
}

sco_result Receive(sco_plugin* self, uint64_t id, void* out, uint32_t* io) {
    if (!io) return SCO_BAD_ARG;
    const uint32_t capacity = *io;
    if (!out && capacity) return SCO_BAD_ARG;
    Datagram copy;
    const auto result = WithEndpoint(self, id, [&](Slot& slot) {
        auto& q = slot.endpoint->rx;
        if (!q.count) return SCO_NOT_FOUND;
        const auto& pkt = q.Front();
        copy.bytes = pkt.bytes;
        if (capacity < copy.bytes) return SCO_TOO_MANY;
        std::memcpy(copy.data, pkt.data, copy.bytes);
        q.Pop();
        return SCO_OK;
    });
    if (result == SCO_OK || result == SCO_TOO_MANY) *io = copy.bytes;
    if (result == SCO_OK) std::memcpy(out, copy.data, copy.bytes);
    return result;
}

sco_result ReadReceipt(sco_plugin* self, uint64_t id, sco_local_endpoint_receipt* out, bool close) {
    if (!out || out->size < sizeof(*out)) return SCO_BAD_ARG;
    sco_local_endpoint_receipt receipt;
    const auto result = WithEndpoint(self, id, [&](Slot& slot) {
        receipt = slot.endpoint->Receipt(close);
        if (close) slot = {}; // discard the queues and close the socket before reporting
        return SCO_OK;
    });
    if (result == SCO_OK) *out = receipt;
    return result;
}

sco_result Poll(sco_plugin* self, uint64_t id, sco_local_endpoint_receipt* out) {
    return ReadReceipt(self, id, out, false);
}

sco_result Close(sco_plugin* self, uint64_t id, sco_local_endpoint_receipt* out) {
    return ReadReceipt(self, id, out, true);
}

const sco_local_endpoint_v1 kTable{sizeof(sco_local_endpoint_v1), 0, Attach, Send, Receive, Poll, Close};

void OnRelease(const void* owner) {
    const std::lock_guard hold(g_lock);
    if (auto* slot = FindSlot(owner)) *slot = {};
}

Result StartImpl(const detail::StartupPublish* cap) {
    const std::lock_guard hold(g_lock);
    if (g_published) return Result::BadArg;
    auto result = detail::AddReleaseHookOwned(cap, OnRelease);
    if (result != Result::Ok) return result;
    result = detail::PublishHostOwned(cap, SCO_LOCAL_ENDPOINT_NAME, SCO_LOCAL_ENDPOINT_VERSION_1_0, &kTable);
    if (result != Result::Ok) {
        (void)detail::RemoveReleaseHookOwned(cap, OnRelease);
        return result;
    }
    g_published = g_accepting = true;
    return Result::Ok;
}

void CloseLocked() {
    g_accepting = false;
    for (auto& slot : g_slots) slot = {};
}

}  // namespace

Result Start() {
    const detail::RuntimeLease lease;
    if (!lease || lease.owned()) return Result::Unavailable;
    return StartImpl(nullptr);
}

namespace owned {
Result Start(const detail::StartupPublish& cap) { return StartImpl(&cap); }
}

// The app's process-retained stop may revoke a resource whose entire lifetime
// is serialized here. It must not withdraw the table or retire plugin code.
void CloseAdmission() {
    const std::lock_guard hold(g_lock);
    CloseLocked();
}

void Stop() {
    const detail::RuntimeLease lease;
    if (!lease || lease.owned()) return;
    const std::lock_guard hold(g_lock);
    if (!g_published) return;
    CloseLocked();
    (void)host::WithdrawHostService(SCO_LOCAL_ENDPOINT_NAME);
    (void)RemoveReleaseHook(OnRelease);
    g_published = false;
}

void Tick() {
    const detail::RuntimeLease lease;
    if (!Admitted(lease)) return;
    const std::lock_guard hold(g_lock);
    if (!g_accepting) return;
    Datagram scratch;
    for (auto& slot : g_slots) {
        if (!slot.owner) continue;
        if (detail::Released(slot.owner)) slot = {};
        else if (slot.endpoint) slot.endpoint->Pump(scratch);
    }
}

Result Grant(sco_plugin* self, uint32_t port) {
    if (!ValidPort(port)) return Result::BadArg;
    return static_cast<Result>(WithOwner(self, [&](Slot* existing) {
        if (existing) return SCO_BAD_ARG;
        auto* slot = FindSlot(nullptr);
        if (!slot) return SCO_TOO_MANY;
        slot->owner = self;
        slot->port = port;
        return SCO_OK;
    }));
}

Result Revoke(sco_plugin* self) {
    return static_cast<Result>(WithOwner(self, [](Slot* slot) {
        if (!slot) return SCO_NOT_FOUND;
        *slot = {};
        return SCO_OK;
    }));
}

}  // namespace sco::local_endpoint
