# Roadmap and direction

sco-core is the SDK that Star Citizen offline mods are built on. This page separates
published releases, what exists on the SDK <!--rv:sdk_version-->2.5.0<!--/rv--> development line,
and draft work. A contract or passing synthetic check is not evidence that a feature
works in game. See [game capability status](game/status.md).

## Release status

<!-- release-block:current-release -->
SDK **2.5.0** (candidate 1 designated for testing) uses Star Citizen game pack **0.8.1** (checked against Star Citizen
Alpha 4.10.3, build 4.10.200.58746; see [game builds](../docs/game/builds.md)) and plugin ABI **1.1**.
If published, download from the [`sdk-v2.5.0-rc.1` release page](https://github.com/scuba-sc/sco-core/releases/tag/sdk-v2.5.0-rc.1) and verify the archives
against its `SHA256SUMS`. See the [release notes](../docs/releases/sdk-v2.5.0.md) and the
[SDK 2.4.1 notes](../docs/releases/sdk-v2.4.1.md) for the preceding line.
<!-- /release-block:current-release -->

As of 2026-12-06, [SDK 2.4.0](https://github.com/scuba-sc/sco-core/releases/tag/sdk-v2.4.0)
is the latest stable release and [SDK 2.4.1 RC 1](https://github.com/scuba-sc/sco-core/releases/tag/sdk-v2.4.1-rc.1)
is a pre-release. SDK 2.5.0 has not been published. The [2.4.0 roadmap](roadmap-2.4.0.md)
records that earlier milestone.

## How to read status

Each capability is tracked on four separate axes. A passing build, a mock or a
resolved signature never stands in for the last one.

| Axis | Question it answers |
|---|---|
| Contract | Is there a versioned table in a public header, with documented rules? |
| Implementation | Does a backend exist: synthetic (tests and mocks), static-checked native, or none? |
| Availability | Is it on by default, off by default (opt-in), or unavailable? |
| Evidence | Synthetic tests, a static signature check against the checked game build, or a recorded in-game run? |

**Fail-closed** means a service whose native backend is not grounded answers
`SCO_UNAVAILABLE` and installs no guessed hook. A plugin queries the table,
checks the capability and degrades cleanly. Features with only synthetic or
static evidence are marked Not run in game.

## What exists

sco-core puts the game's internals behind one versioned plain-C interface, so a
mod targets sco-core instead of a game build, and a game patch is fixed once
here instead of in every mod.

| Layer | What you use |
|---|---|
| Plugin ABI | [`sco_api.h`](../include/sco_api.h), version 1.1. It only grows: a plugin built today loads on later 1.x hosts. |
| Languages | C, header-only [C++20](sdk-cpp.md), [C# (.NET 8, NativeAOT)](sdk-csharp.md), sandboxed [Lua](../sdk/docs/lua.md), [data packs](../sdk/docs/data-packs.md) with no code, and experimental [Rust bindings](../sdk/rust/README.md). |
| Host services | Storage (SQLite), widgets and UI, settings, DataCore files and packs, local IPC, private-session messages. |
| Game pack | Optional `game.*` service tables for Star Citizen on the checked build. See [game services](game-services.md). |
| Agent and IDE discovery | A read-only stdio MCP server in the combined kit: search the API, read contracts and examples, check compatibility, validate a manifest, generate a plugin scaffold. See [agent integration](agent-integration.md) and the [SDK and MCP tutorial](sdk-mcp-tutorial.md). |
| Out-of-game testing | `sco-plugin-check` runs a plugin against a rule-enforcing stand-in host. The [scuba-engine](https://github.com/scuba-sc/scuba-engine) studio hosts plugins against mock game services. Mock results are not gameplay evidence. |
| Launchers | A reference launcher in the core kit, with the [launcher contract](launcher-contract.md) and [building a launcher](building-a-launcher.md). |

Agents: start with the [planning skill](../sdk/skills/sco-plan-sdk-work/SKILL.md).
The MCP server's `--minimal-tools` option selects a six-tool profile for constrained clients.
[Defaults readiness](defaults-readiness.md) lists what each experimental backend
needs before it can default on.

## What is in SDK <!--rv:sdk_version-->2.5.0<!--/rv--> development

- **Build against one selected Core source.** sc-offline, sc-mp and scuba-engine
  build from their `external/sco-core` gitlink. Use `tools/update_core.py` in the
  consumer to move it, `SCO_CORE_DIR` to iterate against a local Core tree and
  `sdk/package.py --development` when you need a kit. SDK labels identify source
  and output, not compatibility gates. See the [development model](development-model.md).
- **Target an older ABI 1.x host without older headers.** Set
  `SCO_PLUGIN_TARGET_API_MINOR` in C/C++, use the C# `PluginExports.Query` overload
  or pass `--target-api 1.N` to the scaffolder. Lua declares the target in
  `plugin.ini`. Check the service version, capability and whole member extent
  before calling optional extensions. See [compatibility](api-v1.md#compatibility).
- **Game pack <!--rv:game_pack_version-->0.8.1<!--/rv--> and build
  <!--rv:game_build-->4.10.200.58746<!--/rv-->.** Static locator checks do not
  establish gameplay behavior. See [game pack evidence](game-pack.md#verified-game-builds).
- **Drafts on the line.** SDK skills and an ABI 2 authoring preview
  ([#352](https://github.com/scuba-sc/sco-core/pull/352)), host-granted loopback
  datagram endpoints ([#354](https://github.com/scuba-sc/sco-core/pull/354)), and
  owner-scoped entity lifecycle and spatial observations
  ([#355](https://github.com/scuba-sc/sco-core/pull/355)) are separate reviews,
  not claims of shipping or game acceptance. Platform 3.0's Rust runtime and
  SDK introduce ABI 2 alongside ABI 1.x, not as a replacement.

The [changelog](../CHANGELOG.md) and [development-line notes](releases/sdk-v2.5.0.md)
track source changes. The [2.4.1 notes](releases/sdk-v2.4.1.md) retain the previous
candidate's history. Native opt-ins and default-off capabilities are tracked in
[defaults readiness](defaults-readiness.md).

## Consumers

The consumer source pin is reproducible even when the repositories are at different
review stages. See the [development model](development-model.md) and check each
consumer's committed gitlink before describing what it has adopted.

- **sc-offline:** [Issue #183](https://github.com/scuba-sc/sc-offline/issues/183) has synthetic
  VPN-range coverage; Windows firewall behavior and in-game join acceptance are
  open.
- **scuba-engine:** the native runtime builds for Windows and Linux; the native
  editor is Windows-only. Browser Studio and the portable developer tools are
  separate. The Studio MCP bridge of the published scuba-engine has 16 tools.
- **sc-mp:** integration PRs #14 to #18 and #20 are merged. Windows and Linux CI
  run a synthetic relay and host context. Current draft work separates local
  co-presence and rules authority. It does not establish durable recovery,
  an in-game authority bridge or in-game co-presence.
- **Core parity:** [issue #302](https://github.com/scuba-sc/sco-core/issues/302)
  is open for valid-input parity across all signature rows. The bounds-check
  work landed in [PR #304](https://github.com/scuba-sc/sco-core/pull/304), merge
  commit `7ee83fa95680aa482d8b160987b472547a67b888`.

## Next

Open acceptance and implementation work:

1. **Owner-run acceptance:** test the exact SDK candidate and game build in a
   game session before promoting any capability's evidence level.
2. **Zone lookup beyond the player's chain.** Travel to another planet or moon by
   name needs one new engine row (child enumeration or a zone-by-name lookup)
   that Core does not have. Not implemented. See the [design note](design/zone-lookup.md).
3. **Plugin catalogue signing key.** The reference launcher's catalogue client
   checks a signed index against a trust root. The shipped trust root is empty
   because no production signing key exists, so a catalogue works from a local
   folder only and every entry lands disabled. Adding a key is a release-time act
   of the project owner, not a code change.
4. **A Rust host.** Track Platform 3.0 separately from the ABI 1.x release line.
   The reference launcher is Rust; the current in-game host and menu are C++.
   Platform 3.0 will qualify portable third-party Wasm plugins behind the host's
   capability boundary with the pinned Wasmtime adapter. Native plugins stay
   supported; Wasmtime is not a default dependency. On first explicit enable,
   the launcher will offer a verified prebuilt bundle for the exact platform
   and host ABI before game startup, then reuse it. The bundle includes the
   runtime built from locked dependencies and the applicable licence notices.
   The same bundle can be verified and imported offline, without player-side
   Cargo or a system-wide install. Support will not be promoted until a useful
   plugin works end to end and its opt-in cost has been measured. The existing
   Wasmtime redistribution approval does not authorize a release.
5. **Out-of-game certification:** a complete suite across the bundled plugins,
   mock providers, scenario runner and refusal paths.
6. **Core valid-input parity** for #302, then native expansion: container
   traversal, spatial and zone conversion, multi-hit raycasts, mission and economy
   catalogues, and seated actor and crew persistence.
7. **A first-time-contributor dry run:** follow the source-to-plugin and
   published-kit-to-plugin instructions, then fix the friction they expose.

Follow the linked issues; the project owner records and decides game acceptance.
The [interactive 2.4.0 roadmap](https://scuba-sc.github.io/sco-core/roadmap/)
is a historical view of that milestone.

## Optional community multiplayer

SDK <!--rv:sdk_version-->2.5.0<!--/rv--> is a development line. Its `sco.net`
service provides bounded, authenticated private-session messaging under host
control. It does not encrypt traffic, open a public socket for plugins, or
establish a shared world. The optional local datagram work is separate:
a host-selected same-PC endpoint is not a public connection or proof of delivery.
Plugin API 1.x and the separate Platform 3.0 ABI 2 require their own qualification.

For optional community internet sessions, the project owner selected **route B**
for design and lab qualification: a separate multiplayer program makes the
authenticated, encrypted outside-game connection after explicit Join. The game
stays confined to loopback, LAN and private/VPN ranges under Rule 11. LAN or a
private VPN remains the private option; direct public game-process access
(option A) stays deferred. No public service or wider playtest is authorized.

Route B should be straightforward to install and join, reconnect reliably, and
explain failures clearly. It must behave well with loss, latency and slow peers.
KCD:MP is a benchmark for player experience and polish only, never a source.
Before proposing wider playtests, the lab must measure join and reconnect,
tail latency, jitter, and queue/drop behavior under those conditions. See the
[multiplayer roadmap draft](https://github.com/scuba-sc/sc-mp/pull/34).

The SDK supplies reusable transport and lifecycle contracts; products own
Host/Join, discovery and network policy. A relay forwards messages; only the rules host can
commit a named shared outcome. Mode policy and world persistence stay outside
the SDK. The offline profile works without any network service. No connection to
official game services, anti-cheat bypass, telemetry or account tampering is in
scope. Current multiplayer evidence is synthetic or headless. Not run in game.

## Contribute

| You want to | Start here |
|---|---|
| Write your first plugin | [Start a plugin](getting-started.md), then [plugins](plugins.md) and the [plugin rules](../sdk/docs/plugin-rules.md) |
| Discover a contract and scaffold a plugin | The bundled MCP server and the [SDK and MCP tutorial](sdk-mcp-tutorial.md) |
| Test without the game | scuba-engine mock services; mock results are not gameplay evidence |
| Build and test the core | [Building and testing](building.md) and [CONTRIBUTING](../CONTRIBUTING.md) |
| Ask for a capability the SDK lacks | Open an issue with the SDK gap template. Say what your plugin needs, not how the game does it. Do not upload game files, dumps, mod binaries or leaked source. |
| Add or fix a signature row | [Adding a signature](adding-signatures.md) and [sigcheck](sigcheck.md) |
| Improve docs, examples or tests | Any guide in [docs by audience](README.md). Every SDK example must build and pass `sco-plugin-check`. |
| Report what you saw in game | An issue with the game build, the plugin, what you did and what happened |
| Use an AI agent | Point it at the bundled MCP server; it reads recorded contracts and never touches the game |

Contributions follow [IP_POLICY.md](../IP_POLICY.md): no game files, dumps or
leaked code, and you must have the right to contribute what you send.

## Scope

Offline only: no connection to Cloud Imperium Games' servers, no anti-cheat
circumvention, no telemetry and no accounts. See the
[plugin rules](../sdk/docs/plugin-rules.md). sco-core is an independent project,
not affiliated with or endorsed by Cloud Imperium Games or Roberts Space Industries.
