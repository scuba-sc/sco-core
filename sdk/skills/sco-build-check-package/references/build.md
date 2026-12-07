# Language and build routes

Set SDK to the extracted Core development plugin kit (see [input selection](inputs.md)). Set WORK and later CHECKER to verified absolute paths for the isolated workspace and actual checker. Native code runs with the user's rights; the checker is not a sandbox.

```sh
python3 "$SDK/tools/sco-new-plugin.py" --id pilot_probe --lang c --with-menu --out "$WORK/pilot_probe"
cmake -S "$WORK/pilot_probe" -B "$WORK/pilot_probe/build" -DSCO_SDK="$SDK" -DCMAKE_BUILD_TYPE=Release
cmake --build "$WORK/pilot_probe/build" --config Release --target check
cmake --install "$WORK/pilot_probe/build" --config Release --prefix "$WORK/stage"
```

Check each exit code before proceeding. Use `cpp` for C++20; C is C11. On Windows use an x64 developer toolchain and add `-A x64` when selecting a fresh Visual Studio generator. Locate the checker under the build tree (possibly Release/), set CHECKER to that actual executable, and check final staged bytes:

```sh
"$CHECKER" "$WORK/stage/data/plugins/pilot_probe" --no-load
"$CHECKER" "$WORK/stage/data/plugins/pilot_probe" --invoke pilot_probe.ping
"$CHECKER" "$WORK/stage/data/plugins/pilot_probe" --short-tables --invoke pilot_probe.ping
```

The first command performs a folder-level static preflight without loading or executing plugin code. It checks that the plugin folder, manifest and entry file are regular non-symlink paths, validates manifest rules and folder identity, and inventories recognized content for data packs. Data scans skip symlinks/non-regular files, stop at 16 script-directory levels, cap at 4,096 indexed files and 16,384 filesystem entries, and refuse paths beyond platform limits. It does not inspect content syntax. A pass does not establish code safety, binary ABI compatibility, provider availability or runtime compatibility. `--no-load` cannot be combined with `--cap`, `--short-tables` or `--invoke`. The last two commands load native plugin code. Assert exact `pong` replies. The short-root mode does not simulate an older loader's admission, a real service provider or game behavior. Re-run after the last source/manifest edit and after archive extraction.

## Target an older ABI 1.x host

Add `--target-api 1.N` to the Python generator command above. For example, `--target-api 1.0` declares minimum host API 1.0 in `plugin.ini` and the native export where present. Without the flag, this line's scaffolder declares 1.1 for C, C++ and C# and 1.0 for Lua. If your selected generator lacks the flag, use a Core revision that supports it; a short-table check cannot select the target.

Generated C and C++ exports use `SCO_PLUGIN_TARGET_API_MINOR`, which defaults to `SCO_API_MINOR`. For an existing C/C++ plugin, define it before the first SDK include, for example with `-DSCO_PLUGIN_TARGET_API_MINOR=0` or MSVC `/DSCO_PLUGIN_TARGET_API_MINOR=0`. The C++ `SCO_PLUGIN` helper uses it automatically; for a handwritten export, use it for `sco_plugin_info.api_minor`. The header rejects values outside `0` through `SCO_API_MINOR`. For existing C# code, set the exported minor in `PluginExports.Query`; Lua uses the manifest alone. Keep `plugin.ini` aligned with any native export.

The loader rejects a declared major that differs from the host's and a minor above the host's own. A lower target does not hide newer declarations or provide missing services. For optional newer calls, check the required version and the whole member extent before reading the pointer, then check it is non-NULL and handle absence. Verify admission and fallback on the intended host, or label a fixture result as synthetic.

## Language-specific routes

| Language/kind | Route and limits |
| --- | --- |
| C / C++ | Generator `c` / `cpp`; public headers and SDK CMake helpers; check/install as above. |
| C# | Generator `csharp`; .NET 8 NativeAOT; follow generated publish commands with the actual target RID, then check the native module. CMake development MCP does not run dotnet publish. Preserve ABI layout checks and unmanaged lifetime rules. |
| Rust (experimental ABI 1.x) | Use a kit whose inventory contains `rust/sco-sdk` and `examples/rust_hello`. Follow that kit's `rust/README.md` and target toolchain instructions. The crate exposes raw root-ABI bindings, not a safe wrapper or bindings for other service headers. The ABI 1.x CLI/MCP scaffolder and MCP Rust language filters are not available; adapt the example manually and check the staged native module in full and short-table modes. For Platform 3.0 safe Rust, use the [ABI 2 preview](../../sco-build-abi2-plugin/SKILL.md). |
| Lua | Generator `lua`; no arbitrary `--services`. Native checker checks manifest/entry, not script execution. Run Lua 5.4 syntax plus kit `tools/lua-check.lua` stand-in checks, then an actual host for real behavior. Public Lua bindings do not expose arbitrary C service calls or game mutation. |
| Data | Use a matching canonical example; `kind = data`, no entry/settings. Validate the actual feature's content format, including dedicated DataCore schema/lint checks where applicable. Content indexing is not import proof. |

If `generate_plugin_scaffold(id, lang, with_menu, services, target_api)` is offered
over MCP, inspect its advertised schema and require `state: available`. Only `id`
and `lang` are required. Use the optional `target_api` only when the negotiated
schema advertises it; otherwise use the matching SDK CLI's `--target-api 1.N`.
Operator-enabled development tools can build and check CMake projects within
their configured roots. `test_plugin_project` needs registered CTest tests.
