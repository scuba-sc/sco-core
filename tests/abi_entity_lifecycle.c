/* GPL-3.0-only. Lifecycle table and observation prefix on x64. */
#include <stddef.h>
#include "sc_entities_lifecycle.h"
#if defined(__cplusplus)
#define ASSERT static_assert
#else
#define ASSERT _Static_assert
#endif
#define AT(T, M, N) ASSERT(offsetof(T, M) == (N), #T "." #M)
ASSERT(sizeof(sc_entity_lifecycle_state) == 4, "fixed width state");
ASSERT(SC_ENTITY_LIFECYCLE_PENDING == 1 && SC_ENTITY_LIFECYCLE_STREAMED == 2 &&
       SC_ENTITY_LIFECYCLE_RETIRED == 3 && SC_ENTITY_LIFECYCLE_CONFIRMED == 4 &&
       SC_ENTITY_LIFECYCLE_UNKNOWN == 5, "state codes");
AT(sc_entity_lifecycle_observation, size, 0);
AT(sc_entity_lifecycle_observation, state, 4);
AT(sc_entity_lifecycle_observation, entity_id, 8);
AT(sc_entity_lifecycle_observation, generation, 16);
ASSERT(sizeof(sc_entity_lifecycle_observation) == 24, "observation size");
AT(sc_entities_lifecycle_v1, size, 0);
AT(sc_entities_lifecycle_v1, observe_owned, 8);
AT(sc_entities_lifecycle_v1, request_remove, 16);
AT(sc_entities_lifecycle_v1, status, 24);
AT(sc_entities_lifecycle_v1, release_receipt, 32);
ASSERT(sizeof(sc_entities_lifecycle_v1) == 40, "lifecycle table size");
