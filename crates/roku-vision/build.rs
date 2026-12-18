//! The build script adds the icon resource to the Windows programs.
#![forbid(unsafe_code)]

use std::env;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let manifest_dir = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("Cargo must set CARGO_MANIFEST_DIR"),
    );
    let res_path = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("the crate sits two folders below the workspace root")
        .join("packaging")
        .join("windows")
        .join("roku-vision.res");

    println!("cargo:rerun-if-changed={}", res_path.display());

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os == "windows" && target_env == "msvc" {
        assert!(
            res_path.is_file(),
            "the Windows icon resource does not exist: {}",
            res_path.display()
        );
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    }
}
