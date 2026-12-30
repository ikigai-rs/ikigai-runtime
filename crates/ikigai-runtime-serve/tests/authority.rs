//! The authority rule in force, end to end: an import bound to `urn:kernel:cut` succeeds only
//! when the config home's grant, the declaration's ceiling and the caller all hold
//! `urn:cap:kernel:cut`. Mounting with anything wider (for example `Capability::root()`) fails
//! this test.

mod common;

use common::*;
use ikigai_core::{Capability, Iri, Request, Verb};
use ikigai_runtime_serve::{ConfigGrants, Host};

/// `acme:cut/app`: `go() -> u32` calls its `acme:cut/cutter.cut("urn:test:thread")` import, then
/// answers 1.
const CUTTER: &str = r#"(component
    (import "acme:cut/cutter" (instance $c (export "cut" (func (param "thread" string)))))
    (alias export $c "cut" (func $cut))
    (core module $memmod (memory (export "mem") 1) (data (i32.const 0) "urn:test:thread"))
    (core instance $mi (instantiate $memmod))
    (alias core export $mi "mem" (core memory $mem))
    (core func $cut_low (canon lower (func $cut) (memory $mem)))
    (core module $m
        (import "c" "cut" (func $f (param i32 i32)))
        (func (export "go") (result i32) i32.const 0 i32.const 15 call $f i32.const 1))
    (core instance $i (instantiate $m (with "c" (instance (export "cut" (func $cut_low))))))
    (func $go (result u32) (canon lift (core func $i "go")))
    (instance $app (export "go" (func $go)))
    (export "acme:cut/app" (instance $app))
)"#;

const CUT: &str = "urn:cap:kernel:cut";

async fn go(grant: bool, ceiling: bool, caller: Capability) -> Result<Vec<u8>, String> {
    let dir = scratch("auth");
    let store = store_with(&dir, &[CUTTER]);
    let (log, _) = kept_log();
    let grants = if grant {
        format!(r#"{{"cutter": ["{CUT}"]}}"#)
    } else {
        r#"{"cutter": []}"#.to_string()
    };
    let host = Host::new(store, ConfigGrants::parse(grants.as_bytes()).unwrap(), log).unwrap();
    let ceiling = if ceiling {
        format!(" ; rt:ceiling \"{CUT}\"")
    } else {
        String::new()
    };
    host.load(&format!(
        "{PREFIXES}{}",
        app(
            "cutter",
            CUTTER,
            &format!(
                " ; rt:import [ rt:function \"acme:cut/cutter.cut\" ; ik:verb \"Sink\" ; \
                 rt:target <urn:kernel:cut> ]{ceiling}"
            )
        )
    ))
    .await
    .unwrap();
    host.kernel()
        .issue(
            Request::new(
                Verb::Source,
                Iri::parse("urn:runtime:app:cutter:app:go").unwrap(),
            ),
            &caller,
        )
        .await
        .map(|r| r.bytes)
        .map_err(|e| e.to_string())
}

fn scoped() -> Capability {
    Capability::scoped([CUT])
}

#[tokio::test]
async fn the_grant_the_ceiling_and_the_caller_must_all_hold_the_scope() {
    let no_grant = go(false, true, scoped()).await;
    assert!(no_grant.is_err(), "no grant: {no_grant:?}");
    let no_ceiling = go(true, false, scoped()).await;
    assert!(no_ceiling.is_err(), "no ceiling: {no_ceiling:?}");
    let no_caller = go(true, true, Capability::scoped(["urn:cap:clock:wall"])).await;
    assert!(no_caller.is_err(), "the caller lacks it: {no_caller:?}");
    assert_eq!(go(true, true, scoped()).await.unwrap(), b"1", "all three");
    assert_eq!(
        go(true, true, Capability::root()).await.unwrap(),
        b"1",
        "a root caller, with the grant and the ceiling"
    );
    let root_no_grant = go(false, true, Capability::root()).await;
    assert!(
        root_no_grant.is_err(),
        "a root caller cannot widen the app: {root_no_grant:?}"
    );
}
