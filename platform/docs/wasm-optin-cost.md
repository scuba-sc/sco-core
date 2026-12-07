# Platform 3 opt-in Wasm cost

**Scope:** synthetic qualification of the installed Wasmtime host, not run in game. ADR-026 is the cost comparison, not a support or release decision.

Measured #366 source: `f1124dbf3c1b2ccc2031e6ea1c63d0ff2f40a095`, stacked on #365 `25105aeebce127ba91018a1bcc699090172e871e`. [Hosted run and raw receipts](https://github.com/scuba-sc/sco-core/actions/runs/47809433618); [Windows job](https://github.com/scuba-sc/sco-core/actions/runs/47809433618/job/146595724321), [Linux job](https://github.com/scuba-sc/sco-core/actions/runs/47809433618/job/146595723834). See [the machine-readable receipt](wasm-optin-cost.json) for runner images, digests, raw ticks, verification counts, and unrounded results.

The later #365 `16ec0cad` guard only changes stock launch routing for misconfigured builds. The guard, CI scheduling, and report updates do not change the measured paths. The guard passed [standard CI](https://github.com/scuba-sc/sco-core/actions/runs/47813484286), not a new timing run. An independent decision-grade Windows rerun on the final head remains a promotion gate.

## Download and installation footprint

| Exact bytes | windows-latest | ubuntu-latest |
|---|---:|---:|
| Bundle download (encoded archive) | 16,371,575 | 16,697,845 |
| Installed bundle (four file lengths) | 16,371,563 | 16,697,833 |
| Native-only host, stripped | 2,378,752 | 2,476,688 |
| Wasm host, stripped | 16,051,200 | 16,377,048 |
| Stripped host growth | 13,672,448 | 13,900,360 |
| Inventory Audit component | 41,015 | 41,007 |
| Native inventory reference DLL | 142,848 | Unmeasured |

Download size is the exact offered file length, not HTTP/TLS overhead or CDN latency. Installed size sums logical file bytes, not filesystem allocation. The on-request host bundles Wasmtime into the host executable; the installed bundle also contains the manifest, lockfile and notices.

## Verify/install, launch and memory

Each cell is **median / p90 / p95 / maximum** of 24 measured trials after practice. Tails use nearest rank. Startup and delivery timings include process launch.

| Measurement | Unit | windows-latest | ubuntu-latest |
|---|---|---:|---:|
| Cold `sco wasm import` | ms | 50.48 / 52.58 / 53.02 / 53.37 | 90.39 / 157.51 / 157.87 / 208.52 |
| Warm repeat `sco wasm import` | ms | 58.27 / 58.63 / 59.25 / 61.03 | 41.91 / 42.15 / 42.31 / 52.59 |
| Warm `sco wasm enable` reuse | ms | 33.80 / 34.81 / 35.04 / 36.00 | 21.32 / 21.55 / 21.59 / 28.36 |
| Native-only, no plugin launch | ms | 8.93 / 9.19 / 9.43 / 9.76 | 3.07 / 3.67 / 3.69 / 5.31 |
| Wasm-enabled, no plugin launch | ms | 22.42 / 22.87 / 22.96 / 23.98 | 13.01 / 13.32 / 13.40 / 13.44 |
| Native-only, loaded inventory reference launch | ms | 13.56 / 14.43 / 14.45 / 16.57 | Unmeasured |
| Wasm-enabled, loaded Inventory Audit launch | ms | 109.70 / 114.82 / 116.90 / 117.37 | 71.30 / 72.53 / 73.41 / 73.89 |
| First component compile and prelink | ms | 84.24 / 89.74 / 91.46 / 92.15 | 57.57 / 57.96 / 58.91 / 59.78 |
| First prepared component instantiation | ms | 0.08 / 0.10 / 0.13 / 0.15 | 0.13 / 0.15 / 0.15 / 0.16 |
| Native-only, no plugin process peak | KiB | 5,082.00 / 5,088.00 / 5,092.00 / 5,092.00 | 4,172.00 / 4,172.00 / 4,172.00 / 4,176.00 |
| Wasm-enabled, no plugin process peak | KiB | 5,176.00 / 5,184.00 / 5,188.00 / 5,188.00 | 5,392.00 / 5,456.00 / 5,460.00 / 5,460.00 |
| Native-only, loaded inventory reference process peak | KiB | 5,440.00 / 5,444.00 / 5,444.00 / 5,444.00 | Unmeasured |
| Wasm-enabled, loaded Inventory Audit process peak | KiB | 14,020.00 / 14,084.00 / 14,088.00 / 14,312.00 | 16,650.00 / 16,736.00 / 16,740.00 / 16,756.00 |

**Verify/install.** Cold means no prior user install, not a cold OS page cache. It includes archive verification, staging writes and atomic publish. Warm repeat import validates both the existing install and the same input file without replacing it. Warm enable verifies the installed bytes without downloading or reopening the archive. Each pair used a fresh user root and the exact CLI with a compiled bundle pin.

**Startup.** Windows ran every four-route order once; Linux ran each of six three-route orders four times, one fresh process per route per block. Each route used the same fixed synthetic inventory. The controller times launch through a flushed marker after lock replay and activation commit but before ready dispatch. It starts the verified installed host or its feature-off control directly, not through `sco run`; bundle verification and install are measured separately. No guest compilation cache is reused. Missing capabilities and a missing container did not emit a success marker.

**Loaded comparison.** The Windows stock host replayed a lock that pinned and admitted the `hello-rust` inventory reference DLL. Both loaded routes use the same observation points, but their plugins do different work: the native reference reads inventory and checks KV during activation, then reports its first tick; Inventory Audit reads and reports during ready, after the startup marker. The controller verified both outputs. Compared with the loaded native reference, Wasm had a **96.14 ms** higher median launch, a **100.39 ms** higher p90, and an **8,868 KiB** higher maximum process peak. These are differences between the route statistics, not an estimate of the ABI overhead of equivalent work. Linux cannot load the native ABI 2 reference DLL, so its matched startup and memory comparison is **unmeasured**. The two empty routes are diagnostic controls, not loaded-plugin baselines.

**Instantiation and memory.** Compile/prelink excludes creating the engine. First prepared instantiation includes acquiring checked leases and creating the store, not guest activation. Process memory is sampled after ready and the first tick, before teardown: Windows `PeakWorkingSetSize` and `WorkingSetSize`, or Linux `/proc/self/status` `VmHWM` and `VmRSS`. The table reports the high-water mark; the JSON also retains current resident usage. Neither is a guest memory quota or an allocation delta.

## Scalar capability dispatch

| Runner / route | Successful timed COUNT calls | Mean ns/call | Median / p90 / p95 / max of block means (ns/call) |
|---|---:|---:|---:|
| windows-latest / checked native ABI | 1,200,000 | 372.36 | 351.27 / 427.96 / 451.46 / 467.17 |
| windows-latest / metered Wasm WIT | 1,200,000 | 600.37 | 579.06 / 663.74 / 747.27 / 840.26 |
| ubuntu-latest / checked native ABI | 1,200,000 | 299.57 | 298.26 / 304.84 / 305.29 / 305.70 |
| ubuntu-latest / metered Wasm WIT | 1,200,000 | 476.08 | 467.97 / 491.52 / 527.08 / 572.26 |

Wasm minus checked native mean: **228.01 ns/call** on Windows, **176.51 ns/call** on Linux. The checked native scalar control was above the separate 250 ns native reference target on both runners.

The scalar lane used the pinned adapter and the same synthetic `starter` snapshot. It rotated native/Wasm order, spawned a fresh process per route, and ran five warmup plus fifty measured batches of 1,000 COUNTs per block. Each batch returned a checksum of 2,000 and recorded exactly 1,000 COUNT provider entries. The native scalar control is a checked ABI caller, not the loaded plugin DLL used for launch and memory. Wasm fuel and the epoch deadline are set immediately before the timer starts; guest entry and exit, the metered loop, and checked provider calls are timed. No-service controls and sub-resolution flags are retained but not subtracted. These numbers do not price a string call or a complete plugin callback.

## CI build cost

Three alternating clean-build pairs per runner with independent Cargo output folders, a pre-staged locked dependency cache and no network during timed builds. The native control uses the same release optimization and strip policy. Wasm host time comes from the actual bundle builder; the full bundle column also includes metadata, notices, and archive assembly. Bootstrapping the toolchain and the measurement tools is outside the measured window. The independent guest command includes componentization; warm rebuild changes the audit label and requires changed component bytes.

| Build measurement | windows-latest (s) | ubuntu-latest (s) |
|---|---:|---:|
| Clean native host | 42.44 / 44.34 / 44.34 / 44.34 | 17.25 / 17.29 / 17.29 / 17.29 |
| Clean Wasm host | 366.72 / 378.04 / 378.04 / 378.04 | 134.52 / 135.49 / 135.49 / 135.49 |
| Full clean bundle build | 367.21 / 378.81 / 378.81 / 378.81 | 134.77 / 135.66 / 135.66 / 135.66 |
| Wasm minus native, paired | 324.43 / 333.69 / 333.69 / 333.69 | 117.23 / 118.71 / 118.71 / 118.71 |
| Clean Inventory Audit | 23.05 / 23.12 / 23.12 / 23.12 | 11.98 / 12.04 / 12.04 / 12.04 |
| Warm Inventory Audit after edit | 0.70 / 0.71 / 0.71 / 0.71 | 0.29 / 0.29 / 0.29 / 0.29 |

As above, cells are median / p90 / p95 / maximum. With three trials both tails are the maximum, not reliable tail estimates. The ADR comparison uses the slower clean/warm guest result and subtracts the slower native release build from the slower Wasm release build, excluding bundle assembly. Bundle and guest rebuild identities are in the receipt.

## ADR-026 cost comparison

Compare inclusively using unrounded absolute Wasm observations, not the Windows loaded-reference deltas. The loaded comparison and scalar lane are distinct workloads. These cost bands are not an adoption verdict.

| Gate | Required ceiling | Optional ceiling | Windows observed | Linux observed |
|---|---:|---:|---:|---:|
| Audit startup median | 300 ms | 750 ms | 109.70 ms (within both) | 71.30 ms (within both) |
| Audit startup p90 | 400 ms | 1,200 ms | 114.82 ms (within both) | 72.53 ms (within both) |
| Wasm scalar COUNT mean | 2,500 ns | 5,000 ns | 600.37 ns (within both) | 476.08 ns (within both) |
| Audit peak working set | 98,304 KiB | 196,608 KiB | 14,312.00 KiB (within both) | 16,756.00 KiB (within both) |
| Stripped host binary growth | 24 MiB | 48 MiB | 13.04 MiB (within both) | 13.26 MiB (within both) |
| Audit component size | 2 MiB | 8 MiB | 0.04 MiB (within both) | 0.04 MiB (within both) |
| Clean host build growth | 120 s | 480 s | 333.69 s (optional ceiling only) | 118.20 s (within both) |
| Clean guest release build (slowest) | 60 s | 180 s | 23.12 s (within both) | 12.04 s (within both) |
| Warm guest rebuild after edit (slowest) | 5 s | 15 s | 0.71 s (within both) | 0.29 s (within both) |

All observed Wasm costs met the optional ceilings. Windows clean host build growth exceeded the required ceiling; all other measured costs met both ceilings. Linux clean host build growth was close to 120 s, not evidence of a stable margin. Both platforms independently reproduced their bundle and clean audit component digests across all three builds. Compared with the stock empty control, the enabled-empty median launch was 13.49 ms higher on Windows and 9.94 ms higher on Linux; those are not the loaded-reference deltas.

## Limits

- Install and startup tails are sensitive to runner CPU scheduling, shared storage, page cache and Windows endpoint scanning. Small empty-host differences should not be treated as a regression threshold.
- Scalar cost is sensitive to VM CPU steal, frequency, cache and timer granularity. Peak host memory also depends on platform working-set accounting; Windows and Linux numbers are not pooled.
- Clean CI builds are sensitive to runner CPU count, linker and cache policy. The repetitive builds retained the same locked dependencies; they do not price an empty machine downloading crates or an update from a CDN.
- File lengths and artifact digests are not timing statistics. These hosted jobs are one run per platform, not an independent decision-grade Windows rerun, nor coverage of game workloads or other architectures.
- No tier selected and no support promotion, SDK publication, deployment or game execution.
