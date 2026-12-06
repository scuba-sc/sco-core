/* SPDX-License-Identifier: GPL-3.0-only */
#include "sco_abi2.h"

sco_result typed_consumer(const sco_host_api *host, sco_owner_token owner) {
    sco_kv_lease kv = {0};
    sco_inventory_lease inventory = {0};
    sco_inventory_index request = sco_inventory_index_init();
    sco_out response = sco_out_probe();
#ifdef WRONG_LITERAL
    const char *text = "sco.kv";
    sco_bytes id = sco_text_literal(text);
#elif defined(WIDE_LITERAL)
    sco_bytes id = sco_text_literal(L"sco.kv");
#else
    sco_bytes id = sco_text_literal("sco.kv");
#endif
    if (id.len == 0 || kv.value != 0 || inventory.value != 0) return SCO_BAD_ARGUMENT;
#ifdef WRONG_LEASE
    return sco_inventory_read(host, owner, kv, &request, &response);
#else
    return sco_inventory_read(host, owner, inventory, &request, &response);
#endif
}
