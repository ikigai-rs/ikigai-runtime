# Peel-off work: a piece of computation an agent hands to the runtime

Status: **accepted by the owner, 2027-01-01** (ledger #2121), with the six decisions below. It uses
the job and the run of [agent-guest.md](agent-guest.md), section 5, and adds no mechanism to them.

**Decided:**

1. A peel-off piece is an ordinary job.
2. A piece is kept as a script of ikigai-script. There is no `urn:skill:` family.
3. An agent may run its own piece at once. Only a person publishes one for others.
4. Languages, in order: a query, a plan, Lisp, then a compiled program. JavaScript later, since it
   needs an engine that runs as a guest (ledger #3630).
5. An answer is shared only with callers who may read its inputs.
6. The first piece is the check that a change to a file of shared vectors only adds rows
   (ledger #2435).

## What it is

An agent meets a step that needs calculation and no judgment: count, compare, convert, search,
check. It writes that step as a small program, hands it to the runtime, and reads the answer. The
next agent, or a person, uses the same program.

It is the third source of jobs:

| | The program | The inputs | A model | Who checks it |
|---|---|---|---|---|
| An agent's own work | the agent's loop | a task in words | yes | a person reads the result |
| Somebody else's request | theirs | theirs, by digest | no | a second run, or a receipt |
| Peel-off work | small, written during a task, kept | named by the agent, by digest | no | its tests, and a second run |

**An agent with no shell needs this to calculate at all.** Without it, its only way to count lines is
to ask the model. Saving money comes second.

## What we have already

Agents filed 61 open candidates between 2026-10-22 and 2026-12-31. Sorted by what each needs to
run, from the text of each item; none was run for this count:

| Needs | Count | Runs as a guest today |
|---|---|---|
| text or files in, text out | 20 | yes |
| only reads of names the kernel has | 8 | yes, as a query or a plan |
| a download first, then only text | 6 | once a host fetches by digest |
| a compiler or a native test run | 22 | no: waits for compiling in a guest (ledger #5631) |
| a browser | 4 | no |
| private files on one machine | 1 | only there |

So 34 of 61 need no compiler. Two failures matter more than speed:

- **What was built was not found.** The count of serious findings for each file was built on
  2026-10-24. Agents asked for it again seven times, because nothing they read named it.
- **What was written was not kept.** Every candidate that pointed at a script in a scratch folder
  points at nothing now.

So the first use of this design is to keep the program itself, by digest, where the next agent's
list of tools shows it.

## Names

| Set | Name | Kind | How |
|---|---|---|---|
| a kept piece | `urn:script:{name}` and its versions | exists, ikigai-script | one language added: a program by digest |
| its program | `urn:program:digest:{digest}` | rule | the runtime's store of artifacts |
| one use of it | `urn:job:digest:{digest}` | atom | the piece, its inputs and its limits |
| its answer | `urn:script:{name}:result` | composition | a run of that job |
| a known answer | `urn:job-answer:digest:{digest}` | question | over the runs and receipts of that job |
| what exists for a need | the caller's own list of tools | exists | a published piece is an entry there |
| a compiled form | reached by transreption from the source | exists for queries and plans | kept until the source changes |

The new code is the language in ikigai-script, and the question over known answers.

**Why a compiled program is needed so early.** Lisp in our sandbox has the kernel's verbs and a short
list of pure functions, and no reader for JSON. So a check over two JSON files is a small compiled
guest.

## Rules

1. **It gets less than its author.** A run holds at most what the agent holds, and by default only
   its inputs and one output.
2. **It spends from the agent's pool** (ledger #5711), so splitting work is no way around a limit.
3. **Use and keep are two acts.** An agent runs what it wrote through `urn:script:eval`, and through
   the same door for a program, under its own authority. A name that others call is published by a
   person.
4. **An answer is reused when nothing it read has changed**, and only for a caller who may read
   those inputs. Anyone else is refused, and the refusal does not say whether an answer exists.
5. **The same bytes every time,** or it is an ordinary run whose answer is not reused. The job's own
   rules cover time, random numbers and the bits of a NaN.
6. **Look first.** The agent's loop asks its list of tools for a piece before it writes one.

## Where it runs

Beside the agent, first: a piece that takes seconds gains nothing from travel. Later a large one can
go to another machine through the same queue as other people's jobs, because it is already a job
with inputs by digest. What decides is the cost of the work against the cost of the travel, and the
machine must be allowed to see the inputs.

## Order

| # | Where | What | Waits for |
|---|---|---|---|
| 1 | ikigai-agent | The first piece: the vectors check, as a guest with its tests (ledger #2435) | nothing |
| 2 | ikigai-script | A program by digest as a language, published and run like the others | the job and the run (ledger #5710) |
| 3 | ikigai-runtime | The question over known answers, and who may ask it | ledger #5710, and the receipt (ledger #5720) |
| 4 | ikigai-agent | The loop looks for a piece, then runs a small one of its own (ledger #5716) | row 2 |
| 5 | ikigai-script | A record of use, as totals only: how often, how long. A piece that nobody uses is retired | ten published pieces |
