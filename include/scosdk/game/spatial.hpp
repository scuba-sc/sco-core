// SPDX-License-Identifier: GPL-3.0-only
#ifndef SCOSDK_GAME_SPATIAL_HPP
#define SCOSDK_GAME_SPATIAL_HPP

#include "../plugin.hpp"
#include <sc_game_spatial.h>

namespace sco::sdk::game {

// Game-thread-only, synchronous reads. The host owns the table.
class Spatial {
public:
    sco_result Open(const Plugin& plugin) noexcept { return Open(plugin.Api(), plugin.Self()); }
    sco_result Open(const sco_api* api, sco_plugin* self) noexcept {
        t_ = nullptr;
        poseTail_ = false;
        if (!api || !self) return SCO_BAD_ARG;
        if (!Covers(api->size, offsetof(sco_api, query_service), sizeof(api->query_service)) || !api->query_service)
            return SCO_UNAVAILABLE;
        const void* table = nullptr;
        auto r = api->query_service(SC_GAME_SPATIAL_NAME, SC_GAME_SPATIAL_VERSION_1_1, &table);
        const bool poseTail = r == SCO_OK;
        if (r == SCO_UNAVAILABLE)
            r = api->query_service(SC_GAME_SPATIAL_NAME, SC_GAME_SPATIAL_VERSION_1_0, &table);
        if (r != SCO_OK) return r;
        if (!table || *static_cast<const uint32_t*>(table) < offsetof(sc_game_spatial_v1, pose_to_zone))
            return SCO_UNAVAILABLE;
        t_ = static_cast<const sc_game_spatial_v1*>(table);
        poseTail_ = poseTail;
        return SCO_OK;
    }
    explicit operator bool() const noexcept { return t_ != nullptr; }
    const sc_game_spatial_v1* Table() const noexcept { return t_; }

    bool PoseToZone(uint64_t from, uint64_t to, const double (&pos)[3], const double (&rot)[4],
                    double (&outPos)[3], double (&outRot)[4]) const noexcept {
        return t_ && Covers(t_->size, offsetof(sc_game_spatial_v1, pose_to_zone), sizeof(t_->pose_to_zone)) &&
               t_->pose_to_zone && t_->pose_to_zone(from, to, pos, rot, outPos, outRot) != 0;
    }
    bool ZoneRecord(uint64_t id, sc_game_zone& out) const noexcept {
        return t_ && Covers(t_->size, offsetof(sc_game_spatial_v1, zone_record), sizeof(t_->zone_record)) &&
               t_->zone_record && t_->zone_record(id, &out) != 0;
    }
    bool FindZone(const char* name, sc_game_zone& out) const noexcept {
        return t_ && Covers(t_->size, offsetof(sc_game_spatial_v1, find_zone), sizeof(t_->find_zone)) &&
               t_->find_zone && t_->find_zone(name, &out) != 0;
    }
    bool ListZones(uint64_t epoch, uint32_t offset, sc_game_zone* out, uint32_t stride,
                   uint32_t cap, uint32_t& count, uint32_t& more, uint64_t& outEpoch) const noexcept {
        return t_ && Covers(t_->size, offsetof(sc_game_spatial_v1, list_zones), sizeof(t_->list_zones)) &&
               t_->list_zones && t_->list_zones(epoch, offset, out, stride, cap, &count, &more, &outEpoch) != 0;
    }

    // Missing/short 1.1 methods refuse without writing. Initialize out.size before calling.
    sc_game_spatial_result ReadLocalActorPose(uint64_t epoch, sc_game_pose_observation& out) const noexcept {
        if (!poseTail_ || !Covers(t_->size, offsetof(sc_game_spatial_v1, read_local_actor_pose), sizeof(t_->read_local_actor_pose)) ||
            !t_->read_local_actor_pose) return SC_GAME_SPATIAL_REFUSED;
        return t_->read_local_actor_pose(epoch, &out);
    }
    sc_game_spatial_result ReadEntityPose(uint64_t id, uint64_t epoch, sc_game_pose_observation& out) const noexcept {
        if (!poseTail_ || !Covers(t_->size, offsetof(sc_game_spatial_v1, read_entity_pose), sizeof(t_->read_entity_pose)) ||
            !t_->read_entity_pose) return SC_GAME_SPATIAL_REFUSED;
        return t_->read_entity_pose(id, epoch, &out);
    }

private:
    const sc_game_spatial_v1* t_ = nullptr;
    bool poseTail_ = false;
};

} // namespace sco::sdk::game
#endif // SCOSDK_GAME_SPATIAL_HPP
