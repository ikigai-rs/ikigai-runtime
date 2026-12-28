//! The declaration's limits, each refused rather than crashed on: size, depth and nodes. They run
//! in a CHILD process, on a 2 MiB thread, so a stack overflow fails this test instead of taking
//! the test harness with it, and so the bound is shown to hold on a small stack.

use std::process::Command;

use ikigai_core::{DeclarationBound, DeclarationError};
use ikigai_runtime_serve::declaration::{MAX_APPS, MAX_DECLARATION_BYTES};
use ikigai_runtime_serve::{parse, DeclError};

const CHILD: &str = "IKIGAI_RUNTIME_SERVE_BOUNDS_CHILD";
const STACK: usize = 2 * 1024 * 1024;

const PREFIXES: &str = "@prefix rt: <https://ikigai-rs.dev/ns/runtime#> .\n\
@prefix ik: <https://ikigai-rs.dev/ns#> .\n\
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n";

/// `n` mounts, each over the next, ending in an empty leaf.
fn nested(n: usize) -> String {
    let mut t = String::from(PREFIXES);
    for i in 1..n {
        t += &format!(
            "<urn:x:{i}> a ik:Mount ; ik:prefix \"urn:\" ; ik:space <urn:x:{}> .\n",
            i + 1
        );
    }
    t + &format!("<urn:x:{n}> a ik:EndpointSpace ; ik:doors rdf:nil .\n")
}

/// `n` fallbacks, each holding the next twice: a few kilobytes that expand to 2^n nodes.
fn doubling(n: usize) -> String {
    let mut t = String::from(PREFIXES);
    for i in 1..n {
        let next = i + 1;
        t += &format!(
            "<urn:x:{i}> a ik:Fallback ; ik:layers <urn:x:{i}:a> .\n\
             <urn:x:{i}:a> rdf:first <urn:x:{next}> ; rdf:rest <urn:x:{i}:b> .\n\
             <urn:x:{i}:b> rdf:first <urn:x:{next}> ; rdf:rest rdf:nil .\n"
        );
    }
    t + &format!("<urn:x:{n}> a ik:EndpointSpace ; ik:doors rdf:nil .\n")
}

fn app(i: usize) -> String {
    format!(
        "<urn:example:app:a{i}> a rt:App ; rt:name \"a{i}\" ; rt:artifact \"blake3:{}\" .\n",
        "0".repeat(64)
    )
}

fn every_bound() {
    // Size: one byte past the bound is refused before it is parsed.
    let mut big = String::from(PREFIXES);
    big += &"# padding\n".repeat(MAX_DECLARATION_BYTES / 10 + 1);
    assert!(big.len() > MAX_DECLARATION_BYTES);
    assert_eq!(
        parse(&big).unwrap_err(),
        DeclError::TooLarge {
            what: "bytes",
            limit: MAX_DECLARATION_BYTES
        }
    );

    // Depth: core's bound holds the routes; at the bound they read, past it they are refused,
    // and far past it the refusal still does not overflow a 2 MiB stack.
    assert!(parse(&nested(ikigai_core::MAX_DECLARATION_DEPTH)).is_ok());
    for n in [ikigai_core::MAX_DECLARATION_DEPTH + 1, 10_000] {
        match parse(&nested(n)).unwrap_err() {
            DeclError::Arrangement(DeclarationError::TooLarge {
                bound: DeclarationBound::Depth,
                ..
            }) => {}
            other => panic!("depth {n}: {other}"),
        }
    }

    // Nodes: a document that expands exponentially is refused at the bound, not after it.
    match parse(&doubling(40)).unwrap_err() {
        DeclError::Arrangement(DeclarationError::TooLarge {
            bound: DeclarationBound::Nodes,
            ..
        }) => {}
        other => panic!("doubling: {other}"),
    }

    // Apps: one past the bound.
    let mut many = String::from(PREFIXES);
    for i in 0..MAX_APPS {
        many += &app(i);
    }
    assert_eq!(parse(&many).unwrap().apps.len(), MAX_APPS);
    many += &app(MAX_APPS);
    assert_eq!(
        parse(&many).unwrap_err().to_string(),
        format!("the declaration is refused whole: it has more than {MAX_APPS} apps")
    );
}

/// What the child runs: every bound, on a 2 MiB thread.
#[test]
#[ignore = "run by the_declarations_limits_hold_in_a_child_process_on_a_2_mib_stack"]
fn bounds_child() {
    assert_eq!(
        std::env::var(CHILD).as_deref(),
        Ok("1"),
        "run by the parent"
    );
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(every_bound)
        .unwrap()
        .join()
        .expect("every bound refuses on a 2 MiB stack");
}

#[test]
fn the_declarations_limits_hold_in_a_child_process_on_a_2_mib_stack() {
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "bounds_child",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "the child failed: {said}");
    assert!(said.contains("1 passed"), "the child ran no test: {said}");
}
