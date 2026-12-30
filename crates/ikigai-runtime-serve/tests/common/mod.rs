#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ikigai_runtime_serve::host::Log;
use ikigai_runtime_wasmtime::{parse_digest, ArtifactStore};

/// `acme:math/math`: `add(a, b) -> s32`.
pub const ADD: &str = r#"(component
    (core module $m
        (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))
    (core instance $i (instantiate $m))
    (func $add (param "a" s32) (param "b" s32) (result s32) (canon lift (core func $i "add")))
    (instance $math (export "add" (func $add)))
    (export "acme:math/math" (instance $math))
)"#;

/// The same interface, but `add` multiplies: a second digest whose answers differ.
pub const MUL: &str = r#"(component
    (core module $m
        (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.mul))
    (core instance $i (instantiate $m))
    (func $add (param "a" s32) (param "b" s32) (result s32) (canon lift (core func $i "add")))
    (instance $math (export "add" (func $add)))
    (export "acme:math/math" (instance $math))
)"#;

/// `acme:nums/nums`: `seven() -> u32` and `nine() -> u32`, what a binding points at.
pub const NUMS: &str = r#"(component
    (core module $m
        (func (export "seven") (result i32) i32.const 7)
        (func (export "nine") (result i32) i32.const 9))
    (core instance $i (instantiate $m))
    (func $seven (result u32) (canon lift (core func $i "seven")))
    (func $nine (result u32) (canon lift (core func $i "nine")))
    (instance $nums (export "seven" (func $seven)) (export "nine" (func $nine)))
    (export "acme:nums/nums" (instance $nums))
)"#;

/// `acme:geo/app`: `where() -> u32`, answered by its `acme:geo/lookup.find` import.
pub const GEO: &str = r#"(component
    (import "acme:geo/lookup@1.0.0" (instance $geo (export "find" (func (result u32)))))
    (alias export $geo "find" (func $find))
    (core func $find_low (canon lower (func $find)))
    (core module $m
        (import "geo" "find" (func $f (result i32)))
        (func (export "where") (result i32) call $f))
    (core instance $i (instantiate $m (with "geo" (instance (export "find" (func $find_low))))))
    (func $where (result u32) (canon lift (core func $i "where")))
    (instance $app (export "where" (func $where)))
    (export "acme:geo/app" (instance $app))
)"#;

pub fn digest_of(bytes: &[u8]) -> String {
    format!("blake3:{}", blake3::hash(bytes).to_hex())
}

/// A fresh directory under the system's temporary directory.
pub fn scratch(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    // Short: a socket path holds at most 104 bytes on macOS, and its temporary directory is long.
    #[cfg(unix)]
    let base = PathBuf::from("/tmp");
    #[cfg(not(unix))]
    let base = std::env::temp_dir();
    let name: String = name.chars().take(8).collect();
    let dir = base.join(format!(
        "iks-{name}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The socket's directory must be this user's alone (ikigai-ipc refuses one others can write).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    dir.canonicalize().unwrap()
}

/// A store holding each of `artifacts`.
pub fn store_with(dir: &Path, artifacts: &[&str]) -> Arc<ArtifactStore> {
    let store = Arc::new(ArtifactStore::new(dir.join("store")));
    std::fs::create_dir_all(dir.join("store")).unwrap();
    for a in artifacts {
        let d = parse_digest(&digest_of(a.as_bytes())).unwrap();
        store.put(&d, a.as_bytes()).unwrap();
    }
    store
}

/// A log that keeps its lines.
pub fn kept_log() -> (Log, Arc<Mutex<Vec<String>>>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let keep = Arc::clone(&lines);
    (
        Arc::new(move |line: &str| keep.lock().unwrap().push(line.to_string())),
        lines,
    )
}

pub const PREFIXES: &str = "@prefix rt: <https://ikigai-rs.dev/ns/runtime#> .\n\
@prefix ik: <https://ikigai-rs.dev/ns#> .\n\
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n";

/// One app node.
pub fn app(name: &str, artifact: &str, extra: &str) -> String {
    format!(
        "<urn:example:app:{name}> a rt:App ; rt:name \"{name}\" ; rt:artifact \"{}\"{extra} .\n",
        digest_of(artifact.as_bytes())
    )
}

/// Remove a test's directory when it ends.
pub fn remove(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}
