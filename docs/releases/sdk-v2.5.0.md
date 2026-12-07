# sco-core SDK 2.5.0 release notes

The combined archive is `sco-sdk-2.5.0.zip`. Once published, verify the archives against
the selected release's `SHA256SUMS`. The release workflow promotes the archives built on
`main` without rebuilding them.

<!-- release-scope:start -->
```json
{"tag":"sdk-v2.5.0","sdk_version":"2.5.0","game_pack_version":"0.9.0","plugin_abi":"1.1","profiles":["core","game-sc","legacy","core-source","host-source-sc"]}
```
<!-- release-scope:end -->

## Compatibility

Plugin ABI 1.1; game pack 0.9.0 for Star Citizen build 4.10.200.58746.
The ABI 1.x layout and host admission rules are unchanged. A plugin built with this kit can
declare an older compatible minor; it must guard optional calls from newer hosts and services.
See [plugin compatibility](../api-v1.md#compatibility).

## What is new

- Core consumers build development packages from the source pin. The `-dev.N` suffix
  identifies an unpublished kit and does not imply a Git tag or release. See the
  [development model](../development-model.md).
- Native C, C++ and C# authors can set a minimum plugin API minor. The scaffolder sets it
  consistently across native exports and manifests; Lua uses its manifest.
- The game pack defines optional C and C++ interfaces for owner-scoped entity
  lifecycle receipts and `game.spatial` 1.1 pose observations. Neither adds C#
  or Lua bindings. The spatial 1.0 prefix, `teleport.spatial` and legacy
  `game.entities` calls are unchanged. Query the service and check each
  method's extent before using it.

See the [Unreleased changelog](../../CHANGELOG.md#unreleased) for the full list.

## Evidence

The game build pin and signature rows are unchanged. The lifecycle fixture
can confirm deletion; the native adapter can only submit a removal attempt
for the matching streamed identity. The spatial fixture supplies coherent
poses; the native tail has no coherent source and cannot return a pose.
Not run in game.

## Previous line

[SDK 2.4.1 release notes](sdk-v2.4.1.md).
