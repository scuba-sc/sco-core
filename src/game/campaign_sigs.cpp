// Signature rows for the sc-offline campaign hook set (world-entry and
// player-spawn hooks on 5.0.205.51942). Each row is one unique .text pattern;
// sc-offline's src/campaign.cpp writes the hook or patch at the row address.
// Rows only find addresses; sco-sigcheck checks them against the installed
// StarCitizen.exe (5.0.205.51942). The 11 runtime-site rows are written against
// the bytes that build carries on disk, which sc-offline's runtime set then
// rewrites, so they need not equal the pristine game bytes.
//
// Groups (35 rows, capability offline.campaign in src/game/offline_sigs.cpp):
//   18 early hooks   campaign.key_lookup .. campaign.priority_stub
//   11 runtime sites campaign.wait_async_spawns .. campaign.on_client_entered
//    3 anchors       campaign.grant_anchor, campaign.handle_map_anchor,
//    campaign.gamerules_anchor 3 RIP targets   campaign.grant_global,
//    campaign.handle_map_global, campaign.gamerules_global
//
// campaign.wfp_geid is the write-format-player cave, which lies in .text raw
// padding past VirtualSize (inside the image, outside the scanned .text range).
// The row is a pattern row on the unique `jmp rel32` that reaches it, with
// ripDisp/ripSize set so the row resolves to the RIP target (the cave) instead
// of the match.
#include "sco/scan.h"
#include "sco/signatures.h"
#include "sig_rows.h"
#include <iterator>

namespace sco::game {

namespace {

using rows::Check;
using rows::FnSpec;
using rows::ResolveFn;
using rows::ResolveRip;
using rows::RipSpec;

// ---- early hooks (installed before the game entry point runs)
// ----------------------------------

// key_lookup: `mov rcx,rdi; mov rdx,[rax]; call rbx` lookup in the spawning
// hierarchy.
constexpr FnSpec kKeyLookup{"48 8B CF 48 8B 10 FF D3 48 8B 5C 24 38 48 83 C4 "
                            "20 5F C3 33 C0 48 89 02 48 89 42 08 48 8B",
                            nullptr, 0, nullptr};
// type_check: the fallback-search type check `call rel32; cmp al,2; jne ...`
// (5-byte call).
constexpr FnSpec kTypeCheck{"E8 ?? ?? ?? ?? 3C 02 75 10 48 8D 54 24 58 48 8B "
                            "CE E8 ?? ?? ?? ?? 48 8B 38 48 8B 4B 10",
                            nullptr, 0, nullptr};
// b16ff0_guard: function prologue `sub rsp,0x28; mov edx,[rcx+0x38]; ...` (null
// rcx guard).
constexpr FnSpec kB16ff0Guard{"48 83 EC 28 8B 51 38 48 C1 E2 04 F7 81 88 00 00 "
                              "00 00 00 10 00 74 21 48 8B 05 72",
                              nullptr, 0, nullptr};
// mapat_fallback: the map::at miss `lea rcx,[rip+..]` (7 bytes).
constexpr FnSpec kMapAtFallback{
    "48 8D 0D ?? ?? ?? ?? E8 ?? ?? ?? ?? CC CC CC CC CC CC CC CC CC CC CC CC "
    "48 8D 81 10 0B 00 00 C3 CC CC CC CC CC CC CC CC 48 83 EC 28 E8 27 00 00",
    nullptr, 0, nullptr};
// mapat2_fallback: the second map::at miss `lea rcx,[rip+..]` (7 bytes).
constexpr FnSpec kMapAt2Fallback{
    "48 8D 0D ?? ?? ?? ?? E8 ?? ?? ?? ?? CC CC CC CC 40 53 48 83 EC 20 48 8B "
    "CA 48 8B DA E8 8F 3E E2 FF 48 8B C3 48 83 C4 20 5B C3 CC CC CC CC CC CC",
    nullptr, 0, nullptr};
// predicate_guard (g1): the predicate `sub rsp,0x28; call ..; movzx
// eax,[rax+0x46]; ...`.
constexpr FnSpec kPredicateGuard{"48 83 EC 28 E8 ?? ?? ?? ?? 0F B6 40 46 48 83 "
                                 "C4 28 C3 CC CC CC CC CC CC CC CC CC",
                                 nullptr, 0, nullptr};
// p1_guard: `mov rcx,[rax]; mov rdx,[rcx+0x240]; mov rcx,rax; call rdx` after a
// slot call (10 bytes hooked).
constexpr FnSpec kP1Guard{"48 8B 08 48 8B 91 40 02 00 00 48 8B C8 FF D2 44 8B "
                          "F8 EB 06 41 BF FF FF FF FF 48 8D",
                          nullptr, 0, nullptr};
// p2_guard: `mov rcx,[rax]; mov r9,[rcx+0xa8]; mov rcx,rax; call r9; jmp ...`
// (10 bytes hooked).
constexpr FnSpec kP2Guard{"48 8B 08 4C 8B 89 A8 00 00 00 48 8B C8 41 FF D1 EB "
                          "49 C5 FB 10 05 EC 76 EA 00 C5 E9",
                          nullptr, 0, nullptr};
// q1_guard: the same [rax+0x240] load at a second site (10 bytes hooked).
constexpr FnSpec kQ1Guard{"48 8B 08 48 8B 91 40 02 00 00 48 8B C8 FF D2 EB 05 "
                          "B8 FF FF FF FF C5 FB 10 3D CB 84",
                          nullptr, 0, nullptr};
// q2_guard: the same [rax+0xa8] load at a second site (10 bytes hooked).
constexpr FnSpec kQ2Guard{"48 8B 08 4C 8B 89 A8 00 00 00 48 8B C8 41 FF D1 EB "
                          "2B C5 F9 57 C0 C5 F1 57 C9 C5 F9",
                          nullptr, 0, nullptr};
// r1_guard: `call rel32` with rcx=rsi (5 bytes hooked; the cave re-emits the
// call when rsi != 0).
constexpr FnSpec kR1Guard{"E8 ?? ?? ?? ?? 48 8B CF E8 ?? ?? ?? ?? 48 8B CE E8 "
                          "?? ?? ?? ?? 48 8B B5 C8 00 00 00 33 FF 48 8B 9D",
                          nullptr, 0, nullptr};
// r2_guard: `call rel32` with rcx=rsi (5 bytes hooked).
constexpr FnSpec kR2Guard{"E8 ?? ?? ?? ?? 48 8B B5 C8 00 00 00 33 FF 48 8B 9D "
                          "D0 00 00 00 48 8B 45 E8 46 3B 34",
                          nullptr, 0, nullptr};
// u1_guard: function prologue `mov r11,rsp; mov [r11+0x20],rbx; ...` (7 bytes
// hooked).
constexpr FnSpec kU1Guard{"4C 8B DC 49 89 5B 20 55 56 57 41 56 41 57 48 81 EC "
                          "30 01 00 00 4C 8B FA 49 8B F8 48",
                          nullptr, 0, nullptr};
// fallback_bypass: the fallback hierarchy lookup `lea ..,[rip+..]; call ..; mov
// [r14],rdi; ...` (7 bytes hooked).
constexpr FnSpec kFallbackBypass{
    "48 8D 0D ?? ?? ?? ?? E8 ?? ?? ?? ?? 49 89 3E 49 8B C6 48 8B 7C 24 30 48 "
    "83 C4 38 41 5E 5B C3 CC",
    nullptr, 0, nullptr};
// store_hook: the shard store ctor prologue `mov [rsp+8],rbx; mov
// [rsp+0x18],rsi; push rdi; sub rsp,0x30; ...`.
constexpr FnSpec kStoreHook{
    "48 89 5C 24 08 48 89 74 24 18 57 48 83 EC 30 48 8B DA 48 8B F1 48 85 D2",
    nullptr, 0, nullptr};
// hook5: `mov rax,[r12]; call [rax+0x788]; lea rdx,[rbp+0x67]; ...` (10 bytes
// hooked).
constexpr FnSpec kHook5{"49 8B 04 24 FF 90 88 07 00 00 48 8D 55 67 48 8B 08 4C "
                        "8B 41 70 48 8B C8 41 FF D0 48 8B D8",
                        nullptr, 0, nullptr};
// skip_ai_priority: AIPriorityManager::CreatePriorityMap prologue (first byte
// patched to ret).
constexpr FnSpec kSkipAiPriority{
    "48 89 5C 24 10 48 89 74 24 18 48 89 7C 24 20 55 41 54 41 55 41 56 41 57 "
    "48 8D 6C 24 C9 48 81 EC C0 00 00 00 48 8D 05 ?? ?? ?? ?? 48",
    nullptr, 0, nullptr};
// priority_stub (prio2): the second priority-map function (15 bytes stubbed).
constexpr FnSpec kPriorityStub{
    "48 89 5C 24 10 48 89 6C 24 18 48 89 74 24 20 57 48 83 EC 30 48 8D 05 95 "
    "?? ?? ?? ?? 8B D8 48 89 44 24 40 48 8B F2 48 8B F9 E8 42 ?? ?? ?? ?? 8B",
    nullptr, 0, nullptr};

// ---- runtime sites
// -----------------------------------------------------------------------------

// wait_async_spawns: step epilogue prologue `mov [rdx],1; mov dword [rdx+8],0;
// mov rax,rdx` (14 bytes written).
constexpr FnSpec kWaitAsyncSpawns{"C6 02 01 C7 42 08 00 00 00 00 48 89 D0",
                                  nullptr, 0, nullptr};
// has_finalize_deps: `mov bl,1; movzx eax,[rcx]; ...` (first two bytes patched
// to `xor bl,bl`).
constexpr FnSpec kHasFinalizeDeps{
    "B3 01 0F B6 01 4C 8B BC 24 E8 00 00 00 4C 8B B4 24 F0 00 00 00 48 8B BC "
    "24 00 01 00 00 84 C0",
    nullptr, 0, nullptr};
// spawn_predicate: `cmp byte [rcx+0xe],3; setae al; ret` (the immediate at +3
// is patched 3 -> 4).
constexpr FnSpec kSpawnPredicate{"80 79 0E 03 0F 93 C0 C3 CC CC CC CC", nullptr,
                                 0, nullptr};
// streaming_bubble: the branch right after the CreatePlayerStreamingBubble hook
// site; the hook is 0xAE bytes before the row (row is the `jmp rel32; nop; mov
// rax,[rip+..]; lea rdx,[rbp+0x40]`).
constexpr FnSpec kStreamingBubble{
    "E9 ?? ?? ?? ?? 90 48 8B 05 ?? ?? ?? ?? 48 8D 55 40 4C 8B 7D 60 49 8B CF "
    "C5 FA 10 80 84 01 00 00",
    nullptr, 0, nullptr};
// grant_je: `nop; nop; mov dword [rdi+8],0; jmp rel32; mov eax,[rip+..]; ...`
// (je at +0 patched to `74 0c`).
constexpr FnSpec kGrantJe{"90 90 C7 47 08 00 00 00 00 E9 81 ?? ?? ?? ?? 8B 05 "
                          "EC ?? ?? ?? ?? 8D 54 24 70 48 8B 9C 24 90 00",
                          nullptr, 0, nullptr};
// wfp_geid: the write-format-player cave in .text raw padding, resolved as the
// RIP target of the unique `jmp rel32` that reaches it (pattern row below). The
// E9 sits at match+6; its rel32 (match+7) is followed by two nops, so the
// instruction ends at match+11: ripSize is measured from the match. The row
// address is the cave itself; sc-offline writes the player GEID at +6.
constexpr const char *kWfpJumpSitePattern =
    "B4 24 F0 02 00 00 E9 ?? ?? ?? ?? 90 90 4D 8B 40 08 FF 90 28 01 00 00";
constexpr int kWfpCaveJumpDisp = 7, kWfpCaveJumpEnd = 11;
// gate_return: `mov rcx,rax; test rax,rax; jne rel32; mov rax,[rip+..]; ...` (6
// bytes hooked).
constexpr FnSpec kGateReturn{
    "48 8B C8 48 85 C0 0F 85 80 00 00 00 48 8B 05 ?? ?? ?? ?? 48 8D 54 24 30 "
    "48 8B 8C 24 80 00 00 00 C5 FA 10 40",
    nullptr, 0, nullptr};
// tls_flag: `sub rsp,0x28; call ..; mov rcx,[rax+0x10]; ...` (first 3 bytes
// patched to `mov al,1; ret`).
constexpr FnSpec kTlsFlag{"48 83 EC 28 E8 ?? ?? ?? ?? 48 8B 48 10 48 85 C9 74 "
                          "0F 80 B9 C9 01 00 00 00 0F",
                          nullptr, 0, nullptr};
// on_client_connect: `lea rcx,[rbx+8]; mov [rbx],al; ...` (15 bytes rewritten
// to the done path).
constexpr FnSpec kOnClientConnect{
    "48 8D 4B 08 88 03 4C 8D 0D 2A ?? ?? ?? ?? 74 A0 00 00 4C 8D 05 02 9D ?? "
    "?? ?? ?? 9A ?? ?? ?? ?? 4C 8B",
    nullptr, 0, nullptr};
// wait_gamerules_spawning: step function prologue `mov [rsp+8],rbx; ... sub
// rsp,0x50; ...` (14 bytes done stub).
constexpr FnSpec kWaitGameRulesSpawning{
    "48 89 5C 24 08 48 89 74 24 10 48 89 7C 24 18 41 56 48 83 EC 50 48 8B 05 "
    "?? ?? ?? ?? 48 8B FA 48 8B B4 24 80",
    nullptr, 0, nullptr};
// on_client_entered: step function prologue `mov [rsp+8],rbx; push rdi; sub
// rsp,0x20; ...` (14 bytes done stub).
constexpr FnSpec kOnClientEntered{
    "48 89 5C 24 08 57 48 83 EC 20 48 8B 41 10 48 8B DA 48 8B F9 48 83 78 18 "
    "00 75 34 48 83 78 20 00 75 2D C6 02",
    nullptr, 0, nullptr};

// ---- global anchors and their RIP targets
// ------------------------------------------------------

// grant_anchor: GrantPlayerOwnedTokens; its `mov rcx,[rip+grant]` at +6 holds
// the grant object global.
constexpr FnSpec kGrantAnchor{"40 53 48 83 EC 20 48 8B 0D 4B 98 07 09 48 8B DA "
                              "E8 ?? ?? ?? ?? 48 8B C3 48 83 C4 20 5B C3 CC CC",
                              nullptr, 0, nullptr};
constexpr RipSpec kGrantGlobal{"campaign.grant_anchor", 6, 3, 7};
// handle_map_anchor: the handle-map lookup `mov rdi,[rip+handle_map]; ...` at
// +0.
constexpr FnSpec kHandleMapAnchor{
    "48 8B 3D 31 E8 20 0A 48 8D 8C 24 A0 00 00 00 48 89 9C 24 A0 00 00 00 E8 "
    "?? ?? ?? ?? 48 8B D8 48",
    nullptr, 0, nullptr};
constexpr RipSpec kHandleMapGlobal{"campaign.handle_map_anchor", 0, 3, 7};
// gamerules_anchor: `mov rcx,[rip+gamerules]; call ..; ...` at +0.
constexpr FnSpec kGameRulesAnchor{
    "48 8B 0D 89 2E D2 07 E8 ?? ?? ?? ?? 4C 8B A4 24 98 00 00 00 48 8B BC 24 "
    "A0 00 00 00 48 8B B4 24",
    nullptr, 0, nullptr};
constexpr RipSpec kGameRulesGlobal{"campaign.gamerules_anchor", 0, 3, 7};

} // namespace

#define SCO_CAMPAIGN_FN(id, resolver)                                              \
  {                                                                            \
    id, nullptr, 0, 0, resolver, {}                                     \
  }

extern const SigDef kCampaignSignatures[] = {
    // early hooks
    SCO_CAMPAIGN_FN("campaign.key_lookup", ResolveFn<kKeyLookup>),
    SCO_CAMPAIGN_FN("campaign.type_check", ResolveFn<kTypeCheck>),
    SCO_CAMPAIGN_FN("campaign.b16ff0_guard", ResolveFn<kB16ff0Guard>),
    SCO_CAMPAIGN_FN("campaign.mapat_fallback", ResolveFn<kMapAtFallback>),
    SCO_CAMPAIGN_FN("campaign.mapat2_fallback", ResolveFn<kMapAt2Fallback>),
    SCO_CAMPAIGN_FN("campaign.predicate_guard", ResolveFn<kPredicateGuard>),
    SCO_CAMPAIGN_FN("campaign.p1_guard", ResolveFn<kP1Guard>),
    SCO_CAMPAIGN_FN("campaign.p2_guard", ResolveFn<kP2Guard>),
    SCO_CAMPAIGN_FN("campaign.q1_guard", ResolveFn<kQ1Guard>),
    SCO_CAMPAIGN_FN("campaign.q2_guard", ResolveFn<kQ2Guard>),
    SCO_CAMPAIGN_FN("campaign.r1_guard", ResolveFn<kR1Guard>),
    SCO_CAMPAIGN_FN("campaign.r2_guard", ResolveFn<kR2Guard>),
    SCO_CAMPAIGN_FN("campaign.u1_guard", ResolveFn<kU1Guard>),
    SCO_CAMPAIGN_FN("campaign.fallback_bypass", ResolveFn<kFallbackBypass>),
    SCO_CAMPAIGN_FN("campaign.store_hook", ResolveFn<kStoreHook>),
    SCO_CAMPAIGN_FN("campaign.hook5", ResolveFn<kHook5>),
    SCO_CAMPAIGN_FN("campaign.skip_ai_priority", ResolveFn<kSkipAiPriority>),
    SCO_CAMPAIGN_FN("campaign.priority_stub", ResolveFn<kPriorityStub>),
    // runtime sites
    SCO_CAMPAIGN_FN("campaign.wait_async_spawns", ResolveFn<kWaitAsyncSpawns>),
    SCO_CAMPAIGN_FN("campaign.has_finalize_deps", ResolveFn<kHasFinalizeDeps>),
    SCO_CAMPAIGN_FN("campaign.spawn_predicate", ResolveFn<kSpawnPredicate>),
    SCO_CAMPAIGN_FN("campaign.streaming_bubble", ResolveFn<kStreamingBubble>),
    SCO_CAMPAIGN_FN("campaign.grant_je", ResolveFn<kGrantJe>),
    {"campaign.wfp_geid",
     kWfpJumpSitePattern,
     kWfpCaveJumpDisp,
     kWfpCaveJumpEnd,
     nullptr,
     {}},
    SCO_CAMPAIGN_FN("campaign.gate_return", ResolveFn<kGateReturn>),
    SCO_CAMPAIGN_FN("campaign.tls_flag", ResolveFn<kTlsFlag>),
    SCO_CAMPAIGN_FN("campaign.on_client_connect", ResolveFn<kOnClientConnect>),
    SCO_CAMPAIGN_FN("campaign.wait_gamerules_spawning", ResolveFn<kWaitGameRulesSpawning>),
    SCO_CAMPAIGN_FN("campaign.on_client_entered", ResolveFn<kOnClientEntered>),
    // anchors
    SCO_CAMPAIGN_FN("campaign.grant_anchor", ResolveFn<kGrantAnchor>),
    SCO_CAMPAIGN_FN("campaign.handle_map_anchor", ResolveFn<kHandleMapAnchor>),
    SCO_CAMPAIGN_FN("campaign.gamerules_anchor", ResolveFn<kGameRulesAnchor>),
    // RIP targets
    {"campaign.grant_global",
     nullptr,
     0,
     0,
     ResolveRip<kGrantGlobal>,
     {"campaign.grant_anchor"}},
    {"campaign.handle_map_global",
     nullptr,
     0,
     0,
     ResolveRip<kHandleMapGlobal>,
     {"campaign.handle_map_anchor"}},
    {"campaign.gamerules_global",
     nullptr,
     0,
     0,
     ResolveRip<kGameRulesGlobal>,
     {"campaign.gamerules_anchor"}},
};
extern const size_t kCampaignSignatureCount = std::size(kCampaignSignatures);

#undef SCO_CAMPAIGN_FN

} // namespace sco::game
