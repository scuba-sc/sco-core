---
name: sco-build-abi2-plugin
description: "Documentation preview for native Platform 3.0 (ABI 2) plugin authoring in Rust or C11. Requires a separate source revision with the Platform SDK, tools and synthetic host; not the ABI 1.x plugin.ini workflow."
metadata:
  version: "0.2.11"
---

# Write and test an ABI 2 plugin (Platform 3.0 preview)

This branch includes the workflow text only. Its development kits do not contain the Platform 3.0 SDK, `sco` authoring CLI, `sco-host`, or C example. Select a public Core revision that contains the Platform sources and the tools needed for your language. If none is available, report that authoring or execution is blocked; do not substitute an ABI 1.x kit.

Use the [source selection and evidence rules](../sco-build-check-package/references/inputs.md). The prototype route targets Windows x64 with MSVC and the Rust toolchain selected by the Platform checkout; it uses CMake for C. Platform 3.0, the SDK version, native ABI 2.0, the plugin version and each interface version are different coordinates. ABI 2 uses `sco-extension.toml` and `sco_extension_query`; do not use the ABI 1.x scaffolder, `plugin.ini`, `SCO_PLUGIN_TARGET_API_MINOR` or `sco-plugin-check` for this route.

## Verify the preview commands against your Core revision

Build the Platform authoring tools from the selected revision following that checkout's build instructions. Use its `sco` (the `sco-cli` crate), not the legacy discovery executable of the same name, and its matching `sco-host`. Check `sco new --help`, `sco build --help`, `sco check --help` and `sco test --help` on the actual executable; use only commands and flags documented for that revision. The Rust sequence below is a prototype example, not evidence for an extracted author kit, CLI/MCP parity or other platforms. The documented C prototype used a separate CMake build and the synthetic host, not the four authoring CLI commands.

## Scaffold, build, check and test

If the selected revision supports this sequence, run it from an empty project directory. Put the selected `sco` on `PATH`; set `SCO_ABI2_SDK` to the absolute path of its `platform/crates/sco-sdk` and `SCO_ABI2_HOST` to its matching host executable (PowerShell):

```powershell
sco new --id hello --sdk $env:SCO_ABI2_SDK
sco build
sco check --built
sco test --host $env:SCO_ABI2_HOST --report ../hello-first-load.json
```

These two environment variables are shell conveniences for the explicit CLI arguments, not settings the tools read. Use a previously absent report path. Stop at a failed command and retain the observed stage and cause.

| Action | Inspect |
| --- | --- |
| `new` | An ABI 2 manifest, a standalone Rust `cdylib` project and Cargo lock, and the generated first-load case. No compilation or load has occurred. Adapt the safe `sco-sdk` starter. |
| `build` | The locked Windows MSVC x64 build, the actual manifest-selected staged entry and its receipt/digest. Do not select a DLL by suffix or modification time. |
| `check --built` | Static manifest, selected SDK/target, current receipt and exact staged payload. Plain `check` does not require a build. Neither command loads the plugin. |
| `test` | The case installs verified payload bytes into a scratch store, resolves the synthetic profile and runs a separate host with native admission for the selected archive digest. Read the host report, not just the exit code. |

For **C11**, use a C scaffold only if the selected revision documents both generation (for example `sco new --lang c`) and the matching C build/check/test route. Otherwise, if the selected revision contains `platform/examples/hello-c` and `platform/include/sco_abi2.h`, use its documented CMake example with a separate build directory:

```powershell
cmake -S <hello-c-source> -B <build-dir> -A x64 -DSCO_ABI2_INCLUDE_DIR=<header-dir>
cmake --build <build-dir> --config Release --target hello_c
```

Replace the placeholders with your paths. If you installed the Python `cmake` package, you can use `python -m cmake` in place of `cmake`. Use the `c-plugin` synthetic scenario documented by that checkout to prove its C example resolves, loads and retires. A result for the example cannot stand in for a modified author plugin; if the chosen revision cannot run the new plugin's case, report its build and the missing execution evidence separately.

## Keep the boundary intact

- **Rust:** use the SDK's plugin macro and callback-scoped `Host`. Acquire typed interfaces, explicitly close resources and release leases through the owning host, and handle refusals. Do not expect Rust `Drop` to perform host cleanup or a caught unwind to contain native crashes or aborts.
- **C:** export the single unmangled query with `SCO_ABI2_EXPORT` and use `SCO_ABI2_CALL` on ABI entry points. Return an immutable descriptor with the manifest identity and four lifecycle callbacks. Use the selected revision's public header and sized records. Check the advertised host version and whole-member extent before reading an optional function pointer, then check it is non-NULL. Do not copy beyond the advertised extent or include internal provider or kernel headers to obtain a missing service.
- **Both:** call on the required host lane and lifecycle phase; keep callback state per instance and valid through retirement. Acquire the declared interface and call through the host, never a cached provider pointer. Respect caller-owned buffers, lengths and numeric ABI results; copy diagnostic text in the same callback frame/thread before cleanup or another ordinary host call replaces it. Optional absence needs a tested fallback; required absence should refuse, not appear to work.

## Deliver evidence, not a readiness claim

Prove the starter's KV write/readback (`hello.ready=ready`, an INFO observation in the prototype) or your authored case's exact behavior. Check the actual loaded artifact digest, owner activation, bound interface/provider, expected result, retirement, module release and outstanding work. When testing a refusal or degraded route, assert that specific result and phase; a zero host exit or a diagnostic string alone is insufficient. Record the exact Core/CLI/host, target, commands, build and host receipts, and gaps. Native plugins execute with the host's rights; digest admission is not a sandbox. Label this evidence synthetic; **not run in game**.
