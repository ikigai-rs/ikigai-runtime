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

fn check_of(turtle: &str, grants: &str, store: &ikigai_runtime_wasmtime::ArtifactStore) -> String {
    let declaration = ikigai_runtime_serve::parse(turtle).unwrap();
    let grants = ConfigGrants::parse(grants.as_bytes()).unwrap();
    ikigai_runtime_serve::report::check(&declaration, &grants, store, &Ok(()))
}

#[test]
fn escape_writes_line_separators_and_annotation_marks_as_codes() {
    use ikigai_runtime_serve::declaration::escape;
    assert_eq!(escape("a\u{2028}b\u{2029}c"), "a\\u{2028}b\\u{2029}c");
    assert_eq!(
        escape("\u{FFF9}x\u{FFFA}y\u{FFFB}"),
        "\\u{fff9}x\\u{fffa}y\\u{fffb}"
    );
}

#[test]
fn an_app_name_with_a_line_separator_or_a_no_break_space_is_refused() {
    for name in ["a\u{2028}b", "a\u{00A0}b", "a\u{FFF9}b"] {
        let turtle = format!(
            "{PREFIXES}<urn:example:app:x> a rt:App ; rt:name \"{name}\" ; rt:artifact \"{}\" .\n",
            digest_of(ADD.as_bytes())
        );
        let said = ikigai_runtime_serve::parse(&turtle)
            .unwrap_err()
            .to_string();
        assert!(said.contains("is not one name segment"), "{name:?}: {said}");
    }
}

#[test]
fn an_artifact_scope_granted_and_asked_for_is_said_once_to_be_stripped() {
    let dir = scratch("strip");
    let store = store_with(&dir, &[ADD]);
    let read = ikigai_runtime_wasmtime::ARTIFACT_READ;
    let out = check_of(
        &format!(
            "{PREFIXES}{}",
            app("m", ADD, &format!(" ; rt:ceiling \"{read}\""))
        ),
        &format!(r#"{{"m": ["{read}"]}}"#),
        &store,
    );
    assert!(
        out.contains(&format!(
            "  Stripped by the runtime from every app, so not held: {read}\n"
        )),
        "{out}"
    );
    assert!(!out.contains("Asked for but not granted"), "{out}");
    assert!(!out.contains("Granted but not asked for"), "{out}");
    remove(&dir);
}

#[test]
fn a_damaged_artifact_is_said_once_to_be_added_again() {
    let dir = scratch("damaged");
    let store = store_with(&dir, &[ADD]);
    let digest = digest_of(ADD.as_bytes());
    std::fs::write(
        dir.join("store").join(digest.replace(':', "-")),
        MUL.as_bytes(),
    )
    .unwrap();
    let out = check_of(&format!("{PREFIXES}{}", app("m", ADD, "")), "{}", &store);
    let line = out
        .lines()
        .find(|l| l.starts_with("  Artifact: "))
        .unwrap_or_else(|| panic!("{out}"));
    assert!(line.contains("damaged"), "{line}");
    assert_eq!(line.matches("add it again").count(), 1, "{line}");
    remove(&dir);
}
