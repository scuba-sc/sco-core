/* SPDX-License-Identifier: GPL-3.0-only */
/* sco.local_endpoint 1.0: optional host-owned UDP on the same PC. The only
 * target in 1.0 is IPv4 127.0.0.1 at the exact port selected by the host.
 * Neither a grant, a successful send nor OPEN authenticates a peer or proves
 * delivery. An application that needs either must establish it separately.
 *
 * Any thread; calls serialize with the host pump and release, never wait for
 * the peer and never call plugin code. Keep inputs readable and outputs
 * writable for the call. No pointers into a queue or sockets cross the ABI.
 * SCO_UNAVAILABLE: stopped service or missing/mismatched attach grant.
 * SCO_BAD_ARG: malformed argument or invalid/released self.
 * SCO_NOT_FOUND: stale or non-owned handle, or no datagram ready to receive.
 */
#ifndef SCO_LOCAL_ENDPOINT_H
#define SCO_LOCAL_ENDPOINT_H

#include "sco_api.h"

#ifdef __cplusplus
extern "C" {
#endif

#define SCO_LOCAL_ENDPOINT_NAME "sco.local_endpoint"
#define SCO_LOCAL_ENDPOINT_VERSION_1_0 0x00010000u
#define SCO_LOCAL_ENDPOINT_MAX_DATAGRAM 8192u
#define SCO_LOCAL_ENDPOINT_QUEUE_DEPTH 16u
#define SCO_LOCAL_ENDPOINT_OPEN 1u
#define SCO_LOCAL_ENDPOINT_CLOSED 2u

typedef struct sco_local_endpoint_target {
    uint32_t size; /* caller sets sizeof(sco_local_endpoint_target) */
    uint32_t port; /* 1..65535, host byte order; no hostname or wildcard */
} sco_local_endpoint_target;

typedef struct sco_local_endpoint_receipt {
    uint32_t size; /* caller sets its writable extent; provider returns the size it wrote */
    uint32_t state; /* SCO_LOCAL_ENDPOINT_OPEN or SCO_LOCAL_ENDPOINT_CLOSED */
    uint32_t rx_queued;
    uint32_t tx_queued;
    uint64_t rx_dropped; /* provider-discarded datagrams; excludes OS loss */
    uint64_t tx_dropped; /* local OS send refusals and discarded queued sends */
} sco_local_endpoint_receipt;

typedef struct sco_local_endpoint_v1 {
    uint32_t size;
    uint32_t reserved;
    /* Consumes the owner's exact grant on success. Clears out_endpoint on
     * failure. SCO_FAILED: socket open refused. SCO_TOO_MANY: no capacity. */
    sco_result (*attach)(sco_plugin* self, const sco_local_endpoint_target* target, uint64_t* out_endpoint);
    /* Copies one nonempty datagram to the transmit queue. SCO_TOO_MANY if full;
     * SCO_BAD_ARG if bytes exceeds SCO_LOCAL_ENDPOINT_MAX_DATAGRAM. */
    sco_result (*send)(sco_plugin* self, uint64_t endpoint, const void* data, uint32_t bytes);
    /* inout_bytes starts as capacity. Success returns the copied length and
     * consumes one datagram. A short buffer returns SCO_TOO_MANY and the
     * required length without copying or consuming. Other errors leave the
     * length unchanged. A null out is valid with a zero capacity. */
    sco_result (*receive)(sco_plugin* self, uint64_t endpoint, void* out, uint32_t* inout_bytes);
    /* Copies the redacted snapshot. OPEN means only that the local socket is
     * open. Queued counts, not an application peer or delivery receipt. */
    sco_result (*poll)(sco_plugin* self, uint64_t endpoint, sco_local_endpoint_receipt* out);
    /* Discards pending data and closes the socket; copies the final, redacted
     * receipt with zero queued counts. The endpoint is stale after success.
     * Owner release, host revocation and stop also discard and close. */
    sco_result (*close)(sco_plugin* self, uint64_t endpoint, sco_local_endpoint_receipt* out);
} sco_local_endpoint_v1;

#ifdef __cplusplus
}
#endif
#endif  /* SCO_LOCAL_ENDPOINT_H */
