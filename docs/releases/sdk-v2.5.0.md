# sco-core SDK 2.5.0 release notes

These notes describe the SDK 2.5.0 development line, not a published release.
The current source kit is `2.5.0-dev.1`; `sdk-v2.5.0-rc.1` is a candidate
designation, not a published tag. If released, verify the combined archive
`sco-sdk-2.5.0.zip` against that release's `SHA256SUMS`. The release workflow
promotes the archives built on `main` without rebuilding them.

<!-- release-scope:start -->
```json
{"tag":"sdk-v2.5.0","sdk_version":"2.5.0","game_pack_version":"0.8.1","plugin_abi":"1.1","profiles":["core","game-sc","legacy","core-source","host-source-sc"]}
```
<!-- release-scope:end -->

## Compatibility

Plugin ABI 1.1; game pack 0.8.1 for Star Citizen build 4.10.200.58746.
The ABI 1.x layout and host admission rules are unchanged. A plugin built with this kit can
declare an older compatible minor; it must guard optional calls from newer hosts and services.
See [plugin compatibility](../api-v1.md#compatibility).

## What is new

- Core consumers build development packages from the source pin. The `-dev.N` suffix
  identifies an unpublished kit and does not imply a Git tag or release. See the
  [development model](../development-model.md).
- Native C, C++ and C# authors can set a minimum plugin API minor independently
  of the SDK headers. The CLI's `--target-api 1.N` or MCP's `target_api` sets it
  consistently across native exports and manifests; Lua uses its manifest.
  The plugin still checks host table sizes and service versions at runtime.

The complete list is the [`## sdk-v2.5.0` section of the changelog](../../CHANGELOG.md).

## Evidence

The game pack and its last statically checked build are unchanged on this branch.
The SDK changes have synthetic checks only. Not run in game.

## Previous line

[SDK 2.4.0](sdk-v2.4.0.md) is the latest stable release as of 2026-12-06.
[SDK 2.4.1](sdk-v2.4.1.md) has a published pre-release, not a final release.
