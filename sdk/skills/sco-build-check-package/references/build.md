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

When the selected Core provides plugin target API support, add `--target-api 1.N` to the Python generator command above. For example, `--target-api 1.0` declares ABI 1.0 in `plugin.ini` and in the native export where present. Pick the oldest minor the plugin can actually run on. If an older generator lacks the flag, advance Core instead of treating a short-table check as proof.

Generated C and C++ exports always use `SCO_PLUGIN_TARGET_API_MINOR`, even without `--target-api`. The macro defaults to `SCO_API_MINOR` unless set before including the SDK headers. For an existing C/C++ plugin, set it with a definition such as `-DSCO_PLUGIN_TARGET_API_MINOR=0` (`/D` on MSVC), use it in handwritten exports, and update `plugin.ini` to match. The header rejects target minors outside `0` through `SCO_API_MINOR`. For existing C# code set the native target in `PluginExports.Query`; Lua uses the manifest alone.

Targeting an older minor does not hide newer declarations, add a provider or make newer calls safe. Check version, the whole member extent and a non-NULL pointer before each optional call, and verify fallback and admission for the intended host.

## Language-specific routes

| Language/kind | Route and limits |
| --- | --- |
| C / C++ | Generator `c` / `cpp`; public headers and SDK CMake helpers; check/install as above. |
| C# | Generator `csharp`; .NET 8 NativeAOT; follow generated publish commands with the actual target RID, then check the native module. CMake development MCP does not run dotnet publish. Preserve ABI layout checks and unmanaged lifetime rules. |
| Rust (experimental ABI 1.x) | Use a kit whose inventory contains `rust/sco-sdk` and `examples/rust_hello`. Follow that kit's `rust/README.md` and target toolchain instructions. The crate exposes raw root-ABI bindings, not a safe wrapper or bindings for other service headers. The ABI 1.x CLI/MCP scaffolder and MCP Rust language filters are not available; adapt the example manually and check the staged native module in full and short-table modes. For Platform 3.0 safe Rust, use the [ABI 2 preview](../../sco-build-abi2-plugin/SKILL.md). |
| Lua | Generator `lua`; no arbitrary `--services`. Native checker checks manifest/entry, not script execution. Run Lua 5.4 syntax plus kit `tools/lua-check.lua` stand-in checks, then an actual host for real behavior. Public Lua bindings do not expose arbitrary C service calls or game mutation. |
| Data | Use a matching canonical example; `kind = data`, no entry/settings. Validate the actual feature's content format, including dedicated DataCore schema/lint checks where applicable. Content indexing is not import proof. |

MCP `generate_plugin_scaffold(id, lang, with_menu, services, target_api)` takes the advertised arguments; require `state: available`. The CLI and MCP share the kit's generator. Use CLI `--target-api 1.N` or MCP `target_api` to declare an older supported minor, and guard optional newer ABI calls. Operator-enabled development tools can build/check CMake projects within their configured roots. `test_plugin_project` requires registered CTest tests; don't invent passing tests when none exist.
