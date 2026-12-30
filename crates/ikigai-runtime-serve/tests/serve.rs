//! The host, hermetically: WAT components, a store in a scratch directory, the declaration
//! loaded, reloaded and refused.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use common::*;
use ikigai_core::{ArgRef, Capability, Iri, Request, Verb};
use ikigai_runtime_serve::{report, ConfigGrants, DeclarationFile, Host, Watch};

fn add(app: &str, a: &str, b: &str) -> Request {
    Request::new(
        Verb::Source,
        Iri::parse(format!("urn:runtime:app:{app}:math:add")).unwrap(),
    )
    .with_arg("a", ArgRef::Inline(a.as_bytes().to_vec()))
    .with_arg("b", ArgRef::Inline(b.as_bytes().to_vec()))
}

fn source(iri: &str) -> Request {
    Request::new(Verb::Source, Iri::parse(iri).unwrap())
}

fn host(
    artifacts: &[&str],
    grants: &str,
) -> (Host, std::path::PathBuf, Arc<std::sync::Mutex<Vec<String>>>) {
    let dir = scratch("host");
    let store = store_with(&dir, artifacts);
    let (log, lines) = kept_log();
    let grants = ConfigGrants::parse(grants.as_bytes()).unwrap();
    (Host::new(store, grants, log).unwrap(), dir, lines)
}

fn set(scopes: &[&str]) -> BTreeSet<String> {
    scopes.iter().map(|s| s.to_string()).collect()
}

#[tokio::test]
async fn a_declaration_that_asks_for_more_than_is_granted_gets_only_what_is_granted() {
    let (host, dir, _) = host(
        &[ADD],
        r#"{"math": ["urn:cap:host:read:name", "urn:cap:host:read:time"]}"#,
    );
    let turtle = format!(
        "{PREFIXES}{}",
        app(
            "math",
            ADD,
            " ; rt:ceiling \"urn:cap:host:read:time\", \"urn:cap:net:example.com\""
        )
    );
    host.load(&turtle).await.unwrap();
    let held = host.holding("math").unwrap();
    assert_eq!(held.scopes(), Some(&set(&["urn:cap:host:read:time"])));
    assert!(!held.allows("urn:cap:net:example.com"));
    assert!(!held.allows("urn:cap:host:read:name"));

    // `check` shows what it asks for, what it is granted, and what it holds.
    let declaration = ikigai_runtime_serve::parse(&turtle).unwrap();
    let text = report::check(
        &declaration,
        host.grants(),
        &ikigai_runtime_wasmtime::ArtifactStore::new(dir.join("store")),
        &Ok(()),
    );
    assert!(text.contains("App math\n"), "{text}");
    assert!(
        text.contains(
            "  Declaration asks for at most: urn:cap:host:read:time, urn:cap:net:example.com\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("  Config home grants: urn:cap:host:read:name, urn:cap:host:read:time\n"),
        "{text}"
    );
    assert!(
        text.contains("  Holds before any caller: urn:cap:host:read:time\n"),
        "{text}"
    );
    assert!(
        text.contains("  Asked for but not granted, so not held: urn:cap:net:example.com\n"),
        "{text}"
    );
    assert!(
        text.contains("  Granted but not asked for, so not held: urn:cap:host:read:name\n"),
        "{text}"
    );
    assert!(text.contains("held in the store"), "{text}");
}

#[tokio::test]
async fn a_declared_app_with_no_grant_runs_with_none_and_each_mismatch_is_one_line() {
    let (host, _dir, _) = host(&[ADD], r#"{"ghost": ["urn:cap:host:read:name"]}"#);
    let turtle = format!(
        "{PREFIXES}{}",
        app("math", ADD, " ; rt:ceiling \"urn:cap:host:read:name\"")
    );
    let declaration = ikigai_runtime_serve::parse(&turtle).unwrap();
    assert_eq!(
        host.start_notes(&declaration),
        vec![
            "note: app ghost has a grant in the config home but no declaration, so it does not run"
                .to_string(),
            "note: app math is declared but has no grant in the config home, so it runs with none"
                .to_string(),
        ]
    );
    host.load(&turtle).await.unwrap();
    assert_eq!(
        host.holding("math").unwrap().scopes(),
        Some(&BTreeSet::new())
    );
    // It runs: no grant is no authority, not a host that fails.
    let sum = host
        .kernel()
        .issue(add("math", "2", "40"), &Capability::root())
        .await
        .unwrap();
    assert_eq!(sum.bytes, b"42");
}

#[tokio::test]
async fn reload_a_new_digest_moves_the_app_and_cuts_its_answers() {
    let (host, _dir, _) = host(&[ADD, MUL], "{}");
    let kernel = host.kernel();
    host.load(&format!("{PREFIXES}{}", app("math", ADD, "")))
        .await
        .unwrap();
    let before = kernel
        .issue(add("math", "8", "10"), &Capability::root())
        .await
        .unwrap();
    assert_eq!(before.bytes, b"18");
    let changes = host
        .load(&format!("{PREFIXES}{}", app("math", MUL, "")))
        .await
        .unwrap();
    assert_eq!(
        changes,
        vec![format!(
            "app math: now runs {} (was {})",
            digest_of(MUL.as_bytes()),
            digest_of(ADD.as_bytes())
        )]
    );
    let after = kernel
        .issue(add("math", "8", "10"), &Capability::root())
        .await
        .unwrap();
    assert_eq!(
        after.bytes, b"80",
        "a cached answer of the old digest was served"
    );
    assert_eq!(host.running().get("math"), Some(&digest_of(MUL.as_bytes())));
}

#[tokio::test]
async fn reload_a_removed_app_stops_answering_and_the_others_keep_running() {
    let (host, _dir, _) = host(&[ADD, MUL], "{}");
    let kernel = host.kernel();
    host.load(&format!(
        "{PREFIXES}{}{}",
        app("one", ADD, ""),
        app("two", MUL, "")
    ))
    .await
    .unwrap();
    assert_eq!(
        kernel
            .issue(add("two", "3", "4"), &Capability::root())
            .await
            .unwrap()
            .bytes,
        b"12"
    );
    let changes = host
        .load(&format!("{PREFIXES}{}", app("one", ADD, "")))
        .await
        .unwrap();
    assert_eq!(changes, vec!["app two removed".to_string()]);
    assert!(kernel
        .issue(add("two", "3", "4"), &Capability::root())
        .await
        .is_err());
    assert_eq!(
        kernel
            .issue(add("one", "3", "4"), &Capability::root())
            .await
            .unwrap()
            .bytes,
        b"7"
    );
}

fn geo(target: &str) -> String {
    format!(
        "{PREFIXES}{}{}",
        app("nums", NUMS, ""),
        app(
            "geo",
            GEO,
            &format!(
                " ; rt:import [ rt:function \"acme:geo/lookup.find\" ; ik:verb \"Source\" ; \
                 rt:target <urn:runtime:app:nums:nums:{target}> ]"
            )
        )
    )
}

#[tokio::test]
async fn reload_a_changed_binding_remounts_the_app_with_the_new_binding() {
    let (host, _dir, _) = host(&[NUMS, GEO], "{}");
    let kernel = host.kernel();
    host.load(&geo("seven")).await.unwrap();
    let at = kernel
        .issue(source("urn:runtime:app:geo:app:where"), &Capability::root())
        .await
        .unwrap();
    assert_eq!(at.bytes, b"7");
    let changes = host.load(&geo("nine")).await.unwrap();
    assert_eq!(
        changes,
        vec!["app geo: its import bindings changed".to_string()]
    );
    let at = kernel
        .issue(source("urn:runtime:app:geo:app:where"), &Capability::root())
        .await
        .unwrap();
    assert_eq!(at.bytes, b"9");
}

#[tokio::test]
async fn reload_a_malformed_file_leaves_the_running_apps_and_says_why_once() {
    let dir = scratch("malformed");
    let store = store_with(&dir, &[ADD]);
    let (log, lines) = kept_log();
    let host = Host::new(store, ConfigGrants::default(), log).unwrap();
    let path = dir.join("apps.ttl");
    let good = format!("{PREFIXES}{}", app("math", ADD, ""));
    std::fs::write(&path, &good).unwrap();
    host.load(&good).await.unwrap();
    let mut watch = Watch::new(DeclarationFile::bind(&path).unwrap(), &good);

    std::fs::write(&path, format!("{good}<urn:x> rt:name \"oops")).unwrap();
    assert!(watch.poll(&host).await.is_none());
    assert!(
        lines.lock().unwrap().is_empty(),
        "read once is not yet settled"
    );
    assert!(watch.poll(&host).await.is_none());
    assert!(watch.poll(&host).await.is_none());
    let said = lines.lock().unwrap().clone();
    assert_eq!(said.len(), 1, "said once: {said:?}");
    assert!(
        said[0].contains(
            "was not applied, and the running apps are as they were: the declaration is not Turtle"
        ),
        "{said:?}"
    );
    let sum = host
        .kernel()
        .issue(add("math", "1", "2"), &Capability::root())
        .await
        .unwrap();
    assert_eq!(sum.bytes, b"3");

    // A declaration that parses but names an artifact the store lacks is refused whole, too:
    // the app that would have been added is not, and math still runs.
    let missing = format!("{PREFIXES}{}{}", app("math", ADD, ""), app("gone", MUL, ""));
    std::fs::write(&path, &missing).unwrap();
    assert!(watch.poll(&host).await.is_none());
    assert!(watch.poll(&host).await.is_none());
    let said = lines.lock().unwrap().clone();
    assert!(
        said[1].contains("app gone was not started from"),
        "{said:?}"
    );
    assert_eq!(host.running().len(), 1);
}

#[tokio::test]
async fn reload_a_file_replaced_by_rename_is_read_anew() {
    let dir = scratch("rename");
    let store = store_with(&dir, &[ADD, MUL]);
    let (log, lines) = kept_log();
    let host = Host::new(store, ConfigGrants::default(), log).unwrap();
    let path = dir.join("apps.ttl");
    let first = format!("{PREFIXES}{}", app("math", ADD, ""));
    std::fs::write(&path, &first).unwrap();
    host.load(&first).await.unwrap();
    let mut watch = Watch::new(DeclarationFile::bind(&path).unwrap(), &first);
    assert!(watch.poll(&host).await.is_none(), "nothing changed yet");

    // An editor's save: write beside it, then rename over it.
    let staged = dir.join(".apps.ttl.swp");
    std::fs::write(&staged, format!("{PREFIXES}{}", app("math", MUL, ""))).unwrap();
    std::fs::rename(&staged, &path).unwrap();
    assert!(
        watch.poll(&host).await.is_none(),
        "applied on the second look"
    );
    let changes = watch.poll(&host).await.expect("applied");
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(
        host.kernel()
            .issue(add("math", "5", "6"), &Capability::root())
            .await
            .unwrap()
            .bytes,
        b"30"
    );
    let said = lines.lock().unwrap().clone();
    assert!(
        said[0].starts_with(&format!("reloaded {}: app math: now runs", path.display())),
        "{said:?}"
    );
}

/// One route, `urn:calc:sum`, to math's `add`, in core's own `ik:` arrangement.
const ROUTES: &str = "<urn:example:routes> a ik:EndpointSpace ;
    ik:pattern \"urn:calc:sum\" ;
    ik:doors <urn:example:routes:doors:1> .
<urn:example:routes:doors:1> rdf:first <urn:example:routes:door:1> ;
    rdf:rest rdf:nil .
<urn:example:routes:door:1> a ik:Door ;
    ik:pattern \"urn:calc:sum\" ;
    ik:matchKind \"exact\" ;
    ik:endpointName \"math-math-add\" .
";

#[tokio::test]
async fn routes_are_built_by_core_over_the_apps_endpoints() {
    let (host, _dir, _) = host(&[ADD], "{}");
    let turtle = format!(
        "{PREFIXES}{}\
         {ROUTES}",
        app("math", ADD, "")
    );
    match host.load(&turtle).await {
        Ok(_) => {}
        Err(e) => panic!("{e}"),
    }
    let mut request = add("math", "20", "22");
    request.target = Iri::parse("urn:calc:sum").unwrap();
    let sum = host
        .kernel()
        .issue(request, &Capability::root())
        .await
        .unwrap();
    assert_eq!(sum.bytes, b"42");
    // And a door naming an endpoint no app projects is refused by core, naming it.
    let wrong = turtle.replace("\"math-math-add\"", "\"math-math-sub\"");
    let refused = host.load(&wrong).await.unwrap_err();
    assert!(
        refused.contains("binds `math-math-sub`, which the host did not register"),
        "{refused}"
    );
    assert!(
        refused.ends_with("The apps' endpoints are named: math-math-add"),
        "{refused}"
    );
}

#[test]
fn a_signed_bundle_is_refused_with_a_sentence() {
    let turtle = format!(
        "{PREFIXES}<urn:example:app:web> a rt:App ; rt:name \"web\" ; rt:bundle \"acme-web\" .\n"
    );
    let refused = ikigai_runtime_serve::parse(&turtle)
        .unwrap_err()
        .to_string();
    assert_eq!(
        refused,
        "at <urn:example:app:web>: the app names the signed bundle \"acme-web\", and signed \
         bundles are not supported yet; name the artifact by its digest with rt:artifact"
    );
}

#[test]
fn an_unknown_term_and_a_missing_digest_are_refused_by_name() {
    let unknown = format!(
        "{PREFIXES}{}",
        app("math", ADD, " ; rt:grant \"urn:cap:x\"")
    );
    let refused = ikigai_runtime_serve::parse(&unknown)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("rt:grant"), "{refused}");
    let bare = format!("{PREFIXES}<urn:example:app:m> a rt:App ; rt:name \"m\" .\n");
    let refused = ikigai_runtime_serve::parse(&bare).unwrap_err().to_string();
    assert_eq!(refused, "at <urn:example:app:m>: rt:artifact is missing");
    let unpinned = format!(
        "{PREFIXES}<urn:example:app:m> a rt:App ; rt:name \"m\" ; rt:artifact \"latest\" .\n"
    );
    let refused = ikigai_runtime_serve::parse(&unpinned)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("is not a pinned digest"), "{refused}");
}

#[test]
fn the_shape_parses_and_names_every_term_the_reader_takes() {
    let shape = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/shapes/declaration.shacl.ttl"
    ))
    .unwrap();
    let mut paths = BTreeSet::new();
    for triple in oxttl::TurtleParser::new().for_reader(shape.as_bytes()) {
        let triple = triple.expect("the shape is Turtle");
        if triple.predicate.as_str() == "http://www.w3.org/ns/shacl#path" {
            paths.insert(triple.object.to_string());
        }
    }
    for term in [
        "name", "artifact", "bundle", "world", "import", "write", "pure", "ceiling", "function",
        "target",
    ] {
        assert!(
            paths.contains(&format!("<{}{term}>", ikigai_runtime_serve::RT)),
            "the shape has no sh:path rt:{term}: {paths:?}"
        );
    }
    // The verb is core's: `ik:verb "Source"`, and the runtime has no verb terms of its own.
    assert!(
        paths.contains("<https://ikigai-rs.dev/ns#verb>"),
        "{paths:?}"
    );
    assert!(!shape.contains("rt:verb") && !shape.contains("rt:Source"));
}

#[tokio::test]
async fn a_half_written_file_that_parses_is_not_applied() {
    let dir = scratch("partial");
    let store = store_with(&dir, &[ADD]);
    let (log, _) = kept_log();
    let host = Host::new(store, ConfigGrants::default(), log).unwrap();
    let path = dir.join("apps.ttl");
    let good = format!("{PREFIXES}{}", app("math", ADD, ""));
    std::fs::write(&path, &good).unwrap();
    host.load(&good).await.unwrap();
    let mut watch = Watch::new(DeclarationFile::bind(&path).unwrap(), &good);
    // An editor truncated the file and has not written it yet: an empty file parses, as a
    // declaration with no apps, and must not stop math.
    std::fs::write(&path, "").unwrap();
    assert!(watch.poll(&host).await.is_none());
    std::fs::write(&path, &good).unwrap();
    assert!(watch.poll(&host).await.is_none());
    assert!(watch.poll(&host).await.is_none());
    assert_eq!(host.running().len(), 1, "math kept running");
}

#[tokio::test]
async fn an_empty_file_is_never_applied_however_long_it_stays_empty() {
    let dir = scratch("empty");
    let store = store_with(&dir, &[ADD, MUL]);
    let (log, lines) = kept_log();
    let host = Host::new(store, ConfigGrants::default(), log).unwrap();
    let path = dir.join("apps.ttl");
    let good = format!("{PREFIXES}{}", app("math", ADD, ""));
    std::fs::write(&path, &good).unwrap();
    host.load(&good).await.unwrap();
    let mut watch = Watch::new(DeclarationFile::bind(&path).unwrap(), &good);
    // A save that emptied the file and is slow to write it.
    for held in ["", " \n"] {
        std::fs::write(&path, held).unwrap();
        for _ in 0..5 {
            assert!(watch.poll(&host).await.is_none());
        }
        assert_eq!(host.running().len(), 1, "math kept running");
    }
    let said = lines.lock().unwrap().clone();
    assert_eq!(said.len(), 1, "said once: {said:?}");
    assert!(
        said[0].contains("is empty, so it is not applied, and the running apps are as they were"),
        "{said:?}"
    );
    // The write arrives, and is applied as any change is.
    std::fs::write(&path, format!("{PREFIXES}{}", app("math", MUL, ""))).unwrap();
    assert!(watch.poll(&host).await.is_none());
    assert_eq!(watch.poll(&host).await.expect("applied").len(), 1);
    // A file that says it names no apps stops them.
    std::fs::write(&path, "# no apps for now\n").unwrap();
    assert!(watch.poll(&host).await.is_none());
    assert!(watch.poll(&host).await.is_some());
    assert!(host.running().is_empty());
}
