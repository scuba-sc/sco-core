---
name: sco-upgrade-plugin
description: "Advance an SCO consumer to a newer Core source revision or host requirement. Use for SDK dependency updates, older-host ABI 1.x targeting or compatibility regressions."
metadata:
  version: "0.2.11"
---

# Upgrade an SCO consumer

Start with [roadmap and SDK planning](../sco-plan-sdk-work/SKILL.md), retaining its goal, public-contract boundary and acceptance record through this task.

Preserve the last known plugin, the kit it actually used, exact Core and host/product revisions, and behavior evidence. Treat that kit as historical evidence, not a development dependency. If the original kit is unavailable, rebuild its known source with that revision's supported packager and label the result as a reconstruction, not the original archive. Mark a missing or unknown baseline explicitly.

For a consumer with an `external/sco-core` gitlink and `tools/update_core.py`, run `python tools/update_core.py` to move to Core main, or pass `--rev <commit-or-branch>`. Review the gitlink and regenerated files together. If the consumer supports `SCO_CORE_DIR`, use it to exercise a local Core first. For a standalone author, select the new Core checkout directly. Build the new kit with `sdk/package.py --development` from that selected checkout, following the [input/evidence rules](../sco-build-check-package/references/inputs.md). Version labels are informational; record hashes only for bytes actually used.

Build a small comparison table for the methods actually used: old/new public declarations and contract IDs, minimum version/member extent, language support, ownership/thread/cleanup rules, stability and available runtime capability. Use each selected Core revision's own catalogue and headers. Compare actual service and host contracts, not SDK version equality.

Prefer additive service prefixes and optional feature fallback. To regenerate an ABI 1.x example targeting an older host, run this from the extracted SDK root:

```sh
python tools/sco-new-plugin.py --id pilot_probe --lang c --target-api 1.0 --out ../pilot_probe-comparison
```

Choose the oldest minor the plugin actually needs. For existing C/C++ code set `SCO_PLUGIN_TARGET_API_MINOR` instead. Keep the manifest and native export aligned and guard every newer optional root/service member by version, whole extent and pointer; see [language and build routes](../sco-build-check-package/references/build.md) for C# and Lua. Size guards alone do not lower the loader minimum. Test admission and fallback on the old target as well as behavior on the newer host. ABI 2 is a separate contract, not an ABI 1.x target minor; see the [Platform 3.0 preview](../sco-build-abi2-plugin/SKILL.md). `check_compatibility` compares metadata, not installed provider behavior or release approval.

Create a fresh build tree and stage directory for the new kit, retaining the old package for rollback. Use [build/check](../sco-build-check-package/SKILL.md) and the actual language route; regenerate only into a comparison directory, then adapt intentionally rather than overwriting custom code. Recheck old-host fallback, new-host feature behavior, missing/old/short/NULL service cases as relevant, cleanup and exact command replies. C# layout/RID and Lua binding availability need their own checks.

Recheck final staged and freshly extracted bytes using [packaging](../sco-package-plugin/SKILL.md). Compare the named old/new scenarios on authorized target hosts; otherwise mark host/game gates `not_run`. Prepare manual update/rollback instructions preserving settings and disable markers. A successful source update does not authorize deployment or release.

Deliver the version/source/hash comparison, changed requirements, test matrix, package receipts and unresolved gates. If a regression is in the public SDK or its docs, retain the minimal evidence for a [gap report](../sco-report-sdk-gap/SKILL.md).
