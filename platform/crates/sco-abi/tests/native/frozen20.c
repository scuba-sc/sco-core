/* SPDX-License-Identifier: GPL-3.0-only */
/* Independently authored ABI 2.0 minimum reader. Never include the generated header or update
   these offsets when adding fields. Read only the defined bytes of the host prefix. */
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#if defined(_WIN32)
#define RELEASE_CALL __cdecl
#else
#define RELEASE_CALL
#endif
struct sco_host_api;
struct sco_abi_offer { uint32_t size; uint16_t major, max_minor; };
struct sco_bytes { const uint8_t *ptr; uint32_t len, reserved; };
typedef uint32_t (RELEASE_CALL *init20)(const struct sco_host_api *, uint64_t, void **);
typedef uint32_t (RELEASE_CALL *phase20)(uint64_t, void *);
typedef uint32_t (RELEASE_CALL *call20)(uint64_t, uint64_t, uint32_t, const void *, void *);
struct sco_extension_desc {
    uint32_t size; uint16_t major, max_minor, min_minor, reserved16;
    uint32_t required_host_size; struct sco_bytes id;
    init20 initialise; phase20 activate, deactivate, retire;
};
extern uint32_t RELEASE_CALL sco_extension_query(const struct sco_abi_offer *, const struct sco_extension_desc **);
_Static_assert(sizeof(struct sco_abi_offer) == 8 && sizeof(struct sco_extension_desc) == 64, "release layout");
_Static_assert(offsetof(struct sco_extension_desc, required_host_size) == 12 &&
    offsetof(struct sco_extension_desc, initialise) == 32 && sizeof(call20) == 8, "release slots");

int frozen20_consumer(const void *host) {
    const struct sco_abi_offer offer = {8, 2, 0};
    const struct sco_extension_desc *desc = NULL;
    uint32_t host_size;
    uint16_t major;
    call20 call;
    void *state = NULL;
    if (sco_extension_query(&offer, &desc) != 0 || !desc) return __LINE__;
    if (desc->size < 8 || desc->major != 2 || desc->size < 64 || desc->min_minor != 0) return __LINE__;
    if (desc->required_host_size != 120 || desc->reserved16 || !desc->initialise || !desc->activate ||
        !desc->deactivate || !desc->retire || desc->id.len != 13 || !desc->id.ptr || desc->id.reserved ||
        memcmp(desc->id.ptr, "layout-reader", 13) != 0) return __LINE__;
    memcpy(&host_size, host, 4);
    if (host_size < desc->required_host_size) return __LINE__;
    memcpy(&major, (const char *)host + 4, 2);
    memcpy(&call, (const char *)host + 48, sizeof(call));
    if (major != 2 || !call) return __LINE__;
    if (desc->initialise(host, 17, &state) != 0 || desc->activate(17, state) != 0) return __LINE__;
    if (call(17, 93, 7, NULL, NULL) != 0) return __LINE__;
    if (desc->deactivate(17, state) != 0 || desc->retire(17, state) != 0) return __LINE__;
    return 0;
}
