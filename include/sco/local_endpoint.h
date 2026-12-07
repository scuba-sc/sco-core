// SPDX-License-Identifier: GPL-3.0-only
#pragma once
// Host composition only. Plugins use the C table in sco_local_endpoint.h.
#include "sco/runtime.h"
#include "sco_local_endpoint.h"

namespace sco::local_endpoint {

inline constexpr size_t kMaxSlots = 16; // pending grants and live endpoints combined

// Publishes the optional service. No sockets are opened by Start. The host
// kit serializes lifecycle calls; it calls Tick once per host tick.
Result Start();
void Tick();
void Stop();

// Grant one attach to the exact selected UDP port on 127.0.0.1, for one live
// plugin load. The host, not a plugin or peer, decides when to grant. A load
// can hold at most one pending grant or open endpoint. BadArg if the owner or
// port is invalid, or it already has a slot; TooMany if all slots are used.
Result Grant(sco_plugin* self, uint32_t port);

// Remove the owner's grant or close its active transport and discard data.
// NotFound if the live owner has no slot. Release does the same automatically.
Result Revoke(sco_plugin* self);

}  // namespace sco::local_endpoint
