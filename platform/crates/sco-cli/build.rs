// SPDX-License-Identifier: GPL-3.0-only
use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo::rerun-if-env-changed=SCO_WASM_BUNDLE_INDEX");
    println!(
        "cargo::rustc-env=SCO_BUILD_TARGET={}",
        env::var("TARGET").unwrap()
    );
    let source = env::var_os("SCO_WASM_BUNDLE_INDEX").map(|path| {
        let path = PathBuf::from(path);
        assert!(
            path.is_absolute(),
            "SCO_WASM_BUNDLE_INDEX must be an absolute path"
        );
        println!("cargo::rerun-if-changed={}", path.display());
        let metadata = fs::metadata(&path).expect("inspect build-time Wasm bundle index");
        assert!(metadata.len() <= 65536, "Wasm bundle index exceeds 64 KiB");
        fs::read_to_string(&path).expect("read build-time Wasm bundle index")
    });
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("wasm_index.rs");
    fs::write(
        output,
        format!("const EMBEDDED_INDEX: Option<&str> = {source:?};\n"),
    )
    .unwrap();
}
