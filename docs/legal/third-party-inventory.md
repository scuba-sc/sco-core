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
Windows and Linux target dependencies. It does not cover the SDK launcher or the independent
PR #349 tool. The standalone native author example and contract witnesses use only local paths.

`sco-plugin-native` uses `libloading` for native loader calls. `sco-package` uses `semver` for exact
selection, `serde`/`serde_json`, `toml`/`toml_edit` for typed manifests and locks, `spdx` for
expression parsing, `sha2` and `crc32fast` for archive/member integrity, and target-specific
`windows-sys` or `libc` for store publication. `sco-project` reuses the package and serialization
layers for local author actions; `sco-runtime` and `sco-host` use serialization for run reports.
None of these registry dependencies are in the normal ABI, contracts, SDK, or kernel closures.

Regenerate the table with `cargo xtask inventory`; `cargo xtask inventory --check` compares it to
the locked Cargo graph. `cargo deny check` evaluates advisories, registry sources and allowed
SPDX choices, not redistribution clearance.

<!-- platform-cargo-inventory:begin -->
| Crate | Version | Registry source | SHA-256 | Declared SPDX expression |
|---|---|---|---|---|
| `block-buffer` | `0.10.4` | `registry+https://github.com/rust-lang/crates.io-index` | `3078c7629b62d3f0439517fa394996acacc5cbc91c5a20d8c658e77abd503a71` | `MIT OR Apache-2.0` |
| `cfg-if` | `1.0.5` | `registry+https://github.com/rust-lang/crates.io-index` | `4e7648175b45a9a48536d676f68d918270699102aa8dab5496df06904c914600` | `MIT OR Apache-2.0` |
| `cpufeatures` | `0.2.17` | `registry+https://github.com/rust-lang/crates.io-index` | `59ed5838eebb26a2bb2e58f6d5b5316989ae9d08bab10e0e6d103e656d1b0280` | `MIT OR Apache-2.0` |
| `crc32fast` | `1.5.6` | `registry+https://github.com/rust-lang/crates.io-index` | `fd9ae8fcb3ea71b0b26338b4ffb13006bb175de8fd07921089a906ce7e5e6945` | `MIT OR Apache-2.0` |
| `crypto-common` | `0.1.7` | `registry+https://github.com/rust-lang/crates.io-index` | `78c8292055d1c1df0cce5d180393dc8cce0abec0a7102adb6c7b1eef6016d60a` | `MIT OR Apache-2.0` |
| `digest` | `0.10.7` | `registry+https://github.com/rust-lang/crates.io-index` | `9ed9a281f7bc9b7576e61468ba615a66a5c8cfdff42420a70aa82701a3b1e292` | `MIT OR Apache-2.0` |
| `equivalent` | `1.0.3` | `registry+https://github.com/rust-lang/crates.io-index` | `00d174d5400e5e8fd687ad1049e2f578285fa914201b1af7e8b112a4546bd826` | `Apache-2.0 OR MIT` |
| `generic-array` | `0.14.7` | `registry+https://github.com/rust-lang/crates.io-index` | `85649ca51fd72272d7821adaf274ad91c288277713d9c18820d8499a7ff69e9a` | `MIT` |
| `hashbrown` | `0.17.2` | `registry+https://github.com/rust-lang/crates.io-index` | `735eaa21a6a5ffb2e84362faaeb90c05ba8e19797ca30428478cb6ea3a4921bc` | `MIT OR Apache-2.0` |
| `indexmap` | `2.14.2` | `registry+https://github.com/rust-lang/crates.io-index` | `cc4e190f5d26ca7051642629da2c52fc03bde85a03197c99408dcd291734c855` | `Apache-2.0 OR MIT` |
| `itoa` | `1.0.19` | `registry+https://github.com/rust-lang/crates.io-index` | `3bd1574e617a9a6c1f8f8181bd7e841e1f20e4277607ef28945765188d6284d4` | `MIT OR Apache-2.0` |
| `libc` | `0.2.191` | `registry+https://github.com/rust-lang/crates.io-index` | `65cd87c9a6d60536580b316ad985726104730a5151c99845f2490428ef91240a` | `MIT OR Apache-2.0` |
| `libloading` | `0.8.9` | `registry+https://github.com/rust-lang/crates.io-index` | `d7c4b02199fee7c5d21a5ae7d8cfa79a6ef5bb2fc834d6e9058e89c825efdc55` | `ISC` |
| `memchr` | `2.8.3` | `registry+https://github.com/rust-lang/crates.io-index` | `cf8baf1c55e62ffcace7a9f06f4bd9cd3f0c4beb022d3b367256b91b87513d98` | `Unlicense OR MIT` |
| `proc-macro2` | `1.0.107` | `registry+https://github.com/rust-lang/crates.io-index` | `985e7ec9bb745e6ce6535b544d84d6cd6f7ad8bd711c398938ae983b91a766d9` | `MIT OR Apache-2.0` |
| `quote` | `1.0.47` | `registry+https://github.com/rust-lang/crates.io-index` | `1fbf4db142a473a8d80c26bbf18454ed458bf8d26c8219c331daecfdbd079001` | `MIT OR Apache-2.0` |
| `semver` | `1.0.28` | `registry+https://github.com/rust-lang/crates.io-index` | `8a7852d02fc848982e0c167ef163aaff9cd91dc640ba85e263cb1ce46fae51cd` | `MIT OR Apache-2.0` |
| `serde` | `1.0.229` | `registry+https://github.com/rust-lang/crates.io-index` | `4148590afebada386688f18773da617792bf2ef03ffc1e4cbd2b1d45b023e0ba` | `MIT OR Apache-2.0` |
| `serde_core` | `1.0.229` | `registry+https://github.com/rust-lang/crates.io-index` | `67dca2c9c51e58a4791a4b1ed58308b39c64224d349a935ab5039aa360942a48` | `MIT OR Apache-2.0` |
| `serde_derive` | `1.0.229` | `registry+https://github.com/rust-lang/crates.io-index` | `e7a5d71263a5a7d47b41f6b3f06ba276f10cc18b0931f1799f710578e2309348` | `MIT OR Apache-2.0` |
| `serde_json` | `1.0.154` | `registry+https://github.com/rust-lang/crates.io-index` | `e7e9cc8b1b85264074fbcc02a88680c4096b1e47df8f739dceb03bf482f04bd6` | `MIT OR Apache-2.0` |
| `serde_spanned` | `0.6.9` | `registry+https://github.com/rust-lang/crates.io-index` | `bf41e0cfaf7226dca15e8197172c295a782857fcb97fad1808a166870dee75a3` | `MIT OR Apache-2.0` |
| `serde_spanned` | `1.1.3` | `registry+https://github.com/rust-lang/crates.io-index` | `9c187e0a369471c550af028cba56d4f4fa2a489ad28151ae95a4d340a2a8b782` | `MIT OR Apache-2.0` |
| `sha2` | `0.10.9` | `registry+https://github.com/rust-lang/crates.io-index` | `a7507d819769d01a365ab707794a4084392c824f54a7a6a7862f8c3d0892b283` | `MIT OR Apache-2.0` |
| `smallvec` | `1.16.6` | `registry+https://github.com/rust-lang/crates.io-index` | `3244542535d5de959d90ec55d1b5ff0fd2bb7b1310223907d5f11932847f7b59` | `MIT OR Apache-2.0` |
| `spdx` | `0.13.7` | `registry+https://github.com/rust-lang/crates.io-index` | `9704219ef7583d19c5f5ef7de4635606e5f6fc27528d41b6bae654cb5a3df1b3` | `Apache-2.0` |
| `syn` | `3.0.10` | `registry+https://github.com/rust-lang/crates.io-index` | `4ae9ccbea3a7b0b09443036490c8f34a8b1b760fd345e5c0dae0aac718faea79` | `MIT OR Apache-2.0` |
| `toml` | `0.9.12+spec-1.1.0` | `registry+https://github.com/rust-lang/crates.io-index` | `cf92845e79fc2e2def6a5d828f0801e29a2f8acc037becc5ab08595c7d5e9863` | `MIT OR Apache-2.0` |
| `toml_datetime` | `0.6.11` | `registry+https://github.com/rust-lang/crates.io-index` | `22cddaf88f4fbc13c51aebbf5f8eceb5c7c5a9da2ac40a13519eb5b0a0e8f11c` | `MIT OR Apache-2.0` |
| `toml_datetime` | `0.7.5+spec-1.1.0` | `registry+https://github.com/rust-lang/crates.io-index` | `92e1cfed4a3038bc5a127e35a2d360f145e1f4b971b551a2ba5fd7aedf7e1347` | `MIT OR Apache-2.0` |
| `toml_edit` | `0.22.27` | `registry+https://github.com/rust-lang/crates.io-index` | `41fe8c660ae4257887cf66394862d21dbca4a6ddd26f04a3560410406a2f819a` | `MIT OR Apache-2.0` |
| `toml_parser` | `1.1.7+spec-1.1.0` | `registry+https://github.com/rust-lang/crates.io-index` | `0bb28d6e049a9766c3bd91a8326e6179f5b132dec87906bb97018ef7a2f3431a` | `MIT OR Apache-2.0` |
| `toml_writer` | `1.2.0+spec-1.1.0` | `registry+https://github.com/rust-lang/crates.io-index` | `009dbb7700f11c55ef83aebbe4c0e9cf1f1ac0844bd8d6f00dc38f302026e13a` | `MIT OR Apache-2.0` |
| `typenum` | `1.20.1` | `registry+https://github.com/rust-lang/crates.io-index` | `b6f5e870be6c3b371b77fe0ee0bafb859fa4964b4404c27de1d380043c4dda20` | `MIT OR Apache-2.0` |
| `unicode-ident` | `1.0.27` | `registry+https://github.com/rust-lang/crates.io-index` | `a2c754d6c33795a1c324727428e5a7dedb5b06195f9890bdbcba760d3e246563` | `(MIT OR Apache-2.0) AND Unicode-3.0` |
| `version_check` | `0.9.5` | `registry+https://github.com/rust-lang/crates.io-index` | `0b928f33d975fc6ad9f86c8f283853ad26bdd5b10b7f1542aa2fa15e2289105a` | `MIT/Apache-2.0` |
| `windows-link` | `0.2.1` | `registry+https://github.com/rust-lang/crates.io-index` | `f0805222e57f7521d6a62e36fa9163bc891acd422f971defe97d64e70d0a4fe5` | `MIT OR Apache-2.0` |
| `windows-sys` | `0.61.2` | `registry+https://github.com/rust-lang/crates.io-index` | `ae137229bcbd6cdf0f7b80a31df61766145077ddf49416a728b02cb3921ff3fc` | `MIT OR Apache-2.0` |
| `winnow` | `0.7.15` | `registry+https://github.com/rust-lang/crates.io-index` | `df79d97927682d2fd8adb29682d1140b343be4ac0f08fd68b7765d9c059d3945` | `MIT` |
| `winnow` | `1.0.5` | `registry+https://github.com/rust-lang/crates.io-index` | `8c3b93199df0ab874cdf0c6a94f0a0dc3423fe41f1cafb62b8bd7b1deb277aef` | `MIT` |
| `zmij` | `1.0.23` | `registry+https://github.com/rust-lang/crates.io-index` | `29666d0abbfad1e3dc4dcf6144730dd3a3ab225bbbdac83319345b1b44ccfc1b` | `MIT` |
<!-- platform-cargo-inventory:end -->
