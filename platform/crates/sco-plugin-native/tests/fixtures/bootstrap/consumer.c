/* SPDX-License-Identifier: GPL-3.0-only */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <sco_abi2.h>

/* The observer supplies its own event; even a briefly loaded DLL signals it. */
BOOL WINAPI DllMain(HINSTANCE module, DWORD reason, LPVOID reserved) {
    WCHAR name[128];
    (void)module;
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        DWORD len = GetEnvironmentVariableW(L"SCO_BOOTSTRAP_MAP_EVENT", name, 128);
        if (len > 0 && len < 128) {
            HANDLE event = OpenEventW(EVENT_MODIFY_STATE, FALSE, name);
            if (event != NULL) {
                SetEvent(event);
                CloseHandle(event);
            }
        }
    }
    return TRUE;
}

static struct {
    sco_report_fn report;
    uint32_t phase;
} state;

static sco_result SCO_ABI2_CALL initialise(const sco_host_api *host, sco_handle owner, void **out) {
    const sco_bytes observation = sco_text_literal("fixture:init");
    state.report = sco_host_report_slot(host, SCO_ABI2_MINOR);
    if (state.report == NULL || state.phase != 0) return SCO_EXTENSION_FAILED;
    state.phase = 1;
    *out = &state;
    return state.report(owner, SCO_REPORT_INFO, &observation);
}

static sco_result notify(sco_handle owner, void *context, uint32_t phase, sco_bytes observation) {
    if (context != &state || state.phase != phase) return SCO_EXTENSION_FAILED;
    ++state.phase;
    return state.report(owner, SCO_REPORT_INFO, &observation);
}

static sco_result SCO_ABI2_CALL activate(sco_handle owner, void *context) {
    return notify(owner, context, 1, sco_text_literal("fixture:active"));
}
static sco_result SCO_ABI2_CALL deactivate(sco_handle owner, void *context) {
    return notify(owner, context, 2, sco_text_literal("fixture:inactive"));
}
static sco_result SCO_ABI2_CALL retire(sco_handle owner, void *context) {
    return notify(owner, context, 3, sco_text_literal("fixture:retired"));
}

#ifndef REQUIRED_HOST_SIZE
#define REQUIRED_HOST_SIZE SCO_ABI2_HOST_BASE_SIZE
#endif
static const uint8_t id[] = "bootstrap-fixture";
static const sco_extension_desc descriptor = {
    .size = sizeof(descriptor), .major = SCO_ABI2_MAJOR,
    .min_minor = SCO_ABI2_MINOR, .max_minor = SCO_ABI2_MINOR,
    .required_host_size = REQUIRED_HOST_SIZE,
    .id = {id, sizeof(id) - 1u, 0},
    .initialise = initialise, .activate = activate, .deactivate = deactivate, .retire = retire,
};

SCO_ABI2_EXPORT sco_result SCO_ABI2_CALL sco_extension_query(const sco_abi_offer *offer,
                                                            const sco_extension_desc **out) {
    *out = NULL;
    if (offer->size < sizeof(*offer) || offer->major != descriptor.major)
        return SCO_VERSION_INCOMPATIBLE;
    *out = &descriptor;
    return SCO_OK;
}
