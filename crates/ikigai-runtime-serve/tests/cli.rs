//! The binary itself: `add`, `check`, `list` and `serve`, as a person runs them.

mod common;

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use common::*;
use ikigai_core::{ArgRef, Iri, Request, Verb};
use ikigai_resolve::Resolver;

const BIN: &str = env!("CARGO_BIN_EXE_ikigai-runtime");

fn run(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(BIN).args(args).output().unwrap();
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// Plain text: no escape sequence, no control character but the newline, so no meaning rides on
/// color or cursor movement.
fn assert_plain(text: &str) {
    assert!(
        text.chars().all(|c| c == '\n' || !c.is_control()),
        "not plain text: {text:?}"
    );
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn add_request(app: &str, interface: &str) -> Request {
    Request::new(
        Verb::Source,
        Iri::parse(format!("urn:runtime:app:{app}:{interface}:add")).unwrap(),
    )
    .with_arg("a", ArgRef::Inline(b"2".to_vec()))
    .with_arg("b", ArgRef::Inline(b"40".to_vec()))
}

/// A running `serve`, its standard error read line by line.
struct Serving {
    child: Child,
    lines: mpsc::Receiver<String>,
    socket: PathBuf,
}

impl Serving {
    fn start(dir: &Path, declaration: &Path) -> Serving {
        let socket = dir.join("runtime.sock");
        let mut child = Command::new(BIN)
            .args([
                "serve",
                s(declaration),
                "--store",
                s(&dir.join("store")),
                "--config-home",
                s(&dir.join("config")),
                "--socket",
                s(&socket),
                "--poll-ms",
                "50",
            ])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, lines) = mpsc::channel();
        let stderr = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut serving = Serving {
            child,
            lines,
            socket,
        };
        serving.wait_for("serving on ");
        serving
    }

    fn wait_for(&mut self, start: &str) -> String {
        loop {
            match self.lines.recv_timeout(Duration::from_secs(60)) {
                Ok(line) => {
                    assert_plain(&line);
                    if line.starts_with(&format!("ikigai-runtime: {start}")) {
                        return line;
                    }
                }
                Err(e) => panic!("serve never said `{start}`: {e}"),
            }
        }
    }

    fn issue(&self, request: Request) -> Vec<u8> {
        let client = ikigai_ipc::connect(&self.socket).unwrap();
        client.issue(request).unwrap().0.bytes
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn check_and_list_read_as_plain_text() {
    let dir = scratch("cli");
    std::fs::write(dir.join("add.wat"), ADD).unwrap();
    let (ok, digest, said) = run(&[
        "add",
        s(&dir.join("add.wat")),
        "--store",
        s(&dir.join("store")),
    ]);
    assert!(ok, "{said}");
    assert_eq!(digest.trim(), digest_of(ADD.as_bytes()));
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(
        dir.join("config/runtime-grants.json"),
        r#"{"math": ["urn:cap:host:read:name"], "ghost": []}"#,
    )
    .unwrap();
    let declaration = dir.join("apps.ttl");
    std::fs::write(
        &declaration,
        format!(
            "{PREFIXES}{}{}",
            app(
                "math",
                ADD,
                " ; rt:ceiling \"urn:cap:host:read:name\", \"urn:cap:clock:wall\""
            ),
            app("absent", MUL, "")
        ),
    )
    .unwrap();

    let (ok, text, said) = run(&[
        "check",
        s(&declaration),
        "--store",
        s(&dir.join("store")),
        "--config-home",
        s(&dir.join("config")),
    ]);
    // `absent`'s artifact is not in the store, so `serve` would refuse it: `check` says why and
    // exits 1.
    assert!(!ok, "{said}");
    assert_eq!(said, "");
    assert_plain(&text);
    let why = text
        .lines()
        .find(|l| l.starts_with("Why it cannot be served: "))
        .unwrap_or_else(|| panic!("{text}"))
        .to_string();
    assert!(
        why.contains("app absent was not started from") && why.contains("the load step failed"),
        "{why}"
    );
    let expected = format!(
        "The declaration is well formed but cannot be served. It names 2 apps.\n\
         {why}\n\
         Grants were read from {grants}.\n\
         \n\
         App absent\n\
         \x20 Artifact: {mul} (not in the store: add it before serving)\n\
         \x20 World: endpoint (no WASI authority)\n\
         \x20 Imports bound: none\n\
         \x20 Writes: nothing\n\
         \x20 Pure: no\n\
         \x20 Declaration asks for at most: nothing\n\
         \x20 Config home grants: no grant, so it runs with none\n\
         \x20 Holds before any caller: nothing\n\
         \x20 Each call holds at most this, narrowed again by the caller.\n\
         \x20 Purity is declared per app: rt:pure covers every export of the app.\n\
         \n\
         App math\n\
         \x20 Artifact: {add} (held in the store, {size} bytes, a component)\n\
         \x20 World: endpoint (no WASI authority)\n\
         \x20 Imports bound: none\n\
         \x20 Writes: nothing\n\
         \x20 Pure: no\n\
         \x20 Declaration asks for at most: urn:cap:clock:wall, urn:cap:host:read:name\n\
         \x20 Config home grants: urn:cap:host:read:name\n\
         \x20 Holds before any caller: urn:cap:host:read:name\n\
         \x20 Asked for but not granted, so not held: urn:cap:clock:wall\n\
         \x20 Each call holds at most this, narrowed again by the caller.\n\
         \x20 Purity is declared per app: rt:pure covers every export of the app.\n\
         \n\
         Routes: none declared. Each app answers under urn:runtime:app:{{name}}:.\n\
         \n\
         Note: app ghost has a grant in the config home but no declaration, so it does not run\n\
         Note: app absent is declared but has no grant in the config home, so it runs with none\n",
        grants = dir.join("config/runtime-grants.json").display(),
        mul = digest_of(MUL.as_bytes()),
        add = digest_of(ADD.as_bytes()),
        size = ADD.len(),
    );
    assert_eq!(text, expected);

    let (ok, text, said) = run(&["list", s(&declaration), "--store", s(&dir.join("store"))]);
    assert!(ok, "{said}");
    assert_plain(&text);
    assert_eq!(
        text,
        format!(
            "absent: {}, world endpoint, not in the store: add it before serving.\n\
             math: {}, world endpoint, held in the store, {} bytes, a component.\n",
            digest_of(MUL.as_bytes()),
            digest_of(ADD.as_bytes()),
            ADD.len()
        )
    );

    // A refusal is one plain sentence on standard error, and the exit says it failed.
    std::fs::write(
        &declaration,
        format!("{PREFIXES}<urn:x> a rt:App ; rt:name \"x\" .\n"),
    )
    .unwrap();
    let (ok, text, said) = run(&["check", s(&declaration)]);
    assert!(!ok);
    assert_eq!(text, "");
    assert_plain(&said);
    assert_eq!(said, "ikigai-runtime: at <urn:x>: rt:artifact is missing\n");
}

#[test]
fn serve_answers_on_its_socket_and_applies_a_changed_file() {
    let dir = scratch("serve");
    for (name, text) in [("add.wat", ADD), ("mul.wat", MUL)] {
        std::fs::write(dir.join(name), text).unwrap();
        let (ok, _, said) = run(&["add", s(&dir.join(name)), "--store", s(&dir.join("store"))]);
        assert!(ok, "{said}");
    }
    let declaration = dir.join("apps.ttl");
    std::fs::write(&declaration, format!("{PREFIXES}{}", app("math", ADD, ""))).unwrap();
    let mut serving = Serving::start(&dir, &declaration);
    assert_eq!(serving.issue(add_request("math", "math")), b"42");
    // The socket's kernel renders contracts: an app's, and the catalog, can be read over it,
    // which is what lets the `ikigai` command call an app by its named arguments.
    let contract = serving.issue(Request::new(
        Verb::Meta,
        Iri::parse("urn:runtime:app:math:math:add").unwrap(),
    ));
    let contract = String::from_utf8(contract).unwrap();
    assert!(
        contract.contains("\"a\"") && contract.contains("\"b\""),
        "{contract}"
    );
    let catalog = String::from_utf8(serving.issue(Request::new(
        Verb::Source,
        Iri::parse("urn:kernel:catalog").unwrap(),
    )))
    .unwrap();
    assert!(catalog.contains("math-math-add"), "{catalog}");

    std::fs::write(&declaration, format!("{PREFIXES}{}", app("math", MUL, ""))).unwrap();
    let line = serving.wait_for("reloaded ");
    assert!(line.contains("app math: now runs"), "{line}");
    assert_eq!(serving.issue(add_request("math", "math")), b"80");

    // A save that empties the file and is slow to write it, past several looks.
    std::fs::write(&declaration, "").unwrap();
    let line = serving.wait_for(&format!("{} is empty", declaration.display()));
    assert!(line.contains("the running apps are as they were"), "{line}");
    assert_eq!(serving.issue(add_request("math", "math")), b"80");

    std::fs::write(&declaration, "not turtle at all").unwrap();
    let line = serving.wait_for(&format!("{} was not applied", declaration.display()));
    assert!(line.contains("the running apps are as they were"), "{line}");
    assert_eq!(serving.issue(add_request("math", "math")), b"80");
}

/// The README's example, run as written: the `apps.ttl` block under its marker, the grants file
/// and the commands.
#[cfg(feature = "jail-fixtures")]
#[test]
fn the_readme_example_runs_comp_calc_end_to_end() {
    const CALC: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/comp_calc.wasm"));
    let readme =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md")).unwrap();
    let after = readme
        .split("<!-- serve-example: apps.ttl -->\n```turtle\n")
        .nth(1)
        .expect("the README's example");
    let turtle = &after[..after.find("```").unwrap()];
    assert!(
        readme.contains(r#"echo '{"calc": ["urn:cap:clock:wall"]}' > config/runtime-grants.json"#)
    );

    let dir = scratch("readme");
    std::fs::write(dir.join("comp_calc.wasm"), CALC).unwrap();
    let (ok, digest, said) = run(&[
        "add",
        s(&dir.join("comp_calc.wasm")),
        "--store",
        s(&dir.join("store")),
    ]);
    assert!(ok, "{said}");
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(
        dir.join("config/runtime-grants.json"),
        r#"{"calc": ["urn:cap:clock:wall"]}"#,
    )
    .unwrap();
    let declaration = dir.join("apps.ttl");
    std::fs::write(&declaration, turtle.replace("${DIGEST}", digest.trim())).unwrap();

    let (ok, text, said) = run(&[
        "check",
        s(&declaration),
        "--store",
        s(&dir.join("store")),
        "--config-home",
        s(&dir.join("config")),
    ]);
    assert!(ok, "{said}");
    assert!(
        text.starts_with("The declaration is valid and can be served."),
        "{text}"
    );
    assert!(
        text.contains("  Holds before any caller: nothing\n"),
        "{text}"
    );
    assert!(
        text.contains("  Held but not usable on this host: urn:cap:clock:wall (the endpoint world has no WASI"),
        "{text}"
    );
    assert!(
        text.contains("  Asked for but not granted, so not held: urn:cap:net:example.com\n"),
        "{text}"
    );
    assert!(
        text.contains("  Import bound: acme:calc/lookup.find to Source urn:geo:find\n"),
        "{text}"
    );

    let serving = Serving::start(&dir, &declaration);
    assert_eq!(serving.issue(add_request("calc", "calc")), b"42");
}

#[test]
fn text_from_the_files_cannot_forge_a_line_of_check() {
    let dir = scratch("forge");
    std::fs::write(dir.join("add.wat"), ADD).unwrap();
    let (ok, _, said) = run(&[
        "add",
        s(&dir.join("add.wat")),
        "--store",
        s(&dir.join("store")),
    ]);
    assert!(ok, "{said}");
    std::fs::create_dir_all(dir.join("config")).unwrap();
    let declaration = dir.join("apps.ttl");
    // A newline and a terminal escape in a ceiling.
    std::fs::write(
        &declaration,
        format!(
            "{PREFIXES}{}",
            app(
                "math",
                ADD,
                " ; rt:ceiling \"urn:cap:x\\nHolds before any caller: urn:cap:fs:read:/\\u001b[2J\""
            )
        ),
    )
    .unwrap();
    let check = |config: &str| {
        run(&[
            "check",
            s(&declaration),
            "--store",
            s(&dir.join("store")),
            "--config-home",
            s(&dir.join(config)),
        ])
    };
    let (ok, out, said) = check("config");
    assert!(!ok);
    assert_eq!(out, "");
    assert_plain(&said);
    assert_eq!(said.lines().count(), 1, "{said}");
    assert!(
        said.contains("urn:cap:x\\u{000a}Holds before any caller: urn:cap:fs:read:/\\u{001b}[2J"),
        "{said}"
    );

    // The grants file's words are escaped too.
    std::fs::write(&declaration, format!("{PREFIXES}{}", app("math", ADD, ""))).unwrap();
    std::fs::write(
        dir.join("config/runtime-grants.json"),
        b"{\"math\": [\"urn:cap:y\\nHolds before any caller: urn:cap:fs:read:/\"]}",
    )
    .unwrap();
    let (ok, out, said) = check("config");
    assert!(!ok);
    assert_eq!(out, "");
    assert_plain(&said);
    assert_eq!(said.lines().count(), 1, "{said}");
    assert!(said.contains("urn:cap:y\\u{000a}Holds"), "{said}");

    // `check` and `list` make no folder.
    let missing = dir.join("no-store");
    let (_, _, _) = run(&["list", s(&declaration), "--store", s(&missing)]);
    let (_, _, _) = run(&[
        "check",
        s(&declaration),
        "--store",
        s(&missing),
        "--config-home",
        s(&dir.join("none")),
    ]);
    assert!(!missing.exists());
    assert!(!dir.join("none").exists());
}

#[test]
fn check_says_a_grant_this_host_cannot_serve_is_not_usable() {
    let dir = scratch("unusable");
    std::fs::write(dir.join("add.wat"), ADD).unwrap();
    let (ok, _, said) = run(&[
        "add",
        s(&dir.join("add.wat")),
        "--store",
        s(&dir.join("store")),
    ]);
    assert!(ok, "{said}");
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(
        dir.join("config/runtime-grants.json"),
        r#"{"math": ["urn:cap:fs:read:/tmp", "urn:cap:env:HOME", "urn:cap:net:example.com", "urn:cap:net:10.0.0.5:443", "urn:cap:clock:wall", "urn:cap:random:secure"]}"#,
    )
    .unwrap();
    let declaration = dir.join("apps.ttl");
    std::fs::write(
        &declaration,
        format!(
            "{PREFIXES}{}",
            app(
                "math",
                ADD,
                " ; rt:ceiling \"urn:cap:fs:read:/tmp\", \"urn:cap:env:HOME\", \"urn:cap:net:example.com\", \"urn:cap:net:10.0.0.5:443\", \"urn:cap:random:secure\", \"urn:cap:clock:wall\""
            )
        ),
    )
    .unwrap();
    let (ok, out, said) = run(&[
        "check",
        s(&declaration),
        "--store",
        s(&dir.join("store")),
        "--config-home",
        s(&dir.join("config")),
    ]);
    assert!(ok, "{said}");
    assert_plain(&out);
    assert!(
        out.contains("  Holds before any caller: nothing\n"),
        "{out}"
    );
    let unusable = out
        .lines()
        .find(|l| l.starts_with("  Held but not usable on this host: "))
        .unwrap_or_else(|| panic!("{out}"));
    for scope in [
        "urn:cap:fs:read:/tmp (this host has no jail root",
        "urn:cap:env:HOME (this host has no environment values",
        "urn:cap:net:example.com (the endpoint world has no WASI",
        "urn:cap:net:10.0.0.5:443 (the endpoint world has no WASI",
        "urn:cap:clock:wall (the endpoint world has no WASI, so a clock or random grant opens nothing",
        "urn:cap:random:secure (the endpoint world has no WASI, so a clock or random grant opens nothing",
    ] {
        assert!(unusable.contains(scope), "{unusable}");
    }

    // In the app world the clock, the random bytes and a socket to an IP address are usable; a
    // host name is not, since this host mounts no HTTP module.
    let text = std::fs::read_to_string(&declaration).unwrap();
    std::fs::write(
        &declaration,
        text.replace("wall\" .\n", "wall\" ; rt:world rt:AppWorld .\n"),
    )
    .unwrap();
    let (ok, out, said) = run(&[
        "check",
        s(&declaration),
        "--store",
        s(&dir.join("store")),
        "--config-home",
        s(&dir.join("config")),
    ]);
    assert!(ok, "{said}");
    assert!(
        out.contains(
            "  Holds before any caller: urn:cap:clock:wall, urn:cap:net:10.0.0.5:443, urn:cap:random:secure\n"
        ),
        "{out}"
    );
    let unusable = out
        .lines()
        .find(|l| l.starts_with("  Held but not usable on this host: "))
        .unwrap_or_else(|| panic!("{out}"));
    assert!(
        unusable.contains(
            "urn:cap:net:example.com (a host name is reached over HTTP, sent to the kernel as urn:http:*, and this host mounts no HTTP module, so every call answers \"no endpoint resolved for urn:http:get\""
        ),
        "{unusable}"
    );
    assert!(!unusable.contains("10.0.0.5"), "{unusable}");
    assert!(!unusable.contains("clock"), "{unusable}");
    remove(&dir);
}
