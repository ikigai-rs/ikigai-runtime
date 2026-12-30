//! The README's `ikigai-runtime serve` example (ledger #5316), run against the real `comp-calc`
//! fixture: the `apps.ttl` block under its marker, read through the kernel as a bound file, the
//! README's grant, `check`'s report, and a call answered by the running app. Lives here because
//! this crate's `jail-fixtures` job builds the fixture; the binary itself runs the same steps in
//! `crates/ikigai-runtime-serve/tests/cli.rs`.
#![cfg(feature = "jail-fixtures")]

use std::sync::Arc;

use ikigai_core::{ArgRef, Capability, Iri, Request, Verb};
use ikigai_runtime_serve::{host::Log, parse, report, ConfigGrants, DeclarationFile, Host};
use ikigai_runtime_wasmtime::{parse_digest, ArtifactStore};

const CALC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/comp_calc.wasm"));

#[tokio::test]
async fn the_readme_serve_example_runs_comp_calc() {
    let readme =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md")).unwrap();
    let after = readme
        .split("<!-- serve-example: apps.ttl -->\n```turtle\n")
        .nth(1)
        .expect("the README's example");
    let turtle = &after[..after.find("```").unwrap()];
    let grants = r#"{"calc": ["urn:cap:clock:wall"]}"#;
    assert!(readme.contains(&format!("echo '{grants}' > config/runtime-grants.json")));

    let dir = std::env::temp_dir().join(format!("ikigai-serve-readme-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("store")).unwrap();
    let store = Arc::new(ArtifactStore::new(dir.join("store")));
    let digest = parse_digest(&format!("blake3:{}", blake3::hash(CALC).to_hex())).unwrap();
    store.put(&digest, CALC).unwrap();
    let path = dir.join("apps.ttl");
    std::fs::write(&path, turtle.replace("${DIGEST}", &digest.to_string())).unwrap();

    let text = DeclarationFile::bind(&path).unwrap().read().await.unwrap();
    let grants = ConfigGrants::parse(grants.as_bytes()).unwrap();
    let log: Log = Arc::new(|_: &str| {});
    let host = Host::new(Arc::clone(&store), grants.clone(), log).unwrap();
    let served = host.prepare(&text).await.map(|_| ()).map_err(|r| r.reason);
    let checked = report::check(&parse(&text).unwrap(), &grants, &store, &served);
    assert!(
        checked.starts_with("The declaration is valid and can be served."),
        "{checked}"
    );
    assert!(
        checked.contains("  Holds before any caller: nothing\n"),
        "{checked}"
    );
    assert!(
        checked.contains(
            "  Held but not usable on this host: urn:cap:clock:wall (the endpoint world has no WASI"
        ),
        "{checked}"
    );
    assert!(
        checked.contains("  Asked for but not granted, so not held: urn:cap:net:example.com\n"),
        "{checked}"
    );

    host.load(&text).await.unwrap();
    let sum = host
        .kernel()
        .issue(
            Request::new(
                Verb::Source,
                Iri::parse("urn:runtime:app:calc:calc:add").unwrap(),
            )
            .with_arg("a", ArgRef::Inline(b"2".to_vec()))
            .with_arg("b", ArgRef::Inline(b"40".to_vec())),
            &Capability::root(),
        )
        .await
        .unwrap();
    assert_eq!(sum.bytes, b"42");
    let _ = std::fs::remove_dir_all(&dir);
}
