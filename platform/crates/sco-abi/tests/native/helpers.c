/* SPDX-License-Identifier: GPL-3.0-only */
#define _DEFAULT_SOURCE 1
#include "sco_abi2.h"
#include <stdio.h>
#ifdef _WIN32
#include <windows.h>
#else
#include <dlfcn.h>
#include <sys/mman.h>
#include <unistd.h>
#endif

#define CHECK(e) do { if (!(e)) { fprintf(stderr, "helpers.c:%d: %s\n", __LINE__, #e); return 1; } } while (0)

static int inspect_export(void) {
#ifdef _WIN32
    HMODULE module = LoadLibraryW(L".\\abi2_witness.dll");
#else
    void *module = dlopen("./abi2_witness.so", RTLD_NOW | RTLD_LOCAL);
#endif
    sco_extension_query_fn query;
    const sco_abi_offer offer = {8, 2, 0};
    const sco_extension_desc *desc = NULL;
    CHECK(module != NULL);
#ifdef _WIN32
    FARPROC symbol = GetProcAddress(module, "sco_extension_query");
#else
    void *symbol = dlsym(module, "sco_extension_query");
#endif
    _Static_assert(sizeof(query) == sizeof(symbol), "query pointer representation");
    CHECK(symbol != NULL);
    memcpy(&query, &symbol, sizeof(query));
    CHECK(query(&offer, &desc) == SCO_OK && desc != NULL);
    CHECK(desc->size == 72 && desc->required_host_size == 120);
#ifdef _WIN32
    CHECK(FreeLibrary(module) != 0);
#else
    CHECK(dlclose(module) == 0);
#endif
    return 0;
}

static sco_result SCO_ABI2_CALL guarded_dispatch(sco_handle owner, sco_handle lease, uint32_t ordinal,
    const void *request, void *response) {
    return owner == 41 && lease == 42 && ordinal == 3 && request == NULL && response == NULL
        ? SCO_OK : SCO_BAD_ARGUMENT;
}

static unsigned initialisations;
static sco_result SCO_ABI2_CALL init(const sco_host_api *h, sco_handle owner, void **state) {
    if (h == NULL || owner != 41 || state == NULL) return SCO_BAD_ARGUMENT;
    ++initialisations;
    return sco_contract_call(h, owner, 42, 3, NULL, NULL);
}

/* Declaration fixture only: the production loader has its own admission proof. */
static sco_result admit(const sco_host_api *host, const sco_extension_desc *desc) {
    void *state = NULL;
    if (!sco_host_covers(host, desc->min_minor, desc->required_host_size) ||
        (desc->required_host_size == SCO_ABI2_HOST_OPS_SIZE &&
         sco_host_operations(host, desc->min_minor) == NULL)) return SCO_VERSION_INCOMPATIBLE;
    return desc->initialise(host, 41, &state);
}

static int guarded_base(void) {
    sco_host_api host = sco_host_api_init();
    sco_extension_desc base = sco_extension_desc_base();
    sco_extension_desc ops = sco_extension_desc_ops();
    unsigned char *pages;
    size_t page;
#ifdef _WIN32
    SYSTEM_INFO info;
    DWORD previous;
    GetSystemInfo(&info);
    page = info.dwPageSize;
    pages = VirtualAlloc(NULL, 2 * page, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    CHECK(VirtualProtect(pages + page, page, PAGE_NOACCESS, &previous) != 0);
#else
    const long page_size = sysconf(_SC_PAGESIZE);
    CHECK(page_size > 0);
    page = (size_t)page_size;
    pages = mmap(NULL, 2 * page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(pages != MAP_FAILED);
    CHECK(mprotect(pages + page, page, PROT_NONE) == 0);
#endif
    host.major = SCO_ABI2_MAJOR;
    host.interface_call = guarded_dispatch;
    base.initialise = ops.initialise = init;
    CHECK(base.required_host_size == sizeof(host) && ops.required_host_size == sizeof(sco_host_api_ops));
    sco_host_api *guarded = (sco_host_api *)(pages + page - sizeof(host));
    memcpy(guarded, &host, sizeof(host));
    CHECK(sco_host_operations(guarded, 0) == NULL);
    CHECK(admit(guarded, &ops) == SCO_VERSION_INCOMPATIBLE && initialisations == 0);
    CHECK(admit(guarded, &base) == SCO_OK && initialisations == 1);
#ifdef _WIN32
    CHECK(VirtualFree(pages, 0, MEM_RELEASE) != 0);
#else
    CHECK(munmap(pages, 2 * page) == 0);
#endif
    return 0;
}

static int checked_events(void) {
    _Alignas(8) uint8_t bytes[9] = {0xff, 17, 0, 0, 0, 0, 0, 0, 0};
    struct { sco_event event; uint64_t tail; } future = {0};
    sco_event *event = &future.event;
    uint64_t ns = 0;
    *event = sco_event_init();
    event->size = sizeof(future);
    event->id = sco_text_literal("sco.runtime.tick");
    event->major = 1;
    event->payload = sco_bytes_span(bytes + 1, 8);
    future.tail = UINT64_C(0xdeadbeef);
    CHECK(sco_runtime_tick_read_ns(event, &ns) == SCO_OK && ns == 17);
    bytes[8] = 0x80;
    CHECK(sco_runtime_tick_read_ns(event, &ns) == SCO_OK && ns == UINT64_C(0x8000000000000011));
    ns = 71;
    event->minor = 1;
    CHECK(sco_runtime_tick_read_ns(event, &ns) == SCO_VERSION_INCOMPATIBLE && ns == 71);
    event->minor = 0;
    event->payload.len = 7;
    CHECK(sco_runtime_tick_read_ns(event, &ns) == SCO_BAD_ARGUMENT && ns == 71);
    event->payload.len = 8;
    event->payload.reserved = 1;
    CHECK(sco_runtime_tick_read_ns(event, &ns) == SCO_BAD_ARGUMENT && ns == 71);
    event->payload.reserved = 0;
    event->id = sco_text_literal("sco.runtime.tock");
    CHECK(sco_runtime_tick_read_ns(event, &ns) == SCO_BAD_ARGUMENT && ns == 71);
    event->id = sco_text_literal("sco.runtime.tick");
    event->size = sizeof(*event) - 1u;
    CHECK(sco_runtime_tick_read_ns(event, &ns) == SCO_BAD_ARGUMENT && ns == 71);
    CHECK(future.tail == UINT64_C(0xdeadbeef));
    event->size = sizeof(future);
    event->id = sco_text_literal("sco.runtime.ready");
    event->payload = sco_bytes_span(NULL, 0);
    CHECK(sco_runtime_ready_check(event) == SCO_OK && sco_runtime_stopping_check(event) == SCO_BAD_ARGUMENT);
    event->id = sco_text_literal("sco.runtime.stopping");
    CHECK(sco_runtime_stopping_check(event) == SCO_OK);
    return 0;
}

static unsigned acquired, released, diagnostic_entries;
static sco_result current_diagnostic = SCO_NOT_FOUND;

static sco_result fixture_copy(sco_out *out, const uint8_t *data, uint32_t len) {
    if (!out || out->size < sizeof(*out) || out->reserved || (out->ptr == NULL) != (out->capacity == 0))
        return SCO_BAD_ARGUMENT;
    out->len = len;
    if (out->capacity < len) return SCO_BUFFER_TOO_SMALL;
    if (len != 0) memcpy(out->ptr, data, len);
    return SCO_OK;
}

static sco_result SCO_ABI2_CALL acquire(sco_handle owner, const sco_interface_request *req, sco_lease_info *out) {
    const sco_bytes kv = sco_text_literal("sco.kv");
    if (owner != 41 || req->size != sizeof(*req) || out->size != sizeof(*out) || req->major != 1 ||
        req->min_minor != 0 || req->id.len != kv.len || req->id.reserved ||
        memcmp(req->id.ptr, kv.ptr, kv.len) != 0) return SCO_BAD_ARGUMENT;
    ++acquired;
    out->lease = 153;
    return SCO_OK;
}

static sco_result SCO_ABI2_CALL release(sco_handle owner, sco_handle lease) {
    if (owner != 41 || lease != 153) return SCO_BAD_ARGUMENT;
    ++released;
    current_diagnostic = SCO_NOT_FOUND;
    return SCO_OK;
}

static sco_result SCO_ABI2_CALL get(sco_handle owner, sco_handle lease, uint32_t ordinal,
    const void *req, void *res) {
    const sco_kv_key *key = req;
    const uint8_t data[3] = {0x61, 0x00, 0x62};
    if (owner != 41 || lease != 153 || ordinal != 0 || key->size != sizeof(*key) || key->reserved ||
        key->key.len != 1 || key->key.reserved) return SCO_BAD_ARGUMENT;
    switch (key->key.ptr[0]) {
        case 'x': return SCO_NOT_FOUND;
        case 'e': return fixture_copy(res, NULL, 0);
        case 'v':
            current_diagnostic = fixture_copy(res, data, sizeof(data));
            return current_diagnostic;
        default: return SCO_BAD_ARGUMENT;
    }
}

static sco_result SCO_ABI2_CALL diagnostic(sco_handle owner, sco_diagnostic *out, sco_out *text) {
    const uint8_t message[] = "three bytes";
    sco_result result;
    ++diagnostic_entries;
    if (owner != 41 || out->size != sizeof(*out)) return SCO_BAD_ARGUMENT;
    if (current_diagnostic == SCO_NOT_FOUND) return SCO_NOT_FOUND;
    result = fixture_copy(text, message, sizeof(message) - 1u);
    if (result == SCO_OK) out->code = current_diagnostic;
    return result;
}

static int copy_witness(void) {
    sco_host_api host = sco_host_api_init();
    const sco_owner_token owner = sco_owner_from_handle(41);
    sco_kv_lease lease = {0};
    sco_kv_key key = sco_kv_key_init();
    sco_diagnostic original = sco_diagnostic_init();
    struct { sco_out out; uint64_t tail; } future = {0};
    uint8_t dest[5] = {0xcc, 0xcc, 0xcc, 0xcc, 0xcc};
    const uint8_t exact[5] = {0xcc, 0x61, 0, 0x62, 0xcc};
    char message[SCO_ABI2_MAX_DIAGNOSTIC_BYTES];
    sco_out text = sco_out_probe();
    host.major = SCO_ABI2_MAJOR;
    host.interface_acquire = acquire;
    host.interface_release = release;
    host.interface_call = get;
    host.diagnostic_read = diagnostic;
    CHECK(sco_kv_acquire(&host, owner, &lease) == SCO_OK && lease.value == 153 && acquired == 1);
    future.out = sco_out_buffer(dest + 1, 2);
    future.out.size = sizeof(future);
    future.out.len = 98;
    future.tail = UINT64_C(0xdeadbeef);
    key.key = sco_text_literal("x");
    CHECK(sco_kv_get(&host, owner, lease, &key, &future.out) == SCO_NOT_FOUND && future.out.len == 98);
    key.key = sco_text_literal("v");
    CHECK(sco_kv_get(&host, owner, lease, &key, &future.out) == SCO_BUFFER_TOO_SMALL && future.out.len == 3);
    CHECK(dest[0] == 0xcc && dest[1] == 0xcc && dest[2] == 0xcc && dest[3] == 0xcc && dest[4] == 0xcc);
    original.code = SCO_FAILED;
    CHECK(sco_diagnostic_copy(&host, owner, &original, &text) == SCO_BUFFER_TOO_SMALL);
    CHECK(original.code == SCO_FAILED && text.len == 11);
    memset(message, '!', sizeof(message));
    text = sco_out_buffer(message, sizeof(message));
    CHECK(sco_diagnostic_copy(&host, owner, &original, &text) == SCO_OK);
    CHECK(original.code == SCO_BUFFER_TOO_SMALL && text.len == 11 && diagnostic_entries == 2);
    CHECK(memcmp(message, "three bytes", text.len) == 0 && message[text.len] == '!');
    future.out.capacity = 3;
    CHECK(sco_kv_get(&host, owner, lease, &key, &future.out) == SCO_OK && future.out.len == 3);
    CHECK(future.tail == UINT64_C(0xdeadbeef) && memcmp(dest, exact, sizeof(exact)) == 0);
    key.key = sco_text_literal("e");
    text = sco_out_probe();
    text.len = 98;
    CHECK(sco_kv_get(&host, owner, lease, &key, &text) == SCO_OK && text.len == 0);
    CHECK(sco_kv_release(&host, owner, lease) == SCO_OK && released == 1);
    CHECK(sco_diagnostic_copy(&host, owner, &original, &text) == SCO_NOT_FOUND);
    return 0;
}

int helper_witnesses(void) {
    return inspect_export() || guarded_base() || checked_events() || copy_witness();
}
