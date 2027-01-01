//! The **core-module tier** on wasmtime (R-D1, R-D6): three calling conventions, a fresh `Store`
//! per session, budgets from [`Limits`], and every `host_call` held to the session's capability.
//! A session module may also import WASI p1, linked against the empty context (R-D6 point 2,
//! amended 2026-11-12).

use std::sync::Arc;
use std::time::Instant;

use ikigai_core::{Capability, Error};
use ikigai_module::{ModuleCall, ModuleError, ModuleReply};
use ikigai_runtime::session::{
    abi::AbiModuleReply, pack, unpack, EXPORT_ALLOC, EXPORT_FREE, EXPORT_INVOKE, EXPORT_MEMORY,
    IMPORT_HOST_CALL, IMPORT_MODULE,
};
use ikigai_runtime::space::Convention;
use ikigai_runtime::{
    loader::{ArtifactDigest, CompiledKey, EngineCompatHash},
    Call, CoreEngine, EngineError, HostResolver, Invoked, Limits, Output, Value,
};
use wasmtime::{Caller, Engine, Extern, Instance, Linker, Module, ResourceLimiter, Store, Val};

use crate::budget::{
    apply_budget, check_metering, consumed_of, engine_with, trap_to_error, werr, EpochTicker,
    MemLimiter, Metering, NanForm,
};
use crate::compiled_cache::{CacheOutcome, CompiledCache, Origin};
use crate::wasi::{BoundedCapture, SessionStdio, SESSION_STDIO_CAPACITY};

/// A compiled core module, cacheable by digest and engine-compatibility hash (R-D7).
pub struct Compiled {
    module: Module,
    exports: Vec<String>,
    digest: ArtifactDigest,
}

impl Compiled {
    /// The module's export names, for convention detection.
    pub fn exports(&self) -> &[String] {
        &self.exports
    }

    /// The digest of the bytes it was compiled from (the artifact's name, R-D7).
    pub fn digest(&self) -> &ArtifactDigest {
        &self.digest
    }
}

/// Which calling convention a module's exports select (R-D6). `ikigai_invoke` + the allocator
/// means the ABI v1 session; a `_start` export means a WASI p1 command; otherwise the caller
/// names a numeric export.
pub fn detect_convention(compiled: &Compiled) -> Convention {
    let has = |name: &str| compiled.exports.iter().any(|e| e == name);
    if has(EXPORT_INVOKE) && has(EXPORT_ALLOC) && has(EXPORT_FREE) {
        Convention::Session
    } else if has("_start") {
        Convention::Command
    } else {
        Convention::Numeric
    }
}

/// Where a J2 session's captured stdout and stderr go when the call ends (R-D6 point 2).
pub type SessionStdioSink = Arc<dyn Fn(&SessionStdio) + Send + Sync>;

/// The WASI p1 import module a J2 session may also import (R-D6 point 2, amended 2026-11-12).
const WASI_P1: &str = "wasi_snapshot_preview1";

/// The wasmtime core-module engine (R-D1).
pub struct WasmtimeCoreEngine {
    engine: Engine,
    ceiling: Limits,
    metering: Metering,
    nans: NanForm,
    _ticker: EpochTicker,
    disk: Option<CompiledCache>,
    session_stdio: Option<SessionStdioSink>,
}

impl WasmtimeCoreEngine {
    /// Build the engine with a host ceiling, metering by fuel and epoch. **There is no silent
    /// unlimited default**: an unbounded ceiling is refused here, so the runtime "refuses to
    /// start" (R-D10, J2's rule). Every run's effective budget is `ceiling.meet(&caller_limits)`,
    /// so it is always bounded.
    pub fn new(ceiling: Limits) -> Result<Self, EngineError> {
        Self::with_metering(ceiling, Metering::FuelAndEpoch)
    }

    /// Build the engine with an explicit [`Metering`]: an epoch-only engine skips fuel's cost
    /// and refuses any run that asks for a fuel budget.
    pub fn with_metering(ceiling: Limits, metering: Metering) -> Result<Self, EngineError> {
        Self::with_nan_form(ceiling, metering, NanForm::AsComputed)
    }

    /// Build the engine with an explicit [`NanForm`] as well: [`NanForm::Canonical`] for the
    /// jobs a second machine must repeat (design section 5.5). There is no job type yet; when
    /// there is, a job that needs one form says so, and the host compares that with
    /// [`WasmtimeCoreEngine::nan_form`] and refuses the job rather than run it on this engine.
    pub fn with_nan_form(
        ceiling: Limits,
        metering: Metering,
        nans: NanForm,
    ) -> Result<Self, EngineError> {
        let engine = engine_with(&ceiling, metering, nans)?;
        let ticker = EpochTicker::start(&engine);
        Ok(WasmtimeCoreEngine {
            engine,
            ceiling,
            metering,
            nans,
            _ticker: ticker,
            disk: None,
            session_stdio: None,
        })
    }

    /// Keep compiled forms in `cache`, the host's own directory, so a restarted host loads them
    /// instead of compiling (R-D7).
    pub fn with_compiled_cache(mut self, cache: CompiledCache) -> Self {
        self.disk = Some(cache);
        self
    }

    /// Hand what a J2 session's guest wrote to stdout and stderr to `sink` when each call ends,
    /// to log or discard (R-D6 point 2). Without one it is discarded. It never reaches the host
    /// process's own stdio, and never the reply.
    pub fn with_session_stdio(mut self, sink: SessionStdioSink) -> Self {
        self.session_stdio = Some(sink);
        self
    }

    /// Compile module bytes, through the on-disk cache when there is one, and say where the
    /// compiled form came from. [`CoreEngine::compile`] is this without the outcome.
    pub fn compile_traced(&self, wasm: &[u8]) -> Result<(Compiled, CacheOutcome), EngineError> {
        let digest = ArtifactDigest::of(wasm);
        let compile =
            || Module::new(&self.engine, wasm).map_err(|e| EngineError::Compile(format!("{e:#}")));
        let (module, outcome) = match &self.disk {
            None => (compile()?, CacheOutcome::new(Origin::Compiled)),
            Some(disk) => disk.load_or_compile(
                &CompiledKey::new(digest.clone(), self.compat_hash()),
                // SAFETY: `load_or_compile` hands over only the body of an entry this host's
                // cache wrote after compiling, under an identical digest and compatibility
                // hash, whose blake3 hash checks out (R-D7).
                |body| unsafe { Module::deserialize(&self.engine, body) },
                compile,
                |module| module.serialize(),
            )?,
        };
        let exports = module.exports().map(|e| e.name().to_string()).collect();
        Ok((
            Compiled {
                module,
                exports,
                digest,
            },
            outcome,
        ))
    }

    /// The engine-compatibility hash a compiled form is keyed by (R-D7), as a stable string.
    pub fn compat_hash(&self) -> EngineCompatHash {
        crate::compat_hash_with(&self.engine, self.nans)
    }

    /// What bits a NaN leaves on this engine.
    pub fn nan_form(&self) -> NanForm {
        self.nans
    }

    fn effective(&self, limits: &Limits) -> Limits {
        self.ceiling.meet(limits)
    }

    async fn invoke_numeric(
        &self,
        compiled: &Compiled,
        export: &str,
        args: &[Value],
        limits: &Limits,
    ) -> Result<Invoked, Error> {
        let mut store = Store::new(&self.engine, MemLimiter::new(limits.memory_bytes));
        store.limiter(|d| d as &mut dyn ResourceLimiter);
        apply_budget(&mut store, limits, self.metering);

        let instance = Instance::new_async(&mut store, &compiled.module, &[])
            .await
            .map_err(|e| trap_to_error(e, limits, store.data().denied))?;
        let func = instance
            .get_func(&mut store, export)
            .ok_or_else(|| Error::NotFound(format!("export `{export}`")))?;
        let params: Vec<Val> = args.iter().map(val_of).collect();
        let result_count = func.ty(&store).results().len();
        let mut results = vec![Val::I32(0); result_count];
        let before = store.get_fuel().ok();
        let started = Instant::now();
        func.call_async(&mut store, &params, &mut results)
            .await
            .map_err(|e| trap_to_error(e, limits, store.data().denied))?;
        let mut consumed = consumed_of(&store, before);
        consumed.wall = Some(started.elapsed());
        let out = results.iter().filter_map(value_of).collect();
        Ok(Invoked {
            output: Output::Numeric(out),
            consumed,
        })
    }

    /// The session convention. A module that also imports `wasi_snapshot_preview1` gets the
    /// empty, deterministic context the command convention builds (R-D6 point 2, amended
    /// 2026-11-12): no preopens, env, args or sockets, a fixed clock, an RNG seeded from the
    /// artifact and the call (not a source of secrets), stdin at EOF, and stdout and stderr in
    /// a bounded capture handed to [`with_session_stdio`](Self::with_session_stdio)'s sink.
    /// `host_call` stays the only route out.
    async fn invoke_session(
        &self,
        compiled: &Compiled,
        encoded_call: &[u8],
        limits: &Limits,
        host: Arc<dyn HostResolver>,
    ) -> Result<Invoked, Error> {
        let wants_wasi = compiled
            .module
            .imports()
            .any(|import| import.module() == WASI_P1);
        if !wants_wasi {
            return self
                .run_session(compiled, encoded_call, limits, host, None)
                .await;
        }
        let stdout = BoundedCapture::new(SESSION_STDIO_CAPACITY);
        let stderr = BoundedCapture::new(SESSION_STDIO_CAPACITY);
        let mut builder = crate::wasi::deterministic_builder(&crate::wasi::seed_of(
            compiled.digest.as_str().as_bytes(),
            encoded_call,
        ));
        // stdin is left as the builder's empty stream: every read is EOF.
        builder.stdout(stdout.clone()).stderr(stderr.clone());
        let ran = self
            .run_session(
                compiled,
                encoded_call,
                limits,
                host,
                Some(builder.build_p1()),
            )
            .await;
        if let Some(sink) = &self.session_stdio {
            let (stdout, stdout_dropped) = stdout.contents();
            let (stderr, stderr_dropped) = stderr.contents();
            sink(&SessionStdio {
                stdout,
                stderr,
                stdout_dropped,
                stderr_dropped,
            });
        }
        ran
    }

    async fn run_session(
        &self,
        compiled: &Compiled,
        encoded_call: &[u8],
        limits: &Limits,
        host: Arc<dyn HostResolver>,
        wasi: Option<wasmtime_wasi::p1::WasiP1Ctx>,
    ) -> Result<Invoked, Error> {
        let session_cap = session_cap_of(encoded_call);
        let linked_wasi = wasi.is_some();
        let data = SessionData {
            limiter: MemLimiter::new(limits.memory_bytes),
            host,
            session_cap,
            wasi,
        };
        let mut store = Store::new(&self.engine, data);
        store.limiter(|d| &mut d.limiter as &mut dyn ResourceLimiter);
        apply_budget(&mut store, limits, self.metering);
        // A `proc_exit` anywhere in the call ends the call, never the host; the store, and the
        // instance with it, is dropped on return.
        let fail = |e: wasmtime::Error, denied: bool| match exit_code(&e) {
            Some(code) => Error::Endpoint(format!(
                "the module called proc_exit with code {code}, which ends the call without a reply"
            )),
            None => trap_to_error(e, limits, denied),
        };

        let mut linker: Linker<SessionData> = Linker::new(&self.engine);
        if linked_wasi {
            wasmtime_wasi::p1::add_to_linker_async(&mut linker, |d: &mut SessionData| {
                d.wasi
                    .as_mut()
                    .expect("WASI p1 is linked only into a store that carries its context")
            })
            .map_err(|e| Error::Endpoint(format!("linking WASI p1: {e:#}")))?;
        }
        linker
            .func_wrap_async(
                IMPORT_MODULE,
                IMPORT_HOST_CALL,
                |caller: Caller<'_, SessionData>, (ptr, len): (u32, u32)| {
                    Box::new(host_call_pump(caller, ptr, len))
                },
            )
            .map_err(|e| Error::Endpoint(format!("linking host_call: {e:#}")))?;
        let instance = linker
            .instantiate_async(&mut store, &compiled.module)
            .await
            .map_err(|e| fail(e, store.data().limiter.denied))?;

        let alloc = instance
            .get_func(&mut store, EXPORT_ALLOC)
            .ok_or_else(|| Error::NotFound(format!("export `{EXPORT_ALLOC}`")))?;
        let invoke = instance
            .get_func(&mut store, EXPORT_INVOKE)
            .ok_or_else(|| Error::NotFound(format!("export `{EXPORT_INVOKE}`")))?;
        let memory = instance
            .get_memory(&mut store, EXPORT_MEMORY)
            .ok_or_else(|| Error::Endpoint(format!("guest has no `{EXPORT_MEMORY}` export")))?;

        // Write the call into guest memory the host allocated through `ikigai_alloc`.
        let mut out = [Val::I32(0)];
        alloc
            .call_async(&mut store, &[Val::I32(encoded_call.len() as i32)], &mut out)
            .await
            .map_err(|e| fail(e, store.data().limiter.denied))?;
        let ptr = as_u32(&out[0])?;
        memory
            .write(&mut store, ptr as usize, encoded_call)
            .map_err(|e| Error::Endpoint(format!("writing call into guest: {e}")))?;

        let before = store.get_fuel().ok();
        let started = Instant::now();
        let mut ret = [Val::I64(0)];
        invoke
            .call_async(
                &mut store,
                &[Val::I32(ptr as i32), Val::I32(encoded_call.len() as i32)],
                &mut ret,
            )
            .await
            .map_err(|e| fail(e, store.data().limiter.denied))?;
        let mut consumed = consumed_of(&store, before);
        consumed.wall = Some(started.elapsed());

        let packed = match ret[0] {
            Val::I64(v) => v as u64,
            _ => {
                return Err(Error::Endpoint(format!(
                    "{EXPORT_INVOKE} returned a non-i64"
                )))
            }
        };
        let (rptr, rlen) = unpack(packed);
        let reply = read_guest(&memory, &store, rptr, rlen)?;
        // Free the reply buffer the guest handed us (we own it).
        if let Some(free) = instance.get_func(&mut store, EXPORT_FREE) {
            let _ = free
                .call_async(
                    &mut store,
                    &[Val::I32(rptr as i32), Val::I32(rlen as i32)],
                    &mut [],
                )
                .await;
        }
        Ok(Invoked {
            output: Output::Session(reply),
            consumed,
        })
    }

    async fn invoke_command(
        &self,
        compiled: &Compiled,
        stdin: &[u8],
        limits: &Limits,
    ) -> Result<Invoked, Error> {
        use wasmtime_wasi::p1::{add_to_linker_async, WasiP1Ctx};
        use wasmtime_wasi::p2::pipe::{MemoryInputPipe, MemoryOutputPipe};

        let stdout = MemoryOutputPipe::new(crate::wasi::STDIO_CAPACITY);
        // The empty, deterministic context (R-D6 point 3): no preopens, env, args or sockets; a
        // fixed clock and a seeded RNG; stdio captured.
        let mut builder = crate::wasi::deterministic_builder(&crate::wasi::seed_of(
            compiled.digest.as_str().as_bytes(),
            stdin,
        ));
        builder
            .stdin(MemoryInputPipe::new(stdin.to_vec()))
            .stdout(stdout.clone());
        let wasi: WasiP1Ctx = builder.build_p1();
        let data = P1Data {
            wasi,
            limiter: MemLimiter::new(limits.memory_bytes),
        };
        let mut store = Store::new(&self.engine, data);
        store.limiter(|d| &mut d.limiter as &mut dyn ResourceLimiter);
        apply_budget(&mut store, limits, self.metering);

        let mut linker: Linker<P1Data> = Linker::new(&self.engine);
        add_to_linker_async(&mut linker, |d: &mut P1Data| &mut d.wasi)
            .map_err(|e| Error::Endpoint(format!("linking WASI p1: {e:#}")))?;
        let instance = linker
            .instantiate_async(&mut store, &compiled.module)
            .await
            .map_err(|e| trap_to_error(e, limits, store.data().limiter.denied))?;
        let start = instance
            .get_func(&mut store, "_start")
            .ok_or_else(|| Error::NotFound("export `_start`".into()))?;

        let before = store.get_fuel().ok();
        let started = Instant::now();
        match start.call_async(&mut store, &[], &mut []).await {
            Ok(()) => {}
            Err(e) => match exit_code(&e) {
                Some(0) => {}
                Some(code) => {
                    return Err(Error::Endpoint(format!("command exited with code {code}")))
                }
                None => return Err(trap_to_error(e, limits, store.data().limiter.denied)),
            },
        }
        let mut consumed = consumed_of(&store, before);
        consumed.wall = Some(started.elapsed());
        drop(store);
        let bytes = stdout.contents().to_vec();
        Ok(Invoked {
            output: Output::Command { stdout: bytes },
            consumed,
        })
    }
}

impl CoreEngine for WasmtimeCoreEngine {
    type Compiled = Compiled;

    fn compile(&self, wasm: &[u8]) -> Result<Compiled, EngineError> {
        self.compile_traced(wasm).map(|(compiled, _)| compiled)
    }

    async fn invoke(
        &self,
        compiled: &Compiled,
        call: Call<'_>,
        limits: &Limits,
        host: Arc<dyn HostResolver>,
    ) -> Result<Invoked, Error> {
        check_metering(limits, self.metering)?;
        let effective = self.effective(limits);
        match call {
            Call::Numeric { export, args } => {
                self.invoke_numeric(compiled, export, args, &effective)
                    .await
            }
            Call::Session { encoded_call } => {
                self.invoke_session(compiled, encoded_call, &effective, host)
                    .await
            }
            Call::Command { stdin } => self.invoke_command(compiled, stdin, &effective).await,
        }
    }
}

/// The store data for an ABI v1 session.
struct SessionData {
    limiter: MemLimiter,
    host: Arc<dyn HostResolver>,
    session_cap: Capability,
    /// The empty WASI p1 context, when the module imports `wasi_snapshot_preview1`.
    wasi: Option<wasmtime_wasi::p1::WasiP1Ctx>,
}

/// The store data for a WASI p1 command.
struct P1Data {
    wasi: wasmtime_wasi::p1::WasiP1Ctx,
    limiter: MemLimiter,
}

/// The `"ikigai" "host_call"` import: read the guest's `HostCall`, resolve it under the session's
/// capability, and write the answer back into guest memory the guest allocates.
///
/// The guest's bytes are decoded as the wire-only mirror and converted to ikigai-module's typed
/// session at this boundary (R-D6 as amended): a target that is not an IRI is answered as a typed
/// `InvalidArgument`, never trusted. **The capability the guest carries is a claim**: it is
/// clamped to the session's, so a guest narrows its authority and never widens it (ledger #83).
async fn host_call_pump(
    mut caller: Caller<'_, SessionData>,
    ptr: u32,
    len: u32,
) -> Result<u64, wasmtime::Error> {
    let memory = caller
        .get_export(EXPORT_MEMORY)
        .and_then(Extern::into_memory)
        .ok_or_else(|| werr(format!("guest has no `{EXPORT_MEMORY}` export")))?;

    let request_bytes = {
        let data = memory.data(&caller);
        let end = (ptr as usize)
            .checked_add(len as usize)
            .ok_or_else(|| werr("host_call ptr/len overflow"))?;
        data.get(ptr as usize..end)
            .ok_or_else(|| werr("host_call ptr/len out of bounds"))?
            .to_vec()
    };

    let answer = match AbiModuleReply::decode(&request_bytes) {
        Ok(abi) => match ModuleReply::try_from(abi) {
            Ok(ModuleReply::HostCall {
                request,
                capability: claimed,
            }) => {
                let effective = crate::artifact_store::strip_artifact_scopes(
                    &caller.data().session_cap.clamp(&claimed),
                );
                let host = Arc::clone(&caller.data().host);
                // Not even a root grant lets a guest reach the artifact store (ledger #5315).
                match crate::artifact_store::refuse_guest(&request) {
                    Err(refused) => host_answer(Err(refused)),
                    Ok(()) => host_answer(host.resolve(request, &effective).await),
                }
            }
            Ok(_) => ModuleCall::HostResult(Err("host_call: expected a HostCall".to_string())),
            Err(e) => ModuleCall::HostError(ModuleError::InvalidArgument {
                name: "target".to_string(),
                detail: e.detail().to_string(),
            }),
        },
        Err(e) => ModuleCall::HostResult(Err(format!("host_call: undecodable HostCall: {e}"))),
    };
    let answer_bytes =
        postcard::to_allocvec(&answer).map_err(|e| werr(format!("encode host answer: {e}")))?;

    let alloc = caller
        .get_export(EXPORT_ALLOC)
        .and_then(Extern::into_func)
        .ok_or_else(|| werr(format!("guest has no `{EXPORT_ALLOC}`")))?;
    let mut out = [Val::I32(0)];
    alloc
        .call_async(
            &mut caller,
            &[Val::I32(answer_bytes.len() as i32)],
            &mut out,
        )
        .await?;
    let rptr = match out[0] {
        Val::I32(p) => p as u32,
        _ => return Err(werr(format!("{EXPORT_ALLOC} returned a non-i32"))),
    };
    memory.write(&mut caller, rptr as usize, &answer_bytes)?;
    Ok(pack(rptr, answer_bytes.len() as u32))
}

/// The host's answer to one `HostCall`: `HostResult` whenever it is lossless, `HostError` for a
/// failure whose type a bare string would lose.
///
/// This is ikigai-module's private `host_answer` rule, restated because the crate does not
/// export it (reported to the hub: a third transport should not have to copy the session's
/// rules). `tests/jail.rs` pins the typed-error half across the jail.
pub(crate) fn host_answer(result: Result<ikigai_core::Representation, Error>) -> ModuleCall {
    match result {
        Ok(representation) => ModuleCall::HostResult(Ok(representation)),
        Err(Error::Endpoint(message)) => ModuleCall::HostResult(Err(message)),
        Err(other) => ModuleCall::HostError(ModuleError::from(&other)),
    }
}

/// The session's capability is the one carried on its `Invoke`: the host wrote that call, so it
/// is the host's statement of authority. Anything else (a `Describe`, a `Manifest`, a `Cards`, a
/// malformed call) runs with no authority at all (deny-all), never the host's.
fn session_cap_of(encoded: &[u8]) -> Capability {
    match postcard::from_bytes::<ModuleCall>(encoded) {
        Ok(ModuleCall::Invoke { capability, .. }) => capability,
        _ => Capability::root().attenuate(std::iter::empty::<String>()),
    }
}

fn read_guest<T>(
    memory: &wasmtime::Memory,
    store: &Store<T>,
    ptr: u32,
    len: u32,
) -> Result<Vec<u8>, Error> {
    let data = memory.data(store);
    let end = (ptr as usize)
        .checked_add(len as usize)
        .ok_or_else(|| Error::Endpoint("guest reply ptr/len overflow".into()))?;
    data.get(ptr as usize..end)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| Error::Endpoint("guest reply ptr/len out of bounds".into()))
}

fn val_of(value: &Value) -> Val {
    match value {
        Value::I32(v) => Val::I32(*v),
        Value::I64(v) => Val::I64(*v),
        Value::F32(v) => Val::F32(v.to_bits()),
        Value::F64(v) => Val::F64(v.to_bits()),
    }
}

fn value_of(val: &Val) -> Option<Value> {
    match val {
        Val::I32(v) => Some(Value::I32(*v)),
        Val::I64(v) => Some(Value::I64(*v)),
        Val::F32(bits) => Some(Value::F32(f32::from_bits(*bits))),
        Val::F64(bits) => Some(Value::F64(f64::from_bits(*bits))),
        _ => None,
    }
}

fn as_u32(val: &Val) -> Result<u32, Error> {
    match val {
        Val::I32(v) => Ok(*v as u32),
        _ => Err(Error::Endpoint("expected an i32 from the guest".into())),
    }
}

/// The exit code of a WASI `proc_exit`, if the failure was one (a clean `exit(0)` is success).
fn exit_code(err: &wasmtime::Error) -> Option<i32> {
    err.downcast_ref::<wasmtime_wasi::I32Exit>().map(|e| e.0)
}
