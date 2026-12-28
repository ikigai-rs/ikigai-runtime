//! The artifact store and app replace (ledger #5315): hermetic, WAT components only.

use std::sync::Arc;
use std::time::Instant;

use ikigai_core::{ArgRef, Fallback, Iri, Kernel, Request, Space, Verb};
use ikigai_runtime::{Artifact, ArtifactDigest, Capability, Error, Limits};
use ikigai_runtime_wasmtime::component::{AppConfig, ComponentEngine, World};
use ikigai_runtime_wasmtime::{
    AppSlot, ArtifactSpace, ArtifactStore, CompiledCache, ReplaceStep, ARTIFACT_READ,
    ARTIFACT_WRITE, BODY_ARG,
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
    Request::new(Verb::Sink, atom(digest)).with_arg(BODY_ARG, ArgRef::Inline(bytes.to_vec()))
}

fn sentence(e: &Error) -> String {
    e.to_string()
}

#[tokio::test]
async fn a_sink_whose_bytes_do_not_hash_to_the_name_is_invalid_argument() {
    let kernel = store_kernel(store("mismatch"));
    let claimed = ArtifactDigest::of(&versioned(1));
    let err = kernel
        .issue(sink(&claimed, &versioned(2)), &Capability::root())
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
        .issue(
            Request::new(Verb::Source, atom(&digest)),
            &Capability::root(),
        )
        .await
        .unwrap();
    assert_eq!(read.bytes, bytes);
    let exists = kernel
        .issue(
            Request::new(Verb::Exists, atom(&digest)),
            &Capability::root(),
        )
        .await
        .unwrap();
    assert_eq!(exists.bytes, b"true");
    let listed = kernel
        .issue(
            Request::new(Verb::Source, iri("urn:runtime:artifact")),
            &Capability::root(),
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
        .issue(sink(&digest, &bytes), &Capability::root())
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
            &Capability::root(),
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
    // answered by the kernel from the endpoint's description, which names no artifact; the
    // store's own `meta` is the host's.)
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
        .issue(
            Request::new(Verb::Delete, atom(&digest)),
            &Capability::root(),
        )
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
    // A fresh engine on the same disk cache: what a restarted host replacing to a known digest
    // does.
    let (slot, _) = slot_kernel(&store, engine().with_compiled_cache(cache)).await;
    let cached = slot.replace(&next).await.unwrap().prepared_in;
    println!("replace: cold {cold:?}, compiled form cached {cached:?}");
}
