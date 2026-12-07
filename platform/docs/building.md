# Building SCO Platform 3.0

Platform 3.0 lives in the root Cargo workspace as an ABI 2 preview for SDK 2.5.0. The
preview builds alongside Plugin API 1.x without changing its CMake build or SDK packaging.
The versions are informational, not release or support promises. No game install is needed.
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
