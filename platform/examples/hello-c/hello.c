/* SPDX-License-Identifier: GPL-3.0-only */
#include <sco_abi2.h>

#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { HELLO_ABI_MINOR = 0 };
#define TRY(call) do { \
    sco_result result_ = (call); \
    if (result_ != SCO_OK) return callback_result(state, result_); \
} while (0)
#define CHECK(condition, message) do { \
    if (!(condition)) return fail(state, sco_text_literal(message)); \
} while (0)

struct hello_state {
    const sco_host_api *host;
    sco_owner_token owner;
    sco_report_fn report;
    sco_event_unsubscribe_fn unsubscribe;
    sco_handle tick;
};

static sco_result fail(const struct hello_state *state, sco_bytes message) {
    (void)state->report(state->owner.value, SCO_REPORT_FAILURE_TEXT, &message);
    return SCO_EXTENSION_FAILED;
}

/* A failed lifecycle/event callback returns 4; retain the original host code in its detail. */
static sco_result callback_result(const struct hello_state *state, sco_result code) {
    if (code == SCO_OK) return code;
    uint8_t bytes[SCO_ABI2_MAX_DIAGNOSTIC_BYTES];
    sco_diagnostic diag = sco_diagnostic_init();
    sco_out text = sco_out_buffer(bytes, sizeof(bytes));
    if (sco_diagnostic_copy(state->host, state->owner, &diag, &text) == SCO_OK &&
        diag.code == code && text.len <= sizeof(bytes) && memchr(bytes, 0, text.len) == NULL) {
        return fail(state, sco_bytes_span(bytes, text.len));
    }
    char fallback[64];
    int len = snprintf(fallback, sizeof(fallback), "hello-c host call returned %" PRIu32, code);
    return fail(state, sco_bytes_span(fallback, (uint32_t)len));
}

/* Do this immediately: another ordinary host call, even release, replaces the diagnostic. */
static sco_result check_short_diagnostic(const struct hello_state *state) {
    sco_diagnostic diag = sco_diagnostic_init();
    const sco_result sentinel = UINT32_MAX;
    diag.code = sentinel;
    sco_out probe = sco_out_probe();
    uint8_t text[SCO_ABI2_MAX_DIAGNOSTIC_BYTES];
    CHECK(sco_diagnostic_copy(state->host, state->owner, &diag, &probe) == SCO_BUFFER_TOO_SMALL &&
          diag.code == sentinel && probe.len > 0 && probe.len <= sizeof(text),
          "diagnostic probe changed the code or did not return a bounded byte length");
    sco_out out = sco_out_buffer(text, probe.len);
    memset(text, 0, probe.len);
    CHECK(sco_diagnostic_copy(state->host, state->owner, &diag, &out) == SCO_OK &&
          diag.code == SCO_BUFFER_TOO_SMALL && out.len == probe.len &&
          memchr(text, 0, out.len) == NULL, "diagnostic copy lost the original code or text");
    return SCO_OK;
}

static sco_result write_kv(const struct hello_state *state, sco_kv_lease lease,
                           sco_bytes key, sco_bytes value) {
    sco_kv_entry entry = sco_kv_entry_init();
    entry.key = key;
    entry.value = value;
    return sco_kv_set(state->host, state->owner, lease, &entry);
}

static sco_result check_kv(const struct hello_state *state, sco_kv_lease lease) {
    const sco_host_api *host = state->host;
    const sco_owner_token owner = state->owner;
    sco_kv_key ready = sco_kv_key_init();
    ready.key = sco_text_literal("hello.ready");
    sco_kv_key binary = sco_kv_key_init();
    binary.key = sco_text_literal("hello.binary");
    const uint8_t sentinel[] = {0xa5, 0xa5, 0xa5, 0xa5};
    uint8_t short_buffer[] = {0xa5, 0xa5, 0xa5, 0xa5};
    sco_out short_out = sco_out_buffer(short_buffer, sizeof(short_buffer));
    const uint8_t value[] = {0, 0xff};
    uint8_t bytes[] = {0xa5, 0xa5, 0xa5};
    sco_out out = sco_out_buffer(bytes, sizeof(bytes));
    sco_out probe = sco_out_probe();
    probe.len = 99;

    TRY(write_kv(state, lease, ready.key, sco_text_literal("ready")));
    CHECK(sco_kv_get(host, owner, lease, &ready, &short_out) == SCO_BUFFER_TOO_SMALL &&
          short_out.len == 5 && memcmp(short_buffer, sentinel, sizeof(sentinel)) == 0,
          "short KV read did not preserve bytes and return required length");
    if (check_short_diagnostic(state) != SCO_OK) return SCO_EXTENSION_FAILED;
    TRY(write_kv(state, lease, binary.key, sco_bytes_span(value, sizeof(value))));
    TRY(sco_kv_get(host, owner, lease, &binary, &out));
    CHECK(out.len == sizeof(value) && memcmp(bytes, value, sizeof(value)) == 0 &&
          bytes[2] == 0xa5, "binary KV copy changed the bytes or tail");
    TRY(write_kv(state, lease, binary.key, sco_bytes_span(NULL, 0)));
    TRY(sco_kv_get(host, owner, lease, &binary, &probe));
    CHECK(probe.len == 0, "stored empty KV value was not present");
    TRY(sco_kv_delete(host, owner, lease, &binary));
    probe.len = 99;
    CHECK(sco_kv_get(host, owner, lease, &binary, &probe) == SCO_NOT_FOUND && probe.len == 99,
          "deleted KV value still exists or changed the output");
    CHECK(sco_kv_delete(host, owner, lease, &binary) == SCO_NOT_FOUND,
          "deletion of an absent KV value did not return SCO_NOT_FOUND");
    return SCO_OK;
}

static sco_result check_ready(const struct hello_state *state, sco_kv_lease lease) {
    sco_kv_key key = sco_kv_key_init();
    key.key = sco_text_literal("hello.ready");
    uint8_t bytes[5];
    sco_out out = sco_out_buffer(bytes, sizeof(bytes));
    TRY(sco_kv_get(state->host, state->owner, lease, &key, &out));
    CHECK(out.len == sizeof(bytes) && memcmp(bytes, "ready", sizeof(bytes)) == 0,
          "KV readiness did not survive lease replacement");
    return SCO_OK;
}

static sco_result check_inventory(const struct hello_state *state, sco_inventory_lease lease) {
    const sco_host_api *host = state->host;
    const sco_owner_token owner = state->owner;
    sco_inventory_open_request empty_key = sco_inventory_open_request_init();
    empty_key.key = sco_text_literal("empty");
    sco_inventory_open_request starter = sco_inventory_open_request_init();
    starter.key = sco_text_literal("starter");
    sco_inventory_container empty = sco_inventory_container_init();
    sco_inventory_container first = sco_inventory_container_init();
    sco_inventory_container second = sco_inventory_container_init();
    sco_inventory_count_result count = sco_inventory_count_result_init();
    sco_out probe = sco_out_probe();
    probe.len = 99;
    const uint8_t sentinel[] = {0x5a, 0x5a, 0x5a, 0x5a};
    uint8_t short_buffer[] = {0x5a, 0x5a, 0x5a, 0x5a};
    sco_out short_out = sco_out_buffer(short_buffer, sizeof(short_buffer));
    uint8_t item[6] = {[5] = 0xa5};
    sco_out out = sco_out_buffer(item, sizeof(item));

    TRY(sco_inventory_open(host, owner, lease, &empty_key, &empty));
    TRY(sco_inventory_count(host, owner, lease, &empty, &count));
    CHECK(count.count == 0, "empty container had rows");
    sco_inventory_index row = sco_inventory_index_for(sco_inventory_resource_from(&empty), 0);
    CHECK(sco_inventory_read(host, owner, lease, &row, &probe) == SCO_NOT_FOUND && probe.len == 99,
          "empty container read did not refuse without changing the output");
    TRY(sco_inventory_close(host, owner, lease, &empty));

    TRY(sco_inventory_open(host, owner, lease, &starter, &first));
    TRY(sco_inventory_open(host, owner, lease, &starter, &second));
    CHECK(first.container != second.container, "two opens returned the same live handle");
    TRY(sco_inventory_count(host, owner, lease, &first, &count));
    CHECK(count.count == 2, "starter snapshot did not contain exactly two rows");
    row = sco_inventory_index_for(sco_inventory_resource_from(&first), 0);
    CHECK(sco_inventory_read(host, owner, lease, &row, &probe) == SCO_BUFFER_TOO_SMALL && probe.len == 5,
          "inventory probe did not give required length");
    CHECK(sco_inventory_read(host, owner, lease, &row, &short_out) == SCO_BUFFER_TOO_SMALL &&
          short_out.len == 5 && memcmp(short_buffer, sentinel, sizeof(sentinel)) == 0,
          "short inventory read did not preserve bytes and return required length");
    TRY(sco_inventory_read(host, owner, lease, &row, &out));
    CHECK(out.len == 5 && memcmp(item, "amber", 5) == 0 && item[5] == 0xa5,
          "first item was not exactly amber");
    row.index = 1;
    TRY(sco_inventory_read(host, owner, lease, &row, &out));
    CHECK(out.len == 5 && memcmp(item, "flint", 5) == 0, "second item was not flint");
    row.index = 2;
    CHECK(sco_inventory_read(host, owner, lease, &row, &out) == SCO_NOT_FOUND &&
          out.len == 5 && memcmp(item, "flint", 5) == 0 && item[5] == 0xa5,
          "out-of-range inventory read did not refuse without changing the output");
    TRY(sco_inventory_close(host, owner, lease, &first));
    CHECK(sco_inventory_close(host, owner, lease, &first) == SCO_RETIRED &&
          sco_inventory_count(host, owner, lease, &first, &count) == SCO_RETIRED,
          "a closed snapshot still accepted a close or count");
    count.count = UINT32_MAX;
    TRY(sco_inventory_count(host, owner, lease, &second, &count));
    row = sco_inventory_index_for(sco_inventory_resource_from(&second), 1);
    memset(item, 0xa5, sizeof(item));
    out.len = 0;
    TRY(sco_inventory_read(host, owner, lease, &row, &out));
    CHECK(count.count == 2 && out.len == 5 && memcmp(item, "flint", 5) == 0 && item[5] == 0xa5,
          "closing one open invalidated its sibling");
    return callback_result(state, sco_inventory_close(host, owner, lease, &second));
}

static sco_result with_kv(const struct hello_state *state,
                          sco_result (*use)(const struct hello_state *, sco_kv_lease)) {
    sco_kv_lease lease = {0};
    TRY(sco_kv_acquire(state->host, state->owner, &lease));
    const sco_result work = use(state, lease);
    /* The work failure was already captured. Cleanup must not replace it. */
    const sco_result cleanup = sco_kv_release(state->host, state->owner, lease);
    return work == SCO_OK ? callback_result(state, cleanup) : work;
}

static sco_result SCO_ABI2_CALL on_tick(sco_handle owner, void *ctx, sco_handle subscription,
                                       const sco_event *event) {
    const struct hello_state *state = ctx;
    if (owner != state->owner.value || subscription != state->tick) return SCO_RETIRED;
    uint64_t elapsed;
    CHECK(sco_runtime_tick_read_ns(event, &elapsed) == SCO_OK, "unexpected tick event record");
    const sco_bytes observation = sco_text_literal("hello:tick");
    return callback_result(state, state->report(owner, SCO_REPORT_INFO, &observation));
}

static sco_result SCO_ABI2_CALL initialise(const sco_host_api *host, sco_handle owner,
                                          void **out_state) {
    if (out_state == NULL) return SCO_BAD_ARGUMENT;
    *out_state = NULL;
    if (host == NULL || owner == 0) return SCO_BAD_ARGUMENT;
    if (!sco_host_covers(host, HELLO_ABI_MINOR, SCO_ABI2_HOST_BASE_SIZE))
        return SCO_VERSION_INCOMPATIBLE;
    const sco_report_fn report = sco_host_report_slot(host, HELLO_ABI_MINOR);
    const sco_event_subscribe_fn subscribe = sco_host_event_subscribe_slot(host, HELLO_ABI_MINOR);
    const sco_event_unsubscribe_fn unsubscribe = sco_host_event_unsubscribe_slot(host, HELLO_ABI_MINOR);
    if (report == NULL || subscribe == NULL || unsubscribe == NULL ||
        sco_host_diagnostic_read_slot(host, HELLO_ABI_MINOR) == NULL ||
        sco_host_interface_acquire_slot(host, HELLO_ABI_MINOR) == NULL ||
        sco_host_interface_call_slot(host, HELLO_ABI_MINOR) == NULL ||
        sco_host_interface_release_slot(host, HELLO_ABI_MINOR) == NULL) {
        return SCO_VERSION_INCOMPATIBLE;
    }
    struct hello_state *state = malloc(sizeof(*state));
    if (state == NULL) return SCO_EXTENSION_FAILED;
    *state = (struct hello_state){.host = host, .owner = sco_owner_from_handle(owner),
        .report = report, .unsubscribe = unsubscribe};
    sco_subscription_desc tick = sco_subscription_desc_init();
    tick.major = SCO_RUNTIME_TICK_MAJOR;
    tick.min_minor = SCO_RUNTIME_TICK_MINOR;
    tick.id = sco_text_literal(SCO_RUNTIME_TICK_ID);
    tick.ctx = state;
    tick.callback = on_tick;
    const sco_result result = subscribe(owner, &tick, &state->tick);
    if (result != SCO_OK) {
        const sco_result failure = callback_result(state, result);
        free(state);
        return failure;
    }
    *out_state = state;
    return SCO_OK;
}

static sco_result SCO_ABI2_CALL activate(sco_handle owner, void *ctx) {
    const struct hello_state *state = ctx;
    if (owner != state->owner.value) return SCO_RETIRED;
    if (with_kv(state, check_kv) != SCO_OK || with_kv(state, check_ready) != SCO_OK)
        return SCO_EXTENSION_FAILED;
    sco_inventory_lease lease = {0};
    TRY(sco_inventory_acquire(state->host, state->owner, &lease));
    const sco_result work = check_inventory(state, lease);
    /* Also invalidates any open snapshot left by a failed check. */
    const sco_result cleanup = sco_inventory_release(state->host, state->owner, lease);
    if (work != SCO_OK) return work;
    TRY(cleanup);
    const sco_bytes observation = sco_text_literal("hello:kv=ready;inventory=amber,flint");
    return callback_result(state, state->report(owner, SCO_REPORT_INFO, &observation));
}

static sco_result SCO_ABI2_CALL deactivate(sco_handle owner, void *ctx) {
    const struct hello_state *state = ctx;
    if (owner != state->owner.value) return SCO_RETIRED;
    return callback_result(state, state->unsubscribe(owner, state->tick));
}

static sco_result SCO_ABI2_CALL retire(sco_handle owner, void *ctx) {
    const struct hello_state *state = ctx;
    if (owner != state->owner.value) return SCO_RETIRED;
    free(ctx);
    return SCO_OK;
}

static const uint8_t extension_id[] = "hello-c";

static const sco_extension_desc descriptor = {
    .size = sizeof(descriptor), .major = SCO_ABI2_MAJOR,
    .max_minor = HELLO_ABI_MINOR, .min_minor = HELLO_ABI_MINOR,
    .required_host_size = SCO_ABI2_HOST_BASE_SIZE,
    .id = {extension_id, sizeof(extension_id) - 1u, 0},
    .initialise = initialise, .activate = activate, .deactivate = deactivate, .retire = retire,
};

SCO_ABI2_EXPORT sco_result SCO_ABI2_CALL sco_extension_query(const sco_abi_offer *offer,
                                                             const sco_extension_desc **out_desc) {
    if (out_desc == NULL) return SCO_BAD_ARGUMENT;
    *out_desc = NULL;
    if (offer == NULL || offer->size < sizeof(*offer)) return SCO_BAD_ARGUMENT;
    if (offer->major != descriptor.major || offer->max_minor < descriptor.min_minor) {
        return SCO_VERSION_INCOMPATIBLE;
    }
    *out_desc = &descriptor;
    return SCO_OK;
}
