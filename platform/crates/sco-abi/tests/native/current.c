/* SPDX-License-Identifier: GPL-3.0-only */
/* Current C11 host/extension. The importable header is the only platform input. */
#include "sco_abi2.h"
#include "sco_abi2.h" /* standalone + multiple inclusion */
#include "layout_checks.h"
#include <stdlib.h>
#include <string.h>

extern int cpp_consumer(void);
extern int frozen20_consumer(const void *host);

extern int helper_witnesses(void);

/* This narrow dispatch witness checks the caller's route, argument identities and ordinal,
   not inventory semantics; those are exercised against actual providers by conformance. */
static sco_handle expected_lease;
static uint32_t expected_ordinal;
static const void *expected_req;
static void *expected_res;
static unsigned dispatch_entries;
static sco_result SCO_ABI2_CALL dispatch(sco_handle owner, sco_handle lease, uint32_t ordinal,
    const void *request, void *response) {
    ++dispatch_entries;
    return owner == 17 && lease == expected_lease && ordinal == expected_ordinal &&
        request == expected_req && response == expected_res ? SCO_OK : SCO_BAD_ARGUMENT;
}
#define ROUTE(lease, ordinal, req, res, call) do { \
    expected_lease = (lease); expected_ordinal = (ordinal); expected_req = (req); expected_res = (res); \
    if ((call) != SCO_OK) return __LINE__; \
} while (0)

int main(void) {
    sco_host_api host = sco_host_api_init();
    const sco_owner_token owner = sco_owner_from_handle(17);
    const sco_kv_lease kv = {91};
    const sco_inventory_lease inventory = {92};
    sco_kv_key key = sco_kv_key_init();
    sco_kv_entry entry = sco_kv_entry_init();
    sco_out bytes = sco_out_probe();
    sco_inventory_open_request opening = sco_inventory_open_request_init();
    sco_inventory_container container = sco_inventory_container_init();
    sco_inventory_count_result count = sco_inventory_count_result_init();
    sco_inventory_index index = sco_inventory_index_init();
    host.major = SCO_ABI2_MAJOR;
    host.interface_call = dispatch;
    if (cpp_consumer() != 0) return __LINE__;
    ROUTE(91, 0, &key, &bytes, sco_kv_get(&host, owner, kv, &key, &bytes));
    ROUTE(91, 1, &entry, NULL, sco_kv_set(&host, owner, kv, &entry));
    ROUTE(91, 2, &key, NULL, sco_kv_delete(&host, owner, kv, &key));
    ROUTE(92, 0, &opening, &container, sco_inventory_open(&host, owner, inventory, &opening, &container));
    ROUTE(92, 1, &container, &count, sco_inventory_count(&host, owner, inventory, &container, &count));
    ROUTE(92, 2, &index, &bytes, sco_inventory_read(&host, owner, inventory, &index, &bytes));
    ROUTE(92, 3, &container, NULL, sco_inventory_close(&host, owner, inventory, &container));
    /* The frozen consumer receives a genuine 120-byte allocation, not an advertised size on
       a zero-filled full table. A frozen test call uses the same live dispatch slot. */
    {
        void *base = malloc(SCO_ABI2_HOST_BASE_SIZE);
        int result;
        if (!base) return __LINE__;
        memcpy(base, &host, SCO_ABI2_HOST_BASE_SIZE);
        expected_lease = 93; expected_ordinal = 7; expected_req = NULL; expected_res = NULL;
        result = frozen20_consumer(base);
        free(base);
        if (result != 0) return result;
    }
    if (dispatch_entries != 8) return __LINE__;
    /* A valid pointer behind an incomplete slot or for another version is not callable. */
    host.size = (uint32_t)(offsetof(sco_host_api, interface_call) + sizeof(host.interface_call) - 1);
    if (sco_kv_get(&host, owner, kv, &key, &bytes) != SCO_VERSION_INCOMPATIBLE) return __LINE__;
    host.size = SCO_ABI2_HOST_BASE_SIZE;
    host.major = SCO_ABI2_MAJOR + 1u;
    if (sco_kv_get(&host, owner, kv, &key, &bytes) != SCO_VERSION_INCOMPATIBLE) return __LINE__;
    host.major = SCO_ABI2_MAJOR;
    if (sco_host_interface_call_slot(&host, SCO_ABI2_MINOR + 1u) != NULL) return __LINE__;
    host.interface_call = NULL;
    if (sco_kv_get(&host, owner, kv, &key, &bytes) != SCO_VERSION_INCOMPATIBLE) return __LINE__;
    if (sco_kv_get(NULL, owner, kv, &key, &bytes) != SCO_BAD_ARGUMENT) return __LINE__;
    if (dispatch_entries != 8) return __LINE__;
    return helper_witnesses();
}
