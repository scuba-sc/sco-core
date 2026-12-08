# Platform 3 opt-in Wasm cost

**Scope:** synthetic qualification of the installed Wasmtime host, not run in game. ADR-026 is the cost comparison, not a support or release decision.

**This stacked draft builds variant B.** It uses the same profile as A on Linux. On MSVC, it builds the native Cranelift compiler crate at opt-level 0 and reserves 8 MiB of native stack in the on-request executable. This report compares the measured revisions below; the draft description binds the independent exact-head cost and functional reruns.

The [#366 baseline](https://github.com/scuba-sc/sco-core/actions/runs/47809433618) measured `f1124dbf3c1b2ccc2031e6ea1c63d0ff2f40a095` at **333.69 s** Windows clean host growth. Its [machine-readable receipt](wasm-optin-cost.json) retains the original statistics, digests and raw ticks.

- **A:** `1b105f68cd3bac095ce35918882cb09ea03b7458` ([cost attempt 1](https://github.com/scuba-sc/sco-core/actions/runs/47941916089/attempts/1), [exact-SHA attempt 2](https://github.com/scuba-sc/sco-core/actions/runs/47941916089/attempts/2), [functional run](https://github.com/scuba-sc/sco-core/actions/runs/47941926664)). The opt-in release profile uses Rust opt-level 1 and disables local LTO.
- **B:** `1206a8cd42d3746ca67f46a4da4be018934500f9` ([hosted cost run](https://github.com/scuba-sc/sco-core/actions/runs/47948937386), [functional run](https://github.com/scuba-sc/sco-core/actions/runs/47948948449)). On MSVC only, the opt-in profile also uses opt-level 0 for the `cranelift-codegen` compiler crate and reserves more native stack. Linux uses the same profile as A.

The original A attempt 1 raw artifact is no longer downloadable from GitHub. Its numbers are retained as historical observations, not independently verifiable from the public artifact link. Attempt 2 reran the exact A source with a publicly retained receipt; the new full qualification lane gives artifacts attempt-qualified names.

Both build the actual on-request bundle with the timed profile, using the same pinned Wasmtime, Cranelift guest optimization and metering settings. The stock native host stays on the unchanged `release` profile. Available hosted artifacts contain raw observations, runner identity, lock and bundle digests, and Cargo timing charts.

**Trade-off:** B reduced Windows clean host growth to **92.73 s**, below 120 s, but moved about **530 ms** into player-visible launch. It missed the required startup median and p90, while meeting every optional ceiling. A kept both required startup metrics within budget, but its clean growth was **164.12 s** on EPYC 7763 and **115.24 s** on the faster EPYC 9V74 rerun. Prefer A for lower player-visible cost and no native stack increase, not as a reliable 120 s pass. If all required ceilings must hold, neither variant earned approval. The choice stays with the maintainer.

## Windows Cargo profile

One clean pair with #366's unchanged profiles ([diagnostic run](https://github.com/scuba-sc/sco-core/actions/runs/47939928398/job/147050476932)) took 44.12 s native and 418.52 s Wasm, with zero reused Cargo units. This was a separate profiling pair, not a replacement for #366's three-run baseline. The largest library units were:

| Crate | Baseline total s | Baseline codegen s | B median total s |
|---|---:|---:|---:|
| `cranelift-codegen` 0.138.1 | 360.49 | 316.51 | 58.26 |
| `wasmtime` 51.0.1 | 86.37 | 70.58 | 35.57 |
| `wasmtime-environ` 51.0.1 | 73.05 | 53.25 | 45.10 |
| `wasmparser` 0.263.0 | 70.41 | 58.63 | 48.19 |
| `wasmtime-internal-cranelift` 51.0.1 | 69.12 | 62.82 | 32.75 |
| `sco-package` 3.0.0 | 50.00 | 46.20 | 26.17 |
| `wasmprinter` 0.263.0 | 34.44 | 30.94 | 14.13 |
| `pulley-interpreter` 51.0.1 | 29.18 | 16.64 | 21.72 |
| `object` 0.40.0 | 19.47 | 9.06 | 15.93 |
| `cranelift-assembler-x64` 0.138.1 | 19.36 | 0.78 | 17.86 |

The full `cargo-timings/wasm-1.html` contains every compiler invocation, including duplicate crate units and build scripts. Unit times overlap and do not add up to wall time. Cranelift's library remained active until 412.94 s of the 418.52 s build. A cut its codegen to 103–125 s but still missed the Windows build ceiling.

## Windows native stack

Before the stack change, the [installed audit job](https://github.com/scuba-sc/sco-core/actions/runs/47945245947/job/147070769648) built the opt-in host with MSVC Cranelift at opt-level 0; the host then overflowed its main-thread stack during the fixed Inventory Audit run. Lower native optimization can leave larger frames and fewer frames inlined; the failed run did not record individual frame sizes or recursion depth.

B links only the optional MSVC host and its scalar measurement executable with `/STACK:8388608`: 8 MiB **reserved**, not 8 MiB committed. It applies to the initial thread and other threads that request the executable default, not threads given an explicit reservation. It does not change the stock host, Linux, or Wasmtime's guest stack, fuel, epoch or memory limits. B passed with the 47,987-byte Inventory Audit, the largest shared component in this functional run. Neither reserving more stack nor completing that fixture establishes a native compiler recursion bound. Stack high-water, deepest compile and remaining margin are unmeasured.

## Download and installation footprint

The detailed tables below are B's hosted measurements. See the ADR-026 table for the matched baseline and A comparison.

| Exact bytes | windows-latest | ubuntu-latest |
|---|---:|---:|
| Bundle download (encoded archive) | 18,318,199 | 18,194,317 |
| Installed bundle (four file lengths) | 18,318,187 | 18,194,305 |
| Native-only host, stripped | 2,378,752 | 2,476,688 |
| Wasm host, stripped | 17,997,824 | 17,873,520 |
| Stripped host growth | 15,619,072 | 15,396,832 |
| Inventory Audit component | 41,015 | 41,007 |
| Native inventory reference DLL | 142,848 | Unmeasured |

Download size is the exact offered file length, not HTTP/TLS overhead or CDN latency. Installed size sums logical file bytes, not filesystem allocation. The on-request host bundles Wasmtime into the host executable; the installed bundle also contains the manifest, lockfile and notices.

B's three clean builds produced identical bundle bytes on each OS. Separate delivery jobs reproduced the archive again, compiled the generated SHA-256 archive and host pins into `sco`, and passed the consent, reuse, offline import, tamper and stock-native checks. Generated notices covered all 120 compiled crates on each target against the same committed lock. These are per-target, same-toolchain reproducibility checks, not a requirement for equality across runner images.

## Verify/install, launch and memory

Each cell is **median / p90 / p95 / maximum** of 24 measured trials after practice. Tails use nearest rank. Startup and delivery timings include process launch.

| Measurement | Unit | windows-latest | ubuntu-latest |
|---|---|---:|---:|
| Cold `sco wasm import` | ms | 54.73 / 57.08 / 57.17 / 57.68 | 95.59 / 168.48 / 182.58 / 218.33 |
| Warm repeat `sco wasm import` | ms | 63.21 / 65.08 / 66.90 / 67.90 | 45.56 / 45.76 / 46.01 / 46.10 |
| Warm `sco wasm enable` reuse | ms | 36.19 / 36.57 / 36.80 / 37.16 | 23.06 / 23.50 / 23.51 / 23.51 |
| Native-only, no plugin launch | ms | 8.67 / 9.21 / 9.66 / 9.77 | 3.13 / 3.50 / 3.54 / 5.72 |
| Wasm-enabled, no plugin launch | ms | 24.52 / 25.86 / 26.57 / 27.58 | 14.45 / 14.97 / 15.10 / 15.30 |
| Native-only, loaded inventory reference launch | ms | 13.35 / 14.05 / 14.08 / 14.49 | Unmeasured |
| Wasm-enabled, loaded Inventory Audit launch | ms | 639.84 / 655.95 / 663.37 / 668.53 | 107.81 / 108.63 / 109.06 / 109.41 |
| First component compile and prelink | ms | 612.27 / 628.01 / 634.77 / 640.81 | 92.77 / 93.44 / 93.46 / 93.94 |
| First prepared component instantiation | ms | 0.10 / 0.12 / 0.13 / 0.15 | 0.15 / 0.17 / 0.17 / 0.17 |
| Native-only, no plugin process peak | KiB | 5,068.00 / 5,072.00 / 5,072.00 / 5,076.00 | 4,172.00 / 4,176.00 / 4,176.00 / 4,176.00 |
| Wasm-enabled, no plugin process peak | KiB | 5,588.00 / 5,592.00 / 5,596.00 / 5,596.00 | 6,622.00 / 6,652.00 / 6,656.00 / 6,656.00 |
| Native-only, loaded inventory reference process peak | KiB | 5,424.00 / 5,428.00 / 5,432.00 / 5,432.00 | Unmeasured |
| Wasm-enabled, loaded Inventory Audit process peak | KiB | 17,604.00 / 17,616.00 / 17,620.00 / 17,624.00 | 17,692.00 / 17,796.00 / 17,800.00 / 17,840.00 |

**Verify/install.** Cold means no prior user install, not a cold OS page cache. It includes archive verification, staging writes and atomic publish. Warm repeat import validates both the existing install and the same input file without replacing it. Warm enable verifies the installed bytes without downloading or reopening the archive. Each pair used a fresh user root and the exact CLI with a compiled bundle pin.

**Startup.** Windows ran every four-route order once; Linux ran each of six three-route orders four times, one fresh process per route per block. Each route used the same fixed synthetic inventory. The controller times launch through a flushed marker after lock replay and activation commit but before ready dispatch. It starts the verified installed host or its feature-off control directly, not through `sco run`; bundle verification and install are measured separately. No guest compilation cache is reused. Missing capabilities and a missing container did not emit a success marker.

**Loaded comparison.** Windows used the stock host and `hello-rust` inventory reference DLL. The native plugin reads inventory and checks KV during activation and reports its first tick; Inventory Audit reads and reports during ready, after the startup marker. The controller verified both outputs. B's Audit had **626.48 ms** more median launch time, **641.91 ms** more p90 and **12,192 KiB** more maximum process peak than the loaded native reference. The route statistics are not an ABI-only comparison. Linux cannot load the native ABI 2 DLL, so its loaded comparison is unmeasured. The enabled-empty medians exceeded stock empty by **15.85 ms** on Windows and **11.32 ms** on Linux; these are diagnostic controls.

**Instantiation and memory.** Compile/prelink excludes creating the engine. First prepared instantiation includes acquiring checked leases and creating the store, not guest activation. Process memory is sampled after ready and the first tick, before teardown: Windows `PeakWorkingSetSize` and `WorkingSetSize`, or Linux `/proc/self/status` `VmHWM` and `VmRSS`. The table reports the high-water mark; the JSON also retains current resident usage. Neither is a guest memory quota or an allocation delta.

## Scalar capability dispatch

| Runner / route | Successful timed COUNT calls | Mean ns/call | Median / p90 / p95 / max of block means (ns/call) |
|---|---:|---:|---:|
| windows-latest / checked native ABI | 1,200,000 | 513.31 | 490.36 / 573.82 / 643.50 / 734.44 |
| windows-latest / metered Wasm WIT | 1,200,000 | 1,091.04 | 1,078.75 / 1,126.28 / 1,165.66 / 1,224.79 |
| ubuntu-latest / checked native ABI | 1,200,000 | 386.82 | 385.36 / 395.14 / 398.70 / 405.18 |
| ubuntu-latest / metered Wasm WIT | 1,200,000 | 769.46 | 758.11 / 796.69 / 862.96 / 882.55 |

Wasm minus checked native mean: **577.72 ns/call** on Windows, **382.64 ns/call** on Linux. The checked native scalar control was above the separate 250 ns native reference target on both runners.

The scalar lane used the pinned adapter and the same synthetic `starter` snapshot. It rotated native/Wasm order, spawned a fresh process per route, and ran five warmup plus fifty measured batches of 1,000 COUNTs per block. Each batch returned a checksum of 2,000 and recorded exactly 1,000 COUNT provider entries. The native scalar control is a checked ABI caller, not the loaded plugin DLL used for launch and memory. Wasm fuel and the epoch deadline are set immediately before the timer starts; guest entry and exit, the metered loop, and checked provider calls are timed. No-service controls and sub-resolution flags are retained but not subtracted. These numbers do not price a string call or a complete plugin callback.

B also times one verified post-setup COUNT per fresh process before the warmups, with one provider entry and result 2. This includes the checked callback and WIT entry/return on the Wasm route. It does not include compile, instantiation or COUNTs during guest activation, and is not included in the warmed mean.

| First checked post-setup COUNT (µs) | windows-latest | ubuntu-latest |
|---|---:|---:|
| Native | 6.55 / 8.80 / 9.00 / 10.10 | 1.13 / 1.36 / 1.39 / 2.14 |
| Wasm | 3.30 / 3.50 / 3.60 / 3.70 | 2.62 / 3.71 / 3.77 / 6.25 |

On Windows, 23/24 native and 24/24 Wasm samples fell below the 100-tick floor for the warmed benchmark; these are diagnostic timings, not evidence that a first Wasm call is faster. Neither #366 nor A has a timed single-call sample.

## CI build cost

Each hosted job runs `python -B platform/xtask/src/workspace/wasm_cost.py "$RUNNER_TEMP/sco-wasm-cost" "$SCO_COST_TARGET"`: three alternating clean pairs, independent Cargo output directories, a pre-staged locked dependency cache and no network during timed builds. Cargo timing reports showed no reused compilation units. The native control uses unchanged `release` optimization; both hosts are stripped. The Wasm time is the actual `cargo xtask wasm-bundle` host-build phase, using its target's shipped profile with deterministic flags. Full bundle time also includes metadata, notices and archive assembly. Toolchain and controller setup are outside the window. Guest build includes componentization; the warm rebuild changes the audit label and verifies changed component bytes.

| Build measurement | windows-latest (s) | ubuntu-latest (s) |
|---|---:|---:|
| Clean native host | 47.36 / 56.38 / 56.38 / 56.38 | 17.35 / 17.96 / 17.96 / 17.96 |
| Clean Wasm host | 148.46 / 149.10 / 149.10 / 149.10 | 84.50 / 85.37 / 85.37 / 85.37 |
| Full clean bundle build | 148.97 / 149.81 / 149.81 / 149.81 | 84.75 / 85.57 / 85.57 / 85.57 |
| Wasm minus native, paired | 101.10 / 101.82 / 101.82 / 101.82 | 66.54 / 68.02 / 68.02 / 68.02 |
| Clean Inventory Audit | 22.73 / 24.37 / 24.37 / 24.37 | 10.90 / 11.62 / 11.62 / 11.62 |
| Warm Inventory Audit after edit | 0.67 / 0.70 / 0.70 / 0.70 | 0.28 / 0.29 / 0.29 / 0.29 |

As above, cells are median / p90 / p95 / maximum. With three trials both tails are the maximum, not reliable tail estimates. The ADR comparison uses the slower clean/warm guest result and subtracts the slower native release build from the slower Wasm release build, excluding bundle assembly. Bundle and guest rebuild identities are in the receipt.

## ADR-026 cost comparison

Compare inclusively using unrounded absolute Wasm observations, not the Windows loaded-reference deltas. The loaded comparison and scalar lane are distinct workloads. These cost bands are not an adoption verdict.

| Gate | Required | Optional | #366 Windows / Linux | A attempt 1 Windows / Linux | B Windows / Linux |
|---|---:|---:|---:|---:|---:|
| Audit startup median (ms) | 300 | 750 | 109.70 / 71.30 | 147.78 / 99.56 | **639.84** / 107.81 |
| Audit startup p90 (ms) | 400 | 1,200 | 114.82 / 72.53 | 152.88 / 101.12 | **655.95** / 108.63 |
| Wasm scalar COUNT mean (ns) | 2,500 | 5,000 | 600.37 / 476.08 | 988.71 / 701.63 | 1,091.04 / 769.46 |
| Audit peak working set (KiB) | 98,304 | 196,608 | 14,312 / 16,756 | 14,568 / 17,856 | 17,624 / 17,840 |
| Stripped host binary growth (MiB) | 24 | 48 | 13.04 / 13.26 | 12.14 / 14.68 | 14.90 / 14.68 |
| Audit component size (MiB) | 2 | 8 | 0.04 / 0.04 | 0.04 / 0.04 | 0.04 / 0.04 |
| Clean host build growth (s) | 120 | 480 | **333.69** / 118.20 | **164.12** / 70.04 | 92.73 / 67.41 |
| Clean guest release build, slowest (s) | 60 | 180 | 23.12 / 12.04 | 22.49 / 11.40 | 24.37 / 11.62 |
| Warm guest rebuild after edit, slowest (s) | 5 | 15 | 0.71 / 0.29 | 0.68 / 0.30 | 0.70 / 0.29 |

All observations met the optional ceilings. **Bold** marks required-ceiling misses. Windows A attempt 2 met every required ceiling in that run, including growth at 115.24 s. B remained inside 120 s even at its worst paired delta; its Windows launch latency, not throughput or memory, is the required-band miss.

| Windows run | Three clean-pair growth values (s) | Sample variance (s²) | Sample SD (s) | Gate: max Wasm minus max native (s) |
|---|---|---:|---:|---:|
| A attempt 1, EPYC 7763 | 147.602 / 164.233 / 146.277 | 100.12 | 10.01 | 164.12 |
| A attempt 2, EPYC 9V74 | 116.499 / 112.875 / 118.757 | 8.81 | 2.97 | 115.24 |
| B, EPYC 7763 | 101.822 / 92.067 / 101.099 | 29.54 | 5.44 | 92.73 |

The Windows jobs used the same runner image and four logical CPUs but not identical CPU hardware. Keep attempts separate rather than pooling their samples.

### Runtime deltas versus #366

The startup, compile/prelink and instantiate columns compare medians. Peak is the difference of route maxima. Warmed COUNT is the difference of arithmetic means, not cold dispatch.

| Variant and OS | Audit startup (ms) | Compile/prelink (ms) | Instantiation (ms) | Audit peak (KiB) | Warmed COUNT (ns) |
|---|---:|---:|---:|---:|---:|
| A Windows | +38.08 | +39.10 | +0.009 | +256 | +388.34 |
| A Linux | +28.26 | +26.85 | +0.040 | +1,100 | +225.55 |
| B Windows | +530.14 | +528.03 | +0.015 | +3,312 | +490.67 |
| B Linux | +36.51 | +35.20 | +0.024 | +1,084 | +293.38 |

The installed Audit passed on both OSes for A and B with the same 47,987-byte component, including both synthetic providers, denied capability, fuel exhaustion, guest trap, retirement and healthy-peer continuation. That shared functional artifact is separate from the stripped guest produced in the cost lane.

## Limits

- Install and startup tails are sensitive to runner CPU scheduling, shared storage, page cache and Windows endpoint scanning. Small empty-host differences should not be treated as a regression threshold.
- Scalar cost is sensitive to VM CPU steal, frequency, cache and timer granularity. Peak host memory also depends on platform working-set accounting; Windows and Linux numbers are not pooled.
- Clean CI builds are sensitive to runner CPU count, linker and cache policy. The repetitive builds retained the same locked dependencies; they do not price an empty machine downloading crates or an update from a CDN.
- Cargo unit times describe the measured build schedule, not CPU-seconds. Artifact digests describe the exact source and target build; changing the source commit changes the bundle manifest, even when executable bytes do not change.
- No tier selected and no support promotion, SDK publication, deployment or game execution.
