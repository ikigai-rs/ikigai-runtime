//! Build `fixtures/comp-calc` when the `jail-fixtures` feature is on, for the end-to-end test of
//! the README's example. The default build does nothing here and needs no wasm toolchain. The
//! guest is built with its own `--target-dir` under `OUT_DIR`, as `ikigai-runtime-wasmtime`'s
//! build script does, so the inner cargo never contends for the outer build's lock.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    if env::var_os("CARGO_FEATURE_JAIL_FIXTURES").is_none() {
        return;
    }
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let fixture = manifest_dir.join("../../fixtures/comp-calc");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let target_dir = out_dir.join("guest-target");
    let status = Command::new(cargo)
        .args([
            "build",
            "--release",
            "--target",
            "wasm32-wasip2",
            "--manifest-path",
        ])
        .arg(fixture.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .expect("spawn cargo for comp-calc");
    assert!(status.success(), "building fixtures/comp-calc failed");
    let built = target_dir.join("wasm32-wasip2/release/comp_calc.wasm");
    std::fs::copy(&built, out_dir.join("comp_calc.wasm")).expect("copy comp_calc.wasm");
    println!("cargo:rerun-if-changed={}", fixture.join("src").display());
    println!("cargo:rerun-if-changed={}", fixture.join("wit").display());
    println!(
        "cargo:rerun-if-changed={}",
        fixture.join("Cargo.toml").display()
    );
}
