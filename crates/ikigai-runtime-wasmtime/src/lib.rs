//! The wasmtime implementation of the ikigai runtime: both tiers (R-D1).
//!
//! **The core-module tier** ([`WasmtimeCoreEngine`]) runs plain core modules under three calling
//! conventions, chosen per module from its exports ([`detect_convention`]):
//! 1. **numeric signatures** directly;
//! 2. the **ikigai-module ABI v1** (`ikigai_invoke` + `host_call`, ikigai-module's postcard
//!    session) — a fresh `Store` per session, with every `host_call` held to the session's
//!    capability; [`JailTransport`] mounts such a module into a kernel through ikigai-module's
//!    own `ModuleSpace`;
//! 3. **WASI p1 command modules** (stdin → stdout), under an empty, deterministic context.
//!
//! **The component tier** ([`component`]) runs WebAssembly components: the `ikigai:runtime`
//! worlds `endpoint` (no WASI authority) and `app` (the WASI a grant unlocks, built per call from
//! the grant → WASI plan), each export projected as an ikigai endpoint under
//! `urn:runtime:app:{app}:…` (R-D4) and each import bound to a kernel request at run time under
//! the caller's capability (R-D5).
//!
//! Either tier keeps its compiled forms on disk when given a [`CompiledCache`]: the first call
//! after a restart deserializes the form this host wrote instead of compiling (R-D7).
//!
//! Budgets (fuel · epoch · memory) come from [`Limits`](ikigai_runtime::Limits) as the meet of
//! the engine's host ceiling and the caller's grant; the error mapping is R-D10 (fuel and memory
//! → `OverBudget`, never transient; a budget deadline → `OverBudget`, a host deadline →
//! `Timeout`). Both tiers run **asynchronously**: a guest's kernel call awaits the kernel while
//! the guest itself sees a synchronous call (wasmtime fibers; `Config::async_support` is a no-op
//! in wasmtime 50 and is never called). A deadline also races the entire asynchronous call,
//! including host-call waits, using an executor-independent timer. Dropping the call drops the
//! store and bridge, but a write already sent may still finish at the host endpoint.
//!
//! A component invocation with `IssueContext::with_not_after` requires the kernel to supply an
//! operational clock (`Kernel::with_clock`); without one the invocation is refused. Remaining
//! time is sampled from that clock at dispatch, then measured by the timer's monotonic clock;
//! hosts must supply a progressing clock; later changes to that clock are not observed by the
//! timer. The current ikigai-module transport interface does
//! not expose that context to [`JailTransport`], so a core mount cannot enforce a caller's
//! `not_after`: its own configured limits still apply. Hosts needing that bound on a core mount
//! must enforce it outside `ModuleSpace` until the transport can carry the context.

pub mod artifact_store;
mod bridge;
mod budget;
pub mod compiled_cache;
pub mod component;
mod core_tier;
mod transport;
pub mod wasi;

pub use artifact_store::{
    address, parse_digest, AppSlot, ArtifactKind, ArtifactSpace, ArtifactStore, Condition, Held,
    ReplaceError, ReplaceReport, ReplaceStep, Threaded, ARTIFACT_PATTERN, ARTIFACT_READ,
    ARTIFACT_SET, ARTIFACT_WRITE, CONTENT_ARG, DEFAULT_MAX_ARTIFACT_BYTES,
};
pub use budget::Metering;
pub use compiled_cache::{CacheOutcome, CompiledCache, Origin};
pub use core_tier::{detect_convention, Compiled, SessionStdioSink, WasmtimeCoreEngine};
pub use ikigai_runtime::engine::Invoked;
pub use transport::JailTransport;
pub use wasi::{SessionStdio, SESSION_STDIO_CAPACITY};

use ikigai_runtime::loader::EngineCompatHash;

/// The wasmtime line this crate is pinned to (R-D17), named in every compatibility hash.
/// wasmtime's own compatibility hash already folds in its full version (its `module_version`).
pub(crate) const WASMTIME_LINE: &str = "50";

/// The engine-compatibility hash a compiled form is keyed by (R-D7), as a stable string: a
/// BLAKE3 digest over wasmtime's precompile-compatibility hash and the wasmtime line. Before
/// 0.5.x this was Rust's `DefaultHasher`, whose algorithm may change between Rust releases;
/// compiled files under the old name (`{cache}/wasmtime-50-{16 hex}/`) are misses, recompiled
/// under the new one, and never read again. They are not removed automatically: a host may
/// delete those directories at any time.
pub(crate) fn compat_hash(engine: &wasmtime::Engine) -> EngineCompatHash {
    use std::hash::Hash;
    let mut hasher = Blake3Hasher(blake3::Hasher::new());
    hasher.0.update(b"ikigai-runtime compat v2\0wasmtime ");
    hasher.0.update(WASMTIME_LINE.as_bytes());
    hasher.0.update(b"\0");
    engine.precompile_compatibility_hash().hash(&mut hasher);
    EngineCompatHash::new(format!(
        "wasmtime-{WASMTIME_LINE}-b3-{}",
        &hasher.0.finalize().to_hex()[..32]
    ))
}

/// A `Hasher` that feeds every byte it is given to BLAKE3, so the digest depends only on what
/// the `Hash` impl writes, never on the standard library's hashing algorithm.
struct Blake3Hasher(blake3::Hasher);

impl std::hash::Hasher for Blake3Hasher {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(&self) -> u64 {
        let digest = self.0.finalize();
        u64::from_le_bytes(digest.as_bytes()[..8].try_into().expect("eight bytes"))
    }
}
