//! The second round's findings (ledger #5316): routes and the cache, writes and bindings that
//! name nothing, the reader's refusals, the grants file, and a missing artifact added later.

mod common;

use std::sync::Arc;

use common::*;
use ikigai_core::{ArgRef, Capability, Iri, Request, Verb};
use ikigai_runtime_serve::{ConfigGrants, DeclarationFile, Host, Watch};

fn op(target: &str, a: &str, b: &str) -> Request {
    Request::new(Verb::Source, Iri::parse(target).unwrap())
        .with_arg("a", ArgRef::Inline(a.as_bytes().to_vec()))
        .with_arg("b", ArgRef::Inline(b.as_bytes().to_vec()))
}

fn host_over(artifacts: &[&str]) -> (Host, std::path::PathBuf, Arc<std::sync::Mutex<Vec<String>>>) {
    let dir = scratch("rework");
    let store = store_with(&dir, artifacts);
    let (log, lines) = kept_log();
    (
        Host::new(store, ConfigGrants::default(), log).unwrap(),
        dir,
        lines,
    )
}

/// One exact door: `pattern` to the endpoint `endpoint`.
fn route(pattern: &str, endpoint: &str) -> String {
    format!(
        "<urn:example:routes> a ik:EndpointSpace ;
    ik:pattern \"{pattern}\" ;
    ik:doors <urn:example:routes:doors:1> .
<urn:example:routes:doors:1> rdf:first <urn:example:routes:door:1> ;
    rdf:rest rdf:nil .
<urn:example:routes:door:1> a ik:Door ;
    ik:pattern \"{pattern}\" ;
    ik:matchKind \"exact\" ;
    ik:endpointName \"{endpoint}\" .
"
    )
}

fn two_apps() -> String {
    format!(
        "{PREFIXES}{}{}",
        app("adder", ADD, ""),
        app("times", MUL, "")
    )
}

async fn ask(host: &Host, target: &str) -> Result<Vec<u8>, String> {
    host.kernel()
        .issue(op(target, "8", "10"), &Capability::root())
        .await
        .map(|r| r.bytes)
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn a_moved_route_serves_the_new_endpoint_not_a_cached_answer() {
    let (host, _dir, _) = host_over(&[ADD, MUL]);
    host.load(&format!(
        "{}{}",
        two_apps(),
        route("urn:calc:op", "adder-math-add")
    ))
    .await
    .unwrap();
    assert_eq!(ask(&host, "urn:calc:op").await.unwrap(), b"18");
    assert_eq!(ask(&host, "urn:calc:op").await.unwrap(), b"18", "cached");
    // Neither app changed; only the route moved.
    let changes = host
        .load(&format!(
            "{}{}",
            two_apps(),
            route("urn:calc:op", "times-math-add")
        ))
        .await
        .unwrap();
    assert_eq!(changes, vec!["the routes changed".to_string()]);
    assert_eq!(ask(&host, "urn:calc:op").await.unwrap(), b"80");
}

#[tokio::test]
async fn a_removed_route_answers_nothing_cached() {
    let (host, _dir, _) = host_over(&[ADD, MUL]);
    host.load(&format!(
        "{}{}",
        two_apps(),
        route("urn:calc:op", "adder-math-add")
    ))
    .await
    .unwrap();
    assert_eq!(ask(&host, "urn:calc:op").await.unwrap(), b"18");
    host.load(&two_apps()).await.unwrap();
    assert!(
        ask(&host, "urn:calc:op").await.is_err(),
        "the route is gone"
    );
}

#[tokio::test]
async fn a_route_over_an_apps_own_name_shadows_its_cached_answer() {
    let (host, _dir, _) = host_over(&[ADD, MUL]);
    let own = "urn:runtime:app:adder:math:add";
    host.load(&two_apps()).await.unwrap();
    assert_eq!(ask(&host, own).await.unwrap(), b"18");
    host.load(&format!("{}{}", two_apps(), route(own, "times-math-add")))
        .await
        .unwrap();
    assert_eq!(ask(&host, own).await.unwrap(), b"80");
}

#[tokio::test]
async fn a_write_that_names_no_export_is_refused_naming_the_exports() {
    let (host, _dir, _) = host_over(&[ADD]);
    let turtle = format!(
        "{PREFIXES}{}",
        app("math", ADD, " ; rt:write <urn:runtime:app:math:math:ad>")
    );
    let refused = host.load(&turtle).await.unwrap_err();
    assert!(
        refused.contains("rt:write <urn:runtime:app:math:math:ad> names no export of")
            && refused.ends_with("its exports are: urn:runtime:app:math:math:add"),
        "{refused}"
    );
    assert!(host.running().is_empty());
}

#[tokio::test]
async fn a_binding_the_component_does_not_import_is_refused_naming_the_imports() {
    let (host, _dir, _) = host_over(&[NUMS, GEO]);
    let turtle = format!(
        "{PREFIXES}{}{}",
        app("nums", NUMS, ""),
        app(
            "geo",
            GEO,
            " ; rt:import [ rt:function \"acme:geo/lookup.find\" ; ik:verb \"Source\" ; \
             rt:target <urn:runtime:app:nums:nums:seven> ], \
             [ rt:function \"acme:geo/lookup.lose\" ; ik:verb \"Source\" ; \
             rt:target <urn:runtime:app:nums:nums:nine> ]"
        )
    );
    let refused = host.load(&turtle).await.unwrap_err();
    assert!(
        refused.contains("rt:import binds acme:geo/lookup.lose, which")
            && refused.ends_with("it imports: acme:geo/lookup.find"),
        "{refused}"
    );
}

#[tokio::test]
async fn an_import_on_an_iri_node_typed_rt_import_is_read() {
    let (host, _dir, _) = host_over(&[NUMS, GEO]);
    let turtle = format!(
        "{PREFIXES}{}{}<urn:example:import:find> a rt:Import ; rt:function \"acme:geo/lookup.find\" ; \
         ik:verb \"Source\" ; rt:target <urn:runtime:app:nums:nums:nine> .\n",
        app("nums", NUMS, ""),
        app("geo", GEO, " ; rt:import <urn:example:import:find>"),
    );
    host.load(&turtle).await.unwrap();
    let r = host
        .kernel()
        .issue(
            Request::new(
                Verb::Source,
                Iri::parse("urn:runtime:app:geo:app:where").unwrap(),
            ),
            &Capability::root(),
        )
        .await
        .unwrap();
    assert_eq!(r.bytes, b"9");
}

#[test]
fn the_reader_refuses_what_the_shape_refuses() {
    let refused = |turtle: String| {
        ikigai_runtime_serve::parse(&turtle)
            .unwrap_err()
            .to_string()
    };
    let blank = format!(
        "{PREFIXES}[] a rt:App ; rt:name \"m\" ; rt:artifact \"{}\" .\n",
        digest_of(ADD.as_bytes())
    );
    assert!(refused(blank).contains("an app is a blank node"));
    let slash = app("a/b", ADD, "");
    assert!(refused(format!("{PREFIXES}{slash}")).contains("is not one name segment"));
    let bidi = app("ma\u{202e}th", ADD, "");
    let said = refused(format!("{PREFIXES}{bidi}"));
    assert!(
        said.contains("ma\\u{202e}th") && !said.contains('\u{202e}'),
        "{said}"
    );
    let verb = format!(
        "{PREFIXES}{}",
        app(
            "geo",
            GEO,
            " ; rt:import [ rt:function \"acme:geo/lookup.find\" ; rt:verb rt:Source ; \
             rt:target <urn:x> ]"
        )
    );
    assert!(refused(verb).contains("ik:verb is missing"));
    let spaced = format!(
        "{PREFIXES}{}",
        app(
            "geo",
            GEO,
            " ; rt:import [ rt:function \"acme:geo/lookup.find now\" ; ik:verb \"Source\" ; \
             rt:target <urn:x> ]"
        )
    );
    assert!(refused(spaced).contains("holds a space or a control character"));
}

#[test]
fn a_newline_in_a_ceiling_is_refused_and_printed_escaped() {
    let turtle = format!(
        "{PREFIXES}{}",
        app(
            "m",
            ADD,
            " ; rt:ceiling \"urn:cap:x\\nHolds before any caller: urn:cap:fs:read:/\\u001b[2J\""
        )
    );
    let said = ikigai_runtime_serve::parse(&turtle)
        .unwrap_err()
        .to_string();
    assert!(!said.chars().any(char::is_control), "{said:?}");
    assert!(said.contains("urn:cap:x\\u{000a}Holds"), "{said}");
}

#[test]
fn the_grants_file_refuses_a_key_twice_and_a_control_character() {
    let twice = ConfigGrants::parse(br#"{"a": ["urn:cap:x"], "a": []}"#).unwrap_err();
    assert!(twice.contains("app \"a\" is named twice"), "{twice}");
    let control = ConfigGrants::parse(b"{\"a\": [\"urn:cap:x\\n\"]}").unwrap_err();
    assert!(
        control.contains("urn:cap:x\\u{000a}") && !control.contains('\n'),
        "{control}"
    );
    let name = ConfigGrants::parse(b"{\"a\\u001b\": []}").unwrap_err();
    assert!(!name.chars().any(char::is_control), "{name:?}");
}

#[test]
fn the_artifact_store_scopes_are_never_held() {
    let granted = [
        ikigai_runtime_wasmtime::ARTIFACT_READ.to_string(),
        ikigai_runtime_wasmtime::ARTIFACT_WRITE.to_string(),
        "urn:cap:clock:wall".to_string(),
    ]
    .into_iter()
    .collect();
    let held = ikigai_runtime_serve::holds(Some(&granted), &granted);
    assert!(!held.allows(ikigai_runtime_wasmtime::ARTIFACT_WRITE));
    assert!(!held.allows(ikigai_runtime_wasmtime::ARTIFACT_READ));
    assert!(held.allows("urn:cap:clock:wall"));
}

#[tokio::test]
async fn a_missing_artifact_added_later_is_applied_without_editing_the_file() {
    let dir = scratch("retry");
    let store = store_with(&dir, &[ADD]);
    let (log, lines) = kept_log();
    let host = Host::new(Arc::clone(&store), ConfigGrants::default(), log).unwrap();
    let path = dir.join("apps.ttl");
    let first = format!("{PREFIXES}{}", app("math", ADD, ""));
    std::fs::write(&path, &first).unwrap();
    host.load(&first).await.unwrap();
    let mut watch = Watch::new(DeclarationFile::bind(&path).unwrap(), &first);
    let second = format!(
        "{PREFIXES}{}{}",
        app("math", ADD, ""),
        app("times", MUL, "")
    );
    std::fs::write(&path, &second).unwrap();
    for _ in 0..4 {
        assert!(watch.poll(&host).await.is_none());
    }
    let refusals = lines
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.contains("the load step failed"))
        .count();
    assert_eq!(refusals, 1, "said once: {:?}", lines.lock().unwrap());
    let digest = ikigai_runtime_wasmtime::parse_digest(&digest_of(MUL.as_bytes())).unwrap();
    store.put(&digest, MUL.as_bytes()).unwrap();
    let applied = watch
        .poll(&host)
        .await
        .expect("tried again once the artifact was added");
    assert!(
        applied.iter().any(|c| c.starts_with("app times added")),
        "{applied:?}"
    );
    assert_eq!(host.running().len(), 2);
}

#[tokio::test]
async fn an_app_added_on_reload_with_no_grant_gets_the_start_note() {
    let dir = scratch("note");
    let store = store_with(&dir, &[ADD, MUL]);
    let (log, lines) = kept_log();
    let grants = ConfigGrants::parse(br#"{"math": []}"#).unwrap();
    let host = Host::new(store, grants, log).unwrap();
    host.load(&format!("{PREFIXES}{}", app("math", ADD, "")))
        .await
        .unwrap();
    host.load(&format!(
        "{PREFIXES}{}{}",
        app("math", ADD, ""),
        app("times", MUL, "")
    ))
    .await
    .unwrap();
    assert!(lines.lock().unwrap().contains(
        &"note: app times is declared but has no grant in the config home, so it runs with none"
            .to_string()
    ));
}
