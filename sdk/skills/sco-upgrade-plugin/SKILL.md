---
name: sco-upgrade-plugin
description: "Advance an SCO consumer to a newer Core source revision or host requirement. Use for SDK dependency updates, older-host ABI 1.x targeting or compatibility regressions."
metadata:
  version: "0.2.11"
---

# Upgrade an SCO consumer

Start with [roadmap and SDK planning](../sco-plan-sdk-work/SKILL.md), retaining its goal, public-contract boundary and acceptance record through this task.

Preserve the last known plugin, kit hashes, exact Core and host/product revisions and behavior evidence. In the consumer run `python tools/update_core.py` to move the `external/sco-core` gitlink to Core main, or pass `--rev <commit-or-branch>`. Review the gitlink and regenerated files together. You can exercise a local Core first via `SCO_CORE_DIR`. Build both comparison kits with `sdk/package.py --development` from the selected source revisions, following the [input/evidence rules](../sco-build-check-package/references/inputs.md). Version labels are informational; retain archived hashes only for bytes actually used.

Build a small comparison table for the methods actually used: old/new public declarations and contract IDs, minimum version/member extent, language support, ownership/thread/cleanup rules, stability and available runtime capability. Use each selected Core revision's own catalogue and headers. Compare actual service and host contracts, not SDK version equality.

Prefer additive service prefixes and optional feature fallback. For ABI 1.x use `sco-new-plugin --target-api 1.N` when regenerating, or set `SCO_PLUGIN_TARGET_API_MINOR` for existing C/C++ code, to declare the oldest minor the plugin actually needs. Keep the manifest and native export aligned and guard every newer optional root/service member by version, whole extent and pointer; see [language and build routes](../sco-build-check-package/references/build.md) for C# and Lua. Size guards alone do not lower the loader minimum. Test admission and fallback on the old target as well as behavior on the newer host. ABI 2 is a separate contract, not an ABI 1.x target minor; see the [Platform 3.0 preview](../sco-build-abi2-plugin/SKILL.md). `check_compatibility` compares metadata, not installed provider behavior or release approval.

Create a fresh build tree and stage directory for the new kit, retaining the old package for rollback. Use [build/check](../sco-build-check-package/SKILL.md) and the actual language route; regenerate only into a comparison directory, then adapt intentionally rather than overwriting custom code. Recheck old-host fallback, new-host feature behavior, missing/old/short/NULL service cases as relevant, cleanup and exact command replies. C# layout/RID and Lua binding availability need their own checks.

Recheck final staged and freshly extracted bytes using [packaging](../sco-package-plugin/SKILL.md). Compare the named old/new scenarios on authorized target hosts; otherwise mark host/game gates `not_run`. Prepare manual update/rollback instructions preserving settings and disable markers. A successful source update does not authorize deployment or release.

Deliver the version/source/hash comparison, changed requirements, test matrix, package receipts and unresolved gates. If a regression is in the public SDK or its docs, retain the minimal evidence for a [gap report](../sco-report-sdk-gap/SKILL.md).
