# Changelog

## Unreleased

- **One form for a NaN, for jobs that must repeat** (ledger #5721, design section 5.5). A float
  operation that gives "not a number" leaves the processor's own sign and payload, and a program
  can return those bits, so two honest hosts may disagree. `NanForm::Canonical`, set with
  `WasmtimeCoreEngine::with_nan_form`, turns on wasmtime's `cranelift_nan_canonicalization`:
  every NaN an `f32`, `f64` or `v128` float operation makes is then the one quiet NaN, on any
  processor. `WasmtimeCoreEngine::nan_form` says which form an engine gives, so a host can refuse
  a job that needs it; there is no job type yet to say so. A compiled form is kept apart by the
  setting: wasmtime already hashes it, and the compiled cache's key also names it. The default
  (`NanForm::AsComputed`) is unchanged, and so are the keys of entries already on disk. Measured on
  Apple silicon: a loop of only floating point runs 2.7 times as long, one with none runs the
  same (`measurements/nan-canonicalization-macos.txt`). The component tier does not offer it yet.
  Upgrade: no API is removed.

- **Design: peel-off work** (ledger #2121). `docs/design/peel-off-work.md`: a small piece of
  computation that an agent writes, runs and keeps for the next one is an ordinary job, kept as a
  script. Accepted by the owner on 2027-01-01, with six decisions. No code changes.

- **A deadline is on time on a slowed machine** (ledger #5707). The ticker counted its sleeps as
  milliseconds, so a stretched sleep made every deadline late. Now each store with a deadline
  checks its own monotonic clock at every tick, and ends at the first tick after its time. On
  Linux and macOS the clock also counts the time a machine sleeps, so a run that is past its
  deadline ends when the machine wakes; elsewhere it follows `Instant`. A guest that waits inside
  a host call is not interrupted there, as before. Upgrade: no API changes.

- **Design spike: an agent that runs as a WebAssembly guest** (ledger #5629).
  `docs/design/agent-guest.md` designs an agent that holds only what its task is granted: its
  loop, its tools as its grant, the model as a grant, waiting (with a measurement), starting a run,
  building and git without a shell, what it does not protect against, extension, the pieces and
  crates, and build items. A test fixture proves the main claim: `fixtures/agent-reviewer`, a
  core-module reviewer guest, and `tests/agent_reviewer.rs` (feature `jail-fixtures`), where a
  scripted model obeys planted instructions, every attempt reaches the kernel and is refused, the
  canary's text is in no name, and the honest review is still written; a native loop with file
  access leaks the same canary; a grant of a private read plus a second write lets it leave; and
  a name that declares no scope is open to the agent until its run is confined to its task's
  names. Section 5 describes a **job** (what is asked, named by its digest) and a **run** (one
  attempt at it on one host) for any guest, before what an agent adds, with names that fit every
  guest (`urn:job:digest:`, `urn:run:id:`, `urn:program:digest:`), and a signed receipt apart from
  the host's record. Accepted by the owner on 2027-01-01, with six decisions recorded in the design. The waiting test now shows a run past its
  deadline ending `Timeout` or `OverBudget` after a wait, not `Ok`; and the design records that the
  epoch ticker counts its sleeps, not time, so a deadline fires late on a throttled machine.
  `tests/jail.rs`: a stale comment on the core tier's compute meet is corrected.
  Upgrade: nothing to migrate; no library API changes.

- **Run apps from a Turtle declaration, reloaded live** (R3c part 2, ledger #5316). New crate
  `ikigai-runtime-serve` with the `ikigai-runtime` binary: `serve <declaration>` mounts every app
  the file names and serves the kernel on a local socket (ikigai-ipc, owner-only; no network
  door), `check` validates the file and prints what each app would hold, serving nothing (it
  compiles, and runs an endpoint-api component's `describe()`), `list`
  prints one line per app, and `add` puts a component in the artifact store and prints its
  digest. The declaration's own terms (`rt:App`, `rt:artifact`, `rt:world`, `rt:import`,
  `rt:write`, `rt:pure`, `rt:ceiling`) are proposed with a SHACL shape in
  `crates/ikigai-runtime-serve/shapes/declaration.shacl.ttl`; routes are core's `ik:`
  arrangement, read by core's bounded reader and built over the apps' projected endpoints. No
  authority comes from the file: an app holds the least of `<config home>/runtime-grants.json`,
  its declared ceiling and the caller, and an app with no grant runs with none. A changed file is
  validated whole, then applied, cutting the answers of every app that changed or left; a file
  that does not validate changes nothing and is logged once. `rt:bundle` is refused: signed
  bundles are not supported yet. `ComponentSpace::endpoints` is now public, so a host can
  register a mount's endpoints with core's `Registry`.
  The binary's crate links ikigai-ipc 0.8.2, whose ikigai-wire 0.8.2 asks for postcard's default
  features, so `heapless` 0.7.17 (RUSTSEC-2026-0574 to -0582) and `atomic-polyfill` 1.0.3
  (RUSTSEC-2023-0089) are resolved again, for this binary only: the library crates' graphs are
  unchanged. The fix is `default-features = false` on ikigai-wire's postcard dependency.
  Upgrade: nothing to migrate; the library crates change only by `ComponentSpace::endpoints`
  becoming public.
  Second round: an import's verb is written `ik:verb "Source"`, as core's plans write it (no
  `rt:verb` and no runtime verb terms); an import may be an IRI node and say `a rt:Import`; an
  app node must be an IRI and its name holds no `/`, space, control, direction or zero-width
  character. A route that moved, went, or came to shadow an app's own name no longer serves an
  answer cached before: routed answers hang from `urn:runtime:routes`, and a change of routes
  cuts it and every app's answers. A write that names no export, and a binding that names no
  import, are refused after the mount, listing the names there are
  (`ComponentEngine::imported_functions` is new). Every printed value and error is escaped by
  one function. `check` prepares the declaration as `serve` would, says `cannot be served` with
  the reason and exits 1, tells a damaged artifact from a missing one, never prints the
  artifact store's two scopes as held, and lists file, environment and network scopes as not
  usable on this host. `check` and `list` create no folder; a key given twice in the grants file
  is refused; an app added on reload with no grant gets the start note; a refusal for a missing
  artifact is tried again on the next look. The socket's kernel has core's Meta renderer, so a
  contract and `urn:kernel:catalog` can be read over it. `Threaded` and `address` are shared
  from `artifact_store.rs`; a digest no app runs is forgotten by the engine.
  Third round: a reload cuts every name an added app or a new mount answers, so an answer given
  while that name was missing (an import that answered an error) is computed again.
  `check` and the README no longer call usable a grant this host cannot serve: in the endpoint
  world a clock or random grant opens nothing (the clock reads 0 and the random bytes repeat),
  and in the app world a network grant for a host name is not usable (the runtime sends HTTP to
  the kernel as `urn:http:*` and this host mounts no HTTP module), while one for an IP address
  opens a socket and is. `check` serves nothing, but it compiles each component and runs the
  `describe()` of one that exports `ikigai:runtime/endpoint-api`, with no authority and under the
  fuel limit; every artifact is looked for in the store before any app is mounted, so a missing
  one does not run another app's `describe()` on every look. Purity stays per app.
  An empty declaration file is never applied, however long it stays empty: a save in place empties
  the file first, and one held there past two looks stopped every app. A comment in it runs none.
  The lock moves `wasm-bindgen` (and its macro, shared and backend crates) from 0.2.129 to
  0.2.131, through `getrandom` under ikigai-core; it is linked only on a `wasm32` target.

- **Fixed: a read could run a write** (ledger #5316). A mounted component answered every verb: a
  `Source` on an export the host declares as a write (`AppConfig::sink`, or `rt:write` in a
  declaration) ran the write, and in the endpoint world the answer was cached. The published
  0.5.0 has this. An endpoint now refuses a verb it does not declare before any guest code runs
  (`Unsupported`), `Exists` runs what `Source` runs, and a write's answer is never cacheable. The
  endpoints an `endpoint-api` component describes follow the same rule.
- **Serve artifacts by digest, and replace a running app without a restart** (R3c part 1,
  ledger #5315). New in `ikigai-runtime-wasmtime`: `ArtifactStore` and `ArtifactSpace` serve
  `urn:runtime:artifact:{digest}` and `urn:runtime:artifact` from a directory in the host's state
  (write-once, hash-checked, temporary file then rename, a stated size limit), through two
  endpoints whose contracts declare each verb, its inputs, outputs and scope:
  `urn:cap:runtime:artifact:read` and `urn:cap:runtime:artifact:write`. Both are stripped from
  every app's grant, a guest's request for the set is refused under any grant, and the store
  refuses a root capability, so no app reaches it through an alias or a composition. A Sink
  takes its bytes in `content`. A damaged artifact is replaced by adding it again, and the list
  shows it as damaged. `AppSlot` mounts an app from the store and replaces it by digest while it
  runs; `replace_and_cut` also renews the kernel's list of actions. A mount or replace that is
  dropped before it finishes (a host's timeout) or panics gives back the app name and the
  digest it marked, so the name can be mounted and the digest deleted without a restart. Each
  verb's summary says the scope it needs must be named and that a root capability is refused.
  `ComponentEngine::forget` drops an in-memory compiled form.
- **The compiled-form cache is named by BLAKE3** (ledger #5315). `compat_hash` was Rust's
  `DefaultHasher` over wasmtime's compatibility hash, which may change between Rust releases; it
  is now a BLAKE3 digest over that hash and the wasmtime line (`wasmtime-50-b3-{32 hex}`).
  Upgrade: entries under the old directories (`wasmtime-50-{16 hex}`) are misses and are
  compiled again once; they are never read again and are not removed automatically, so a host
  may delete them.

- **WASI HTTP Content-Type on GET and HEAD** (ledger #5336). The bridge now sends the
  guest’s header through the declared `headers` argument instead of the undeclared
  `content_type` argument. This preserves the header and remains compatible with kernels that
  refuse undeclared arguments; POST and PUT keep their existing mapping. No configuration or
  persisted state needs migration.

- **fs exclusions placed through links that do not resolve yet** (ledger #4437, follow-up to
  PR 25). An exclusion's path is resolved through the host's links when the plan is applied.
  When a link in it DANGLES (`<jail>/current -> releases/v2` before `v2` exists), the path is
  now resolved through the link's target as written, so `fs:read:-<jail>/current/secret` binds
  `releases/v2/secret` and a preopen of `<jail>/releases` that could hold it is refused, as
  ikigai-fs refuses the read once `v2` is made. When a link's target cannot be placed at all (a
  loop, more than 40 links, a target that cannot be read), every preopen the exclusion's verb
  binds is refused, with a sentence naming the exclusion and the link. Upgrade: no persisted
  state; a grant set that was served with such an exclusion is now refused.

- **Breaking: `WasiPlan` and `NetAccess` are `#[non_exhaustive]`** (ikigai-runtime). A field
  added later is then a patch, not a minor. Code outside the crate can no longer build either
  with a struct literal or destructure it exhaustively; build a plan with `wasi_plan` and a
  default `NetAccess` with `NetAccess::default()`, and read or change the public fields as
  before. Since 0.5.0 is published, this makes the next release 0.6.0; the version is not
  moved here, the release decides it.

- **Tests that held without their fix**: the caseless comparison of a missing exclusion now
  differs in case at the preopen's own depth (and is tested with nothing on disk, so it runs on
  every volume); the tied net exclusion's plan is unwrapped rather than skipped when refused;
  the on-disk name lookup has a test that runs on Linux.

- **Design: one trust set and one signed shape** (ledger #5197). `docs/design/trust-set.md`
  designs the host's one trust set and the signed statement that bundles, scripts and UI
  arrangements share. Nothing is built; one new loader test pins that an artifact digest is
  `blake3:` and lowercase hex, compared as written.

- **heapless and atomic-polyfill leave the graph** (ledger #4910). The lock moves to
  `ikigai-module` 0.8.1, which takes postcard without its default features, so heapless 0.7.17
  (RUSTSEC-2026-0574 to -0582) and atomic-polyfill 1.0.3 (RUSTSEC-2023-0089) are no longer
  resolved. Lock only; no manifest floor changes and the shipped graph is unchanged.

- **Lock moves for the non-wasmtime advisories** (ledger #4896). `serde_json` 1.0.154 to 1.0.157
  (RUSTSEC-2026-0649, -0650, -0659) and `rustix` 1.1.5 to 1.1.6 (RUSTSEC-2026-0486); nothing
  else moves, and no manifest floor changes. Still open, and not ours to fix: `heapless` 0.7.17
  (RUSTSEC-2026-0574 to -0582, all patched in heapless 0.9.4 and later) and `atomic-polyfill`
  1.0.3 (RUSTSEC-2023-0089). heapless is turned on by postcard's default feature `heapless-cas`,
  and the only crate in our graph that asks for postcard's defaults is `ikigai-module` 0.8.0
  (`cranelift-codegen` and `ikigai-module-abi` both use `default-features = false`).
  atomic-polyfill comes in through heapless only on targets without native compare-and-swap
  (avr, riscv32i, riscv32imc, thumbv6m, xtensa-esp32s2), none of which we build for. The fix is
  `default-features = false` on ikigai-module's postcard dependency, as `ikigai-module-abi`
  already does. Nothing in the graph uses heapless types, so the affected code is not reached
  by what we ship.

- **wasmtime floors raised to 50.0.4, and our lock moves to 50.0.4** (ledger #4865, security
  minimum). The workspace now requires `wasmtime`, `wasmtime-wasi` and `wasmtime-wasi-http`
  `"50.0.4"`, not `"50.0.0"`, so a consumer's lock can no longer resolve a release that carries
  the 14 advisories fixed in 50.0.3 (RUSTSEC-2026-0420 to -0424, -0566 to -0573 and -0587;
  ledger #4188, lock moved in PR 23) or the 18 fixed in 50.0.4 (wasmtime: RUSTSEC-2026-0633 to
  -0644 and -0646 to -0648; wasmtime-wasi-http: RUSTSEC-2026-0629, -0631 and -0632). Our own
  lock moves from 50.0.3 to 50.0.4, so the runtime now builds a different wasmtime: the wasmtime,
  wasmtime-internal, pulley and wiggle 50.0.x crates and cranelift 0.137.3 to 0.137.4. Nothing
  else moves. The ceiling is still `<51.0.0`.

- **Behavior change:** pure app mounts refuse calls holding a non-deny scoped `fs` grant.
  Existing configurations using that combination must drop `pure` or read files
  through the kernel with `urn:file:*` (golden-threaded by ikigai-fs). Direct WASI file reads
  are not tracked and could otherwise return stale cached answers. Calls with effective root
  authority are still answered without caching.

- **0.5.0: moved to ikigai-core 0.5.7** (ledger #4636, the core 0.5 cascade, wave 2). The
  workspace now pins `ikigai-core = "0.5.7"` (clean reuse on by default) and moves with it to
  ikigai-module 0.8.0 and ikigai-http 0.9.0, their core-0.5 releases, so one ikigai-core is
  linked. Core 0.5.0's one behavior change reaches the component tier: a caller's time limit
  (`Invocation::time_left`) is now measured on the kernel's operational clock, not a temporal
  corridor's pinned instant. Core types are part of the public API, so this is part of the
  0.5.0 minor already on main; all four crates stay at 0.5.0.

- **0.5.0: grants place exclusions the way ikigai-fs and ikigai-http do** (a minor release: new
  public fields). A run's preopens and sockets now honor every exclusion its grants hold, read
  as the rest of the ecosystem reads it.
  - Sockets: a raw socket connect or send is answered by `ikigai_http::net_allows_port` under
    the run's IP-literal `urn:cap:net:` grants and every `urn:cap:net:` exclusion, so
    `net:10.0.0.5` with `net:-10.0.0.5:22` reaches every port but 22, an exclusion that ties a
    grant wins, and a malformed exclusion refuses every address. The plan carries this list as
    `NetAccess::socket_scopes`. A plan with an IP-literal grant and an exclusion of a path that
    could fall on an IP is refused with a sentence, since a socket carries no path.
  - Preopens: `WasiPlan::fs_denies` (new, with the `FsDeny` type) carries the `fs` exclusions,
    and `apply_plan` refuses a preopen one of them falls in, placed as ikigai-fs places it:
    against the jail root as mounted and as the filesystem spells it, through links (a deny on
    `current/secret` binds `releases/v2/secret`), by on-disk name, and without case where the
    path does not exist yet. The placement is a copy of ikigai-fs 0.6.0's, which is private
    there; it belongs in ikigai-fs as one public function.
  - A preopen is always the granted directory, even when a component of it is missing, and is
    opened one component at a time from a handle on the jail root without following a link
    (`openat` with `O_NOFOLLOW`). On Linux wasmtime is handed that opened directory; on other
    Unix hosts it is handed the path the walk checked.
  - Upgrading: no persisted state. A guest that relied on an excluded path or port being
    reachable is now refused, with a sentence naming the exclusion. `ikigai-runtime-guest` and
    `ikigai-runtime-wit` move to 0.5.0 with the workspace and do not change.

- **0.4.1: a mounted jail meets the caller's compute grant** (ledger #4435, from the audit in
  #4034; a patch: no public API changes). A J2 module mounted through `JailTransport` ran on the
  mount's limits alone, so a caller granted 1 unit of fuel could spend the mount's whole budget.
  Each `invoke` now runs on the meet of the mount's limits and the caller's
  `urn:cap:compute:*` grants (the smaller of each), as the component tier already does. The
  mount's limits are a ceiling: a caller granted more than the mount still stops at the mount's
  budget. Running out is the same typed `OverBudget` refusal as before. Mount-time `Manifest` and
  `Cards` calls have no caller and still run on the mount's limits.

- **0.4.1: bound-import values round-trip** (ledger #4033, a patch: no public API changes). A
  component calling a bound import, and the component it reaches, now agree on every value the
  type map names. An empty `list<u8>` argument is sent as no bytes, not the text `[]`. An
  `option`'s `none` argument is left out (absent, as the exporting side reads it), not sent as
  the text `null`. A `result` answered with an `err` (served as `application/problem+json`)
  arrives as that `err`, not as an `ok` holding the problem's JSON. A NotFound answer to an
  `option` result is `none` instead of a trap. A float that JSON cannot hold (NaN, infinity),
  written as its text, is read back from that text. New hermetic tests in `tests/wat_session.rs`
  check that a J2 guest handing the host out-of-bounds or overflowing pointers and lengths is
  refused, never a panic.

- **ikigai-core 0.4.0** (the core 0.4.0 cascade, epic #3893, ledger #3923): the workspace now pins
  ikigai-core 0.4.0 (scope opacity, structured denials), ikigai-module 0.7.0 and ikigai-http
  0.8.0, and moves to 0.4.0, a minor bump because core types are part of the public API.
  `Error::Denied` carries core's `Denial`. The `ikigai:runtime` WIT `denied` case is still a
  string: it carries the denial's message, and a denial coming back from a guest is built from
  that message. No other behavior changes.

- **Research: tsrs as the TypeScript step** (ledger #3659), behind the test-only `js-fixtures`
  feature; no public API changes. `fixtures/ts-tsrs` compiles TypeScript with tsrs
  7.1.0-beta.tsrs1 (pinned exactly) over an in-memory file system, natively and as a J2
  session module. `tests/js_bindings.rs` also generates `fixtures/js-plugin/src/ikigai.d.ts`
  from the ABI. `tests/js_handler.rs` runs tsrs's JavaScript in the plugin, type-checks the
  handler against the generated declarations (a wrong call is a typed `InvalidArgument` with
  its file, line and message), and compiles TypeScript inside the sandbox. The handler now
  checks clean: it named an undeclared `KernelError` and called a union of codecs. esbuild
  stays. Report: `docs/research/tsrs-typescript.md`; numbers:
  `measurements/js-handler-tsrs-linux.txt`.
- **Generated JavaScript guest bindings for the J2 session** (ledger #2414, stage 1), behind the
  test-only `js-fixtures` feature; no public API changes. `tests/js_bindings.rs` states
  ikigai-module-abi 0.1.0's wire types as data and generates from them
  `fixtures/js-plugin/src/ikigai.js`: a postcard codec for every type and the `ikigai` surface,
  one function per verb (`source`, `sink`, `exists`, `delete`, `meta`), each taking a target and
  named arguments and returning the representation. The `js-plugin` fixture no longer
  hand-writes the verbs; it gives the script the raw `host_call` and evaluates it at
  pre-initialization. The checked-in file must equal the generator's output, the vendored ABI
  vectors must equal what the linked Rust crate encodes, and the generated codec must
  re-encode every vector byte for byte inside QuickJS.
- **Spike: a TypeScript handler as a JavaScript engine module** (ledger #3628), behind the
  test-only `js-fixtures` feature; no public API changes. `fixtures/js-plugin` is a Javy plugin
  (javy-plugin-api 7.1.0, QuickJS, wasm32-wasip1) that exports the J2 allocator and
  `ikigai_invoke` and gives JavaScript `ikigai.source` and `ikigai.sink` over `ikigai.host_call`;
  a typed refusal is a JavaScript exception named for its class, and keeps its type if it
  escapes. `tests/js_handler.rs` compiles `fixtures/js-handler/handler.ts` with esbuild 0.28.2,
  pre-initializes the module with javy 9.1.0 (`init-plugin --deterministic`), caches each
  derived form under the digest of its input, and checks that the handler reads and writes what
  its grant allows and is refused, typed, by the grant for what it does not. Measurements are in
  `measurements/js-handler-macos.txt`.
  CI does not run it yet: the job that installs both tools with their digests checked is
  proposed in the pull request, since adding a workflow needs a maintainer.
- **A J2 session module may also import WASI p1** (R-D6 point 2, amended 2026-11-12, ledger
  #3628). A module exporting `ikigai_alloc`/`ikigai_free`/`ikigai_invoke` and importing
  `ikigai.host_call` may import `wasi_snapshot_preview1` too, as a JavaScript engine compiled to
  wasm does. Those imports are linked against the command convention's empty, deterministic
  context: no preopens, env, args or sockets, a fixed clock, and a seeded RNG that is not a source
  of secrets. stdin reads EOF. stdout and stderr go to a capture bounded at
  `SESSION_STDIO_CAPACITY` (64 KiB each); past it writes are dropped and counted. A host reads
  the capture through `WasmtimeCoreEngine::with_session_stdio`; otherwise it is discarded. It
  never reaches the host's stdio or the reply. `proc_exit`, with any code, ends the call with an
  endpoint error naming the code. `host_call` stays the only route out. A module without p1
  imports runs exactly as before. Tested by `tests/session_wasi.rs` (WAT, always on).
- **Compiled forms on disk** (R-D7, ledger #3339): `WasmtimeCoreEngine::with_compiled_cache` and
  `ComponentEngine::with_compiled_cache` take a `CompiledCache`, the host's own directory. After
  compiling, the engine writes the `.cwasm` to `{dir}/{engine}/{digest}.cwasm`; a restarted host
  loads it instead of compiling. An entry is deserialized only if its header names the identical
  artifact digest and compatibility hash and its body matches the blake3 hash it records; a
  corrupt or mismatched entry is compiled again, overwritten, and reported in the
  `CacheOutcome` that `compile_traced` returns. No API loads a `.cwasm` from anywhere else.
  Measured in `measurements/restart-macos.txt`: the first answer after a restart of a Rust std
  component drops from 9.8 ms to 1.3 ms (median of 7, release, Apple silicon).

## 0.3.0

- Move to ikigai-core 0.3.0, the scoped content store (ledger #2965): held content is scoped to
  whoever delivered it, a principal-less hold is root's, and `ContentStore::put`/`put_replay` are
  root-only. This is a breaking dependency change because core types appear in the runtime's
  public API. No crate here calls `put` or `put_replay`, so no call site moves.
- Move to ikigai-module 0.6.0 and ikigai-http 0.6.0, their releases on ikigai-core 0.3.0.
  ikigai-module-abi stays at 0.1.0: it links no ikigai-core.
- Bump all four workspace crates in lockstep and require ikigai-runtime 0.3.0 in the guest SDK and
  wasmtime implementation. The WIT package remains `ikigai:runtime@0.1.0`; its interface is
  unchanged.

## Unreleased (R3b)

- **The J2 session is ikigai-module's** (R-D6 as amended, option (b)): guests build it from
  `ikigai-module-abi` 0.1.0's wire-only types, hosts keep ikigai-module 0.5.1's typed session and
  convert at the boundary. R3a's own `ModuleCall`/`ModuleReply` subset is gone (breaking for a
  guest or host that used it). `session` keeps the `u64` packing and gains the ABI's export and
  import names.
- `HostResolver` is async and takes a typed `Request` (all five verbs), answering a
  `Representation`; `KernelResolver` issues through `Kernel::issue`. `CoreEngine::invoke` is
  async. (Breaking.)
- `JailTransport`: a jailed ABI v1 module mounted through ikigai-module's `ModuleSpace`.
- The guest SDK replies with `core_module::Reply`, the guest's role of `AbiModuleReply`, encoded
  at the same indexes.
- **The component tier**: `ComponentEngine`, `ComponentSpace`, the `endpoint` and `app` worlds,
  export projection (R-D4), import binding by configuration (R-D5), `wasi:http` through
  `urn:http:*`, budgets, and the component SDK in `ikigai-runtime-guest`.
- `Metering::EpochOnly`: an engine without fuel, which refuses a fuel budget rather than ignoring it.
- `Limits::from_grants`, `load_artifact`, `artifact_iri`.
- R1's probe table as tests.
- `wasi_plan` returns `Result<WasiPlan, PlanError>` (breaking): an `fs` grant whose path is not
  absolute or has an empty, `.` or `..` segment is refused, naming the grant, never normalized
  (`grants::check_fs_path`). Under a root ceiling such a grant used to preopen a directory
  outside the jail root. `apply_plan` checks again.
- **An `fs` grant names a HOST path, exactly as in ikigai-fs** (breaking): one grant string, one
  directory, whether the guest reaches it through WASI or through `urn:file:*`.
  `urn:cap:fs:read:/srv/jail/data` with the jail root `/srv/jail` preopens `/srv/jail/data` and
  the guest sees `/data` (`grants::guest_path_in_jail`). A grant that is not the jail root or
  under it, `/` included, is refused naming the grant and the jail root; it used to be served
  from `<jail root>/<path>`. `FsPreopen::guest_path` is now `host_path`.
- A jail root of `/` (or one that resolves to it) is refused when the component is mounted
  (`wasi::check_jail_root_path`, `grants::check_jail_root`).
- An `fs` exclusion at or under a preopened path refuses the plan, naming both scopes
  (`urn:cap:fs:read:/ws` + `urn:cap:fs:read:-/ws/secret`): a WASI preopen cannot exclude a path
  inside it, and the plan used to drop every exclusion and preopen all of `/ws`. An exclusion
  under no preopen changes nothing.
- **A preopen needs `fs:read`** (breaking): a WASI preopen always reads (wasmtime's `ReadWrite`
  includes read), so a path with no `read` grant gets no preopen at all and its writes go through
  the kernel. `read` alone is `ReadOnly`; `read` + `write` + `delete` is `ReadWrite`. `write` +
  `delete` alone used to be a `ReadWrite` preopen, and the guest could read through it.
- **No symbolic link between the jail root and a preopen**: each component below the root, down
  to the preopen directory, is checked with `symlink_metadata`, and a link anywhere refuses the
  grant, naming it and the link, as ikigai-fs refuses a link anywhere in a path. A grant naming
  `<jail>/data`, where `data` linked out of the jail, used to preopen the link's target. The root
  itself may still be a link (its canonical spelling is placed too). A link inside a preopen is
  cap-std's to refuse, and a test pins that it does.

## 0.2.0

- Move to ikigai-core 0.2.0, the streams release (ledger #2261). This is a breaking
  dependency change because core types appear in the runtime public API.
- Bump all four workspace crates in lockstep and require ikigai-runtime 0.2.0 in
  the guest SDK and wasmtime implementation. The WIT package remains
  `ikigai:runtime@0.1.0`; its interface is unchanged.
