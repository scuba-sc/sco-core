# Building SCO Platform 3.0

Platform 3.0 lives in the root Cargo workspace as a separate ABI 2 source preview. It
targets integration into the SDK 2.5.0 development line without changing the current
Plugin API 1.x CMake build, SDK kit version, or packaging. No game install is needed.
Install Rust with rustup; the checked-in toolchain selects Rust 1.99.0, rustfmt and Clippy.
On Windows install Visual Studio Build Tools with the x64 MSVC tools and Windows SDK. On
Linux install the native C toolchain. The workspace baseline also needs Git, Python 3.12+,
and CMake.

Run from the repository root with a separate `CARGO_TARGET_DIR` outside the checkout:

```sh
cargo fmt --all --check
cargo clippy --workspace --locked -- -D warnings
cargo test --workspace --locked
cargo deny check
```

Use cargo-deny 0.21.0. The root check covers this workspace's all-features graph.
The separate experimental component qualifier also checks its own locked guest with
the same policy. Unreviewed licences and unknown sources fail; duplicate versions are
reported for review. These checks validate dependency policy, not permission to publish.
The [third-party inventory](../../docs/legal/third-party-inventory.md#platform-3-cargo-workspace)
records the Wasmtime redistribution approval and the notices a package must ship.

## Wasm host by opt-in

The owner decision of 2026-12-06:

> Use the existing pinned Wasmtime adapter for that path; the point is portable third-party
> plugins behind the host's capability boundary, not replacing native plugins or making Wasmtime
> a default dependency. On first enable, offer a verified prebuilt bundle for the exact
> platform/host ABI before the game starts; reuse it after install and support verified offline
> import. Include the locked dependencies and notices, no player-side Cargo or system-wide install.
> Qualify with a useful plugin end to end and measure the opt-in cost before promoting support.
> The existing redistribution approval stands; it is not release approval.

The stock `sco-host` runs its native profile without the optional host, Wasmtime, or a download.
For this draft, produce a separate bundle from a clean commit:

```sh
cargo xtask wasm-bundle --target x86_64-pc-windows-msvc --out NEW_DIRECTORY
# Or use x86_64-unknown-linux-gnu on Linux.
```

`sco-wasm.bundle` contains `manifest.json`, the committed `Cargo.lock`, the generated
`THIRD-PARTY-NOTICES.txt`, and `sco-host.exe` on Windows or `sco-host` on Linux.
The manifest records its schema, bundle version, exact target triple and host ABI major.minor,
Wasmtime and adapter versions, source commit, lock digest, and each payload path, byte count and
SHA-256. The producer resolves notices from the locked crates used to build the selected host.
Qualification cross-checks the notices against the shipped lock and the selected Cargo graph.

The trusted SDK build embeds the schema-2 `sco-wasm-index.json` via `SCO_WASM_BUNDLE_INDEX`
(an absolute build-time path). The index pins both the bundle SHA-256 and the contained host
executable SHA-256. Without this pin the CLI cannot install a bundle. The producer may pass
`--source HTTPS_URL` for consent-gated downloads; a pin without a URL supports only offline import.
Downloads use the system TLS roots by default. If `CURL_CA_BUNDLE` is set, only that transfer
uses its CA file; the embedded bundle digest still governs installation. No certificate store
is changed.
The marked per-user store is `sco/wasm/bundles-v1` in Windows `LOCALAPPDATA` or Linux
`XDG_DATA_HOME` (default `$HOME/.local/share`). `SCO_WASM_HOME` overrides the parent of
`bundles-v1`; the installed bundle lives in that namespace's `<bundle-sha256>` directory.
The SDK does not adopt an unmarked store or one writable by other accounts. There is no
system install or PATH change.

Before starting a profile with a Wasm component, the launcher calls `sco wasm status --json`.
If the status is `available`, it displays the size, source and digest, then calls
`sco wasm enable --yes` only after consent. A user-selected offline file uses
`sco wasm import <bundle-file>` instead. The returned `host` and `manifest` paths are
informational. Launch with `sco run --profile ... --install-root ... --lock ... --report ...`
so the SDK chooses the host named by the lock's host digest and keeps the verified executable
bound through process creation. Build the stock host first, then set the build-time
`SCO_STOCK_HOST_SHA256` to the SHA-256 of that native-only executable when building its
companion `sco`. A stock lock must match this pin and the sibling binary, and needs no Wasm
store or network. A bundle lock can select an empty profile and always uses the guarded
store, even when the same Wasm binary is beside `sco`. `sco wasm remove` deactivates the
verified install.

On Windows the SDK checks owner SID and write permissions and holds handles that deny executable
replacement or namespace renames through spawn. On Linux it checks ownership and modes and
executes through the verified file descriptor via `/proc/self/fd`. The SDK, operating-system
administrators, and code running as the same user are trusted. No game start, support-tier
selection, or release is authorized by this draft.

## Independent build inputs

| Producer | Manifest | Lock owner |
|---|---|---|
| Platform 3 | root `Cargo.toml` | root `Cargo.lock` |
| ABI 1.1 SDK launcher | `sdk/examples/launcher/Cargo.toml` | its own `Cargo.lock` |
| Independent discovery-tool witness | PR #349's `tools/sco/Cargo.toml` | that input's `tools/sco/Cargo.lock` |
| External contract witness | `platform/tests/workspace/consumer/Cargo.toml` | its own `Cargo.lock` |

Keep target, CMake binary, scratch source and install roots distinct. The root Cargo configuration
provides a locked `xtask` alias; it does not set build targets, flags or target paths for another
producer. Project examples under `platform/examples` and the incumbent SDK are outside root workspace membership.

## Verify the workspace boundary

`cargo xtask workspace-baseline` uses the locally available Git objects for the pinned incumbent
main and #349 inputs. If they are absent from a shallow clone, fetch the exact object first:

```sh
git fetch origin ef4061b123a1f0b4f449e6c0257078d7348520e3 3dd71033ecd9017c4b42e1d55441da29dd40e5f9
cargo xtask workspace-baseline
```

This does not merge #349 or require it in the platform workspace. The command records a locked
root resolution, builds and runs an offline consumer of a copied contracts crate, runs the
incumbent C header layout test with the game pack disabled, and builds the pinned discovery CLI
from its own exported source and lock. Set `SCO_PLATFORM_BASELINE_ROOT` to place its fresh scratch
runs and JSON receipts on a particular disk. Set `PYTHON` or `CMAKE` to select an executable.
The command does not install any built artifacts. These receipts are not kit or game qualification.

Hosted Linux CI also checks the external consumer with the original checkout path temporarily
unavailable. That guarded mode restores the original checkout and cannot run on a developer
machine. The ordinary baseline above never moves the original checkout.

For the native author commands, pilot receipts and the experimental Wasm route, see
[Platform 3.0 and the ABI 2 preview](../../docs/platform-3.md).
