//! What both tiers share: the engine configuration, the epoch ticker, the memory limiter, the
//! budget a store starts with, and the R-D10 error mapping.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ikigai_core::Error;
use ikigai_runtime::{Consumed, EngineError, Limits, Provenance};
use wasmtime::{Config, Engine, ResourceLimiter, Store, Trap, UpdateDeadline};

/// How often the ticker wakes and advances the engine's epoch (R1 measured 10 ms ticks; 1 ms is
/// used here for test responsiveness). A tick does not measure time: a sleep may take far longer
/// on a throttled machine. It only makes each store with a deadline look at its own clock
/// ([`apply_budget`]), so a late wake ends every overdue guest at once.
pub(crate) const TICK: Duration = Duration::from_millis(1);

// Instant is monotonic but does not promise to count system suspend. On Linux and macOS,
// supplement it with a monotonic clock that includes suspend, so a sleeping machine cannot
// preserve a guest's expired deadline. Other platforms retain Instant's platform semantics.
struct RunClock {
    instant: Instant,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    continuous: Duration,
}

impl RunClock {
    fn now() -> Self {
        // Sample the suspend-aware clock first: suspend between these reads must count.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let continuous = continuous_time();
        Self {
            instant: Instant::now(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            continuous,
        }
    }

    fn elapsed(&self) -> Duration {
        let elapsed = self.instant.elapsed();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let elapsed = elapsed.max(continuous_time().saturating_sub(self.continuous));
        elapsed
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn continuous_time() -> Duration {
    #[cfg(target_os = "linux")]
    let clock = rustix::time::ClockId::Boottime;
    #[cfg(target_os = "macos")]
    let clock = rustix::time::ClockId::Monotonic;
    let now = rustix::time::clock_gettime(clock);
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

/// How an engine meters a run (R-D10). Fuel is a deterministic cost and the default; R1 and the
/// Config docs put it at up to 2-3× the run time of an epoch-only engine, so a host whose runs
/// need only a wall-clock bound can build the cheaper engine. A completed run's answer does not
/// depend on how it was metered, so both are equally cacheable (R-D10's correction of R1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Metering {
    /// Fuel and epochs: the deterministic cost plus the wall-clock deadline.
    #[default]
    FuelAndEpoch,
    /// Epochs only. A fuel budget in the limits is then refused at the start of the run, never
    /// silently ignored.
    EpochOnly,
}

/// Build a wasmtime engine for `ceiling` and `metering`. **There is no silent unlimited
/// default**: an unbounded ceiling is refused here, so the runtime "refuses to start" (R-D10,
/// J2's rule); an epoch-only engine also needs a ceiling bound it can enforce (a deadline or a
/// memory ceiling), since it cannot enforce fuel.
pub(crate) fn engine_for(ceiling: &Limits, metering: Metering) -> Result<Engine, EngineError> {
    if !ceiling.is_bounded() {
        return Err(EngineError::Unbounded);
    }
    if metering == Metering::EpochOnly
        && ceiling.deadline.is_none()
        && ceiling.memory_bytes.is_none()
    {
        return Err(EngineError::Unbounded);
    }
    let mut config = Config::new();
    config.consume_fuel(metering == Metering::FuelAndEpoch);
    config.epoch_interruption(true);
    // Relaxed SIMD only in its deterministic mode, so a result never depends on the host and
    // caching stays sound (R-D12).
    config.relaxed_simd_deterministic(true);
    if let Some(stack) = ceiling.max_wasm_stack {
        config.max_wasm_stack(stack);
    }
    Engine::new(&config).map_err(|e| EngineError::Compile(format!("{e:#}")))
}

/// A memory limiter that denies growth past a ceiling and records that it did, so a trap after a
/// denied growth is reported as `OverBudget` rather than a generic endpoint failure.
pub(crate) struct MemLimiter {
    max_bytes: Option<usize>,
    pub(crate) denied: bool,
}

impl MemLimiter {
    pub(crate) fn new(max_bytes: Option<usize>) -> Self {
        MemLimiter {
            max_bytes,
            denied: false,
        }
    }
}

impl ResourceLimiter for MemLimiter {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> Result<bool, wasmtime::Error> {
        if let Some(max) = self.max_bytes {
            if desired > max {
                self.denied = true;
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        _desired: usize,
        _maximum: Option<usize>,
    ) -> Result<bool, wasmtime::Error> {
        Ok(true)
    }
}

/// A background thread that increments the engine's epoch on a fixed cadence, so epoch deadlines
/// fire. It stops and is joined when the engine drops.
pub(crate) struct EpochTicker {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl EpochTicker {
    pub(crate) fn start(engine: &Engine) -> Self {
        Self::start_with_sleep(engine, TICK)
    }

    fn start_with_sleep(engine: &Engine, sleep: Duration) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let engine = engine.clone();
        let flag = stop.clone();
        let handle = std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                std::thread::sleep(sleep);
                engine.increment_epoch();
            }
        });
        EpochTicker {
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for EpochTicker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Refuse a run whose limits ask for something the engine cannot enforce: a fuel budget on an
/// epoch-only engine. Refused, never silently dropped (a budget nobody enforces makes the grant
/// lie).
pub(crate) fn check_metering(limits: &Limits, metering: Metering) -> Result<(), Error> {
    if metering == Metering::EpochOnly && limits.fuel.is_some() {
        return Err(Error::InvalidArgument {
            name: "fuel".into(),
            detail: "this engine meters by epoch only and cannot enforce a fuel budget".into(),
        });
    }
    Ok(())
}

/// Set the store's fuel and epoch deadline from the effective limits. With fuel metering on, a
/// run with no fuel bound is given `u64::MAX` and governed by its deadline instead (the engine
/// ceiling guarantees at least one real bound).
pub(crate) fn apply_budget<T>(store: &mut Store<T>, limits: &Limits, metering: Metering) {
    if metering == Metering::FuelAndEpoch {
        let _ = store.set_fuel(limits.fuel.unwrap_or(u64::MAX));
    }
    // The shared epoch counts the ticker's wakes, not time. At every tick the store checks its
    // own clock: it ends when its time is up, and otherwise asks to be called at the next tick.
    if let Some(deadline) = limits.deadline {
        let started = RunClock::now();
        store.epoch_deadline_callback(move |_| {
            if started.elapsed() >= deadline.after {
                Err(Trap::Interrupt.into())
            } else {
                Ok(UpdateDeadline::Continue(1))
            }
        });
        store.set_epoch_deadline(1);
    } else {
        // Epoch interruption is enabled engine-wide, and a store's default deadline is the current
        // epoch, so a store that sets none would trap at once. Only fuel governs this run.
        store.set_epoch_deadline(u64::MAX);
    }
}

/// Bound the entire asynchronous operation, including an outstanding host call. The timer
/// is executor-independent; dropping the operation also drops its store and bridge.
pub(crate) async fn within_deadline<T>(
    limits: &Limits,
    operation: impl std::future::Future<Output = T>,
) -> Result<T, Error> {
    let Some(deadline) = limits.deadline else {
        return Ok(operation.await);
    };
    // `Instant`-based timers may pause over system suspend. Recheck the same
    // suspend-aware clock used by epoch interruption, including after a late wake.
    let timer = async move {
        let started = RunClock::now();
        loop {
            let remaining = deadline.after.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break;
            }
            futures_timer::Delay::new(remaining.min(Duration::from_millis(50))).await;
        }
    };
    futures::pin_mut!(operation, timer);
    match futures::future::select(timer, operation).await {
        futures::future::Either::Right((result, _)) => Ok(result),
        futures::future::Either::Left(((), _)) => Err(match deadline.provenance {
            Provenance::Host => Error::Timeout("module ran past its deadline".into()),
            Provenance::Budget => Error::OverBudget {
                detail: "module ran past its time budget".into(),
            },
        }),
    }
}

/// The fuel a run consumed, given the fuel it started with; wall time is filled by the caller.
pub(crate) fn consumed_of<T>(store: &Store<T>, before: Option<u64>) -> Consumed {
    let after = store.get_fuel().ok();
    let fuel = match (before, after) {
        (Some(b), Some(a)) => Some(b.saturating_sub(a)),
        _ => None,
    };
    Consumed { fuel, wall: None }
}

/// Map a run failure to a typed error (R-D10). A denied memory growth is `OverBudget`; otherwise
/// a fuel trap is `OverBudget`, an epoch trap is `OverBudget` for a budget deadline and `Timeout`
/// for a host one, and any other trap is `Endpoint`. A host function that failed with a typed
/// kernel error (an unbound import, a refused binding) keeps its type.
pub(crate) fn trap_to_error(err: wasmtime::Error, limits: &Limits, memory_denied: bool) -> Error {
    if memory_denied {
        return Error::OverBudget {
            detail: "module exceeded its memory budget".to_string(),
        };
    }
    if let Some(trap) = err.downcast_ref::<Trap>() {
        return match trap {
            Trap::OutOfFuel => Error::OverBudget {
                detail: format!("module ran out of fuel (budget {:?})", limits.fuel),
            },
            Trap::Interrupt => match limits.deadline.map(|d| d.provenance) {
                Some(Provenance::Budget) => Error::OverBudget {
                    detail: "module ran past its time budget".to_string(),
                },
                _ => Error::Timeout("module ran past its deadline".to_string()),
            },
            other => Error::Endpoint(format!("module trapped: {other}")),
        };
    }
    if let Some(typed) = err.downcast_ref::<HostRefusal>() {
        return typed.0.clone();
    }
    Error::Endpoint(format!("module failed: {err:#}"))
}

/// A typed kernel error raised from inside a host function (an unbound import called, a WASI
/// interface no grant linked), carried through wasmtime's error so [`trap_to_error`] can return
/// it with its type intact.
#[derive(Debug)]
pub(crate) struct HostRefusal(pub(crate) Error);

impl std::fmt::Display for HostRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for HostRefusal {}

/// Build a `wasmtime::Error` from any `Display` message.
pub(crate) fn werr(message: impl std::fmt::Display) -> wasmtime::Error {
    wasmtime::Error::msg(message.to_string())
}

#[cfg(test)]
mod ticker_tests {
    use super::*;
    use wasmtime::{Func, Instance, Module};

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn continuous_clock_counts_simulated_system_suspend() {
        let mut clock = RunClock::now();
        clock.continuous = clock.continuous.saturating_sub(Duration::from_secs(2));
        assert!(clock.elapsed() >= Duration::from_secs(2));
    }

    // A sleep 50 times as long as a tick: a ticker that counted its sleeps as milliseconds would
    // end this guest after 15 seconds. The upper bound is loose, so a busy machine passes.
    #[test]
    fn stretched_ticker_ends_spinning_guest_on_time() {
        let limits = Limits::deadline(ikigai_runtime::Deadline::host(Duration::from_millis(300)));
        let engine = engine_for(&limits, Metering::EpochOnly).unwrap();
        let module = Module::new(&engine, "(module (func (export \"spin\") (loop br 0)))").unwrap();
        let _ticker = EpochTicker::start_with_sleep(&engine, Duration::from_millis(50));
        let mut store = Store::new(&engine, ());
        let instance = Instance::new(&mut store, &module, &[]).unwrap();
        let spin = instance
            .get_typed_func::<(), ()>(&mut store, "spin")
            .unwrap();
        let started = Instant::now();
        apply_budget(&mut store, &limits, Metering::EpochOnly);
        let err = spin.call(&mut store, ()).unwrap_err();
        let elapsed = started.elapsed();
        assert!(matches!(err.downcast_ref::<Trap>(), Some(Trap::Interrupt)));
        assert!(
            elapsed >= Duration::from_millis(300),
            "deadline fired early: {elapsed:?}"
        );
        assert!(
            elapsed <= Duration::from_secs(3),
            "deadline fired after {elapsed:?}"
        );
    }

    #[test]
    fn fractional_tick_deadline_does_not_fire_early() {
        let deadline = Duration::from_micros(20_500);
        let limits = Limits::deadline(ikigai_runtime::Deadline::host(deadline));
        let engine = engine_for(&limits, Metering::EpochOnly).unwrap();
        let module = Module::new(&engine, "(module (func (export \"spin\") (loop br 0)))").unwrap();
        let _ticker = EpochTicker::start_with_sleep(&engine, TICK);
        let mut store = Store::new(&engine, ());
        let instance = Instance::new(&mut store, &module, &[]).unwrap();
        let spin = instance
            .get_typed_func::<(), ()>(&mut store, "spin")
            .unwrap();
        let started = Instant::now();
        apply_budget(&mut store, &limits, Metering::EpochOnly);
        let err = spin.call(&mut store, ()).unwrap_err();
        assert!(matches!(err.downcast_ref::<Trap>(), Some(Trap::Interrupt)));
        assert!(started.elapsed() >= deadline);
    }

    #[test]
    fn guest_finishing_before_deadline_survives_normal_and_stretched_sleep() {
        for sleep in [TICK, Duration::from_millis(50), Duration::from_millis(350)] {
            let limits =
                Limits::deadline(ikigai_runtime::Deadline::host(Duration::from_millis(300)));
            let engine = engine_for(&limits, Metering::EpochOnly).unwrap();
            let module = Module::new(
                &engine,
                r#"(module
                (import "host" "done" (func $done (result i32)))
                (func (export "run") (loop $again call $done i32.eqz br_if $again)))"#,
            )
            .unwrap();
            let _ticker = EpochTicker::start_with_sleep(&engine, sleep);
            if sleep == Duration::from_millis(350) {
                // The ticker wakes once, early in this guest's run, after a sleep longer than
                // the guest's whole deadline.
                std::thread::sleep(Duration::from_millis(300));
            }
            let mut store = Store::new(&engine, ());
            let began = Instant::now();
            let done = Func::wrap(&mut store, move || -> i32 {
                i32::from(began.elapsed() >= Duration::from_millis(100))
            });
            let instance = Instance::new(&mut store, &module, &[done.into()]).unwrap();
            let run = instance
                .get_typed_func::<(), ()>(&mut store, "run")
                .unwrap();
            apply_budget(&mut store, &limits, Metering::EpochOnly);
            run.call(&mut store, ())
                .expect("guest finishing inside its deadline");
        }
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    use ikigai_runtime::Deadline;

    #[test]
    fn deadline_wakes_without_a_runtime_timer() {
        let limits = Limits::deadline(Deadline::host(Duration::from_millis(20)));
        let result =
            futures::executor::block_on(within_deadline(&limits, futures::future::pending::<()>()));
        assert!(matches!(result, Err(Error::Timeout(_))));
    }
}
