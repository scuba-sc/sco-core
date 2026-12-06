// SPDX-License-Identifier: GPL-3.0-only
#include "sco_abi2.h"
#include "layout_checks.h"

// Link the C++ reference against a separately compiled C definition. A mangled declaration
// cannot pass this check even if every data layout agrees.
extern "C" int cpp_consumer() {
    const sco_abi_offer offer{sizeof(sco_abi_offer), SCO_ABI2_MAJOR, SCO_ABI2_MINOR};
    const sco_extension_desc *desc = nullptr;
    const sco_extension_query_fn query = &sco_extension_query;
    if (query(&offer, &desc) != SCO_OK || !desc || desc->size < sizeof(*desc)) return 1;
    return desc->required_host_size != SCO_ABI2_HOST_BASE_SIZE;
}
