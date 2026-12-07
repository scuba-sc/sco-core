/* SPDX-License-Identifier: GPL-3.0-only */
/* Compile in both C11 and C++20: pin the x64 sco.local_endpoint 1.0 contract. */
#include "sco_local_endpoint.h"
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
#define PIN(expr) static_assert(expr, #expr)
template <class T, class U> constexpr bool same_type = false;
template <class T> constexpr bool same_type<T, T> = true;
#define TYPE(T, member, U) PIN((same_type<decltype(T::member), U>))
#else
#define PIN(expr) _Static_assert(expr, #expr)
#define TYPE(T, member, U) PIN(_Generic(((T*)0)->member, U: 1, default: 0))
#endif

#define FIELD(T, member, offset, U) \
    PIN(offsetof(T, member) == (offset)); \
    TYPE(T, member, U)

PIN(sizeof(void*) == 8);
PIN(sizeof(SCO_LOCAL_ENDPOINT_NAME) == 19); /* sco.local_endpoint */
PIN(SCO_LOCAL_ENDPOINT_VERSION_1_0 == 0x00010000u);
PIN(SCO_LOCAL_ENDPOINT_MAX_DATAGRAM == 8192u);
PIN(SCO_LOCAL_ENDPOINT_QUEUE_DEPTH == 16u);
PIN(SCO_LOCAL_ENDPOINT_OPEN == 1u);
PIN(SCO_LOCAL_ENDPOINT_CLOSED == 2u);

PIN(sizeof(sco_local_endpoint_target) == 8);
FIELD(sco_local_endpoint_target, size, 0, uint32_t);
FIELD(sco_local_endpoint_target, port, 4, uint32_t);

PIN(sizeof(sco_local_endpoint_receipt) == 32);
FIELD(sco_local_endpoint_receipt, size, 0, uint32_t);
FIELD(sco_local_endpoint_receipt, state, 4, uint32_t);
FIELD(sco_local_endpoint_receipt, rx_queued, 8, uint32_t);
FIELD(sco_local_endpoint_receipt, tx_queued, 12, uint32_t);
FIELD(sco_local_endpoint_receipt, rx_dropped, 16, uint64_t);
FIELD(sco_local_endpoint_receipt, tx_dropped, 24, uint64_t);

typedef sco_result (*attach_fn)(sco_plugin*, const sco_local_endpoint_target*, uint64_t*);
typedef sco_result (*send_fn)(sco_plugin*, uint64_t, const void*, uint32_t);
typedef sco_result (*receive_fn)(sco_plugin*, uint64_t, void*, uint32_t*);
typedef sco_result (*receipt_fn)(sco_plugin*, uint64_t, sco_local_endpoint_receipt*);

PIN(sizeof(sco_local_endpoint_v1) == 48);
FIELD(sco_local_endpoint_v1, size, 0, uint32_t);
FIELD(sco_local_endpoint_v1, reserved, 4, uint32_t);
FIELD(sco_local_endpoint_v1, attach, 8, attach_fn);
FIELD(sco_local_endpoint_v1, send, 16, send_fn);
FIELD(sco_local_endpoint_v1, receive, 24, receive_fn);
FIELD(sco_local_endpoint_v1, poll, 32, receipt_fn);
FIELD(sco_local_endpoint_v1, close, 40, receipt_fn);
