//! The artifact store and app replace (ledger #5315): hermetic, WAT components only.

use std::sync::Arc;
use std::time::Instant;

use futures::StreamExt as _;
use ikigai_core::{ArgRef, Fallback, Iri, Kernel, Request, Scope, Space, Verb};
use ikigai_runtime::{Artifact, ArtifactDigest, Capability, Error, Limits};
use ikigai_runtime_wasmtime::component::{AppConfig, ComponentEngine, ImportBindings, World};
use ikigai_runtime_wasmtime::{
    AppSlot, ArtifactKind, ArtifactSpace, ArtifactStore, CompiledCache, Condition, ReplaceStep,
    ARTIFACT_READ, ARTIFACT_WRITE, CONTENT_ARG,
};

/// `acme:v/v`: `version() -> u32` answering `n`.
fn versioned(n: u32) -> Vec<u8> {
    format!(
        r#"(component
    (core module $m (func (export "version") (result i32) i32.const {n}))
    (core instance $i (instantiate $m))
    (func $version (result u32) (canon lift (core func $i "version")))
    (instance $v (export "version" (func $version)))
    (export "acme:v/v" (instance $v))
)"#
    )
    .into_bytes()
}

/// Imports an interface nothing binds: refused at the bind step.
const UNBOUND: &str = r#"(component
    (import "acme:missing/thing" (instance $t (export "go" (func (result u32)))))
    (core module $m (func (export "version") (result i32) i32.const 9))
    (core instance $i (instantiate $m))
    (func $version (result u32) (canon lift (core func $i "version")))
    (instance $v (export "version" (func $version)))
    (export "acme:v/v" (instance $v))
)"#;

/// Two exports projecting to one name: refused at the project step.
const CLASH: &str = r#"(component
    (core module $m (func (export "f") (result i32) i32.const 1))
    (core instance $i (instantiate $m))
    (func $f (result u32) (canon lift (core func $i "f")))
    (instance $a (export "version" (func $f)))
    (export "acme:v/v" (instance $a))
    (export "acme:v/v@1.0.0" (instance $a))
)"#;

fn engine() -> ComponentEngine {
    ComponentEngine::new(Limits::fuel(u64::MAX)).expect("a bounded ceiling")
}

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ikigai-artifacts-{name}-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn store(name: &str) -> Arc<ArtifactStore> {
    Arc::new(ArtifactStore::new(tmp(name)))
}

fn put(store: &ArtifactStore, bytes: &[u8]) -> ArtifactDigest {
    let digest = ArtifactDigest::of(bytes);
    store.put(&digest, bytes).expect("stored");
    digest
}

fn iri(s: &str) -> Iri {
    Iri::parse(s).unwrap()
}

fn atom(digest: &ArtifactDigest) -> Iri {
    iri(&format!("urn:runtime:artifact:{digest}"))
}

fn version_request() -> Request {
    Request::new(Verb::Source, iri("urn:runtime:app:web:v:version"))
}

fn store_kernel(store: Arc<ArtifactStore>) -> Kernel {
    Kernel::new(Arc::new(ArtifactSpace::new(store)))
}

fn sink(digest: &ArtifactDigest, bytes: &[u8]) -> Request {
    Request::new(Verb::Sink, atom(digest)).with_arg(CONTENT_ARG, ArgRef::Inline(bytes.to_vec()))
}

/// The host's own capability on the store: its two scopes, NAMED (root is not enough).
fn host() -> Capability {
    Capability::scoped([ARTIFACT_READ, ARTIFACT_WRITE])
}

fn sentence(e: &Error) -> String {
    e.to_string()
}

#[tokio::test]
async fn a_sink_whose_bytes_do_not_hash_to_the_name_is_invalid_argument() {
    let kernel = store_kernel(store("mismatch"));
    let claimed = ArtifactDigest::of(&versioned(1));
    let err = kernel
        .issue(sink(&claimed, &versioned(2)), &host())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidArgument { .. }), "{err:?}");
    assert!(
        sentence(&err).contains("the bytes hash to blake3:")
            && sentence(&err).contains("not the name"),
        "{err}"
    );
}

#[tokio::test]
async fn a_sink_of_bytes_already_held_changes_nothing_and_the_atom_reads_back() {
    let store = store("idempotent");
    let bytes = versioned(1);
    let digest = ArtifactDigest::of(&bytes);
    assert!(store.put(&digest, &bytes).unwrap());
    let path = std::fs::read_dir(store.dir())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    assert!(!store.put(&digest, &bytes).unwrap(), "already held");
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        before
    );
    let kernel = store_kernel(Arc::clone(&store));
    let read = kernel
        .issue(Request::new(Verb::Source, atom(&digest)), &host())
        .await
        .unwrap();
    assert_eq!(read.bytes, bytes);
    let exists = kernel
        .issue(Request::new(Verb::Exists, atom(&digest)), &host())
        .await
        .unwrap();
    assert_eq!(exists.bytes, b"true");
    let listed = kernel
        .issue(
            Request::new(Verb::Source, iri("urn:runtime:artifact")),
            &host(),
        )
        .await
        .unwrap();
    let listed = String::from_utf8(listed.bytes.to_vec()).unwrap();
    assert!(
        listed.contains(digest.as_str()) && listed.contains("\"component\""),
        "{listed}"
    );
    // No temporary file is left behind.
    assert_eq!(std::fs::read_dir(store.dir()).unwrap().count(), 1);
}

#[tokio::test]
async fn an_artifact_over_the_size_limit_is_refused_before_it_is_stored() {
    let store = Arc::new(ArtifactStore::new(tmp("limit")).with_max_bytes(64));
    let bytes = versioned(1);
    assert!(bytes.len() > 64);
    let digest = ArtifactDigest::of(&bytes);
    let err = store_kernel(Arc::clone(&store))
        .issue(sink(&digest, &bytes), &host())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidArgument { .. }));
    assert!(
        sentence(&err).contains("over this store's limit of 64 bytes"),
        "{err}"
    );
    assert!(!store.exists(&digest));
}

#[tokio::test]
async fn a_malformed_digest_is_refused_in_words() {
    let err = store_kernel(store("malformed"))
        .issue(
            Request::new(Verb::Source, iri("urn:runtime:artifact:blake3:ABC")),
            &host(),
        )
        .await
        .unwrap_err();
    assert!(sentence(&err).contains("64 lowercase hex digits"), "{err}");
}

#[tokio::test]
async fn each_verb_needs_its_own_capability() {
    let store = store("caps");
    let digest = put(&store, &versioned(1));
    let kernel = store_kernel(Arc::clone(&store));
    let read = Capability::scoped([ARTIFACT_READ]);
    let write = Capability::scoped([ARTIFACT_WRITE]);
    // Reading under the write scope alone is denied, and the sentence names the scope. (Meta is
    // answered by the kernel from the endpoint's declared contract.)
    for verb in [Verb::Source, Verb::Exists] {
        let err = kernel
            .issue(Request::new(verb, atom(&digest)), &write)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "{verb:?}: {err:?}");
        assert!(sentence(&err).contains(ARTIFACT_READ), "{err}");
        kernel
            .issue(Request::new(verb, atom(&digest)), &read)
            .await
            .unwrap();
    }
    let other = versioned(2);
    let err = kernel
        .issue(sink(&ArtifactDigest::of(&other), &other), &read)
        .await
        .unwrap_err();
    assert!(sentence(&err).contains(ARTIFACT_WRITE), "{err}");
    let err = kernel
        .issue(Request::new(Verb::Delete, atom(&digest)), &read)
        .await
        .unwrap_err();
    assert!(sentence(&err).contains(ARTIFACT_WRITE), "{err}");
    kernel
        .issue(Request::new(Verb::Delete, atom(&digest)), &write)
        .await
        .unwrap();
    assert!(!store.exists(&digest));
}

#[tokio::test]
async fn a_restart_finds_the_stored_artifacts_and_a_damaged_one_is_refused_by_its_hash() {
    let dir = tmp("restart");
    let (good, bad) = {
        let store = ArtifactStore::new(&dir);
        (put(&store, &versioned(1)), put(&store, &versioned(2)))
    };
    let store = ArtifactStore::new(&dir);
    assert_eq!(store.list().unwrap().len(), 2);
    assert_eq!(store.get(&good).unwrap().bytes(), versioned(1));
    let path = dir.join(bad.as_str().replace(':', "-"));
    let mut bytes = std::fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&path, bytes).unwrap();
    let err = store.get(&bad).unwrap_err();
    assert!(
        sentence(&err).contains("is damaged: its bytes no longer hash to its name"),
        "{err}"
    );
}

#[tokio::test]
async fn a_compiled_form_stored_as_an_artifact_is_refused() {
    let engine = engine();
    let cwasm = engine
        .compile(&Artifact::from_bytes(versioned(1)))
        .unwrap()
        .serialize()
        .unwrap();
    let digest = ArtifactDigest::of(&cwasm);
    let err = store("cwasm").put(&digest, &cwasm).unwrap_err();
    assert!(matches!(err, Error::InvalidArgument { .. }));
    assert!(sentence(&err).contains("native code"), "{err}");
    // And mounting those bytes as an artifact compiles them as WebAssembly, which they are not.
    let err = engine
        .mount(
            &Artifact::from_bytes(cwasm),
            AppConfig::new("web", World::Endpoint),
        )
        .await
        .err()
        .expect("refused");
    assert!(matches!(err, Error::InvalidArgument { .. }), "{err:?}");
}

#[tokio::test]
async fn a_delete_of_an_artifact_a_mounted_app_uses_is_conflict_naming_the_app() {
    let store = store("conflict");
    let digest = put(&store, &versioned(1));
    let slot = AppSlot::mount(
        engine(),
        Arc::clone(&store),
        &digest,
        AppConfig::new("web", World::Endpoint),
    )
    .await
    .unwrap();
    let err = store_kernel(Arc::clone(&store))
        .issue(Request::new(Verb::Delete, atom(&digest)), &host())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Conflict(_)), "{err:?}");
    assert!(
        sentence(&err).contains("in use by the mounted app `web`"),
        "{err}"
    );
    // Once the app moves on, the old one can go.
    let next = put(&store, &versioned(2));
    slot.replace(&next).await.unwrap();
    store.delete(&digest).unwrap();
}

async fn slot_kernel(
    store: &Arc<ArtifactStore>,
    engine: ComponentEngine,
) -> (Arc<AppSlot>, Kernel) {
    let first = put(store, &versioned(1));
    let slot = Arc::new(
        AppSlot::mount(
            engine,
            Arc::clone(store),
            &first,
            AppConfig::new("web", World::Endpoint),
        )
        .await
        .unwrap(),
    );
    let root = Fallback::new(vec![Arc::clone(&slot) as Arc<dyn Space>]);
    (slot, Kernel::new(Arc::new(root)))
}

const FIND: &str = r#"(component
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

async fn finder_and_slot(store: &Arc<ArtifactStore>, first: &[u8]) -> (Arc<AppSlot>, Kernel) {
    let engine = engine();
    let target = put(store, first);
    let slot = Arc::new(
        AppSlot::mount(
            engine.clone(),
            Arc::clone(store),
            &target,
            AppConfig::new("web", World::Endpoint),
        )
        .await
        .unwrap(),
    );
    let bindings = ImportBindings::new()
        .bind(
            "acme:geo/lookup.find",
            Verb::Source,
            "urn:runtime:app:web:v:nine",
        )
        .unwrap();
    let caller = engine
        .mount(
            &Artifact::from_bytes(FIND.as_bytes().to_vec()),
            AppConfig::new("geo", World::Endpoint)
                .ceiling(Capability::root())
                .bindings(bindings),
        )
        .await
        .unwrap();
    let root = Fallback::new(vec![Arc::clone(&slot) as Arc<dyn Space>, Arc::new(caller)]);
    (slot, Kernel::new(Arc::new(root)))
}

async fn find_answer(kernel: &Kernel) -> Vec<u8> {
    kernel
        .issue(
            Request::new(Verb::Source, iri("urn:runtime:app:geo:app:where")),
            &Capability::root(),
        )
        .await
        .unwrap()
        .bytes
        .to_vec()
}

#[tokio::test]
async fn replacement_adding_export_invalidates_cached_missing_answer() {
    let store = store("add-export");
    let (slot, kernel) = finder_and_slot(&store, &exporting("seven", 7)).await;
    assert_eq!(find_answer(&kernel).await, b"99");
    assert_eq!(find_answer(&kernel).await, b"99");
    slot.replace_and_cut(&put(&store, &exporting("nine", 9)), &kernel)
        .await
        .unwrap();
    assert_eq!(find_answer(&kernel).await, b"9");
}

#[tokio::test]
async fn replacement_removing_export_invalidates_cached_answer() {
    let store = store("remove-export");
    let (slot, kernel) = finder_and_slot(&store, &exporting("nine", 9)).await;
    assert_eq!(find_answer(&kernel).await, b"9");
    assert_eq!(find_answer(&kernel).await, b"9");
    slot.replace_and_cut(&put(&store, &exporting("seven", 7)), &kernel)
        .await
        .unwrap();
    assert_eq!(find_answer(&kernel).await, b"99");
}

#[tokio::test]
async fn a_replace_moves_the_name_and_cuts_the_old_answers() {
    let store = store("replace");
    let (slot, kernel) = slot_kernel(&store, engine()).await;
    let root = Capability::root();
    assert_eq!(
        kernel.issue(version_request(), &root).await.unwrap().bytes,
        b"1"
    );
    let next = put(&store, &versioned(2));
    slot.replace_and_cut(&next, &kernel).await.unwrap();
    assert_eq!(slot.digest(), next);
    assert_eq!(
        kernel.issue(version_request(), &root).await.unwrap().bytes,
        b"2"
    );
}

#[tokio::test]
async fn a_replace_that_fails_leaves_the_old_app_answering_and_names_the_step() {
    let store = store("fails");
    let (slot, kernel) = slot_kernel(&store, engine()).await;
    let root = Capability::root();
    let cases: [(&[u8], ReplaceStep, &str); 3] = [
        (
            b"(component (core module $m (func (export \"x\") (result i32))))",
            ReplaceStep::Compile,
            "the compile step failed",
        ),
        (
            UNBOUND.as_bytes(),
            ReplaceStep::Bind,
            "the bind an import step failed",
        ),
        (
            CLASH.as_bytes(),
            ReplaceStep::Project,
            "the project step failed",
        ),
    ];
    for (bytes, step, words) in cases {
        let digest = put(&store, bytes);
        let err = slot.replace_and_cut(&digest, &kernel).await.unwrap_err();
        assert_eq!(err.step, step, "{err}");
        let text = err.to_string();
        assert!(
            text.contains(words) && text.contains("it still runs"),
            "{text}"
        );
        assert_eq!(
            kernel.issue(version_request(), &root).await.unwrap().bytes,
            b"1"
        );
    }
    // A digest the store does not hold fails at load.
    let err = slot
        .replace(&ArtifactDigest::of(b"absent"))
        .await
        .unwrap_err();
    assert_eq!(err.step, ReplaceStep::Load);
    assert!(err.to_string().contains("the load step failed"), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replace_under_load_answers_old_or_new_never_an_error() {
    let store = store("load");
    let (slot, kernel) = slot_kernel(&store, engine()).await;
    let kernel = Arc::new(kernel);
    let mut callers = Vec::new();
    for _ in 0..8 {
        let kernel = Arc::clone(&kernel);
        callers.push(tokio::spawn(async move {
            let mut seen = Vec::new();
            for _ in 0..200 {
                let answer = kernel
                    .issue(version_request(), &Capability::root())
                    .await
                    .expect("never an error");
                seen.push(answer.bytes.to_vec());
            }
            seen
        }));
    }
    for n in 2..=6 {
        let next = put(&store, &versioned(n));
        slot.replace_and_cut(&next, &kernel).await.unwrap();
        tokio::task::yield_now().await;
    }
    for caller in callers {
        for answer in caller.await.unwrap() {
            let text = String::from_utf8(answer).unwrap();
            let n: u32 = text
                .parse()
                .unwrap_or_else(|_| panic!("a mixture: {text:?}"));
            assert!((1..=6).contains(&n), "{n}");
        }
    }
    assert_eq!(
        kernel
            .issue(version_request(), &Capability::root())
            .await
            .unwrap()
            .bytes,
        b"6"
    );
}

/// Measured: the time to replace an app, cold and with the compiled form cached on disk.
/// Printed with `--nocapture`; the PR body records one run.
#[tokio::test]
async fn measure_the_time_to_replace_an_app() {
    let store = store("measure");
    let cache = CompiledCache::new(tmp("measure-cache"));
    let (slot, _) = slot_kernel(&store, engine().with_compiled_cache(cache.clone())).await;
    let next = put(&store, &versioned(2));
    let cold = slot.replace(&next).await.unwrap().prepared_in;
    drop(slot);
    // A fresh engine on the same disk cache: what a restarted host replacing to a known digest
    // does.
    let (slot, _) = slot_kernel(&store, engine().with_compiled_cache(cache)).await;
    let cached = slot.replace(&next).await.unwrap().prepared_in;
    println!("replace: cold {cold:?}, compiled form cached {cached:?}");
}

/// `acme:v/v` exporting one function `name() -> u32` answering `n`.
fn exporting(name: &str, n: u32) -> Vec<u8> {
    format!(
        r#"(component
    (core module $m (func (export "f") (result i32) i32.const {n}))
    (core instance $i (instantiate $m))
    (func $f (result u32) (canon lift (core func $i "f")))
    (instance $v (export "{name}" (func $f)))
    (export "acme:v/v" (instance $v))
)"#
    )
    .into_bytes()
}

async fn text_of(kernel: &Kernel, request: Request, capability: &Capability) -> String {
    String::from_utf8(
        kernel
            .issue(request, capability)
            .await
            .unwrap()
            .bytes
            .to_vec(),
    )
    .unwrap()
}

#[tokio::test]
async fn the_store_declares_each_verb_its_inputs_outputs_and_scope() {
    let store = store("contract");
    let space = ArtifactSpace::new(Arc::clone(&store));
    let entries: Vec<String> = space
        .entries()
        .unwrap()
        .into_iter()
        .map(|e| e.pattern)
        .collect();
    assert!(
        entries.contains(&"urn:runtime:artifact".to_string())
            && entries.contains(&"urn:runtime:artifact:{digest}".to_string()),
        "{entries:?}"
    );
    let digest = put(&store, &versioned(1));
    let resolved =
        |target: Iri| match space.resolve(&Request::new(Verb::Source, target), &Scope::empty()) {
            ikigai_core::Resolution::Hit(hit) => hit,
            ikigai_core::Resolution::Miss => panic!("a miss"),
        };
    let atom_hit = resolved(atom(&digest));
    assert_eq!(atom_hit.bindings.get("digest"), Some(digest.as_str()));
    let atom = atom_hit.endpoint.describe();
    atom.validate().unwrap();
    assert!(!atom.title.is_empty() && !atom.summary.is_empty());
    for (verb, scope) in [
        (Verb::Source, ARTIFACT_READ),
        (Verb::Exists, ARTIFACT_READ),
        (Verb::Sink, ARTIFACT_WRITE),
        (Verb::Delete, ARTIFACT_WRITE),
    ] {
        assert_eq!(atom.required_scopes(verb), [scope], "{verb:?}");
        let spec = atom
            .action_specs()
            .into_iter()
            .find(|a| a.verb == verb)
            .unwrap();
        assert!(
            !spec.summary.is_empty() && !spec.outputs.is_empty(),
            "{verb:?}"
        );
        let digest_in = spec.inputs.iter().find(|i| i.name == "digest").unwrap();
        assert_eq!(digest_in.source, ikigai_core::InputSource::Binding);
        assert!(digest_in.summary.contains("64 lowercase hex digits"));
    }
    let sink = atom
        .action_specs()
        .into_iter()
        .find(|a| a.verb == Verb::Sink)
        .unwrap();
    assert!(sink
        .inputs
        .iter()
        .any(|i| i.name == CONTENT_ARG && i.reads_body));
    let list = resolved(iri("urn:runtime:artifact")).endpoint.describe();
    list.validate().unwrap();
    assert_eq!(list.required_scopes(Verb::Source), [ARTIFACT_READ]);
    assert_eq!(list.outputs_for_source(), ["application/json"]);

    // The kernel's list of actions names the store's, for a caller holding its scopes.
    let kernel = store_kernel(Arc::clone(&store));
    let actions = text_of(
        &kernel,
        Request::new(Verb::Source, iri("urn:kernel:actions")),
        &host(),
    )
    .await;
    assert!(
        actions.contains("urn:runtime:artifact:{digest}")
            && actions.contains("urn:runtime:artifact"),
        "{actions}"
    );
}

trait SourceOutputs {
    fn outputs_for_source(&self) -> Vec<String>;
}

impl SourceOutputs for ikigai_core::Description {
    fn outputs_for_source(&self) -> Vec<String> {
        self.action_specs()
            .into_iter()
            .find(|a| a.verb == Verb::Source)
            .map(|a| a.outputs)
            .unwrap_or_default()
    }
}

#[tokio::test]
async fn a_sink_takes_its_bytes_in_content() {
    let store = store("content");
    let bytes = versioned(3);
    let digest = ArtifactDigest::of(&bytes);
    store_kernel(Arc::clone(&store))
        .issue(
            Request::new(Verb::Sink, atom(&digest))
                .with_arg("content", ArgRef::Inline(bytes.clone())),
            &host(),
        )
        .await
        .unwrap();
    assert_eq!(store.get(&digest).unwrap().bytes(), bytes);
}

#[tokio::test]
async fn a_root_capability_is_not_enough_to_reach_the_store() {
    let store = store("root");
    let digest = put(&store, &versioned(1));
    let err = store_kernel(store)
        .issue(
            Request::new(Verb::Source, atom(&digest)),
            &Capability::root(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Denied(_)), "{err:?}");
    assert!(
        sentence(&err).contains("a root capability is not enough"),
        "{err}"
    );
}

/// A host composition at `urn:host:artifact` that reads the artifact under its caller's
/// capability: what an app with a root ceiling, called by root, could otherwise go through.
struct Composition(Iri);

#[async_trait::async_trait]
impl ikigai_core::Endpoint for Composition {
    async fn invoke(
        &self,
        inv: &ikigai_core::Invocation<'_>,
    ) -> ikigai_core::Result<ikigai_core::Representation> {
        inv.issue(Request::new(Verb::Source, self.0.clone())).await
    }
}

#[tokio::test]
async fn a_composition_under_root_cannot_reach_the_store() {
    let store = store("composition");
    let digest = put(&store, &versioned(1));
    let host_space = ikigai_core::EndpointSpace::new().bind(
        ikigai_core::Exact::new("urn:host:artifact"),
        Composition(atom(&digest)),
    );
    let kernel = Kernel::new(Arc::new(Fallback::new(vec![
        Arc::new(host_space) as Arc<dyn Space>,
        Arc::new(ArtifactSpace::new(store)) as Arc<dyn Space>,
    ])));
    let err = kernel
        .issue(
            Request::new(Verb::Source, iri("urn:host:artifact")),
            &Capability::root(),
        )
        .await
        .unwrap_err();
    assert!(
        sentence(&err).contains("a root capability is not enough"),
        "{err}"
    );
    // The host, naming the scope, reads through it.
    assert_eq!(
        kernel
            .issue(
                Request::new(Verb::Source, iri("urn:host:artifact")),
                &host()
            )
            .await
            .unwrap()
            .bytes,
        versioned(1)
    );
}

#[tokio::test]
async fn a_damaged_artifact_is_repaired_by_adding_it_again() {
    let store = store("repair");
    let bytes = versioned(1);
    let digest = put(&store, &bytes);
    let path = store.dir().join(digest.as_str().replace(':', "-"));
    std::fs::write(&path, b"(module)").unwrap();
    assert!(store.get(&digest).is_err());
    assert!(
        store.put(&digest, &bytes).unwrap(),
        "the damaged file is replaced"
    );
    assert_eq!(store.get(&digest).unwrap().bytes(), bytes);
    assert!(!store.put(&digest, &bytes).unwrap(), "and now it is held");
}

#[tokio::test]
async fn one_damaged_or_vanished_artifact_does_not_break_the_list() {
    let store = store("list");
    let good = put(&store, &versioned(1));
    let bad = put(&store, &versioned(2));
    assert_eq!(store.list().unwrap().len(), 2);
    std::fs::write(
        store.dir().join(bad.as_str().replace(':', "-")),
        b"(module)",
    )
    .unwrap();
    // A name that resolves to nothing: what a Delete during the list leaves.
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        store.dir().join("nowhere"),
        store
            .dir()
            .join(ArtifactDigest::of(b"gone").as_str().replace(':', "-")),
    )
    .unwrap();
    let listed = store.list().unwrap();
    assert_eq!(listed.len(), 2, "{listed:?}");
    let by = |d: &ArtifactDigest| listed.iter().find(|h| &h.digest == d).unwrap().clone();
    assert_eq!(
        by(&good).condition,
        Condition::Sound(ArtifactKind::Component)
    );
    assert_eq!(by(&bad).condition, Condition::Damaged);
    let json = text_of(
        &store_kernel(Arc::clone(&store)),
        Request::new(Verb::Source, iri("urn:runtime:artifact")),
        &host(),
    )
    .await;
    assert!(
        json.contains(bad.as_str()) && json.contains("no longer hash to its name"),
        "{json}"
    );
}

#[tokio::test]
async fn wat_after_a_comment_is_a_source_artifact_and_stale_temporaries_are_removed() {
    assert_eq!(
        ArtifactKind::of(b";; the app\n(; a (; nested ;) note ;)\n  (component)"),
        Ok(ArtifactKind::Component)
    );
    assert_eq!(
        ArtifactKind::of(b";; a module\n(module)"),
        Ok(ArtifactKind::CoreModule)
    );
    assert!(ArtifactKind::of(b"(; never closed (component)").is_err());
    let dir = tmp("temporaries");
    {
        put(&ArtifactStore::new(&dir), &versioned(1));
    }
    let crashed = dir.join(format!(
        ".{}.4242.0.tmp",
        ArtifactDigest::of(b"x").as_str().replace(':', "-")
    ));
    std::fs::write(&crashed, b"half").unwrap();
    let other = dir.join("notes.tmp");
    std::fs::write(&other, b"not the store's").unwrap();
    let store = ArtifactStore::new(&dir);
    assert!(!crashed.exists(), "a crash's temporary file is removed");
    assert!(other.exists(), "a file that is not the store's is left");
    assert_eq!(store.list().unwrap().len(), 1);
}

/// A body read in 16-byte chunks, counting the chunks read.
struct Streamed(Arc<std::sync::atomic::AtomicUsize>);

#[async_trait::async_trait]
impl ikigai_core::Endpoint for Streamed {
    async fn invoke(
        &self,
        _inv: &ikigai_core::Invocation<'_>,
    ) -> ikigai_core::Result<ikigai_core::Representation> {
        unreachable!("read as a body")
    }

    async fn invoke_body(
        &self,
        _inv: &ikigai_core::Invocation<'_>,
    ) -> ikigai_core::Result<ikigai_core::Representation<ikigai_core::Body>> {
        let read = Arc::clone(&self.0);
        let chunks = futures::stream::iter(0..1_000_000).map(move |_| {
            read.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(ikigai_core::Bytes::from_static(&[b' '; 16]))
        });
        Ok(ikigai_core::Representation::from_body(
            ikigai_core::ReprType::new("application/wasm"),
            ikigai_core::Body::once(chunks),
        ))
    }
}

#[tokio::test]
async fn a_body_that_is_not_inline_is_read_only_up_to_the_limit() {
    let store = Arc::new(ArtifactStore::new(tmp("streamed")).with_max_bytes(64));
    let read = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let kernel = Kernel::new(Arc::new(Fallback::new(vec![
        Arc::new(ikigai_core::EndpointSpace::new().bind(
            ikigai_core::Exact::new("urn:host:upload"),
            Streamed(Arc::clone(&read)),
        )) as Arc<dyn Space>,
        Arc::new(ArtifactSpace::new(Arc::clone(&store))) as Arc<dyn Space>,
    ])));
    let digest = ArtifactDigest::of(b"anything");
    let err = kernel
        .issue(
            Request::new(Verb::Sink, atom(&digest))
                .with_arg(CONTENT_ARG, ArgRef::Reference(iri("urn:host:upload"))),
            &host(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidArgument { .. }), "{err:?}");
    assert!(
        sentence(&err).contains("over this store's limit of 64 bytes; reading stopped there"),
        "{err}"
    );
    let chunks = read.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        chunks <= 6,
        "read {chunks} chunks of 16 bytes for a 64-byte limit"
    );
}

/// The Delete lands while the mount compiles a component big enough to take a while: before
/// the rework the mark came after the compile, and both succeeded.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delete_cannot_remove_an_artifact_while_an_app_is_mounted_from_it() {
    for attempt in 0..8 {
        let store = store(&format!("race-{attempt}"));
        let digest = put(&store, &large_component(1_000 + attempt));
        let mount = {
            let (store, digest) = (Arc::clone(&store), digest.clone());
            tokio::spawn(async move {
                AppSlot::mount(
                    engine(),
                    store,
                    &digest,
                    AppConfig::new("web", World::Endpoint),
                )
                .await
            })
        };
        let delete = {
            let (store, digest) = (Arc::clone(&store), digest.clone());
            tokio::task::spawn_blocking(move || {
                std::thread::sleep(std::time::Duration::from_millis(10));
                store.delete(&digest)
            })
        };
        let (mounted, deleted) = (mount.await.unwrap(), delete.await.unwrap());
        assert!(
            !(mounted.is_ok() && deleted.is_ok()),
            "attempt {attempt}: the app mounted and its artifact was deleted"
        );
        if let Ok(slot) = mounted {
            assert!(store.exists(&slot.digest()));
            assert!(sentence(&deleted.unwrap_err()).contains("in use by the mounted app `web`"));
        }
    }
}

#[tokio::test]
async fn a_second_slot_with_one_app_name_on_one_store_is_refused() {
    let store = store("two-slots");
    let first = put(&store, &versioned(1));
    let second = put(&store, &versioned(2));
    let mount = |digest: ArtifactDigest| {
        let store = Arc::clone(&store);
        async move {
            AppSlot::mount(
                engine(),
                store,
                &digest,
                AppConfig::new("web", World::Endpoint),
            )
            .await
        }
    };
    let slot = mount(first.clone()).await.unwrap();
    let err = mount(first.clone()).await.err().expect("refused");
    assert_eq!(err.step, ReplaceStep::Check);
    assert!(
        err.to_string()
            .contains("an app named `web` is already mounted from this store"),
        "{err}"
    );
    // The refused mount took nothing away: the first still holds its artifact.
    assert!(matches!(store.delete(&first), Err(Error::Conflict(_))));
    drop(slot);
    let slot = mount(second).await.unwrap();
    store.delete(&first).unwrap();
    drop(slot);
}

#[tokio::test]
async fn a_replace_and_cut_renews_the_kernels_list_of_actions() {
    let store = store("actions");
    let first = put(&store, &exporting("version", 1));
    let slot = Arc::new(
        AppSlot::mount(
            engine(),
            Arc::clone(&store),
            &first,
            AppConfig::new("web", World::Endpoint),
        )
        .await
        .unwrap(),
    );
    let kernel = Kernel::new(Arc::new(Fallback::new(vec![
        Arc::clone(&slot) as Arc<dyn Space>
    ])));
    let actions = || async {
        text_of(
            &kernel,
            Request::new(Verb::Source, iri("urn:kernel:actions")),
            &Capability::root(),
        )
        .await
    };
    let before = actions().await;
    assert!(before.contains("urn:runtime:app:web:v:version"), "{before}");
    slot.replace_and_cut(&put(&store, &exporting("edition", 2)), &kernel)
        .await
        .unwrap();
    let after = actions().await;
    assert!(
        after.contains("urn:runtime:app:web:v:edition")
            && !after.contains("urn:runtime:app:web:v:version"),
        "{after}"
    );
}

#[tokio::test]
async fn a_slot_answers_with_one_endpoint_per_digest() {
    let store = store("one-wrapper");
    let (slot, _) = slot_kernel(&store, engine()).await;
    let endpoint = || match slot.resolve(&version_request(), &Scope::empty()) {
        ikigai_core::Resolution::Hit(hit) => hit.endpoint,
        ikigai_core::Resolution::Miss => panic!("a miss"),
    };
    let (a, b) = (endpoint(), endpoint());
    assert!(
        Arc::ptr_eq(&a, &b),
        "the same endpoint, request after request"
    );
    slot.replace(&put(&store, &versioned(2))).await.unwrap();
    let c = endpoint();
    assert!(!Arc::ptr_eq(&a, &c), "a new digest, new endpoints");
    assert!(Arc::ptr_eq(&c, &endpoint()));
}

/// A component of `funcs` exported functions, each a few hundred bytes of code: about 3 MB as
/// a binary at 12 000.
fn large_component(funcs: usize) -> Vec<u8> {
    let mut core = String::from("(core module $m\n");
    for f in 0..funcs {
        core.push_str(&format!(
            "(func (export \"f{f}\") (result i32) (local i32)\n"
        ));
        for k in 0..40 {
            core.push_str(&format!("local.get 0 i32.const {k} i32.add local.set 0\n"));
        }
        core.push_str("local.get 0)\n");
    }
    core.push_str(")\n(core instance $i (instantiate $m))\n");
    let mut wat = format!("(component\n{core}");
    for f in 0..8 {
        wat.push_str(&format!(
            "(func $f{f} (result u32) (canon lift (core func $i \"f{f}\")))\n"
        ));
    }
    wat.push_str("(instance $v");
    for f in 0..8 {
        wat.push_str(&format!(" (export \"f{f}\" (func $f{f}))"));
    }
    wat.push_str(")\n(export \"acme:big/v\" (instance $v)))");
    wat::parse_str(&wat).expect("a component")
}

/// Measured: the longest pause a cold replace of a few-megabyte component causes to the other
/// calls its thread serves. The compile runs on the async thread; a ticker on the same
/// single-threaded runtime records the longest gap between its ticks. Printed with
/// `--nocapture`; README records one run.
#[tokio::test(flavor = "current_thread")]
async fn measure_the_longest_pause_a_cold_replace_causes() {
    let store = store("pause");
    let (slot, _) = slot_kernel(&store, engine()).await;
    let big = large_component(12_000);
    let size = big.len();
    let next = put(&store, &big);
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ticker = {
        let done = Arc::clone(&done);
        tokio::spawn(async move {
            let mut longest = std::time::Duration::ZERO;
            let mut last = Instant::now();
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                tokio::task::yield_now().await;
                let now = Instant::now();
                longest = longest.max(now - last);
                last = now;
            }
            longest
        })
    };
    tokio::task::yield_now().await;
    let report = slot.replace(&next).await.unwrap();
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    let longest = ticker.await.unwrap();
    assert!(
        longest >= report.prepared_in / 2,
        "the compile blocks the thread"
    );
    println!(
        "a cold replace of a {size}-byte component: prepared in {:?}, longest pause {longest:?}",
        report.prepared_in
    );
}

/// Measured: what `list` costs with 50 artifacts of 5 MiB, the first time (each file read and
/// hashed) and after (one `stat` each). Ignored by default for the 250 MiB it writes:
/// `cargo test --release -p ikigai-runtime-wasmtime --test artifact_store measure_the_list -- --ignored --nocapture`.
#[test]
#[ignore]
fn measure_the_list_of_50_artifacts_of_5_mib() {
    let dir = tmp("list-cost");
    {
        let store = ArtifactStore::new(&dir);
        for n in 0..50u32 {
            let mut bytes = format!("(module) ;; {n}\n;;").into_bytes();
            bytes.resize(5 * 1024 * 1024, b'x');
            put(&store, &bytes);
        }
    }
    let store = ArtifactStore::new(&dir);
    let started = Instant::now();
    assert_eq!(store.list().unwrap().len(), 50);
    let first = started.elapsed();
    let started = Instant::now();
    assert_eq!(store.list().unwrap().len(), 50);
    let after = started.elapsed();
    let _ = std::fs::remove_dir_all(&dir);
    println!("list of 50 artifacts of 5 MiB: first {first:?}, after {after:?}");
}
