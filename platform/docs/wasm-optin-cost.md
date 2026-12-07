# Platform 3 opt-in Wasm cost

**Scope:** synthetic qualification of the installed Wasmtime host, not run in game. ADR-026 is the cost comparison, not a support or release decision.

Measured source: `168b09f3fdc22c1f1c386078985d457b60189311`. [Hosted run and raw receipts](https://github.com/scuba-sc/sco-core/actions/runs/47785654688); [Windows job](https://github.com/scuba-sc/sco-core/actions/runs/47785654688/job/146515116422), [Linux job](https://github.com/scuba-sc/sco-core/actions/runs/47785654688/job/146515116922). See [the machine-readable receipt](wasm-optin-cost.json) for runner images, digests, raw ticks, verification counts and the unrounded results.

## Download and installation footprint

| Exact bytes | windows-latest | ubuntu-latest |
|---|---:|---:|
| Bundle download (encoded archive) | 16,364,407 | 16,703,173 |
| Installed bundle (four file lengths) | 16,364,395 | 16,703,161 |
| Native-only host, stripped | 2,372,096 | 2,478,840 |
| Wasm host, stripped | 16,044,032 | 16,382,376 |
| Stripped host growth | 13,671,936 | 13,903,536 |
| Inventory Audit component | 41,015 | 41,007 |

Download size is the exact offered file length, not HTTP/TLS overhead or CDN latency. Installed size sums logical file bytes, not filesystem allocation. The on-request host bundles Wasmtime into the host executable; the installed bundle also contains the manifest, lockfile and notices.

## Verify/install, launch and memory

Each cell is **median / p90 / p95 / maximum** of 24 measured trials after practice. Tails use nearest rank. Startup and delivery timings include process launch.

| Measurement | Unit | windows-latest | ubuntu-latest |
|---|---|---:|---:|
| Cold `sco wasm import` | ms | 88.80 / 92.02 / 93.10 / 109.11 | 35.69 / 37.28 / 37.80 / 38.58 |
| Warm repeat `sco wasm import` | ms | 50.49 / 52.78 / 53.13 / 68.50 | 46.72 / 47.02 / 47.12 / 47.23 |
| Warm `sco wasm enable` reuse | ms | 28.64 / 29.26 / 29.74 / 31.86 | 23.90 / 24.19 / 24.25 / 24.32 |
| Native-only, no plugin launch | ms | 7.73 / 8.02 / 8.30 / 8.46 | 3.41 / 3.96 / 3.98 / 4.92 |
| Wasm-enabled, no plugin launch | ms | 19.97 / 20.26 / 21.30 / 21.47 | 14.48 / 15.15 / 15.18 / 20.62 |
| Wasm-enabled, Inventory Audit launch | ms | 89.63 / 90.78 / 91.91 / 93.18 | 86.37 / 87.76 / 88.15 / 88.83 |
| First component compile and prelink | ms | 67.48 / 68.48 / 69.45 / 71.44 | 71.34 / 72.67 / 72.69 / 72.72 |
| First prepared component instantiation | ms | 0.07 / 0.08 / 0.09 / 0.09 | 0.13 / 0.15 / 0.15 / 0.15 |
| Native-only process peak | KiB | 5024.00 / 5036.00 / 5036.00 / 5036.00 | 4172.00 / 4176.00 / 4176.00 / 4176.00 |
| Wasm-enabled empty process peak | KiB | 5124.00 / 5132.00 / 5132.00 / 5136.00 | 5342.00 / 5432.00 / 5436.00 / 5440.00 |
| Wasm-enabled with audit process peak | KiB | 13972.00 / 14080.00 / 14084.00 / 14088.00 | 16572.00 / 16668.00 / 16680.00 / 16696.00 |

**Verify/install.** Cold means no prior user install, not a cold OS page cache. It includes archive verification, staging writes and atomic publish. Warm repeat import validates both the existing install and the same input file without replacing it. Warm enable verifies the installed bytes without downloading or reopening the archive. Each pair used a fresh user root and the exact CLI with a compiled bundle pin.

**Startup.** Each of the six route orders ran four times, one fresh process per route per block. The controller times process launch through a flushed marker after successful locked replay and activation commit but before ready dispatch. All routes select the same synthetic inventory provider. The supplied executable is the verified installed host (or its feature-off control), not `sco run`; prelaunch bundle revalidation is measured separately above. No guest compilation cache is reused. The audit performs its useful read and report during ready, after the startup marker. The controller checked the output; missing capabilities and a missing container did not emit a success marker.

**Instantiation and memory.** Compile/prelink excludes creating the engine. The following first prepared instantiation includes acquiring checked leases and creating the store, not guest activation. Memory is the process high-water mark after ready and the first tick but before teardown: Windows `PeakWorkingSetSize`, Linux `/proc/self/status` `VmHWM`. It is not a guest memory quota or an allocation delta.

## Scalar capability dispatch

| Runner / route | Successful timed COUNT calls | Mean ns/call | Median / p90 / p95 / max of block means (ns/call) |
|---|---:|---:|---:|
| windows-latest / checked native ABI | 1,200,000 | 299.26 | 297.70 / 303.61 / 304.63 / 313.43 |
| windows-latest / metered Wasm WIT | 1,200,000 | 483.29 | 478.43 / 498.52 / 502.97 / 516.84 |
| ubuntu-latest / checked native ABI | 1,200,000 | 341.24 | 340.37 / 345.29 / 346.87 / 349.44 |
| ubuntu-latest / metered Wasm WIT | 1,200,000 | 575.54 | 539.51 / 690.65 / 691.15 / 756.18 |

Wasm minus checked native mean: **184.03 ns/call** on Windows, **234.30 ns/call** on Linux.

The independent scalar lane used the pinned adapter and the same real synthetic `starter` snapshot provider. It rotated native/Wasm order, spawned a fresh matched-source process per route and ran five warmup plus fifty measured batches of 1,000 COUNTs per block. Every measured batch had a checksum of 2,000 and exactly 1,000 COUNT provider entries. The native control is a checked ABI caller, not a loaded plugin DLL. The Wasm time includes one fuel/epoch rearm per entry, the loop, provider calls, and amortized guest entry/exit. No-service controls and sub-resolution flags are in the receipt; they are not subtracted. Neither scalar timing nor its tails price an individual string call or a full plugin callback.

## CI build cost

Three alternating clean-build pairs per runner with independent Cargo output folders, a pre-staged locked dependency cache and no network during timed builds. The native control uses the same release optimization and strip policy. Wasm host time comes from the actual bundle builder; the full bundle column also includes metadata, notices, and archive assembly. Bootstrapping the toolchain and the measurement tools is outside the measured window. The independent guest command includes componentization; warm rebuild changes the audit label and requires changed component bytes.

| Build measurement | windows-latest (s) | ubuntu-latest (s) |
|---|---:|---:|
| Clean native host | 31.00 / 33.39 / 33.39 / 33.39 | 23.09 / 23.42 / 23.42 / 23.42 |
| Clean Wasm host | 347.76 / 352.06 / 352.06 / 352.06 | 174.45 / 182.05 / 182.05 / 182.05 |
| Full clean bundle build | 348.31 / 352.68 / 352.68 / 352.68 | 174.64 / 182.26 / 182.26 / 182.26 |
| Wasm minus native, paired | 316.76 / 318.67 / 318.67 / 318.67 | 151.78 / 158.97 / 158.97 / 158.97 |
| Clean Inventory Audit | 18.32 / 18.65 / 18.65 / 18.65 | 14.04 / 14.08 / 14.08 / 14.08 |
| Warm Inventory Audit after edit | 0.54 / 0.58 / 0.58 / 0.58 | 0.34 / 0.34 / 0.34 / 0.34 |

As above, cells are median / p90 / p95 / maximum. With three trials both tails are the maximum, not reliable tail estimates. The ADR comparison uses the slower clean/warm guest result and subtracts the slower native release build from the slower Wasm release build, excluding bundle assembly. Bundle and guest rebuild identities are in the receipt.

## ADR-026 cost comparison

Compare inclusively using unrounded values. The startup baseline uses no native plugin; the installed audit startup and the independent scalar lane are different workloads. These are comparisons with the bands, not an adoption verdict.

| Gate | Required ceiling | Optional ceiling | Windows observed | Linux observed |
|---|---:|---:|---:|---:|
| Startup median | 300 ms | 750 ms | 89.63 ms (within both) | 86.37 ms (within both) |
| Startup p90 | 400 ms | 1200 ms | 90.78 ms (within both) | 87.76 ms (within both) |
| Scalar mean | 2500 ns | 5000 ns | 483.29 ns (within both) | 575.54 ns (within both) |
| Peak host working set | 98304 KiB | 196608 KiB | 14,088.00 KiB (within both) | 16,696.00 KiB (within both) |
| Shipped host binary growth | 24 MiB | 48 MiB | 13.04 MiB (within both) | 13.26 MiB (within both) |
| Release component | 2 MiB | 8 MiB | 0.04 MiB (within both) | 0.04 MiB (within both) |
| Clean host build growth | 120 s | 480 s | 318.67 s (optional band only) | 158.63 s (optional band only) |
| Clean guest release build | 60 s | 180 s | 18.65 s (within both) | 14.08 s (within both) |
| Warm guest rebuild after source edit | 5 s | 15 s | 0.58 s (within both) | 0.34 s (within both) |

Both platforms independently reproduced their own bundle and clean audit component across all three builds. The median audit startup increment over stock was 81.91 ms on Windows and 82.97 ms on Linux; the enabled-empty increment was 12.24 ms and 11.08 ms respectively. Neither is an estimate of a loaded native plugin. The later delivery-draft dependency-lock refresh is not part of this exact measured source.

## Limits

- Install and startup tails are sensitive to runner CPU scheduling, shared storage, page cache and Windows endpoint scanning. Small empty-host differences should not be treated as a regression threshold.
- Scalar cost is sensitive to VM CPU steal, frequency, cache and timer granularity. Peak host memory also depends on platform working-set accounting; Windows and Linux numbers are not pooled.
- Clean CI builds are sensitive to runner CPU count, linker and cache policy. The repetitive builds retained the same locked dependencies; they do not price an empty machine downloading crates or an update from a CDN.
- File lengths and artifact digests are not timing statistics. These hosted jobs are one run per platform, not an independent decision-grade Windows rerun, nor coverage of game workloads or other architectures.
- No tier selected and no support promotion, SDK publication, deployment or game execution.
