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

fn math(verb: Verb, app: &str) -> Request {
    Request::new(
        verb,
        Iri::parse(format!("urn:runtime:app:{app}:math:add")).unwrap(),
    )
    .with_arg("a", ikigai_core::ArgRef::Inline(b"8".to_vec()))
    .with_arg("b", ikigai_core::ArgRef::Inline(b"10".to_vec()))
}

#[tokio::test]
async fn the_kernel_is_told_its_bindings_changed() {
    let (host, dir) = host_over(&[ADD, MUL]);
    let actions = || async {
        let r = host
            .kernel()
            .issue(
                Request::new(Verb::Source, Iri::parse("urn:kernel:actions").unwrap()),
                &Capability::root(),
            )
            .await
            .unwrap();
        String::from_utf8_lossy(&r.bytes).into_owned()
    };
    host.load(&format!("{PREFIXES}{}", app("one", ADD, "")))
        .await
        .unwrap();
    let before = actions().await;
    assert!(before.contains("urn:runtime:app:one:math:add"), "{before}");
    assert!(!before.contains("urn:runtime:app:two:"), "{before}");
    host.load(&format!(
        "{PREFIXES}{}{}",
        app("one", ADD, ""),
        app("two", MUL, "")
    ))
    .await
    .unwrap();
    let after = actions().await;
    assert!(after.contains("urn:runtime:app:two:math:add"), "{after}");
    remove(&dir);
}

/// `acme:box/box`: `put(content: s32) -> s32`, one more than it is given: what a write receives.
const PUT: &str = r#"(component
    (core module $m
        (func (export "put") (param i32) (result i32) local.get 0 i32.const 1 i32.add))
    (core instance $i (instantiate $m))
    (func $put (param "content" s32) (result s32) (canon lift (core func $i "put")))
    (instance $box (export "put" (func $put)))
    (export "acme:box/box" (instance $box))
)"#;

#[tokio::test]
async fn a_declared_write_answers_a_sink_and_refuses_a_read() {
    let (host, dir) = host_over(&[PUT]);
    host.load(&format!(
        "{PREFIXES}{}",
        app("m", PUT, " ; rt:write <urn:runtime:app:m:box:put>")
    ))
    .await
    .unwrap();
    let put = |verb| {
        Request::new(verb, Iri::parse("urn:runtime:app:m:box:put").unwrap())
            .with_arg("content", ikigai_core::ArgRef::Inline(b"41".to_vec()))
    };
    // A read never runs a write: the guest is not told the verb, so the mount refuses it.
    for verb in [Verb::Source, Verb::Exists, Verb::Delete] {
        let said = host
            .kernel()
            .issue(put(verb), &Capability::root())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            said.contains("urn:runtime:app:m:box:put"),
            "{verb:?}: {said}"
        );
        assert!(said.contains("does not answer"), "{verb:?}: {said}");
    }
    let sunk = host
        .kernel()
        .issue(put(Verb::Sink), &Capability::root())
        .await
        .unwrap();
    assert_eq!(sunk.bytes, b"42");
    assert_ne!(sunk.expiry, ikigai_core::Expiry::Never, "a write's answer");
    remove(&dir);
}

#[tokio::test]
async fn an_export_that_is_not_a_write_refuses_a_sink() {
    let (host, dir) = host_over(&[ADD]);
    host.load(&format!("{PREFIXES}{}", app("m", ADD, "")))
        .await
        .unwrap();
    for verb in [Verb::Sink, Verb::Delete] {
        let said = host
            .kernel()
            .issue(math(verb, "m"), &Capability::root())
            .await
            .unwrap_err()
            .to_string();
        assert!(said.contains("does not answer"), "{verb:?}: {said}");
    }
    for verb in [Verb::Source, Verb::Exists] {
        let answer = host
            .kernel()
            .issue(math(verb, "m"), &Capability::root())
            .await
            .unwrap();
        assert_eq!(answer.bytes, b"18", "{verb:?}");
    }
    remove(&dir);
}

#[tokio::test]
async fn an_app_world_app_is_cached_only_when_declared_pure() {
    let (host, dir) = host_over(&[ADD]);
    for (pure, cached) in [(" ; rt:pure true", true), ("", false)] {
        host.load(&format!(
            "{PREFIXES}{}",
            app("m", ADD, &format!(" ; rt:world rt:AppWorld{pure}"))
        ))
        .await
        .unwrap();
        let r = host
            .kernel()
            .issue(math(Verb::Source, "m"), &Capability::root())
            .await
            .unwrap();
        assert_eq!(r.bytes, b"18");
        assert_eq!(
            r.expiry == ikigai_core::Expiry::Never,
            cached,
            "rt:pure {pure:?}: {:?}",
            r.expiry
        );
    }
    remove(&dir);
}

#[test]
fn the_declaration_file_is_read_under_its_directory_only() {
    let dir = scratch("reader");
    std::fs::write(dir.join("apps.ttl"), "").unwrap();
    let file = ikigai_runtime_serve::DeclarationFile::bind(&dir.join("apps.ttl")).unwrap();
    let held = file.capability();
    assert!(!held.is_root());
    assert_eq!(
        held.scopes().cloned().unwrap_or_default(),
        [format!("urn:cap:fs:read:{}", dir.display())]
            .into_iter()
            .collect()
    );
    remove(&dir);
}
