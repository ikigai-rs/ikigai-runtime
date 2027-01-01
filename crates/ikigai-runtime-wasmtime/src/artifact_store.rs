//! The artifact store (R3c, ledger #5315): `urn:runtime:artifact:{digest}` served from a
//! directory in the host's state, and [`AppSlot`], a mounted app a host can point at a new digest
//! without a restart.
//!
//! | set | name | kind |
//! |---|---|---|
//! | artifact | `urn:runtime:artifact:{digest}` | atom: bytes named by their digest, write-once, cacheable while held |
//! | the artifacts held | `urn:runtime:artifact` | composition: digest, size and kind of each |
//!
//! Each verb is declared with its own [`ActionSpec`] and the scope it needs: Source and Exists
//! need [`ARTIFACT_READ`]; Sink and Delete need [`ARTIFACT_WRITE`]. The kernel enforces what is
//! declared, and the store checks again that the scope is NAMED in the capability: a root
//! capability is not enough, so an app with a root ceiling, called by root, cannot reach the store
//! through a host's alias or a composition. Neither scope is ever a guest's:
//! [`strip_artifact_scopes`] drops both from every grant an app runs under, and a guest's kernel
//! request for the set is refused whatever its grant ([`refuse_guest`]). The store holds source
//! artifacts (components and core modules) only: a compiled form (`.cwasm`) is refused at Sink,
//! and is read only from the host's own [`CompiledCache`](crate::CompiledCache).
//!
//! The store is for the host's OWN code and checks no signature; code from anyone else goes
//! through the trust set (`docs/design/trust-set.md`). One process opens a store directory at a
//! time: the marks that keep a Delete off an artifact in use are this process's.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use ikigai_core::Capability;
use ikigai_core::{
    ActionSpec, ArgRef, ArgSpec, Description, Endpoint, EndpointSpace, Error, Exact, Invocation,
    Kernel, ReprType, Representation, Request, Resolution, Result, Scope, Space, SpaceEntry,
    UriTemplate, Verb,
};
use ikigai_runtime::{Artifact, ArtifactDigest};

use crate::component::{AppConfig, ComponentEngine, ComponentSpace};

/// The composition of every artifact held.
pub const ARTIFACT_SET: &str = "urn:runtime:artifact";
/// The pattern of one artifact: its digest is the binding `digest`.
pub const ARTIFACT_PATTERN: &str = "urn:runtime:artifact:{digest}";
/// Source and Exists on the artifact set.
pub const ARTIFACT_READ: &str = "urn:cap:runtime:artifact:read";
/// Sink and Delete on the artifact set.
pub const ARTIFACT_WRITE: &str = "urn:cap:runtime:artifact:write";
/// The default size limit of one artifact: 64 MiB.
pub const DEFAULT_MAX_ARTIFACT_BYTES: usize = 64 * 1024 * 1024;
/// The argument a Sink carries the bytes in: `content`, as every ikigai write.
pub const CONTENT_ARG: &str = "content";

const PREFIX: &str = "urn:runtime:artifact:";
const DIGEST_BINDING: &str = "digest";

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
        // WAT text: `(component` or `(module` after whitespace, `;;` line comments and `(; ;)`
        // block comments.
        let text = std::str::from_utf8(bytes).ok().and_then(skip_wat_trivia);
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

/// `text` after leading whitespace and comments; `None` when a block comment never closes.
fn skip_wat_trivia(mut text: &str) -> Option<&str> {
    loop {
        text = text.trim_start();
        if let Some(rest) = text.strip_prefix(";;") {
            text = rest.find('\n').map_or("", |end| &rest[end + 1..]);
        } else if text.starts_with("(;") {
            // Block comments nest. The delimiters are ASCII, so every cut is a char boundary.
            let bytes = text.as_bytes();
            let (mut depth, mut at) = (0usize, 0usize);
            loop {
                match bytes.get(at..at + 2)? {
                    b"(;" => {
                        depth += 1;
                        at += 2;
                    }
                    b";)" => {
                        depth -= 1;
                        at += 2;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => at += 1,
                }
            }
            text = &text[at..];
        } else {
            return Some(text);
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
            name: DIGEST_BINDING.into(),
            detail: format!(
                "`{text}` is not an artifact digest; one is `blake3:` followed by 64 lowercase hex digits"
            ),
        })
    }
}

/// The scopes of `capability` without the artifact store's two. Root stays root: what keeps a
/// root grant out is [`refuse_guest`] for a guest's own request, and the store's refusal of a
/// root capability for a request that reaches it any other way.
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

/// The state of one artifact held, as [`ArtifactStore::list`] finds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    /// Its bytes hash to its name; it is this kind.
    Sound(ArtifactKind),
    /// Its bytes no longer hash to its name: it is refused until it is added again.
    Damaged,
}

/// One artifact held: its digest, size in bytes and condition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub digest: ArtifactDigest,
    pub size: u64,
    pub condition: Condition,
}

impl Held {
    /// Its kind, when it is sound.
    pub fn kind(&self) -> Option<ArtifactKind> {
        match self.condition {
            Condition::Sound(kind) => Some(kind),
            Condition::Damaged => None,
        }
    }
}

/// What a file was when its bytes were last checked: a later list with the same size and
/// modification time does not read it again.
#[derive(Clone, Copy)]
struct Checked {
    size: u64,
    modified: Option<SystemTime>,
    kind: ArtifactKind,
}

#[derive(Default)]
struct Marks {
    /// Which apps use which digest: a Delete of one in use is `Conflict`.
    in_use: BTreeMap<ArtifactDigest, BTreeSet<String>>,
    /// The app names mounted from this store: one slot per name.
    slots: BTreeSet<String>,
}

/// A directory of artifacts in the host's state, each file named by its digest.
pub struct ArtifactStore {
    dir: PathBuf,
    max_bytes: usize,
    marks: Mutex<Marks>,
    checked: Mutex<HashMap<ArtifactDigest, Checked>>,
}

impl ArtifactStore {
    /// A store in `dir` (created on first write, owner-only on Unix), with the default size
    /// limit, [`DEFAULT_MAX_ARTIFACT_BYTES`]. Temporary files a crash left in `dir` (this store's
    /// own, `.blake3-{hex}.{pid}.{n}.tmp`) are removed now.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let store = ArtifactStore {
            dir: dir.into(),
            max_bytes: DEFAULT_MAX_ARTIFACT_BYTES,
            marks: Mutex::new(Marks::default()),
            checked: Mutex::new(HashMap::new()),
        };
        store.remove_stale_temporaries();
        store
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

    fn marks(&self) -> MutexGuard<'_, Marks> {
        // No lock is held across anything that can panic, but a guard's drop may run while a
        // panic unwinds: take the marks back rather than panic twice.
        self.marks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn path_of(&self, digest: &ArtifactDigest) -> PathBuf {
        // `parse_digest` admits only `blake3:` and hex, so the name never leaves the directory.
        self.dir.join(digest.as_str().replace(':', "-"))
    }

    fn remove_stale_temporaries(&self) {
        // ambient: fs: lists the host-configured artifact store directory
        #[allow(clippy::disallowed_methods)]
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(".blake3-") && name.ends_with(".tmp") {
                // ambient: fs: removes a temporary file a crash left in the host-configured artifact store directory
                #[allow(clippy::disallowed_methods)]
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    fn too_large(&self, size: u64) -> Result<()> {
        if size > self.max_bytes as u64 {
            return Err(Error::InvalidArgument {
                name: CONTENT_ARG.into(),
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
    /// nothing; a held file damaged on disk is replaced. Returns whether the bytes were written.
    pub fn put(&self, claimed: &ArtifactDigest, bytes: &[u8]) -> Result<bool> {
        parse_digest(claimed.as_str())?;
        self.too_large(bytes.len() as u64)?;
        let actual = ArtifactDigest::of(bytes);
        if &actual != claimed {
            return Err(Error::InvalidArgument {
                name: CONTENT_ARG.into(),
                detail: format!(
                    "the bytes hash to {actual}, not the name {claimed} they were sent to"
                ),
            });
        }
        let kind = ArtifactKind::of(bytes).map_err(|why| Error::InvalidArgument {
            name: CONTENT_ARG.into(),
            detail: format!("{claimed} is refused: {why}"),
        })?;
        let path = self.path_of(claimed);
        // Held already: nothing changes. A held file is hashed here whatever this store
        // remembers of it, so one damaged on disk is replaced.
        if self.get(claimed).is_ok() {
            return Ok(false);
        }
        write_atomically(&self.dir, &path, bytes).map_err(|e| {
            Error::Endpoint(format!(
                "{claimed} could not be written to {} ({e})",
                path.display()
            ))
        })?;
        self.remember(claimed, &path, kind);
        Ok(true)
    }

    fn remember(&self, digest: &ArtifactDigest, path: &Path, kind: ArtifactKind) {
        // ambient: fs: stats one artifact file under the host-configured artifact store directory
        #[allow(clippy::disallowed_methods)]
        if let Ok(meta) = std::fs::metadata(path) {
            self.checked.lock().expect("the checked files").insert(
                digest.clone(),
                Checked {
                    size: meta.len(),
                    modified: meta.modified().ok(),
                    kind,
                },
            );
        }
    }

    fn damaged(&self, digest: &ArtifactDigest, path: &Path) -> Error {
        self.checked
            .lock()
            .expect("the checked files")
            .remove(digest);
        Error::Endpoint(format!(
            "the stored artifact {digest} at {} is damaged: its bytes no longer hash to its name, so it is refused; add it again to replace it",
            path.display()
        ))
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
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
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
        let artifact =
            Artifact::sink(digest.clone(), bytes).map_err(|_| self.damaged(digest, &path))?;
        if let Ok(kind) = ArtifactKind::of(artifact.bytes()) {
            self.remember(digest, &path, kind);
        }
        Ok(artifact)
    }

    /// Whether `digest` is held.
    pub fn exists(&self, digest: &ArtifactDigest) -> bool {
        self.path_of(digest).is_file()
    }

    /// Remove `digest`. `Conflict` naming the app when a mounted app uses it, or is being mounted
    /// from it; `NotFound` when it is not held. The marks stay locked until the file is gone, so
    /// no mount can begin from it in between.
    pub fn delete(&self, digest: &ArtifactDigest) -> Result<()> {
        parse_digest(digest.as_str())?;
        let marks = self.marks();
        if let Some(app) = marks.in_use.get(digest).and_then(|apps| apps.iter().next()) {
            return Err(Error::Conflict(format!(
                "{PREFIX}{digest} is in use by the mounted app `{app}`; point the app at another digest first"
            )));
        }
        let path = self.path_of(digest);
        // ambient: fs: removes one artifact file under the host-configured artifact store directory
        #[allow(clippy::disallowed_methods)]
        let removed = match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(Error::NotFound(format!("{PREFIX}{digest} is not held")))
            }
            Err(e) => Err(Error::Endpoint(format!(
                "{} could not be removed ({e})",
                path.display()
            ))),
        };
        drop(marks);
        self.checked
            .lock()
            .expect("the checked files")
            .remove(digest);
        removed
    }

    /// Digest, size and kind of one artifact (its bytes checked).
    pub fn meta(&self, digest: &ArtifactDigest) -> Result<Held> {
        let artifact = self.get(digest)?;
        Ok(Held {
            digest: digest.clone(),
            size: artifact.bytes().len() as u64,
            condition: Condition::Sound(
                ArtifactKind::of(artifact.bytes()).map_err(Error::Endpoint)?,
            ),
        })
    }

    /// One artifact as a list shows it: `None` when it is not held (deleted meanwhile, or a link
    /// to nothing). Its bytes are read and hashed only when its size or modification time changed
    /// since this store last checked them.
    fn check(&self, digest: &ArtifactDigest) -> Result<Option<Held>> {
        let path = self.path_of(digest);
        // ambient: fs: stats one artifact file under the host-configured artifact store directory
        #[allow(clippy::disallowed_methods)]
        let meta = match std::fs::metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(Error::Endpoint(format!(
                    "{} could not be read ({e})",
                    path.display()
                )))
            }
        };
        let known = self
            .checked
            .lock()
            .expect("the checked files")
            .get(digest)
            .copied();
        if let Some(known) = known {
            if known.size == meta.len() && known.modified == meta.modified().ok() {
                return Ok(Some(Held {
                    digest: digest.clone(),
                    size: known.size,
                    condition: Condition::Sound(known.kind),
                }));
            }
        }
        match self.get(digest) {
            Ok(artifact) => Ok(Some(Held {
                digest: digest.clone(),
                size: artifact.bytes().len() as u64,
                condition: match ArtifactKind::of(artifact.bytes()) {
                    Ok(kind) => Condition::Sound(kind),
                    Err(_) => Condition::Damaged,
                },
            })),
            Err(Error::NotFound(_)) => Ok(None),
            // Damaged, unreadable, or over a limit lowered since: listed, never a failed list.
            Err(_) => Ok(Some(Held {
                digest: digest.clone(),
                size: meta.len(),
                condition: Condition::Damaged,
            })),
        }
    }

    /// Every artifact held, by digest, a damaged one shown as [`Condition::Damaged`]. A file
    /// whose name is not a digest is skipped, and so is one deleted while the list runs. Each
    /// file is read and hashed once, then again only when its size or modification time changes:
    /// a later list costs one `stat` per artifact.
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
                if let Some(one) = self.check(&digest)? {
                    held.push(one);
                }
            }
        }
        held.sort_by(|a, b| a.digest.cmp(&b.digest));
        Ok(held)
    }

    /// Mark `digest` in use by a new slot named `app`; refused when a slot of that name is
    /// mounted from this store.
    fn claim_slot(&self, app: &str, digest: &ArtifactDigest) -> Result<()> {
        let mut marks = self.marks();
        if !marks.slots.insert(app.to_string()) {
            return Err(Error::Conflict(format!(
                "an app named `{app}` is already mounted from this store; replace it, or drop its slot first"
            )));
        }
        marks
            .in_use
            .entry(digest.clone())
            .or_default()
            .insert(app.to_string());
        Ok(())
    }

    /// Claim the slot `app` and mark `digest`, as [`claim_slot`](Self::claim_slot), held by a
    /// guard that gives both back if it is dropped before it is disarmed.
    fn claim_slot_guarded<'a>(
        &'a self,
        app: &'a str,
        digest: &'a ArtifactDigest,
    ) -> Result<MarkGuard<'a>> {
        self.claim_slot(app, digest)?;
        Ok(MarkGuard {
            store: self,
            app,
            digest,
            mark: Mark::Slot,
            armed: true,
        })
    }

    /// Mark `digest` in use by `app`, held by a guard that takes the mark off if it is dropped
    /// before it is disarmed.
    fn pin_guarded<'a>(&'a self, app: &'a str, digest: &'a ArtifactDigest) -> MarkGuard<'a> {
        self.pin(app, digest);
        MarkGuard {
            store: self,
            app,
            digest,
            mark: Mark::Pin,
            armed: true,
        }
    }

    fn release_slot(&self, app: &str, digest: &ArtifactDigest) {
        self.marks().slots.remove(app);
        self.unpin(app, digest);
    }

    fn pin(&self, app: &str, digest: &ArtifactDigest) {
        self.marks()
            .in_use
            .entry(digest.clone())
            .or_default()
            .insert(app.to_string());
    }

    /// Returns whether any app still uses `digest`.
    fn unpin(&self, app: &str, digest: &ArtifactDigest) -> bool {
        let mut marks = self.marks();
        if let Some(apps) = marks.in_use.get_mut(digest) {
            apps.remove(app);
            if apps.is_empty() {
                marks.in_use.remove(digest);
                return false;
            }
            return true;
        }
        false
    }
}

enum Mark {
    /// The app's name and its digest, from [`ArtifactStore::claim_slot`].
    Slot,
    /// The digest only, from [`ArtifactStore::pin`].
    Pin,
}

/// A mark taken before an `await` that may never finish: if the future is dropped (a host's
/// timeout) or the step panics, the drop gives the mark back, so the name can be mounted and the
/// digest deleted again. Disarmed once the step succeeds and the mark is kept.
struct MarkGuard<'a> {
    store: &'a ArtifactStore,
    app: &'a str,
    digest: &'a ArtifactDigest,
    mark: Mark,
    armed: bool,
}

impl MarkGuard<'_> {
    /// Keep the mark: the step succeeded, and its owner now gives it back.
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for MarkGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        match self.mark {
            Mark::Slot => self.store.release_slot(self.app, self.digest),
            Mark::Pin => {
                self.store.unpin(self.app, self.digest);
            }
        }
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

/// The artifact store as a core [`Space`]: `urn:runtime:artifact` (the list) and
/// `urn:runtime:artifact:{digest}` (one artifact), two endpoints, and nothing else.
pub struct ArtifactSpace {
    space: EndpointSpace,
}

impl ArtifactSpace {
    pub fn new(store: Arc<ArtifactStore>) -> Self {
        let atom = UriTemplate::parse(ARTIFACT_PATTERN).expect("a valid template");
        ArtifactSpace {
            space: EndpointSpace::new()
                .bind(
                    Exact::new(ARTIFACT_SET),
                    ListEndpoint {
                        store: Arc::clone(&store),
                    },
                )
                .bind(atom, AtomEndpoint { store }),
        }
    }
}

impl Space for ArtifactSpace {
    fn resolve(&self, request: &Request, scope: &Scope) -> Resolution {
        self.space.resolve(request, scope)
    }

    fn entries(&self) -> Option<Vec<SpaceEntry>> {
        self.space.entries()
    }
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

/// The kernel's floor enforces each verb's declared scope. This checks again that the scope is
/// NAMED: a root capability passes the floor, and would let an app with a root ceiling, called by
/// root, reach the store through a host's alias or a composition.
fn authorize(inv: &Invocation<'_>) -> Result<()> {
    let verb = inv.request.verb;
    let target = inv.request.target.as_str();
    let needed = match verb {
        Verb::Sink | Verb::Delete => ARTIFACT_WRITE,
        _ => ARTIFACT_READ,
    };
    if inv.capability.is_root() {
        return Err(Error::Denied(
            format!(
                "to {} {target} needs {needed} named in the capability; a root capability is not \
                 enough, so that no app reaches the store through an alias or a composition",
                verb_word(verb)
            )
            .into(),
        ));
    }
    if !inv.capability.allows(needed) {
        return Err(Error::Denied(
            format!(
                "to {} {target} needs {needed}, which this capability does not hold",
                verb_word(verb)
            )
            .into(),
        ));
    }
    Ok(())
}

/// Meta is the kernel's, answered from `describe()`; a verb not declared never reaches here
/// past the floor, but is refused in words if it does.
fn undeclared(verb: Verb, target: &str) -> Error {
    Error::Unsupported {
        verb: Some(verb),
        detail: format!("{target} does not answer {verb:?}"),
    }
}

fn json_held(held: &Held) -> serde_json::Value {
    match held.condition {
        Condition::Sound(kind) => serde_json::json!({
            "digest": held.digest.as_str(),
            "size": held.size,
            "kind": kind.as_str(),
        }),
        Condition::Damaged => serde_json::json!({
            "digest": held.digest.as_str(),
            "size": held.size,
            "damaged": "its bytes no longer hash to its name; add it again to replace it",
        }),
    }
}

fn text(body: &'static [u8]) -> Representation {
    Representation::new(ReprType::new("text/plain"), body.to_vec())
}

fn digest_input() -> ArgSpec {
    ArgSpec::new(DIGEST_BINDING)
        .binding()
        .summary(
            "The artifact's name: `blake3:` followed by the 64 lowercase hex digits of the \
             BLAKE3 hash of its bytes.",
        )
        .example(ArtifactDigest::of(b"").as_str())
}

/// `urn:runtime:artifact`: the digest, size and kind of each artifact held.
struct ListEndpoint {
    store: Arc<ArtifactStore>,
}

#[async_trait]
impl Endpoint for ListEndpoint {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        authorize(inv)?;
        match inv.request.verb {
            Verb::Source => Ok(Representation::new(
                ReprType::new("application/json"),
                serde_json::Value::Array(self.store.list()?.iter().map(json_held).collect())
                    .to_string()
                    .into_bytes(),
            )),
            Verb::Exists => Ok(text(b"true")),
            verb => Err(undeclared(verb, ARTIFACT_SET)),
        }
    }

    fn name(&self) -> &str {
        "artifacts"
    }

    fn describe(&self) -> Description {
        Description::new("artifacts")
            .title("The artifacts held")
            .summary(
                "Every artifact this host's store holds: its digest, its size in bytes, and its \
                 kind (component or core module), or why it is damaged.",
            )
            .action(
                ActionSpec::new(Verb::Source)
                    .summary(concat!(
                        "List the artifacts held, as a JSON array.",
                        " The capability must name `urn:cap:runtime:artifact:read`; a root capability is refused."
                    ))
                    .output("application/json")
                    .requires(ARTIFACT_READ),
            )
            .action(
                ActionSpec::new(Verb::Exists)
                    .summary(concat!(
                        "Whether the store is served here: always true.",
                        " The capability must name `urn:cap:runtime:artifact:read`; a root capability is refused."
                    ))
                    .output("text/plain")
                    .requires(ARTIFACT_READ),
            )
    }
}

/// `urn:runtime:artifact:{digest}`: one artifact's bytes.
struct AtomEndpoint {
    store: Arc<ArtifactStore>,
}

impl AtomEndpoint {
    async fn sink(&self, inv: &Invocation<'_>, digest: &ArtifactDigest) -> Result<()> {
        let max = self.store.max_bytes;
        if let Some(ArgRef::Inline(bytes)) = inv.request.args.get(CONTENT_ARG) {
            self.store.too_large(bytes.len() as u64)?;
            self.store.put(digest, bytes)?;
            return Ok(());
        }
        // Any other body is read only up to the limit: past it, reading stops and the Sink is
        // refused, so an oversized body is never held whole.
        let body = inv.content_body(CONTENT_ARG).await?;
        if let Some(len) = body.len_hint() {
            self.store.too_large(len)?;
        }
        let bytes = body.collect(max).await.map_err(|e| match e {
            Error::OverBudget { .. } => Error::InvalidArgument {
                name: CONTENT_ARG.into(),
                detail: format!(
                    "the artifact is more than {max} bytes, over this store's limit of {max} \
                     bytes; reading stopped there"
                ),
            },
            other => other,
        })?;
        self.store.put(digest, &bytes)?;
        Ok(())
    }
}

#[async_trait]
impl Endpoint for AtomEndpoint {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        authorize(inv)?;
        let target = inv.request.target.as_str();
        let digest = parse_digest(
            inv.bindings
                .get(DIGEST_BINDING)
                .unwrap_or_else(|| target.strip_prefix(PREFIX).unwrap_or(target)),
        )?;
        match inv.request.verb {
            Verb::Source => {
                let artifact = self.store.get(&digest)?;
                // Content-addressed: the answer never changes while the host holds it.
                Ok(Representation::new(
                    ReprType::new("application/wasm"),
                    artifact.bytes().to_vec(),
                )
                .cacheable())
            }
            Verb::Exists => Ok(text(if self.store.exists(&digest) {
                b"true"
            } else {
                b"false"
            })),
            Verb::Delete => {
                self.store.delete(&digest)?;
                Ok(text(b""))
            }
            Verb::Sink => {
                self.sink(inv, &digest).await?;
                Ok(text(b""))
            }
            verb => Err(undeclared(verb, target)),
        }
    }

    fn name(&self) -> &str {
        "artifact"
    }

    fn describe(&self) -> Description {
        Description::new("artifact")
            .title("An artifact by digest")
            .summary(
                "A component or core module of this host's own, named by the BLAKE3 digest of \
                 its bytes. Write-once: the bytes under a name never change while it is held. A \
                 compiled form is never stored.",
            )
            .action(
                ActionSpec::new(Verb::Source)
                    .summary(concat!(
                        "Read the artifact's bytes, checked against its digest.",
                        " The capability must name `urn:cap:runtime:artifact:read`; a root capability is refused."
                    ))
                    .input(digest_input())
                    .output("application/wasm")
                    .requires(ARTIFACT_READ),
            )
            .action(
                ActionSpec::new(Verb::Sink)
                    .summary(
                        "Add an artifact. Its bytes must hash to the digest; bytes already held \
                         change nothing. The capability must name \
                         `urn:cap:runtime:artifact:write`; a root capability is refused.",
                    )
                    .input(digest_input())
                    .input(
                        ArgSpec::new(CONTENT_ARG)
                            .summary(
                                "The artifact's bytes: a WebAssembly component or core module, \
                                 or its WAT text, at most the store's size limit.",
                            )
                            .reads_body(),
                    )
                    .output("text/plain")
                    .requires(ARTIFACT_WRITE),
            )
            .action(
                ActionSpec::new(Verb::Exists)
                    .summary(concat!(
                        "Whether the artifact is held: `true` or `false`.",
                        " The capability must name `urn:cap:runtime:artifact:read`; a root capability is refused."
                    ))
                    .input(digest_input())
                    .output("text/plain")
                    .requires(ARTIFACT_READ),
            )
            .action(
                ActionSpec::new(Verb::Delete)
                    .summary(concat!(
                        "Remove the artifact; refused while a mounted app uses it.",
                        " The capability must name `urn:cap:runtime:artifact:write`; a root capability is refused."
                    ))
                    .input(digest_input())
                    .output("text/plain")
                    .requires(ARTIFACT_WRITE),
            )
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

/// One digest mounted: its space, and the endpoints that hang every answer from the app's
/// thread, built once (the kernel remembers a contract by its endpoint's address).
struct Mounted {
    digest: ArtifactDigest,
    space: ComponentSpace,
    threaded: HashMap<usize, Arc<dyn Endpoint>>,
}

/// An endpoint's address: the kernel remembers a contract by it, so a wrapper is built once per
/// endpoint and found again by this key.
pub fn address(endpoint: &Arc<dyn Endpoint>) -> usize {
    Arc::as_ptr(endpoint) as *const () as usize
}

impl Mounted {
    fn new(digest: ArtifactDigest, space: ComponentSpace, thread: &str) -> Self {
        let threaded = space
            .endpoints()
            .map(|inner| {
                let wrapper: Arc<dyn Endpoint> = Arc::new(Threaded {
                    inner: Arc::clone(inner),
                    thread: thread.to_string(),
                });
                (address(inner), wrapper)
            })
            .collect();
        Mounted {
            digest,
            space,
            threaded,
        }
    }
}

/// A mounted app whose artifact a host can replace while it runs: a core [`Space`] answering
/// `urn:runtime:app:{app}:…` from whichever digest it currently points at.
///
/// A replace loads, checks, compiles and projects the new digest first; only then does the name
/// move. A call already resolved holds its endpoint, so it finishes on the old artifact. If any
/// step fails, the old artifact keeps serving and the [`ReplaceError`] names the step. One slot
/// per app name on one store: a second mount of the name is refused while the first is held.
pub struct AppSlot {
    engine: ComponentEngine,
    store: Arc<ArtifactStore>,
    config: AppConfig,
    current: RwLock<Arc<Mounted>>,
    replacing: futures::lock::Mutex<()>,
}

impl AppSlot {
    /// Mount `digest` from `store` as `config.app`. The digest is marked in use before it is
    /// loaded, so a Delete cannot remove it while the mount runs.
    pub async fn mount(
        engine: ComponentEngine,
        store: Arc<ArtifactStore>,
        digest: &ArtifactDigest,
        config: AppConfig,
    ) -> std::result::Result<Self, ReplaceError> {
        let claimed = store
            .claim_slot_guarded(&config.app, digest)
            .map_err(|error| ReplaceError {
                app: config.app.clone(),
                digest: digest.clone(),
                serving: None,
                step: ReplaceStep::Check,
                error: Box::new(error),
            })?;
        // A refusal, a panic or a dropped future all drop `claimed`, which gives the name and the
        // digest back.
        let space = prepare(&engine, &store, digest, &config, None).await?;
        claimed.disarm();
        let thread = thread_of(&config.app);
        Ok(AppSlot {
            current: RwLock::new(Arc::new(Mounted::new(digest.clone(), space, &thread))),
            engine,
            store,
            config,
            replacing: futures::lock::Mutex::new(()),
        })
    }

    pub fn app(&self) -> &str {
        &self.config.app
    }

    fn mounted(&self) -> Arc<Mounted> {
        Arc::clone(&self.current.read().expect("the slot"))
    }

    /// The digest the app runs now.
    pub fn digest(&self) -> ArtifactDigest {
        self.mounted().digest.clone()
    }

    /// The thread every answer of this app hangs from: cut it (`Kernel::cut`) and every cached
    /// answer computed from the app is gone. [`replace_and_cut`](Self::replace_and_cut) does.
    pub fn thread(&self) -> String {
        thread_of(&self.config.app)
    }

    /// Point the app at `digest`, leaving every answer a kernel cached from the old artifact in
    /// place, and the kernel's list of actions as it was: a host serving through a kernel calls
    /// [`replace_and_cut`](Self::replace_and_cut) instead. See [`AppSlot`] for the steps.
    pub async fn replace(
        &self,
        digest: &ArtifactDigest,
    ) -> std::result::Result<ReplaceReport, ReplaceError> {
        let _one_at_a_time = self.replacing.lock().await;
        self.replace_locked(digest).await
    }

    // The caller holds `replacing` through the swap and any associated kernel cuts.
    async fn replace_locked(
        &self,
        digest: &ArtifactDigest,
    ) -> std::result::Result<ReplaceReport, ReplaceError> {
        let from = self.digest();
        let moving = &from != digest;
        let started = Instant::now();
        // Marked before the load, so a Delete cannot remove it while it is prepared. A refusal,
        // a panic or a dropped future drop the guard, which takes the mark off again.
        let pinned = moving.then(|| self.store.pin_guarded(&self.config.app, digest));
        let space = prepare(&self.engine, &self.store, digest, &self.config, Some(&from)).await?;
        if let Some(pinned) = pinned {
            pinned.disarm();
        }
        let prepared_in = started.elapsed();
        let mounted = Arc::new(Mounted::new(digest.clone(), space, &self.thread()));
        *self.current.write().expect("the slot") = mounted;
        if moving && !self.store.unpin(&self.config.app, &from) {
            // What was compiled from the old artifact is cut; the host's disk cache keeps it.
            self.engine.forget(&from);
        }
        Ok(ReplaceReport {
            from,
            to: digest.clone(),
            prepared_in,
        })
    }

    /// [`replace`](Self::replace), then cut answers cached from the old artifact and answers
    /// that depended on a newly served name being missing. Tell the kernel its bindings changed,
    /// so its list of actions names the new artifact's.
    pub async fn replace_and_cut(
        &self,
        digest: &ArtifactDigest,
        kernel: &Kernel,
    ) -> std::result::Result<ReplaceReport, ReplaceError> {
        let _one_at_a_time = self.replacing.lock().await;
        let report = self.replace_locked(digest).await?;
        kernel.cut(self.thread());
        for urn in self.mounted().space.urns() {
            kernel.cut(urn);
        }
        kernel.bindings_changed();
        Ok(report)
    }
}

fn thread_of(app: &str) -> String {
    format!("urn:runtime:app:{app}")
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
    #[cfg(test)]
    tests::interrupt(&config.app).await;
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
/// Every other method passes through, so nothing the inner endpoint reports is lost.
pub struct Threaded {
    inner: Arc<dyn Endpoint>,
    thread: String,
}

impl Threaded {
    /// `inner`, with every answer hanging from `thread`.
    pub fn new(inner: Arc<dyn Endpoint>, thread: impl Into<String>) -> Threaded {
        Threaded {
            inner,
            thread: thread.into(),
        }
    }
}

#[async_trait]
impl Endpoint for Threaded {
    async fn invoke(&self, inv: &Invocation<'_>) -> Result<Representation> {
        inv.depends_on(self.thread.clone());
        self.inner.invoke(inv).await
    }

    async fn invoke_body(&self, inv: &Invocation<'_>) -> Result<Representation<ikigai_core::Body>> {
        inv.depends_on(self.thread.clone());
        self.inner.invoke_body(inv).await
    }

    fn name(&self) -> &str {
        self.inner.name()
    }

    fn describe(&self) -> Description {
        self.inner.describe()
    }

    fn is_limiter(&self) -> bool {
        self.inner.is_limiter()
    }

    fn forwards(&self) -> Option<ikigai_core::Forward> {
        self.inner.forwards()
    }

    fn meta_failure(&self) -> Option<Error> {
        self.inner.meta_failure()
    }

    fn confinement(&self) -> Option<ikigai_core::Topology> {
        self.inner.confinement()
    }
}

impl Space for AppSlot {
    fn resolve(&self, request: &Request, scope: &Scope) -> Resolution {
        // The mount is taken under the lock and the lock let go: a call resolved now holds the
        // old endpoint (and its compiled component) to the end, whatever a replace does.
        let mounted = self.mounted();
        mounted.space.resolve(request, scope).map_endpoint(|inner| {
            match mounted.threaded.get(&address(&inner)) {
                Some(threaded) => Arc::clone(threaded),
                None => Arc::new(Threaded {
                    inner,
                    thread: self.thread(),
                }),
            }
        })
    }

    fn entries(&self) -> Option<Vec<SpaceEntry>> {
        self.mounted().space.entries()
    }
}

impl Drop for AppSlot {
    fn drop(&mut self) {
        let digest = self.digest();
        self.store.release_slot(&self.config.app, &digest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ikigai_core::Bindings;
    use ikigai_runtime::HostResolver;

    use crate::component::World;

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

    /// An endpoint that overrides every defaulted method, so a wrapper that dropped one shows.
    struct Loud;

    #[async_trait]
    impl Endpoint for Loud {
        async fn invoke(&self, _inv: &Invocation<'_>) -> Result<Representation> {
            Ok(Representation::new(
                ReprType::new("text/plain"),
                b"plain".to_vec(),
            ))
        }

        async fn invoke_body(
            &self,
            _inv: &Invocation<'_>,
        ) -> Result<Representation<ikigai_core::Body>> {
            Ok(Representation::new(ReprType::new("text/plain"), b"body".to_vec()).into_body())
        }

        fn name(&self) -> &str {
            "loud"
        }

        fn describe(&self) -> Description {
            Description::new("loud").title("Loud")
        }

        fn is_limiter(&self) -> bool {
            true
        }

        fn forwards(&self) -> Option<ikigai_core::Forward> {
            Some(ikigai_core::Forward::new(
                "next",
                ikigai_core::Iri::parse("urn:next").unwrap(),
            ))
        }

        fn meta_failure(&self) -> Option<Error> {
            Some(Error::Endpoint("loud".into()))
        }

        fn confinement(&self) -> Option<ikigai_core::Topology> {
            Some(ikigai_core::Topology::new(ikigai_core::SpaceKind::Opaque))
        }
    }

    #[test]
    fn the_threaded_wrapper_passes_every_endpoint_method_through() {
        let threaded = Threaded {
            inner: Arc::new(Loud),
            thread: "urn:runtime:app:web".into(),
        };
        assert_eq!(threaded.name(), "loud");
        assert_eq!(threaded.describe().title, "Loud");
        assert!(threaded.is_limiter());
        assert_eq!(threaded.forwards(), Loud.forwards());
        assert!(threaded.meta_failure().is_some());
        assert_eq!(threaded.confinement(), Loud.confinement());
        let request = request("urn:runtime:app:web:v:version");
        let (bindings, capability) = (Bindings::new(), Capability::root());
        let inv = Invocation::detached(&request, &bindings, &capability);
        let body = futures::executor::block_on(threaded.invoke_body(&inv)).unwrap();
        assert_eq!(body.bytes.as_bytes().unwrap().as_ref(), b"body");
        let plain = futures::executor::block_on(threaded.invoke(&inv)).unwrap();
        assert_eq!(plain.bytes, b"plain");
    }

    #[test]
    fn every_contract_the_store_declares_is_valid() {
        let store = Arc::new(ArtifactStore::new(
            std::env::temp_dir().join("never-written"),
        ));
        AtomEndpoint {
            store: Arc::clone(&store),
        }
        .describe()
        .validate()
        .unwrap();
        ListEndpoint { store }.describe().validate().unwrap();
    }

    /// What [`prepare`] does first for an app named here, so a test can stop a mount or a
    /// replace while it holds its marks: no fixture's `describe` can pause.
    #[derive(Clone, Copy)]
    enum Interrupt {
        /// Never finish: the caller drops the future, as a host's timeout does.
        Pause,
        /// Panic, as a step that panics does.
        Panic,
    }

    static INTERRUPTS: Mutex<BTreeMap<String, Interrupt>> = Mutex::new(BTreeMap::new());

    fn interrupt_app(app: &str, how: Option<Interrupt>) {
        let mut interrupts = INTERRUPTS.lock().unwrap_or_else(|e| e.into_inner());
        match how {
            Some(how) => interrupts.insert(app.to_string(), how),
            None => interrupts.remove(app),
        };
    }

    pub(super) async fn interrupt(app: &str) {
        let how = INTERRUPTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(app)
            .copied();
        match how {
            Some(Interrupt::Pause) => futures::future::pending::<()>().await,
            Some(Interrupt::Panic) => panic!("the test panics the mount of `{app}`"),
            None => {}
        }
    }

    fn component(n: u32) -> Vec<u8> {
        wat::parse_str(format!(
            r#"(component
    (core module $m (func (export "version") (result i32) i32.const {n}))
    (core instance $i (instantiate $m))
    (func $version (result u32) (canon lift (core func $i "version")))
    (instance $v (export "version" (func $version)))
    (export "acme:v/v" (instance $v))
)"#
        ))
        .expect("a component")
    }

    fn marked_store(name: &str) -> Arc<ArtifactStore> {
        let dir = std::env::temp_dir().join(format!(
            "ikigai-artifacts-unit-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        Arc::new(ArtifactStore::new(dir))
    }

    fn engine() -> ComponentEngine {
        ComponentEngine::new(ikigai_runtime::Limits::fuel(u64::MAX)).expect("an engine")
    }

    /// Poll `future` once: it must be waiting, inside `prepare`.
    fn poll_once<F: std::future::Future>(future: &mut std::pin::Pin<Box<F>>) {
        let waker = futures::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        assert!(future.as_mut().poll(&mut cx).is_pending(), "it waits");
    }

    fn assert_unmarked(store: &ArtifactStore, app: &str, digest: &ArtifactDigest) {
        let marks = store.marks();
        assert!(
            !marks.slots.contains(app),
            "the name `{app}` is still claimed"
        );
        assert!(
            !marks.in_use.contains_key(digest),
            "{digest} is still marked in use"
        );
    }

    #[test]
    fn a_mount_dropped_partway_gives_back_its_name_and_digest() {
        let store = marked_store("dropped-mount");
        let digest = ArtifactDigest::of(&component(1));
        store.put(&digest, &component(1)).unwrap();
        interrupt_app("dropped", Some(Interrupt::Pause));
        let mut mount = Box::pin(AppSlot::mount(
            engine(),
            Arc::clone(&store),
            &digest,
            AppConfig::new("dropped", World::Endpoint),
        ));
        poll_once(&mut mount);
        // Partway, the name and the digest are held: a Delete is refused.
        assert!(matches!(store.delete(&digest), Err(Error::Conflict(_))));
        drop(mount);
        assert_unmarked(&store, "dropped", &digest);
        interrupt_app("dropped", None);
        // The name mounts again, and once that slot is gone the digest can be deleted.
        let slot = futures::executor::block_on(AppSlot::mount(
            engine(),
            Arc::clone(&store),
            &digest,
            AppConfig::new("dropped", World::Endpoint),
        ))
        .expect("mounts again");
        drop(slot);
        store.delete(&digest).expect("deleted");
    }

    #[test]
    fn a_mount_that_panics_gives_back_its_name_and_digest() {
        use futures::FutureExt as _;
        let store = marked_store("panicked-mount");
        let digest = ArtifactDigest::of(&component(1));
        store.put(&digest, &component(1)).unwrap();
        interrupt_app("panicked", Some(Interrupt::Panic));
        let mount = std::panic::AssertUnwindSafe(AppSlot::mount(
            engine(),
            Arc::clone(&store),
            &digest,
            AppConfig::new("panicked", World::Endpoint),
        ))
        .catch_unwind();
        assert!(futures::executor::block_on(mount).is_err(), "it panicked");
        interrupt_app("panicked", None);
        assert_unmarked(&store, "panicked", &digest);
        store.delete(&digest).expect("deleted");
    }

    #[test]
    fn a_replace_dropped_partway_or_panicking_takes_its_mark_off_the_new_digest() {
        use futures::FutureExt as _;
        let store = marked_store("dropped-replace");
        let first = ArtifactDigest::of(&component(1));
        store.put(&first, &component(1)).unwrap();
        let next = ArtifactDigest::of(&component(2));
        store.put(&next, &component(2)).unwrap();
        let slot = futures::executor::block_on(AppSlot::mount(
            engine(),
            Arc::clone(&store),
            &first,
            AppConfig::new("replaced", World::Endpoint),
        ))
        .expect("mounted");

        interrupt_app("replaced", Some(Interrupt::Pause));
        let mut replace = Box::pin(slot.replace(&next));
        poll_once(&mut replace);
        assert!(matches!(store.delete(&next), Err(Error::Conflict(_))));
        drop(replace);
        assert!(!store.marks().in_use.contains_key(&next), "still marked");

        interrupt_app("replaced", Some(Interrupt::Panic));
        let replace = std::panic::AssertUnwindSafe(slot.replace(&next)).catch_unwind();
        assert!(futures::executor::block_on(replace).is_err(), "it panicked");
        interrupt_app("replaced", None);
        assert!(!store.marks().in_use.contains_key(&next), "still marked");

        // The old app still serves from its own mark, and the new digest can go.
        assert_eq!(slot.digest(), first);
        assert!(matches!(store.delete(&first), Err(Error::Conflict(_))));
        store.delete(&next).expect("deleted");
    }

    /// Under a root capability `urn:kernel:actions` offers the store's verbs, and the store then
    /// refuses root: each verb's summary says so, naming the scope it needs.
    #[test]
    fn every_verb_says_its_scope_must_be_named_and_root_is_refused() {
        let store = Arc::new(ArtifactStore::new(
            std::env::temp_dir().join("never-written"),
        ));
        let atom = AtomEndpoint {
            store: Arc::clone(&store),
        }
        .describe();
        let list = ListEndpoint { store }.describe();
        let actions: Vec<_> = atom.actions.iter().chain(list.actions.iter()).collect();
        assert_eq!(actions.len(), 6);
        for action in actions {
            let [scope] = action.requires.as_slice() else {
                panic!("{:?} requires one scope", action.verb);
            };
            assert!(
                action.summary.contains(&format!("must name `{scope}`")),
                "{:?}: {}",
                action.verb,
                action.summary
            );
            assert!(
                action.summary.ends_with("a root capability is refused."),
                "{:?}: {}",
                action.verb,
                action.summary
            );
        }
    }
}
