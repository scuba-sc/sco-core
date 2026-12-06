/* GPL-3.0-only. New table/record x64 pins and direct C full-extent guards.
 * Compiled as C11; test_game_spatial also exercises raw C++ calls. */
#include "sc_game_spatial.h"
#include "sco_api.h"
#include <stddef.h>
#ifdef __cplusplus
#define PIN(x) static_assert(x, #x)
extern "C" {
#else
#define PIN(x) _Static_assert(x, #x)
#endif

/* A 1.0 client only knew this layout, not a short instance of the current type. */
typedef struct spatial_1_0 {
    uint32_t size;
    int (*pose_to_zone)(uint64_t, uint64_t, const double[3], const double[4], double[3], double[4]);
    int (*zone_record)(uint64_t, sc_game_zone*);
    int (*find_zone)(const char*, sc_game_zone*);
    int (*list_zones)(uint64_t, uint32_t, sc_game_zone*, uint32_t, uint32_t, uint32_t*, uint32_t*, uint64_t*);
} spatial_1_0;

PIN(sizeof(void*) == 8);
PIN(sizeof(sco_api) == 128);
PIN(SC_GAME_SPATIAL_VERSION == 0x00010000u);
PIN(SC_GAME_SPATIAL_VERSION_1_0 == 0x00010000u);
PIN(SC_GAME_SPATIAL_VERSION_1_1 == 0x00010001u);
PIN(sizeof(SC_GAME_SPATIAL_NAME) == 13);
PIN(sizeof(spatial_1_0) == 40);
PIN(sizeof(sc_game_spatial_v1) == 56);
PIN(offsetof(sc_game_spatial_v1, size) == 0);
PIN(offsetof(sc_game_spatial_v1, pose_to_zone) == 8);
PIN(offsetof(sc_game_spatial_v1, zone_record) == 16);
PIN(offsetof(sc_game_spatial_v1, find_zone) == 24);
PIN(offsetof(sc_game_spatial_v1, list_zones) == 32);
PIN(offsetof(sc_game_spatial_v1, pose_to_zone) == offsetof(spatial_1_0, pose_to_zone));
PIN(offsetof(sc_game_spatial_v1, zone_record) == offsetof(spatial_1_0, zone_record));
PIN(offsetof(sc_game_spatial_v1, find_zone) == offsetof(spatial_1_0, find_zone));
PIN(offsetof(sc_game_spatial_v1, list_zones) == offsetof(spatial_1_0, list_zones));
PIN(offsetof(sc_game_spatial_v1, read_local_actor_pose) == sizeof(spatial_1_0));
PIN(offsetof(sc_game_spatial_v1, read_entity_pose) == 48);
PIN(sizeof(sc_game_zone) == 144);
PIN(offsetof(sc_game_zone, size) == 0);
PIN(offsetof(sc_game_zone, flags) == 4);
PIN(offsetof(sc_game_zone, epoch) == 8);
PIN(offsetof(sc_game_zone, zone_id) == 16);
PIN(offsetof(sc_game_zone, parent_id) == 24);
PIN(offsetof(sc_game_zone, root_id) == 32);
PIN(offsetof(sc_game_zone, system_id) == 40);
PIN(offsetof(sc_game_zone, name) == 48);
PIN(sizeof(sc_game_spatial_result) == 4);
PIN(SC_GAME_SPATIAL_OK == 0 && SC_GAME_SPATIAL_ABSENT == 1 &&
    SC_GAME_SPATIAL_REFUSED == 2 && SC_GAME_SPATIAL_EXPIRED == 3);
PIN(sizeof(sc_game_pose_observation) == 88);
PIN(offsetof(sc_game_pose_observation, size) == 0);
PIN(offsetof(sc_game_pose_observation, _pad) == 4);
PIN(offsetof(sc_game_pose_observation, epoch) == 8);
PIN(offsetof(sc_game_pose_observation, zone_id) == 16);
PIN(offsetof(sc_game_pose_observation, root_id) == 24);
PIN(offsetof(sc_game_pose_observation, pos) == 32);
PIN(offsetof(sc_game_pose_observation, rot_xyzw) == 56);

#define HAS(T, t, m) ((t) && (t)->size >= offsetof(T, m) + sizeof((t)->m) && (t)->m)

const void* sco_game_spatial_old_table(const sc_game_spatial_v1* source) {
    static spatial_1_0 legacy;
    legacy.size = sizeof(legacy);
    legacy.pose_to_zone = source->pose_to_zone;
    legacy.zone_record = source->zone_record;
    legacy.find_zone = source->find_zone;
    legacy.list_zones = source->list_zones;
    return &legacy;
}

int sco_game_spatial_route(const void* bytes, unsigned method) {
    const spatial_1_0* table = (const spatial_1_0*)bytes;
    double pos[3] = {0}, rot[4] = {0,0,0,1}, out[3], outrot[4];
    sc_game_zone record = {0, 0, 0, 0, 0, 0, 0, {0}};
    uint32_t count = 0, more = 0; uint64_t epoch = 0;
    record.size = sizeof(record);
    switch (method) {
    case 0: return HAS(spatial_1_0, table, pose_to_zone) ? table->pose_to_zone(20, 30, pos, rot, out, outrot) : 0;
    case 1: return HAS(spatial_1_0, table, zone_record) ? table->zone_record(20, &record) : 0;
    case 2: return HAS(spatial_1_0, table, find_zone) ? table->find_zone("synthetic-room", &record) : 0;
    case 3: return HAS(spatial_1_0, table, list_zones) ? table->list_zones(0, 0, NULL, sizeof(record), 0, &count, &more, &epoch) : 0;
    default: return 0;
    }
}

sc_game_spatial_result sco_game_spatial_pose_route(const sc_game_spatial_v1* table, uint64_t entity_id,
                                                    uint64_t epoch, sc_game_pose_observation* out) {
    if (entity_id) {
        return HAS(sc_game_spatial_v1, table, read_entity_pose)
            ? table->read_entity_pose(entity_id, epoch, out) : SC_GAME_SPATIAL_REFUSED;
    }
    return HAS(sc_game_spatial_v1, table, read_local_actor_pose)
        ? table->read_local_actor_pose(epoch, out) : SC_GAME_SPATIAL_REFUSED;
}
#ifdef __cplusplus
}
#endif
