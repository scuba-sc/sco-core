# Platform 3.0 and the ABI 2 preview

Platform 3.0 is a source preview of the Rust runtime and SDK. The root Cargo workspace adds
a game-free headless host and a separate ABI 2 plugin boundary alongside Plugin API 1.x and
the existing CMake SDK. The preview is intended to integrate into the SDK 2.5.0 development
line, but the Platform draft stack does not change SDK kit versions. Packaging reads
[`sdk/VERSION`](../sdk/VERSION) and [`sdk/DEVELOPMENT_VERSION`](../sdk/DEVELOPMENT_VERSION)
from the selected checkout. Version labels are informational, not release or support
promises. ABI 1.x and ABI 2 plugins are not interchangeable. For published ABI 1.1 kits,
see the [SDK author guide](getting-started.md).

## Set up a developer shell

Use a Windows x64 developer shell with the MSVC tools and Windows SDK. Install Rust through rustup; the checkout selects the [pinned toolchain](../rust-toolchain.toml). Run this common setup from the repository root in PowerShell before any of the Rust, C, or experimental Wasm recipes. Repeat it when starting a fresh shell:

```powershell
$repo = (Get-Location).Path
$work = Join-Path ([IO.Path]::GetTempPath()) ("sco-platform-" + [guid]::NewGuid())
$env:CARGO_TARGET_DIR = Join-Path $work 'cargo'
```

## Write a Rust plugin with `sco`

After the [common setup](#set-up-a-developer-shell), build and run the author tools:

```powershell
$project = Join-Path $work 'hello-abi2'
$report = Join-Path $work 'first-load.json'

cargo build --locked -p sco-cli -p sco-host-headless --features sco-host-headless/synthetic
$sco = Join-Path $env:CARGO_TARGET_DIR 'debug/sco.exe'
$scoHost = Join-Path $env:CARGO_TARGET_DIR 'debug/sco-host.exe'
$sdk = Join-Path $repo 'platform/crates/sco-sdk'

& $sco new --dest $project --id hello-abi2 --sdk $sdk --cap sco.kv@1.0
& $sco build --project $project
& $sco check --project $project --built
& $sco test --project $project --host $scoHost --report $report --json
```

The `synthetic` feature supplies the stock KV provider used by this example.

`new` copies the SDK source into the project, so `build`, `check` and `test` use that local copy. `build` stages a Windows x64 DLL and writes a build receipt. `check --built` verifies the recorded inputs and staged artifact without mapping the DLL. `test` installs the selected package into a private digest-addressed store and asks a separate `sco-host` process to run the synthetic first-load case. Look for `synthetic-observed` in the CLI evidence and check the extension's typed status and retirement in the host report; the child exit alone does not establish that the extension ran successfully.

Edit the `Plugin` implementation in `src/lib.rs`, rebuild, and rerun the check and first-load commands. The [Rust example](../platform/examples/hello-rust/src/lib.rs) shows scoped `Host` calls and typed leases beyond the generated starter. A build receipt identifies the recorded pre- and post-build inputs; it is not an atomic source snapshot or independent authentication of Cargo's cache.

## Write a C plugin against the same ABI

The current `sco` author commands expect a Cargo-based Rust project; they do not scaffold, build, check, or test a standalone C project. C clients use the [generated C11 header](../platform/include/sco_abi2.h) and the same native contract. Start from the [C example](../platform/examples/hello-c/hello.c) and its [manifest](../platform/examples/hello-c/sco-extension.toml). Export `sco_extension_query` with C linkage, use the descriptor helper matching your required host extent, return numbered results, and keep callback state valid until host-directed retirement.

Install CMake 3.21 or later and run the [common setup](#set-up-a-developer-shell). The Rust recipe is not required.

```powershell
$cBuild = Join-Path $work 'hello-c-build'
$include = Join-Path $repo 'platform/include'
cmake -S platform/examples/hello-c -B $cBuild -G 'Visual Studio 17 2022' -A x64 "-DSCO_ABI2_INCLUDE_DIR=$include"
cmake --build $cBuild --config Release
cargo xtask pilot --public-json (Join-Path $work 'pilot.json')
```

The pilot independently builds the repository's C fixture, installs it, loads it in `sco-host`, and compares its public results with the Rust fixture. It does not select the standalone DLL from the preceding CMake command, and it is not a general C author CLI.

## ABI 2 contract

- **Negotiate a prefix, not an exact struct size.** The x64 base host is 120 bytes; the separate operations view extends it to 152 bytes. Require only the prefix you need, verify that each complete slot fits, and do not treat the operations declaration as evidence a host supplies it. See [Native ABI 2.0](../platform/docs/native-abi.md) for extents, result codes, buffer semantics, and layout tests.
- **Lease access is checked.** An installed package or advertised interface does not by itself grant invocation. The host checks owner, grant, version, lane, and live interface/resource handles. A closing publication refuses new acquisition; a retired token is not reusable. During final HOST stopping delivery, dispatch on existing leases permits only the catalogued reads and releases. This restriction does not apply to host version, status reporting, diagnostics, or controlled cleanup.
- **Different failures mean different things.** Resolver refusals are not live ABI results. Managed Rust failures are contained at the language boundary and reported numerically. A native crash, invalid pointer, or foreign unwind is not a managed error. Borrowed event and call buffers do not outlive the call; copy diagnostic text before another host call.
- **Retirement is observable, not guaranteed.** Inspect the per-owner result and remaining obligations. A clean host exit or a stale-handle refusal alone is not proof that a module's code or backing was released.

## Evidence and limits

The [workspace checks](../platform/docs/building.md) cover the neutral dependency graph, generated ABI and C/C++/Rust layouts. The Windows synthetic pilot covers twelve installed, selected cases, including provider substitution, resolver versus live refusals, and healthy peer continuation after a managed failure. Its JSON identifies the checkout/tree and distinguishes clean from dirty or changed source. `cargo xtask bench --calls 10000` times checked native `COUNT` dispatch without mapping a module; it is not a matched host or backend performance result.

The Wasmtime component route is **experimental and opt-in**, not selected by the stock native host. To reproduce the Windows inventory qualification, run the [common setup](#set-up-a-developer-shell) and install the cargo-deny version named in the workspace guide. The Rust and C recipes are not required.

```powershell
rustup target add wasm32-wasip2
cargo run --locked -p xtask --features wasm-qualification -- wasm-qualify --json (Join-Path $work 'wasm.json')
```

The qualifier checks the independently locked guest policy, builds the same guest in separate target roots, and exercises installed bytes through fixed and seeded inventory with typed denials, resource retirement, and fuel and epoch traps. It does not establish component event delivery, arbitrary-world compatibility, production package delivery, a matched timing tier, or Wasm or Lua support. No game build is qualified by these checks: **not run in game**.

The [Inventory Audit example](../platform/examples/hello-wasm/examples/inventory-audit.rs)
uses the draft Wasm lifecycle world. Select a `container` and an item key to `watch` in
`profile.config.inventory-audit`. With the inventory and local output capabilities granted,
the host report shows total rows, distinct catalogue keys, repetitions, and matches. A row
is not a quantity. Build the portable example with `cargo build --manifest-path
platform/examples/hello-wasm/Cargo.toml --release --locked --target wasm32-wasip2
--example inventory-audit`. The hosted installed-audit qualification builds the component
once, then uses the same bytes with verified Windows and Linux Wasm bundles and synthetic
providers. Its checks do not enable general guest event subscriptions or run the game.

On 2026-12-06 the maintainer approved redistribution under the Wasmtime route's reviewed
dependency licences: “approve the wasm whatever we need”. The stock host and SDK packages do
not include the Wasmtime route. The temporary CI component transfer is for qualification
only; it is not an SDK asset or a release. Any package containing the Wasm
host must ship the [applicable licence texts and notices](legal/third-party-inventory.md#platform-3-cargo-workspace).
Publishing that package is a separate maintainer decision.
