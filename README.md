# ikigai-runtime

**A reusable, capability-gated WebAssembly host for ikigai.** A WebAssembly artifact is a
resource, loaded by digest and run with **no authority at all**; every authority it gets is an
ikigai capability mapped onto the engine's own mechanisms or served by the kernel itself. Its
exports become ikigai endpoints, its imports are bound to kernel requests, and its budgets come
from grants. The same app runs in the jail, natively under the capability clamp, and in a page
where a page can run it.

## The two tiers

- **The core-module tier** runs plain core modules through the `CoreEngine` trait (wasmtime
  first, wasmi next). Three calling conventions, chosen per module from its exports:
  1. **numeric signatures** directly (`i32`/`i64`/`f32`/`f64` in, numeric out);
  2. the **ikigai-module ABI v1** (`ikigai_alloc` / `ikigai_free` / `ikigai_invoke` plus a
     `host_call` import): ikigai-module's own postcard session, byte for byte, which a guest
     builds from `ikigai-module-abi`'s wire-only types. `JailTransport` mounts such a module
     through ikigai-module's `ModuleSpace`, so one module is servable in-process, over a socket
     and in the jail;
  3. **WASI p1 stdin → stdout** for existing command modules.
- **The component tier** runs WebAssembly components on wasmtime, in two worlds of the
  `ikigai:runtime` WIT: `endpoint` (no WASI authority at all, whatever the caller holds) and
  `app` (the WASI a grant unlocks, built per call). Each exported function becomes an endpoint
  under `urn:runtime:app:{app}:{interface}:{func}` with ArgSpecs from its WIT types; each import
  is bound to a kernel request at run time (`wasi:http` to `urn:http:*`), and an unbound import
  refuses the mount.

Every request a guest makes of the kernel (a `host_call`, a component's `kernel` import, a bound
import, `wasi:http`) runs through the invocation running the guest, under the session's
capability: traced, golden-threaded and denied like any other request. A guest never gets
authority by being jailed, and fuel, epoch and memory budgets refuse as `OverBudget`.

## The workspace

| crate | what it holds |
|---|---|
| **`ikigai-runtime`** | engine-neutral, **wasm-clean** core: `Limits` (the budget meet, and the budget a caller's `urn:cap:compute:*` grants state), `Grants` and the grant → WASI plan (a pure, table-tested function), the `CoreEngine` trait and the async `HostResolver` seam (with `KernelResolver` over a whole kernel), the ABI v1 packing and names with the session's wire types re-exported from `ikigai-module-abi`, the projection types, and the content-addressed loader (`load_artifact` by digest). |
| **`ikigai-runtime-wasmtime`** | both tiers on wasmtime: the core-module tier (three conventions, `JailTransport`), the component tier (`ComponentEngine`, `ComponentSpace`, the two worlds, projection, import binding, `wasi:http` through the kernel), a fresh `Store` per call, fuel · epoch · memory from `Limits` (or an epoch-only engine), and the R-D10 error mapping. |
| **`ikigai-runtime-wit`** | the `ikigai:runtime@0.1.0` WIT package (the `kernel` import, the `endpoint-api` export, the `endpoint` and `app` worlds), with tests that it parses, holds those interfaces, and that the copies the host and guest bindings are generated from are identical to it. |
| **`ikigai-runtime-guest`** | the Rust guest SDK: the core-module (J2) guest ABI on `ikigai-module-abi`, and wit-bindgen bindings for the `endpoint` world (synchronous p2). |
| **`ikigai-runtime-serve`** | the `ikigai-runtime` binary: `serve`, `check`, `list` and `add`, running apps from a Turtle declaration with authority from the config home only, reloaded live. |
| **`fixtures/`** | guest crates built in CI: the J2 guest, a WASI p1 command, an `endpoint`-world component, a stock component projected export by export, and R1's probe as a component. wasm32 only — excluded from the native workspace, built by `ikigai-runtime-wasmtime`'s build.rs behind the `jail-fixtures` feature. |

## Status

R3a: the scaffold and the core-module tier. R3b: the component tier and the probe table. R3c so far:
the artifact store, app replace and apps run from a declaration; bundles, signing and the shell,
and the first apps (R4, R5) follow. Nothing here runs anyone else's
code yet; the clamp, signing and a red-team round come first (R-D20).

## The artifact store and app replace (R3c, part 1)

`ArtifactStore` keeps the host's own artifacts in a directory, each file named by its digest
(`blake3:` and 64 lowercase hex). `ArtifactSpace` serves them through two endpoints, each with a
declared contract: `urn:runtime:artifact:{digest}` (Source, Sink, Exists, Delete; the digest is
the binding `digest`) and `urn:runtime:artifact`, the list of what is held. Meta is the
kernel's, answered from those contracts, and `urn:kernel:actions` offers each verb to a caller
holding its scope.

- **Writes.** A Sink takes its bytes in `content`, as every ikigai write. Bytes that do not hash
  to the name, are over the size limit (64 MiB by default, `with_max_bytes`) or are not a
  component or core module (binary or WAT text, comments allowed before it) are
  `InvalidArgument`; a compiled form (`.cwasm`) is refused. A body that is not inline is read
  only up to the limit. Writes go to a temporary file, then a rename; temporary files a crash
  left behind are removed when the store opens. Bytes already held change nothing; a file
  damaged on disk is replaced by adding it again.
- **The list** shows each artifact's digest, size and kind, and a damaged one as damaged, with
  its digest. Each file is read and hashed once, then only when its size or modification time
  changes. Measured (release build, Intel i7-11800H, Linux): 50 artifacts of 5 MiB took 80 ms
  the first time and 85 µs after
  (`cargo test --release -p ikigai-runtime-wasmtime --test artifact_store measure_the_list -- --ignored --nocapture`).
- **Capabilities.** Reading needs `urn:cap:runtime:artifact:read`, adding or removing
  `urn:cap:runtime:artifact:write`, declared per verb and enforced by the kernel. The store
  also wants the scope **named**: a root capability is refused, so an app with a root ceiling,
  called by root, cannot reach the store through a host's alias or a composition. A host reads
  and writes the store under `Capability::scoped([ARTIFACT_READ, ARTIFACT_WRITE])`. Neither scope
  reaches a guest, and a guest's own request for the set is refused under any grant.

`AppSlot` mounts an app from the store and replaces it with another digest while it runs: load,
check, compile, bind and project come first, then the name moves. Calls in flight finish on the
old artifact, and a failed step leaves the old one answering and names the step.
`replace_and_cut` also cuts the kernel's cached answers of the old app and renews its list of
actions; a plain `replace` leaves both as they were. The digest is marked in use before it is
loaded, so a Delete of it is `Conflict`, naming the app, from the start of the mount or replace.
A mount or replace dropped before it finishes (a host's timeout) or that panics gives the mark
and the app name back.
One slot per app name on one store. One process opens a store directory at a time.

Measured (release build, Intel i7-11800H, Linux; `cargo test --release -p ikigai-runtime-wasmtime
--test artifact_store measure -- --nocapture`): a replace of a small WAT component took 11 ms
cold and 60 µs with the compiled form in the disk cache. The compile runs on the async thread
that asked for the replace: a cold replace of a 3.6 MB component paused the other calls that
thread serves for 440 ms. The store checks no signature: it is for the host's own code.

## Run apps from a declaration (R3c, part 2)

`ikigai-runtime` (the crate `ikigai-runtime-serve`) runs one or more apps from a Turtle file, with
no Rust to write. Editing the file changes the running host.

```text
ikigai-runtime serve <declaration> [--socket PATH] [--store DIR] [--config-home DIR] [--poll-ms N]
ikigai-runtime check <declaration> [--store DIR] [--config-home DIR]
ikigai-runtime list <declaration> [--store DIR]
ikigai-runtime add <file> [--store DIR]
```

- **`serve`** mounts every declared app and serves the kernel on a **local socket** only
  (ikigai-ipc; owner-only, `0600`). The default is `<runtime dir>/ikigai/runtime.sock`. There is
  no network door.
- **`check`** validates the declaration and prints, per app, what the declaration asks for, what
  the config home grants and what the app would hold. It serves nothing, but it does compile each
  component, and it runs the `describe()` of a component that exports
  `ikigai:runtime/endpoint-api`, with no authority and under the fuel limit.
- **`list`** prints one line per declared app: its digest, world and whether the store holds it.
- **`add`** puts a component into the artifact store (by default `~/.ikigai/runtime-artifacts`)
  and prints its digest.

**The declaration** names, per app (`rt:App`): its name, the artifact by pinned digest
(`rt:artifact`), the world (`rt:EndpointWorld` or `rt:AppWorld`), its import bindings
(`rt:import`), which exports are writes (`rt:write`), whether it is pure (`rt:pure`) and its grant
**ceiling** (`rt:ceiling`). Routes are core's own `ik:` arrangement in the same file, read by
core's bounded reader and built over the endpoints the apps project. The terms and their SHACL
shape are in [`crates/ikigai-runtime-serve/shapes/declaration.shacl.ttl`](crates/ikigai-runtime-serve/shapes/declaration.shacl.ttl).
A signed bundle (`rt:bundle`) is refused: signed bundles are not supported yet.

**Authority never comes from the declaration.** Grants live in the config home, in
`<config home>/runtime-grants.json` (`{"app": ["urn:cap:…"]}`), read at start. What an app
holds is the least of the config home's grant, the declaration's ceiling and the caller: the
declaration can only narrow. An app with a grant but no declaration, and a declared app with no
grant, each get one line at start; an app with no grant runs with none.

**Reload.** The file is read through the kernel (`urn:file:{name}`, served by ikigai-fs from its
directory) and looked at every `--poll-ms` (500 by default), so a file an editor replaces by a
rename is read anew. A changed file is applied once two looks in a row read the same bytes, so a
file read partway through its write is not. An empty file is never applied: many saves empty the
file first. To run no apps, put a comment in it. A changed file is validated whole (parsed, every changed app loaded,
compiled, bound and projected, the routes built), then applied, and the answers of every app that
changed or left are cut. A file that does not validate leaves the running apps as they are and
the reason is logged once.

**Limits.** A declaration is at most 1 MiB, 65,536 triples and 256 apps; the routes are held to
core's depth (48), node (65,536) and text bounds. Each is refused whole, never read partway.

### Example

This runs the `comp-calc` fixture (`fixtures/comp-calc`, built for `wasm32-wasip2`). CI's `jail-fixtures` job runs this file through the host
(`crates/ikigai-runtime-wasmtime/tests/serve_readme.rs`), and
`the_readme_example_runs_comp_calc_end_to_end` in `crates/ikigai-runtime-serve/tests/cli.rs` runs
these steps through the binary (`cargo test -p ikigai-runtime-serve --features jail-fixtures`).

Build the fixture, put it in a store, and write the config home's grant:

```sh
rustup target add wasm32-wasip2
cargo build --release --manifest-path fixtures/comp-calc/Cargo.toml --target wasm32-wasip2
cp fixtures/comp-calc/target/wasm32-wasip2/release/comp_calc.wasm .
cargo install --locked --path crates/ikigai-runtime-serve
DIGEST=$(ikigai-runtime add comp_calc.wasm --store store)
mkdir -p config
echo '{"calc": ["urn:cap:clock:wall"]}' > config/runtime-grants.json
```

Save the declaration below as `apps.ttl`, and replace `${DIGEST}` in it by hand with the
digest `add` printed (for example with `sed -i.bak "s/\${DIGEST}/$DIGEST/" apps.ttl`): the file is
Turtle, and nothing expands a variable in it.

<!-- serve-example: apps.ttl -->
```turtle
@prefix rt: <https://ikigai-rs.dev/ns/runtime#> .
@prefix ik: <https://ikigai-rs.dev/ns#> .

<urn:example:app:calc> a rt:App ;
    rt:name "calc" ;
    rt:artifact "${DIGEST}" ;
    rt:world rt:EndpointWorld ;
    rt:import [
        rt:function "acme:calc/lookup.find" ;
        ik:verb "Source" ;
        rt:target <urn:geo:find>
    ] ;
    rt:write <urn:runtime:app:calc:calc:save> ;
    rt:ceiling "urn:cap:clock:wall", "urn:cap:net:example.com" .
```

```sh
ikigai-runtime check apps.ttl --store store --config-home config
ikigai-runtime serve apps.ttl --store store --config-home config --socket runtime.sock
```

`check` prints, among its lines, `Holds before any caller: nothing`, `Held but not usable on
this host: urn:cap:clock:wall (the endpoint world has no WASI, …)` and `Asked for but not
granted, so not held: urn:cap:net:example.com`: the endpoint world opens no clock, so the grant
is held but gives the app nothing, and the example needs none to add. The import `find` is bound
to `urn:geo:find`, which nothing on this host answers, so `locate` fails until something answers
that name; `add` needs no import. A client on the socket then asks `urn:runtime:app:calc:calc:add`
with `a=2` and `b=40`, for example with
`ikigai --connect ./runtime.sock -c 'source urn:runtime:app:calc:calc:add a=2 b=40'`, and is
answered `42`. The socket's kernel renders contracts, so `urn:kernel:catalog` and each app's
contract can be read over it.

**What this host cannot serve.** It has no jail root, no environment values for an app, and no
HTTP module. A file grant (`urn:cap:fs:…`) mounts, but every file call is refused ("this host
has no jail root"); an environment grant (`urn:cap:env:…`) reads as absent. In the endpoint
world, which has no WASI, a network grant opens nothing, and a clock grant
(`urn:cap:clock:wall`) or a random grant (`urn:cap:random:secure`) opens nothing either: the
clock reads 0 and the random bytes repeat. In the app world (`rt:AppWorld`) a network grant for
an IP address (`urn:cap:net:10.0.0.5:443`) opens a socket and is usable, but a grant for a host
name (`urn:cap:net:example.com`) is not: the runtime sends HTTP to the kernel as `urn:http:*`,
this host mounts no HTTP module, and every call answers "no endpoint resolved for
urn:http:get". `check` lists each such scope under `Held but not usable on this host`, with its
reason, never as held, and it never lists the artifact store's two scopes, which the runtime
strips from every app.

**Purity is per app.** `rt:pure true` says every export of the app is a pure function of its
inputs; there is no per-export purity in this release. `check` says so for each app.

**`check` serves nothing but proves everything `serve` would**: it looks for every artifact in
the store before it mounts any app, then loads each artifact, compiles it, runs the `describe()`
of a component that exports `ikigai:runtime/endpoint-api` (with no authority, under the fuel
limit), reads its
imports and exports from its WIT, binds, projects and builds the routes over them. A
declaration that `serve` would refuse is printed with `cannot be served` and the reason, and
`check` exits 1. A missing artifact is told from a damaged one.

## Pooling allocator decision (R-D7)

The runtime keeps pooling **off** and reuses `InstancePre` with Wasmtime's default on-demand
allocator. The measurement harness compares re-linking, cached `InstancePre`, and cached
`InstancePre` with Wasmtime 50's default pool. Production configuration is unchanged.

The original memory-free harness reproduced the speedup on an Apple M5 Pro (macOS arm64,
Rust 1.99.1, release): 33.127 microseconds per call re-linking, 4.803 with `InstancePre`, and
1.853 with pooling (5,000 calls). That alone does not establish the memory cost or the benefit
for a Rust std guest or a guest with a large dirty memory.

The extended comparison runs each guest/strategy in a fresh process, warms up, then reports
five batches and their median, minimum, and maximum per-call times. Each call creates and
drops a Store and WASI context, instantiates, finds and calls `add`, and checks the sum.
Wasmtime 50 handles canonical post-return internally. Compilation and cached linking are
outside timing; re-linking is inside its timed calls. The Rust std guest is `fixtures/comp-calc` with its unused lookup import
bound to a refusing stub. The large WAT guest starts with 256 MiB and writes every 4 KiB each
call, so the measurement includes dirty-page reset rather than just lazy reservation. It uses
2 warmups and 5 batches of 20 calls; the other guests use 100 warmups and 5 batches of 1,000.
These are serial allocator microbenchmarks without production fuel/epoch metering or kernel
routing, not throughput or end-to-end latency predictions.

Reproduce on Linux or macOS with `ps` available (`procps` on Linux):

```sh
rustup target add wasm32-unknown-unknown wasm32-wasip1 wasm32-wasip2
cargo test -p ikigai-runtime-wasmtime --release --features jail-fixtures \
  --test measure measure_instance_pre_and_pooling -- --ignored --nocapture
```

Linux evidence was collected by a temporary release driver in the existing `jail-fixtures`
CI job at commit `55a12f7`; macOS was measured locally with the same timed path. The driver
is removed after collection; the final harness remains ignored in ordinary CI. Only parent
process host-metadata logging was added after that Linux run. `memory` rows report process virtual size (VSZ) and resident
set (RSS) in KiB at baseline, engine creation, compilation, warm idle, after the timed calls, with a live called
guest, and after its Store drops. Engine-minus-baseline isolates the pool's up-front mapping
cost; live-minus-idle helps distinguish resident guest pages from address space reserved but
not resident. RSS is a process snapshot, not a physical-memory commitment or peak guarantee.

Results recorded on 2026-11-10 (UTC), Wasmtime 50.0.0, release. Times are the median of five
batch averages in microseconds per call; the raw output includes the batch range.

| Host | Guest | Re-link | InstancePre | InstancePre + pool |
|---|---|---:|---:|---:|
| Linux x86_64, GitHub Ubuntu 26.04.1, Rust 1.99.1 | Trivial WAT, no memory | 137.172 | 21.862 | 4.897 |
| Linux x86_64, GitHub Ubuntu 26.04.1, Rust 1.99.1 | Rust std `comp-calc` | 236.623 | 90.970 | 32.991 |
| Linux x86_64, GitHub Ubuntu 26.04.1, Rust 1.99.1 | WAT, 256 MiB dirtied per call | 127,523.995 | 125,964.648 | 128,560.526 |
| macOS arm64, Apple M5 Pro, Rust 1.99.1 | Trivial WAT, no memory | 34.207 | 5.574 | 2.031 |
| macOS arm64, Apple M5 Pro, Rust 1.99.1 | Rust std `comp-calc` | 47.245 | 15.792 | 15.284 |
| macOS arm64, Apple M5 Pro, Rust 1.99.1 | WAT, 256 MiB dirtied per call | 10,380.379 | 10,215.677 | 10,345.446 |

The tested pool is `PoolingAllocationConfig::default()` on a 64-bit host: 1,000 slots each
for components, core instances, memories, tables, async stacks, and GC heaps; at most one
memory and one table per core module; at most 4 GiB per memory, 20,000 elements per table,
and 1 MiB each for core/component instance metadata. Async stacks are 2 MiB each and the
unused warm-slot limit is 100. These are allocator ceilings, not capability grants or a
promise that 1,000 arbitrary components fit concurrently: a component can consume multiple
core instances/memories/tables. The test changes none of these defaults, does not enable
memory protection keys or PAGEMAP_SCAN, and does not raise the default resident-page retention.

| Host | Allocator | Engine VSZ increase (GiB) | Engine RSS increase (MiB) |
|---|---|---:|---:|
| Linux | On demand (InstancePre) | 0.000 | 2.21–2.44 |
| Linux | Pool | 4,033.391 | 8.25–8.42 |
| macOS | On demand (InstancePre) | 0.002 | 0.83–0.84 |
| macOS | Pool | 4,033.404 | 1.36–1.38 |

Engine increases are relative to each child process's baseline, before compilation. The
macOS pool reserves about 3.94 TiB of address space, mostly inaccessible/not resident. It
adds about 0.5 MiB more immediate RSS than on-demand allocation, not terabytes of RAM.
For the dirty-memory guest, the pool process RSS is 13.20 MiB after timed calls, 269.20 MiB
with a live called guest, and 13.20 MiB after dropping that Store. The on-demand InstancePre
process is 12.78 / 268.80 / 12.78 MiB at those stages. On Linux, those stages are 23.21 / 279.21 / 23.21 MiB for the pool and
22.60 / 278.61 / 22.60 MiB for on-demand InstancePre. The 256 MiB is resident while used and
released at Store drop in these runs. On-demand allocation also adds about 4.06 GiB of VSZ
while this guest is live; the pool uses its existing reservation. Raw snapshots also cover the trivial and std guests.

**Recommendation: leave pooling off.** Cached linking earns its place on both hosts. Pooling
lowers the trivial guest's time by 78% on Linux and 64% on macOS. The Linux std result is a
meaningful 64% reduction (about 58 microseconds saved per call), while the macOS std reduction
is about 3%. The dirty-memory guest is about 2% slower with pooling on Linux and about 1%
slower on macOS (the macOS batch ranges overlap). There is no measured dirty-memory benefit.
The Linux std result warrants investigating a smaller bounded pool for a host with that
workload, but these serial measurements do not establish its required capacity or behavior
under load. Keep the general runtime on demand: this evidence does not justify a global pool
reservation and fixed admission ceilings for unspecified guest sizes and concurrency. A future opt-in host configuration would need explicit slot,
memory, table, and metadata limits and typed `OverBudget` refusals for guests or concurrent
calls that cannot fit; raw Wasmtime allocation errors would not suffice. This change adds no
pool to production, so it adds no new refusal path and changes no default or budget behavior.

The Linux VM's CPU model was not captured; its image version is recorded with the raw output.
Compare strategies within each host, not absolute speed across these two different machines.
Future runs print CPU and toolchain metadata before launching the isolated cases.
These measurements do not cover concurrency, steady-state reuse of live instances, tuning
resident retention, a smaller bounded pool, or other operating systems/CPUs. They do not prove
pooling is never useful. Full macOS evidence: [original harness](measurements/pooling-original-macos.txt)
and [extended comparison with host metadata](measurements/pooling-macos.txt). Linux evidence:
[extracted raw measurements](measurements/pooling-linux.txt) and the
[green fixture CI job](https://github.com/ikigai-rs/ikigai-runtime/actions/runs/42739206317/job/129575811880).

## Accessibility

What these crates emit that people read (run failures, refusals and argument errors), the rules
that text follows and how to report a barrier are in [ACCESSIBILITY.md](ACCESSIBILITY.md).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
