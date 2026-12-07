/* GPL-3.0-only. Optional game-pack companion to game.entities (not a host ABI slot).
 * Query the service at 1.0 and require the complete member extent and a non-NULL slot.
 * Native C/C++ only. All calls are synchronous, non-reentrant, on the game thread
 * with the live self passed to sco_plugin_load. No native pointers cross the ABI.
 */
#ifndef SC_ENTITIES_LIFECYCLE_H
#define SC_ENTITIES_LIFECYCLE_H
#include "sco_api.h"

#define SC_ENTITIES_LIFECYCLE_NAME "game.entities.lifecycle"
#define SC_ENTITIES_LIFECYCLE_VERSION_1_0 0x00010000u

/* State belongs to a receipt, not to a raw ID. UNKNOWN never proves absence.
 * PENDING: owned and not yet observed streaming in. STREAMED: present now.
 * RETIRED: cleanup accepted; its outcome is still pending.
 * CONFIRMED: the provider can positively establish removal of this generation.
 * UNKNOWN: observation is inconclusive, or retirement ended without proof.
 * The native provider cannot currently report CONFIRMED; stream-out alone is
 * not removal. Without a native identity captured at spawn and matched at the
 * read, a later ID lookup alone cannot report STREAMED for that generation.
 * A receipt is not an instruction to wait or retry indefinitely. */
typedef uint32_t sc_entity_lifecycle_state;
#define SC_ENTITY_LIFECYCLE_PENDING   1u
#define SC_ENTITY_LIFECYCLE_STREAMED  2u
#define SC_ENTITY_LIFECYCLE_RETIRED   3u
#define SC_ENTITY_LIFECYCLE_CONFIRMED 4u
#define SC_ENTITY_LIFECYCLE_UNKNOWN   5u

#define SC_ENTITY_LIFECYCLE_MAX_RECEIPTS 1024u
#define SC_ENTITY_LIFECYCLE_MAX_PER_OWNER 128u

typedef struct sc_entity_lifecycle_observation {
    uint32_t size;
    sc_entity_lifecycle_state state;
    uint64_t entity_id;
    uint64_t generation;
} sc_entity_lifecycle_observation;

typedef struct sc_entities_lifecycle_v1 {
    uint32_t size;
    /* Observe an entity still owned through game.entities.spawn. Does not adopt
     * entities or cover game.owned placements, prefabs, NPCs or player vehicles.
     * Repeated observation returns the same generation while its receipt lives.
     * A released receipt, a new spawn and a new service lifetime cannot reuse it.
     * Both copied outputs require out->size >= sizeof(*out), preserve size and
     * unknown tail bytes, and leave all fields unchanged on failure. */
    sco_result (*observe_owned)(sco_plugin* self, uint64_t entity_id, sc_entity_lifecycle_observation* out);
    /* Admit cleanup without changing legacy despawn. SCO_OK transfers removal
     * to the host and revokes the owner's entity mutation authority. It is not
     * proof of completion. Repeating the same request before releasing its receipt
     * returns SCO_OK without another removal. A full queue returns SCO_TOO_MANY
     * without changing ownership. Native cleanup requires the same streamed
     * identity at spawn and admission, otherwise SCO_UNAVAILABLE preserves
     * ownership. Native requests submit the first removal attempt before
     * returning SCO_OK. Accepted work survives unload while the host runs;
     * shutdown does not promise follow-up ticks. */
    sco_result (*request_remove)(sco_plugin* self, uint64_t entity_id, uint64_t generation);
    /* Poll only a receipt belonging to this self, ID and generation. An entity
     * kept, pruned or removed through another entry point is UNKNOWN here. */
    sco_result (*status)(sco_plugin* self, uint64_t entity_id, uint64_t generation, sc_entity_lifecycle_observation* out);
    /* Drop access to the receipt; never cancels accepted removal or changes
     * entity ownership. Unload drops all of the owner's receipts. */
    sco_result (*release_receipt)(sco_plugin* self, uint64_t entity_id, uint64_t generation);
} sc_entities_lifecycle_v1;

/* SCO_BAD_ARG: invalid self, zero ID/generation, or invalid output extent;
 * SCO_WRONG_THREAD: off the game thread; SCO_UNAVAILABLE: required native
 * ownership/read/removal provider unavailable; SCO_NOT_FOUND: no matching
 * ownership or receipt; SCO_TOO_MANY: provider budget exhausted. */
#endif
