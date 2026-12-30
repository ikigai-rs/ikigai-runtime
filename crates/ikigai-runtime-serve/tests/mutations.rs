//! One test per change the second round's mutation run found no test for (ledger #5316).

mod common;

use common::*;
use ikigai_core::Verb;
use ikigai_runtime_serve::declaration::{MAX_TRIPLES, RT};
use ikigai_runtime_serve::{parse, ConfigGrants, GRANTS_FILE};
use ikigai_runtime_wasmtime::component::World;

fn refused(turtle: String) -> String {
    parse(&turtle).unwrap_err().to_string()
}

#[test]
fn the_app_world_is_read_as_the_app_world() {
    let d = parse(&format!(
        "{PREFIXES}{}",
        app("m", ADD, " ; rt:world rt:AppWorld")
    ))
    .unwrap();
    assert_eq!(d.apps["m"].world, World::App);
    let d = parse(&format!(
        "{PREFIXES}{}",
        app("m", ADD, " ; rt:world rt:EndpointWorld")
    ))
    .unwrap();
    assert_eq!(d.apps["m"].world, World::Endpoint);
}

#[test]
fn writes_and_purity_are_read() {
    let d = parse(&format!(
        "{PREFIXES}{}",
        app(
            "m",
            ADD,
            " ; rt:write <urn:runtime:app:m:math:add> ; rt:pure true"
        )
    ))
    .unwrap();
    assert!(d.apps["m"].writes.contains("urn:runtime:app:m:math:add"));
    assert!(d.apps["m"].pure);
}

#[test]
fn a_sink_binding_is_read_as_a_sink() {
    let d = parse(&format!(
        "{PREFIXES}{}",
        app(
            "m",
            ADD,
            " ; rt:import [ rt:function \"acme:x/y.z\" ; ik:verb \"Sink\" ; rt:target <urn:t> ]"
        )
    ))
    .unwrap();
    assert_eq!(d.apps["m"].imports[0].1, Verb::Sink);
}

#[test]
fn past_the_triple_limit_is_refused_whole() {
    let objects: Vec<String> = (0..=MAX_TRIPLES).map(|n| n.to_string()).collect();
    let turtle = format!("<urn:s> <urn:p> {} .\n", objects.join(","));
    let said = refused(turtle);
    assert!(
        said.contains(&format!("more than {MAX_TRIPLES} triples")),
        "{said}"
    );
}

#[test]
fn two_apps_with_one_name_are_refused() {
    let turtle = format!(
        "{PREFIXES}{}<urn:example:app:other> a rt:App ; rt:name \"m\" ; rt:artifact \"{}\" .\n",
        app("m", ADD, ""),
        digest_of(MUL.as_bytes())
    );
    assert!(refused(turtle).contains("two apps are named \"m\""));
}

#[test]
fn a_write_outside_the_app_is_refused() {
    let said = refused(format!(
        "{PREFIXES}{}",
        app("m", ADD, " ; rt:write <urn:runtime:app:other:math:add>")
    ));
    assert!(said.contains("is not one of this app's exports"), "{said}");
}

#[test]
fn a_ceiling_and_a_grant_outside_urn_cap_are_refused() {
    let said = refused(format!(
        "{PREFIXES}{}",
        app("m", ADD, " ; rt:ceiling \"urn:capx\"")
    ));
    assert!(said.contains("is not a urn:cap: scope"), "{said}");
    let said = ConfigGrants::parse(br#"{"m": ["file:///etc"]}"#).unwrap_err();
    assert!(said.contains("is not a urn:cap: scope"), "{said}");
}

#[test]
fn a_stray_blank_node_is_refused() {
    let said = refused(format!(
        "{PREFIXES}{}[] <urn:p> \"x\" .\n",
        app("m", ADD, "")
    ));
    assert!(said.contains("a blank node no app encloses"), "{said}");
}

#[test]
fn a_grants_file_past_its_size_limit_is_refused() {
    let dir = scratch("big");
    let big = format!(
        "{{\"m\": [\"urn:cap:{}\"]}}",
        "x".repeat(ikigai_runtime_serve::grants::MAX_GRANTS_BYTES as usize)
    );
    std::fs::write(dir.join(GRANTS_FILE), big).unwrap();
    let said = ConfigGrants::load(&dir).unwrap_err();
    assert!(said.contains("is larger than"), "{said}");
}

#[test]
fn the_runtime_namespace_is_kept() {
    assert_eq!(RT, "https://ikigai-rs.dev/ns/runtime#");
}
