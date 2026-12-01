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

sco-core links nothing else into its targets, except the Rust crates that the repository-only `sco`
tool links (listed below). Build tools (CMake, compilers, the .NET SDK for the C# layer) are not
distributed.

### `sco` Rust dependencies

Cargo resolves the crates below from crates.io for the repository-only `tools/sco/` workspace; they
are not vendored and are in no SDK profile. The table is generated from `tools/sco/Cargo.lock` by
`python tools/sco/inventory.py --write` and checked by `python tools/sco/inventory.py --check`.

<!-- sco-crates:begin -->
| Crate | Version | Licence (SPDX) | Upstream | Cargo checksum |
|---|---|---|---|---|
| `aho-corasick` | `1.1.5` | `Unlicense OR MIT` | <https://crates.io/crates/aho-corasick/1.1.5> | `c982642fa9e8606056828ee9a8505737230110bb1099153c79efe865c59d12ba` |
| `bitflags` | `2.13.2` | `MIT OR Apache-2.0` | <https://crates.io/crates/bitflags/2.13.2> | `3ded4057c258ba199e2d26386d3af3780957ecaee6c4ef4041c6b4b8b97c0b06` |
| `block-buffer` | `0.12.1` | `MIT OR Apache-2.0` | <https://crates.io/crates/block-buffer/0.12.1> | `d2f6c7dbe95a6ed67ad9f18e57daf93a2f034c524b99fd2b76d18fdfeb6660aa` |
| `bumpalo` | `3.20.4` | `MIT OR Apache-2.0` | <https://crates.io/crates/bumpalo/3.20.4> | `87a0cf66fd1eb2fb7b822cb78370d82303750809bc6ba855f3f58e517d3238db` |
| `bytes` | `1.12.2` | `MIT` | <https://crates.io/crates/bytes/1.12.2> | `776dfebd015e2d8732c684a2c71003674ccb49457b539b9e82151ba38e96dd7c` |
| `caseless` | `0.2.2` | `MIT` | <https://crates.io/crates/caseless/0.2.2> | `8b6fd507454086c8edfd769ca6ada439193cdb209c7681712ef6275cccbfe5d8` |
| `cfg-if` | `1.0.5` | `MIT OR Apache-2.0` | <https://crates.io/crates/cfg-if/1.0.5> | `4e7648175b45a9a48536d676f68d918270699102aa8dab5496df06904c914600` |
| `const-oid` | `0.10.3` | `Apache-2.0 OR MIT` | <https://crates.io/crates/const-oid/0.10.3> | `be95d4a884358a21a199689323c29e9256b4a1b315e22f183d155422041d3a9a` |
| `cpufeatures` | `0.3.1` | `MIT OR Apache-2.0` | <https://crates.io/crates/cpufeatures/0.3.1> | `5ca28b0ae3115b884660db4118d803791fd6756b6e88f39c0f3f7859060d7566` |
| `crypto-common` | `0.2.2` | `MIT OR Apache-2.0` | <https://crates.io/crates/crypto-common/0.2.2> | `ce6e4c961d6cd6c9a86db418387425e8bdeaf05b3c8bc1411e6dca4c252f1453` |
| `digest` | `0.11.3` | `MIT OR Apache-2.0` | <https://crates.io/crates/digest/0.11.3> | `f1dd6dbb5841937940781866fa1281a1ff7bd3bf827091440879f9994983d5c2` |
| `dyn-clone` | `1.0.20` | `MIT OR Apache-2.0` | <https://crates.io/crates/dyn-clone/1.0.20> | `d0881ea181b1df73ff77ffaaf9c7544ecc11e82fba9b5f27b262a3c73a332555` |
| `equivalent` | `1.0.3` | `Apache-2.0 OR MIT` | <https://crates.io/crates/equivalent/1.0.3> | `00d174d5400e5e8fd687ad1049e2f578285fa914201b1af7e8b112a4546bd826` |
| `errno` | `0.3.15` | `MIT OR Apache-2.0` | <https://crates.io/crates/errno/0.3.15> | `e35d6e78f4cebb90e51d543db8fe41528851d6deeef6ef21ebd4bfdc1e784776` |
| `fastrand` | `2.5.0` | `Apache-2.0 OR MIT` | <https://crates.io/crates/fastrand/2.5.0> | `da7c62ceae207dd37ea5b845da6a0696c799f85e97da1ab5b7910be3c1c80223` |
| `foldhash` | `0.2.0` | `Zlib` | <https://crates.io/crates/foldhash/0.2.0> | `77ce24cb58228fbb8aa041425bb1050850ac19177686ea6e0f41a70416f56fdb` |
| `futures` | `0.3.34` | `MIT OR Apache-2.0` | <https://crates.io/crates/futures/0.3.34> | `9a31d2a3fbaaeb2af2368bbdd904aa8e812d3c04a1ee10d3171f52d556e5d0a3` |
| `futures-channel` | `0.3.34` | `MIT OR Apache-2.0` | <https://crates.io/crates/futures-channel/0.3.34> | `b1f9e3d69d39e4862ffed03ed071a76f9a13ba1d9109d355b0f0aa6b15e393c4` |
| `futures-core` | `0.3.34` | `MIT OR Apache-2.0` | <https://crates.io/crates/futures-core/0.3.34> | `92d699e522242e69e3003b94ecc1f960f3a5e015aa7c5d7486e65ad01dd94f5e` |
| `futures-executor` | `0.3.34` | `MIT OR Apache-2.0` | <https://crates.io/crates/futures-executor/0.3.34> | `031b47cf1a3c6cc8bc2fc76cd437f521619387907d469316e7c0bc278f1f5432` |
| `futures-io` | `0.3.34` | `MIT OR Apache-2.0` | <https://crates.io/crates/futures-io/0.3.34> | `53c0fa8157de1303bfffdaa1cc2a673bfffb60102f76b0ef4441659124373fed` |
| `futures-macro` | `0.3.34` | `MIT OR Apache-2.0` | <https://crates.io/crates/futures-macro/0.3.34> | `9fb9654ba8355388abeb8dcb4fc62f511300867002afc858860463bdd9fe0c44` |
| `futures-sink` | `0.3.34` | `MIT OR Apache-2.0` | <https://crates.io/crates/futures-sink/0.3.34> | `1944426bf7d03f1d14f708785e4b33efd750b36d48a157b836b3efc15ede8e1d` |
| `futures-task` | `0.3.34` | `MIT OR Apache-2.0` | <https://crates.io/crates/futures-task/0.3.34> | `cd417de3d1d015fc3bfd2b1ea46dfc7bab72ef86f1cc7cc9c78e728b34a6d1fd` |
| `futures-util` | `0.3.34` | `MIT OR Apache-2.0` | <https://crates.io/crates/futures-util/0.3.34> | `0d50a92467f8ba5dd6e3ee5d4bd04d73ab2e4e1c44474a0674821dfce14b79bc` |
| `getrandom` | `0.4.3` | `MIT OR Apache-2.0` | <https://crates.io/crates/getrandom/0.4.3> | `300e883d756b2e4ec94e02791f39b04b522276138852cfc41d9fb7e904106099` |
| `hashbrown` | `0.17.2` | `MIT OR Apache-2.0` | <https://crates.io/crates/hashbrown/0.17.2> | `735eaa21a6a5ffb2e84362faaeb90c05ba8e19797ca30428478cb6ea3a4921bc` |
| `hybrid-array` | `0.4.15` | `MIT OR Apache-2.0` | <https://crates.io/crates/hybrid-array/0.4.15> | `27f864f10dfb56725ce5ce5472bc52252c8f93a4ab86327122cebf62c5f59a17` |
| `indexmap` | `2.14.2` | `Apache-2.0 OR MIT` | <https://crates.io/crates/indexmap/2.14.2> | `cc4e190f5d26ca7051642629da2c52fc03bde85a03197c99408dcd291734c855` |
| `itoa` | `1.0.19` | `MIT OR Apache-2.0` | <https://crates.io/crates/itoa/1.0.19> | `3bd1574e617a9a6c1f8f8181bd7e841e1f20e4277607ef28945765188d6284d4` |
| `jiff` | `1.0.3` | `Unlicense OR MIT` | <https://crates.io/crates/jiff/1.0.3> | `107f2e89536b6818514025f6787b0d94d819e54fe3b40365275fc753de485b3f` |
| `jiff-core` | `1.0.2` | `Unlicense OR MIT` | <https://crates.io/crates/jiff-core/1.0.2> | `d44c923edf2bf456a982253f1a9ee1f6e89e421dffd0065d9b9a581da0def58f` |
| `jiff-static` | `1.0.3` | `Unlicense OR MIT` | <https://crates.io/crates/jiff-static/1.0.3> | `4996f71e569e3a3e32b925c28ef8f0027dc30bb1d594b33eeda409eea185f5c8` |
| `js-sys` | `0.3.107` | `MIT OR Apache-2.0` | <https://crates.io/crates/js-sys/0.3.107> | `8dc09d2154098bbf4ef54eab6b117a3c24cbbffe94046b16ee6d6d4510584d3a` |
| `junction` | `2.1.0` | `MIT` | <https://crates.io/crates/junction/2.1.0> | `cde48f36530cbd91b65f050101e6c056d6eb743cea2a8f0f19beef69c6742ff8` |
| `libc` | `0.2.191` | `MIT OR Apache-2.0` | <https://crates.io/crates/libc/0.2.191> | `65cd87c9a6d60536580b316ad985726104730a5151c99845f2490428ef91240a` |
| `linux-raw-sys` | `0.12.1` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | <https://crates.io/crates/linux-raw-sys/0.12.1> | `32a66949e030da00e8c7d4434b251670a91556f4144941d37452769c25d58a53` |
| `log` | `0.4.35` | `MIT OR Apache-2.0` | <https://crates.io/crates/log/0.4.35> | `5d15f86d12da44cd8d4ec3c73984537eb7f4cadcb9776a575a0a8a05ca11005c` |
| `memchr` | `2.8.3` | `Unlicense OR MIT` | <https://crates.io/crates/memchr/2.8.3> | `cf8baf1c55e62ffcace7a9f06f4bd9cd3f0c4beb022d3b367256b91b87513d98` |
| `once_cell` | `1.21.4` | `MIT OR Apache-2.0` | <https://crates.io/crates/once_cell/1.21.4> | `9f7c3e4beb33f85d45ae3e3a1792185706c8e16d043238c593331cc7cd313b50` |
| `pastey` | `0.2.3` | `MIT OR Apache-2.0` | <https://crates.io/crates/pastey/0.2.3> | `2ee67f1008b1ba2321834326597b8e186293b049a023cdef258527550b9935b4` |
| `percent-encoding` | `2.3.2` | `MIT OR Apache-2.0` | <https://crates.io/crates/percent-encoding/2.3.2> | `9b4f627cb1b25917193a259e49bdad08f671f8d9708acfd5fe0a8c1455d87220` |
| `pin-project-lite` | `0.2.18` | `Apache-2.0 OR MIT` | <https://crates.io/crates/pin-project-lite/0.2.18> | `c938015719552d665fd0553b90d96cd7ff58e83e4c061ca99e6bb78865a72752` |
| `portable-atomic` | `1.15.0` | `Apache-2.0 OR MIT` | <https://crates.io/crates/portable-atomic/1.15.0> | `05c8b63e8d9609db387f0324918f81d68fe27748f084ef092fb35954d0539a85` |
| `portable-atomic-util` | `0.2.8` | `Apache-2.0 OR MIT` | <https://crates.io/crates/portable-atomic-util/0.2.8> | `10ab3eb7f3becc3a1cbc4f2c6f20267996cfc1a6467a873763411b136a122715` |
| `proc-macro2` | `1.0.107` | `MIT OR Apache-2.0` | <https://crates.io/crates/proc-macro2/1.0.107> | `985e7ec9bb745e6ce6535b544d84d6cd6f7ad8bd711c398938ae983b91a766d9` |
| `quote` | `1.0.47` | `MIT OR Apache-2.0` | <https://crates.io/crates/quote/1.0.47> | `1fbf4db142a473a8d80c26bbf18454ed458bf8d26c8219c331daecfdbd079001` |
| `r-efi` | `6.0.0` | `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | <https://crates.io/crates/r-efi/6.0.0> | `f8dcc9c7d52a811697d2151c701e0d08956f92b0e24136cf4cf27b57a6a0d9bf` |
| `ref-cast` | `1.0.27` | `MIT OR Apache-2.0` | <https://crates.io/crates/ref-cast/1.0.27> | `7e440fb4e4b4147295338efb76001ab9e4efc0e5839df2c47fc5ac2381d365c3` |
| `ref-cast-impl` | `1.0.27` | `MIT OR Apache-2.0` | <https://crates.io/crates/ref-cast-impl/1.0.27> | `92ecd8964f8453721699a1ed72037b0db49ce2f5a5138486ee89bed6f67cdf3a` |
| `regex` | `1.13.2` | `MIT OR Apache-2.0` | <https://crates.io/crates/regex/1.13.2> | `9807af0e638c12e753aa1b4e601791bf2a8f71274023c8bbeec12fc149950857` |
| `regex-automata` | `0.4.19` | `MIT OR Apache-2.0` | <https://crates.io/crates/regex-automata/0.4.19> | `41d60ef07df457506a0a1a2073112eb4aae5733dbd2813c3da77d1b0fd441158` |
| `regex-syntax` | `0.8.12` | `MIT OR Apache-2.0` | <https://crates.io/crates/regex-syntax/0.8.12> | `d902046e6a28a1e4c3cab97258a0ce11e994903f01c2d97a9447a0b3df85f4f6` |
| `rmcp` | `3.12.0` | `Apache-2.0` | <https://crates.io/crates/rmcp/3.12.0> | `fc4fa9a7558c480e1817c0f02e9a73782001ac1f47fb9d26cc073915963282ea` |
| `rustix` | `1.1.6` | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | <https://crates.io/crates/rustix/1.1.6> | `e5e76742e5294153d4dde1207dbec5bdd81eef6fabdc0d2118babadabfd858aa` |
| `rustversion` | `1.0.23` | `MIT OR Apache-2.0` | <https://crates.io/crates/rustversion/1.0.23> | `cf54715a573b99ac80df0bc206da022bcd442c974952c7b9720069370852e21f` |
| `schemars` | `1.2.3` | `MIT` | <https://crates.io/crates/schemars/1.2.3> | `ab508826f74a77ca9d5aba6ff19b522583ee3eaf28a19384ff3d0e5835fadf6e` |
| `schemars_derive` | `1.2.3` | `MIT` | <https://crates.io/crates/schemars_derive/1.2.3> | `e1c3a92094fa7d61aa124645844facb6b554dfc797136d0f5fd1f890e2bffc69` |
| `scopeguard` | `1.2.0` | `MIT OR Apache-2.0` | <https://crates.io/crates/scopeguard/1.2.0> | `94143f37725109f92c262ed2cf5e59bce7498c01bcc1502d7b9afe439a4e9f49` |
| `serde` | `1.0.229` | `MIT OR Apache-2.0` | <https://crates.io/crates/serde/1.0.229> | `4148590afebada386688f18773da617792bf2ef03ffc1e4cbd2b1d45b023e0ba` |
| `serde_core` | `1.0.229` | `MIT OR Apache-2.0` | <https://crates.io/crates/serde_core/1.0.229> | `67dca2c9c51e58a4791a4b1ed58308b39c64224d349a935ab5039aa360942a48` |
| `serde_derive` | `1.0.229` | `MIT OR Apache-2.0` | <https://crates.io/crates/serde_derive/1.0.229> | `e7a5d71263a5a7d47b41f6b3f06ba276f10cc18b0931f1799f710578e2309348` |
| `serde_derive_internals` | `0.30.0` | `MIT OR Apache-2.0` | <https://crates.io/crates/serde_derive_internals/0.30.0> | `f852137cce035d6a4df67ccce505ff6b3e9fd3a10e3e52b24dc71e650bb1a9bd` |
| `serde_json` | `1.0.154` | `MIT OR Apache-2.0` | <https://crates.io/crates/serde_json/1.0.154> | `e7e9cc8b1b85264074fbcc02a88680c4096b1e47df8f739dceb03bf482f04bd6` |
| `sha2` | `0.11.3` | `MIT OR Apache-2.0` | <https://crates.io/crates/sha2/0.11.3> | `820083d430c52864bf834423fc988cbcf61685d6f9d22a765a64e3f6cfe3521c` |
| `slab` | `0.4.12` | `MIT` | <https://crates.io/crates/slab/0.4.12> | `0c790de23124f9ab44544d7ac05d60440adc586479ce501c1d6d7da3cd8c9cf5` |
| `syn` | `2.0.119` | `MIT OR Apache-2.0` | <https://crates.io/crates/syn/2.0.119> | `872831b642d1a07999a962a351ed35b955ea2cfc8f3862091e2a240a84f17297` |
| `syn` | `3.0.10` | `MIT OR Apache-2.0` | <https://crates.io/crates/syn/3.0.10> | `4ae9ccbea3a7b0b09443036490c8f34a8b1b760fd345e5c0dae0aac718faea79` |
| `tempfile` | `3.27.0` | `MIT OR Apache-2.0` | <https://crates.io/crates/tempfile/3.27.0> | `32497e9a4c7b38532efcdebeef879707aa9f794296a4f0244f6f69e9bc8574bd` |
| `thiserror` | `2.0.21` | `MIT OR Apache-2.0` | <https://crates.io/crates/thiserror/2.0.21> | `09e52cb86a36cede5cb101bf8908837b3e4c6e5e59fe7fd85c23fb56200d189e` |
| `thiserror-impl` | `2.0.21` | `MIT OR Apache-2.0` | <https://crates.io/crates/thiserror-impl/2.0.21> | `fe5197923287db20a58125f0bc85c062f7f2c892de97b18c356f9efb14b28524` |
| `tinyvec` | `1.13.3` | `Zlib OR Apache-2.0 OR MIT` | <https://crates.io/crates/tinyvec/1.13.3> | `fd3ca314f692efd6c868f8408f53fe444634a845f96c028b97d35f6a1f79f0ee` |
| `tokio` | `1.54.1` | `MIT` | <https://crates.io/crates/tokio/1.54.1> | `b52fd3255258d26fac7264ab5a76b53c13367136dc011d3d6ad4f8ed070396a3` |
| `tokio-macros` | `2.7.2` | `MIT` | <https://crates.io/crates/tokio-macros/2.7.2> | `78773a2a397f451582ce068015985c33193cf6dea8b74d2a639fe457b2f07b0e` |
| `tokio-util` | `0.7.20` | `MIT` | <https://crates.io/crates/tokio-util/0.7.20> | `e464cf451ba96ebfc6f9b6542f17ee8b8956e33f1e40d9690624e59d7a7f8a4b` |
| `toml_datetime` | `1.1.3+spec-1.1.0` | `MIT OR Apache-2.0` | <https://crates.io/crates/toml_datetime/1.1.3+spec-1.1.0> | `173f25c883cd2176a2d8212155638c0a60d484a9d84546d270866f40f56b6e49` |
| `toml_edit` | `0.25.21+spec-1.1.0` | `MIT OR Apache-2.0` | <https://crates.io/crates/toml_edit/0.25.21+spec-1.1.0> | `88497dab46de5bf343ec66b05c251e48c6213f3e9170c70a70a823f7abe886a4` |
| `toml_parser` | `1.1.7+spec-1.1.0` | `MIT OR Apache-2.0` | <https://crates.io/crates/toml_parser/1.1.7+spec-1.1.0> | `0bb28d6e049a9766c3bd91a8326e6179f5b132dec87906bb97018ef7a2f3431a` |
| `toml_writer` | `1.2.0+spec-1.1.0` | `MIT OR Apache-2.0` | <https://crates.io/crates/toml_writer/1.2.0+spec-1.1.0> | `009dbb7700f11c55ef83aebbe4c0e9cf1f1ac0844bd8d6f00dc38f302026e13a` |
| `tracing` | `0.1.44` | `MIT` | <https://crates.io/crates/tracing/0.1.44> | `63e71662fa4b2a2c3a26f570f037eb95bb1f85397f3cd8076caed2f026a6d100` |
| `tracing-attributes` | `0.1.31` | `MIT` | <https://crates.io/crates/tracing-attributes/0.1.31> | `7490cfa5ec963746568740651ac6781f701c9c5ea257c58e057f3ba8cf69e8da` |
| `tracing-core` | `0.1.36` | `MIT` | <https://crates.io/crates/tracing-core/0.1.36> | `db97caf9d906fbde555dd62fa95ddba9eecfd14cb388e4f491a66d74cd5fb79a` |
| `typenum` | `1.20.1` | `MIT OR Apache-2.0` | <https://crates.io/crates/typenum/1.20.1> | `b6f5e870be6c3b371b77fe0ee0bafb859fa4964b4404c27de1d380043c4dda20` |
| `unicode-general-category` | `1.1.0` | `Apache-2.0` | <https://crates.io/crates/unicode-general-category/1.1.0> | `0b993bddc193ae5bd0d623b49ec06ac3e9312875fdae725a975c51db1cc1677f` |
| `unicode-ident` | `1.0.27` | `(MIT OR Apache-2.0) AND Unicode-3.0` | <https://crates.io/crates/unicode-ident/1.0.27> | `a2c754d6c33795a1c324727428e5a7dedb5b06195f9890bdbcba760d3e246563` |
| `unicode-normalization` | `0.1.26` | `(MIT OR Apache-2.0) AND Unicode-3.0` | <https://crates.io/crates/unicode-normalization/0.1.26> | `75cd3fb03d5288b3ba9a1ee103ac7e9cbb59f0b03d64f8ddfcc04dd42758a85d` |
| `uuid` | `1.29.3` | `Apache-2.0 OR MIT` | <https://crates.io/crates/uuid/1.29.3> | `3c14b15dffa2f4bd712103e857140aa04a4f2ff6e955c77d7eb8e53ee02a3b64` |
| `wasm-bindgen` | `0.2.130` | `MIT OR Apache-2.0` | <https://crates.io/crates/wasm-bindgen/0.2.130> | `a0181c14ddd6c7b8b0b0132a5f1ea2f32be0d893cd3ea97b6e3b28886b8a3d1c` |
| `wasm-bindgen-macro` | `0.2.130` | `MIT OR Apache-2.0` | <https://crates.io/crates/wasm-bindgen-macro/0.2.130> | `6e931a02a39abdbf66966fc35902b5ed58344750a70885bed4ebb3d8eaf28ed9` |
| `wasm-bindgen-macro-support` | `0.2.130` | `MIT OR Apache-2.0` | <https://crates.io/crates/wasm-bindgen-macro-support/0.2.130> | `2ca4b54280e455bd831e33a6b8e734baf432fe63fbc35c42ac14ce67a043a53a` |
| `wasm-bindgen-shared` | `0.2.130` | `MIT OR Apache-2.0` | <https://crates.io/crates/wasm-bindgen-shared/0.2.130> | `3b1f9c3798725016c6ee5f2f57869ec0831e8bbc0ab0310a86e787e97f41389e` |
| `winapi-util` | `0.1.11` | `Unlicense OR MIT` | <https://crates.io/crates/winapi-util/0.1.11> | `c2a7b1c03c876122aa43f3020e6c3c3ee5c05081c9a00739faf7503aeba10d22` |
| `windows-link` | `0.2.1` | `MIT OR Apache-2.0` | <https://crates.io/crates/windows-link/0.2.1> | `f0805222e57f7521d6a62e36fa9163bc891acd422f971defe97d64e70d0a4fe5` |
| `windows-sys` | `0.61.2` | `MIT OR Apache-2.0` | <https://crates.io/crates/windows-sys/0.61.2> | `ae137229bcbd6cdf0f7b80a31df61766145077ddf49416a728b02cb3921ff3fc` |
| `winnow` | `1.0.5` | `MIT` | <https://crates.io/crates/winnow/1.0.5> | `8c3b93199df0ab874cdf0c6a94f0a0dc3423fe41f1cafb62b8bd7b1deb277aef` |
| `zmij` | `1.0.23` | `MIT` | <https://crates.io/crates/zmij/1.0.23> | `29666d0abbfad1e3dc4dcf6144730dd3a3ab225bbbdac83319345b1b44ccfc1b` |
<!-- sco-crates:end -->
