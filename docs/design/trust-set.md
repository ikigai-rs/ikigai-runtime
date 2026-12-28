# One trust set and one signed shape for bundles, scripts and UI arrangements

Status: decided, not built. Written as a design spike (ledger #5197) on 2026-12-22; every
decision in it is made (see [Decisions](#decisions-for-brian)): four by the owner on
2026-12-22, the other twenty-one by the owner on 2026-12-27. Nothing here is built. The only
code that comes with this document is one test that pins a fact the design relies on (see
[Tests](#tests-that-would-prove-it)).

## Contents

1. [The problem](#the-problem)
2. [What already exists](#what-already-exists)
3. [Names](#names)
4. [Resource map](#resource-map)
5. [Where the trust set lives](#where-the-trust-set-lives)
6. [Adding, rotating and removing a signer](#adding-rotating-and-removing-a-signer)
7. [The signed shape](#the-signed-shape)
8. [Verification, with ikigai-sign's calls](#verification-with-ikigai-signs-calls)
9. [Refusals and their sentences](#refusals-and-their-sentences)
10. [What a signature never does](#what-a-signature-never-does)
11. [Capabilities](#capabilities)
12. [Caching](#caching)
13. [Failure modes](#failure-modes)
14. [Tokens](#tokens)
15. [Tests that would prove it](#tests-that-would-prove-it)
16. [Migration](#migration)
17. [Follow-on items, per consumer](#follow-on-items-per-consumer)
18. [Decisions for Brian](#decisions-for-brian)

Line references to other crates are to the versions this repository's lock resolves or the
newest version published to crates.io on 2026-12-22, checked again against crates.io on that
date. Source line references are read from the crates.io sources of ikigai-sign 0.7.1,
ikigai-script 0.7.0, ikigai-secret 0.6.0, ikigai-core 0.5.18, ikigai-embedded 0.8.1,
ikigai-lisp 0.7.0, ikigai-layers 0.14.1 and ikigai-ui 0.7.0. Design notes are read from the
main branch of their repositories: ikigai-core's `docs/design/application-document.md` at
commit `2c6cf19`, and ikigai-ui's `docs/design/ui-config.md` at commit `823e965`. Paths
without a crate name are in this repository.

## The problem

Three kinds of work reach a host from outside it, and each kind needs an answer to the same
question: whose work does this host accept?

1. **Bundles.** These are this repository's signed bundle graphs. A bundle names an artifact
   digest, a world, a declared grant ceiling, budgets and a publisher. The README lists
   "Bundles, signing and the shell (R3c)" as not yet built (`README.md:45-47`). The loader
   already names an artifact by digest and checks its bytes
   (`crates/ikigai-runtime/src/loader.rs:141-163`). Nothing yet says who may vouch for that
   digest.
2. **Published scripts** (ikigai-script). A script runs under the least of what it declares,
   what its publisher held at publish and the host's ceiling (ikigai-script
   `src/authority.rs:21-44`). Scripts are published by a Sink on the host itself. No script
   arrives signed from elsewhere yet, and "signed elevation" is listed as not in this version
   (ikigai-script `README.md:551-556`, "Not in this version").
3. **UI arrangements** (decided 2026-12-22, not built). An arrangement is a named set of
   screens, slots, flows and setting defaults that a host loads from a directory, a URL or a git
   repository. A data-only arrangement loads when a signer the host trusts signed it. An
   arrangement that contains a program and is written under core's `app:Application` root is an
   application document. It lands as a draft, and a person publishes it. A ui-config that holds
   a program and is not written under core's root is refused, not landed as a draft. Core has
   already decided how an application document is identified and signed (ikigai-core
   `docs/design/application-document.md`, decisions 3 and 4 and sections 4, 5 and 11). This
   design keeps that unchanged. See [Two arrangement cases](#two-arrangement-cases).

If each consumer invents its own trust list, a host operator configures trust in three places,
and the three verification paths drift. This document designs one trust set that a host
configures, and one place that decides whose signature counts for all three kinds. Bundles,
scripts and data-only arrangements share one signed shape, the statement; an arrangement
that holds a program keeps the identity and signed bytes core gave application documents
(see [Two arrangement cases](#two-arrangement-cases)). That gives one place to say whom the
host trusts and one verification path.

## What already exists

These are the facts the design builds on. Each one was read from the file named.

- **ikigai-sign signs bytes and verifies them through an endpoint.** Its public surface is
  `space()`, which binds `urn:sign:sign` and `urn:sign:verify` (ikigai-sign
  `src/lib.rs:1661-1666`), and the constants `SPACE_ID` (`:1654`) and `CAP_SIGN` (`:155`).
  It also publishes the `SIG_*` term IRIs (`:169-212`) and the `multikey` module (`:121`).
  There is no public Rust function that verifies. A host issues `urn:sign:verify` through a
  kernel.
- **`urn:sign:verify` takes three arguments.** `in` is the bytes, `sig` is the signature
  graph in Turtle, and `key` is the IRI of an SPKI public key, resolved through the kernel
  (ikigai-sign `src/lib.rs:1794-1811`). Only `urn:` and `file:` key IRIs are accepted
  (`:1960`, `:1968-1991`).
- **A bad signature is `Ok`, not `Err`.** The answer is `text/plain` reading `valid: signed by
  … (algorithm …)` or `invalid: <reason>` (ikigai-sign `src/lib.rs:966-989`). Only a malformed
  graph or an unusable key is an `Err` (`:991-995`). A caller that checks only for `Ok`
  accepts forgeries. ikigai-layers reads the prefix `valid:` (ikigai-layers
  `src/onboard/apply.rs:265`). ikigai-lisp reads the prefix `valid` without the colon
  (ikigai-lisp `src/lib.rs:887`); that works only because `invalid` does not start with
  `valid`.
- **Verification uses the caller's key, never the graph's.** The `sig:signer` field in the
  graph is informational. A provided key that is not the graph's signer gets the verdict
  `invalid: provided public key (…) is not the graph's signer (…)` (ikigai-sign
  `src/lib.rs:1068`).
- **ikigai-sign has no domain or context argument.** The signature covers exactly the bytes in
  `in`, as a SHA-256 `sig:contentHash` (ikigai-sign `src/lib.rs:996-1013`). It signs those
  bytes, not a canonical form of a graph (ikigai-sign `README.md`, "The signature is over the
  record's bytes"). Any separation between kinds must therefore be inside the signed bytes.
- **The signature graph has no timestamp, nonce or audience.** A signed thing replays. That
  is stated for ikigai-lisp's signed programs at ikigai-lisp `src/lib.rs:816-819`.
- **A code-signing trust set already ships.** ikigai-embedded's `--code-signer` flag
  (repeatable) sets a list of public-key IRIs (ikigai-embedded `src/lib.rs:2193-2200`,
  `:2248-2258`). The keys are served as `urn:codekey:{file}` from `<config home>/code-signers`
  (`:2153-2180`, `:2261-2289`). ikigai-lisp's `run_signed(trusted)` refuses a key
  that is not in the list with `Denied` "key `{key}` is not in this host's code-signing trust
  set" (ikigai-lisp `src/lib.rs:835`, `:869-872`). It anchors trust on the key's IRI, so
  "whoever can write that resource can swap the key" (`:823-825`).
- **The config home is defined once, in core.** It is `$XDG_CONFIG_HOME/ikigai`, or
  `$HOME/.config/ikigai` (ikigai-core `src/config.rs:52-61`). Core also defines layered
  per-app files, `<config home>/{stem}` then `<config home>/{app}.{stem}`, merged key by key
  with the later file winning (`:189-211`).
- **ikigai-script already has a canonical form and a draft state.** `Version::canonical()`
  frames a version as `ikigai-script/1`, its language, its sorted `requires` lines, an
  optional budget, a blank line and the source. `Version::digest()` is `sha256:` and 64
  lowercase hex digits over that form (ikigai-script `src/model.rs:130-189`). The states are
  `Draft`, `Published` and `Retired`. A draft is private to its author (`:88-101`), and
  running one is `Conflict` (ikigai-script `src/endpoints.rs:1196-1210`). A publish that
  declares a scope its publisher does not hold is `Denied` (ikigai-script
  `src/authority.rs:552`, `src/endpoints.rs:742-744`). The run's authority is
  `authority::effective(declared, granted, exclusions, ceiling)` (ikigai-script
  `src/authority.rs:676-703`).
- **The runtime's artifact digest is `blake3:` and 64 lowercase hex digits, compared as
  written.** `ArtifactDigest::of` formats it (`crates/ikigai-runtime/src/loader.rs:19-21`), and
  `Artifact::sink` compares the claimed and actual digests with `!=` on the strings
  (`:110-120`). The test this spike adds pins both facts.
- **The runtime's budgets are a meet.** The effective budget is the minimum of the grant, the
  bundle, the host and the caller (`crates/ikigai-runtime/src/limits.rs:4-9`), and a mount's
  limits are a ceiling a caller cannot lift (`crates/ikigai-runtime-wasmtime/tests/jail.rs:398-401`).
  The `app` world's WASI is built from `ceiling ∩ caller`
  (`crates/ikigai-runtime-wasmtime/src/component/mod.rs:10-12`).
- **Key custody belongs to ikigai-secret.** `urn:secret:generate` mints an Ed25519 key pair as
  PKCS8 and SPKI PEM, the encodings ikigai-sign reads (ikigai-secret `src/lib.rs:15-24`).
  This design never stores a private key.
- **Core has decided the application document's identity and signed bytes.** These are read
  from ikigai-core `docs/design/application-document.md` at main (commit `2c6cf19`). The
  document is one Turtle graph with one `app:Application` root (section 1). Its version is a
  blake3 `b3:` content id over its canonical form. That form is every triple as N-Triples,
  without the triples whose predicate is `app:signature` or `app:status`, sorted bytewise, one
  per line (decision 3, section 4). The signed bytes are `"ikigai-application-v1\n" ‖ name ‖
  "\n" ‖ version-digest`. The signature is detached but carried inside the stored document,
  outside its canonical form (decision 4, section 4). Arrival always creates a draft, and only a
  person publishes (section 5). `BadSignature` and `UnknownSigner` are "NOT a refusal to hold a
  draft: an unsigned or unverifiable document is still a draft, flagged" (section 11).
- **Core's refusal classes.** `InvalidArgument` asks whether the argument itself is usable.
  `NotFound` asks whether the thing exists. `Denied` asks whether this capability may do it.
  `Conflict` asks whether the state permits it (ikigai-core `src/error.rs:190-202`).

## Names

- **Trust set.** The host's one list of signers it trusts, and for what. A host has at most one.
- **Signer.** One public key the host trusts, with the publisher name it speaks for, the kinds
  and sources it is trusted for, and the ceiling its work may ever hold on this host. A signer
  is identified by its **signer id**: SHA-256, in 64 lowercase hex digits, over a
  **canonical re-encoding** of the key, never over the PEM or DER the operator supplied. The
  hashed bytes are `"ikigai-signer-id/1\n" ‖ algorithm ‖ "\n" ‖ raw key`, where `algorithm`
  is ikigai-sign's name for it and `raw key` is:
  - `Ed25519`: the 32-byte public key;
  - `ES256`: the 65-byte uncompressed SEC1 point. An SPKI with a compressed point, or with
    explicit curve parameters, is decoded and re-encoded, so one P-256 key has one id;
  - `ML-DSA-65`: the FIPS 204 `pkEncode` bytes (ikigai-sign `src/lib.rs:241-252`);
  - `Ed25519+ML-DSA-65`, the hybrid: the Ed25519 key's 32 bytes followed by the ML-DSA-65
    key's bytes. That is the fixed order ikigai-sign puts in `sig:signer` (ikigai-sign
    `src/lib.rs:254-270`), whatever order the two `PUBLIC KEY` blocks have in the PEM. So the
    id covers both halves: two hybrid keys that share one half have different ids, and block
    order cannot give one key two ids.

  The id depends only on the key. An ordinary `openssl … | sha256sum` does not compute it,
  so the host's command line gains `trust id <key file>` (follow-on item 4).
- **Kind.** What a signed thing is: `bundle`, `script`, `arrangement` (a data-only
  arrangement, through a statement) or `application` (an arrangement that holds a program,
  signed as core says). A signer is trusted for a set of kinds, never for "anything", so
  trusting a key for data-only arrangements does not also make its programs unflagged.
- **Source.** Where the host fetched the thing from. There are three source forms:
  - `dir:` followed by an absolute path, for a directory on this machine;
  - `url:` followed by an `https:` URL prefix;
  - `git:` followed by a repository URL.

  A signer is trusted for a set of sources. The source is never part of what is signed: the
  same work may be mirrored anywhere (Decision 12). The source limits where this host will
  take a given signer's word. How a source matches is defined exactly under
  [Source matching](#source-matching).

- **Statement.** The signed shape: a short text document that names the content by digest,
  the publisher, the signer and the declared ceiling, under a domain line for its kind. It
  is described [below](#the-signed-shape).
- **Signature.** ikigai-sign's signature graph over the statement's exact bytes.
- **Signed package.** What a source serves: the content, its statement and the statement's
  signature.

### Source matching

Both sides are normalized first: each source in the trust set when the file is loaded, and
the source the consumer passes on each check. Then they are compared byte for byte, with a
segment boundary.

- **`url:`.** The URL must be `https:`. Anything else is refused, in the file and on a check.
  The scheme and host are lowercased, and the host is converted to its ASCII (IDNA) form. The
  default port 443 is removed. A URL with userinfo (`user@` or `user:pass@`) is refused. A
  trust-set entry may not carry a query or fragment, and a checked URL's query and fragment
  are not compared. In the path, percent-encoded unreserved characters are decoded,
  percent-encoding hex is uppercased, and dot segments are removed (RFC 3986, sections 6.2.2
  and 5.2.4). A path that contains `%2F`, `%5C` or a `..` segment after decoding is refused,
  and so is a path with a raw backslash `\` or an empty segment (`//`), in an entry and in a
  checked URL alike: some servers treat `\` as `/` and fold `//`, so either could reach a
  file the comparison did not see. Path case is kept: paths compare case-sensitively.
- **A `url:` entry's path end.** An entry's path is either empty, which means the whole origin,
  or starts with `/` and does **not** end with `/`. An entry with a trailing `/`, including
  a path of only `/`, is **refused** when the file is loaded, not stripped, so what the
  operator wrote is exactly what is compared, and `https://example.org/a/` cannot quietly
  become a different boundary from the one meant. On a check, a URL with an empty path is
  compared as `/`.
- **`dir:`.** An absolute path. An entry with a `.` or `..` segment, a doubled `/` or a
  trailing `/` is refused when the file is loaded. **The entry and the checked path are
  canonicalized the same way**: each is resolved with the platform's canonical path
  (symbolic links followed), the entry when the file is loaded and again on each check, the
  checked path on each check. So `/srv/arrangements/../x` is compared as `/srv/x`, and an
  entry under a symbolic link still matches: on macOS `/tmp` and `/var` are links into
  `/private`, so an entry `dir:/tmp/ui` is compared as `/private/tmp/ui`, the form the checked
  path takes. An entry whose directory does not exist matches nothing, and the host logs it.
- **The segment boundary.** An entry matches a source when the normalized source equals the
  entry, or when it starts with the entry followed by `/`. So `url:https://example.org` does
  not match `https://example.org.evil.example/`, and `dir:/srv/arrangements` does not match
  `/srv/arrangements-staging`.
- **Redirects.** The consumer passes the URL the bytes finally came from, never the one it
  asked for. Every hop must be `https:`. A redirect to a URL outside the signer's sources is
  refused like any other source.
- **A package of several files.** A signed package is up to four files (the content, a
  bundle's description, the statement and its signature). The `source` passed to the check is
  the final URL (or path, or repository and ref) of the **content** file. Every other file of
  the package must have been fetched from the same place: for `url:`, the same final URL up
  to and including its last `/`; for `dir:`, the same canonical directory; for `git:`, the
  same repository, ref and directory. The consumer refuses a package whose files came from
  different places before it calls the check, `InvalidArgument` on `source`.
- **`git:`.** A `git:` source binds a repository, and may also bind a ref. The form is
  `git:{https repository URL}` or `git:{https repository URL}#{full ref name}`, such as
  `#refs/heads/main`. The repository URL is normalized as a `url:` is, with one trailing
  `.git` removed. It is compared by **equality**, never as a prefix, so
  `git:https://github.com/acme/ui-configs` does not match `…/ui-configs-evil`. An entry with
  no ref accepts any ref of that repository. An entry with a ref accepts only that ref. The
  consumer passes the repository URL and the full ref it fetched.

## Resource map

All names are singular and type-first. The bare type is the whole set, and every partition is
by a named key. Each name in the table below was checked against that rule: the types are
`signer`, `key`, `decoy`, `statement`, `check` (under `urn:iki:trust`) and `bundle` (under
`urn:runtime`); the keys are `id`, `signer`, `algorithm`, `kind`, `digest` and `name`; and every key value
is one segment with no colon. So the signer id and the statement
digest are both spelled `sha256-` and 64 lowercase hex digits, with a hyphen, not a colon.
The signer's key is its own type, `urn:iki:trust:key:signer:{id}`, not a suffix on the signer
atom (Decision 25). A template does not stop a value at a colon: in
core a final `{var}` captures the remainder (ikigai-core `src/grammar.rs:102-105`). So each
endpoint validates its own key value: `{id}` must be `sha256-` and 64 lowercase hex digits,
`{kind}` one of the kinds under [Names](#names), `{digest}` `sha256-` and 64 lowercase hex
digits, `{name}` the kind's name grammar, `{algorithm}` one of the four lowercase ids under
the decoy's row below. Any other value is `NotFound`, so
`urn:iki:trust:signer:id:x:key` names nothing. The statement sits under the trust type because it exists only for the
trust check. Content digests inside a statement (`blake3:…`, `sha256:…`) are values, not
names, and keep the spelling their crates give them.

`urn:iki:principal:name:{name}` is an identifier, not a resource: the principal a signer speaks
for, the same IRI the ui-config note's `trust` list names (Decision 21). The operator assigns it
in a signer entry's `publisher` field, `{name}` follows the format 1 rule for bundle and
arrangement names under [Verification](#verification-with-ikigai-signs-calls), and format 1
serves nothing under it.

**The operator's capabilities are never anyone else's.** `urn:cap:trust:write`,
`urn:cap:trust:delete` and `urn:cap:bundle:install` belong to the operator. The host strips
them from every signer's ceiling, every statement's ceiling and every signed work's effective
authority, as core strips publish and retire from an application's authority (ikigai-core
`docs/design/application-document.md`, section 5). A trust-set file whose entry lists one of
them in its `ceiling` is refused when it is loaded.

| Name | What it is | Atom or composition | Verbs |
|---|---|---|---|
| `urn:iki:trust:signer:id:{id}` | One signer entry: its key, publisher, kinds, sources, ceiling and optional `replaces`. | Atom, holds state | Source, Sink (add or update), Delete (remove) |
| `urn:iki:trust:key:signer:{id}` | That signer's public key as SPKI PEM, served from the entry so it can be passed to `urn:sign:verify` as `key=`. | Composition: a view of the signer atom | Source |
| `urn:iki:trust:decoy:algorithm:{algorithm}` | The decoy public key for one algorithm, never trusted, whose private half was discarded; read by the check for an absent id (step 4). `{algorithm}` is ikigai-sign's algorithm id in lowercase ASCII, a fixed map: `Ed25519` is `ed25519`, `ES256` is `es256`, `ML-DSA-65` is `ml-dsa-65`, and the hybrid `Ed25519+ML-DSA-65` is `ed25519+ml-dsa-65`. Until ikigai-sign ships the mode Decision 8 (c) needs, the host serves `ed25519` only; then it serves one per algorithm. | Atom, holds state (`<config home>/trust-decoy.pem`) | Source |
| `urn:runtime:bundle:name:{name}` | One bundle the operator declared to run here: its source, and optionally a pinned statement digest. Under the `urn:runtime:bundle:` type this repository already reserves and seals, so no loaded module can answer for it (`crates/ikigai-runtime/src/space.rs:46-50`). | Atom, holds state | Source, Sink (declare), Delete |
| `urn:iki:trust:signer` | The whole trust set, as the bare type: the list of signer ids, and the set's version, a digest over the file's bytes. | Composition over the signer atoms | Source |
| `urn:iki:trust:signer:kind:{kind}` | The signers trusted for one kind. | Composition: a filter of `urn:iki:trust:signer` | Source |
| `urn:iki:trust:statement:digest:{digest}` | One signed statement, named by `sha256-` and the hex SHA-256 of its bytes, the digest ikigai-sign puts in `sig:contentHash` (there spelled `sha256:`). Write-once. | Atom, holds content | Source, Sink (write-once) |
| `urn:iki:trust:check:kind:{kind}` | The one verification action for the kinds that load through a statement (`bundle`, `script`, `arrangement`): given a name, a statement, its signature, the source and the content digest the consumer computed (and for a bundle the description, for an arrangement the form), it answers the accepted statement or a refusal. | Composition over the trust set, `urn:sign:verify` and the statement | Source |
| `urn:iki:trust:check:kind:application` | Whose signature counts for an application document, which has no statement. Arguments: `name` (the document's `app:name`), `signer`, `algorithm` and `value` (the three fields of core's `app:Signature` node, as the document carries them; the check maps `ed25519` to ikigai-sign's `Ed25519` and gives any other `algorithm` the not-accepted sentence; `value` must be padded standard base64 of 64 bytes, or it is `InvalidArgument` on `value`), `in` (core's signed bytes, `"ikigai-application-v1\n" ‖ name ‖ "\n" ‖ version-digest`, which the loader builds from the document) and `source`. The check builds ikigai-sign's graph itself (see below). The same steps, split at the signature, and the same sentences as the statement check; it answers the name, the signer id and the publisher, or the not-accepted sentence. An entry not trusted for `application` is treated as absent at step 4 and gets the decoy. The loader turns a refusal into a flagged draft, never a refusal to hold the draft. | Composition over the trust set and `urn:sign:verify` | Source |

The signer atoms are the only state. Under Decision 2 they are stored in one file (see the next
section), so `urn:iki:trust:signer`'s version changes whenever any signer changes. Statements
are content-addressed. The check holds no state of its own.

The answer of `urn:iki:trust:check:kind:{kind}` is a small record, not just a yes:

- the kind, the name, the content digest and the statement digest;
- the signer id and the publisher;
- the declared ceiling and, for a bundle, the description digest and the description's
  fields (world, WIT version, budgets, import bindings, verbs and purity), read only after the
  digest matched;
- the signer's ceiling on this host.

A consumer takes the authority it runs under from this record (see
[What a signature never does](#what-a-signature-never-does)). It never takes authority from
the statement alone.

**The application check is its own resource,** so that core's loader asks the trust set
"whose signature counts" by name and does not re-implement kind and source matching. It is
the same code path as the statement check from step 4 on: the signer lookup with the decoy,
one `urn:sign:verify` over `in`, then source, and every outcome that is not `valid:` is the one
not-accepted sentence. An entry not trusted for `application` is treated as absent at step 4
and gets the decoy. So for this check the kind is tested at step 4, before the signature, not
after it; that costs nothing in secrecy, because every refusal of this check is the one
not-accepted sentence, and it means only an entry held to an Ed25519 key (see below) ever
reaches the signature math with its own key.

**One template, two argument sets.** `urn:iki:trust:check:kind:application` is the template
`urn:iki:trust:check:kind:{kind}` with `{kind}` = `application`; it is one endpoint, not a
second binding. The endpoint reads `{kind}` first and takes the argument set that value names:
`application` takes `name`, `signer`, `algorithm`, `value`, `in` and `source`; `script` takes
the statement set (`name`, `statement`, `sig`, `source` and `digest`), `bundle` that set and
`description`, and `arrangement` that set and `form`, as under
[Verification](#verification-with-ikigai-signs-calls). An argument from the other set, or a
missing one, is `InvalidArgument` on that argument, before the trust set is consulted.

**Who builds ikigai-sign's graph.** Core's signature is an `app:Signature` node with a signer
key id, an algorithm (`ed25519`) and a value (ikigai-core
`docs/design/application-document.md`, section 4). `urn:sign:verify` takes ikigai-sign's own
Turtle graph (`sig:contentHash`, `sig:algorithm`, `sig:value`, optionally `sig:signer`). Core's
node does not change. **The check builds the graph**, from the caller's arguments only, before
step 4 and so before it knows whether the id is present:

- **One node.** The graph has exactly one node typed `sig:Signature`
  (`https://ikigai-rs.dev/ns/sign#Signature`, ikigai-sign `src/lib.rs:171-176`), named by an
  IRI, never a blank node. The check names it as ikigai-sign names its own,
  `urn:sign:sha256:` and the hex SHA-256 of the `value` text (`:780-794`); ikigai-sign finds
  the node by its type and never reads the name (`:874-879`), so the name is only a
  deterministic choice, the same for every id.
- **`sig:contentHash`** is `sha256:` over `in`, which the check computes.
- **`sig:algorithm` is mapped, not copied.** Core writes `ed25519`; ikigai-sign compares
  `sig:algorithm` with the exact string `Ed25519` (`const ALG_ED25519`, `src/lib.rs:313`, and
  the `match fields.algorithm.as_str()` at `:1019-1028`), and answers any other spelling with
  the verdict `invalid: unsupported algorithm` before it parses a key (`:1041-1049`). So the
  check maps the one value `ed25519` to `Ed25519`. **Any other `algorithm` value** gets the
  not-accepted sentence at once, before step 4, without consulting the trust set and without
  issuing `urn:sign:verify`, so it answers the same, and costs the same, for every signer id.
- **`sig:value`** is the `value` argument, unchanged, written as a Turtle string literal. It
  must be the padded standard base64 (RFC 4648) of the 64-byte Ed25519 signature `R‖S`, which
  is what ikigai-sign decodes (`B64`, `src/lib.rs:325-326`; the decode and the 64-byte check at
  `:1080-1084`). Core's note does not fix this encoding yet; follow-on item 14 asks it to.
  **A `value` that is not exactly that is refused,** before step 4, `InvalidArgument` on
  `value`: it must be 88 characters of the base64 alphabet (`A`–`Z`, `a`–`z`, `0`–`9`, `+`,
  `/`), the last two `==`, decoding to 64 bytes. The check builds the graph as text, so a
  `value` holding a quote, a backslash or a line break could close the literal and add a
  triple of the caller's choosing (a `sig:signer`, say). The base64 alphabet holds none of
  those, so a value that passes needs no escaping and can only be one string. The refusal
  reads the caller's input alone, so it answers the same for every signer id.
- **No `sig:signer`.**

The graph is therefore byte-identical for a known and an unknown id and never contains a key
from the trust set. With no `sig:signer`, ikigai-sign's `signer_mismatch` return never fires,
so for an `Ed25519` graph a known Ed25519 key and the Ed25519 decoy both reach the signature
math.

**An `application` entry must hold an Ed25519 key.** If a known id's key were of another
algorithm, ikigai-sign would fail at key parse for it (`parse_ed25519_public`, `:556`) and do no
math, while the decoy for an absent id does the math, so the timing would show the id. Core
signs only with `ed25519`, so nothing is lost: a trust-set file whose entry lists `application`
in its `kinds` with a key that is not Ed25519 is refused when it is loaded (see
[Failure modes](#failure-modes)), and a Sink of such an entry on
`urn:iki:trust:signer:id:{id}` is refused the same way, `InvalidArgument` on `key`, before the
file is written (see [Adding a signer](#adding-rotating-and-removing-a-signer)). An entry not
trusted for `application` never reaches the math with its own key in this check: it is treated
as absent and gets the decoy (above).

**What `in` must be.** Before step 4, without touching a key, the check requires that `in`
begins with the bytes `ikigai-application-v1\n`, that its second line equals the `name`
argument, and that the rest is a `b3:` version digest followed by nothing. Otherwise it is
`InvalidArgument` on `in`. `name` follows core's rule (one segment, no `:`, see
[Verification](#verification-with-ikigai-signs-calls)); a `name` that fails it is
`InvalidArgument` on `name`. These checks run on the caller's input alone, so they answer the
same for every signer id.

**Who may read a draft's flag.** A draft that did not pass the application check is flagged.
The sender's answer to the arrival, and anything readable without `urn:cap:trust:read`, says
only "a draft, not vouched for by a signer this host trusts", one value for unsigned, unknown
signer, untrusted for this source and does not verify. So a sender cannot learn "unknown
signer" against "does not verify" from the flag, which would rebuild the membership oracle
closed under [Verification](#verification-with-ikigai-signs-calls). The cause is in the host's
log and on the draft's flag detail, which only a holder of `urn:cap:trust:read` reads: the
operator, and a reviewer the operator gives that scope.

## Where the trust set lives

The trust set is one file: `<config home>/trust-set.toml`, where the config home is ikigai-core's
`config_home()` (ikigai-core `src/config.rs:52-61`). The file is **not layered**: there is no
`{app}.trust-set.toml`. Core's layering merges key by key with the later file winning
(`:189-211`), so an app file could add trust that the shared file does not grant. Decision 2
rules out an app file, even one that may only narrow trust; if per-app trust is needed later,
a narrowing-only file gets its own design.

```toml
# <config home>/trust-set.toml
format = 1

[[signer]]
id = "sha256-3b1f…"                      # checked against the key on every load
publisher = "urn:iki:principal:name:acme" # the name this key speaks for
kinds = ["bundle", "script"]
sources = ["git:https://github.com/acme/components", "dir:/srv/bundles"]
ceiling = []                              # scopes this signer's work may ever hold here
key = """
-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEA…
-----END PUBLIC KEY-----
"""
# replaces = "sha256-…"                   # set while rotating, see below
```

The key is inline. ikigai-lisp anchors trust on a key IRI and warns that "whoever can write that
resource can swap the key" (ikigai-lisp `src/lib.rs:823-825`). Putting the key in the trust set
itself means the only way to change a trusted key is to change the trust set. The host serves
each key as `urn:iki:trust:key:signer:{id}`, a `urn:` IRI that ikigai-sign accepts
(ikigai-sign `src/lib.rs:1960`). Unlike ikigai-embedded's `urn:codekey:{file}`
(ikigai-embedded `src/lib.rs:2159-2180`), reading it needs `urn:cap:trust:read` (see
[Capabilities](#capabilities)).

**A host with no trust set accepts nothing on a signature alone.** If the file does not exist,
the trust set is empty. Every check refuses as `Denied`, and the host logs this sentence:

> This host trusts no signers, so it accepts nothing on a signature alone. There is no trust
> set at {path}. Add a signer to accept signed work.

That refusal covers every bundle, every imported script and every data-only arrangement that
would load only because it is signed. It does not affect work a person on this host publishes
directly, such as a script published with a Sink on `urn:script:{name}`. That work never needed
a signature.

A caller never sees this sentence. It sees only the not-accepted sentence (see
[Refusals](#refusals-and-their-sentences)), and the host writes this one to its log, where the
operator reads it. A trust set file that exists but cannot be read or parsed is treated the same way as no file,
fail closed **for new checks**, and the log names the file and the reason (see
[Failure modes](#failure-modes)). The host never accepts part of a broken file.

**Work already loaded keeps the last good set.** If the file stops parsing on a live host
(one typo in a hand edit), the host keeps the last trust set it read successfully, for work
already loaded only. That work is not rechecked and not unloaded. Every new check is refused,
and the host logs one line on each refused check until the file parses again. A file that
parses is the new set, and then the recheck under Decision 5 runs. Removing a signer is
therefore never done by breaking the file: a removal takes effect only from a file that
parses (Decision 16).

## Adding, rotating and removing a signer

All three are writes to `urn:iki:trust:signer:id:{id}`. A write rewrites the file atomically
(write a temporary file, then rename it) under an `if-version` precondition on the set's version.
A concurrent edit makes the write `Conflict`, as ikigai-script's `if-version` does (ikigai-script
`src/endpoints.rs:759-767`). An operator may also edit the file by hand. The host rereads it when
it changes, and either way the set's version changes.

**Add.** Sink a signer entry. The host computes the id from the key and refuses an entry whose
stated id differs (`InvalidArgument` on `id`). It refuses an entry that lists `application` in
its `kinds` with a key that is not Ed25519 (`InvalidArgument` on `key`), the Sink's form of the
refusal the file gets when it is loaded with such an entry, so neither door can put one in the
set. The same holds for an update that adds `application` to an entry, or a rotation's new
key. Adding an id that is already present is
`Conflict`; to change an entry, Sink it again with `if-version`.

**Rotate.** A rotation is two signers for a while. Add the new key as its own entry with
`replaces = "<old id>"`. Each key stays trusted for exactly what its own entry says. Then
remove the old entry once its work has been re-signed. During the overlap, the host accepts
work signed by either key. `replaces` is informational: it lets the host report "signed by a
key that is being replaced" and never widens anything. A new key is not trusted for more than
its own entry states.

**Remove.** Delete the entry. Deleting an id that is not present is `NotFound`. A removed
signer's work is refused from the next check on, with the not-accepted sentence.

**What happens to work the signer already signed, and to work that is already loaded.** The
rule is: whatever was accepted on a signature alone falls with the signature, and whatever a
person published stays published.

- **Data-only arrangements and bundles loaded on that signature.** They were accepted only
  because the signer was trusted. When the set's version changes, the host checks each loaded
  item again and unloads any that no longer pass. It reports each unload in one line, naming
  the item and the signer. Under Decision 5 the unload is at once, not at the next reload.
- **Application documents and imported scripts.** These landed as drafts, and a person
  published them. That publish was the person's act, so it stands. The host records which
  signer vouched for the draft, so an operator can find everything a removed signer once
  vouched for.
- **Application documents that are still drafts.** Removing a signer changes only the draft's
  flag: a draft it vouched for becomes flagged, as if it had arrived from an unknown signer. It
  stays a draft, and its authority once published does not depend on the signer (Decision 23).
- **The signer's ceiling term of a published script.** That work's authority includes
  the signer entry's `ceiling` as one term of the meet. When the work is accepted (a person
  publishes it), the host **snapshots** that term, as ikigai-script snapshots what the
  publisher held at publish (`grant_at_publish`, ikigai-script `src/authority.rs:552`). After
  that, removing, narrowing or widening the entry never changes it. So the term never widens.
  It also does not narrow on its own: a person reviewed the work and published it under that
  term, and that act stands. To stop the work, the operator retires it. The removal reports
  every published item the signer vouched for, so the operator can decide item by item
  (Decision 11).
- **Rotation does not disturb anything.** The old entry is still present until it is
  removed, so nothing it signed is rechecked into a refusal until then.

## The signed shape

### The statement

One statement form serves all three kinds. A statement is UTF-8 text: one field per line,
`<field> <value>`, each line ending with a line feed, no trailing whitespace, and fields in the
fixed order below. Multi-valued fields repeat the field name, one value per line, sorted by byte
order. A field the format does not define is refused, never ignored. The text sits between the
signature and the content, so there is no escaping: no value contains a line feed, and a scope
or IRI contains no whitespace.

```text
ikigai-signed/1 {kind}               ← the domain line
digest {tagged content digest}
name {the name it is offered under}
publisher {publisher IRI}
signer {signer id}
ceiling {urn:cap: scope}             ← zero or more, sorted
description {blake3 digest}          ← bundle only
form {outline|sexpr|turtle|jsonld}   ← arrangement only
```

An example for a bundle:

```text
ikigai-signed/1 bundle
digest blake3:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08
name probe
publisher urn:iki:principal:name:acme
signer sha256-3b1f…
ceiling urn:cap:fs:read:/data
ceiling urn:cap:net:connect:api.example.org:443
description blake3:1c0a…
```

**Everything a verifier relies on about a bundle is signed.** A bundle is more than its
artifact: it has a world and a WIT version, a grant ceiling and budgets, import bindings
(which kernel request each import is bound to), declared verbs and a purity declaration for
each export, and a publisher. Each of these changes what the host does. A rebound import can
send a call to a different kernel request inside the ceiling, and an impure export marked pure
gets stale answers cached. So the statement signs a digest of the **whole bundle
description**, in the `description` line. The description is one file served beside the
artifact. Its digest is `blake3:` and 64 lowercase hex digits over its exact bytes, like the
artifact digest. The verifier hashes the description bytes it fetched and compares that with
the `description` line **before it reads any field of the description**. A mismatch is the
digest-mismatch refusal on `description`. A field that appears both in the description and in
the statement (`name`, `publisher`, `ceiling`) must be equal in both, or the check refuses with
`InvalidArgument` on `description`. The format of the description file belongs to the bundle
design (R3c). This design requires only that every field the host acts on is in that file,
and that the host never takes one of those fields from anywhere else: not from the
component's own custom sections, and not from a file beside it. Decision 10 chose this, a
text statement that names the description by digest, over a signed graph of the description
itself, for format 1.

**The exact grammar.** A parser accepts exactly this and refuses everything else as
`InvalidArgument` on `statement`, with one exception: a `name` line that fails its kind's
grammar is `InvalidArgument` on `name`, as under
[Verification](#verification-with-ikigai-signs-calls), so a bad name has one class wherever it
is found:

- The whole statement is at most 8,192 bytes of UTF-8. A byte-order mark is refused. A
  carriage return anywhere is refused. Every line ends with one line feed, including the
  last, and there are no empty lines.
- A line is `field`, one space, `value`. A value is 1 to 1,024 bytes, with no space, tab, or
  control character (Unicode category Cc).
- Fields come in this order, and each appears exactly as often as stated: the domain line;
  `digest` once; `name` once; `publisher` once; `signer` once; `ceiling` zero to 64 times;
  then, for a bundle only, `description` once; then, for an arrangement only, `form` once,
  one of `outline`, `sexpr`, `turtle` or `jsonld`. A field out of order, repeated when it may
  not be, or belonging to another kind (`description` in a script or arrangement statement,
  `form` in a bundle or script statement) is refused.
- `ceiling` values are in strictly ascending byte order. So a duplicate is refused, not
  merged. A data-only arrangement's statement has no `ceiling` lines.
- `name` follows its kind's name grammar. `signer` is `sha256-` and 64 lowercase hex digits.
  `digest` is `blake3:` (bundle) or `sha256:` (script, arrangement) and 64 lowercase hex
  digits. `description` is `blake3:` and 64 lowercase hex digits.
- Format 1 has no number fields: budgets live in the bundle description. Any later number
  field is unsigned decimal, with no sign, no leading zero (except `0` itself) and no
  separator, and at most 2^64 − 1.

**Echoed text.** `name`, `source` and a parse error's text come from the sender, and some
refusal sentences echo them before any signature has verified. Before echoing, the host
removes every control character (Unicode categories Cc and Cf, which includes bidirectional
overrides) and cuts the text to 128 characters, marking the cut with `…`. A parse error names
the line by number and field, and never echoes more of the line than that bound.

**The domain line.** The first line is the domain string for the kind, so it is part of the
signed bytes. The three domain strings are:

- `ikigai-signed/1 bundle`
- `ikigai-signed/1 script`
- `ikigai-signed/1 arrangement`

A verifier checking a bundle requires the first line to be exactly `ikigai-signed/1 bundle`.
A statement signed as a script cannot be presented as a bundle, because changing its first
line changes the signed bytes and the signature no longer verifies. The prefix
`ikigai-signed/1` also keeps statements apart from the other bytes the same key might sign.
ikigai-script's content form starts with `ikigai-script/1` (ikigai-script
`src/model.rs:133`, `:145`). A Lisp program or a PROV-O record does not start with
`ikigai-signed/1` and fails the statement parse. Under Decision 7 a key may not also appear
in the code-signing list: a host that lists one key in both refuses to start.

**Why the signer id is inside the statement.** The host reads the statement's `signer` line,
looks up that id in the trust set, and verifies with the trusted key from that entry. If the
signature graph was made with another key, ikigai-sign answers `invalid` (ikigai-sign
`src/lib.rs:1068`). The host never parses the signature graph itself and never reads
`sig:signer`.

**Why the publisher is inside the statement.** It must equal the signer entry's `publisher`.
A key speaks only for the publisher its entry names, so a key trusted for Acme cannot sign
work that claims to be Globex's.

### The content digest, per kind

Each kind keeps the content name it already has. The statement carries that name tagged with
its algorithm, and the consumer recomputes it from the bytes it fetched. A mismatch is a
refusal (see below). Each of the three kinds already has its own content identity: the
runtime's artifact digest, ikigai-script's version digest and core's application-document
version. This design adds no fourth name for any of them. The one new identity is for the
data-only arrangement, which has none today: a program-free file in any of the four forms is
not an application document under Decision 4, so core's identity does not apply to it. A
file with an `app:Application` root is never one: under Decision 24 it takes core's path,
program or not, with core's `b3:` version as its one identity.

| Kind | Digest | Computed over | Already defined at |
|---|---|---|---|
| `bundle` | `blake3:` and 64 lowercase hex digits | The component or core module's exact bytes | `crates/ikigai-runtime/src/loader.rs:19-21` |
| `script` | `sha256:` and 64 lowercase hex digits | `Version::canonical()`: language, sorted `requires`, optional budget, source | ikigai-script `src/model.rs:130-189` |
| An arrangement that holds a program (an application document) | No statement. Core's `b3:` version digest | Core's canonical N-Triples, without the signature and status triples | ikigai-core `docs/design/application-document.md`, section 4 |
| `arrangement`, data-only, in any of the four forms | `sha256:` and 64 lowercase hex digits | The arrangement file's exact bytes. Anything it references (an asset) is named inside it by its own digest. | New, Decision 4 |

Digests are compared as written, so the statement must carry the lowercase spelling. The test
`a_digest_is_lowercase_tagged_hex_and_compared_as_written`
(`crates/ikigai-runtime/src/loader.rs:198`) pins that for the bundle digest, and the doctest
on ikigai-script's `Version::digest` pins it for scripts (ikigai-script `src/model.rs:161-178`).

**The declared ceiling, per kind.**

- **Bundle.** The `ceiling` lines are the bundle's declared grant ceiling, equal to the
  description's. The world, WIT version, budgets, import bindings, verbs and purity come from
  the description, once its digest has matched. The budgets join the runtime's existing meet
  (`crates/ikigai-runtime/src/limits.rs:4-9`).
- **Script.** The `ceiling` lines must equal the version's `requires`, which the digest
  already covers. A mismatch is `InvalidArgument` on `ceiling`.
- **Arrangement.** Only a data-only arrangement has a statement, and its `ceiling` is always
  empty: it has no program to hold authority. An application document's authority is core's
  `app:authority` and core's meet (ikigai-core `docs/design/application-document.md`,
  section 3).

### Two arrangement cases

This section follows ikigai-ui's ui-config note (ikigai-ui `docs/design/ui-config.md`, main
at commit `823e965`, decided 2026-12-22), which this design must serve as its third
consumer. A ui-config is data, written in one of four forms: an outline, an s-expression
datum, Turtle or JSON-LD (ui-config note, section 1, "a config in a format"). Its section 5
says: one trust set shared with bundles and scripts; a data-only ui-config loads on a trusted
signature; one that holds a program is an application document that lands as a draft; an
unsigned data-only one is admitted only from a local directory, by an explicit setting. This
design narrows the third: a ui-config that holds a program is an application document only
when it is written under core's `app:Application` root. One that holds a program and is not
written under core's root is refused, `InvalidArgument` on `content`, rather than landing as
a draft (see [the case test](#the-case-test), branch B).

**The case is decided by program or no program, never by written form** (Decision 4, decided
by the owner on 2026-12-22). In any of the four forms:

1. **A data-only arrangement** (it holds no program) loads on a trusted signature, through
   the statement shape with the domain line `ikigai-signed/1 arrangement`. Its content digest
   is `sha256:` over the file's exact bytes. This holds for a Turtle or JSON-LD file too. It
   never holds for a file whose root is an `app:Application`, even one that holds no program:
   under Decision 24 such a file takes core's path, as case 2 does.
2. **An arrangement that holds a program, written under core's `app:Application` root** (and,
   under Decision 24, any file with that root) is an application document. A ui-config that
   holds a program and is not written under core's root is refused, not landed as a draft. It is
   identified and signed exactly as core says, unchanged: its version is the `b3:` content id
   over the canonical N-Triples of its graph without the signature and status triples, and the
   signed bytes are `"ikigai-application-v1\n" ‖ name ‖ "\n" ‖ version-digest`, with the
   signature carried inside the document (ikigai-core `docs/design/application-document.md`,
   decisions 3 and 4, section 4). Core's identity is over the graph, so it is the same whichever
   form denotes that graph; an s-expression document reaches the graph through ikigai-sexpr's
   front end (section 7). It has no statement, and a statement served beside it is ignored. It
   always lands as a draft, and only a person publishes it (section 5). The trust set does not
   change what is signed. It decides only **whose** signature counts, through
   `urn:iki:trust:check:kind:application` (see [Resource map](#resource-map)).

Which case a file is in is decided by [the case test](#the-case-test), from the content bytes
alone, before the statement, the signature or the trust set is read.

**Unsigned and unknown-signer arrangements.**

- **An application document** that is unsigned, whose signature does not verify, or whose
  signer is not trusted for it and its source lands as a **flagged draft**, as core says
  (ikigai-core `docs/design/application-document.md`, section 11). It is never refused
  outright. A trusted signature removes the flag, and the document is still a draft until a
  person publishes it.
- **A data-only arrangement with a trusted signature** loads.
- **An unsigned data-only arrangement** is admitted only when both hold: it came from a `dir:`
  source (a directory on this machine), and the host's ui-config policy sets
  `unsigned = "local-only"` (ui-config note, section 4). The default is `unsigned = "refuse"`.
  It is never admitted from a `url:` or `git:` source, whatever the setting. When it is
  admitted, the trust set is not consulted and the host labels it as unsigned and local.
- **Any other data-only arrangement** (unsigned from a network source, unsigned with the
  default setting, or signed by a signer that is not trusted for it) is refused, `Denied`, as
  the ui-config note says ("Untrusted or unsigned: Denied, in words", section 8). Nothing is
  stored, and the host keeps whatever arrangement it had.

**Two differences from the ui-config note, both decided.** Each is a numbered decision, made
by the owner on 2026-12-27.

- **Whom the host policy names.** The note's policy names whom it accepts as
  `trust = ["urn:iki:principal:name:design-team"]` (section 4). This document names a signer by
  its key's signer id, with a publisher IRI the operator assigns. Under Decision 21 the
  `trust` list names publishers: a signer counts for a ui-config only if its entry's
  `publisher` is in the list, and the trust set spells publishers
  `urn:iki:principal:name:{name}`, so the note's example needs no change. The list can only
  narrow the trust set, never add a key.
- **The source path.** The note writes a source as `dir:~/.ikigai/ui` (section 4). This
  document needs an absolute path, because a `dir:` entry is canonicalized and compared.
  Under Decision 22 the host expands a leading `~/` in the policy file to the home directory
  of the user it runs as, once, when it reads the policy, then canonicalizes the result as any
  `dir:` entry; `~user` and a `~` anywhere else are refused, and the trust-set file itself
  stays absolute-only.

### The case test

"Holds a program" is a rule a verifier runs on the content bytes alone, before it reads the
statement, the signature or the trust set. It runs nothing in the file and fetches nothing.

**1. Bound the bytes.** The file is at most 32 MiB, core's `MAX_APPLICATION_BYTES` (ikigai-core
`docs/design/application-document.md`, section 9), and valid UTF-8 with no byte-order mark.
Otherwise it is refused, `InvalidArgument` on `content`.

**2. Parse it to one graph, by its declared form.** The form comes from the source's media
type or file extension, and a file that does not parse as that form is refused, never retried
as another form. When the source gives both and they disagree (a `.ttl` file served as
`application/ld+json`), the file is refused, `InvalidArgument` on `content`, and neither is
preferred. When it gives neither, the file is refused the same way.

**The form is signed.** The media type and the extension are chosen by whoever serves the
file, not the signer, and one byte string can be valid in two forms with two different graphs.
So an arrangement statement carries a `form` line (see [the exact grammar](#the-statement)),
the consumer passes the form its case test parsed to the check as the `form` argument (one of
`outline`, `sexpr`, `turtle` or `jsonld`), and after the signature verifies the check refuses
a statement whose `form` line differs from that argument, `InvalidArgument` on `form`. A mirror therefore cannot make a
signed file load as a graph its signer never meant. For an application document the form needs
no signing: core's signature is over the graph's version (section 4), so a different form that
yields a different graph has a different version and its signature does not verify. An
unsigned data-only file from a local `dir:` source has no signature to bind the form to; there
the form comes from the extension alone, and the operator chose that directory.

| Form | What is parsed | What runs |
|---|---|---|
| Outline | ikigai-ui's outline reader, to the same graph as the config's `as=turtle` transreption (ui-config note, section 1) | Nothing: a reader of data |
| S-expression datum | Core's s-expression subset (section 7): lists, lowercase symbols, strings, integers, comments, depth at most `MAX_SEXPR_DEPTH` (64, section 9), then ikigai-sexpr's front end, which maps `(application …)` to the graph (core's note: "the mapping to the Turtle terms is ikigai-sexpr's") | Nothing: the subset has no reader macros, quote or evaluation |
| Turtle | A Turtle parser, to triples | Nothing |
| JSON-LD | JSON, then JSON-LD expansion with **inline contexts only**. A remote `@context` is refused, so nothing is fetched and no one but the file decides what its terms mean | Nothing |

Every form is held to core's other bounds (section 9): at most 4,096 parts and 65,536 nodes.
Exceeding one is a refusal, never a truncation.

**3. Find the root, and with it the branch.** The root of a graph is the one node that is the
subject of at least one triple and the object of none. A graph with no such node, or more than
one, is refused, `InvalidArgument` on `content`. A blank node anywhere is refused, as core
refuses it (section 11, `BlankNode`), so "the same node" is always an IRI comparison. That
includes list cells: Turtle's `( … )` collection syntax and JSON-LD's `@list` make blank
nodes, so a list in a ui-config is written with IRI-named cells (`rdf:first` and `rdf:rest` on
IRIs), or the file is refused. The root's type picks one of two branches before step 4 runs:

- **Branch A: the root is typed `app:Application`.** The file is an application document
  (Decision 24). Steps 4 and 5 still run over every triple **except the root exemption**, so
  that step 5's refusals hold under either root: the root's `rdf:type app:Application`
  triple, its `app:name` triple, its `app:format` triple (core's example root carries
  `app:format 1`, ikigai-core `docs/design/application-document.md`, section 10), and the
  triples core leaves out of
  a document's identity (`app:signature` and `app:status`, ikigai-core
  `docs/design/application-document.md`, section 4) with the `app:Signature` node the
  signature triple leads to. If any triple outside the exemption has a term off the data-only
  list or a value step 5 calls a program, the file is an **application document** and goes to
  core's path, where core's loader applies its own vocabulary check and may still refuse it.
  If every triple outside the exemption passes, the file is **"an `app:Application` root and no
  program"**, and under Decision 24 it takes core's path too: an application document, with
  core's `b3:` version as its one identity, that lands as a draft. It is never checked as an
  `arrangement` statement, and a statement served beside it is ignored.
- **Branch B: the root is not typed `app:Application`.** The root must be typed with a ui-config
  root class on the data-only list, or the file is refused. Steps 4 and 5 run over every triple,
  with no exemption. If all pass, the file is **data-only**. If any term or value would make it
  a program, the file is **refused**, not sent to the draft path: core requires an
  `app:Application` root and refuses unknown terms (ikigai-core
  `docs/design/application-document.md`, sections 1 and 2), so no application document exists
  for it to become. A ui-config that holds a program is an application document only when it
  is written as one, under core's root. Format 1's data-only list has no ui-config root class
  yet (see step 4), so in format 1 every branch-B file is refused.

**The outcomes are a closed set.** Every file gets exactly one of three: **data-only** (checked
as an `arrangement` statement), **application document** (to core's path, through
`urn:iki:trust:check:kind:application`), or **refused** (`InvalidArgument` on `content`). The
steps decide in this order, and the first that decides wins: the bounds of step 1, the parse of
step 2 and the root of step 3 refuse first; then any value step 5 refuses; then, by branch:
in branch A an application document, program or not (Decision 24); in branch B, data-only, or
refused when it holds a program.

| Root | Every term and value outside the exemption passes | A term or value makes it a program | A value step 5 refuses |
|---|---|---|---|
| Typed `app:Application` (branch A) | Application document (Decision 24) | Application document | Refused |
| Typed with a ui-config root class on the list (branch B) | Data-only | Refused | Refused |
| Typed otherwise, untyped, none, or more than one | Refused | Refused | Refused |

**4. Decide on the graph, by full IRIs, with an allow-list over every namespace.** Every
predicate and every class (every object of `rdf:type`) in the graph, in **any** namespace, is
compared as a full IRI, after prefixes and contexts are expanded, with the **data-only
list**. A term that is not on the list makes the file a program. There is no namespace the
test skips: a term in a third namespace (`https://example.org/ns#run`) counts exactly as an
unknown `app:` term does. The namespaces in play today are:

- core's vocabulary, `app:` = `https://ikigai-rs.dev/ns/app#` (ikigai-core
  `docs/design/application-document.md`, decision 11), and core's kernel vocabulary `ik:` =
  `https://ikigai-rs.dev/ns#` (the same note, section 10);
- ikigai-ui's vocabulary. ikigai-ui main (commit `823e965`) publishes the UI model's terms:
  `assets/context.jsonld`, whose `@vocab` is `urn:iki:ui:property:name:` (so a property is
  `urn:iki:ui:property:name:{name}`), with node kinds as classes
  `urn:iki:ui:kind:name:{kind}` (`heading`, `text`, `field`, `button`, `link`, `image` and the
  rest) and structures `urn:iki:ui:structure:name:{name}` (`reference`, `region`); and
  `assets/kind.ttl`, a SHACL shape that closes the node kinds to that list. What is **missing**
  is the ui-config-level terms: the ui-config root class, and the classes and predicates for
  screens, slots, flows, flow steps and gates, setting defaults and theme tokens (the
  ui-config note, sections 1 to 3, describes them but names no IRIs). Follow-on item 11 asks
  ikigai-ui to publish those, and a value grammar for each predicate, model terms included.
  Until it does, the format 1 list holds no ikigai-ui term and no ui-config root class, so
  every branch-B file is refused (step 3) and every branch-A file that uses an ikigai-ui term
  goes to core's path: the rule fails toward refusal or core's path, never toward loading;
- `rdf:` = `http://www.w3.org/1999/02/22-rdf-syntax-ns#`, of which only `rdf:type`,
  `rdf:first`, `rdf:rest` and `rdf:nil` are on the list.

The data-only list names screens, elements, slots, flows, flow steps and their gates as data,
setting defaults, theme tokens, and the ui-config root class. Nothing in `app:` is on it in
format 1. So outside the root exemption, `app:Program`, `app:programs`, `app:language`,
`app:answers`, `app:arrangement`, `app:Request`, `app:Lens`, `app:Need`, `app:authority` and
every other `app:` term make the file a program: in branch A it goes to core's path, and in
branch B it is refused. Because every term is checked, the program markers of core's section 1
need no list of their own: they are simply not on the allow-list.

**5. What the test does with values.** The allow-list governs terms. These cases are about
what a value holds:

- **An element, flow gate or lens that names code.** A program. Any value that names a
  resource under one of the **code prefixes** makes the file a program, whatever predicate
  holds it, and whether the value is written as an IRI or as a literal. The literal case
  matters: in ikigai-ui's context, `resource`, `action`, `href`, `src` and `verb` are plain
  strings (`assets/context.jsonld`), so a JSON-LD file with `"resource": "urn:script:x:result"`
  gives a literal, not an IRI, and a rule that looked only at object IRIs would miss it. So the
  rule applies to every object IRI and every literal whose text, compared ASCII
  case-insensitively, begins with a code prefix. Naming code that runs when the screen is shown
  is holding a program, even if the code is stored elsewhere.
- **The code prefixes are a fixed list,** part of this format and never host configuration, so
  the case is decided by the content bytes alone and is the same on every host: `urn:script:`
  (ikigai-script's programs), `urn:lisp:` (ikigai-lisp's evaluator and programs) and
  `urn:iki:ui:lisp:` (ikigai-ui's Lisp screen compiler, `urn:iki:ui:lisp:compile`, ikigai-ui
  `src/lib.rs:32`). A new prefix needs a new revision of this list, which can only make more
  files programs.
- **A Lisp screen.** Its marker term is gone from the list, so it is recognized by what it must
  contain: either a reference under a code prefix (`urn:lisp:` or `urn:iki:ui:lisp:`), which is
  a program by the rule above, or the program's text in a literal. Program text can sit only
  under a predicate, and no predicate on the data-only list has a value grammar that admits it
  (step 5's grammars, next), so the text is either under a term off the list, which makes the
  file a program, or under a listed term whose grammar it fails, which refuses it.
- **A lens's SPARQL text.** A program. A lens is `app:Lens`, which is not on the list, and a
  query text in any literal on a lens or anywhere else is not data: it reads across resources
  and can name a `SERVICE`. A data-only ui-config may refer to a lens only by IRI, as the value
  of a predicate on the data-only list whose value grammar admits a lens IRI; follow-on item 11
  names that predicate and its grammar, and until then no such predicate is on the list. The
  case test never asks which lenses a host has: what is data-only is decided by the file's
  bytes and this format's fixed list alone, the same on every host. Whether the lens a data-only
  file names exists on this host is a question for when the screen is shown, not for the case
  test.
- **A setting default or theme value that holds stylesheet or script text.** Refused,
  `InvalidArgument` on `content`, in every case: the ui-config note forbids a ui-config to
  "ship stylesheet text or script" (section 3), so such a file is neither loaded nor a draft.
  Each predicate on the data-only list carries a value grammar (a theme token is a color, a
  length, a number or a name; a setting default is the setting's own type), and a literal that
  does not match its predicate's grammar is refused this way.
- **An asset a data-only file names.** An asset is named by its own digest (see
  [The content digest, per kind](#the-content-digest-per-kind)) and must have a media type on
  a fixed list that follow-on item 11 publishes. Until then the list is empty, and a file that
  names an asset is refused, `InvalidArgument` on `content`. The list must leave out any type
  that can carry script or fetch: an SVG image can hold `<script>` and event attributes, so
  `image/svg+xml` is not on it, nor is HTML.
- **A JSON-LD key that expansion drops, and one it does not.** Under ikigai-ui's own context
  a key is **not** dropped: its `@vocab` is `urn:iki:ui:property:name:`, so `"onload": "…"`
  expands to the predicate `urn:iki:ui:property:name:onload`. That predicate is not on the
  data-only list, so the file is a program (branch A) or refused (branch B), never data-only.
  Only under an inline context with no `@vocab`, where nothing maps `onload` to an IRI, is the
  key dropped by JSON-LD expansion; then it never reaches the graph. The test decides on the
  expanded graph, and the host loads that same graph, never the raw JSON, so a dropped key
  never reaches the loaded model either. A host that read the raw JSON beside the graph would
  have to run the test on what it reads.
- **An include other than an inline JSON-LD context.** Refused, `InvalidArgument` on
  `content`. The test reads one file and fetches nothing, so a file whose meaning depends on
  another (`owl:imports`, a remote `@context`, an outline or s-expression include) cannot be
  tested and is not loaded. `owl:imports` is not on the list, but it is refused rather than
  sent to core's path, because even core's loader would have to fetch to read it.

A branch-B graph whose root passes step 3 and whose every term and value passes steps 4 and 5
is data-only. A branch-A graph that passes them all is still an application document, under
Decision 24 (step 3).

**6. The edge cases.**

- **An empty file, or one that is only comments or whitespace,** is not a ui-config: it has no
  root. It is refused, `InvalidArgument` on `content`, in both cases and from every source.
- **A file with an `app:Application` root and no program**, as step 3 defines it (every triple
  outside the root exemption passes steps 4 and 5), is an application document (Decision 24,
  option (a)). Decision 4 says a ui-config that holds a program is an application document;
  Decision 24 adds that any file with core's root is one, program or not, so it takes core's
  path, has core's `b3:` version as its one identity, and lands as a draft. It is never given
  a `sha256:` statement digest.
- **A file with more than one root, or none,** is refused, `InvalidArgument` on `content`
  (step 3).

**Why a signer cannot move a program into the data-only case.** The test reads only the
content bytes. The statement's domain line, its fields, and anything the signer controls
outside the content are not inputs, so no choice of domain line or field changes the case. A
choice of form does not either: all four forms are parsed to one graph and the same rule runs
on it, by full IRI, so a prefix, an alias or a JSON-LD context cannot rename `app:Program`
into something else, and a remote context that could mean one thing at check time and
another at load time is refused. Which form is parsed is signed in the `form` line, so a
mirror cannot pick a second form for the same bytes. Every predicate and class, in every
namespace, is on the allow-list or makes the file a program, so a new, misspelled or foreign
term fails toward core's path under an `app:Application` root, where core's own check
applies, and toward refusal under any other root; never toward loading. Finally, the host loads the graph it tested,
from the same bytes, never a second fetch or a second parse with another reader.

### The signed package

A source serves up to four files side by side, under one stem:

- `{stem}`: the content. For a bundle this is the `.wasm` file; for a script, the version as
  ikigai-script stores it; for a data-only arrangement, the file. An application document is
  not served this way, because it carries its own signature.
- `{stem}.description`: for a bundle only, the bundle description that the `description`
  line names.
- `{stem}.statement`: the statement's exact bytes.
- `{stem}.statement.sig.ttl`: ikigai-sign's signature graph over the statement.

A publisher makes the signature with `urn:sign:sign`, with `in` set to the statement and `key`
set to their private key resource. That needs `urn:cap:sign` (ikigai-sign `src/lib.rs:155`,
`:1754`). The key stays in ikigai-secret or wherever the publisher keeps it.

## Verification, with ikigai-sign's calls

`urn:iki:trust:check:kind:{kind}` takes five arguments for a script and six for a bundle or an
arrangement: `name` (the name the consumer is loading the work under), `statement` (the
bytes), `sig` (the graph), `source` (where the consumer fetched the content, see
[Source matching](#source-matching)), `digest` (the content digest the consumer computed from
the bytes it fetched); for a bundle only, `description` (the bundle description's bytes); and
for an arrangement only, `form` (the written form the consumer's case test parsed the content
as: `outline`, `sexpr`, `turtle` or `jsonld`).

**The name is bound.** The statement signs `name`, and the check compares the statement's
`name` line with the `name` argument after the signature verifies. A mismatch is refused, so a
source cannot serve a trusted signer's valid package for `debug-panel` under the name `login`.
A name follows its **kind's own grammar**, so the check never refuses a name its kind allows:

- `script`: ikigai-script's rule, unchanged. 1 to 64 bytes; the first a lowercase ASCII letter
  or digit; the rest lowercase ASCII letters, digits, `-` or `_`; and not one of its reserved
  names, `eval`, `catalog`, `public`, `outcome` and `principal` (ikigai-script
  `src/name.rs:78`, `:81`, `:96-117`, at commit `9f2722a`). So `daily_report` can be signed,
  and `eval` cannot.
- `bundle` and `arrangement`: no grammar is defined for them yet, so format 1 uses the
  script rule, `[a-z0-9][a-z0-9_-]{0,63}`, until the bundle design (R3c) or the ui-config
  note defines one. They inherit the whole rule, reserved names included, so `eval`, `catalog`,
  `public`, `outcome` and `principal` are not bundle or arrangement names either. A later
  grammar may only narrow this one for its kind.
- `application`: core's name, whatever core accepts. Core's section 4 says only that it is one
  segment with no `:` (ikigai-core `docs/design/application-document.md`, section 4); the
  check takes the name core's loader already accepted and adds no rule of its own.

The script, bundle and arrangement grammars admit no colon, slash, dot or whitespace. An
application name is held only to what core's section 4 says: one segment, no `:`. A `name`
argument or a statement's `name` line that does not match its kind's grammar is
`InvalidArgument` on `name`, in both places. The check runs these steps in order and stops at
the first refusal.

The steps are split at the signature. Before a signature verifies, the caller is
unauthenticated: anyone can call the check with a junk signature. So before that point the
check tells the caller nothing about what the host trusts. Steps 1 to 3 look only at the
caller's own input. Steps 4 and 5 consult the trust set, and every refusal they give is the
same sentence, the **not-accepted** sentence, which names only the signer id the caller
presented. The full reason (no trust set, unknown signer, a signature that does not verify)
goes to the host's log, which an operator reads.

1. **Is a signature present and usable as text?** A missing or empty `sig` is a refusal. A
   `sig` over 16,384 bytes or not valid UTF-8 is `InvalidArgument` on `sig` (see step 5).
2. **Parse the statement.** If it is malformed, refuse as `InvalidArgument` on `statement`.
3. **Is the domain line for this kind?** If the first line is another kind's domain string,
   refuse with the other-kind sentence.
4. **Is the signer known?** Look up the `signer` id in the trust set. If there is no trust set,
   or the id is absent, the check still runs step 5, against the decoy key (below), so that the
   answer's class and sentence do not show whether the id is present. It then refuses with the
   not-accepted sentence. The decoy does **not** even out the time; see
   [What the timing still shows](#what-the-timing-still-shows).
5. **Does the signature verify?** Issue ikigai-sign's verify through the kernel. This is the
   call ikigai-lisp already makes (ikigai-lisp `src/lib.rs:877-885`) and ikigai-layers makes
   (ikigai-layers `src/onboard/apply.rs:253-264`):

   ```rust
   let verify = Request::new(
       Verb::Source,
       Iri::parse("urn:sign:verify").expect("a constant IRI"),
   )
   .with_arg("in", ArgRef::Inline(statement_bytes))
   .with_arg("sig", ArgRef::Inline(sig_graph_bytes))
   .with_arg("key", ArgRef::Inline(format!("urn:iki:trust:key:signer:{id}").into_bytes()));
   // Under the authority the host delegated to this binding, never the caller's.
   // Any Err, like any verdict that is not `valid:`, is the not-accepted sentence.
   let accepted = match inv.issue_granted(verify).await {
       Ok(answer) => answer.bytes.starts_with(b"valid:"),
       Err(_cause) => false, // logged, never returned to the caller
   };
   if !accepted {
       // refuse: Denied, the not-accepted sentence
   }
   ```

   The sub-request is issued with `Invocation::issue_granted` (ikigai-core
   `src/endpoint.rs:2182`), not `issue`. `issue` would carry the caller's capability into the
   key read, and the check needs nothing while the key needs `urn:cap:trust:read`, so every
   check would be `Denied`. `issue_granted` runs the sub-request under the authority the host
   delegated to this binding with `Kernel::with_grants` (ikigai-core `src/kernel.rs:2980`): the
   host grants the prefix `urn:iki:trust:check:` exactly `urn:cap:trust:read`, so the
   delegated read resolves the key and nothing more. Where no grant covers the binding, core
   refuses with `Denied` rather than falling back to the caller (`src/endpoint.rs:2165-2169`);
   under step 5's rule that too is the not-accepted sentence, and the log says the grant is
   missing. The arguments are typed values the check built (`in`, `sig`, and a key IRI from the
   trust entry), never strings interpolated from the caller, as core's warning on
   `issue_granted` asks (`:2176-2178`).

   The host mounts `ikigai_sign::space()` (ikigai-sign `src/lib.rs:1661`) and its own trust
   space in the kernel the check runs in, as ikigai-embedded does for `urn:lisp:run`
   (ikigai-embedded `src/lib.rs:2159-2180`). The comparison is on `valid:`, with the colon,
   as in ikigai-layers. Decision 6 is about replacing the prefix comparison with a typed
   verdict.

   **Every outcome of steps 4 and 5 that is not a `valid:` verdict is the one not-accepted
   sentence.** That includes every `Err`. ikigai-sign parses the key against the graph's
   `sig:algorithm` and decodes `sig:value` only after that (ikigai-sign `src/lib.rs:1019-1028`,
   `:1075-1086`), and it reports a graph error and a key error alike as
   `CoreError::Endpoint(String)` (`:1797-1803`). So if the check mapped those errors to their
   own classes, a junk `sig:value` or a wrong `sig:algorithm` would answer differently for a
   known signer id (a key parsed, then an error about `sig`) than for an unknown one (the
   decoy), and the class would tell a caller with no valid signature whether an id is in the
   trust set. The rule is therefore: once the trust set has been consulted, a verdict that is
   not `valid:`, an `Err` of any kind from `urn:sign:verify`, an unresolvable key, and an
   absent id all give the caller `Denied` with the not-accepted sentence, and nothing else.
   The cause (the verdict text, the error text, which entry) goes to the host's log only. A
   key that cannot be used is the host's own fault, and it is caught earlier, when the file
   is loaded (see [Failure modes](#failure-modes)).

   **The decoy answers the same way for every `sig:algorithm`.** The decoy is an Ed25519 public
   key the host generates once, on its first start, discarding the private half at once, so no
   signature can ever verify against it. Its public half is stored in its own file, `<config
   home>/trust-decoy.pem`, beside the trust set and never inside it, so an edit of the trust set
   cannot touch or list it. The host serves it as `urn:iki:trust:decoy:algorithm:ed25519` (type
   `decoy`, partitioned by `algorithm`), and reading it needs `urn:cap:trust:read`, the scope
   the host already grants the check's binding for keys. Until ikigai-sign ships the verify mode
   Decision 8 (c) needs, the host serves only the `ed25519` decoy; with that mode it serves one
   per algorithm under the same template, each named by ikigai-sign's algorithm id in lowercase
   ASCII (`ed25519`, `es256`, `ml-dsa-65`, `ed25519+ml-dsa-65`), so ikigai-sign can form the
   decoy's IRI from the graph's `sig:algorithm` by lowercasing it, and core's `ed25519` already
   has that spelling. Against a graph that names Ed25519 the decoy gives an `invalid:` verdict;
   against ES256, ML-DSA-65 or the hybrid ikigai-sign answers an `Err` at key parse; and against
   a `sig:algorithm` it does not verify at all it answers the verdict `invalid: unsupported
   algorithm`, not an `Err`, before any key is parsed (ikigai-sign `src/lib.rs:1019-1028`,
   `:1041-1049`). Under the rule above every one of those is the not-accepted sentence, so for
   every `sig:algorithm` an unknown id gets the same **class and sentence** as a known id whose
   signature does not verify. It does not get the same amount of work; that is next.

   **The only refusal on `sig` comes before step 4.** Step 1 also checks the `sig` argument
   without reading it as a signature: it must be at most 16,384 bytes and valid UTF-8 (a
   Turtle document is UTF-8). That check runs before the trust set is consulted and never
   touches a key, so it answers the same for every signer id. A `sig` that fails it is
   `InvalidArgument` on `sig`. Nothing after step 3 is ever `InvalidArgument` on `sig`.
6. **Is the signer trusted for this kind and this source, and does the publisher match?** These
   checks run only after the signature verifies. A refusal here may say which check failed
   (kind, source or publisher), but it never lists the kinds, sources or publisher the host
   accepts for that signer.
7. **Is it the name asked for?** If the statement's `name` line differs from the `name`
   argument, refuse with the name-mismatch sentence.
8. **Does the content match?** If the `digest` argument does not equal the statement's
   `digest` line, refuse with the digest-mismatch sentence. For a bundle, the check also
   takes `description` (the description bytes), hashes it, and compares the result with the
   `description` line before it parses anything in it. For an arrangement, the statement's
   `form` line must equal the `form` argument, the form the consumer's case test parsed, or the
   check refuses, `InvalidArgument` on `form`.
9. **Answer** the record described under [Resource map](#resource-map).

Steps 1 to 3 run before any cryptography, so a malformed or mislabeled statement costs the
host no verification. A statement that names a signer id always costs one `urn:sign:verify`
request, real or decoy. One request is not one amount of work, as the next section says.

### What the timing still shows

The decoy keeps membership out of the answer's class and sentence. It does not keep it out of
the time. In ikigai-sign main (`src/lib.rs:1075-1092`, `verify_ed25519`, at commit `2fadb58`),
verification parses the key, then returns an `invalid:` verdict at `signer_mismatch`
(`:1064-1073`) when the graph's `sig:signer` differs from the provided key, and only after that
decodes `sig:value` and runs `verify_strict`. ES256, ML-DSA-65 and the hybrid make the same
pre-check (`:1106`, `:1423`, `:1449`, `:1470`, `:1488`). So:

- A caller who writes a candidate key into `sig:signer` and presents that key's id gets, for a
  known id, a full signature verification (the key matches `sig:signer`, so the math runs and
  fails), and for an unknown id, none (the decoy differs from `sig:signer`, so it returns at
  the pre-check).
- For `sig:algorithm` ES256, ML-DSA-65 or the hybrid, the Ed25519 decoy fails at key parse,
  while a known key of that algorithm does the math.
- The converse: for `sig:algorithm` `Ed25519` and a known id whose key is of another algorithm
  (ES256, ML-DSA-65 or the hybrid), the known id errors at key parse and does no math, while
  the Ed25519 decoy for an unknown id does the math. Here the unknown id is the slower one. The
  application check does not have this case: an entry not trusted for `application` is treated
  as absent and gets the decoy, and an entry trusted for it must hold an Ed25519 key (see
  [Resource map](#resource-map)); the statement check does.

What is left is therefore **a difference of one signature verification** between a known and
an unknown id. A caller can repeat the check without limit and average the noise away,
because refusals are never cached (see [Caching](#caching)) and the check needs no capability.
The caller needs only a candidate key (public keys are public), not a valid signature.
Decision 8 closes this with option (c): ikigai-sign gains a verify mode that always completes
the signature math, and the host holds one decoy per algorithm, so a known and an unknown id
cost the same verification. Until ikigai-sign ships that mode, option (a) is the stated state:
the check stays open, this difference of one signature verification is stated here and in
the check's documentation, and test 4 pins it.

## Refusals and their sentences

Every refusal names the thing refused and, where there is one, what to do about it. The
sentences use no backticks or other Markdown punctuation, because ACCESSIBILITY.md records
that as a current failure in this repository's grant messages (`ACCESSIBILITY.md:76`, the row
"Plain-text names avoid Markdown punctuation"). `{kind}` is spelled as a word in sentences: a
bundle, a script, an arrangement.

| Condition | Class | Sentence |
|---|---|---|
| Steps 4 and 5, any outcome that is not a `valid:` verdict: no trust set, an unknown signer, a verdict that is not `valid:`, any `Err` from `urn:sign:verify` (graph or key), an unresolvable key; and, before step 4, an application check whose `algorithm` is not `ed25519` (one sentence for all) | `Denied` | This host does not accept work signed by {presented signer id}. |
| Missing signature | `Denied` | {name} has no signature, so it cannot be accepted on a signature. |
| Application check: `in` does not begin with `ikigai-application-v1` and a line feed, its name line differs from `name`, or the rest is not a `b3:` digest (before the trust set is consulted) | `InvalidArgument` (`in`) | The signed bytes for {name} are not an application document's signed form, so they cannot be checked. |
| Application check: a `value` that is not the padded standard base64 of 64 bytes (before the trust set is consulted) | `InvalidArgument` (`value`) | The signature value for {name} is not the base64 text of an Ed25519 signature, so it cannot be checked. |
| A signature over 16,384 bytes or not UTF-8 (step 1, before the trust set is consulted) | `InvalidArgument` (`sig`) | The signature for {name} is too large or is not text, so it cannot be checked. |
| Malformed statement | `InvalidArgument` (`statement`) | The statement for {name} is not a valid signed statement: {what is wrong, naming the line}. |
| A signature for another kind | `InvalidArgument` (`statement`) | {name} was signed as {other kind}, not as {kind}, so it cannot be accepted as {kind}. |
| After verification: signer not trusted for this kind | `Denied` | {signer id} is not trusted here for this kind of work, so {name} is refused. |
| After verification: signer not trusted for this source | `Denied` | {signer id} is not trusted here for work fetched from {source}, so {name} is refused. |
| After verification: publisher does not match the signer | `Denied` | {name} names a publisher that {signer id} does not speak for here, so it is refused. |
| Name mismatch | `InvalidArgument` (`name`) | The package for {requested name} is signed for another name, so it cannot be loaded as {requested name}. |
| Digest mismatch | `InvalidArgument` (`digest`) | {name} from {source} hashes to {actual}, not the {claimed} its statement signs. |
| A name that fails its kind's grammar | `InvalidArgument` (`name`) | {name} is not a valid name for {kind}. |
| An arrangement whose signed `form` is not the `form` argument, the form it was parsed as | `InvalidArgument` (`form`) | {name} was signed as one written form and served as another, so it cannot be loaded. |
| Description digest mismatch (bundle) | `InvalidArgument` (`description`) | The description for {name} hashes to {actual}, not the {claimed} its statement signs. |
| A description field that disagrees with the statement (name, publisher or ceiling) | `InvalidArgument` (`description`) | The description for {name} says a different {field} from its signed statement, so it is refused. |
| A source that is not https, or that carries userinfo | `InvalidArgument` (`source`) | {name} was fetched from a source this host never accepts: only https without a user name or password. |
| The files of one package came from different places | `InvalidArgument` (`source`) | The files for {name} came from different places, so they cannot be checked as one package. |
| Content that fails the case test's parse, is empty, has no single root, has a root step 3 refuses, or holds a program under a root that is not `app:Application` (refused, not landed as a draft) | `InvalidArgument` (`content`) | {name} is not a ui-config this host can read: {what is wrong}. |
| A script whose ceiling is not its requires | `InvalidArgument` (`ceiling`) | The statement for {name} declares a ceiling that differs from what the script requires. |
| A trust-set write that lost a race | `Conflict` | The trust set changed while this change was being made. Read it again and retry. |
| Adding a signer that is already present | `Conflict` | {signer id} is already in the trust set. To change it, write it again with its current version. |
| An entry whose id does not match its key | `InvalidArgument` (`id`) | The id {stated} does not match its key, whose id is {computed}. |
| A Sink of an entry trusted for application documents whose key is not Ed25519 | `InvalidArgument` (`key`) | {signer id} cannot be trusted for application documents, which are signed only with Ed25519, and its key is {algorithm}. |
| Removing or reading a signer that is not present | `NotFound` | {signer id} is not in this host's trust set. |
| Activating an application document that is still a draft | `Conflict` | {name} contains a program, so it is a draft until a person publishes it. Publish it to use it. |

Why `Denied` for an unknown or untrusted signer, when core says `Denied` means "a different
grant would succeed against the same state" (ikigai-core `src/error.rs:190-202`)? The trust set
is the host's grant to signers: adding the signer is the different grant that would succeed.
It is also the class ikigai-lisp already uses for the same refusal (ikigai-lisp
`src/lib.rs:869-872`), and changing it there would be a breaking change. Decision 3 keeps
`Denied`.

## What a signature never does

These rules come from the existing decisions and hold for all three kinds.

- **A signature proves who wrote something. That is all it proves.** It does not prove the
  thing is safe, current or what the host wants.
- **A signature never publishes a program.** An application document, and any script that
  arrives signed, lands in the draft state. It becomes runnable only when a person with write
  authority on this host publishes it. For a script, that publish is ikigai-script's own Sink
  with `state=published` (ikigai-script `src/endpoints.rs:728-744`). The person must be an
  identity, not an anonymous or unstamped capability (ikigai-script `src/authority.rs:369`).
- **A signature never makes a bundle run on its own.** A signed bundle runs only because an
  operator declared it. That act is a Sink of the bundle atom `urn:runtime:bundle:name:{name}`
  (the bundle name grammar under [Verification](#verification-with-ikigai-signs-calls)). The Sink names the source to fetch from and may
  pin a statement digest. It requires `urn:cap:bundle:install`, a capability proposed here
  that is the operator's and, like `urn:cap:trust:write`, is never in any signed work's
  authority. The host then checks the package as a `bundle`, under that name, before it
  compiles anything. A host never loads a bundle because a trusted signer put it at a
  trusted source. No directory is scanned, and no source is followed for bundles the
  operator did not name. The signature answers "who wrote this". The operator's Sink answers
  "run this here" (Decision 15).
- **A signature never grants anything.** The statement's ceiling is a declaration, not a
  grant. Authority on this host is the least of:
  1. what the work declares (the statement's `ceiling`);
  2. what its publisher held. For a bundle or a script from outside, the kinds that load
     through a statement, this is the signer entry's `ceiling` on
     this host. For a script a person publishes here, it is also what that person held at
     publish, snapshotted by `grant_at_publish` (ikigai-script `src/authority.rs:552`);
  3. what the caller holds;
  4. what the host allows: its engine ceiling for a bundle, and
     `<config home>/script-authority/{name}` for a script (ikigai-script
     `src/authority.rs:41-42`).

  **An application document is different (Decision 23).** A signer
  entry's ceiling is **not** a term of its authority. Core's meet stands unchanged: what the
  document declares (`app:authority`), what the loader allows and the host's ceiling
  (ikigai-core `docs/design/application-document.md`, section 3). So signing a document never
  gives it less authority than leaving it unsigned would. An unsigned, flagged draft that a
  person publishes runs under exactly that meet, the same as a signed one; the signature
  changes only the flag a reviewer sees. A signer removed after a draft was stored changes
  only that flag, never the authority.

  An entry with `ceiling = []` lets a signer's bundle or script load and run with no authority beyond
  what the world gives with none: for a bundle, the `endpoint` world's empty WASI context
  (`crates/ikigai-runtime-wasmtime/src/component/mod.rs:6-9`).
- **A signature never lets something skip a draft state.** A data-only arrangement has no draft
  state to skip. Under the 2026-12-22 decision it loads when a trusted signer signed it. Whether
  an arrangement is data-only is decided by the case test on its bytes, a fixed rule that gives
  the same answer on every host, never by a field the signer sets (see [Two arrangement
  cases](#two-arrangement-cases)). If it holds a program, it never loads through a statement,
  whatever any statement says.

## Capabilities

Each action declares its capability with `Description::requires`, so the kernel enforces it
before dispatch, as ikigai-sign does for `urn:sign:sign` (ikigai-sign `src/lib.rs:149-155`,
`:1754`).

| Action | Declares and enforces |
|---|---|
| Source `urn:iki:trust:signer`, `urn:iki:trust:signer:kind:{kind}`, `urn:iki:trust:signer:id:{id}` | `urn:cap:trust:read` |
| Sink `urn:iki:trust:signer:id:{id}` (add, update, rotate) | `urn:cap:trust:write` |
| Delete `urn:iki:trust:signer:id:{id}` | `urn:cap:trust:delete` |
| Source `urn:iki:trust:key:signer:{id}` | `urn:cap:trust:read`. The key is public, but whether this host trusts it is not, and an open key view would let anyone test membership one id at a time. The check's own sub-request to `urn:sign:verify` resolves the key under a grant, not the caller's capability: the host's `Kernel::with_grants` gives the check's binding, `urn:iki:trust:check:`, the one scope `urn:cap:trust:read`, and the check issues with `issue_granted` (ikigai-core `src/endpoint.rs:2182`). |
| Source `urn:iki:trust:check:kind:{kind}`, including `kind:application` | Nothing. Decision 8 rejected option (b), which would have made it `urn:cap:trust:check`. Before a signature verifies, every trust refusal is the one not-accepted sentence, but a known id can cost one signature verification more than an unknown one (see [What the timing still shows](#what-the-timing-still-shows)) until ikigai-sign ships the mode Decision 8 (c) needs. |
| Source `urn:iki:trust:decoy:algorithm:{algorithm}` | `urn:cap:trust:read`, held by the check's binding under the same grant as the keys. |
| Source `urn:runtime:bundle:name:{name}` | `urn:cap:bundle:read` |
| Sink and Delete `urn:runtime:bundle:name:{name}` (declare a bundle to run, or stop declaring it) | `urn:cap:bundle:install`, the operator's, stripped from every signed work's authority (see [Resource map](#resource-map)) |
| Source and Sink `urn:iki:trust:statement:digest:{digest}` | Source needs nothing, because the statement is content-addressed. A Sink is write-once and needs `urn:cap:trust:statement:write`, its own capability, so a consumer that stores statements never holds the one that adds signers. |

No action here needs `urn:cap:sign`. The host verifies and never signs.

## Caching

- **Statements** are named by their digest, so a Source answer is cacheable forever, like the
  runtime's artifact atom (`crates/ikigai-runtime/src/loader.rs:4-5`).
- **The trust set and its views** are cacheable under one golden thread,
  `urn:iki:trust:signer`. The host cuts it on every write, every hand edit it notices and every
  rotation.
- **A signer's key** is cacheable under the same thread. ikigai-sign's verdict is "exactly as
  cacheable as its key" (ikigai-sign `src/lib.rs:87-98`), so verdicts invalidate when the
  trust set changes and at no other time.
- **The check's answer** is cacheable under the trust set's thread, keyed by every argument:
  kind, name, statement, signature, source, digest, for a bundle the description and for an
  arrangement the form (for the application check: name, signer, algorithm, value, `in` and
  source). Removing a signer cuts the thread, and the next check refuses.
- **Refusals are not cached.** Core never caches a result built on `Denied`, because "a grant
  change has no thread" (ikigai-core `crates/ikigai-core/src/endpoint.rs:736-737`, `:743`).
  It caches another failure only when the endpoint answered it with a stated expiry, and
  otherwise never (`:624-632`, `:744-746`). The check states no expiry, so none of its
  refusals is cached.

## Failure modes

| Failure | What happens |
|---|---|
| The trust set file is missing | The trust set is empty. Every check is refused. The caller sees only the not-accepted sentence; the no-trust-set sentence goes to the host's log. |
| The file does not parse, has an unknown `format`, has two entries with one id, an id that does not match its key, an unreadable key, or an entry trusted for `application` whose key is not Ed25519 | The whole file is refused. New checks are refused with the not-accepted sentence, as if there were no trust set; the log, not the caller, names the file and the first problem. Work already loaded keeps the last good set and is not rechecked until the file parses again (Decision 16). A partly read trust set could trust a signer for less, or more, than the operator wrote. |
| `urn:sign:verify` is not mounted | The kernel answers `Unresolved` for the verify request. Like every `Err` after the trust set is consulted, the caller sees only the not-accepted sentence, and the host logs the cause. Nothing is accepted. A host that configures a trust set must mount `ikigai_sign::space()`. |
| A source serves different bytes from the ones signed | The digest mismatch refusal. Nothing is compiled, loaded or stored. |
| A signer's private key leaks | The operator removes the entry. Everything loaded on its signature alone is unloaded (Decision 5). Drafts it vouched for remain drafts, and anything a person published stays published, with the signer recorded so it can be found. There is no revocation beyond the host's own set; that is out of scope. |
| A signed statement is replayed | Nothing changes. A signature carries no nonce or expiry (ikigai-lisp `src/lib.rs:816-819`), so presenting it again only proves authorship again. Acceptance depends on the host's trust set at the time, and authority on the meet above. |
| A source serves an older, validly signed version (rollback) | A statement has no sequence and no expiry, so an older, validly signed version passes the check. For a bundle, the guard is the operator's act: the bundle Sink may pin a statement digest, and a pinned host takes no other version. A script and an application document land as drafts, so taking an older one is a person's decision at publish. **A data-only arrangement is the exposed case, and its rollback is an accepted risk in format 1** (Decision 17): it loads from a source on a signature with no pinned digest, so a source can replay an older signed copy. |
| A signer signs a newer version of the same name | Both statements verify. Which version the host loads is the consumer's decision, by name and digest, never the signature's. |

## Tokens

A signature here is **proof of authorship bound to a key holder, not a bearer credential.**

It authorizes nothing. It shows that whoever holds the private key for a trusted public key
signed exactly these statement bytes, and the host checks that against a key in its own trust
set. Anyone may present a signed package, and presenting it grants the presenter nothing:
what the work may do comes from the meet under
[What a signature never does](#what-a-signature-never-does), and the presenter's own
capability is one term of that meet. Since the signature is not a credential, it needs no
lifetime, single use or hashing at rest. What limits it is the host's trust set: removing the
signer ends its effect.

## Tests that would prove it

The test this spike adds:

- `loader::tests::a_digest_is_lowercase_tagged_hex_and_compared_as_written`
  (`crates/ikigai-runtime/src/loader.rs:198`). It checks that a bundle digest is `blake3:` and
  64 lowercase hex digits, and that the uppercase spelling of the same digest is refused as a
  `DigestMismatch`. The design relies on that because the statement's `digest` line is compared
  as written.

Tests the implementation would need, with names in this repository's style:

1. `no_trust_set_refuses_every_signed_only_kind`: for each kind, with no file, the check is
   `Denied` with the not-accepted sentence, the same answer an unknown signer gets, and the
   host's log, not the answer, names the path.
2. `an_unreadable_trust_set_is_no_trust_set`: a file with one good and one broken entry
   refuses new work signed by the good entry, with the not-accepted sentence; and work that was
   loaded under the last good set before the file broke stays loaded and is not rechecked.
3. `a_statement_for_one_kind_is_refused_as_another`: a valid script statement, checked as a
   bundle, is `InvalidArgument`, and the same statement with its domain line edited fails
   verification.
4. `an_unknown_signer_costs_the_same_verification_work_as_a_known_one`: ikigai-sign's
   signature math is instrumented to count completed verifications (a `verify_strict`, an
   ES256 verify, an ML-DSA verify, each half of the hybrid), not `urn:sign:verify` requests.
   For each `sig:algorithm`, each algorithm of the known id's key against each graph
   algorithm (a match and every mismatch, the converse case included), each kind of junk
   `sig:value`, and a `sig:signer` set to the presented key and absent, an unknown id and a
   known id give the same class, the same
   sentence and the **same count of completed verifications**. That is its form under
   Decision 8 (c), once ikigai-sign ships the mode. Until then, under the stated state (a), it
   is written to assert the stated difference of exactly one, so it fails the day the
   difference grows or disappears unnoticed, and it is changed to equal counts in the same
   change that adopts the mode.
5. `a_signer_is_trusted_only_for_its_kinds_and_sources`: a table of kind and source pairs,
   including `…/ui-configs-evil`, `https://example.org.evil.example/`,
   `/srv/arrangements-staging`, `/srv/arrangements/../x`, userinfo, a redirect and a ref.
6. `the_publisher_must_be_the_signers`.
7. `an_invalid_verdict_is_refused_though_verify_answered_ok`: a tampered signature gets
   `Ok("invalid: …")` from `urn:sign:verify`, and the check refuses it. This pins the trap
   described under [What already exists](#what-already-exists).
8. `the_content_digest_must_match_the_statement`, including the uppercase spelling, and
   `a_package_signed_for_one_name_is_refused_under_another`.
9. `a_signed_application_document_lands_as_a_draft`,
   `an_unsigned_or_untrusted_application_document_lands_as_a_flagged_draft`,
   `a_data_only_arrangement_loads_on_a_statement_in_each_of_the_four_forms`,
   `an_application_root_without_a_program_has_one_identity` (under Decision 24 the file takes
   core's path and lands as a draft with core's `b3:` version as its one identity, at every
   door, and a statement served beside it is ignored),
   `a_ui_config_holding_a_program_outside_cores_root_is_refused_not_drafted`,
   `an_unsigned_data_only_arrangement_loads_only_from_a_local_directory_under_local_only`
   (refused from `url:` and `git:` whatever the setting, and under the default `refuse`),
   `an_arrangement_holding_a_program_never_loads_through_a_statement`, and
   `a_signed_script_lands_as_a_draft_and_runs_only_after_a_person_publishes_it`.
10. `authority_is_the_meet_of_declared_signer_caller_and_host`: a table in which each of the
    four terms in turn is the narrowest.
11. `removing_a_signer_unloads_what_it_alone_vouched_for`, and
    `removing_a_signer_leaves_what_a_person_published`.
12. `rotation_accepts_both_keys_until_the_old_is_removed`.
13. `a_concurrent_trust_set_write_is_conflict`.
14. `the_check_is_cached_until_the_trust_set_changes`: two checks issue one verify; a write
    between them makes the second check issue another.
15. `refusal_sentences_name_the_refused_input_and_carry_no_markdown`: every sentence in the
    refusal table, rendered, contains the name or id it refuses and no backtick.
16. `the_case_test_is_an_allow_list_over_every_namespace`: a data-only graph plus one triple
    whose predicate is in a third namespace (`https://example.org/ns#run`) is a program; a
    JSON-LD file with a remote `@context` is refused, `InvalidArgument` on `content`, and
    nothing is fetched; an empty file, and one of only comments, is refused; a file with two
    roots is refused; an object IRI under `urn:script:`, `urn:lisp:` or `urn:iki:ui:lisp:` is a
    program, and so is a JSON-LD literal `"resource": "urn:script:x:result"`; an asset of type
    `image/svg+xml` is refused; a JSON-LD key `"onload"` under ikigai-ui's own context, whose
    `@vocab` expands it to `urn:iki:ui:property:name:onload`, is a term off the list, so the
    file is a program (branch A) or refused (branch B); the same key under an inline context
    with no `@vocab` is dropped and absent from the graph the host loads; a lens with
    SPARQL text is a program; a theme value holding stylesheet text is refused; `owl:imports`
    is refused; a media type and an extension that disagree are refused; and a statement whose
    `form` line differs from the `form` argument is refused after verification,
    `InvalidArgument` on `form`.
17. `the_application_check_builds_one_graph_and_answers_one_value`: for a known and an unknown
    id, the graph the check passes to `urn:sign:verify` is byte-identical and has no
    `sig:signer`; an `in` that does not begin with `ikigai-application-v1` and a line feed, or
    whose name line differs from `name`, is `InvalidArgument` on `in` for both; statement
    arguments sent to `kind:application` are `InvalidArgument`; a `value` that is not 88
    characters of padded standard base64 decoding to 64 bytes, including one holding a quote
    and a second triple, is `InvalidArgument` on `value` for both; an entry trusted for
    `bundle` but not `application` gets the decoy, as an absent id does; a Sink of an entry
    trusted for `application` with an ES256 key is `InvalidArgument` on `key`; and an
    unsigned, an
    unknown-signer and a does-not-verify document each give the sender the same one flag value,
    while the flag detail read with `urn:cap:trust:read` tells them apart.
18. `an_application_documents_authority_ignores_the_signers_ceiling`: one document, published
    once signed by a signer with an empty ceiling and once unsigned, gets core's meet (declared,
    loader, host ceiling) both times, and removing the signer changes only the flag.
19. `source_entries_are_refused_or_canonicalized_as_stated`: a `url:` entry with a trailing
    `/` is refused when the file is loaded; a `\` and an empty `//` segment are refused in an
    entry and in a checked URL; a `dir:` entry under a symbolic link (`/tmp/ui` on macOS)
    matches the checked path under `/private/tmp/ui`; and a package whose content and statement
    came from two places is refused, `InvalidArgument` on `source`, before the check.
20. `a_script_named_daily_report_can_be_signed`: a script statement named `daily_report`
    passes the name grammar and verifies; one named `eval` is `InvalidArgument` on `name`, as
    a `name` argument and as a statement line alike.

## Migration

Nothing this repository has published changes. Bundles and signing are not built
(`README.md:45-47`), and no published type or format in this repository is altered.

Two things published elsewhere are affected:

- **ikigai-embedded's code-signing trust set** (`--code-signer`, `--code-signers-dir` and
  `<config home>/code-signers`; ikigai-embedded `src/lib.rs:2153-2200`, `:2248-2289`) and
  **ikigai-lisp's `run_signed`** (ikigai-lisp `src/lib.rs:835`). They keep working unchanged.
  Signed Lisp programs are a fourth kind this item does not cover, and their signature is over
  the raw program with no domain line, so they cannot simply join the trust set. Decision 7
  proposes keeping them separate for now and refusing to enroll a key in both, then a later
  item that adds a `program` kind with its own domain line and moves `--code-signer` onto
  the trust set behind a compatibility period.
- **ikigai-script's on-disk head** (ikigai-script `src/model.rs:262-271`) would gain an
  optional `vouched_by` field (the signer id and statement digest). With a serde default the
  change is additive: existing heads read unchanged, and `Version::digest` is unchanged, so no
  stored version is renamed.

## Follow-on items, per consumer

These are items to file now that the decisions are made. None of them is code in this
document, and this document files none of them.

**The trust set itself** (in the new crate `ikigai-trust`, Decision 1):

1. Parse and validate `trust-set.toml`, fail closed, and compute signer ids over the canonical re-encoding under [Names](#names).
2. Serve the resource map's names, with their capabilities and the `urn:iki:trust:signer` thread.
3. Implement `urn:iki:trust:check:kind:{kind}`, including `kind:application`, and the refusal
   table, with tests 1 to 8, 12 to 17, 19 and 20 (test 12 for rotation, which the trust set
   alone carries out). Test 4 is written for Decision 8's stated state (a), a difference of
   exactly one, until follow-on item 16 ships the mode (c) needs. Test 16 also needs follow-on
   item 11's list. Tests 9, 10, 11 and 18 are the consumers', not this item's: test 9 is split
   by consumer, its script test to item 9 and its arrangement and application-document tests to
   items 12 and 13; test 10 is item 7's; test 11 is items 8 and 13's; and test 18 is core's
   loader's (item 14).
4. A host command line: `trust id`, `trust add`, `trust rotate`, `trust remove` and
   `trust list`, writing through the resources, never the file directly. `trust id <key file>`
   prints a key's signer id and needs no trust set.

**ikigai-runtime (bundles, R3c):**

5. Define the bundle's statement and its description file: the `bundle` domain line, the
   `blake3:` artifact digest, and the `description` digest over a file that holds the world,
   WIT version, ceiling, budgets, import bindings, verbs, purity and publisher.
6. Add the bundle atom `urn:runtime:bundle:name:{name}` and `urn:cap:bundle:install`. Make the
   loader check a declared bundle before `load_artifact`, and refuse to compile anything that
   fails.
7. Add the signer's ceiling and the bundle's ceiling as terms of the grant meet, and the
   bundle's budgets to the `Limits` meet (test 10).
8. Unload bundles whose signer leaves the trust set (test 11).

**ikigai-script:**

9. Import a signed script: check it as a `script`, require `ceiling` to equal `requires`, and
   store it as `state=draft` with `vouched_by` recorded (test 9).
10. Keep publish exactly as it is. The person who publishes is the publisher whose holdings
    are snapshotted, and the signer's ceiling is intersected as one more term of `effective`.

**UI arrangements (the host that loads them, and ikigai-ui):**

11. In ikigai-ui: beside the model terms it already publishes (`assets/context.jsonld`,
    `assets/kind.ttl`), publish the ui-config-level terms: the ui-config root class, and the
    classes and predicates for screens, slots, flows, flow steps and gates, setting defaults
    and theme tokens; the case test's closed list of data-only terms, with a value grammar for
    each predicate; the bounded parse for each of the four forms (outline, s-expression datum,
    Turtle, JSON-LD), so a verifier decides the case before it trusts anything in the file.
    Also: say that the code-prefix rule applies to an IRI or a literal value of any predicate
    that names a resource (`resource`, `action`, `href`, `src` and `verb` are plain strings in
    its context today), or type those predicates `@id`; list which asset media types a
    data-only file may name, leaving out any that can carry script (SVG, HTML); and state that
    a host loads the expanded JSON-LD graph, so a key that expansion drops never reaches the
    loaded model.
12. Load from `dir:`, `url:` (https only) and `git:` sources. Run the case test on the bytes.
    Send a file that holds a program down core's path, checking its signature through
    `urn:iki:trust:check:kind:application`. Check a data-only file as an `arrangement`
    statement. Refuse a file that holds a program under a root that is not core's, rather
    than land it as a draft. Admit an unsigned data-only file only from `dir:` under
    `unsigned = "local-only"`. Tests: test 9's arrangement tests.
13. A data-only file that passes the check becomes active. An application document lands as a
    draft, flagged if unsigned or untrusted, and is activated only by a person's publish.
    Unload data-only arrangements whose signer leaves (test 11). Tests: test 9's
    application-document tests.
14. On ikigai-core, with test 18: map core's signature node's "signer key id" to this design's signer id,
    so that core's `UnknownSigner` means "not trusted for `application` and this source". The
    loader passes the node's three fields to `urn:iki:trust:check:kind:application` as they
    are, and the check builds ikigai-sign's graph; core's node does not change. Core's note
    should fix the node's `value` as the padded standard base64 (RFC 4648) of the 64-byte
    Ed25519 signature, the encoding ikigai-sign decodes, and say that its `algorithm` value
    `ed25519` is the one the check maps to ikigai-sign's `Ed25519`. And: core's
    arrival answer shows one value, "a draft, not vouched for by a signer this host trusts",
    where its note lists two refusals, `BadSignature` and `UnknownSigner` (section 11). The
    note should say that both reach the sender as that one value and stay distinct only in the
    log and the flag detail that needs `urn:cap:trust:read`.
15. Carry Decisions 21 and 22 into the ui-config note: its `trust` list names principals
    (`urn:iki:principal:name:{name}`) that the trust set's `publisher` fields are matched
    against, and narrows the trust set without adding a key; a leading `~/` in its `dir:`
    sources is expanded once, when the policy is read. Make the note's `[ui.config]` policy
    read the trust set rather than keep its own list.

**ikigai-sign:**

16. Offer a typed verdict, either an extra representation or a public pure function, so
    consumers stop comparing text prefixes (Decision 6); and, for Decision 8 (c), a verify
    mode that always completes the signature math, without the `signer_mismatch` return, and
    that resolves the decoy for the graph's `sig:algorithm` under
    `urn:iki:trust:decoy:algorithm:{algorithm}`, with the algorithm id lowercased.

**ikigai-embedded and ikigai-lisp:**

17. Refuse to start when a key is both a code signer and in the trust set (Decision 7), and
    later, the `program` kind migration.

## Decisions for Brian

Every decision below is made. Decisions 4, 17, 23 and 25 were decided by the owner on
2026-12-22; the other twenty-one were decided by the owner on 2026-12-27, as this document
recommended. Each says what was chosen and what was rejected.

1. **Where the trust set's code lives. Decided by the owner, 2026-12-27.** A new crate,
   `ikigai-trust`, that is wasm-clean and depends on ikigai-core only. It issues
   `urn:sign:verify` through the kernel, so it does not link ikigai-sign. ikigai-script and a UI
   host should not have to link a WebAssembly runtime to check a signature, and three copies
   would drift. **Rejected:** putting it in ikigai-runtime, which would make every consumer
   link a WebAssembly runtime, and writing it in each host, which would give three copies that
   drift.
2. **One unlayered file, or core's layering. Decided by the owner, 2026-12-27.** One file,
   `<config home>/trust-set.toml`, and no `{app}.trust-set.toml`. Core's later-wins merge would
   let an app file add trust. If per-app trust is needed later, it is an app file that may only
   remove kinds, sources or signers, and it gets its own design. **Rejected:** core's layering
   for the trust set, and an app file now, even one that may only narrow.
3. **`Denied` for an unknown or untrusted signer. Decided by the owner, 2026-12-27.** Core
   describes `Denied` as "a different grant would succeed"; a trust-set change is not a
   capability grant in the strict sense, but the trust set is the host's grant to signers, and
   ikigai-lisp already uses `Denied` for exactly this. So the class is `Denied`.
   **Rejected:** `Conflict`, which would tell a caller to read again and retry, which cannot
   help; and changing ikigai-lisp's class, which would be a breaking change.
4. **The arrangement's identity and signed shape. Decided by the owner, 2026-12-22.**
   The case is decided by program or no program, never by written form. A data-only
   arrangement, in any of the four forms of the ui-config note, loads on a trusted signature
   through the statement (`ikigai-signed/1 arrangement`). An unsigned data-only one is
   admitted only from a `dir:` source under `unsigned = "local-only"`. One that holds a
   program is an application document, with core's identity and signed bytes unchanged, and
   lands as a draft. **Rejected:** deciding the case by whether the file is RDF (a data-only
   arrangement in Turtle would have been an application document and a draft), and giving an
   application document the statement's second identity beside core's.
   A ui-config that holds a program and is not written under core's `app:Application` root is
   refused, not landed as a draft (see [the case test](#the-case-test), branch B), and under
   Decision 24 any file with core's root takes core's path.
5. **Unload at once, or at the next reload, when a signer is removed. Decided by the owner,
   2026-12-27.** At once, for what was accepted on the signature alone: data-only arrangements
   and bundles. A removal is usually a response to a leaked key, and waiting for a restart
   leaves the attacker's work running. Drafts and anything a person published are left alone.
   **Rejected:** unloading at the next reload or restart.
6. **Ask ikigai-sign for a typed verdict. Decided by the owner, 2026-12-27.** Today a forged
   signature is `Ok("invalid: …")`, and each consumer compares a text prefix, in two spellings
   so far. An item is filed on ikigai-sign for a machine-readable verdict that keeps the text
   answer unchanged (follow-on item 16). Until it ships, the check compares on `valid:` with
   the colon, and test 7 pins it. **Rejected:** comparing text prefixes for good, and changing
   ikigai-sign's text answer.
7. **The existing code-signing trust set. Decided by the owner, 2026-12-27.** `--code-signer`
   stays as it is for now. A host that lists one key both there and in the trust set refuses to
   start, because a key whose raw-program signatures carry no domain should not also vouch for
   statements. Then a `program` kind with its own domain line is filed, and `--code-signer`
   moves onto the trust set after a compatibility period. **Rejected:** folding
   `--code-signer` into the trust set now, whose raw-program signatures have no domain line,
   and letting one key sit in both lists.
8. **Whether the check needs a capability, and the timing it leaves. Decided by the owner,
   2026-12-27: (c), with (a) as the stated state until ikigai-sign ships the mode (c) needs.**
   Steps 4 and 5 give a known and an unknown signer id the same class and sentence, but not the
   same work: a known id whose key the caller wrote into `sig:signer`, or whose algorithm is
   not Ed25519 under a graph of that algorithm, costs one signature verification more than an
   unknown id; conversely, a known id whose key is not Ed25519 under a graph that says
   `Ed25519` errors at key parse and does no math, while the decoy does it, so the unknown id
   costs one verification more. Refusals are not
   cached, so a caller can repeat the check without limit (see
   [What the timing still shows](#what-the-timing-still-shows)). A caller who holds a valid
   signed package from some key also learns whether that key is trusted, and for which check
   (kind, source or publisher) it fails, which is no more than loading the package would show.
   Without `urn:cap:trust:read` the set cannot be listed, but until (c) ships it **can** be
   enumerated one candidate public key at a time. The options were:
   (a) the check stays open, with that difference of one signature verification stated here
   and in the check's documentation;
   (b) the check requires `urn:cap:trust:check`, which each consumer's binding holds, so only
   a caller the host already delegated to can time it;
   (c) ikigai-sign gains a verify mode that skips the `signer_mismatch` return and always
   decodes the value and completes the signature math, and the host holds one decoy key per
   algorithm (`urn:iki:trust:decoy:algorithm:{algorithm}`), so a known and an unknown id cost
   the same verification for every `sig:algorithm`. **Who picks the decoy under (c):** not the
   host, which never parses the signature graph (see
   [Why the signer id is inside the statement](#the-statement)). The check passes ikigai-sign
   the decoy template `urn:iki:trust:decoy:algorithm:` instead of a `key`, and ikigai-sign,
   which parses the graph anyway, resolves the decoy for the graph's own `sig:algorithm`,
   spelled as the template's `{algorithm}` value: its algorithm id in lowercase ASCII (see
   [Resource map](#resource-map)). A
   known id whose key's algorithm differs from the graph's would still error at key parse; under
   (c) ikigai-sign's mode also completes the math against the decoy for the graph's algorithm
   in that case, so the converse case costs the same too.
   **Chosen: (c).** It removes the difference where it arises, keeps the check usable by any
   loader without a grant, and needs only an additive mode in ikigai-sign (follow-on item 16).
   Until that mode ships, (a) is the stated state: the check is open, the difference is stated
   here and in the check's documentation, and test 4 pins it. **Rejected:** (b), which does
   not remove the difference but only narrows who can measure it, and every consumer binding
   would still be able to; and (a) as the lasting answer.
9. **A signer ceiling of nothing by default. Decided by the owner, 2026-12-27.** A new entry's
   `ceiling` defaults to empty, so trusting a publisher's authorship never also hands its work
   authority. The operator widens it scope by scope, in the same file, where the trust decision
   is made. **Rejected:** a default ceiling with any scope in it.
10. **A text statement rather than a signed graph of the bundle description. Decided by the
   owner, 2026-12-27: (a).** The options were (a) a short text statement that names the
   description file by its digest over exact bytes, as here; (b) sign a canonical graph of the
   bundle description itself, the way core signs an application document's canonical
   N-Triples. Format 1 takes (a). One statement parser serves bundles, scripts and data-only
   arrangements. ikigai-sign signs bytes, so (a) needs no canonical form, and the verifier
   hashes the description before it parses it, so a malformed description is never read
   before it has been vouched for. If bundle descriptions become RDF graphs that other tools
   query, (b) is the path then: a bundle follows core's application-document pattern, and its
   statement is retired. **Rejected for format 1:** (b).
11. **What a removed or narrowed signer's ceiling term becomes for work that stays
   published. Decided by the owner, 2026-12-27: (a).** The options were (a) it stays what it
   was when the work was accepted, as a snapshot; (b) it becomes empty, and the work stops.
   Either never widens. The term is a snapshot: the publish was a person's act after review,
   and the snapshot matches how ikigai-script already treats the publisher's holdings. A
   removal that answers a leaked key is followed by retiring what the key vouched for, and the
   removal report lists it. **Rejected:** (b), which would let a routine rotation or a
   narrowing silently break published work across the host.
12. **The source is outside the signature. Decided by the owner, 2026-12-27: (a).** The
   options were (a) the statement does not sign where it may be fetched from, and the trust
   set limits sources per signer; (b) the statement signs its sources. Mirroring must not need
   a new signature, and the operator, not the publisher, decides where this host fetches from.
   **Rejected:** (b).
13. **Source matching. Decided by the owner, 2026-12-27.** Normalized forms with a segment
   boundary, and equality for `git:` repositories, as defined under
   [Source matching](#source-matching). **Rejected:** string prefixes, under which
   `…/ui-configs-evil` passes for `…/ui-configs`.
14. **The signer's identity. Decided by the owner, 2026-12-27: (a).** The options were (a) a
   fingerprint of the key, with a publisher name the operator assigns in the entry; (b) the
   publisher's own claimed name; (c) a key IRI, as `--code-signer` uses. The fingerprint is
   over a canonical re-encoding that includes the algorithm and both halves of a hybrid key.
   The publisher is the operator's word. **Rejected:** (b), because a key cannot be trusted to
   name itself; and (c), because a key IRI can be repointed by whoever can write it
   (ikigai-lisp `src/lib.rs:823-825`).
15. **Which act makes a signed bundle run. Decided by the owner, 2026-12-27: (a).** The options
   were (a) an operator's Sink of `urn:runtime:bundle:name:{name}`, which names the bundle and
   its source; (b) any bundle a trusted signer places at a trusted source. A signature proves
   authorship and never publishes a program. **Rejected:** (b), under which a signer could make
   code run on every host that trusts it just by publishing.
16. **A trust file that stops parsing. Decided by the owner, 2026-12-27: (b).** The options
   were (a) treat it as no trust set and unload everything signed-only at once; (b) keep the
   last good set for loaded work and refuse new checks until the file parses. A broken file is
   not a decision to distrust anyone. A removal is a decision, and it arrives as a file that
   parses. **Rejected:** (a), under which one typo unloads every bundle and data-only
   arrangement on a live host.
17. **Rollback. Decided by the owner, 2026-12-22.** Rollback of a **data-only arrangement**
   is accepted in format 1. Such an arrangement loads from a source on a trusted signature with
   no pinned digest, so a source that holds an older signed copy can serve it again, and the
   host accepts it. **The accepted risk, and why:** a data-only arrangement holds no program
   and no authority (its statement's `ceiling` is empty, and every element is composed under
   the viewer's capability, ui-config note, section 2), so an older copy can change what is
   shown and how it is arranged, never what anything may do; and in format 1 every host that
   accepts one reads it from a source its operator chose. Bundles are guarded by a pinned
   statement digest in the operator's Sink, and scripts and application documents by the
   draft a person publishes. **The trigger** for bringing rollback into scope is the first
   host that accepts a data-only arrangement from a network source (`url:` or `git:`). Then
   the statement gains a `sequence` field, the host records the highest sequence it has
   accepted for each signer and name, and a lower one is `Conflict`. When the trigger is met, a ledger item is filed
   for it; this document files nothing. **Rejected for format 1:** a
   `sequence` field now, and an `expires` field.
18. **The key is inline in the trust file. Decided by the owner, 2026-12-27.** The key's PEM is
   inside the entry, so the only way to change a trusted key is to change the trust set
   (ikigai-lisp `src/lib.rs:823-825`). **Rejected:** a key IRI, as `--code-signer` uses, which
   whoever can write that resource can repoint.
19. **The check's answer is cached. Decided by the owner, 2026-12-27.** An accepted answer is
   cached under the `urn:iki:trust:signer` thread, keyed by every argument, and no refusal is
   cached (see [Caching](#caching)). **Rejected:** caching refusals, and caching an answer
   under anything other than the trust set's thread.
20. **Hand edits to the file are allowed and watched. Decided by the owner, 2026-12-27.** The
   host watches the file, rereads it on change, and cuts the thread. A broken edit falls under
   Decision 16. **Rejected:** forbidding hand edits, and reading the file only at start.
21. **How the ui-config note's `trust` list maps to signers. Decided by the owner, 2026-12-27:
   (a).** The note's policy names whom it accepts as
   `trust = ["urn:iki:principal:name:design-team"]` (ui-config note, section 4); this document
   names a signer by key fingerprint and gives it a publisher IRI. The options were: (a) the
   `trust` list names publishers: a signer counts for a ui-config only if its entry's
   `publisher` is in the list, and the trust set's publisher IRIs are spelled
   `urn:iki:principal:name:{name}`, replacing the `urn:iki:publisher:name:{name}` of earlier
   drafts; (b) the `trust` list names signer ids directly; (c) the note drops its `trust` list,
   and the trust set's `kinds` and `sources` alone decide. Under (a), the operator still binds
   each key to a principal in one place, the trust set; the ui-config policy can only narrow
   it (a principal with no entry trusted for `arrangement` matches nothing, and the list never
   adds a key); and a person reads a principal name, not a fingerprint. It meant one rename in
   this document's examples and text, now made, and none in the note. **Rejected:** (b), which
   puts fingerprints where a person reads names, and (c), which takes the narrowing away from
   the ui-config policy.
22. **`~` in a `dir:` source. Decided by the owner, 2026-12-27: (a).** The note writes
   `dir:~/.ikigai/ui` (section 4); this document needs an absolute path, because a `dir:`
   entry is canonicalized and compared. The options were: (a) the host expands a leading `~/`
   to the home directory of the user it runs as, once, when it reads the policy, then
   canonicalizes the result as any `dir:` entry; `~user` and a `~` anywhere else are refused;
   the trust-set file itself stays absolute-only; (b) both files accept only absolute paths,
   and the note changes its example; (c) both files expand `~` everywhere. The policy file is
   per host and per user, so `~` there is unambiguous at the moment it is read; the trust set
   is the shared record of trust, and an entry in it should mean the same directory whoever
   reads it. **Rejected:** (b), which changes the note's example for no gain in the per-user
   policy, and (c), which would let one trust-set entry mean different directories to
   different users.
23. **A signer entry's ceiling for an application document. Decided by the owner, 2026-12-22.** The ceiling is a term of the meet only for the kinds that load through a statement:
   bundles and scripts. For an application document, core's meet (declared, loader, host
   ceiling) stands unchanged, so signing never yields less authority than not signing, an
   unsigned draft a person publishes gets the same meet as a signed one, and removing a signer
   changes only a draft's flag. **Rejected:** intersecting the signer entry's ceiling into an
   application document's authority, which would make an unsigned document, published by the
   same person, hold more than a signed one.
24. **A file with an `app:Application` root and no program. Decided by the owner, 2026-12-27:
   (a).** Decision 4 makes a ui-config that holds a program an application document. It does
   not make an application document without a program a ui-config. Core's root may carry an
   `app:arrangement` (a kernel topology), `app:Request` (a named sink or delete), `app:Lens` (a
   program or door), `app:Need` and `app:authority` (ikigai-core
   `docs/design/application-document.md`, section 1). If such a file were data-only here and an
   application document at core's door, one file would have core's `b3:` version at one door
   and a `sha256:` statement digest at the other. Each option gave it exactly one identity.
   The options were:
   (a) **any file with an `app:Application` root takes core's path** and lands as a draft,
   program or not. Its one identity is core's `b3:` version over canonical N-Triples; it is
   never checked as an `arrangement` statement, and a statement served beside it is ignored.
   (b) **it is data-only only if it holds nothing but screens and setting defaults**: no
   `app:arrangement`, `app:Request`, `app:Lens`, `app:Need` or `app:authority`, and no term
   outside the data-only list. Such a file's one identity would have been the `sha256:`
   statement digest, and core's loader would have had to refuse it.
   (c) **the four-marker rule**: any such file that holds none of `app:Program`,
   `app:programs`, `app:language` and `app:answers` is data-only, identity `sha256:`, and
   core's loader must refuse every file the case test calls data-only, including one with a
   topology, requests or authority.
   **Chosen: (a).** The root is the author saying "this is an application document", and core
   already defines that document's identity, vocabulary check and draft; taking it at its word
   means no file is ever offered at both doors, and nothing that can name a topology, a
   request, a door or an authority can load on a signature alone. A data-only ui-config loses
   nothing: it is written with the ui-config's own root (see [the case test](#the-case-test)),
   not core's. **Rejected:** (b), which is safe but needs core's loader to know the ui-config
   rule and refuse a valid core document; and (c), which lets a signed file that names a
   kernel topology and requests load without a person's publish, against "never lets
   something skip a draft state".
25. **The names of the signer's key and of the bundle atom. Decided by the owner, 2026-12-22.**
   The key is its own type, `urn:iki:trust:key:signer:{id}`, a view partitioned by the signer
   id; the bundle atom is `urn:runtime:bundle:name:{name}`, under the `urn:runtime:bundle:` type
   this repository already reserves and seals (`crates/ikigai-runtime/src/space.rs:46-50`).
   **Rejected:** `urn:iki:trust:signer:id:{id}:key`, a `…:key` suffix on the signer atom, which
   a final `{id}` would also capture; and `urn:iki:bundle:name:{name}`, a new top-level bundle
   type beside the one already sealed.
