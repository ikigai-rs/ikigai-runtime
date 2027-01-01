# A loop on a worker machine that pulls runtime jobs

Status: **a design for the owner to accept** (ledger #5730). No code. It uses the job, the run and
the claim of [agent-guest.md](agent-guest.md), sections 5.1 to 5.5, and the peel-off piece of
[peel-off-work.md](peel-off-work.md), and adds no mechanism to them.

**What I read, and at which commit:** this repository at `8d59bec`; `ikigai-layers` 0.14.3 as
published in the local registry cache (`src/tuplespace.rs`, `src/config.rs`); and
`tools/worker.py` of [ikigai-gonk-starter](https://github.com/ikigai-rs/ikigai-gonk-starter) at
`6d94f0181e57ca60e541b9ec61e0ebae598f1f55`. **What I measured:** nothing. Every claim below is
from reading source. Not checked: the largest tuple intray accepts, and how fast a process in
another account can be seen on each operating system. The dispatcher checked three claims against
ikigai-layers 0.14.4 on review and corrected them: a `take` names one tuple, a tuple's name is
never used twice, and no dead letter exists.

**Settled before this design** (the owner, 2027-01-01): the loop has its own account; it has its
own limits and gives way to a working agent; our own jobs first, others' after the signed receipt
(ledger #5720) and a security review; the job, run and claim are as in agent-guest.md; the loop
never merges, publishes or gives out a permission.

## The machine, in one paragraph

Today each coding agent has a loop (`worker.py run`) in an account that has a shell and tokens.
Beside them goes one more process, the **runtime loop**, in an account of its own that holds no
token for a code host and no login shell. It takes jobs, starts each as a run in a child process
of its own that holds `ikigai-runtime`, and settles the claim. Three kinds of work reach it: an agent guest (from the work
ledger, needs a model), a peel-off piece (from an agent, no model), and somebody else's job (from
a job queue, no model; waits for rule 3).

## Recommendations, in short

1. **Queue:** a tuplespace layer of ikigai-layers, leased, with inputs by digest. Missing: an
   attempt cap that moves a tuple to a dead letter, and a give-way release that counts no attempt.
   Bytes stay with whoever made them, served by digest; the loop checks each digest before start.
2. **One loop**, one program, reading both sources, with a fixed order: give way first, then the
   ledger's agent runs, then our peel-off pieces, then others' jobs.
3. **The ledger side is not a new loop yet.** `worker.py` can run an agent guest as its `command`
   through its review-job path, in its own account, with no change. It cannot share the runtime
   loop's account: it holds the ledger identity and a code host token. Merge them later (item 9).
4. **A machine says** its engines, its limits, whether a model is granted to it, and free capacity
   in coarse steps. Never its owner, accounts, hostname, location, or when a person is present.
5. **Giving way:** two local signals, a busy file from each agent loop and the operating system's
   idle time; the loop checks every 2 seconds and ends the run's child process. The run is
   stopped, not paused, and its tuple goes back without counting an attempt.
6. **The record and the page** show totals and the current run's job digest and state; a person
   stops a run with Delete on `urn:run:id:<id>` and turns the loop off with a stop file.
7. **What goes wrong** is in section 7, each with what the loop does.
8. **Build order:** section 9, eleven items; the resource map is section 8.

## 1. Where the queue lives

**A tuplespace layer is enough for the claim.** `ikigai-layers` 0.14.3 gives a `take lease=`
that is atomic (intray's rename: of two takers one wins), a lease bounded by the layer's
`lease_max`, renewal, an attempt number on each receipt (`layers:attempt`), a lapse that returns
the same tuple under the same subject, and a refused settle after the lapse, so a tuple has at
most one result (`tuplespace.rs`, module comment, "leases"). `lease_required = true` refuses a
take without a lease. `[result]` checks that `settle=done result=` names an entry of a channel
layer (`config.rs`, `ResultCheck`). Tuples are sealed at rest and carry who dropped them.

**What is missing, all in ikigai-layers:**

| Missing | Why | Item |
|---|---|---|
| An attempt cap: past `attempts_max`, a lapse moves the tuple to a dead letter, not back | a job that ends the loop every time would be taken forever (section 7) | 1 |
| A give-way release: the taker returns the tuple before its lease ends, counting no attempt | a run stopped for an agent is not the job's fault; today the loop can only let it lapse | 1 |

**Choosing a job this machine can run.** A `take` names one tuple. So the loop reads with
`rd match=`, a template of its engine and limits, in a layer defined with `match = true`, and takes
one of the tuples it was given. If another loop took it first, it tries the next.

**A tuple is small.** It holds the job's digest, the total bytes of its inputs, the limits it
needs (fuel or time metering, memory, deadline, output size), its engine, whether it needs a
model, and where its bytes are served. Never the bytes themselves.

**Who holds the bytes:** whoever made them, served by digest. The program and the inputs live in
an artifact store (`urn:runtime:artifact:{digest}`, `artifact_store.rs`, 64 MiB default per
artifact). For our own jobs that is the sender's host, or a shared store the owner runs. The loop
fetches each by digest under the job's stated total, hashes it, and refuses the job if any digest
differs or the total is exceeded, before the program starts (agent-guest.md, 5.2). A fetched
artifact is kept in the loop's own store while any queued job names it, so a retry fetches nothing.

## 2. One loop or two

**One program reads both**, because giving way and the machine's limits are one decision: two
loops would each think the machine is free. It holds one run at a time to start; a second slot
is a setting, once item 10's measurements say the machine can hold it.

**What is next**, checked in this order at every free slot:

1. **Give way.** An agent loop is working or a person is at the machine: take nothing.
2. **An agent guest from the ledger**, when item 9 has merged the ledger side into this loop;
   until then the worker of section 3 runs it and this loop sees its busy file.
3. **A peel-off piece**, from our own layer (it is someone's task waiting on it).
4. **Somebody else's job**, only after rule 3's conditions hold, from the outside layer.

Within one source: the queue's order (`ik:seq`). No job jumps a source by saying it is urgent.

## 3. Is the ledger's side a new loop at all

**Not at first.** `worker.py` takes an `[agent] command` template that must name `{prompt}` or
`{prompt_file}`, and also offers `{workdir}`, `{report_file}` and `{tmpdir}` (`TOKENS`). A command
such as `ikigai-runtime agent --task {prompt_file} --report {report_file} --dir {workdir}` fits it
with no change to the worker. The worker already claims with a lease, renews it, stops the whole
process group when the claim is lost or the budget ends (`SIGTERM`, then `SIGKILL`), and hands
back. A guest that reads a directory and writes one report is exactly its REVIEW JOB path: the
worker refuses a run that changed the worktree and posts the report as findings. So a reviewing
agent guest runs today's way, once the `ikigai-runtime agent` command exists (item 6).

**What does not fit:**

- **The account.** The worker holds the ledger's client identity and a code host token
  (`gh`), and checks that its account's login shells carry the upstream guard. That account must not
  be the runtime loop's (rule 1). So the ledger side runs under **a second account with no login
  shell**, holding only the ledger identity and a read-only token, and the agent guest inside it
  holds only its grant.
- **The per-repository lock** is a file under one checkout's state directory
  (`state_dir/locks/<repo>.lock`). A loop in another account does not see it. A review job
  changes nothing, so it does not need the lock; a guest that writes a branch would (item 9).
- **The pull request path** expects the agent to push. A guest does not (agent-guest.md, section
  6), so only review jobs fit until compiling and writing run by name.

## 4. What a machine says it can do

An **offer** is a small tuple the loop writes to its own layer, and is read by whoever sends jobs.
A tuple's name is never used twice, so a change is a take of the old offer and a new one under a
new name. Nothing in the loop needs an offer: a loop takes only what it can run (section 1).

| Field | Example | Why |
|---|---|---|
| engines | `wasmtime 50.0.4, core and component tiers` | a job names its engine |
| metering | `fuel and time` | a job that needs fuel is refused where there is none |
| ceiling | memory, deadline, output size, input bytes, requests per run | the largest it accepts; set by the machine's owner |
| model | `granted` or `none` | only whether a model is granted to the loop, never which account pays |
| free | `none`, `some`, `most` | coarse, so it says little about when anyone works |
| holder | a random name made at enrollment | stable for leases, meaning nothing outside |

**Never:** the owner's name, any account name, the hostname, a network address beyond what the
transport needs, a location, a time zone, installed programs, the other agents on the machine,
when a person is at the keyboard, or a history of when it was free. `free` is written at most once
every 10 minutes and only changes in steps, so a reader cannot rebuild a person's day from it.

## 5. Giving way

**How the loop learns.** Two local signals, read every 2 seconds, never recorded or sent:

- **An agent is working:** each agent loop writes a busy file (`<shared dir>/busy/<loop>`) while
  it holds a claim and removes it at hand-back. The shared directory is writable by a group the
  agent accounts are in and readable by the runtime loop's account; it holds nothing but those
  empty files. A busy file older than the longest lease is ignored. This is one small change to
  `worker.py` (item 7). Reading other accounts' processes was rejected: it shows more than needed.
- **A person is at the machine:** the operating system's idle time (the HID idle time on macOS,
  logind's idle hint on Linux), compared with a threshold the owner sets (default 5 minutes).
  Only the comparison is used; the value is not kept.

**How fast it stops:** the loop ends the run's child process, whether the guest computes or waits
in a host call, so a stop needs nothing from the guest. The record is the loop's and is outside
that process. Target: under three seconds from an agent's start to the child's end, the 2-second
check included, to be measured (item 10).

**What happens to the run:** it is **stopped, not paused**: its memory is dropped and its outcome
in the record is `stopped: gave way`. The claim is returned with the give-way release (section 1),
so the job's attempt count does not rise and the next free machine takes it. Until item 1 exists,
the loop stops renewing and the lease lapses; that counts an attempt, so the cap must allow for it.
A paused run would hold memory an agent needs, and a checkpoint is a later design.

## 6. What the record and the page show

**The record** (this loop's own, beside each run's record of agent-guest.md 5.6): per day, the
number of runs by source and outcome, total run time, total fuel, total bytes fetched, and the
number of give-ways. Each run: its `urn:run:id:`, its job's digest, start, end, outcome. Nothing
about a person: not when the machine was idle, not why the loop gave way beyond "gave way", and
no text of a job's inputs.

**The page** (a view in a host such as ikigai-hearth, built by item 11) shows, in words:

- whether the loop is on, holding back (and the reason: "an agent is working", "the machine is in
  use", "the loop is off"), idle, or running;
- the current run: its source, job digest, how long it has run, and a **Stop this run** button
  (Delete on `urn:run:id:<id>`);
- today's and this week's totals, as a table with headings, not a chart only;
- a **Turn the loop off** button that writes the loop's stop file, and says the current run is
  stopped first. Turning it on again is the same button.

Every state is a word, never a color alone. The page is a host's and carries its own checks.

## 7. What goes wrong

| What | What the loop does |
|---|---|
| The machine sleeps | the lease lapses while asleep; on waking the run's deadline has passed (the clock counts sleep on Linux and macOS, ledger #5707) and it ends; the late settle is refused; the job is taken again elsewhere |
| The network drops | a renewal fails; after the last renewal that could still succeed (lease minus one renewal interval), the claim is treated as lost and the run is stopped (rule 4); fetches are retried with backoff; nothing is settled until the network returns |
| A job ends the loop each time it is taken | each run runs in a child process of the loop, so a crash ends the child, not the loop; the attempt cap sends the tuple to the dead letter; the loop also keeps a local list of job digests that ended its child twice and does not take them again |
| Two loops run by mistake | the loop holds an exclusive lock on a file in its own state directory at start; a second exits saying which process holds it. Each machine's holder name is made at random at enrollment, so two machines do not share one |
| The queue is empty for a week | it waits with doubling backoff up to a ceiling (as `worker.py`'s `idle_wait`), writes no record per poll, and its offer stays; the page says "idle since <date>" |
| An input's bytes do not match | the job is refused before start, settled as `refused: input digest`, and not retried by this machine |
| A job needs a limit the machine cannot give | refused, never lowered (agent-guest.md, 5.1) |
| The disk fills | fetched artifacts not named by a queued job go first; under a floor the loop takes nothing |

## 8. Resource map

**Sets**

| Name | Kind | Holds state | Partitioned by |
|---|---|---|---|
| `urn:layer:job-ours:offer:{ulid}` | tuple | the tuplespace layer | `ulid` |
| `urn:layer:job-outside:offer:{ulid}` | tuple | a second layer, after rule 3 | `ulid` |
| `urn:layer:machine-offer:offer:{ulid}` | tuple; it names its holder | the offer layer | `ulid` |
| `urn:runtime:artifact:{digest}` | atom | each artifact store | `digest` |
| `urn:job:digest:{digest}`, `urn:run:id:{id}` | as agent-guest.md 5.3 | ikigai-runtime | `digest`, `id` |
| `urn:worker-loop:state` | atom | the loop: on, off, holding back, idle, running | none |
| `urn:worker-loop:total:day:{date}` | atom | the loop's record | `date` |

**Compositions:** `urn:worker-loop:run` lists runs on this machine now; `urn:worker-loop:total`
lists totals by day. A job past its attempt cap keeps its name: the dead letter is a list of such
tuples (item 1), not a second name for them. **Contexts:** the loop's own account and its grant (take and settle on its
layers, read artifacts, start runs); each run's grant, never wider than the job's ceiling.
**Views:** the page of section 6, read-only but for two actions: Delete on a run, and Sink on
`urn:worker-loop:state` with `off` or `on`.

## 9. The pieces, and the order of work

Exist: the leased tuplespace (ikigai-layers), the artifact store and the deadline that follows a
clock (here), `worker.py`'s claim and review path (ikigai-gonk-starter), Delete as stop (design).

| # | Repository | Item | Waits for |
|---|---|---|---|
| 1 | ikigai-layers | `attempts_max` with a dead letter; a give-way release that counts no attempt | nothing |
| 2 | ikigai-runtime | The job and the run (agent-guest.md item 4) | nothing |
| 3 | ikigai-runtime | Fetch a job's inputs by digest from an artifact store, under a stated total, checked before start | 2 |
| 4 | ikigai-runtime | The loop: one account, lock, take with a lease, renew, stop on a lost claim, settle; one slot; a child process per run | 1, 3 |
| 5 | ikigai-runtime | The offer tuple, and refusing a job past the ceiling | 4 |
| 6 | ikigai-runtime | `ikigai-runtime agent`: an agent guest as a command, for `worker.py`'s review path | 2, agent-guest.md item 11 |
| 7 | ikigai-gonk-starter | The busy file while a claim is held | nothing |
| 8 | ikigai-runtime | Giving way: busy files and idle time, end the child process, give-way release | 4, 7 |
| 9 | ikigai-runtime | The ledger as a second source in the same loop, in the order of section 2 | 4, 6 |
| 10 | ikigai-runtime | Measure: signal to the child's end, fetch and hash cost, a second slot | 8 |
| 11 | ikigai-hearth | The page: state, current run, stop, totals, off | 4 |

Outside jobs (the `job-outside` layer) are not in this list: they wait for the receipt
(ledger #5720) and a security review, and then need item 17 of agent-guest.md (ceilings on the
work a run asks of its host).

## Open for the owner

1. Is the second account of section 3 acceptable until item 9, or should the ledger side wait?
2. The idle threshold's default, and whether a person at the machine should stop the loop at all
   when no agent is working.
3. Whether `free` in the offer should exist, or placement should only try and be refused.
