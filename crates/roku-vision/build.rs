//! The build script adds the icon resource to the Windows programs, and sets the stack size
//! of their main thread.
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

    // The main thread of a Windows program has 1 MiB of stack by default. The session
    // futures need more in a debug build, and the program stopped with
    // STATUS_STACK_OVERFLOW. Use 8 MiB, the same as on Linux and macOS.
    if target_os == "windows" {
        if target_env == "msvc" {
            println!("cargo:rustc-link-arg-bins=/STACK:{MAIN_STACK_BYTES}");
        } else {
            println!("cargo:rustc-link-arg-bins=-Wl,--stack,{MAIN_STACK_BYTES}");
        }
    }
}

/// The stack size of the main thread of the Windows programs (8 MiB).
const MAIN_STACK_BYTES: u32 = 8 * 1024 * 1024;
