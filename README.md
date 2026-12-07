# sco-core

sco-core is the mod framework and SDK under [sc-offline](https://github.com/scuba-sc/sc-offline), the Star Citizen offline mod.

sco-core puts the game's internals (addresses, file formats, engine calls) behind one versioned plain-C plugin interface. Mods target sco-core, not a game build, so when a patch breaks something it gets fixed once here instead of in every mod.

Consumer agents: start with the [SDK workflow skills](docs/agent-workflows.md) for building, debugging, packaging, upgrading and reporting public SDK gaps.

Core and product contributors: see the [shared development model](docs/development-model.md) for source pins, development kits and ABI compatibility.

[![test](https://github.com/scuba-sc/sco-core/actions/workflows/test.yml/badge.svg)](https://github.com/scuba-sc/sco-core/actions/workflows/test.yml)
[![cmake](https://github.com/scuba-sc/sco-core/actions/workflows/cmake.yml/badge.svg)](https://github.com/scuba-sc/sco-core/actions/workflows/cmake.yml)
[![sdk](https://github.com/scuba-sc/sco-core/actions/workflows/sdk.yml/badge.svg)](https://github.com/scuba-sc/sco-core/actions/workflows/sdk.yml)

**SDK reference:** <https://scuba-sc.github.io/sco-core/>

## Who it is for

- **Mod authors:** write a plugin in C, C++20, C# (NativeAOT, so players need no .NET), sandboxed Lua, or as a data pack with no code. Experimental raw Rust bindings are included from SDK 2.4.1 ([Rust support](sdk/rust/README.md)).
- **Products** such as sc-offline: build sco-core in and ship features as built-in plugins on the same interface.
- **Patch-day maintainers:** check a new game build without starting the game.

## What you get

- **A stable ABI:** [`sco_api.h`](include/sco_api.h), version 1.1. Version 1 only grows. To support an older 1.x host, [declare its minor and guard optional calls](docs/api-v1.md#compatibility).
- **Game-neutral host services:** storage (SQLite), retained widgets, UI and hotkeys, typed settings, local IPC and private-session messages.
- **Optional Star Citizen extension:** DataCore patches and game services for actors, actor stats, vehicles, world, entities, events and more. [Game capability status](docs/game/status.md) lists the contract, availability and evidence of every `game.*` table. Services with only synthetic or static evidence are marked Not run in game.
- **Native fault handling and hot reload:** on Windows, host-entered plugin calls are guarded, so a fault is attributed to a plugin and its registrations are withdrawn. That is not recovery: native plugins run in-process with the game's rights, raw service calls and your own threads are not guarded, and after a native fault you restart the game. Eligible plugins reload while the game runs. [Guard limits and restart rules](docs/plugins.md#crash-containment).

## Quick start: write a plugin

<!-- release-block:current-release -->
SDK **2.5.0** (candidate 1 designated for testing) uses Star Citizen game pack **0.8.1** (checked against Star Citizen
Alpha 4.10.3, build 4.10.200.58746; see [game builds](docs/game/builds.md)) and plugin ABI **1.1**.
If published, download from the [`sdk-v2.5.0-rc.1` release page](https://github.com/scuba-sc/sco-core/releases/tag/sdk-v2.5.0-rc.1) and verify the archives
against its `SHA256SUMS`. See the [release notes](docs/releases/sdk-v2.5.0.md) and the
[SDK 2.4.1 notes](docs/releases/sdk-v2.4.1.md) for the preceding line.
<!-- /release-block:current-release -->

To develop against this checkout, build a kit with `python3 sdk/package.py --development --profile legacy --out dist`
from clean Core source. To use a published kit, choose a tag actually listed under
[Releases](https://github.com/scuba-sc/sco-core/releases) and verify its archive. The
[first-plugin walkthrough](docs/getting-started.md) covers both paths. Extract the combined kit, then:

```sh
cd sco-sdk-<version>
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release
cmake --build build --config Release
cmake --install build --config Release --prefix out
out/bin/sco-plugin-check out/data/plugins/hello --invoke hello.wave "Pilot One"
```

`sco-plugin-check` runs your plugin against a host that enforces the plugin rules, without the game. Next: [SDK README](sdk/README.md) and the [SDK reference site](https://scuba-sc.github.io/sco-core/).

## Quick start: build and test the core

```sh
git clone https://github.com/scuba-sc/sco-core.git && cd sco-core
cmake -S . -B build && cmake --build build --config Release
ctest --test-dir build -C Release --output-on-failure
```

Linux, macOS and Windows (MSVC). Sanitizer runs, options and CI: [Building and testing](docs/building.md).

## Documentation

| Start here | For |
|---|---|
| [Start your first plugin](docs/getting-started.md) | New author: build or verify a kit, rename, build, check and deploy |
| [Use the API safely](docs/README.md#plugin-api-consumer--use-the-api-safely) | Plugin ABI, contract authority and language/service guides |
| [Embed a host](docs/README.md#sdk-integrator--host--embed-a-host) | SDK integrator: host kit, lifecycle, simulator and controls |
| [Check or update a game build](docs/README.md#game-pack-contributor--check-or-update-a-game-build) | Game-pack contributor: signatures, guards and evidence |
| [Discover via MCP](docs/README.md#agent--ide-user--discover-the-sdk-via-mcp) | Agent/IDE user: read-only SDK discovery |
| [Build, contribute, release](docs/README.md#maintainer--build-contribute-release) | Maintainer: tests, release/decision evidence and publication |
| [Roadmap and direction](docs/roadmap.md) | Stable release status, current integration gaps, next horizon and how to contribute |
| [Curated docs index](docs/README.md) | All six audience paths plus historical evidence |

## Scope

The game remains offline from official services: it never connects to Cloud Imperium Games' servers or sends public internet traffic. Today's private multiplayer uses LAN or a private VPN. In [route B lab qualification](docs/roadmap.md#optional-community-multiplayer), a separate outside-game program handles the community connection; the game's only handoff to that program is a same-PC loopback endpoint. No public service or wider playtest is authorized. Cheating and anti-cheat circumvention remain out of scope: [plugin rules](sdk/docs/plugin-rules.md).

## License

GPL-3.0-only ([LICENSE](LICENSE)); no linking exception ([decision](docs/legal/release-decisions/2026-10-11-plugin-licence.md)). Vendored code and its notices: [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Provenance policy: [IP_POLICY.md](IP_POLICY.md).

sco-core is an independent project, not affiliated with, endorsed by or sponsored by Cloud Imperium Games or Roberts Space Industries. Star Citizen® is a trademark of Cloud Imperium Rights LLC, named here only to say which game the optional game pack works with.
