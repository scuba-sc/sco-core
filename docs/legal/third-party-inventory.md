# Third-party inventory

Vendored code in sco-core, with enough to check it against its upstream. Notices:
[THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md). Policy: [IP_POLICY.md](../../IP_POLICY.md).

| Component | Path | Version | Licence (SPDX) | Upstream | Integrity | Local changes |
|---|---|---|---|---|---|---|
| Lua | `plugins/lua/third_party/lua/` | 5.4.8 (2025-05-21) | `MIT` | <https://www.lua.org/ftp/lua-5.4.8.tar.gz> | Tarball sha256 `4f18ddae154e793e46eeab727c59ef1c0c0c2b744e7b94219710d76f530629ae` (matches lua.org's list, checked 2026-10-08; `VERSION`) | Yes: `SCO_LUA_STEP` in `lstrlib.c` and `ltablib.c` loops, `sco_lua_user.h` included by `luaconf.h`; every line marked `/* sco-lua */`. `lua.c`, `luac.c` and the Makefile left out |
| SQLite | `third_party/sqlite/` | 3.53.4 | `blessing` (public domain) | <https://sqlite.org/2026/sqlite-amalgamation-3530400.zip> | `sqlite3.c` sha256 `b1dd5d74ec7f29055a6684fa06fb3c2f6821c87dd38f9a458dfd2e8a1db28189`, `sqlite3.h` sha256 `919e7f2e8ed1d8f56ac17b412b8971c76aa5d1a879752cc6058f75e7d5910e1d` (`README.md`) | None |
| toml++ | `third_party/tomlplusplus/` | 3.4.0 | `MIT` | <https://github.com/marzer/tomlplusplus> | `toml.hpp` sha256 `6b5172ad4dd6519aec67b919181fa7a38a2234131e5b2afa232dfe444819783e`, `LICENSE` sha256 `529bc3900a9571e49db285b0df432397e70b881cc3bf48de6667ae74ff4b06d8`; checked by `tools/test.sh` | None |
| Dear ImGui (public headers) | `sdk/third_party/imgui/` | 1.92.8 WIP (`IMGUI_VERSION_NUM` 19277) | `MIT` | <https://github.com/ocornut/imgui>; copied from sc-offline `src/third_party/imgui/` at `1ee0727cc63866a95e709ae61dd5dd355b511253` | sc-offline CI compares the two copies | None |
| Starlight search adaptation | `site/src/components/Search.astro` | 0.42.6 | upstream `MIT`; project #245 modifications: user-confirmed `GPL-3.0-only` contribution rights, no employer or other-party claim | [component at upstream commit `afe57bbb`](https://github.com/withastro/starlight/blob/afe57bbbc254b957b969d581d0f861925035bdcf/packages/starlight/src/components/Search.astro); [upstream MIT license](https://github.com/withastro/starlight/blob/afe57bbbc254b957b969d581d0f861925035bdcf/LICENSE) | upstream component sha256 `30d6549c54409a9e92ec9734901946d409a408635e8876b18940285f21c62062`; adapted file sha256 `7ab3f852449da5eacd41b8c8cf6cc24a1173248f1125c82cb3447a3850d9ebb6`; MIT license sha256 `a0ee39c239b80f632b663fc02a44893be6c8489815a776e231a2fff17c12ef42` | Modified: task phrase matching, category filters, loading and focus handling, attribution and a license link. Local changes are bracketed with SCO-LOCAL-CHANGE markers in code; compare against the pinned upstream source. The scoped rights declaration covers the #245 local modifications; exact-file provenance and release review remain pending. |

SQLite's SPDX identifier `blessing` is the SQLite blessing in place of a licence; SQLite is
dedicated to the public domain.

## Not vendored

The incumbent CMake targets link the vendored libraries above. Build tools such as CMake,
compilers, and the .NET SDK for the C# layer are not distributed.

## Platform 3 Cargo workspace

This inventory covers the production root `Cargo.lock` all-features graph, including both
Windows and Linux target dependencies. The separately locked experimental Wasm guest is
listed below; the standalone native author example and contract witnesses use only local
paths. This inventory does not cover the SDK launcher or the independent PR #349 tool.

`sco-plugin-native` uses `libloading` for native loader calls. `sco-package` uses `semver` for exact
selection, `serde`/`serde_json`, `toml`/`toml_edit` for typed manifests and locks, `spdx` for
expression parsing, `sha2` and `crc32fast` for archive/member integrity, and target-specific
`windows-sys` or `libc` for store publication. `sco-project` reuses the package and serialization
layers for local author actions; `sco-runtime` and `sco-host` use serialization for run reports.
None of these registry dependencies are in the normal ABI, contracts, SDK, or kernel closures.
The optional `sco-plugin-wasm` component feature uses Wasmtime and Cranelift for its
experimental route. The native host does not select or link this feature.

On 2026-12-06 the maintainer said “approve the wasm whatever we need” and authorized
redistribution under the following licence expressions for the locked experimental Wasm
route (ADR-017, ADR-026). This approval does not cover unrelated dependencies or authorize
publication of a release.

| Expression | Locked dependency requiring it |
|---|---|
| `Apache-2.0 WITH LLVM-exception` | Wasmtime and Cranelift, including their related runtime and compiler crates |
| `BSD-3-Clause` | `encoding_rs`, whose licence requires BSD-3-Clause together with an Apache-2.0 or MIT choice |
| `Zlib` | `foldhash` in the experimental engine and independent guest |

No SDK package profile or release workflow ships the Wasm host. The stock host does not
link it, the Rust workspace is non-publishable, and the experimental CI artifact is only
the qualification JSON. No current artifact needs these notices staged.

Any future package that includes the Wasm host must include the applicable licence and
copyright notices. Use the exact release features, target and lock to inventory what
actually ships, including the standalone guest if it is included. The copies below cover
the newly approved expressions; collect the rest of the actual package's dependency
notices from the corresponding locked crates. The repository's [licence texts](../../LICENSES/)
include the Apache terms, the LLVM exception, BSD-3-Clause and Zlib.

| Locked crate | Upstream notice files retained |
|---|---|
| [Wasmtime 51.0.1](https://crates.io/crates/wasmtime/51.0.1) and [Cranelift 0.138.1](https://crates.io/crates/cranelift-codegen/0.138.1) | Identical complete [`LICENSE`](../../platform/notices/wasmtime-51.0.1-LICENSE.txt), including the LLVM exception |
| [encoding_rs 0.8.44](https://crates.io/crates/encoding_rs/0.8.44) | [`COPYRIGHT`](../../platform/notices/encoding_rs-0.8.44-COPYRIGHT.txt), [`LICENSE-APACHE`](../../LICENSES/Apache-2.0.txt), [`LICENSE-MIT`](../../platform/notices/encoding_rs-0.8.44-LICENSE-MIT.txt), [`LICENSE-WHATWG`](../../platform/notices/encoding_rs-0.8.44-LICENSE-WHATWG.txt) |
| [foldhash 0.2.0](https://crates.io/crates/foldhash/0.2.0) | [`LICENSE`](../../platform/notices/foldhash-0.2.0-LICENSE.txt), including the copyright notice |

The crate archive hashes are in the tables below; the notice file hashes are in
[`provenance.json`](provenance.json).

Regenerate the root table with `cargo xtask inventory` and the guest table with
`cargo xtask inventory --guest`. `cargo xtask inventory --check` compares both to the locked
graphs. `cargo deny check` evaluates the root graph; the Wasm qualification separately applies
the same advisory, licence, source and ban policy to the locked `wasm32-wasip2` guest graph.
Neither gate grants contribution rights or replaces the maintainer's release approval.

<!-- platform-cargo-inventory:begin -->
| Crate | Version | Registry source | SHA-256 | Declared SPDX expression |
|---|---|---|---|---|
| `addr2line` | `0.26.1` | `registry+https://github.com/rust-lang/crates.io-index` | `59317f77929f0e679d39364702289274de2f0f0b22cbf50b2b8cff2169a0b27a` | `Apache-2.0 OR MIT` |
| `allocator-api2` | `0.2.22` | `registry+https://github.com/rust-lang/crates.io-index` | `57b212daf2e827b1ccdd778b7eb48ba433e58cb0e4f27b43cd6b7a608425a014` | `MIT OR Apache-2.0` |
| `anyhow` | `1.0.105` | `registry+https://github.com/rust-lang/crates.io-index` | `2cb931c189b85683d69a5cfad41d4d418671e1ac413dd209f3f2fc31e3cfd902` | `MIT OR Apache-2.0` |
| `arbitrary` | `1.5.0` | `registry+https://github.com/rust-lang/crates.io-index` | `3bc62ac97cc33321f50863d514c3bc38a453947a8f9e781137e47c7401020aed` | `MIT OR Apache-2.0` |
| `async-trait` | `0.1.92` | `registry+https://github.com/rust-lang/crates.io-index` | `82f6aeea286b8eb4dd3431a1be1b59d290ace00f5bfd8e2a159bc2a05e2c1667` | `MIT OR Apache-2.0` |
| `bitflags` | `2.13.2` | `registry+https://github.com/rust-lang/crates.io-index` | `3ded4057c258ba199e2d26386d3af3780957ecaee6c4ef4041c6b4b8b97c0b06` | `MIT OR Apache-2.0` |
| `block-buffer` | `0.10.4` | `registry+https://github.com/rust-lang/crates.io-index` | `3078c7629b62d3f0439517fa394996acacc5cbc91c5a20d8c658e77abd503a71` | `MIT OR Apache-2.0` |
| `bumpalo` | `3.20.4` | `registry+https://github.com/rust-lang/crates.io-index` | `87a0cf66fd1eb2fb7b822cb78370d82303750809bc6ba855f3f58e517d3238db` | `MIT OR Apache-2.0` |
| `cc` | `1.13.0` | `registry+https://github.com/rust-lang/crates.io-index` | `53b4e5299ae8fd0d9e848f3efafd5b4feed729b8c731df9d62375cb1efdc3f4e` | `MIT OR Apache-2.0` |
| `cfg-if` | `1.0.5` | `registry+https://github.com/rust-lang/crates.io-index` | `4e7648175b45a9a48536d676f68d918270699102aa8dab5496df06904c914600` | `MIT OR Apache-2.0` |
| `cobs` | `0.3.0` | `registry+https://github.com/rust-lang/crates.io-index` | `0fa961b519f0b462e3a3b4a34b64d119eeaca1d59af726fe450bbba07a9fc0a1` | `MIT OR Apache-2.0` |
| `core_detect` | `1.0.0` | `registry+https://github.com/rust-lang/crates.io-index` | `7f8f80099a98041a3d1622845c271458a2d73e688351bf3cb999266764b81d48` | `MIT/Apache-2.0` |
| `cpp_demangle` | `0.5.1` | `registry+https://github.com/rust-lang/crates.io-index` | `0667304c32ea56cb4cd6d2d7c0cfe9a2f8041229db8c033af7f8d69492429def` | `MIT OR Apache-2.0` |
| `cpufeatures` | `0.2.17` | `registry+https://github.com/rust-lang/crates.io-index` | `59ed5838eebb26a2bb2e58f6d5b5316989ae9d08bab10e0e6d103e656d1b0280` | `MIT OR Apache-2.0` |
| `cranelift-assembler-x64` | `0.138.1` | `registry+https://github.com/rust-lang/crates.io-index` | `1e3f0670397b48cb1ac491069afd5229a7bac64eb6102c285f1185d56a2d1982` | `Apache-2.0 WITH LLVM-exception` |
| `cranelift-assembler-x64-meta` | `0.138.1` | `registry+https://github.com/rust-lang/crates.io-index` | `fb3c47010315916ed3cb3ad200a2f6762e653c9efb295e756732890ee5c3a772` | `Apache-2.0 WITH LLVM-exception` |
| `cranelift-bforest` | `0.138.1` | `registry+https://github.com/rust-lang/crates.io-index` | `31966de669d154078a789193b7be55db68e767f302119aa6d5f6c9eb307351ea` | `Apache-2.0 WITH LLVM-exception` |
| `cranelift-bitset` | `0.138.1` | `registry+https://github.com/rust-lang/crates.io-index` | `f7fb2cb0d1e8551fa2cc98dd1b4c34c33f0a9c62170fcf2321a81d4b3ce1122f` | `Apache-2.0 WITH LLVM-exception` |
| `cranelift-codegen` | `0.138.1` | `registry+https://github.com/rust-lang/crates.io-index` | `380a92c92c3532dccdc76d6aaede0d1e44bfd7e564b57ba7c594769138d4a7cd` | `Apache-2.0 WITH LLVM-exception` |
| `cranelift-codegen-meta` | `0.138.1` | `registry+https://github.com/rust-lang/crates.io-index` | `2f516745d087302bc038d41ee3e6a440270ec499b99aff997de08c980077c3be` | `Apache-2.0 WITH LLVM-exception` |
| `cranelift-codegen-shared` | `0.138.1` | `registry+https://github.com/rust-lang/crates.io-index` | `3cc33acbe213c870f12a8533f063e00bce075155492506f342ac0105603acbee` | `Apache-2.0 WITH LLVM-exception` |
| `cranelift-control` | `0.138.1` | `registry+https://github.com/rust-lang/crates.io-index` | `c1c425eefbef5e5c94464f827cbe44db138f372b25d8613df829002226a1f540` | `Apache-2.0 WITH LLVM-exception` |
| `cranelift-entity` | `0.138.1` | `registry+https://github.com/rust-lang/crates.io-index` | `3329ddee61c0af3e8c040b68e336a85d1c48eafb05461318359823366a231a9c` | `Apache-2.0 WITH LLVM-exception` |
| `cranelift-frontend` | `0.138.1` | `registry+https://github.com/rust-lang/crates.io-index` | `2b5c35b9f2ca742b49837ff9eaaccbd0889ce98bdfdc94655e09308040bd2378` | `Apache-2.0 WITH LLVM-exception` |
| `cranelift-isle` | `0.138.1` | `registry+https://github.com/rust-lang/crates.io-index` | `def117e190cbbfcdc21b6f6bf16a9e72e1c4161d3e24bf0325162e005342e6ef` | `Apache-2.0 WITH LLVM-exception` |
| `cranelift-native` | `0.138.1` | `registry+https://github.com/rust-lang/crates.io-index` | `3f141d6357c868a4baa8764a7965a614f044818d6a36d5aeea2b9df572bce4d9` | `Apache-2.0 WITH LLVM-exception` |
| `cranelift-srcgen` | `0.138.1` | `registry+https://github.com/rust-lang/crates.io-index` | `edc821d1689091a9277e0638a6463d8a013cb1f5cae5d5e68b8582feef7b2e3a` | `Apache-2.0 WITH LLVM-exception` |
| `crc32fast` | `1.5.6` | `registry+https://github.com/rust-lang/crates.io-index` | `fd9ae8fcb3ea71b0b26338b4ffb13006bb175de8fd07921089a906ce7e5e6945` | `MIT OR Apache-2.0` |
| `crypto-common` | `0.1.7` | `registry+https://github.com/rust-lang/crates.io-index` | `78c8292055d1c1df0cce5d180393dc8cce0abec0a7102adb6c7b1eef6016d60a` | `MIT OR Apache-2.0` |
| `digest` | `0.10.7` | `registry+https://github.com/rust-lang/crates.io-index` | `9ed9a281f7bc9b7576e61468ba615a66a5c8cfdff42420a70aa82701a3b1e292` | `MIT OR Apache-2.0` |
| `either` | `1.19.0` | `registry+https://github.com/rust-lang/crates.io-index` | `0e9c71c2167ca323c882b99918929403426e2373ea17242ff5653e0d5e1058be` | `MIT OR Apache-2.0` |
| `embedded-io` | `0.4.0` | `registry+https://github.com/rust-lang/crates.io-index` | `ef1a6892d9eef45c8fa6b9e0086428a2cca8491aca8f787c534a3d6d0bcb3ced` | `MIT OR Apache-2.0` |
| `embedded-io` | `0.6.1` | `registry+https://github.com/rust-lang/crates.io-index` | `edd0f118536f44f5ccd48bcb8b111bdc3de888b58c74639dfb034a357d0f206d` | `MIT OR Apache-2.0` |
| `encoding_rs` | `0.8.44` | `registry+https://github.com/rust-lang/crates.io-index` | `89253175e704ab869b04f9db224d38630e0211a53841a79181deae0889e169f5` | `(Apache-2.0 OR MIT) AND BSD-3-Clause` |
| `equivalent` | `1.0.3` | `registry+https://github.com/rust-lang/crates.io-index` | `00d174d5400e5e8fd687ad1049e2f578285fa914201b1af7e8b112a4546bd826` | `Apache-2.0 OR MIT` |
| `errno` | `0.3.15` | `registry+https://github.com/rust-lang/crates.io-index` | `e35d6e78f4cebb90e51d543db8fe41528851d6deeef6ef21ebd4bfdc1e784776` | `MIT OR Apache-2.0` |
| `find-msvc-tools` | `0.1.17` | `registry+https://github.com/rust-lang/crates.io-index` | `f35b0b9b788e7109a8eb0607f5c8a13495edee3ef8e246f60f0664a7cd25b277` | `MIT OR Apache-2.0` |
| `fnv` | `1.0.7` | `registry+https://github.com/rust-lang/crates.io-index` | `3f9eec918d3f24069decb9af1554cad7c880e2da24a9afd88aca000531ab82c1` | `Apache-2.0 / MIT` |
| `foldhash` | `0.2.0` | `registry+https://github.com/rust-lang/crates.io-index` | `77ce24cb58228fbb8aa041425bb1050850ac19177686ea6e0f41a70416f56fdb` | `Zlib` |
| `futures` | `0.3.34` | `registry+https://github.com/rust-lang/crates.io-index` | `9a31d2a3fbaaeb2af2368bbdd904aa8e812d3c04a1ee10d3171f52d556e5d0a3` | `MIT OR Apache-2.0` |
| `futures-channel` | `0.3.34` | `registry+https://github.com/rust-lang/crates.io-index` | `b1f9e3d69d39e4862ffed03ed071a76f9a13ba1d9109d355b0f0aa6b15e393c4` | `MIT OR Apache-2.0` |
| `futures-core` | `0.3.34` | `registry+https://github.com/rust-lang/crates.io-index` | `92d699e522242e69e3003b94ecc1f960f3a5e015aa7c5d7486e65ad01dd94f5e` | `MIT OR Apache-2.0` |
| `futures-io` | `0.3.34` | `registry+https://github.com/rust-lang/crates.io-index` | `53c0fa8157de1303bfffdaa1cc2a673bfffb60102f76b0ef4441659124373fed` | `MIT OR Apache-2.0` |
| `futures-sink` | `0.3.34` | `registry+https://github.com/rust-lang/crates.io-index` | `1944426bf7d03f1d14f708785e4b33efd750b36d48a157b836b3efc15ede8e1d` | `MIT OR Apache-2.0` |
| `futures-task` | `0.3.34` | `registry+https://github.com/rust-lang/crates.io-index` | `cd417de3d1d015fc3bfd2b1ea46dfc7bab72ef86f1cc7cc9c78e728b34a6d1fd` | `MIT OR Apache-2.0` |
| `futures-util` | `0.3.34` | `registry+https://github.com/rust-lang/crates.io-index` | `0d50a92467f8ba5dd6e3ee5d4bd04d73ab2e4e1c44474a0674821dfce14b79bc` | `MIT OR Apache-2.0` |
| `generic-array` | `0.14.7` | `registry+https://github.com/rust-lang/crates.io-index` | `85649ca51fd72272d7821adaf274ad91c288277713d9c18820d8499a7ff69e9a` | `MIT` |
| `gimli` | `0.33.0` | `registry+https://github.com/rust-lang/crates.io-index` | `0bf7f043f89559805f8c7cacc432749b2fa0d0a0a9ee46ce47164ed5ba7f126c` | `MIT OR Apache-2.0` |
| `hashbrown` | `0.16.1` | `registry+https://github.com/rust-lang/crates.io-index` | `841d1cc9bed7f9236f321df977030373f4a4163ae1a7dbfe1a51a2c1a51d9100` | `MIT OR Apache-2.0` |
| `hashbrown` | `0.17.2` | `registry+https://github.com/rust-lang/crates.io-index` | `735eaa21a6a5ffb2e84362faaeb90c05ba8e19797ca30428478cb6ea3a4921bc` | `MIT OR Apache-2.0` |
| `heck` | `0.5.0` | `registry+https://github.com/rust-lang/crates.io-index` | `2304e00983f87ffb38b55b444b5e3b60a884b5d30c0fca7d82fe33449bbe55ea` | `MIT OR Apache-2.0` |
| `id-arena` | `2.3.0` | `registry+https://github.com/rust-lang/crates.io-index` | `3d3067d79b975e8844ca9eb072e16b31c3c1c36928edf9c6789548c524d0d954` | `MIT/Apache-2.0` |
| `indexmap` | `2.14.2` | `registry+https://github.com/rust-lang/crates.io-index` | `cc4e190f5d26ca7051642629da2c52fc03bde85a03197c99408dcd291734c855` | `Apache-2.0 OR MIT` |
| `itertools` | `0.14.0` | `registry+https://github.com/rust-lang/crates.io-index` | `2b192c782037fadd9cfa75548310488aabdbf3d2da73885b31bd0abd03351285` | `MIT OR Apache-2.0` |
| `itoa` | `1.0.19` | `registry+https://github.com/rust-lang/crates.io-index` | `3bd1574e617a9a6c1f8f8181bd7e841e1f20e4277607ef28945765188d6284d4` | `MIT OR Apache-2.0` |
| `leb128fmt` | `0.1.0` | `registry+https://github.com/rust-lang/crates.io-index` | `09edd9e8b54e49e587e4f6295a7d29c3ea94d469cb40ab8ca70b288248a81db2` | `MIT OR Apache-2.0` |
| `libc` | `0.2.191` | `registry+https://github.com/rust-lang/crates.io-index` | `65cd87c9a6d60536580b316ad985726104730a5151c99845f2490428ef91240a` | `MIT OR Apache-2.0` |
| `libloading` | `0.8.9` | `registry+https://github.com/rust-lang/crates.io-index` | `d7c4b02199fee7c5d21a5ae7d8cfa79a6ef5bb2fc834d6e9058e89c825efdc55` | `ISC` |
| `libm` | `0.2.16` | `registry+https://github.com/rust-lang/crates.io-index` | `b6d2cec3eae94f9f509c767b45932f1ada8350c4bdb85af2fcab4a3c14807981` | `MIT` |
| `linux-raw-sys` | `0.12.1` | `registry+https://github.com/rust-lang/crates.io-index` | `32a66949e030da00e8c7d4434b251670a91556f4144941d37452769c25d58a53` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `log` | `0.4.35` | `registry+https://github.com/rust-lang/crates.io-index` | `5d15f86d12da44cd8d4ec3c73984537eb7f4cadcb9776a575a0a8a05ca11005c` | `MIT OR Apache-2.0` |
| `mach2` | `0.6.0` | `registry+https://github.com/rust-lang/crates.io-index` | `dae608c151f68243f2b000364e1f7b186d9c29845f7d2d85bd31b9ad77ad552b` | `BSD-2-Clause OR MIT OR Apache-2.0` |
| `memchr` | `2.8.3` | `registry+https://github.com/rust-lang/crates.io-index` | `cf8baf1c55e62ffcace7a9f06f4bd9cd3f0c4beb022d3b367256b91b87513d98` | `Unlicense OR MIT` |
| `memfd` | `0.6.6` | `registry+https://github.com/rust-lang/crates.io-index` | `57804b2c9b69967f1536a56f86297e367a33b19e98852ed624b84551cdbc0d90` | `MIT OR Apache-2.0` |
| `multiversion_no_op` | `1.0.0` | `registry+https://github.com/rust-lang/crates.io-index` | `743fb55ba31b18fb1ecef6bdc9aa2743314978ac084044301a7eee33fb99a20d` | `Apache-2.0 OR MIT` |
| `object` | `0.40.0` | `registry+https://github.com/rust-lang/crates.io-index` | `dd229a0361b9d0d4396176e02d65897f487eebeab7caa6d443855ee152ca0b9c` | `Apache-2.0 OR MIT` |
| `once_cell` | `1.21.4` | `registry+https://github.com/rust-lang/crates.io-index` | `9f7c3e4beb33f85d45ae3e3a1792185706c8e16d043238c593331cc7cd313b50` | `MIT OR Apache-2.0` |
| `pin-project-lite` | `0.2.19` | `registry+https://github.com/rust-lang/crates.io-index` | `f120c8d5021b34abd2f2ffd7ee96687cbcd6c54a3e68d86b6169f4a5cd480ffe` | `Apache-2.0 OR MIT` |
| `postcard` | `1.2.0` | `registry+https://github.com/rust-lang/crates.io-index` | `5431b3dcfdf6d1985c87d11f267a171c0dec0a8cd544c6727b747d36365f1fca` | `MIT OR Apache-2.0` |
| `proc-macro2` | `1.0.107` | `registry+https://github.com/rust-lang/crates.io-index` | `985e7ec9bb745e6ce6535b544d84d6cd6f7ad8bd711c398938ae983b91a766d9` | `MIT OR Apache-2.0` |
| `pulley-interpreter` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `8345a00a393704a3195710f11800eb86a35ddee962cc2051eb20a0bb40da594d` | `Apache-2.0 WITH LLVM-exception` |
| `pulley-macros` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `7856bc0bfba6621c0419f482e87be915201b8d14cedd5d5ec8c793c266c43251` | `Apache-2.0 WITH LLVM-exception` |
| `quote` | `1.0.47` | `registry+https://github.com/rust-lang/crates.io-index` | `1fbf4db142a473a8d80c26bbf18454ed458bf8d26c8219c331daecfdbd079001` | `MIT OR Apache-2.0` |
| `regalloc2` | `0.15.4` | `registry+https://github.com/rust-lang/crates.io-index` | `f96f9aafc8017a29aac9910047746450f7379d9e9bb9c7dae1cf6ff925aac4e0` | `Apache-2.0 WITH LLVM-exception` |
| `rustc-demangle` | `0.1.28` | `registry+https://github.com/rust-lang/crates.io-index` | `b74b56ffa8bb2830709a538c2cbcae9aa062db0d2a42563bfb09bdaae44020eb` | `MIT/Apache-2.0` |
| `rustc-hash` | `2.1.3` | `registry+https://github.com/rust-lang/crates.io-index` | `6b1e7f9a428571be2dc5bc0505c13fb6bf936822b894ec87abf8a08a4e51742d` | `Apache-2.0 OR MIT` |
| `rustix` | `1.1.6` | `registry+https://github.com/rust-lang/crates.io-index` | `e5e76742e5294153d4dde1207dbec5bdd81eef6fabdc0d2118babadabfd858aa` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `rustversion` | `1.0.23` | `registry+https://github.com/rust-lang/crates.io-index` | `cf54715a573b99ac80df0bc206da022bcd442c974952c7b9720069370852e21f` | `MIT OR Apache-2.0` |
| `scopeguard` | `1.2.0` | `registry+https://github.com/rust-lang/crates.io-index` | `94143f37725109f92c262ed2cf5e59bce7498c01bcc1502d7b9afe439a4e9f49` | `MIT OR Apache-2.0` |
| `semver` | `1.0.28` | `registry+https://github.com/rust-lang/crates.io-index` | `8a7852d02fc848982e0c167ef163aaff9cd91dc640ba85e263cb1ce46fae51cd` | `MIT OR Apache-2.0` |
| `serde` | `1.0.229` | `registry+https://github.com/rust-lang/crates.io-index` | `4148590afebada386688f18773da617792bf2ef03ffc1e4cbd2b1d45b023e0ba` | `MIT OR Apache-2.0` |
| `serde_core` | `1.0.229` | `registry+https://github.com/rust-lang/crates.io-index` | `67dca2c9c51e58a4791a4b1ed58308b39c64224d349a935ab5039aa360942a48` | `MIT OR Apache-2.0` |
| `serde_derive` | `1.0.229` | `registry+https://github.com/rust-lang/crates.io-index` | `e7a5d71263a5a7d47b41f6b3f06ba276f10cc18b0931f1799f710578e2309348` | `MIT OR Apache-2.0` |
| `serde_json` | `1.0.154` | `registry+https://github.com/rust-lang/crates.io-index` | `e7e9cc8b1b85264074fbcc02a88680c4096b1e47df8f739dceb03bf482f04bd6` | `MIT OR Apache-2.0` |
| `serde_spanned` | `0.6.9` | `registry+https://github.com/rust-lang/crates.io-index` | `bf41e0cfaf7226dca15e8197172c295a782857fcb97fad1808a166870dee75a3` | `MIT OR Apache-2.0` |
| `serde_spanned` | `1.1.3` | `registry+https://github.com/rust-lang/crates.io-index` | `9c187e0a369471c550af028cba56d4f4fa2a489ad28151ae95a4d340a2a8b782` | `MIT OR Apache-2.0` |
| `sha2` | `0.10.9` | `registry+https://github.com/rust-lang/crates.io-index` | `a7507d819769d01a365ab707794a4084392c824f54a7a6a7862f8c3d0892b283` | `MIT OR Apache-2.0` |
| `shlex` | `2.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `f8fadd59c855ef2080decdef8ff161eb6661b86933c9d82e5ba29dc602a55aba` | `MIT OR Apache-2.0` |
| `simdutf8` | `0.1.5` | `registry+https://github.com/rust-lang/crates.io-index` | `e3a9fe34e3e7a50316060351f37187a3f546bce95496156754b601a5fa71b76e` | `MIT OR Apache-2.0` |
| `slab` | `0.4.12` | `registry+https://github.com/rust-lang/crates.io-index` | `0c790de23124f9ab44544d7ac05d60440adc586479ce501c1d6d7da3cd8c9cf5` | `MIT` |
| `smallvec` | `1.16.6` | `registry+https://github.com/rust-lang/crates.io-index` | `3244542535d5de959d90ec55d1b5ff0fd2bb7b1310223907d5f11932847f7b59` | `MIT OR Apache-2.0` |
| `spdx` | `0.13.7` | `registry+https://github.com/rust-lang/crates.io-index` | `9704219ef7583d19c5f5ef7de4635606e5f6fc27528d41b6bae654cb5a3df1b3` | `Apache-2.0` |
| `stable_deref_trait` | `1.2.1` | `registry+https://github.com/rust-lang/crates.io-index` | `6ce2be8dc25455e1f91df71bfa12ad37d7af1092ae736f3a6cd0e37bc7810596` | `MIT OR Apache-2.0` |
| `syn` | `3.0.10` | `registry+https://github.com/rust-lang/crates.io-index` | `4ae9ccbea3a7b0b09443036490c8f34a8b1b760fd345e5c0dae0aac718faea79` | `MIT OR Apache-2.0` |
| `target-lexicon` | `0.13.6` | `registry+https://github.com/rust-lang/crates.io-index` | `8c447be3a2abfa84b2d91680c56600bd6b2873866de27b36ec911be705e291da` | `Apache-2.0 WITH LLVM-exception` |
| `termcolor` | `1.4.1` | `registry+https://github.com/rust-lang/crates.io-index` | `06794f8f6c5c898b3275aebefa6b8a1cb24cd2c6c79397ab15774837a0bc5755` | `Unlicense OR MIT` |
| `thiserror` | `2.0.21` | `registry+https://github.com/rust-lang/crates.io-index` | `09e52cb86a36cede5cb101bf8908837b3e4c6e5e59fe7fd85c23fb56200d189e` | `MIT OR Apache-2.0` |
| `thiserror-impl` | `2.0.21` | `registry+https://github.com/rust-lang/crates.io-index` | `fe5197923287db20a58125f0bc85c062f7f2c892de97b18c356f9efb14b28524` | `MIT OR Apache-2.0` |
| `toml` | `0.9.12+spec-1.1.0` | `registry+https://github.com/rust-lang/crates.io-index` | `cf92845e79fc2e2def6a5d828f0801e29a2f8acc037becc5ab08595c7d5e9863` | `MIT OR Apache-2.0` |
| `toml_datetime` | `0.6.11` | `registry+https://github.com/rust-lang/crates.io-index` | `22cddaf88f4fbc13c51aebbf5f8eceb5c7c5a9da2ac40a13519eb5b0a0e8f11c` | `MIT OR Apache-2.0` |
| `toml_datetime` | `0.7.5+spec-1.1.0` | `registry+https://github.com/rust-lang/crates.io-index` | `92e1cfed4a3038bc5a127e35a2d360f145e1f4b971b551a2ba5fd7aedf7e1347` | `MIT OR Apache-2.0` |
| `toml_edit` | `0.22.27` | `registry+https://github.com/rust-lang/crates.io-index` | `41fe8c660ae4257887cf66394862d21dbca4a6ddd26f04a3560410406a2f819a` | `MIT OR Apache-2.0` |
| `toml_parser` | `1.1.7+spec-1.1.0` | `registry+https://github.com/rust-lang/crates.io-index` | `0bb28d6e049a9766c3bd91a8326e6179f5b132dec87906bb97018ef7a2f3431a` | `MIT OR Apache-2.0` |
| `toml_writer` | `1.2.0+spec-1.1.0` | `registry+https://github.com/rust-lang/crates.io-index` | `009dbb7700f11c55ef83aebbe4c0e9cf1f1ac0844bd8d6f00dc38f302026e13a` | `MIT OR Apache-2.0` |
| `typenum` | `1.20.1` | `registry+https://github.com/rust-lang/crates.io-index` | `b6f5e870be6c3b371b77fe0ee0bafb859fa4964b4404c27de1d380043c4dda20` | `MIT OR Apache-2.0` |
| `unicode-ident` | `1.0.27` | `registry+https://github.com/rust-lang/crates.io-index` | `a2c754d6c33795a1c324727428e5a7dedb5b06195f9890bdbcba760d3e246563` | `(MIT OR Apache-2.0) AND Unicode-3.0` |
| `version_check` | `0.9.5` | `registry+https://github.com/rust-lang/crates.io-index` | `0b928f33d975fc6ad9f86c8f283853ad26bdd5b10b7f1542aa2fa15e2289105a` | `MIT/Apache-2.0` |
| `wasm-encoder` | `0.263.0` | `registry+https://github.com/rust-lang/crates.io-index` | `0b883a26aea02eaabe2d2c3fba7eb039ef5cdcb5d5201ae5551e73d5e251a81f` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wasm-metadata` | `0.263.0` | `registry+https://github.com/rust-lang/crates.io-index` | `8997a297f42413bee775d73a750def062ee1ec4a6d904703cb08046c0296774d` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wasmparser` | `0.263.0` | `registry+https://github.com/rust-lang/crates.io-index` | `4f5fa0a054ae153606df820eb0a84213e28cda41bbe04ba2628e71b6ba100fcb` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wasmprinter` | `0.263.0` | `registry+https://github.com/rust-lang/crates.io-index` | `b40c3aedc383a68866a7bae302578765c3f05c9e11ea6d242e5cc450f8300a26` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wasmtime` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `4fe4d7f7bae504c067d5eaf3c990f706f416d9aba0c86fbd17f69aa1625514c9` | `Apache-2.0 WITH LLVM-exception` |
| `wasmtime-environ` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `e121151e0fd47b956f9b6bc7959a0a48e10e4947ef133515073a7c3a952845f8` | `Apache-2.0 WITH LLVM-exception` |
| `wasmtime-internal-component-macro` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `ef79e1caafa01f06dc80d2c2125b80ee0a80ce4e429c2a5060d9c7efa0929c59` | `Apache-2.0 WITH LLVM-exception` |
| `wasmtime-internal-component-util` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `56db007f81976ef523c554928318e1ec5cb1e65247f9c964a9f223cab063d99e` | `Apache-2.0 WITH LLVM-exception` |
| `wasmtime-internal-core` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `07cb09d8608a4343c2f039f4ed8ef734c08733887e5e50a19711668c324a1efd` | `Apache-2.0 WITH LLVM-exception` |
| `wasmtime-internal-cranelift` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `158d190d15edb4baec25ea293c79b905b389c2354fccc6a59ae31974a30f024c` | `Apache-2.0 WITH LLVM-exception` |
| `wasmtime-internal-fiber` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `a9ac783ac0c8a20cf1bf1a33599345ed62dc8e7bddfa2929cedb68aa0722ec2f` | `Apache-2.0 WITH LLVM-exception` |
| `wasmtime-internal-jit-debug` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `2153e59eefff0626431d2c8eea389db01b3e10fcaeaf17a1c034772213902d73` | `Apache-2.0 WITH LLVM-exception` |
| `wasmtime-internal-jit-icache-coherence` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `25b5537454e038b22b38404f9efacb376fa65957064e5b39dff6b044ed46e007` | `Apache-2.0 WITH LLVM-exception` |
| `wasmtime-internal-unwinder` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `2f4f72e4d5be23320ee4dd70c8020e6ce861a0fb2851e91be91cbc842debddf8` | `Apache-2.0 WITH LLVM-exception` |
| `wasmtime-internal-versioned-export-macros` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `1af2217d501904ce9f9e1771bde6633ddb3c717d5dbef57c994f96acadb7a030` | `Apache-2.0 WITH LLVM-exception` |
| `wasmtime-internal-wit-bindgen` | `51.0.1` | `registry+https://github.com/rust-lang/crates.io-index` | `b9d9a611c2a63d553eee62a0555114ab221c54ae30d08d50b92f2ac2e449baa7` | `Apache-2.0 WITH LLVM-exception` |
| `winapi-util` | `0.1.11` | `registry+https://github.com/rust-lang/crates.io-index` | `c2a7b1c03c876122aa43f3020e6c3c3ee5c05081c9a00739faf7503aeba10d22` | `Unlicense OR MIT` |
| `windows-link` | `0.2.1` | `registry+https://github.com/rust-lang/crates.io-index` | `f0805222e57f7521d6a62e36fa9163bc891acd422f971defe97d64e70d0a4fe5` | `MIT OR Apache-2.0` |
| `windows-sys` | `0.61.2` | `registry+https://github.com/rust-lang/crates.io-index` | `ae137229bcbd6cdf0f7b80a31df61766145077ddf49416a728b02cb3921ff3fc` | `MIT OR Apache-2.0` |
| `winnow` | `0.7.15` | `registry+https://github.com/rust-lang/crates.io-index` | `df79d97927682d2fd8adb29682d1140b343be4ac0f08fd68b7765d9c059d3945` | `MIT` |
| `winnow` | `1.0.5` | `registry+https://github.com/rust-lang/crates.io-index` | `8c3b93199df0ab874cdf0c6a94f0a0dc3423fe41f1cafb62b8bd7b1deb277aef` | `MIT` |
| `wit-component` | `0.263.0` | `registry+https://github.com/rust-lang/crates.io-index` | `4189bd180353b942b788715519dff886517b540e648c6f6e5129f57429945bf7` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wit-parser` | `0.263.0` | `registry+https://github.com/rust-lang/crates.io-index` | `874d6ce9db4261cb66980ab14f3da066b24292497b6f46f988c0d1b9b27913f3` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `zmij` | `1.0.23` | `registry+https://github.com/rust-lang/crates.io-index` | `29666d0abbfad1e3dc4dcf6144730dd3a3ab225bbbdac83319345b1b44ccfc1b` | `MIT` |
<!-- platform-cargo-inventory:end -->

## Experimental component guest

The standalone `wasm32-wasip2` example uses `wit-bindgen` for its canonical ABI and
`dlmalloc` for guest allocations without ambient WASI imports. This lock is independent
of the root workspace and is not a supported SDK distribution.

<!-- platform-wasm-guest-inventory:begin -->
| Crate | Version | Registry source | SHA-256 | Declared SPDX expression |
|---|---|---|---|---|
| `anyhow` | `1.0.105` | `registry+https://github.com/rust-lang/crates.io-index` | `2cb931c189b85683d69a5cfad41d4d418671e1ac413dd209f3f2fc31e3cfd902` | `MIT OR Apache-2.0` |
| `bitflags` | `2.13.2` | `registry+https://github.com/rust-lang/crates.io-index` | `3ded4057c258ba199e2d26386d3af3780957ecaee6c4ef4041c6b4b8b97c0b06` | `MIT OR Apache-2.0` |
| `cfg-if` | `1.0.5` | `registry+https://github.com/rust-lang/crates.io-index` | `4e7648175b45a9a48536d676f68d918270699102aa8dab5496df06904c914600` | `MIT OR Apache-2.0` |
| `dlmalloc` | `0.2.14` | `registry+https://github.com/rust-lang/crates.io-index` | `ad5208a115eaba24916f7456929832e310a81518c641f93fee4f89aa93aa3675` | `MIT/Apache-2.0` |
| `equivalent` | `1.0.3` | `registry+https://github.com/rust-lang/crates.io-index` | `00d174d5400e5e8fd687ad1049e2f578285fa914201b1af7e8b112a4546bd826` | `Apache-2.0 OR MIT` |
| `foldhash` | `0.2.0` | `registry+https://github.com/rust-lang/crates.io-index` | `77ce24cb58228fbb8aa041425bb1050850ac19177686ea6e0f41a70416f56fdb` | `Zlib` |
| `hashbrown` | `0.17.2` | `registry+https://github.com/rust-lang/crates.io-index` | `735eaa21a6a5ffb2e84362faaeb90c05ba8e19797ca30428478cb6ea3a4921bc` | `MIT OR Apache-2.0` |
| `heck` | `0.5.0` | `registry+https://github.com/rust-lang/crates.io-index` | `2304e00983f87ffb38b55b444b5e3b60a884b5d30c0fca7d82fe33449bbe55ea` | `MIT OR Apache-2.0` |
| `id-arena` | `2.3.0` | `registry+https://github.com/rust-lang/crates.io-index` | `3d3067d79b975e8844ca9eb072e16b31c3c1c36928edf9c6789548c524d0d954` | `MIT/Apache-2.0` |
| `indexmap` | `2.14.2` | `registry+https://github.com/rust-lang/crates.io-index` | `cc4e190f5d26ca7051642629da2c52fc03bde85a03197c99408dcd291734c855` | `Apache-2.0 OR MIT` |
| `itoa` | `1.0.19` | `registry+https://github.com/rust-lang/crates.io-index` | `3bd1574e617a9a6c1f8f8181bd7e841e1f20e4277607ef28945765188d6284d4` | `MIT OR Apache-2.0` |
| `leb128fmt` | `0.1.0` | `registry+https://github.com/rust-lang/crates.io-index` | `09edd9e8b54e49e587e4f6295a7d29c3ea94d469cb40ab8ca70b288248a81db2` | `MIT OR Apache-2.0` |
| `libc` | `0.2.191` | `registry+https://github.com/rust-lang/crates.io-index` | `65cd87c9a6d60536580b316ad985726104730a5151c99845f2490428ef91240a` | `MIT OR Apache-2.0` |
| `log` | `0.4.35` | `registry+https://github.com/rust-lang/crates.io-index` | `5d15f86d12da44cd8d4ec3c73984537eb7f4cadcb9776a575a0a8a05ca11005c` | `MIT OR Apache-2.0` |
| `memchr` | `2.8.3` | `registry+https://github.com/rust-lang/crates.io-index` | `cf8baf1c55e62ffcace7a9f06f4bd9cd3f0c4beb022d3b367256b91b87513d98` | `Unlicense OR MIT` |
| `prettyplease` | `0.3.0` | `registry+https://github.com/rust-lang/crates.io-index` | `2bfe0f4c752e450fc2faf62654f1c134747922825d5b04ca717b8874f41a40c0` | `MIT OR Apache-2.0` |
| `proc-macro2` | `1.0.107` | `registry+https://github.com/rust-lang/crates.io-index` | `985e7ec9bb745e6ce6535b544d84d6cd6f7ad8bd711c398938ae983b91a766d9` | `MIT OR Apache-2.0` |
| `quote` | `1.0.47` | `registry+https://github.com/rust-lang/crates.io-index` | `1fbf4db142a473a8d80c26bbf18454ed458bf8d26c8219c331daecfdbd079001` | `MIT OR Apache-2.0` |
| `semver` | `1.0.28` | `registry+https://github.com/rust-lang/crates.io-index` | `8a7852d02fc848982e0c167ef163aaff9cd91dc640ba85e263cb1ce46fae51cd` | `MIT OR Apache-2.0` |
| `serde` | `1.0.229` | `registry+https://github.com/rust-lang/crates.io-index` | `4148590afebada386688f18773da617792bf2ef03ffc1e4cbd2b1d45b023e0ba` | `MIT OR Apache-2.0` |
| `serde_core` | `1.0.229` | `registry+https://github.com/rust-lang/crates.io-index` | `67dca2c9c51e58a4791a4b1ed58308b39c64224d349a935ab5039aa360942a48` | `MIT OR Apache-2.0` |
| `serde_derive` | `1.0.229` | `registry+https://github.com/rust-lang/crates.io-index` | `e7a5d71263a5a7d47b41f6b3f06ba276f10cc18b0931f1799f710578e2309348` | `MIT OR Apache-2.0` |
| `serde_json` | `1.0.154` | `registry+https://github.com/rust-lang/crates.io-index` | `e7e9cc8b1b85264074fbcc02a88680c4096b1e47df8f739dceb03bf482f04bd6` | `MIT OR Apache-2.0` |
| `syn` | `3.0.10` | `registry+https://github.com/rust-lang/crates.io-index` | `4ae9ccbea3a7b0b09443036490c8f34a8b1b760fd345e5c0dae0aac718faea79` | `MIT OR Apache-2.0` |
| `unicode-ident` | `1.0.27` | `registry+https://github.com/rust-lang/crates.io-index` | `a2c754d6c33795a1c324727428e5a7dedb5b06195f9890bdbcba760d3e246563` | `(MIT OR Apache-2.0) AND Unicode-3.0` |
| `wasm-encoder` | `0.262.0` | `registry+https://github.com/rust-lang/crates.io-index` | `4495a6f85dd94c411c749303efcbc5defade0b0cbdbc0541495241ab917a9b5a` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wasm-metadata` | `0.262.0` | `registry+https://github.com/rust-lang/crates.io-index` | `c86ff6668190d9fb70372b306b4f9fe8930f0e2f57ce72e4922bf2f117900949` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wasmparser` | `0.262.0` | `registry+https://github.com/rust-lang/crates.io-index` | `974d643b125b272607e2fff8012ea14a8328acd7621e4bafa7afb32500052b1b` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `windows-link` | `0.2.1` | `registry+https://github.com/rust-lang/crates.io-index` | `f0805222e57f7521d6a62e36fa9163bc891acd422f971defe97d64e70d0a4fe5` | `MIT OR Apache-2.0` |
| `windows-sys` | `0.61.2` | `registry+https://github.com/rust-lang/crates.io-index` | `ae137229bcbd6cdf0f7b80a31df61766145077ddf49416a728b02cb3921ff3fc` | `MIT OR Apache-2.0` |
| `wit-bindgen` | `0.63.0` | `registry+https://github.com/rust-lang/crates.io-index` | `b85a987ab61d365382d25c7d47e26edd48941b3bf6e3fbf76eff918bc71dab06` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wit-bindgen-core` | `0.63.0` | `registry+https://github.com/rust-lang/crates.io-index` | `775e122e390603abfacd548027016cd0113a6e2bf2f8ce6bdd3658b013456ea8` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wit-bindgen-rust` | `0.63.0` | `registry+https://github.com/rust-lang/crates.io-index` | `84e26e13b9d972026778d2ffb7985736de116026fdc8d9464f966e12df2eb240` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wit-bindgen-rust-macro` | `0.63.0` | `registry+https://github.com/rust-lang/crates.io-index` | `16a008a0d6b4840677326beb4edbeb210a2f1b7d0183fb7cc33f466b90fd7fb6` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wit-component` | `0.262.0` | `registry+https://github.com/rust-lang/crates.io-index` | `078def49fdb49cab405c3006e05793b3fdaf7069126ba6b9c97d01ec8c98fe4c` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `wit-parser` | `0.262.0` | `registry+https://github.com/rust-lang/crates.io-index` | `00f0dc051466ffe46787721fca3d088536f158ae400be044f1b1c386ba9397ad` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` |
| `zmij` | `1.0.23` | `registry+https://github.com/rust-lang/crates.io-index` | `29666d0abbfad1e3dc4dcf6144730dd3a3ab225bbbdac83319345b1b44ccfc1b` | `MIT` |
<!-- platform-wasm-guest-inventory:end -->
