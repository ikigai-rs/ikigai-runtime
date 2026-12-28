//! **The host**: the apps a declaration names, mounted into one kernel, and replaced live.
//!
//! A changed declaration is validated WHOLE before anything moves: it is parsed, every app that
//! changed is loaded from the store, checked, compiled, bound and projected, every endpoint is
//! registered, and core builds the routes over them. Only then is the kernel's root swapped, the
//! answers of every app that changed or left are cut, and the kernel told its bindings changed.
//! A declaration that fails any step leaves every running app as it was.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use ikigai_core::Result;
use ikigai_core::{
    build, Description, Endpoint, Fallback, Invocation, Iri, Kernel, Registry, Representation,
    Request, Resolution, Scope, Space, SpaceEntry, Verb,
};
use ikigai_runtime::{Capability, Error, Limits};
use ikigai_runtime_wasmtime::component::{AppConfig, ComponentEngine, ComponentSpace};
use ikigai_runtime_wasmtime::{ArtifactKind, ArtifactStore};

use crate::declaration::{
    parse, plain_error, AppDeclaration, DeclError, Declaration, MAX_DECLARATION_BYTES,
};
use crate::grants::{holds, ConfigGrants};

/// The fuel ceiling of every call the host serves: an engine without one is refused (R-D10).
pub const FUEL_CEILING: u64 = 10_000_000_000;

/// Where a line of the host's log goes.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// A log that writes each line to standard error.
pub fn stderr_log() -> Log {
    Arc::new(|line: &str| eprintln!("ikigai-runtime: {line}"))
}

/// One app running: what it was mounted from, and its space.
struct RunningApp {
    declaration: AppDeclaration,
    holds: Capability,
    space: Arc<AppSpace>,
}

/// What a declaration became once every step passed: ready to swap in.
pub struct Prepared {
    declaration: Declaration,
    apps: BTreeMap<String, Arc<RunningApp>>,
    root: Arc<dyn Space>,
    /// What changed, one plain line each.
    pub changes: Vec<String>,
    /// The apps whose answers are cut when this is applied.
    cut: BTreeSet<String>,
}

/// The host: the kernel the socket serves, and the apps in it.
pub struct Host {
    engine: ComponentEngine,
    store: Arc<ArtifactStore>,
    grants: ConfigGrants,
    root: Arc<SwapSpace>,
    kernel: Arc<Kernel>,
    running: Mutex<BTreeMap<String, Arc<RunningApp>>>,
    log: Log,
}

impl Host {
    /// A host with no apps, over `store` and the config home's `grants`.
    pub fn new(
        store: Arc<ArtifactStore>,
        grants: ConfigGrants,
        log: Log,
    ) -> std::result::Result<Host, String> {
        let engine = ComponentEngine::new(Limits::fuel(FUEL_CEILING))
            .map_err(|e| format!("the component engine cannot start: {e}"))?;
        let root = Arc::new(SwapSpace {
            current: RwLock::new(Arc::new(Fallback::new(Vec::new()))),
            arrangement: RwLock::new(None),
        });
        let kernel = Arc::new(Kernel::new(Arc::clone(&root) as Arc<dyn Space>));
        Ok(Host {
            engine,
            store,
            grants,
            root,
            kernel,
            running: Mutex::new(BTreeMap::new()),
            log,
        })
    }

    /// The kernel the host serves: share it with the socket.
    pub fn kernel(&self) -> Arc<Kernel> {
        Arc::clone(&self.kernel)
    }

    /// The config home's grants the host was started with.
    pub fn grants(&self) -> &ConfigGrants {
        &self.grants
    }

    /// The apps running now, each with the digest it runs.
    pub fn running(&self) -> BTreeMap<String, String> {
        self.running
            .lock()
            .expect("the apps")
            .iter()
            .map(|(name, app)| (name.clone(), app.declaration.artifact.to_string()))
            .collect()
    }

    /// The capability `app` holds before any caller, if it runs.
    pub fn holding(&self, app: &str) -> Option<Capability> {
        self.running
            .lock()
            .expect("the apps")
            .get(app)
            .map(|a| a.holds.clone())
    }

    /// Validate `turtle` whole: parse it and prepare every app that changed. Nothing moves.
    pub async fn prepare(&self, turtle: &str) -> std::result::Result<Prepared, String> {
        let declaration = parse(turtle).map_err(|e| e.to_string())?;
        self.prepare_declaration(declaration).await
    }

    async fn prepare_declaration(
        &self,
        declaration: Declaration,
    ) -> std::result::Result<Prepared, String> {
        let running = self.running.lock().expect("the apps").clone();
        let mut apps = BTreeMap::new();
        let mut changes = Vec::new();
        let mut cut = BTreeSet::new();
        for (name, app) in &declaration.apps {
            let holding = holds(self.grants.of(name), &app.ceiling);
            if let Some(old) = running.get(name) {
                if old.declaration == *app && old.holds == holding {
                    apps.insert(name.clone(), Arc::clone(old));
                    continue;
                }
                changes.push(describe_change(&old.declaration, app, &old.holds, &holding));
                cut.insert(name.clone());
            } else {
                changes.push(format!("app {name} added, running {}", app.artifact));
            }
            let space = self.mount(app, holding.clone()).await?;
            apps.insert(
                name.clone(),
                Arc::new(RunningApp {
                    declaration: app.clone(),
                    holds: holding,
                    space,
                }),
            );
        }
        for name in running.keys() {
            if !declaration.apps.contains_key(name) {
                changes.push(format!("app {name} removed"));
                cut.insert(name.clone());
            }
        }

        let mut layers: Vec<Arc<dyn Space>> = Vec::new();
        if let Some(arrangement) = &declaration.arrangement {
            let mut registry = Registry::new();
            for app in apps.values() {
                for endpoint in app.space.threaded.values() {
                    registry
                        .register(Arc::clone(endpoint))
                        .map_err(|e| DeclError::Arrangement(e).to_string())?;
                }
            }
            let routes = build(arrangement, &registry).map_err(|e| {
                let unknown = matches!(e, ikigai_core::DeclarationError::UnknownEndpoint { .. });
                let mut said = DeclError::Arrangement(e).to_string();
                if unknown {
                    let names: Vec<&str> = registry.ids().collect();
                    said += &format!(". The apps' endpoints are named: {}", names.join(", "));
                }
                said
            })?;
            layers.push(routes);
        }
        for app in apps.values() {
            layers.push(Arc::clone(&app.space) as Arc<dyn Space>);
        }
        if declaration.arrangement != self.root.arrangement() {
            changes.push("the routes changed".to_string());
        }
        Ok(Prepared {
            declaration,
            apps,
            root: Arc::new(Fallback::new(layers)),
            changes,
            cut,
        })
    }

    /// Swap `prepared` in: the root moves, then the answers of every app that changed or left
    /// are cut, and the kernel renews its list of actions.
    pub fn apply(&self, prepared: Prepared) -> Vec<String> {
        *self.root.current.write().expect("the root") = prepared.root;
        *self.root.arrangement.write().expect("the routes") = prepared.declaration.arrangement;
        *self.running.lock().expect("the apps") = prepared.apps;
        for app in &prepared.cut {
            self.kernel.cut(thread_of(app));
        }
        self.kernel.bindings_changed();
        prepared.changes
    }

    /// Validate and apply `turtle`; on a refusal nothing moves and the reason is returned.
    pub async fn load(&self, turtle: &str) -> std::result::Result<Vec<String>, String> {
        let prepared = self.prepare(turtle).await?;
        Ok(self.apply(prepared))
    }

    /// The lines said once at start: an app the config home grants with no declaration, and a
    /// declared app with no grant.
    pub fn start_notes(&self, declaration: &Declaration) -> Vec<String> {
        start_notes(&self.grants, declaration)
    }

    async fn mount(
        &self,
        app: &AppDeclaration,
        holding: Capability,
    ) -> std::result::Result<Arc<AppSpace>, String> {
        let refuse = |step: &str, e: &Error| {
            format!(
                "app {} was not started from {}: the {step} step failed: {}",
                app.name,
                app.artifact,
                plain_error(e)
            )
        };
        let artifact = self
            .store
            .get(&app.artifact)
            .map_err(|e| refuse("load", &e))?;
        match ArtifactKind::of(artifact.bytes()) {
            Ok(ArtifactKind::Component) => {}
            Ok(ArtifactKind::CoreModule) => {
                return Err(format!(
                    "app {} was not started from {}: it is a core module, and a declared app is a component",
                    app.name, app.artifact
                ))
            }
            Err(why) => {
                return Err(format!(
                    "app {} was not started from {}: {why}",
                    app.name, app.artifact
                ))
            }
        }
        let bindings = app.bindings().map_err(|e| refuse("bind", &e))?;
        let mut config = AppConfig::new(app.name.clone(), app.world)
            .ceiling(holding)
            .bindings(bindings);
        for urn in &app.writes {
            config = config.sink(urn.clone());
        }
        if app.pure {
            config = config.pure();
        }
        let space = self
            .engine
            .mount(&artifact, config)
            .await
            .map_err(|e| refuse("mount", &e))?;
        Ok(Arc::new(AppSpace::new(space, thread_of(&app.name))))
    }
}

fn describe_change(
    old: &AppDeclaration,
    new: &AppDeclaration,
    old_holds: &Capability,
    new_holds: &Capability,
) -> String {
    let mut what = Vec::new();
    if old.artifact != new.artifact {
        what.push(format!("now runs {} (was {})", new.artifact, old.artifact));
    }
    if old.world != new.world {
        what.push("its world changed".to_string());
    }
    if old.imports != new.imports {
        what.push("its import bindings changed".to_string());
    }
    if old.writes != new.writes {
        what.push("its writes changed".to_string());
    }
    if old.pure != new.pure {
        what.push("whether it is pure changed".to_string());
    }
    if old_holds != new_holds {
        what.push("what it holds changed".to_string());
    }
    if what.is_empty() {
        what.push("its declaration changed".to_string());
    }
    format!("app {}: {}", new.name, what.join("; "))
}

/// The notes said once at start (see [`Host::start_notes`]).
pub fn start_notes(grants: &ConfigGrants, declaration: &Declaration) -> Vec<String> {
    let mut notes = Vec::new();
    for app in grants.apps.keys() {
        if !declaration.apps.contains_key(app) {
            notes.push(format!(
                "note: app {app} has a grant in the config home but no declaration, so it does not run"
            ));
        }
    }
    for app in declaration.apps.keys() {
        if grants.of(app).is_none() {
            notes.push(format!(
                "note: app {app} is declared but has no grant in the config home, so it runs with none"
            ));
        }
    }
    notes
}

/// The thread every answer of `app` hangs from.
pub fn thread_of(app: &str) -> String {
    format!("urn:runtime:app:{app}")
}

/// The kernel's root: whatever the last applied declaration built.
struct SwapSpace {
    current: RwLock<Arc<dyn Space>>,
    /// The routes it was built from, to tell whether a new declaration changes them.
    arrangement: RwLock<Option<ikigai_core::Topology>>,
}

impl SwapSpace {
    fn arrangement(&self) -> Option<ikigai_core::Topology> {
        self.arrangement.read().expect("the routes").clone()
    }
}

impl Space for SwapSpace {
    fn resolve(&self, request: &Request, scope: &Scope) -> Resolution {
        let current = Arc::clone(&self.current.read().expect("the root"));
        current.resolve(request, scope)
    }

    fn entries(&self) -> Option<Vec<SpaceEntry>> {
        Arc::clone(&self.current.read().expect("the root")).entries()
    }
}

/// One app's projected endpoints, each answer hanging from the app's thread so a change can cut
/// what the old mount computed.
struct AppSpace {
    space: ComponentSpace,
    threaded: HashMap<usize, Arc<dyn Endpoint>>,
}

fn address(endpoint: &Arc<dyn Endpoint>) -> usize {
    Arc::as_ptr(endpoint) as *const () as usize
}

impl AppSpace {
    fn new(space: ComponentSpace, thread: String) -> AppSpace {
        let threaded = space
            .endpoints()
            .map(|inner| {
                let wrapper: Arc<dyn Endpoint> = Arc::new(Threaded {
                    inner: Arc::clone(inner),
                    thread: thread.clone(),
                });
                (address(inner), wrapper)
            })
            .collect();
        AppSpace { space, threaded }
    }
}

impl Space for AppSpace {
    fn resolve(&self, request: &Request, scope: &Scope) -> Resolution {
        self.space.resolve(request, scope).map_endpoint(|inner| {
            match self.threaded.get(&address(&inner)) {
                Some(threaded) => Arc::clone(threaded),
                None => inner,
            }
        })
    }

    fn entries(&self) -> Option<Vec<SpaceEntry>> {
        self.space.entries()
    }
}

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

/// **The declaration file, read through a kernel** as a bound file: `urn:file:{name}` served by
/// ikigai-fs from the file's directory, under a capability that reads that directory only.
pub struct DeclarationFile {
    kernel: Kernel,
    iri: Iri,
    capability: Capability,
    path: PathBuf,
}

impl DeclarationFile {
    /// Bind `path`. Its directory is the jail; the file is read by name inside it, so a file
    /// replaced by a rename is read anew.
    pub fn bind(path: &Path) -> std::result::Result<DeclarationFile, String> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("{} names no file", path.display()))?;
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let dir = dir
            .canonicalize()
            .map_err(|e| format!("the directory of {} cannot be opened: {e}", path.display()))?;
        let kernel = Kernel::new(Arc::new(ikigai_fs::space(dir.clone())));
        let iri = Iri::parse(format!("urn:file:{}", ikigai_fs::encode_file_path(name)))
            .map_err(|e| format!("{} cannot be named as a file: {e}", path.display()))?;
        let capability = Capability::scoped([format!("urn:cap:fs:read:{}", dir.display())]);
        Ok(DeclarationFile {
            kernel,
            iri,
            capability,
            path: path.to_path_buf(),
        })
    }

    /// The path it was bound from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read the file whole, refusing one past [`MAX_DECLARATION_BYTES`] or not UTF-8.
    pub async fn read(&self) -> std::result::Result<String, String> {
        let repr = self
            .kernel
            .issue(
                Request::new(Verb::Source, self.iri.clone()),
                &self.capability,
            )
            .await
            .map_err(|e| {
                format!(
                    "{} cannot be read: {}",
                    self.path.display(),
                    plain_error(&e)
                )
            })?;
        if repr.bytes.len() > MAX_DECLARATION_BYTES {
            return Err(format!(
                "{} is refused whole: it is larger than {MAX_DECLARATION_BYTES} bytes",
                self.path.display()
            ));
        }
        String::from_utf8(repr.bytes)
            .map_err(|_| format!("{} is not UTF-8 text", self.path.display()))
    }
}

/// **The watch**: read the file, and when its bytes changed, validate and apply it. A refusal
/// is logged once, until the file changes again.
pub struct Watch {
    file: DeclarationFile,
    last: Option<blake3::Hash>,
    /// Bytes read once but not yet twice: a file still being written is not applied.
    pending: Option<blake3::Hash>,
    last_problem: Option<String>,
}

impl Watch {
    /// Watch `file`, whose current contents the host already runs (`applied`).
    pub fn new(file: DeclarationFile, applied: &str) -> Watch {
        Watch {
            file,
            last: Some(blake3::hash(applied.as_bytes())),
            pending: None,
            last_problem: None,
        }
    }

    /// Look once. Returns what changed when a new declaration was applied. A change is applied
    /// on the second look that reads the same bytes, so a half-written file never is.
    pub async fn poll(&mut self, host: &Host) -> Option<Vec<String>> {
        let text = match self.file.read().await {
            Ok(text) => text,
            Err(problem) => {
                self.say_once(host, problem);
                return None;
            }
        };
        let hash = blake3::hash(text.as_bytes());
        if self.last == Some(hash) {
            self.pending = None;
            return None;
        }
        // Settled: the same bytes on two looks in a row. A file written in place is read partway
        // through its write, and a partial file can parse (an empty one is a declaration with no
        // apps), so a change is applied only once it reads the same twice.
        if self.pending != Some(hash) {
            self.pending = Some(hash);
            return None;
        }
        self.pending = None;
        self.last = Some(hash);
        match host.load(&text).await {
            Ok(changes) => {
                self.last_problem = None;
                let path = self.file.path().display().to_string();
                if changes.is_empty() {
                    (host.log)(&format!("reloaded {path}: nothing changed"));
                } else {
                    (host.log)(&format!("reloaded {path}: {}", changes.join("; ")));
                }
                Some(changes)
            }
            Err(problem) => {
                self.say_once(
                    host,
                    format!(
                        "{} was not applied, and the running apps are as they were: {problem}",
                        self.file.path().display()
                    ),
                );
                None
            }
        }
    }

    fn say_once(&mut self, host: &Host, problem: String) {
        if self.last_problem.as_deref() != Some(problem.as_str()) {
            (host.log)(&problem);
            self.last_problem = Some(problem);
        }
    }
}
