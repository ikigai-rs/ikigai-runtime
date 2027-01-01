# rustc as a WASI guest under our runtime (ledger #5671)

Date: 2027-01-01. This answers question 3 of the compiler design (ledger #5631): can rustc run
as a WebAssembly guest under our runtime, and can it build one of our crates? This is research,
and nothing ships with it.

**Recommendation: later.** rustc runs as a guest under wasmtime 50. One rustc call per crate,
with its compiled dependencies as inputs, builds our crate `ikigai-runtime-wit` and a real
two-crate chain from our lockfile. Only that one crate of ours can be built this way now. Two
things block the rest. First, the compiler in the archive is rustc 1.83, and our floor is 1.97.
Second, every other crate of ours needs a procedural macro somewhere in its dependencies, and a
WASI rustc cannot run one. Come back when both of these hold:

1. We have a rustc of at least our floor built for `wasm32-wasip1-threads`, by us or from a
   release that states its version.
2. rustc can run procedural macros that are themselves WebAssembly (MCP 1017, tracking issue
   rust-lang/rust#160389). Today that is only partly merged, and a fuller draft is open
   (section 4).

Letting a guest start threads is a separate decision. This compiler needs it (see 1 below), and
it should be made on its own terms first.

## Evidence and how to repeat it

- The two approved files from `oligamiq/rust_wasm` release `v0.2.1-release`. Both SHA-256
  digests matched the ledger item before unpacking: `rustc_opt.wasm.tar.gz` is
  `07f4f72c…c904b` and `wasm32-wasip1.tar.gz` is `a660c3c6…d0f4`. Each was unpacked into its own
  new folder outside the repository. Neither is committed. No program or script from them ran
  except `rustc_opt.wasm` itself, and that ran only as a guest.
- The host was a scratch program of about 100 lines, kept outside the repository. It uses the
  same `wasmtime` 50.0.4 and `wasmtime-wasi` 50.0.4 (`p1`) crates that this workspace locks, and
  no other runtime code. What it provides:
  - `wasm_threads` and `shared_memory` are on.
  - The guest's imported `env.memory` is created as a `SharedMemory` of the declared type.
  - `wasi.thread-spawn` is implemented by hand. Each new thread gets its own `Store` and its own
    WASI context, and the host can refuse a spawn or cap the thread count.
  - The guest gets preopened folders only, with no environment variables and no sockets.
    `wasmtime-wasi` p1 has no socket functions to offer, and the module imports none.
  - The wasmtime CLI was not installed, and no other download was approved, so this host stood
    in for it.
- Machine: Apple M5 Pro, 18 cores, 64 GiB of RAM, macOS. The native compiler was rustc 1.100.1.
- The guest's folders: the standard library at `/sysroot` (read-only), sources at `/src`
  (read-only), compiled dependencies at `/deps` (read-only), output at `/out`, and an empty
  scratch folder at `/`. The scratch `/` exists because rustc makes its temporary folder under
  `std::env::temp_dir()`, which is `/` on WASI. Setting `TMPDIR` did not change it.
- The `rlib` archive is a flat folder of `.rlib` files. It was placed under
  `/sysroot/lib/rustlib/wasm32-wasip1/lib/`.

A sample call, which is the rlib of `form_urlencoded` 1.2.3 with its one dependency:

```text
rustc_opt.wasm --crate-name form_urlencoded --edition 2018 --crate-type lib
  --cfg 'feature="alloc"' --cfg 'feature="std"'
  --extern percent_encoding=/deps/libpercent_encoding.rlib
  --sysroot /sysroot --target wasm32-wasip1 --out-dir /out -C codegen-units=1
  /src/form_urlencoded-1.2.3/src/lib.rs
```

## Findings

### 1. The small program, and what our runtime lacks

`hello.rs` compiled and linked to a 246 KB `wasm32-wasip1` command in 84 ms of guest time.
Linking used the `rust-lld` built into rustc, so no linker process was started. The output ran
under the same host and printed its line.

Here is what the guest needs that `ikigai-runtime-wasmtime` does not give today:

| Need | Observed | Our runtime today |
|---|---|---|
| Shared memory | It imports `env.memory` as shared: 399 pages minimum and 16384 maximum, so up to 1 GiB. | The engine (`budget.rs`, `engine_for`) does not turn on `wasm_threads` or `shared_memory`, so the module would not load. |
| Threads | It imports `wasi.thread-spawn`. Each crate spawned 3 threads, and a binary spawned 5. | There is no `wasi-threads` implementation, and the `wasmtime-wasi-threads` crate is not a dependency. |
| Folders | It needs the standard library, its sources, its dependencies, an output folder and a writable `/` for its temporary folder. | There are read-only and read-write preopens (`wasi.rs`). Only the writable `/` is unusual. |
| Memory at rest | 76 to 108 MiB of shared memory in use for these crates. | `MemLimiter` covers a store's own memories. A host-created `SharedMemory` is outside it, so only the declared maximum bounds it. |

**Can it run on one thread? No.** With every spawn refused, rustc panicked at
`rustc_codegen_ssa/src/back/write.rs:1170` ("failed to spawn helper thread"). It did the same
under `--emit=metadata` (the `cargo check` mode) and with `-Zno-codegen`, because rustc 1.83
always starts its codegen coordinator thread. Capped at one thread, it panicked in the same
place. Capped at two, it **hung**: the thread that failed to spawn was being waited on, and the
run had to be killed. Making it use one thread means patching rustc, or giving it at least 5
threads.

**What threads would cost in safety:**

- Each thread is its own `Store`. The epoch deadline, the fuel and the limiter are per store,
  so a call's budget has to be shared by hand across its threads.
- A trap in one thread does not stop the others. The hang above is exactly that.
- Shared memory escapes the store's limiter, as the table says.
- Guest code runs on several host threads at once against memory the host also reads, so every
  host function that reads guest memory must treat it as shared. wiggle does this by copying.
- wasi-threads is still a proposal and its interface may change.

None of these is a hole by itself. They are new ways for a budget to fail, and the runtime
would have to own them.

### 2. Which Rust version, and a build of our own

The archive is **rustc 1.83.0-dev**, according to `rustc_opt.wasm --version`. The `rlib`s carry
the same string. The library set (`adler`, not `adler2`) fits that version. Our workspace's
floor is **1.97** (`rust-version` in `Cargo.toml`, set by wasmtime 50), so this is 14 releases
behind. `ikigai-runtime-wit` built because it uses nothing newer.

The panic paths show where the build was made:
`/home/runner/work/rust_wasm/rust_wasm/rust/compiler/...`. That is a GitHub Actions build of a
Rust checkout inside the rust_wasm repository. This spike did not read rust_wasm's build
scripts, so what it patches in rustc and LLVM is not known here. A build of our own would mean:

- building LLVM and rustc with `wasm32-wasip1-threads` as the host, following whatever patches
  rust_wasm carries;
- building the standard library for each target we emit (`wasm32-wasip1`, `wasm32-wasip2`);
- pinning the outputs by digest and serving them from our content store.

Keeping it current means rebuilding for each stable release we adopt. That is the same cadence
as our floor moves, which is about every six weeks at most.

### 3. Dependencies: the limit is Cargo's, not the compiler's

rustc takes a dependency as `--extern name=path.rlib`, and it works under WASI. Resolving,
fetching and ordering dependencies is Cargo's job, and that job can be ours: one call per crate,
whose inputs are the rlibs of the calls before it. Built in the guest, one call each:

| Call | Inputs | Output | Guest time | Host peak RSS |
|---|---|---|---|---|
| `ikigai-runtime-wit` 0.5.0 (ours, no dependencies) | its `lib.rs` and `wit/runtime.wit` (`include_str!`) | `libikigai_runtime_wit.rlib` | 25 ms | 287 MiB |
| `percent-encoding` 2.3.2 (in our lockfile) | source | rlib | 79 ms | 294 MiB |
| `form_urlencoded` 1.2.3 (in our lockfile, one dependency) | source and `libpercent_encoding.rlib` | rlib | 64 ms | 292 MiB |
| `app` (scratch binary using both) | both rlibs above | `app.wasm` | 54 ms | 323 MiB |

`app.wasm` ran and printed `package=ikigai%3Aruntime%400.1.0 (3087 bytes of WIT)`.

No crate of ours has exactly one dependency and no procedural macro. `ikigai-runtime-wit` has
none. `form_urlencoded` stands in as the one-dependency case.

Build scripts (`build.rs`) are the other half of Cargo's job. 8 of the crates under
`ikigai-runtime` have one (section 4). A build script is a program that runs on the builder. Under this
design it would be another guest: a WASI build of the script, with its own grants, whose
outputs (`cfg` flags, generated files) become inputs of the rustc call. That work was not done
here.

### 4. Procedural macros

This list covers our workspace and the ikigai crates it depends on. It was computed from
`cargo metadata --filter-platform wasm32-wasip1` over normal and build dependencies. The two
counts leave out the macros themselves and the crates that only a macro needs (such as `syn`),
because those build for the machine that runs the compiler.

| Crate | Direct deps | Crates below it | Procedural macros it needs | Crates with a build script | What it would need |
|---|---|---|---|---|---|
| `ikigai-runtime-wit` | 0 | 0 | none | none | **Builds today** (above) |
| `ikigai-module-abi` | 2 | 13 | `serde_derive`, `thiserror-impl` | 4 | Procedural macros and build scripts |
| `ikigai-core` | 10 | 36 | `async-trait`, `futures-macro`, `serde_derive`, `thiserror-impl` | 7 | Procedural macros and build scripts |
| `ikigai-vocab` | 2 | 37 | same four | 7 | Same |
| `ikigai-resolve` | 5 | 39 | same four | 7 | Same |
| `ikigai-runtime` | 3 | 48 | same four | 8 | Same |
| `ikigai-module` | 7 | 50 | same four | 8 | Same |
| `ikigai-wire` | 4 | 50 | same four | 8 | Same |
| `ikigai-ipc` | 5 | 52 | same four | 9 | Same |
| `ikigai-runtime-guest` | 4 | 50 | same four and `wit-bindgen-rust-macro` | 9 | Same |
| `ikigai-fs` | 6 | 48 | same four and `rustversion`, `wasm-bindgen-macro` | 10 | Same |
| `ikigai-http` | 8 | 62 | 8, including `displaydoc`, `yoke-derive` and `zerovec-derive` | 9 | Same |
| `ikigai-runtime-wasmtime` | 18 | 192 | 16, including `wiggle-macro` and `tokio-macros` | 36 | Same. It also embeds a native compiler (Cranelift), so it is unlikely to be a guest build at all |
| `ikigai-runtime-serve` | 13 | 207 | 17 | 40 | Same as `ikigai-runtime-wasmtime` |

**Only `ikigai-runtime-wit` needs no procedural macro.** Among the guest fixtures, only
`p1-cmd` has no dependencies at all. `comp-calc` and `comp-probe` need `wit-bindgen`'s macro,
and `agent-reviewer`, `comp-endpoint`, `jail-guest` and `js-plugin` go through
`ikigai-runtime-guest`. `js-handler` is TypeScript, not a crate, and `ts-tsrs` was not checked.

A native rustc loads a procedural macro as a shared library with `dlopen`. WASI has no
`dlopen`, so this compiler cannot load one.

rust-lang/rust#160981, "Partially support building and locating wasm proc-macros" (merged
2026-08-21, milestone 1.100), does three things:

- it lifts the crate-type check so a procedural macro can be built for wasm;
- it teaches the locator to find a `.wasm` procedural macro (for `wasm32-wasip2`);
- it adds `--print wasm-proc-macro-tuple`, ahead of Cargo support for `-Zwasm-proc-macros` (which
  came in #160854).

In its own words, it "doesn't implement crate metadata support for wasip2 or the proc-macro ABI".
The tracking issue, rust-lang/rust#160389, is open and marked unimplemented.

A fuller draft is open: rust-lang/rust#157590, "Implement support for proc macros on
wasm32-wasip2", last updated 2026-12-27. Its author says that it passes the tests on two systems.
It describes the macro interface in a WIT file and runs each macro under wasmtime, inside rustc.
It lists what is left before it could merge: how to test it, the doubled interface, and how
deterministic and how confined a macro is. This is the change to watch.

So this compiler could not use it for two reasons:

- It is rustc 1.83, which is older than the pull request.
- Running a wasm macro is in that draft only, and the draft embeds wasmtime in rustc. A rustc that
  is itself a guest has no way to run an embedded engine that compiles to native code.

If rustc gains that, the natural shape for us is that rustc, itself a guest, calls back to the
host to run each macro as another guest. That is a host function we would define. It would not
be a second runtime inside the compiler. So even after that draft merges we would carry a change
to rustc of our own. The WIT file would give that change its interface.

### 5. Every file it reads

rustc reports every file it reads with `--emit=dep-info -Zbinary-dep-depinfo`. The `-dev` build
accepts `-Z` flags. For `form_urlencoded` the list is:

- `/src/form_urlencoded-1.2.3/src/lib.rs`, its only source file;
- the 15 standard library rlibs (`libcore`, `liballoc`, `libstd`, `libcompiler_builtins`,
  `libhashbrown`, `liblibc`, `libwasi` and 8 more), by the same kind of path as the crate's
  own inputs;
- `/deps/libpercent_encoding.rlib`.

The standard library and the crate's sources come in the same way, as named files under
preopened folders. So the kernel can serve both the same way: stage each input by digest, read
only, into the folders the call sees. The one wrinkle is that rustc lists the contents of the
sysroot's `lib` folder and the `-L` folders to find crates by name. So each folder must be a
listable directory holding exactly the allowed files, not a path-by-path grant.
`include_str!` inputs (`wit/runtime.wit` for `ikigai-runtime-wit`) appear in the dependency
list too.

A running log of each `path_open` was tried in the host and dropped. A host function that
wraps wasmtime-wasi's `path_open` loses the caller's memory export, and the call fails with
"missing required memory export". The dependency list above is rustc's own account instead.

### 6. Time and memory against the native compiler

Native means rustc 1.100.1 on the same machine, with the same target (`wasm32-wasip1`) and the
same flags. Guest figures use the module compiled ahead and cached. Both columns are wall time
and peak resident memory of the whole process, from `/usr/bin/time -l`.

| Job | Native | Guest under wasmtime |
|---|---|---|
| `ikigai-runtime-wit`, metadata only (`cargo check`'s rustc call) | 0.02 s, 60 MiB | Cannot finish without threads. With threads it builds the full rlib in 0.04 s, 287 MiB |
| `cargo check -p ikigai-runtime-wit --target wasm32-wasip1`, crate only, warm | 0.06 s, 68 MiB | No Cargo in the guest. The rustc call is above |
| `percent-encoding` rlib | 0.13 s, 107 MiB | 0.09 s, 294 MiB |
| `form_urlencoded` rlib | 0.04 s, 103 MiB | 0.07 s, 292 MiB (3 runs, all the same) |
| Compiling `rustc_opt.wasm` with Cranelift, once per engine | Not applicable | 3.5 s wall (52 s of CPU), 3.0 GB peak. Cached: 201 MB on disk, 10 ms to load |

For crates this small the guest is as fast as native, within noise. The cost is a fixed
190–200 MiB of host memory for the loaded compiler and about 90 MiB of shared memory per call.
Both will grow with crate size. These crates are far too small to measure the slowdown of
generated code, and no larger crate of ours can be built (section 4). That question stays open
until one can.

## Files this spike would need next

No more files were needed for this spike. The threads build of the standard library was not
needed, because the outputs target `wasm32-wasip1` without threads. The `wasm32-wasip2` library
(about 19 MB, in the same release) would be the next file to ask for, to build components. Its
size and digest were not taken, because it was not downloaded.
