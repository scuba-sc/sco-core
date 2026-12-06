/* SPDX-License-Identifier: GPL-3.0-only */
/* Source for both the directly linked producer and the independently inspected export. */
#include "sco_abi2.h"

static sco_result SCO_ABI2_CALL initialise(const sco_host_api *host, sco_handle owner, void **state) {
    if (!host || owner != 17 || !state || *state != NULL) return SCO_BAD_ARGUMENT;
    return SCO_OK;
}

static sco_result SCO_ABI2_CALL phase(sco_handle owner, void *state) {
    return owner == 17 && state == NULL ? SCO_OK : SCO_BAD_ARGUMENT;
}

SCO_ABI2_EXPORT sco_result SCO_ABI2_CALL sco_extension_query(const sco_abi_offer *offer,
    const sco_extension_desc **desc) {
    static const uint8_t id[] = "layout-reader";
    /* A frozen reader must accept a longer descriptor without touching its unknown tail. */
    struct extended { sco_extension_desc v2; uint64_t tail; };
    static const struct extended d = {{sizeof(struct extended), 2, 0, 0, 0,
        SCO_ABI2_HOST_BASE_SIZE, {id, sizeof(id) - 1, 0}, initialise, phase, phase, phase}, UINT64_C(0xdeadbeef)};
    if (!desc || !offer || offer->size < sizeof(sco_abi_offer)) return SCO_BAD_ARGUMENT;
    if (offer->major != SCO_ABI2_MAJOR) return SCO_VERSION_INCOMPATIBLE;
    *desc = &d.v2;
    return SCO_OK;
}
