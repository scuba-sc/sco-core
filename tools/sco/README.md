# sco SDK discovery server

`sco` is one Rust binary that serves the read-only SDK discovery tools of
[`tools/sco-core-mcp/server.py`](../sco-core-mcp/server.py) over MCP on stdin and
stdout. The minimal profile has six catalogue tools for finding symbols, checking
capabilities and compatibility, listing services, and reading examples. The default
profile adds service status, the native index, manifest and widget checks, plugin
scaffolds, and guides (13 tools), plus two workflow tools when a matching index
is loaded (15). The [tool reference](../sco-core-mcp/README.md#tools-and-explicit-allowlist)
describes their arguments. The three project tools are not served.

The official MCP Rust SDK (`rmcp`) sits behind a frame guard that keeps the Python
server's wire behavior, including its framing, request IDs, and protocol errors,
with the differences listed below.

The release build embeds the SDK catalogue, workflow index, and repository files
used by the tools. That binary needs no Python, source checkout, or catalogue
path at run time.

## Install

Run from the repository root. The build needs Git, Python 3, Clang with an x64
C11 compiler environment, and Rust 1.99.0 via rustup. `build.py` generates the
catalogue and workflow index from the checkout's files in `tools/sco/target/embed/`
and labels them with the commit that `HEAD` names, then builds the release binary
with them and the repository data embedded. Uncommitted edits are embedded under
that commit's label, so build from a clean checkout when the binary has to match
the commit. For parity checks it also writes `tools/sco/target/kit/` with copies
of the two files and a matching `sdk-guides.json`.

Setup copies the binary to `~/.local/bin` and registers it with Claude Code,
Codex, OpenCode, and OMP where their config files exist. Put `~/.local/bin` on
`PATH` for the last step. On Windows the binary is `sco.exe`.

```sh
python tools/sco/build.py
tools/sco/target/release/sco setup
sco doctor
```

The binary records the build machine's dependency source paths in standard Rust
panic locations; rebuild with path remapping before distributing it.

## Commands

| Command | What it does |
|---|---|
| `sco` | Print usage and the list of commands, then exit. It does not start the server. `sco help`, `sco -h`, and `sco --help` do the same. |
| `sco mcp` | Serve SDK discovery over stdio for an MCP client. |
| `sco setup [--home DIR] [--dry-run] [--no-install]` | Install and register the server. `--no-install` registers the running executable without copying it. `--dry-run` reports changes without installing, editing configs, or creating backups. |
| `sco doctor [--home DIR]` | Check each installed agent's registration and ask the matching command for its tool list. |
| `sco --version` or `sco -V` | Print `sco <version>`. With embedded data, also print `SDK <sdk_version> (source <source_sha>)` on a second line. |

Each command accepts `-h` or `--help`. Help and version go to stdout and exit 0;
an unknown command or invalid arguments are diagnosed on stderr and exit 2.
For setup and doctor, `--home DIR` overrides `USERPROFILE` on Windows or `HOME`
elsewhere. It selects both the config files and the `.local/bin` directory.

### MCP flags

| Flag | Effect |
|---|---|
| `-h`, `--help` | Show usage. |
| `--catalogue PATH` | Use this file, else `SCO_CORE_CATALOGUE`, else the embedded catalogue. A selected empty path, or no catalogue in a build without embedded data, is refused: `--catalogue or SCO_CORE_CATALOGUE is required`. |
| `--repo-root DIR` | Use this checkout or SDK kit instead of the embedded root. Without this flag, the embedded catalogue uses its embedded root; a catalogue selected by path or environment has no root. |
| `--minimal-tools` | Offer only the six catalogue tools. Either compatibility alias or a nonempty `--workflows` path gives `--minimal-tools cannot be combined with extended/workflow options`. |
| `--extended-tools`, `--workflow-tools` | Compatibility aliases: the default profile already includes extended discovery. The two workflow tools still need a valid, matching index. |
| `--workflows PATH` | Read this workflow index. Otherwise use the embedded index with the embedded catalogue, or `sdk-workflows.json` beside an on-disk catalogue. A `--repo-root` override does not change that choice. |
| `--guides PATH` | Read this guide index. Without the flag, use `sdk-guides.json` beside an on-disk catalogue if present; otherwise build the sections in memory on first use from the available root. |

A catalogue that cannot be opened or validated stops the server with exit 1. A
missing or invalid workflow index disables only `list_workflows` and `get_workflow`.

`--catalogue`, `--repo-root`, `--workflows`, and `--guides` name files and
folders you trust, as with the Python server. The containment and no-symlink
checks on what the tools read from disk are best effort on a stable tree; they
are not race-free against a process that changes the tree while the server
runs. The embedded root is never read from disk.

`sco mcp --help` keeps the Python server's usage and help text, including its
description of project tools and Python generators. `sco` does not run those
generators or offer the project tools. The parser recognizes `--enable-dev-tools`,
`--project-root DIR` (repeatable), `--plugin-check PATH`, `--cmake PATH`,
`--ctest PATH`, `--cmake-generator NAME`, `--cmake-platform NAME`, `--sco-sdk DIR`,
`--dev-timeout SECONDS`, and `--dev-output-limit BYTES`. Without a project root,
nonempty development settings or nondefault limits (600 seconds and 32768 bytes
are the defaults) give `development tool options need at least one --project-root`.
`--enable-dev-tools` without a root gives `--enable-dev-tools needs at least one --project-root`.

After the catalogue choice and minimal-profile flags have been checked,
`sco mcp --project-root DIR` exits 2 with this message instead of starting:

```text
sco: the project tools (run_plugin_check, build_plugin_project, test_plugin_project) are served only by the Python server: python tools/sco-core-mcp/server.py --project-root <dir>
```

When using the Python server, supply its catalogue via `--catalogue` or
`SCO_CORE_CATALOGUE` as well as the project directory.

## Agent registration

Setup adds or replaces one root `sco-core` entry in each existing config file.
A missing file is treated as an agent that is not installed and is left alone.
In the table, `<binary>` is the installed binary's full path, or the running
binary's full path with `--no-install`. A dry run checks the same path that setup
would register, including when `--dry-run` and `--no-install` are combined.

| Agent | Config file under your home | Entry |
|---|---|---|
| Claude Code | `.claude.json` | `mcpServers["sco-core"] = {"type":"stdio","command":"<binary>","args":["mcp"],"env":{}}` |
| Codex | `.codex/config.toml` | `[mcp_servers.sco-core]` with `command = "<binary>"` and `args = ["mcp"]` |
| OpenCode | `.config/opencode/opencode.json` | `mcp["sco-core"] = {"type":"local","command":["<binary>","mcp"]}` |
| OMP | `.omp/agent/mcp.json` | `mcpServers["sco-core"] = {"type":"stdio","command":"<binary>","args":["mcp"],"env":{}}` |

Only a key named `sco-core` in one of the listed MCP containers or in Claude
Code's `projects.<path>.mcpServers` counts as a registration.
Setup writes the root entry even if a project has its own entry; it reports the
shadowing entry but leaves it alone. Doctor requires exactly one registration
and it must be at the root. Keys named `sco-core` elsewhere do not count.

Setup leaves the rest of each file unchanged. Before replacing a file, it saves
the original beside it as `<file>.bak-sco-<UTC timestamp>` (`yyyymmddThhmmssZ`).
If that name exists, it appends `.1`, `.2`, and so on. A second run with the
same binary and unchanged configs changes nothing and creates no backups.

Run setup while the agents are idle. It rechecks the file's contents immediately
before replacing it and retries up to three times if they changed. Another
writer can still lose an edit made between that last check and the replacement.

On Windows, the replacement and the backup take their permissions from the
folders that contain them, as with the agents' own rewrites; a file that had its
own narrower access list loses it. On Unix, the replacement keeps the original
file's mode bits, and the backup keeps only the owner's read and write bits. On
both, the owner, group, and any access list of the new files come from the
process and the folder, not from the original file.

To undo a registration, restore the backup or delete the root `sco-core` entry.
Restoring a backup also discards any later edits to that file, and on Unix
removes group and other access from it.

**Setup output.** Each agent gets one line: its name, an outcome (`updated`,
`already current`, `would update`, `configuration missing`, or `refused`), and
the config path. A changed file's line includes the backup name; a refusal
includes its reason. Missing configs are not failures. Setup exits 0 unless a
registration is refused or setup itself fails, in which case it exits 1.

**Doctor output.** Doctor prints `<agent>: ok: <detail>` or
`<agent>: not ok: <detail>`. A missing config is `ok: not installed`. For a
present config, doctor requires the registration to point to the installed
`~/.local/bin` binary for the selected home. It checks that the binary exists,
performs the MCP handshake, and compares the returned tool names and their
order with the embedded default profile. A `--no-install` registration pointing
elsewhere therefore does not pass doctor. Doctor exits 0 only if at least one
agent is installed and every installed agent passes. It exits 1 on failure,
including when no catalogue is embedded to supply the expected list.

## Parity with the Python server

From the repository root, `python tools/sco/parity/run.py` does the following:

1. Runs `export_tool_defs.py --check` to compare the checked-in tool definitions
   with the Python definitions without rewriting them.
2. Runs `build.py` to generate the data and build the release binary.
3. Checks Python's `tools/list` replies against the exported definitions and
   compares `sco`'s listings with Python's for each profile and data source.
4. Replays tool calls and raw MCP sessions against both servers and compares
   their decoded replies in order. For call cases it checks the expected outcome
   against Python: `ok` is a successful tool result, `refused` a tool error
   result, and `invalid` a JSON-RPC error.
5. Requires at least two successful and two refused or invalid calls per tool.
   Only `default` profile call cases count. It also fails if a selected
   difference entry excuses nothing.
6. Copies the binary to a temporary directory outside the checkout and checks
   the default tool list with only the executable there and no Python on `PATH`.

[`parity/cases.jsonl`](parity/cases.jsonl) holds one case per line. Each call case
names a tool and can supply arguments; session cases supply raw input frames and
run in fresh processes. Ordinary call cases share a process per profile, with up
to 100 calls per process, using the legacy `2025-11-25` handshake. A call case can
request a fresh process. The harness clears `SCO_CORE_CATALOGUE` before launching
servers and uses these profiles:

| Profile | Python reference | `sco` modes compared |
|---|---|---|
| `default` (if omitted) | Built catalogue and checkout root | Embedded and on disk |
| `minimal` | Same data with `--minimal-tools` | Embedded and on disk |
| `no-root` | Built catalogue, no repository root | On disk only |
| `kit` | Kit catalogue and its sibling workflow and guide indexes, no repository root | On disk only |

[`parity/differences.json`](parity/differences.json) records exceptions by case ID
and JSON pointer, with a reason. Only these classes can excuse a mismatch:

- `initialize-envelope`: a difference in an `initialize` reply that still has
  `jsonrpc: "2.0"`, the same request ID and type, and exactly one of `result` or `error`.
- `sdk-error-wording`: a difference in an error reply with the same JSON-RPC
  error code.
- `python-not-reproducible`: a difference at a pointer whose value also differs
  on a second Python run of the same sequence.

Use `--only PREFIX` to replay matching case IDs without the full coverage check,
`--corpus FILE` to select another case file, or `--keep-going` to continue
independent checks after a failure. `--candidate COMMAND` takes a complete MCP
server command in place of `sco mcp` and skips the release build and standalone
check. If you need the data for that run, `python tools/sco/build.py --data-only`
generates it without invoking Cargo. To refresh the checked-in definitions, run
`python tools/sco/parity/export_tool_defs.py` without `--check`.

**The setup check runs real setup, not a dry run.** `python tools/sco/parity/check_setup.py`
uses your home and the workspace release binary by default. Use `--home DIR`
with four test config files to leave your own untouched; `--sco PATH` selects
the executable to check. The script needs Python 3.11 or newer.

It reads all four configs, runs setup, and checks the entries, backups, and
unrelated settings. For changes it observes, it records the agent, backup name,
before/after SHA-256 hashes, and count of unrelated top-level changes (zero) in
`tools/sco/target/setup-check/receipt.json`, not the config contents. An
already-current entry needs a timestamped backup. If other settings have
changed since that backup, a matching receipt from a prior changing run is
required. The script runs setup again to check that the file bytes and backup
lists stay unchanged, runs doctor, then launches each stored command and checks
its tool names and their order.

## Known differences from the Python server

- `run_plugin_check`, `build_plugin_project`, and `test_plugin_project` are
  Python-only. Use the Python server with `--project-root` for these tools.
- JSON with more than 100 nested arrays or objects is a parse error. Python's
  limit depends on the interpreter.
- Accepted integers outside both the signed and unsigned 64-bit ranges are
  rounded to a double. Numbers too large for a double are clamped to its largest
  finite magnitude, keeping their sign.
- Integer request IDs outside those 64-bit ranges are refused, not rounded.
- The 2,048 code points U+10F800 to U+10FFFF are refused in input. `sco` uses
  them internally to carry unpaired surrogates. When discovery sorts names that
  contain unpaired surrogates, it compares the stand-in code points. Catalogue
  table names containing them can therefore appear in a different order.
- The scaffold and in-memory guide build reproduce one revision each of
  `sdk/tools/sco-new-plugin.py` and `tools/sdk_guides.py`. If the checkout has a
  different revision of one of these scripts, the corresponding operation
  reports that it is unavailable. The Python server executes the script from
  the checkout instead. A guide index read from disk does not need the guide
  builder script.
- The in-memory guide builder uses the strict JSON loader for
  `site/public-inputs.json` and `sdk/components.json`. It refuses repeated keys
  and non-finite constants such as `NaN` that the Python builder's JSON reader
  accepts.
- The embedded root contains files only. A directory that is empty in the
  checkout does not exist in the embedded root.
- On Windows, an unreadable path can occasionally produce a different Python
  exception class in a message, for example when a path goes through a file
  instead of a directory. To detect a file changed while opening it, `sco`
  compares the volume serial number and 64-bit file index.
- Unicode handling uses the tables from the Rust toolchain and its dependencies,
  not the running Python interpreter. The shared case-folding and character
  category tables are pinned to Unicode 16.
- If the client closes stdout, `sco mcp` exits successfully when it tries to
  write a reply, even if stdin is still open.

## Workspace

| Crate | Holds |
|---|---|
| [`sco`](src/) | The workspace's root package: the command line, data embedding (`build.rs`), stdio frame guard, and MCP server using `rmcp`. |
| [`sco-discovery`](crates/sco-discovery/) | The SDK catalogue, discovery tools, and tool registry. |
| [`sco-agents`](crates/sco-agents/) | Installation, setup, and doctor for the four agent configurations. |
| [`sco-pyjson`](crates/sco-pyjson/) | Python-compatible JSON parsing and serialization. |

Run the developer checks from `tools/sco/`, where `rust-toolchain.toml` selects
Rust 1.99.0 with clippy and rustfmt, and with `cargo-deny` installed:

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check licenses bans
python inventory.py --check
```

The Cargo commands also work from the repository root with
`--manifest-path tools/sco/Cargo.toml` (the inventory check there is
`python tools/sco/inventory.py --check`), but rustup chooses the toolchain from the
current directory: there it uses your default toolchain, which must then be
1.99.0 with clippy and rustfmt (or set `RUSTUP_TOOLCHAIN=1.99.0`). Without
`--all`, `cargo fmt` checks the root package only.

The inventory check compares the crate table in
[`docs/legal/third-party-inventory.md`](../../docs/legal/third-party-inventory.md)
with `tools/sco/Cargo.lock`. After changing the locked dependencies, run
`python tools/sco/inventory.py --write` to refresh the table.

Licence: `GPL-3.0-only`. See the [third-party inventory](../../docs/legal/third-party-inventory.md) for dependencies.
