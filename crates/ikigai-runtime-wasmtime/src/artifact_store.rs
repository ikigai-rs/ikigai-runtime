//! The artifact store (R3c, ledger #5315): `urn:runtime:artifact:{digest}` served from a
//! directory in the host's state, and [`AppSlot`], a mounted app a host can point at a new digest
//! without a restart.
//!
//! | set | name | kind |
//! |---|---|---|
//! | artifact | `urn:runtime:artifact:{digest}` | atom: bytes named by their digest, write-once, cacheable while held |
//! | the artifacts held | `urn:runtime:artifact` | composition: digest, size and kind of each |
//!
//! Source, Exists and Meta need [`ARTIFACT_READ`]; Sink and Delete need [`ARTIFACT_WRITE`].
//! Neither is ever a guest's: [`strip_artifact_scopes`] drops both from every grant an app runs
//! under, and a guest's kernel request for the set is refused even under a root grant
//! ([`refuse_guest`]). The store holds source artifacts (components and core modules) only: a
//! compiled form (`.cwasm`) is refused at Sink, and is read only from the host's own
//! [`CompiledCache`](crate::CompiledCache).
//!
//! The store is for the host's OWN code and checks no signature; code from anyone else goes
//! through the trust set (`docs/design/trust-set.md`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ikigai_core::{
    ArgRef, Bindings, Capability, Description, Endpoint, Error, Invocation, Kernel, ReprType,
    Representation, Request, Resolution, Resolved, Result, Scope, Space, SpaceEntry, Verb,
};
use ikigai_runtime::{Artifact, ArtifactDigest};

use crate::component::{AppConfig, ComponentEngine, ComponentSpace};

/// The composition of every artifact held.
pub const ARTIFACT_SET: &str = "urn:runtime:artifact";
/// Source, Exists and Meta on the artifact set.
pub const ARTIFACT_READ: &str = "urn:cap:runtime:artifact:read";
/// Sink and Delete on the artifact set.
pub const ARTIFACT_WRITE: &str = "urn:cap:runtime:artifact:write";
/// The default size limit of one artifact: 64 MiB.
pub const DEFAULT_MAX_ARTIFACT_BYTES: usize = 64 * 1024 * 1024;
/// The argument a Sink carries the bytes in.
pub const BODY_ARG: &str = "body";

const PREFIX: &str = "urn:runtime:artifact:";

/// What an artifact is, read from its header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtifactKind {
    /// A WebAssembly component (or its WAT text).
    Component,
    /// A WebAssembly core module (or its WAT text).
    CoreModule,
}

impl ArtifactKind {
    /// The kind of `bytes`, or why they are not a source artifact.
    pub fn of(bytes: &[u8]) -> std::result::Result<Self, String> {
        if let Some(rest) = bytes.strip_prefix(b"\0asm") {
            return match rest.get(..4) {
                Some([1, 0, 0, 0]) => Ok(ArtifactKind::CoreModule),
                Some([_, _, 1, 0]) => Ok(ArtifactKind::Component),
                _ => Err(
                    "it starts like WebAssembly but has a version this runtime does not know"
                        .into(),
                ),
            };
        }
        if bytes.starts_with(b"\x7fELF")
            || bytes.starts_with(b"\xcf\xfa\xed\xfe")
            || bytes.starts_with(b"MZ")
        {
            return Err(
                "it is native code (a compiled form such as a .cwasm), which is never \
                        stored or imported: compiled forms come only from this host's own cache"
                    .into(),
            );
        }
        // WAT text: `(component` or `(module` after whitespace and comments.
        let text = std::str::from_utf8(bytes).ok().map(str::trim_start);
        match text {
            Some(t) if t.starts_with("(component") => Ok(ArtifactKind::Component),
            Some(t) if t.starts_with("(module") => Ok(ArtifactKind::CoreModule),
            _ => Err("it is not a WebAssembly component or core module".into()),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ArtifactKind::Component => "component",
            ArtifactKind::CoreModule => "core module",
        }
    }
}

/// Parse a tagged digest as the store names it: `blake3:` and 64 lowercase hex digits.
pub fn parse_digest(text: &str) -> Result<ArtifactDigest> {
    let ok = text.strip_prefix("blake3:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    });
    if ok {
        Ok(ArtifactDigest::from_tagged(text))
    } else {
        Err(Error::InvalidArgument {
            name: "digest".into(),
            detail: format!(
                "`{text}` is not an artifact digest; one is `blake3:` followed by 64 lowercase hex digits"
            ),
        })
    }
}

/// The scopes of `capability` without the artifact store's two. Root stays root: what keeps a
/// root grant out is [`refuse_guest`].
pub fn strip_artifact_scopes(capability: &Capability) -> Capability {
    match capability.scopes() {
        None => capability.clone(),
        Some(scopes) if scopes.iter().any(|s| is_artifact_scope(s)) => Capability::scoped(
            scopes
                .iter()
                .filter(|s| !is_artifact_scope(s))
                .cloned()
                .collect::<Vec<_>>(),
        ),
        Some(_) => capability.clone(),
    }
}

fn is_artifact_scope(scope: &str) -> bool {
    scope == ARTIFACT_READ
        || scope == ARTIFACT_WRITE
        || scope.starts_with("urn:cap:runtime:artifact:")
}

/// Refuse a guest's kernel request for the artifact set, whatever its grant.
pub fn refuse_guest(request: &Request) -> Result<()> {
    let target = request.target.as_str();
    if target == ARTIFACT_SET || target.starts_with(PREFIX) {
        return Err(Error::Denied(
            format!(
                "{target}: the artifact store is the host's; no app may read, add or remove an artifact"
            )
            .into(),
        ));
    }
    Ok(())
}

/// One artifact held: its digest, size in bytes and kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub digest: ArtifactDigest,
    pub size: u64,
    pub kind: ArtifactKind,
}

/// A directory of artifacts in the host's state, each file named by its digest.
pub struct ArtifactStore {
    dir: PathBuf,
    max_bytes: usize,
    /// Which apps use which digest: a Delete of one in use is `Conflict`.
    in_use: Mutex<BTreeMap<ArtifactDigest, BTreeSet<String>>>,
}

impl ArtifactStore {
    /// A store in `dir` (created on first write, owner-only on Unix), with the default size
    /// limit, [`DEFAULT_MAX_ARTIFACT_BYTES`].
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        ArtifactStore {
            dir: dir.into(),
            max_bytes: DEFAULT_MAX_ARTIFACT_BYTES,
            in_use: Mutex::new(BTreeMap::new()),
        }
    }

    /// Set the size limit of one artifact, in bytes.
    pub fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path_of(&self, digest: &ArtifactDigest) -> PathBuf {
        // `parse_digest` admits only `blake3:` and hex, so the name never leaves the directory.
        self.dir.join(digest.as_str().replace(':', "-"))
    }

    fn too_large(&self, size: u64) -> Result<()> {
        if size > self.max_bytes as u64 {
            return Err(Error::InvalidArgument {
                name: BODY_ARG.into(),
                detail: format!(
                    "the artifact is {size} bytes, over this store's limit of {} bytes",
                    self.max_bytes
                ),
            });
        }
        Ok(())
    }

    /// Add bytes under `claimed`. Refused (`InvalidArgument`) when they are over the size limit,
    /// do not hash to `claimed`, or are not a component or core module. Bytes already held change
    /// nothing. Returns whether the bytes were new.
    pub fn put(&self, claimed: &ArtifactDigest, bytes: &[u8]) -> Result<bool> {
        parse_digest(claimed.as_str())?;
        self.too_large(bytes.len() as u64)?;
        let actual = ArtifactDigest::of(bytes);
        if &actual != claimed {
            return Err(Error::InvalidArgument {
                name: BODY_ARG.into(),
                detail: format!(
                    "the bytes hash to {actual}, not the name {claimed} they were sent to"
                ),
            });
        }
        ArtifactKind::of(bytes).map_err(|why| Error::InvalidArgument {
            name: BODY_ARG.into(),
            detail: format!("{claimed} is refused: {why}"),
        })?;
        let path = self.path_of(claimed);
        if path.is_file() {
            return Ok(false);
        }
        write_atomically(&self.dir, &path, bytes).map_err(|e| {
            Error::Endpoint(format!(
                "{claimed} could not be written to {} ({e})",
                path.display()
            ))
        })?;
        Ok(true)
    }

    /// The artifact named `digest`, its bytes checked against its name. A file damaged on disk
    /// is refused, in words; a missing one is `NotFound`.
    pub fn get(&self, digest: &ArtifactDigest) -> Result<Artifact> {
        parse_digest(digest.as_str())?;
        let path = self.path_of(digest);
        // ambient: fs: stats one artifact file under the host-configured artifact store directory
        #[allow(clippy::disallowed_methods)]
        let size = match std::fs::metadata(&path) {
            Ok(meta) => meta.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::NotFound(format!("{PREFIX}{digest} is not held")))
            }
            Err(e) => {
                return Err(Error::Endpoint(format!(
                    "{} could not be read ({e})",
                    path.display()
                )))
            }
        };
        self.too_large(size)?;
        // ambient: fs: reads one artifact file under the host-configured artifact store directory
        #[allow(clippy::disallowed_methods)]
        let bytes = std::fs::read(&path)
            .map_err(|e| Error::Endpoint(format!("{} could not be read ({e})", path.display())))?;
        Artifact::sink(digest.clone(), bytes).map_err(|_| {
            Error::Endpoint(format!(
                "the stored artifact {digest} at {} is damaged: its bytes no longer hash to its name, so it is refused; add it again",
                path.display()
            ))
        })
    }

    /// Whether `digest` is held.
    pub fn exists(&self, digest: &ArtifactDigest) -> bool {
        self.path_of(digest).is_file()
    }

    /// Remove `digest`. `Conflict` naming the app when a mounted app uses it; `NotFound` when it
    /// is not held.
    pub fn delete(&self, digest: &ArtifactDigest) -> Result<()> {
        parse_digest(digest.as_str())?;
        if let Some(apps) = self.in_use.lock().expect("the store").get(digest) {
            if let Some(app) = apps.iter().next() {
                return Err(Error::Conflict(format!(
                    "{PREFIX}{digest} is in use by the mounted app `{app}`; point the app at another digest first"
                )));
            }
        }
        let path = self.path_of(digest);
        // ambient: fs: removes one artifact file under the host-configured artifact store directory
        #[allow(clippy::disallowed_methods)]
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(Error::NotFound(format!("{PREFIX}{digest} is not held")))
            }
            Err(e) => Err(Error::Endpoint(format!(
                "{} could not be removed ({e})",
                path.display()
            ))),
        }
    }

    /// Digest, size and kind of one artifact (its bytes checked).
    pub fn meta(&self, digest: &ArtifactDigest) -> Result<Held> {
        let artifact = self.get(digest)?;
        Ok(Held {
            digest: digest.clone(),
            size: artifact.bytes().len() as u64,
            kind: ArtifactKind::of(artifact.bytes()).map_err(Error::Endpoint)?,
        })
    }

    /// Every artifact held, by digest. A file whose name is not a digest is skipped.
    pub fn list(&self) -> Result<Vec<Held>> {
        // ambient: fs: lists the host-configured artifact store directory
        #[allow(clippy::disallowed_methods)]
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => {
                return Err(Error::Endpoint(format!(
                    "{} could not be listed ({e})",
                    self.dir.display()
                )))
            }
        };
        let mut held = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().replacen('-', ":", 1);
            if let Ok(digest) = parse_digest(&name) {
                held.push(self.meta(&digest)?);
            }
        }
        held.sort_by(|a, b| a.digest.cmp(&b.digest));
        Ok(held)
    }

    fn pin(&self, app: &str, digest: &ArtifactDigest) {
        self.in_use
            .lock()
            .expect("the store")
            .entry(digest.clone())
            .or_default()
            .insert(app.to_string());
    }

    /// Returns whether any app still uses `digest`.
    fn unpin(&self, app: &str, digest: &ArtifactDigest) -> bool {
        let mut in_use = self.in_use.lock().expect("the store");
        if let Some(apps) = in_use.get_mut(digest) {
            apps.remove(app);
            if apps.is_empty() {
                in_use.remove(digest);
                return false;
            }
            return true;
        }
        false
    }
}

fn write_atomically(dir: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    // ambient: fs: creates the host-configured artifact store directory
    #[allow(clippy::disallowed_methods)]
    builder.create(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}.{}.tmp",
        path.file_name().expect("a name").to_string_lossy(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        // ambient: fs: creates a temporary file under the host-configured artifact store directory
        #[allow(clippy::disallowed_methods)]
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        // ambient: fs: renames a temporary file into place inside the host-configured artifact store directory
        #[allow(clippy::disallowed_methods)]
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        // ambient: fs: removes this store's own temporary file from the host-configured artifact store directory
        #[allow(clippy::disallowed_methods)]
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// The artifact store as a core [`Space`]: it answers `urn:runtime:artifact` and
/// `urn:runtime:artifact:{digest}`, and nothing else.
pub struct ArtifactSpace {
    endpoint: Arc<dyn Endpoint>,
}

impl ArtifactSpace {
    pub fn new(store: Arc<ArtifactStore>) -> Self {
        ArtifactSpace {
            endpoint: Arc::new(StoreEndpoint { store }),
        }
    }
}

impl Space for ArtifactSpace {
    fn resolve(&self, request: &Request, _scope: &Scope) -> Resolution {
        let target = request.target.as_str();
        if target == ARTIFACT_SET || target.starts_with(PREFIX) {
            Resolution::Hit(Resolved::new(Arc::clone(&self.endpoint), Bindings::new()))
        } else {
            Resolution::Miss
        }
    }

    fn entries(&self) -> Option<Vec<SpaceEntry>> {
        Some(vec![SpaceEntry::new(
            ARTIFACT_SET.to_string(),
            "artifacts".to_string(),
        )])
    }
}

struct StoreEndpoint {
    store: Arc<ArtifactStore>,
}

fn verb_word(verb: Verb) -> &'static str {
    match verb {
        Verb::Source => "read",
        Verb::Sink => "add",
        Verb::Exists => "test for",
        Verb::Delete => "remove",
        Verb::Meta => "describe",
    }
}

fn json_held(held: &Held) -> serde_json::Value {
    serde_json::json!({
        "digest": held.digest.as_str(),
        "size": held.size,
        "kind": held.kind.as_str(),
    })
}

fn json(value: serde_json::Value) -> Representation {
    Representation::new(
        ReprType::new("application/json"),
        value.to_string().into_bytes(),
    )
}

#[async_trait]
impl Endpoint for StoreEndpoint {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        let verb = inv.request.verb;
        let target = inv.request.target.as_str();
        let needed = match verb {
            Verb::Source | Verb::Exists | Verb::Meta => ARTIFACT_READ,
            Verb::Sink | Verb::Delete => ARTIFACT_WRITE,
        };
        if !inv.capability.allows(needed) {
            return Err(Error::Denied(
                format!(
                    "to {} {target} needs {needed}, which this capability does not hold",
                    verb_word(verb)
                )
                .into(),
            ));
        }
        if target == ARTIFACT_SET {
            return match verb {
                Verb::Source | Verb::Meta => Ok(json(serde_json::Value::Array(
                    self.store.list()?.iter().map(json_held).collect(),
                ))),
                Verb::Exists => Ok(Representation::new(ReprType::new("text/plain"), b"true".to_vec())),
                Verb::Sink | Verb::Delete => Err(Error::Unsupported {
                    verb: Some(verb),
                    detail: format!(
                        "{ARTIFACT_SET} lists what is held; add or remove one artifact at {PREFIX}{{digest}}"
                    ),
                }),
            };
        }
        let digest = parse_digest(&target[PREFIX.len()..])?;
        match verb {
            Verb::Source => {
                let artifact = self.store.get(&digest)?;
                // Content-addressed: the answer never changes while the host holds it.
                Ok(Representation::new(
                    ReprType::new("application/wasm"),
                    artifact.bytes().to_vec(),
                )
                .cacheable())
            }
            Verb::Exists => Ok(Representation::new(
                ReprType::new("text/plain"),
                if self.store.exists(&digest) {
                    b"true".to_vec()
                } else {
                    b"false".to_vec()
                },
            )),
            Verb::Meta => Ok(json(json_held(&self.store.meta(&digest)?))),
            Verb::Delete => {
                self.store.delete(&digest)?;
                Ok(Representation::new(ReprType::new("text/plain"), Vec::new()))
            }
            Verb::Sink => {
                // The size is checked before the bytes are held a second time: an inline body
                // by its length, any other by the collected body's length before it is stored.
                if let Some(ArgRef::Inline(bytes)) = inv.request.args.get(BODY_ARG) {
                    self.store.too_large(bytes.len() as u64)?;
                    self.store.put(&digest, bytes)?;
                } else {
                    let body = inv.content_body(BODY_ARG).await?;
                    let bytes = inv.collect(body).await?;
                    self.store.too_large(bytes.len() as u64)?;
                    self.store.put(&digest, &bytes)?;
                }
                Ok(Representation::new(ReprType::new("text/plain"), Vec::new()))
            }
        }
    }

    fn name(&self) -> &str {
        "artifacts"
    }

    fn describe(&self) -> Description {
        Description::new("artifacts")
    }
}

/// The step of a replace that refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplaceStep {
    /// Reading the artifact from the store, its bytes checked against its digest.
    Load,
    /// Checking the mount: the app name, the jail root, the artifact's kind.
    Check,
    /// Compiling the artifact (or taking its compiled form from the host's cache).
    Compile,
    /// Binding its imports.
    Bind,
    /// Projecting its exports.
    Project,
}

impl ReplaceStep {
    pub fn as_str(self) -> &'static str {
        match self {
            ReplaceStep::Load => "load",
            ReplaceStep::Check => "check",
            ReplaceStep::Compile => "compile",
            ReplaceStep::Bind => "bind an import",
            ReplaceStep::Project => "project",
        }
    }
}

/// A mount or replace that was refused: which app, which digest, which step, and why. On a
/// replace the old artifact keeps serving.
#[derive(Debug)]
pub struct ReplaceError {
    pub app: String,
    pub digest: ArtifactDigest,
    /// The digest still serving, if the app was mounted.
    pub serving: Option<ArtifactDigest>,
    pub step: ReplaceStep,
    pub error: Box<Error>,
}

impl std::fmt::Display for ReplaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "app `{}` was not moved to {}: the {} step failed: {}",
            self.app,
            self.digest,
            self.step.as_str(),
            self.error
        )?;
        if let Some(serving) = &self.serving {
            write!(f, "; it still runs {serving}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ReplaceError {}

/// What a replace did.
#[derive(Clone, Debug)]
pub struct ReplaceReport {
    pub from: ArtifactDigest,
    pub to: ArtifactDigest,
    /// Load, check, compile and project, before the name moved.
    pub prepared_in: Duration,
}

struct Current {
    digest: ArtifactDigest,
    space: Arc<ComponentSpace>,
}

/// A mounted app whose artifact a host can replace while it runs: a core [`Space`] answering
/// `urn:runtime:app:{app}:…` from whichever digest it currently points at.
///
/// A replace loads, checks, compiles and projects the new digest first; only then does the name
/// move. A call already resolved holds its endpoint, so it finishes on the old artifact. If any
/// step fails, the old artifact keeps serving and the [`ReplaceError`] names the step.
pub struct AppSlot {
    engine: ComponentEngine,
    store: Arc<ArtifactStore>,
    config: AppConfig,
    current: RwLock<Current>,
    replacing: futures::lock::Mutex<()>,
}

impl AppSlot {
    /// Mount `digest` from `store` as `config.app`.
    pub async fn mount(
        engine: ComponentEngine,
        store: Arc<ArtifactStore>,
        digest: &ArtifactDigest,
        config: AppConfig,
    ) -> std::result::Result<Self, ReplaceError> {
        let space = prepare(&engine, &store, digest, &config, None).await?;
        store.pin(&config.app, digest);
        Ok(AppSlot {
            engine,
            store,
            config,
            current: RwLock::new(Current {
                digest: digest.clone(),
                space: Arc::new(space),
            }),
            replacing: futures::lock::Mutex::new(()),
        })
    }

    pub fn app(&self) -> &str {
        &self.config.app
    }

    /// The digest the app runs now.
    pub fn digest(&self) -> ArtifactDigest {
        self.current.read().expect("the slot").digest.clone()
    }

    /// The thread every answer of this app hangs from: cut it (`Kernel::cut`) and every cached
    /// answer computed from the app is gone. [`replace_and_cut`](Self::replace_and_cut) does.
    pub fn thread(&self) -> String {
        format!("urn:runtime:app:{}", self.config.app)
    }

    /// Point the app at `digest`. See [`AppSlot`].
    pub async fn replace(
        &self,
        digest: &ArtifactDigest,
    ) -> std::result::Result<ReplaceReport, ReplaceError> {
        let _one_at_a_time = self.replacing.lock().await;
        let from = self.digest();
        let started = Instant::now();
        let space = prepare(&self.engine, &self.store, digest, &self.config, Some(&from)).await?;
        let prepared_in = started.elapsed();
        self.store.pin(&self.config.app, digest);
        {
            let mut current = self.current.write().expect("the slot");
            current.digest = digest.clone();
            current.space = Arc::new(space);
        }
        if &from != digest && !self.store.unpin(&self.config.app, &from) {
            // What was compiled from the old artifact is cut; the host's disk cache keeps it.
            self.engine.forget(&from);
        }
        Ok(ReplaceReport {
            from,
            to: digest.clone(),
            prepared_in,
        })
    }

    /// [`replace`](Self::replace), then cut every answer `kernel` cached from the old artifact.
    pub async fn replace_and_cut(
        &self,
        digest: &ArtifactDigest,
        kernel: &Kernel,
    ) -> std::result::Result<ReplaceReport, ReplaceError> {
        let report = self.replace(digest).await?;
        kernel.cut(self.thread());
        Ok(report)
    }
}

async fn prepare(
    engine: &ComponentEngine,
    store: &ArtifactStore,
    digest: &ArtifactDigest,
    config: &AppConfig,
    serving: Option<&ArtifactDigest>,
) -> std::result::Result<ComponentSpace, ReplaceError> {
    let refuse = |step, error| ReplaceError {
        app: config.app.clone(),
        digest: digest.clone(),
        serving: serving.cloned(),
        step,
        error: Box::new(error),
    };
    let artifact = store
        .get(digest)
        .map_err(|e| refuse(ReplaceStep::Load, e))?;
    match ArtifactKind::of(artifact.bytes()) {
        Ok(ArtifactKind::Component) => {}
        Ok(ArtifactKind::CoreModule) => {
            return Err(refuse(
                ReplaceStep::Check,
                Error::InvalidArgument {
                    name: "artifact".into(),
                    detail: format!("{digest} is a core module; an app slot mounts components"),
                },
            ))
        }
        Err(why) => {
            return Err(refuse(
                ReplaceStep::Check,
                Error::InvalidArgument {
                    name: "artifact".into(),
                    detail: format!("{digest}: {why}"),
                },
            ))
        }
    }
    engine
        .mount_stepped(&artifact, config.clone())
        .await
        .map_err(|(step, e)| refuse(step, e))
}

/// Every answer hangs from the app's thread, so a replace can cut what the old artifact computed.
struct Threaded {
    inner: Arc<dyn Endpoint>,
    thread: String,
}

#[async_trait]
impl Endpoint for Threaded {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        inv.depends_on(self.thread.clone());
        self.inner.invoke(inv).await
    }

    fn name(&self) -> &str {
        self.inner.name()
    }

    fn describe(&self) -> Description {
        self.inner.describe()
    }
}

impl Space for AppSlot {
    fn resolve(&self, request: &Request, scope: &Scope) -> Resolution {
        // The space is taken under the lock and the lock let go: a call resolved now holds the
        // old endpoint (and its compiled component) to the end, whatever a replace does.
        let space = Arc::clone(&self.current.read().expect("the slot").space);
        match space.resolve(request, scope) {
            Resolution::Hit(resolved) => Resolution::Hit(Resolved::new(
                Arc::new(Threaded {
                    inner: Arc::clone(&resolved.endpoint),
                    thread: self.thread(),
                }),
                resolved.bindings.clone(),
            )),
            other => other,
        }
    }

    fn entries(&self) -> Option<Vec<SpaceEntry>> {
        Arc::clone(&self.current.read().expect("the slot").space).entries()
    }
}

impl Drop for AppSlot {
    fn drop(&mut self) {
        let digest = self.digest();
        self.store.unpin(&self.config.app, &digest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ikigai_runtime::HostResolver;

    fn request(target: &str) -> Request {
        Request::new(Verb::Source, ikigai_core::Iri::parse(target).unwrap())
    }

    /// Every guest kernel request (both tiers) goes through the bridge or the core tier's
    /// `host_call`, which refuse the artifact set whatever the grant: root included.
    #[test]
    fn a_guest_holding_every_other_grant_cannot_read_add_or_remove_an_artifact() {
        let (resolver, _rx) = crate::bridge::bridge();
        let digest = ArtifactDigest::of(b"x");
        for verb in [
            Verb::Source,
            Verb::Sink,
            Verb::Delete,
            Verb::Exists,
            Verb::Meta,
        ] {
            for target in [format!("{PREFIX}{digest}"), ARTIFACT_SET.to_string()] {
                let req = Request::new(verb, ikigai_core::Iri::parse(&target).unwrap());
                let err = futures::executor::block_on(resolver.resolve(req, &Capability::root()))
                    .unwrap_err();
                assert!(matches!(err, Error::Denied(_)), "{err:?}");
                assert!(
                    err.to_string().contains("the artifact store is the host's"),
                    "{err}"
                );
            }
        }
        assert!(refuse_guest(&request("urn:runtime:app:web:v:version")).is_ok());
    }

    #[test]
    fn the_store_scopes_are_stripped_from_every_app_grant() {
        let held = Capability::scoped([
            ARTIFACT_READ,
            ARTIFACT_WRITE,
            "urn:cap:fs:read:/srv",
            "urn:cap:net:example.com",
        ]);
        let stripped = strip_artifact_scopes(&held);
        assert!(!stripped.allows(ARTIFACT_READ));
        assert!(!stripped.allows(ARTIFACT_WRITE));
        assert!(stripped.allows("urn:cap:fs:read:/srv"));
        assert!(stripped.allows("urn:cap:net:example.com"));
    }
}
