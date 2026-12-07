# sco-core documentation

[Consumer agent workflows](agent-workflows.md) cover extension authoring, debugging, packaging, upgrades and SDK gap reports using the existing public contracts.

Curated guides by audience, not an exhaustive inventory of historical records.
For the project overview, start with the [root README](../README.md).
For the current release, consumer integration state, next horizon and contribution path, read the [roadmap](roadmap.md).

## New plugin author — Start a plugin

1. [Start your first plugin](getting-started.md): choose language/archive,
   prerequisites, published download/checksum, copy/rename/build/check, Windows
   deployment and diagnostics in one path.
2. [SDK archive reference](../sdk/README.md), [plugin.ini](../sdk/docs/plugin-ini.md)
   and [plugin rules](../sdk/docs/plugin-rules.md): packaging, manifests and trust.
3. Your language: [C ABI](api-v1.md), [C++](sdk-cpp.md), [C#](sdk-csharp.md),
   [Lua](../sdk/docs/lua.md) or [data packs](../sdk/docs/data-packs.md). The core and
   combined archives from SDK 2.4.1 also include experimental raw
   [Rust bindings](../sdk/rust/README.md).
4. [Designing modular plugins](plugin-design.md): one feature per plugin, versioned
   service tables, `requires`, clean unload and anti-patterns, with a provider and
   consumer example pair.
5. [Community plugin directory](plugin-directory.md): plugins in their authors' own
   repositories with reported SDK compatibility, the listing rules and how to request a
   listing. Not an endorsement.
6. [Building a launcher](building-a-launcher.md) and the
   [launcher contract](launcher-contract.md): what a launcher and a host agree on, the
   reference launcher in the `core` kit, and what a product must bring itself.

## Plugin API consumer — Use the API safely

1. [Plugin API v1](api-v1.md): exports/root table, ABI compatibility, whole-member
   and non-null checks, capabilities, commands, events, raw handlers and threads.
   [Stability](stability.md) says which service tables are Stable or Experimental
   across SDK 2.x, separately from availability and evidence.
2. [Public contract catalogue and reading rules](contracts.md), backed by
   [machine-readable records](../sdk/contracts): per-method semantics, buffers,
   failures, ownership, callback/service lifetime and unspecified guarantees.
   Declarations come from [sco_api.h](../include/sco_api.h); the signature-row
   page [game/contracts.md](game/contracts.md) is **not** this contract authority.
3. [Plugin lifetime/fault/reload rules](plugins.md) and
   [native trust rules](../sdk/docs/plugin-rules.md): quiescence, Stop/unload and
   restart boundaries. [C++](sdk-cpp.md), [C#](sdk-csharp.md) and
   [Lua](../sdk/docs/lua.md) explain language-specific exposure and limits.
4. Neutral services: [storage](storage.md), separate [storage metadata](storage-metadata.md),
   [widgets](../sdk/docs/widgets.md), [UI](ui.md), [IPC](ipc.md),
   [network messages](net.md) and [network wire](net-wire.md).
5. Optional extension: [DataCore](datacore.md), [game services](game-services.md)
   and [current evidence/status](game/status.md). The [container contents example](game/container-contents.md#consumer-example-and-discovery) walks through a copied read and provider absence.

## SDK integrator / host — Embed a host

1. [Kernel source kit](../sdk/README.md#build-the-kernel-source-kit) versus
   [checkout build](building.md): platform/toolchain and neutral/game boundaries.
2. [Host/internal C++ API](api.md): `include/sco/`, `Platform`, Start/Tick/Stop;
   this is **not** the plugin C++ wrapper reference.
3. [Architecture](architecture.md): layers, startup, scheduling and limits.
4. [Plugin loader](plugins.md) and [Lua runtime host](../plugins/lua/README.md):
   dependency ordering, discovery, reload and native trust. The game host's
   strict and process-retained compositions: [game host](game/host.md).
5. Host controls: [storage](storage.md), optional host-only [diagnostic sources](diagnostics-sources.md),
   [UI](ui.md), [IPC](ipc.md), [network](net.md), [DataCore](datacore.md)
   and [game-pack opt-in](game-services.md).
6. [Host simulator](building.md#sco-host-sim) and focused tests in
   [building/testing](building.md); [host lessons](framework.md#lessons).
7. Host menu: [`sco.widgets.view`](widgets-view.md), the host-side panel reader and
   click queue for a menu thread. Host-source seam, not a plugin contract.
8. Launchers: [launcher contract](launcher-contract.md) and
   [building a launcher](building-a-launcher.md).

## Game-pack contributor — Check or update a game build

1. [Game pack](game-pack.md) and [service/capability evidence](game/status.md):
   pack/version, checked signatures, pending runtime diagnostics and game acceptance.
2. [Sigcheck](sigcheck.md): setup, output, exit codes and patch-day workflow.
3. [Adding signatures](adding-signatures.md): row ownership, uniqueness and guards.
4. Feature inventories: [ASOP/hangar/ATC](game/asop.md), [world](game/world.md),
   [contracts](game/contracts.md), [actors](game/actors.md),
   [entities](game/entities.md), [events](game/events.md),
   [creative](game/creative.md), [mining](game/mining.md),
   [product features](game/features.md), [offline patches](game/offline.md).
5. [Game service integration](game-services.md): product opt-in and runtime limits.

## Agent / IDE user — Discover the SDK via MCP

1. [Agent and IDE integration](agent-integration.md): kit-first setup (download
   and verify the kit, the two tool profiles, Claude Code, Codex, Cursor, VS Code and
   Copilot CLI configuration, verification and common failures), then the
   source-checkout form for maintainers.
2. [SDK to MCP to plugin](sdk-mcp-tutorial.md): discover a contract, request a
   scaffold, validate manifest/widgets and run the native checker.
3. [MCP server authority](../tools/sco-core-mcp/README.md): fifteen tools by default
   (thirteen when no workflow index is present: six contract tools, seven extended discovery tools including `get_service_status` and
   guide search, and two workflow tools), the six-tool minimal profile (`--minimal-tools`),
   three opt-in development tools, allowlist, provenance, limits and separate
   administrator-owned runner settings.
4. [Reference snapshots](reference-snapshots.md): bind discovery/examples to
   exact source/archive inputs; development previews are not approved releases.

MCP is static discovery by default; the opt-in development tools build and
check plugins on this machine only, never a host or the game.
Client-specific instructions live in the integration guide, not in this index.

## Platform 3.0 and ABI 2 preview

[Write and test a Platform 3.0 plugin](platform-3.md) with the Rust author CLI or the
standalone C header. The source preview targets integration into the SDK 2.5.0
development line; it does not change the current Plugin API 1.x kits. The guide
explains the ABI 2 contract and what the native pilot and component qualification verify.

## Maintainer — Build, contribute, release

<!-- release-block:current-release -->
SDK **2.4.1** (release candidate 1, a pre-release for testing; the final release follows) uses Star Citizen game pack **0.8.1** (checked against Star Citizen
Alpha 4.10.3, build 4.10.200.58746; see [game builds](../docs/game/builds.md)) and plugin ABI **1.1**. Download it from the
[`sdk-v2.4.1-rc.1` release page](https://github.com/scuba-sc/sco-core/releases/tag/sdk-v2.4.1-rc.1) and verify each archive against that release's
`SHA256SUMS`; the [release notes](https://github.com/scuba-sc/sco-core/blob/sdk-v2.4.1-rc.1/docs/releases/sdk-v2.4.1.md) list what changed. The previous release is
[SDK 2.4.0](https://github.com/scuba-sc/sco-core/blob/sdk-v2.4.0/docs/releases/sdk-v2.4.0.md).
<!-- /release-block:current-release -->

1. [Contributing](../CONTRIBUTING.md) and [building/testing](building.md):
   source policy, named tests, CI and product adoption.
2. [Changelog](../CHANGELOG.md) and the release notes and release page named above.
   Keep the SDK/package, plugin ABI and game-pack version coordinates distinct.
3. [Release checklist](legal/release-checklist.md) and
   [release decisions](legal/release-decisions/README.md): candidate versus
   candidate verification versus actual publication; releases are maintainer acts.
4. [Documentation site](../site/README.md): curated public inputs, generation,
   checks and existing Pages publication workflow.
5. [IP policy](../IP_POLICY.md), [third-party notices](../THIRD_PARTY_NOTICES.md)
   and [dependency inventory](legal/third-party-inventory.md).
6. [Design: opt-in runtime MCP](design/runtime-mcp.md): separate implemented
   default-off metadata launcher, historical decisions and outstanding
   Windows/manual acceptance.

### Historical designs and evidence

These are dated plans/audits, not substitutes for current contracts:
[framework plan](framework.md), [service safety](design/service-safety.md),
[service-table lifetime audit](design/service-table-lifetime.md),
[game services](design/game-services.md), [game-world spikes](design/game-world-spikes.md),
[multiplayer/bridges](design/multiplayer.md), [VFS/DataCore](design/vfs-datacore.md),
[release-hardening baseline](legal/release-hardening-baseline.md) and
[plugin-licensing options](legal/plugin-licensing-options.md).
