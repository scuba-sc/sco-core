// SPDX-License-Identifier: GPL-3.0-only
// The optional sco.local_endpoint host service for C++ plugins. Handles are
// explicit: Close returns the terminal receipt; owner release also closes.
#ifndef SCOSDK_LOCAL_ENDPOINT_HPP
#define SCOSDK_LOCAL_ENDPOINT_HPP

#include "service.hpp"
#include "sco_local_endpoint.h"
#include <span>

namespace sco::sdk {

class LocalEndpoint {
public:
    sco_result Open(const sco_api* api, sco_plugin* self) noexcept {
        self_ = self;
        return service_.Query(api, SCO_LOCAL_ENDPOINT_NAME, SCO_LOCAL_ENDPOINT_VERSION_1_0);
    }
    sco_result Open(const Plugin& plugin) noexcept { return Open(plugin.Api(), plugin.Self()); }

    sco_result Attach(uint32_t port, uint64_t& endpoint) const noexcept {
        endpoint = 0;
        if (!detail::CanCall(service_.Get(), &sco_local_endpoint_v1::attach)) return SCO_UNAVAILABLE;
        const sco_local_endpoint_target target{sizeof(target), port};
        return service_->attach(self_, &target, &endpoint);
    }
    sco_result Send(uint64_t endpoint, std::span<const std::byte> data) const noexcept {
        if (data.size() > SCO_LOCAL_ENDPOINT_MAX_DATAGRAM) return SCO_BAD_ARG;
        if (!detail::CanCall(service_.Get(), &sco_local_endpoint_v1::send)) return SCO_UNAVAILABLE;
        return service_->send(self_, endpoint, data.data(), static_cast<uint32_t>(data.size()));
    }
    sco_result Receive(uint64_t endpoint, std::span<std::byte> out, uint32_t& bytes) const noexcept {
        if (!detail::CanCall(service_.Get(), &sco_local_endpoint_v1::receive)) return SCO_UNAVAILABLE;
        constexpr size_t max = SCO_LOCAL_ENDPOINT_MAX_DATAGRAM;
        auto used = static_cast<uint32_t>(out.size() > max ? max : out.size());
        const auto result = service_->receive(self_, endpoint, out.data(), &used);
        if (result == SCO_OK || result == SCO_TOO_MANY) bytes = used;
        return result;
    }
    sco_result Poll(uint64_t endpoint, sco_local_endpoint_receipt& out) const noexcept {
        if (!detail::CanCall(service_.Get(), &sco_local_endpoint_v1::poll)) return SCO_UNAVAILABLE;
        sco_local_endpoint_receipt receipt{sizeof(receipt), 0, 0, 0, 0, 0};
        const auto result = service_->poll(self_, endpoint, &receipt);
        if (result == SCO_OK) out = receipt;
        return result;
    }
    sco_result Close(uint64_t endpoint, sco_local_endpoint_receipt& out) const noexcept {
        if (!detail::CanCall(service_.Get(), &sco_local_endpoint_v1::close)) return SCO_UNAVAILABLE;
        sco_local_endpoint_receipt receipt{sizeof(receipt), 0, 0, 0, 0, 0};
        const auto result = service_->close(self_, endpoint, &receipt);
        if (result == SCO_OK) out = receipt;
        return result;
    }

private:
    ServiceRef<sco_local_endpoint_v1> service_;
    sco_plugin* self_ = nullptr;
};

}  // namespace sco::sdk
#endif  // SCOSDK_LOCAL_ENDPOINT_HPP
