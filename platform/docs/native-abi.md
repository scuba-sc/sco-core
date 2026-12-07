# Native ABI 2.0

Use [`sco_abi2.h`](../include/sco_abi2.h) with a C11 or C++20 compiler. It includes only
standard library headers. A native extension exports `sco_extension_query` with the declared
signature and C linkage. Callbacks return `sco_result`; translate language exceptions or
panics on the originating side of the ABI, never by unwinding through C. A native crash is not a
returned extension failure. This is the Platform 3.0 ABI 2 source preview; it does not
load or replace Plugin API 1.x extensions.

## Choose a host extent

| Descriptor initializer | Required bytes (x64) | Source view |
|---|---:|---|
| `sco_extension_desc_base()` | 120 | `sco_host_api` / Rust `HostApi`: slots 0–13 |
| `sco_extension_desc_ops()` | 152 | `sco_host_api_ops` / Rust `HostApiOps`: base at offset zero, then slots 14–17 |

The wire offsets do not change between the two views. `initialise` always receives a base pointer.
Use the 120-byte initializer unless the extension actually requires deferred operations. A
120-byte host must refuse a 152-byte requirement with `SCO_VERSION_INCOMPATIBLE` before calling
`initialise`; the full declaration is not a promise that a host implements deferred operations.

Check the ABI major, minimum selected minor and **end of the whole slot** before loading a
pointer, then reject a covered null slot. In C, `sco_host_<member>_slot(host, min_minor)` checks
these conditions and returns either the function or null. `sco_host_operations` checks the full
152-byte group and all four tail pointers before returning the operations view. The Rust
`HostApi` associated accessors and `HostApiOps::checked` do the same for raw pointers. A producer
must supply immutable storage through its advertised extent. Do not create a full operations
pointer or reference from the 120-byte allocation; do not use exact record-size equality to
reject a compatible longer prefix. When passing the base of an operations allocation to a Rust
raw accessor, derive the pointer from the whole allocation so it retains that provenance.

## Pass values and copy results

Use the generated `_init()` functions to set the size and clear reserved fields. Initialize a
`sco_bytes` span with `sco_bytes_span(ptr, len)` (binary data may include zero) or
`sco_text_literal("literal")` (excludes the terminator and rejects a pointer variable); `sco_bytes`
is fixed and has no size prefix. Text must be UTF-8 without embedded NUL. `sco_out_buffer` borrows
writable storage; `sco_out_probe()` sets a null destination and zero capacity. Neither helper
allocates or adds a terminator. Read the returned code before looking at the length or payload:

| Result | Length and destination |
|---|---|
| `SCO_OK`, empty value | `len = 0`; destination unchanged, including for a probe. |
| `SCO_OK`, nonempty value | `len` is payload size; exactly those bytes are copied, leaving the destination tail unchanged. |
| `SCO_BUFFER_TOO_SMALL`, including a nonempty probe | Only `len` changes to the exact required byte count. No partial copy. |
| `SCO_NOT_FOUND` or other ordinary refusal | Length and bytes stay unchanged. Missing is not empty. |
| `SCO_EXTENSION_FAILED` | Discard outputs; no resource handle transfers. |

The result can change between probe and copy unless the interface explicitly pins a snapshot.
Never assume that a probe consumes a result or commits a mutation. For diagnostics, call
`sco_diagnostic_copy` on the same thread and in the same call frame **before** any intervening
host call, including cleanup. One buffer of `SCO_ABI2_MAX_DIAGNOSTIC_BYTES` (4,096) bytes is enough.
A short diagnostic read sets only the required text length; a successful read returns `SCO_OK`
and copies the *original* result into `sco_diagnostic.code`.

Use `sco_kv_acquire` and `sco_inventory_acquire` with a `sco_owner_token`. Their distinct lease
structs are not interchangeable, even for a shared method ordinal. Construct inventory resource
requests with `sco_inventory_resource_from` after a successful open. The underlying wire handles
and function signatures are unchanged; type checking is not authorization. The host still
checks owner, live lease, interface version, resource, call context and permission. Release a
lease with the matching helper and do not use it after release.

Core events are host-produced on the HOST lane and payloads are borrowed for the current
callback only. Use the generated `SCO_RUNTIME_*` identity, version and extent constants and
checks. `sco_runtime_tick_read_ns` accepts only `sco.runtime.tick` 1.0 and eight payload bytes;
it decodes unsigned little-endian elapsed nanoseconds (initially zero), including from an
unaligned address, and leaves its destination unchanged on refusal. Ready and stopping carry
no payload.

## Generate and check

From the repository root:

```sh
cargo xtask header
cargo xtask header --check
cargo xtask abi-layout
cargo test --locked -p sco-contracts
```

The GPL-3.0-only generator is `sco_abi::header::generate()` in the same revision as the Rust
wire declarations. It has no external generator dependencies. The header is UTF-8 with LF
line endings and a byte-for-byte non-writing check. Initial ABI 2.0 header SHA-256:
`23dd1e72f41292c967898e946216956ad7dcfa00f8672a93b2571c325b4f77b4`.

Run the native witnesses from the x64 Visual Studio developer environment on Windows (MSVC
by default), or with `cc` and `c++` on Linux; `CC` and `CXX` may select compiler executables.
The layout tests stage just the public header in a fresh include root and compile the C11
and C++20 probes separately. The pinned Rust matrix checks wire layout and signatures, the
frozen 2.0 reader uses no generated header, and the compiled test module must expose the exact
bootstrap name. Guarded allocation, compile refusals and canaries exercise declaration-level
compatibility, not the production loader, a future supported minor, the full operations
implementation, or an installed SDK. Not run in game.
