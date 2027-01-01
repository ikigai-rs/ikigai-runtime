//! One form for a NaN (design `docs/design/agent-guest.md` section 5.5): a job a second machine
//! must repeat asks for [`NanForm::Canonical`], and the bits of every NaN a float operation makes
//! are then the same on any processor. A compiled form is kept apart by the setting.
//!
//! The cost is measured by the `#[ignore]`d `measure_nan_canonicalization_cost`:
//! `cargo test -p ikigai-runtime-wasmtime --release --test nan_form -- --ignored --nocapture`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use ikigai_runtime::{Call, CoreEngine, Limits, NoHost, Output, Value};
use ikigai_runtime_wasmtime::{
    Compiled, CompiledCache, Metering, NanForm, Origin, WasmtimeCoreEngine,
};

/// Adds 1.0 to the f64 whose bits are the argument, and returns the result's bits. Given a NaN
/// with a payload, the processor keeps the payload (and quiets it); the one form has none.
const NAN_BITS: &str = r#"(module (func (export "nan_bits") (param i64) (result i64)
    local.get 0 f64.reinterpret_i64 f64.const 1.0 f64.add i64.reinterpret_f64))"#;

/// The same for f32, whose bits travel in an i32.
const NAN_BITS_F32: &str = r#"(module (func (export "nan_bits") (param i32) (result i32)
    local.get 0 f32.reinterpret_i32 f32.const 1.0 f32.add i32.reinterpret_f32))"#;

/// The canonical quiet NaNs: sign clear, exponent all ones, only the top fraction bit set.
const CANONICAL_F64: u64 = 0x7ff8_0000_0000_0000;
const CANONICAL_F32: u32 = 0x7fc0_0000;

/// A signaling NaN with a payload of 1.
const SIGNALING_F64: u64 = 0x7ff0_0000_0000_0001;
const SIGNALING_F32: u32 = 0x7f80_0001;

fn engine(nans: NanForm) -> WasmtimeCoreEngine {
    WasmtimeCoreEngine::with_nan_form(Limits::fuel(u64::MAX / 2), Metering::FuelAndEpoch, nans)
        .unwrap()
}

async fn call(engine: &WasmtimeCoreEngine, compiled: &Compiled, export: &str, arg: Value) -> Value {
    let invoked = engine
        .invoke(
            compiled,
            Call::Numeric {
                export,
                args: &[arg],
            },
            &Limits::fuel(u64::MAX / 2),
            Arc::new(NoHost),
        )
        .await
        .unwrap();
    match invoked.output {
        Output::Numeric(values) => values[0],
        other => panic!("not a numeric answer: {other:?}"),
    }
}

async fn f64_bits(nans: NanForm, input: u64) -> u64 {
    let engine = engine(nans);
    let (compiled, _) = engine.compile_traced(NAN_BITS.as_bytes()).unwrap();
    match call(&engine, &compiled, "nan_bits", Value::I64(input as i64)).await {
        Value::I64(bits) => bits as u64,
        other => panic!("not an i64: {other:?}"),
    }
}

async fn f32_bits(nans: NanForm, input: u32) -> u32 {
    let engine = engine(nans);
    let (compiled, _) = engine.compile_traced(NAN_BITS_F32.as_bytes()).unwrap();
    match call(&engine, &compiled, "nan_bits", Value::I32(input as i32)).await {
        Value::I32(bits) => bits as u32,
        other => panic!("not an i32: {other:?}"),
    }
}

#[tokio::test]
async fn a_program_returning_a_nans_bits_gives_the_one_form_with_the_setting_on() {
    // Negative and positive NaNs, signaling and quiet, with and without a payload.
    for input in [
        SIGNALING_F64,
        0xfff0_0000_0000_0001,
        0x7ff8_0000_0000_0042,
        0xfff8_0000_0000_0000,
        CANONICAL_F64,
    ] {
        assert_eq!(
            f64_bits(NanForm::Canonical, input).await,
            CANONICAL_F64,
            "f64 input {input:#018x}"
        );
    }
    for input in [SIGNALING_F32, 0xff80_0001, 0x7fc0_0042, 0xffc0_0000] {
        assert_eq!(
            f32_bits(NanForm::Canonical, input).await,
            CANONICAL_F32,
            "f32 input {input:#010x}"
        );
    }
    // A number that is not a NaN is untouched.
    assert_eq!(
        f64_bits(NanForm::Canonical, 2.0f64.to_bits()).await,
        3.0f64.to_bits()
    );
}

#[tokio::test]
async fn without_the_setting_the_processors_bits_come_through() {
    // x86 and Arm both keep a NaN operand's payload (and set the quiet bit), so the answer
    // depends on the input, not one form. This is what the setting exists to remove.
    let bits = f64_bits(NanForm::AsComputed, SIGNALING_F64).await;
    assert_ne!(bits, CANONICAL_F64, "{bits:#018x}");
    assert_eq!(bits & 1, 1, "the payload survives: {bits:#018x}");
    let bits = f32_bits(NanForm::AsComputed, SIGNALING_F32).await;
    assert_ne!(bits, CANONICAL_F32, "{bits:#010x}");
}

#[test]
fn the_engine_says_which_form_it_gives() {
    assert_eq!(engine(NanForm::Canonical).nan_form(), NanForm::Canonical);
    assert_eq!(engine(NanForm::AsComputed).nan_form(), NanForm::AsComputed);
    assert_eq!(
        WasmtimeCoreEngine::new(Limits::fuel(1)).unwrap().nan_form(),
        NanForm::AsComputed
    );
}

fn cache_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ikigai-nan-form-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn cached(dir: &PathBuf, nans: NanForm) -> WasmtimeCoreEngine {
    engine(nans).with_compiled_cache(CompiledCache::new(dir))
}

#[tokio::test]
async fn the_compiled_cache_keeps_the_two_apart() {
    let dir = cache_dir("apart");
    let canonical = cached(&dir, NanForm::Canonical);
    let as_computed = cached(&dir, NanForm::AsComputed);
    // The key's engine part differs, so the two forms live in two directories.
    assert_ne!(canonical.compat_hash(), as_computed.compat_hash());

    // Compile with the setting; an engine without it does not find that form.
    let (_, outcome) = canonical.compile_traced(NAN_BITS.as_bytes()).unwrap();
    assert_eq!(outcome.origin, Origin::Compiled, "{outcome}");
    let (compiled, outcome) = as_computed.compile_traced(NAN_BITS.as_bytes()).unwrap();
    assert_eq!(outcome.origin, Origin::Compiled, "{outcome}");
    assert!(outcome.notes.is_empty(), "{outcome}");
    let bits = call(
        &as_computed,
        &compiled,
        "nan_bits",
        Value::I64(SIGNALING_F64 as i64),
    )
    .await;
    assert_ne!(bits, Value::I64(CANONICAL_F64 as i64));

    // After a restart each setting loads its own form, and each still gives its own bits.
    for (nans, canonical_expected) in [(NanForm::Canonical, true), (NanForm::AsComputed, false)] {
        let engine = cached(&dir, nans);
        let (compiled, outcome) = engine.compile_traced(NAN_BITS.as_bytes()).unwrap();
        assert_eq!(outcome.origin, Origin::Disk, "{nans:?}: {outcome}");
        assert!(outcome.notes.is_empty(), "{nans:?}: {outcome}");
        let bits = call(
            &engine,
            &compiled,
            "nan_bits",
            Value::I64(SIGNALING_F64 as i64),
        )
        .await;
        assert_eq!(
            bits == Value::I64(CANONICAL_F64 as i64),
            canonical_expected,
            "{nans:?}: {bits:?}"
        );
    }

    // An entry written under one setting and renamed to the other's path is refused by its
    // header, never deserialized.
    let canonical_path = canonical.compat_hash();
    let from = dir.join(
        canonical_path
            .as_str()
            .replace(|c: char| !c.is_ascii_alphanumeric(), "-"),
    );
    let to = dir.join(
        as_computed
            .compat_hash()
            .as_str()
            .replace(|c: char| !c.is_ascii_alphanumeric(), "-"),
    );
    let name = std::fs::read_dir(&from)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .find(|n| n.to_string_lossy().ends_with(".cwasm"))
        .unwrap();
    std::fs::copy(from.join(&name), to.join(&name)).unwrap();
    let (compiled, outcome) = cached(&dir, NanForm::AsComputed)
        .compile_traced(NAN_BITS.as_bytes())
        .unwrap();
    assert_eq!(outcome.origin, Origin::Compiled, "{outcome}");
    assert!(
        outcome.notes[0].contains("was written for another artifact or engine"),
        "{outcome}"
    );
    drop(compiled);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Only floating point: a running f64 sum of `x * 1.000001 + 0.5 / x` over the argument's count.
const FLOAT_LOOP: &str = r#"(module (func (export "run") (param i64) (result i64) (local f64 f64)
    f64.const 1.0 local.set 1
    (loop $l
        local.get 1 f64.const 1.000001 f64.mul
        f64.const 0.5 local.get 1 f64.div f64.add
        local.set 1
        local.get 1 f64.sqrt local.get 2 f64.add local.set 2
        local.get 0 i64.const 1 i64.sub local.tee 0
        i64.const 0 i64.ne br_if $l)
    local.get 2 i64.reinterpret_f64))"#;

/// No floating point: an integer hash over the argument's count.
const INT_LOOP: &str = r#"(module (func (export "run") (param i64) (result i64) (local i64)
    i64.const 7 local.set 1
    (loop $l
        local.get 1 i64.const 6364136223846793005 i64.mul
        i64.const 1442695040888963407 i64.add
        local.get 1 i64.const 13 i64.shr_u i64.xor local.set 1
        local.get 0 i64.const 1 i64.sub local.tee 0
        i64.const 0 i64.ne br_if $l)
    local.get 1))"#;

#[tokio::test]
#[ignore = "a measurement, not an assertion; run with --release --ignored --nocapture"]
async fn measure_nan_canonicalization_cost() {
    const N: i64 = 50_000_000;
    const RUNS: usize = 7;
    for metering in [Metering::FuelAndEpoch, Metering::EpochOnly] {
        for (name, wat) in [("float only", FLOAT_LOOP), ("integer only", INT_LOOP)] {
            let mut medians = Vec::new();
            for nans in [NanForm::AsComputed, NanForm::Canonical] {
                let ceiling = Limits {
                    deadline: Some(ikigai_runtime::Deadline::host(
                        std::time::Duration::from_secs(600),
                    )),
                    ..Limits::fuel(u64::MAX / 2)
                };
                let engine = WasmtimeCoreEngine::with_nan_form(ceiling, metering, nans).unwrap();
                let (compiled, _) = engine.compile_traced(wat.as_bytes()).unwrap();
                let limits = if metering == Metering::EpochOnly {
                    Limits::default()
                } else {
                    Limits::fuel(u64::MAX / 2)
                };
                let mut times = Vec::new();
                for _ in 0..RUNS {
                    let start = Instant::now();
                    engine
                        .invoke(
                            &compiled,
                            Call::Numeric {
                                export: "run",
                                args: &[Value::I64(N)],
                            },
                            &limits,
                            Arc::new(NoHost),
                        )
                        .await
                        .unwrap();
                    times.push(start.elapsed());
                }
                times.sort();
                medians.push(times[RUNS / 2]);
                println!(
                    "{metering:?}, {name}, {nans:?}: median {:?} over {RUNS} runs of {N} iterations",
                    times[RUNS / 2]
                );
            }
            println!(
                "{metering:?}, {name}: Canonical / AsComputed = {:.3}",
                medians[1].as_secs_f64() / medians[0].as_secs_f64()
            );
        }
    }
}
