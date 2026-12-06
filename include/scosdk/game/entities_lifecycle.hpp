// GPL-3.0-only. Owner-scoped entity lifecycle receipts.
#ifndef SCOSDK_GAME_ENTITIES_LIFECYCLE_HPP
#define SCOSDK_GAME_ENTITIES_LIFECYCLE_HPP
#include "../plugin.hpp"
#include "sc_entities_lifecycle.h"

namespace sco::sdk::game {
class EntitiesLifecycle {
public:
    sco_result Open(const Plugin& p) noexcept { return Open(p.Api(), p.Self()); }
    sco_result Open(const sco_api* api, sco_plugin* self) noexcept {
        table_ = nullptr;
        self_ = self;
        if (!api || !self) return SCO_BAD_ARG;
        if (!Covers(api->size, offsetof(sco_api, query_service)) || !api->query_service) return SCO_UNAVAILABLE;
        const void* raw = nullptr;
        const auto r = api->query_service(SC_ENTITIES_LIFECYCLE_NAME, SC_ENTITIES_LIFECYCLE_VERSION_1_0, &raw);
        if (r != SCO_OK) return r;
        if (!raw || *static_cast<const uint32_t*>(raw) < sizeof(uint32_t)) return SCO_UNAVAILABLE;
        table_ = static_cast<const sc_entities_lifecycle_v1*>(raw);
        return SCO_OK;
    }
    sco_result ObserveOwned(uint64_t id, sc_entity_lifecycle_observation& out) const noexcept {
        if (!table_ || !Covers(table_->size, offsetof(sc_entities_lifecycle_v1, observe_owned)) ||
            !table_->observe_owned) return SCO_UNAVAILABLE;
        return table_->observe_owned(self_, id, &out);
    }
    sco_result RequestRemove(uint64_t id, uint64_t generation) const noexcept {
        if (!table_ || !Covers(table_->size, offsetof(sc_entities_lifecycle_v1, request_remove)) ||
            !table_->request_remove) return SCO_UNAVAILABLE;
        return table_->request_remove(self_, id, generation);
    }
    sco_result Status(uint64_t id, uint64_t generation, sc_entity_lifecycle_observation& out) const noexcept {
        if (!table_ || !Covers(table_->size, offsetof(sc_entities_lifecycle_v1, status)) ||
            !table_->status) return SCO_UNAVAILABLE;
        return table_->status(self_, id, generation, &out);
    }
    sco_result ReleaseReceipt(uint64_t id, uint64_t generation) const noexcept {
        if (!table_ || !Covers(table_->size, offsetof(sc_entities_lifecycle_v1, release_receipt)) ||
            !table_->release_receipt) return SCO_UNAVAILABLE;
        return table_->release_receipt(self_, id, generation);
    }
private:
    const sc_entities_lifecycle_v1* table_ = nullptr;
    sco_plugin* self_ = nullptr;
};
} // namespace sco::sdk::game
#endif
