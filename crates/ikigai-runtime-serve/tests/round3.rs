//! The third round's findings (ledger #5316): an answer given while a name was missing, and the
//! changes the mutation run found no test for.

mod common;

use common::*;
use ikigai_core::{Capability, Iri, Request, Verb};
use ikigai_runtime_serve::{ConfigGrants, Host};

/// `acme:geo/app`: `where() -> u32`, answered by its `find: func() -> result<u32, string>`
/// import, and 99 when that import answers an error.
pub const FIND: &str = r#"(component
    (import "acme:geo/lookup@1.0.0"
        (instance $geo (export "find" (func (result (result u32 (error string)))))))
    (alias export $geo "find" (func $find))
    (core module $mem
        (memory (export "memory") 1)
        (global $bump (mut i32) (i32.const 1024))
        (func (export "realloc") (param i32 i32 i32 i32) (result i32)
            (local $r i32)
            global.get $bump
            local.set $r
            global.get $bump
            local.get 3
            i32.add
            i32.const 7
            i32.add
            i32.const -8
            i32.and
            global.set $bump
            local.get $r))
    (core instance $mi (instantiate $mem))
    (alias core export $mi "memory" (core memory $memory))
    (alias core export $mi "realloc" (core func $realloc))
    (core func $find_low (canon lower (func $find) (memory $memory) (realloc $realloc)))
    (core module $m
        (import "geo" "find" (func $f (param i32)))
        (import "mem" "memory" (memory 1))
        (func (export "where") (result i32)
            i32.const 16
            call $f
            i32.const 16
            i32.load8_u
            if (result i32)
                i32.const 99
            else
                i32.const 20
                i32.load
            end))
    (core instance $i (instantiate $m
        (with "geo" (instance (export "find" (func $find_low))))
        (with "mem" (instance $mi))))
    (func $where (result u32) (canon lift (core func $i "where")))
    (instance $app (export "where" (func $where)))
    (export "acme:geo/app" (instance $app))
)"#;

/// `acme:nums/nums` with `seven` only: the digest a move to [`NUMS`] adds `nine` to.
pub const SEVEN: &str = r#"(component
    (core module $m (func (export "seven") (result i32) i32.const 7))
    (core instance $i (instantiate $m))
    (func $seven (result u32) (canon lift (core func $i "seven")))
    (instance $nums (export "seven" (func $seven)))
    (export "acme:nums/nums" (instance $nums))
)"#;

fn host_over(artifacts: &[&str]) -> (Host, std::path::PathBuf) {
    let dir = scratch("round3");
    let store = store_with(&dir, artifacts);
    let (log, _) = kept_log();
    (Host::new(store, ConfigGrants::default(), log).unwrap(), dir)
}

fn finder(target: &str) -> String {
    app(
        "geo",
        FIND,
        &format!(
            " ; rt:import [ rt:function \"acme:geo/lookup.find\" ; ik:verb \"Source\" ; \
             rt:target <urn:runtime:app:nums:nums:{target}> ]"
        ),
    )
}

async fn where_(host: &Host) -> Vec<u8> {
    host.kernel()
        .issue(
            Request::new(
                Verb::Source,
                Iri::parse("urn:runtime:app:geo:app:where").unwrap(),
            ),
            &Capability::root(),
        )
        .await
        .unwrap()
        .bytes
}

#[tokio::test]
async fn an_app_added_later_answers_where_a_missing_name_was_cached() {
    let (host, dir) = host_over(&[FIND, NUMS]);
    host.load(&format!("{PREFIXES}{}", finder("seven")))
        .await
        .unwrap();
    assert_eq!(where_(&host).await, b"99");
    assert_eq!(where_(&host).await, b"99");
    host.load(&format!(
        "{PREFIXES}{}{}",
        finder("seven"),
        app("nums", NUMS, "")
    ))
    .await
    .unwrap();
    assert_eq!(where_(&host).await, b"7");
    remove(&dir);
}

#[tokio::test]
async fn a_digest_that_adds_the_export_answers_where_a_missing_name_was_cached() {
    let (host, dir) = host_over(&[FIND, SEVEN, NUMS]);
    host.load(&format!(
        "{PREFIXES}{}{}",
        finder("nine"),
        app("nums", SEVEN, "")
    ))
    .await
    .unwrap();
    assert_eq!(where_(&host).await, b"99");
    assert_eq!(where_(&host).await, b"99");
    host.load(&format!(
        "{PREFIXES}{}{}",
        finder("nine"),
        app("nums", NUMS, "")
    ))
    .await
    .unwrap();
    assert_eq!(where_(&host).await, b"9");
    remove(&dir);
}
