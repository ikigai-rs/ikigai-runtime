//! **The host**: the apps a declaration names, mounted into one kernel, and replaced live.
//!
//! A changed declaration is validated WHOLE before anything moves: it is parsed, every app that
//! changed is loaded from the store, checked, compiled, bound and projected, every endpoint is
//! registered, and core builds the routes over them. Only then is the kernel's root swapped, the
//! answers of every app that changed or left are cut, every name a new mount answers is cut, and
//! the kernel is told its bindings changed.
//! A declaration that fails any step leaves every running app as it was.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use ikigai_core::{
    build, Endpoint, Fallback, Iri, Kernel, Registry, Request, Resolution, Scope, Space,
    SpaceEntry, Verb,
};
use ikigai_runtime::{Capability, Error, Limits};
use ikigai_runtime_wasmtime::component::{AppConfig, ComponentEngine, ComponentSpace};
use ikigai_runtime_wasmtime::{address, ArtifactKind, ArtifactStore, Threaded};

use crate::declaration::{
    escape, parse, plain_error, AppDeclaration, DeclError, Declaration, MAX_DECLARATION_BYTES,
};
use crate::grants::{holds, ConfigGrants};

/// The fuel ceiling of every call the host serves: an engine without one is refused (R-D10).
pub const FUEL_CEILING: u64 = 10_000_000_000;

/// Where a line of the host's log goes.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// A log that writes each line to standard error.
pub fn stderr_log() -> Log {
    Arc::new(|line: &str| eprintln!("ikigai-runtime: {}", escape(line)))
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
    /// Whether the routes changed: then every answer a route or an app gave is cut, since a
    /// route may now lead elsewhere or shadow an app's own name.
    routes_changed: bool,
    /// Notes said once, when it is applied: an app added with no grant.
    pub notes: Vec<String>,
}

/// Why a declaration was not applied, and whether to try the same file again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// One plain sentence.
    pub reason: String,
    /// The step that failed was loading an artifact from the store: adding it may be all it
    /// takes, so the same file is tried again on the next look.
    pub retry: bool,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl From<String> for Refusal {
    fn from(reason: String) -> Refusal {
        Refusal {
            reason,
            retry: false,
        }
    }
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
        // With core's Meta renderer, so a caller can read an app's contract (and
        // `urn:kernel:catalog`) and call it by its named arguments.
        let kernel = Arc::new(Kernel::with_meta_renderer(
            Arc::clone(&root) as Arc<dyn Space>,
            Arc::new(ikigai_vocab::TurtleRenderer),
        ));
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
    pub async fn prepare(&self, turtle: &str) -> std::result::Result<Prepared, Refusal> {
        let declaration = parse(turtle).map_err(|e| e.to_string())?;
        self.prepare_declaration(declaration).await
    }

    async fn prepare_declaration(
        &self,
        declaration: Declaration,
    ) -> std::result::Result<Prepared, Refusal> {
        let running = self.running.lock().expect("the apps").clone();
        let mut apps = BTreeMap::new();
        let mut changes = Vec::new();
        let mut notes = Vec::new();
        let mut cut = BTreeSet::new();
        // Every artifact is looked for before any app is mounted: a mount runs guest code (the
        // `describe()` of an endpoint-api component), which a missing artifact elsewhere in the
        // file would otherwise have run again on every look until it is added.
        for (name, app) in &declaration.apps {
            if let Some(old) = running.get(name) {
                if old.declaration.artifact == app.artifact {
                    continue;
                }
            }
            if let Err(e) = self.store.meta(&app.artifact) {
                return Err(Refusal {
                    reason: format!(
                        "app {} was not started from {}: the load step failed: {}",
                        app.name,
                        app.artifact,
                        plain_error(&e)
                    ),
                    retry: true,
                });
            }
        }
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
                if !running.is_empty() && self.grants.of(name).is_none() {
                    notes.push(format!(
                        "note: app {name} is declared but has no grant in the config home, so it runs with none"
                    ));
                }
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
            layers.push(Arc::new(RoutesSpace { inner: routes }));
        }
        for app in apps.values() {
            layers.push(Arc::clone(&app.space) as Arc<dyn Space>);
        }
        let routes_changed = declaration.arrangement != self.root.arrangement();
        if routes_changed {
            changes.push("the routes changed".to_string());
        }
        Ok(Prepared {
            declaration,
            apps,
            root: Arc::new(Fallback::new(layers)),
            changes,
            cut,
            routes_changed,
            notes,
        })
    }

    /// Swap `prepared` in: the root moves, then the answers of every app that changed or left
    /// are cut, and the kernel renews its list of actions.
    pub fn apply(&self, prepared: Prepared) -> Vec<String> {
        for note in &prepared.notes {
            (self.log)(&escape(note));
        }
        *self.root.current.write().expect("the root") = prepared.root;
        *self.root.arrangement.write().expect("the routes") = prepared.declaration.arrangement;
        let old = std::mem::replace(&mut *self.running.lock().expect("the apps"), prepared.apps);
        let mut cut = prepared.cut;
        if prepared.routes_changed {
            // A route may have moved, gone, or come to shadow an app's own name: every answer a
            // route gave, and every answer an app gave, may now be another's.
            self.kernel.cut(ROUTES_THREAD.to_string());
            cut.extend(old.keys().cloned());
            cut.extend(self.running.lock().expect("the apps").keys().cloned());
        }
        for app in &cut {
            self.kernel.cut(thread_of(app));
        }
        // An answer given while a name was missing hangs from that name: every name an added
        // app, or a new mount, now answers is cut, so such an answer is computed again.
        for (name, app) in self.running.lock().expect("the apps").iter() {
            if old.get(name).is_some_and(|o| Arc::ptr_eq(o, app)) {
                continue;
            }
            for urn in app.space.space.urns() {
                self.kernel.cut(urn);
            }
        }
        // A digest no app runs any more leaves the engine's memory.
        let running: BTreeSet<_> = self
            .running
            .lock()
            .expect("the apps")
            .values()
            .map(|a| a.declaration.artifact.clone())
            .collect();
        for app in old.values() {
            if !running.contains(&app.declaration.artifact) {
                self.engine.forget(&app.declaration.artifact);
            }
        }
        self.kernel.bindings_changed();
        prepared.changes
    }

    /// Validate and apply `turtle`; on a refusal nothing moves and the reason is returned.
    pub async fn load(&self, turtle: &str) -> std::result::Result<Vec<String>, String> {
        self.load_or_refuse(turtle).await.map_err(|r| r.reason)
    }

    /// [`load`](Self::load), saying whether a refusal is worth trying again unchanged.
    pub async fn load_or_refuse(&self, turtle: &str) -> std::result::Result<Vec<String>, Refusal> {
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
    ) -> std::result::Result<Arc<AppSpace>, Refusal> {
        let refuse = |step: &str, e: &Error| {
            format!(
                "app {} was not started from {}: the {step} step failed: {}",
                app.name,
                app.artifact,
                plain_error(e)
            )
        };
        let artifact = self.store.get(&app.artifact).map_err(|e| Refusal {
            reason: refuse("load", &e),
            retry: true,
        })?;
        match ArtifactKind::of(artifact.bytes()) {
            Ok(ArtifactKind::Component) => {}
            Ok(ArtifactKind::CoreModule) => {
                return Err(Refusal::from(format!(
                    "app {} was not started from {}: it is a core module, and a declared app is a component",
                    app.name, app.artifact
                )))
            }
            Err(why) => {
                return Err(Refusal::from(format!(
                    "app {} was not started from {}: {why}",
                    app.name, app.artifact
                )))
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
        // A write that names no export would stay a cached read, and a binding that names no
        // import binds nothing: both are refused, naming what there is.
        let urns = space.urns();
        for write in &app.writes {
            if !urns.contains(write) {
                return Err(Refusal::from(format!(
                    "app {}: rt:write <{}> names no export of {}; its exports are: {}",
                    app.name,
                    write,
                    app.artifact,
                    list_or_none(&urns)
                )));
            }
        }
        if !app.imports.is_empty() {
            let imported = self.engine.imported_functions(&artifact).map_err(|e| {
                Refusal::from(format!(
                    "app {} was not started from {}: the compile step failed: {e}",
                    app.name, app.artifact
                ))
            })?;
            for (import, _, _) in &app.imports {
                if !imported.contains(import) {
                    return Err(Refusal::from(format!(
                        "app {}: rt:import binds {import}, which {} does not import; it imports: {}",
                        app.name,
                        app.artifact,
                        list_or_none(&imported)
                    )));
                }
            }
        }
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

fn list_or_none(names: &[String]) -> String {
    if names.is_empty() {
        "none".to_string()
    } else {
        names.join(", ")
    }
}

/// The thread every routed answer hangs from: cut whenever the routes change.
pub const ROUTES_THREAD: &str = "urn:runtime:routes";

/// The routes core built, with every answer they give hanging from [`ROUTES_THREAD`], so a
/// moved route, a removed one, or one over an app's own name serves no answer computed before.
struct RoutesSpace {
    inner: Arc<dyn Space>,
}

impl Space for RoutesSpace {
    fn resolve(&self, request: &Request, scope: &Scope) -> Resolution {
        self.inner.resolve(request, scope).map_endpoint(|inner| {
            Arc::new(Threaded::new(inner, ROUTES_THREAD)) as Arc<dyn Endpoint>
        })
    }

    fn entries(&self) -> Option<Vec<SpaceEntry>> {
        self.inner.entries()
    }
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

impl AppSpace {
    fn new(space: ComponentSpace, thread: String) -> AppSpace {
        let threaded = space
            .endpoints()
            .map(|inner| {
                let wrapper: Arc<dyn Endpoint> =
                    Arc::new(Threaded::new(Arc::clone(inner), thread.clone()));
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

    /// The capability the file is read under: its directory, read only, never root.
    pub fn capability(&self) -> &Capability {
        &self.capability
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
    /// on the second look that reads the same bytes, so a half-written file is not, and an empty
    /// file never is.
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
        // An empty file is a save that has not written yet, however long it takes: a save in
        // place empties the file first, and a busy disk can hold it there past two looks. It
        // would parse as a declaration with no apps and stop every one, so it is never applied.
        if text.trim().is_empty() {
            self.say_once(
                host,
                format!(
                    "{} is empty, so it is not applied, and the running apps are as they were. To \
                     run no apps, put a comment in it",
                    self.file.path().display()
                ),
            );
            return None;
        }
        self.pending = None;
        self.last = Some(hash);
        match host.load_or_refuse(&text).await {
            Ok(changes) => {
                self.last_problem = None;
                let path = self.file.path().display().to_string();
                if changes.is_empty() {
                    (host.log)(&escape(&format!("reloaded {path}: nothing changed")));
                } else {
                    (host.log)(&escape(&format!("reloaded {path}: {}", changes.join("; "))));
                }
                Some(changes)
            }
            Err(problem) => {
                if problem.retry {
                    // The store may get the artifact without the file changing: look again.
                    self.last = None;
                    self.pending = Some(hash);
                }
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
        let problem = escape(&problem);
        if self.last_problem.as_deref() != Some(problem.as_str()) {
            (host.log)(&problem);
            self.last_problem = Some(problem);
        }
    }
}
