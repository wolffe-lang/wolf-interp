# Wolf Language Specification — 05: Conformance

Status: normative, v0. This document makes the spec testable:
it defines clause anchors, test tagging, the trap vocabulary, and coverage
reporting. Consumed by both implementation tracks; wolf-interp reads only
`spec/` + `corpus/` — this document is part of that sealed interface.

---

## §1 Clause anchors `[conf.anchor]`

- `[conf.anchor.grammar]` An anchor is a dotted, lowercase token
  `[ns.a.b…]` (letters, digits, `-`, `_`, `.`). The leading segment is its
  **namespace**; the owning document defines every anchor of its
  namespace.
- `[conf.anchor.ns]` Registered namespaces and owners:
  `gram` → 01-grammar.md · `diag` → 01-grammar.md (§9) ·
  `mem` → 02-memory-model.md · `conc` → 03-concurrency.md ·
  `abi` → 04-abi.md · `conf` → 05-conformance.md ·
  `proto` → 06-differential-protocol.md ·
  `sched` → 07-schedule-points.md · `pkg` → 08-package.md ·
  `ct` → 09-constant-time.md · `type` → 10-types.md ·
  `os` → 11-os.md · `exec` → 05-conformance.md.
  **Reserved forward namespaces** (owned by spec documents not yet
  written; tags in them are legal, reported as *forward*): `str`, `err`,
  `task`, `proc`, `sync`, `generics`, `arith`, `ffi`, `unsafe`,
  `comptime`, `perf`, `mod`, `std`, `ty`, `test`. A tag outside all
  registered and reserved namespaces is a CI failure. (`test` appended
  2026-08-11 by `dae8ea0` for the built-in test framework's litmus tier —
  the package and toolchain rulings own the future spec document; the append is additive per
  this clause's own contract, nothing renumbered. `pkg` appended
  2026-08-27 by `64a38f3` for #120: 08-package.md's sixteen anchors were
  registered in the extractor index but never admitted by this clause's
  letter — the append reconciles the two, additive, nothing renumbered.
  `diag`, `ct`, `type` and `os` appended 2026-09-06 by r09 for #239 —
  the same reconciliation, four documents over. 01-grammar.md §9 (`5fb500e`),
  09-constant-time.md (`da8582d`), 10-types.md (`77466a3`) and 11-os.md (`d99d81a`)
  each went normative and entered the extractor's registered set with no
  append here, so **seventy-one published anchors stood outside this
  clause's letter** at the moment of this append while `[conf.tag.valid]`
  made citing any one of them a CI failure. That is not cosmetic: a rig
  that mirrors this letter rather than an extractor's output cannot name
  the clause its own witness holds, which is where the bill came due
  (wolf-std F-0099 — six `[os.net.unix]` witnesses carried the
  forward tag `std.net.unix` and recorded the real clause in a comment).
  The anchors did not move, and could not: `[conf.anchor.stable]` forbids
  moving a published anchor, and the citations that would have had to
  move with these number 3,273 across nine repositories against the one
  paragraph an append costs. `sched` appended 2026-09-07 by wolf-lang#248 for
  #246, the MIRROR of that: 07-schedule-points.md declared seven
  `[sched.*]` anchors while standing in neither this list nor the
  extractor's document table, so the registry published NONE of them —
  and a document nothing reads raises no alarm, which is the restrictive
  half of the same silence. #239 let permissive tooling publish past the
  clause; this let a document declare past the tooling, leaving anchors
  that `[conf.tag.valid]` could only ever reject. It was not idle prose:
  the native runtime cites four of the seven by name from
  `wolf_rt::task::det`, `::reactor`, `::net` and `::task::hooks`, and
  `wolf_driver`'s `--schedules`/`--replay` surface implements §5
  (X12/D23, locked). Additive, nothing renumbered — the seven had never
  been published, so `[conf.anchor.stable]` had nothing to pin.
  `ty` stays reserved and unused —
  10-types.md chose `type`, and a reservation nothing cites is cheaper
  to leave standing than to withdraw. `exec` appended 2026-09-11 by
  wolf-lang#322 for wolf-lang#308: the checked tier's budgets went normative
  (`[exec.checked.budget]`, §5 below) and no execution document
  exists, so this document owns the namespace — a tier's budget
  decides what `unsupported` means on that lane, which is a
  conformance fact. Registered in the clause and in `NS_OWNERS` in the
  one change `[conf.anchor.ns.admit]` requires; additive, nothing
  renumbered.)
- `[conf.anchor.ns.admit]` **A namespace is admitted in one change or
  not at all.** When the document that owns a namespace becomes
  normative, that same change appends the namespace to the registered
  list above AND to the registered set of the anchor tooling on every
  implementation track (`[conf.anchor.index]`). A namespace present in
  one and absent from the other is the defect #120 and #239 each name,
  and it is **silent on whichever side is permissive** — a track whose
  tooling admits the namespace goes on publishing anchors and passing
  CI, so the gap only ever announces itself on a track that mirrors this
  letter, by rejecting a tag that ought to be legal. The reverse
  omission is quieter still: a document owning a namespace NEITHER side
  registers is read by no extractor, so its anchors are declared and
  never published and no gate anywhere holds an opinion (#246,
  07-schedule-points.md, seven anchors for a year). Admission is
  therefore checkable in BOTH directions and must be checked both ways:
  every registered namespace publishes anchors, and every anchor a spec
  document writes sits in a namespace this clause registers or reserves.
  Admission is additive and one-way: a namespace that has published
  anchors may be registered late, never un-registered, because
  `[conf.anchor.stable]` pins the anchors that carry it. One document
  may own several namespaces (01-grammar.md owns `gram` and `diag`); no
  namespace has two owners. A namespace whose document is not yet written is
  **reserved**, not registered, and its tags are *forward*.
- `[conf.anchor.stable]` Anchors are **stable once published**: never
  renumbered, never reused. A deleted clause leaves a tombstone (the
  anchor with the text "*tombstone — see <replacement or rationale>*").
  Amendments append new anchors; they do not edit the meaning of
  published ones beyond errata.
- `[conf.anchor.index]` `cargo xtask spec-extract` emits
  `spec/anchors.json` — the machine-readable registry
  `{ "version": 1, "anchors": { "<anchor>": "<owning file>" } }` — and
  CI fails if it is out of sync with the documents.

## §2 Test tagging `[conf.tag]`

- `[conf.tag.key]` The corpus directive key `conforms:` carries a
  comma-separated list of anchors (the directive grammar, extended
  here — the one extension it anticipated).
- `[conf.tag.must]` Every file under `corpus/grammar/`, `corpus/memory/`,
  and `corpus/conc/` (the litmus tiers) **must** carry `conforms:`;
  other corpus files may.
- `[conf.tag.valid]` A tag in a registered namespace must name an anchor
  present in `spec/anchors.json` — an unknown anchor is a CI failure.
  A tag in a reserved forward namespace is counted as *forward* and
  becomes checkable when its document registers the namespace.

## §2a Corpus directives `[conf.directive]`

The complete directive language of corpus files (formerly split across
process docs; normative here so independent implementations share one
parser contract):

- `[conf.directive.block]` Directives live in the leading `//!` block;
  non-directive `//!` lines are prose. Keys, each at most once
  (duplicates are errors): `check:`, `phase:`, `conforms:`, `member:`.
- `[conf.directive.check]` `check: pass | fail(CODE) | run(exit=N |
  exit=nonzero | exit=trap | exit=trap(kind) [, stdout="…"])` — kinds
  from `[conf.trap.set]`; unknown kinds/phases are errors. `pass`
  promises that the program completes the static ladder and nothing
  about running it: a full run's `exit(N)`, `trap(kind)` and `ub(…)`
  all match it, as `[proto.cmp.pass]` reads a `pass` record against a
  dynamic verdict. A row that wants a dynamic claim spells `run(…)`.
  (Amended for wolf-lang#603 and wolf-interp#202:
  `conc/atomic_race_plain.lu` is a data race by design; the checked
  machine and the reference interpreter detect it as
  `[conc.mm.race.3]` permits, and the interpreter's corpus walk called
  that a mismatch.) A
  `fail(CODE)` expectation matches the failing code exactly.
  `exit=nonzero` matches an `exit(N)` verdict whose N is not 0 and
  nothing else: not a trap (a trap is its own outcome class, spelled
  `exit=trap`), and never a program that did not compile — a
  `fail(CODE)` verdict under `exit=nonzero` is an error by name,
  because a build failure also ends `wolf run` nonzero and the weak
  claim must not score it. It is the spelling for the outcomes whose
  status the spec leaves implementation-specified and whose class it
  fixes (`[conc.proc.root]`), so a witness claims only what the
  language promises. **The cost, stated:** none at run time — a
  directive is read by the corpus runner, never by a program — and the
  runner's cost is one integer comparison per file. (Appended
  2026-09-15, wolf-lang#399 — wolf-lang#371: wolf-book#51 minted the
  spelling for ch15, where `wolf` exits 121 and lupin 1 on the same
  root-domain death, and this runner could not parse it, so ch15's
  exercise directory stopped travelling to this corpus. The grammar
  grew rather than `[conc.proc.root]` naming a number: a number would
  move one machine's behaviour to fix a spelling. Witness:
  `conc/proc_link_root_death.lu`.) A `stdout="…"`
  expectation matches the program's stdout byte-exactly EXCEPT that one
  trailing newline in the observed output is ignored (`print` appends
  one; directives stay single-line). Cross-implementation stdout
  comparison ([proto.record]'s `stdout_sha256`) remains byte-exact —
  the newline allowance is the directive matcher's alone.
- `[conf.directive.phase]` `phase:` names the deepest rung of the
  canonical ladder (`none, lex, parse, resolve, typecheck, mem, wir,
  run`) that succeeds today — the truthful-ledger contract.
- `[conf.directive.member]` `member: true` marks a file compiled through
  its directory's entry file (directory = module; the package root is
  the entry file's directory) — never conform-run directly. A member
  file carries neither `check:` nor `phase:` (error if present); an
  entry file must carry both. `member: false` is legal and means entry.
- `[conf.directive.conforms]` As §2; duplicate anchors within one file
  are errors.
- `[conf.directive.standalone]` Module formation for a single-entry
  compilation (appended 2026-08-28 by `de9593b`): every `.lu`
  file in a directory is a member of that directory's module
  (directory = module) **except standalone entries** — files whose
  leading `//!` block carries `member: false` or both `check:` and
  `phase:` (the entry pair of `[conf.directive.member]`), files that
  announce script mode (a `#!` first line or a `pkg { … }` frontmatter
  block), and files whose name ends `_test.lu` (the test-discovery
  pattern). An explicit `member:` key always decides. The named entry
  of a compilation always belongs to its own root module, whatever its
  markers. A directory whose `.lu` files are all standalone entries
  forms no module. `member: true` remains legal and marks membership
  explicitly — it is the default for plain files, so the marker is
  needed only to override an entry-shaped header.

## §3 Trap & exit vocabulary `[conf.trap]`

- `[conf.trap.set]` `run(exit=…)` values are plain integer exit codes,
  `nonzero` (any status but 0, `[conf.directive.check]`), `trap`
  (kind unspecified), or `trap(kind)` with kind from the closed
  set: `overflow`, `div-zero`, `bounds`, `use-after-move`, `exclusivity`,
  `region-fault`, `stale-handle`, `alloc-contract`, `assert`, `race`,
  `ub`, `deadlock`, `stack-overflow`, `argument-utf8`
  (`[os.env.argv]`: a text argv reader met an argument that is not UTF-8).
  The set is closed; extension requires revising this
  spec. (Revised 2026-08-10, deliberately: `deadlock` added by the
  spec/03 amendment `[conc.deadlock.trap]` — `79ceec6` finding S-3 showed
  the vocabulary had no spelling for an all-tasks-blocked outcome.)
- `[conf.trap.map]` Compiler, interpreter, and UB oracle map their
  runtime faults onto this single vocabulary — it is the comparison
  alphabet of spec 06. Sources: `overflow`/`div-zero`/`bounds` (spec 02
  defined-behavior table), `use-after-move`/`exclusivity` (spec 02 dynamic
  meanings of E1001/E1002; `exclusivity` is also the dynamic meaning
  of E1013's iteration claim — `[mem.iter.excl]` — and E1014's
read-mode write barrier), `region-fault`
  (dynamic region-rule
  violations: the runtime meanings of E1004 — illegal cross-region
  edge — and E1005 — transfer of an open region — plus rule violations
  the static tier cannot see), `stale-handle`
  (`[mem.shared.handle.2]`), `alloc-contract` (I15 `#[noalloc]`-family
  violations in checked builds; region cap breaches and negative
  budgets — `[mem.region.cap.1]`/`[mem.region.cap.2]`, the s132/D68
  amendment: a byte budget is an allocation contract), `assert`
  (user assertions, ruled
  caller-contract violations of builtin surfaces —
  `[mem.str.repeat]`, `[os.random.fill]` — and the ruled
  runtime-refusal trap of the entropy surface, `[os.random.trap]`:
  the one builtin failure that is deliberately a trap rather than a
  row), `race`
  (`[conc.mm.race.3]` — detection permitted, not required), `ub`
  (oracle-detected UB; `[proto.record.ub]` gives it comparison
  semantics), `deadlock` (`[conc.deadlock.trap]` — every live task
  blocked with no pending timer or I/O, and the self-acquisition case
  `[conc.deadlock.self]`; detection required in deterministic test
  modes, permitted elsewhere).
- `[conf.trap.stack]` Exhausting a native thread's stack on linux or
  macOS is `stack-overflow`, including the main thread and task threads.
  The runtime reports `wolf-trap: stack-overflow` from an alternate
  signal stack and exits 134, without unwinding or proc containment:
  exhausted machine frames cannot safely execute that protocol. A fault
  outside the current thread's stack guard retains the host's signal
  disposition; a sent signal retains `[os.signal.disp.one]`'s meaning.
  A source site is best effort (a fault PC may stand in for it). This is
  distinct from the checked machine's 128-frame instrument budget below:
  that remains `unsupported` (`call depth budget exhausted`), not a
  program trap. The bound of a native stack is host-dependent, not 128.
  A frame of any size is held to this: the native tier probes a frame
  larger than 4 KiB as it makes it, a word in every 4 KiB from the top
  down, so the first touch past a stack is inside its guard however far
  the frame reaches below it (wolf-lang#1280: unprobed, a frame larger
  than the guard could make its first touch below it, and the process
  died by the host's `SIGSEGV` with nothing said). The release tier
  is not changed by this: its frames in the witness rows are a few
  words (their locals fold away). Witnesses: the driver's
  `two_machines` recursive main and task rows, and
  `stack_overflow_native`'s large and small frames on the main thread
  and in a task at every stack size of a sweep.
- `[conf.trap.exit]` A trap terminates the process with a nonzero,
  implementation-specified exit status — unless it fires on a task
  inside a proc, where `[conc.proc.exit]`'s containment (wolf-lang#204)
  turns it into the proc's `fault(kind)` reason and the process
  lives (except `stack-overflow`, `[conf.trap.stack]`); this clause governs the root domain and every uncontained
  trap. **A trap runs no `defer` or `errdefer`, anywhere**: in the
  root domain death is immediate, so the pending scope-exit effects
  of the trapping scope and of every scope enclosing it are
  abandoned, exactly as `[conc.proc.exit]`'s killed-proc sequence
  abandons the ones below a proc boundary. A trap is not an error
  value and never unwinds (`[abi.native.nounwind]`); effects that had
  already run, ran. Conforming tools compare the
  *kind*, never the status number. The statuses in force are
  documented facts of each implementation, not comparison surface:
  the native tier exits 134 (`wolf_rt`'s `TRAP_EXIT_CODE`, 128+SIGABRT
  by convention, deterministic — never a real signal; the SAME number
  on windows-native, where it is a plain `ExitProcess(134)` with no
  signal arithmetic behind it — wolf-lang#207), the reference
  interpreter exits 3. (Appended 2026-08-28, `e561c6f`: the divergence had
  been implicit for a while and every "predict the exit code" exercise
  tripped over it — #150. The defer sentence added 2026-09-01, r05:
  the clause ruled the proc path and was silent about the root, so
  nothing pinned whether a root-domain trap flushed its pending
  defers — `faults/trap_skips_root_defers.lu` is the witness, and it
  records a measured divergence, lupin 0.1.22 running the root defer
  where every wolfc lane abandons it — #209.)
- `[conf.trap.report]` A compiled program reports its trap on stderr
  in a fixed shape. The FIRST line is the machine contract:
  `wolf-trap: <kind>` — everything after the prefix, trimmed, is the
  kind, one name from `[conf.trap.set]`, and nothing else may appear
  on this line (harness parsers take the remainder wholesale; one
  added byte corrupts every trap verdict). When the implementation
  knows the trap's source coordinates, a SECOND line names them:
  `  at <file>:<line>:<col>` — two leading spaces, the file's display
  path, then 1-based line and column of the trap SITE — the statement
  whose check fired, never the enclosing function declaration. The
  site line is additive and optional in both directions: conforming
  parsers recover the kind from the first line alone, tolerate the
  site line's presence or absence, and never require it. Further
  report information, if any tier ever adds it, goes on further
  lines — line one is closed. (Added 2026-08-28, `e561c6f`.)
- `[conf.trap.render]` The reference interpreter renders the same
  fault as its one human diagnostic line — kind, message, clause,
  and the location spelled `line:col` in the SAME span grammar its
  static diagnostics use (one span spelling per tool; raw byte
  offsets remain available through `--json`, `[proto.record.ext]`'s
  trap span). Exit status per `[conf.trap.exit]`. (Added 2026-08-28,
  `e561c6f`; the interpreter's line:col rendering lands in wolf-interp
  from this clause — the independence doctrine — as the sequenced
  follow-on after lupin 0.1.15.)
- `[conf.trap.assert]` `assert` is an **intrinsic** — one name in both
  tiers: comptime witness (a failing comptime `assert` is a compile
  error) and runtime user trap (the `assert` kind of
  `[conf.trap.set]`), silent and effect-free when the condition holds,
  trapping at its own span when not. It is not a library function and
  is never shadowed by one — the name cannot be both library surface
  and primitive (observed: a module-level `assert` severed callers from
  the trap; wolf-std F-0009). The two-argument form `assert(cond, msg)`
  is the intrinsic's own arity: `msg` is a `str` evaluated **only** on
  the failing path; rendering is one line to stdout before the trap
  once formatting lands — until then implementations may drop the
  message. (Appended 2026-08-10, wolf-std F-0009 / issue #9, contract
  F4.)

## §3a Front-door exit status `[conf.exit]`

(Added 2026-09-18, wolf-lang#427 — wolf-lang#32, re-opened inside #150 and
closed into it. `[conf.trap.exit]` ruled the TRAP status in `e561c6f` and
left every other class unruled, so the book's exit-code table had to be
scoped to one implementation and `wolf` and `lupin` disagreed on the
one class a reader meets first.)

A **front door** is a command that takes a program and does something
with it for a person: `wolf build`, `wolf run`, `wolf test`, `lupin
<file>`, `lupin run`, `lupin check`, `lupin eval`. `conform-run` is
NOT a front door — there the outcome is the record's and the tool
still exits 0 (`[proto.invoke.exit]`), which is the escape hatch every
clause below points at.

- `[conf.exit.class]` A front door's process status names the OUTCOME
  CLASS of the command, and the classes are:

  | class | status | why |
  |---|---|---|
  | the program ran and exited `N` | `N` | the program's own answer, passed through |
  | the program ran and trapped, or the oracle found UB | `[conf.trap.exit]` | already ruled per implementation: native **134**, reference interpreter **3** |
  | the program was **rejected** — `fail(CODE)`, a static diagnostic | **2** | it never ran |
  | the program was **refused** — `unsupported`, outside this implementation's scope | **4** | it never ran, and it is not the program's fault |
  | the tool could not do the job — no such file, bad flag, no linker | **2** | it never ran |
  | a `--phase` stop with nothing to report (`pass`) | **0** | |

  **2 and 4 are normative and the same on every implementation.** They
  are the two classes that are purely a driver's choice — no platform
  convention forces either number, unlike the trap's 134 — so there is
  no honest reason for two implementations to disagree about them, and
  `[conf.trap.exit]`'s "documented fact, not comparison surface" is
  not a licence to leave them divergent.

- `[conf.exit.static]` **A rejection is 2, never 1.** At the ruling
  `lupin` already exited 2 (`EXIT_STATIC`, documented "this program did
  not get to run") and `wolf build`/`wolf run` exited **1**, which is
  the status a program that RAN and returned an error out of `main`
  exits with. The two were indistinguishable at the process level, and
  the cost is measured, not hypothetical: wolf-book's sample runner
  carried `run(exit=1)` fences green across **four pin bumps** for
  programs the compiler never built (`book/ch15/s5`, `ch15/ex15-2`,
  wolf-book#51), and had to add a check that greps the driver's own closing
  prose to tell the two apart. wolf moves to 2; lupin does not move.

- `[conf.exit.refused]` **A refusal is 4, never a rejection's number.**
  "Your program is illegal" and "I cannot compile this yet" are
  different facts with different owners — the second is the
  conservatism ledger (`[proto.record.unsupported]`) and names a gap in
  the implementation. `wolf` spelled both `1` at the ruling; the
  reference interpreter already spelled them 2 and 4.

- `[conf.exit.collide]` **The status is not injective and no clause
  pretends otherwise.** A program is free to `return 2` or `return 4`,
  and then a status alone cannot say whether it ran. The guarantee is
  one-directional and it is the useful direction: **a rejection or a
  refusal NEVER exits 0 or 1**, so the statuses a passing or
  error-returning program produces are clear of them, and the two
  cases that cost the book its false greens cannot recur. A harness
  that must decide the question exactly reads `conform-run`'s record,
  where the verdict is data and not a number
  (`[proto.invoke.exit]`, `[proto.record.verdict]`) — that is what the
  record is for, and a harness distinguishing outcomes by grepping a
  driver's prose is a harness owed this clause.

- `[conf.exit.test]` `wolf test` and `lupin`'s test surfaces are the
  one exception, and it is not an exception to the rule but an
  application of it: their job is to RUN a report, and a report that
  ran and contains failures is the command succeeding at its job with
  a failing result — status **1**. A test file that does not compile
  is one failing row (`FAILED (does not compile)`), not a rejection of
  the command. A test runner exits 2 only when it could not produce a
  report at all.

## §4 Coverage `[conf.cover]`

- `[conf.cover.report]` `cargo xtask conformance` reports: anchors with
  zero tests (the **debt list** — tracked and burned down across
  c02–c07 as phases become executable), corpus files citing no clause,
  forward-tag counts, and per-document coverage percentages.
- `[conf.cover.format]` Machine output is JSONL, one record per anchor:
  `{"clause": …, "tests": N, "status": "covered"|"debt"|"tombstone",
  "commit": …}` — the D5 shape, so nightly CI trends coverage like a
  benchmark.
- `[conf.cover.gate]` CI gates on tag *validity* (`[conf.tag.valid]`,
  `[conf.tag.must]`), never on coverage percentage — debt is visible,
  not blocking (c01 ships clauses faster than phases can test them; the
  ratchet arrives with the phases).

## §5 Execution tiers `[exec]`

(Appended 2026-09-11 by wolf-lang#322 — wolf-lang#308. The checked tier's
budget counted steps and not bytes, and one wolf-std row reached
16.6 GiB of resident set on a 16 GB runner before `step budget
exhausted` arrived — an OOM where an honest refusal was owed.)

- `[exec.checked]` The **checked tier** (`wolf conform-run --checked`,
  `wolf_mem::ubcheck`) runs `[mem.model.machine]`'s abstract machine
  as an interpreter: one task running at a time
  (`[exec.checked.task]`), every allocation modelled in shadow memory,
  every UB row of `[mem.ub]` detected rather than exploited. Its
  answers are `[conf.trap]` verdicts or an honest `unsupported`
  (`[proto.record.unsupported]`); it never guesses.
- `[exec.checked.task]` **The tier runs spec/03's tasks, one at a
  time.** `scope` and `s.spawn`, `spawn proc` and the `Proc[T]`
  surface, channels, `select`, `when`, `xs.par(f)` and closures all
  execute (until wolf-lang#657 the tier refused each by name: "structured
  concurrency in checked execution (C1 deferred)"). A task is one
  evaluator stack; the machine is handed from task to task whole, so
  no two tasks ever run at once and nothing in the machine is shared
  between threads. What a task owns while it waits is its frames and
  its ambient-region stack; everything else — shadow memory, regions,
  channels, the output — is the one machine's. A closure copies the
  enclosing bindings it names when it is constructed
  (`[gram.expr.closure]`), and a spawned closure's captured region
  moves into the task (`[conc.task.spawn]`). A task's allocations land
  in its proc's own region, or the run's root for the root domain
  (`[conc.task.par.cost]`); each `par` worker allocates in a region of
  its own, and at the join every worker's region is transferred whole
  to the region the `par` expression was evaluated in, its charge
  included (STATUS #30, wolf-lang#421), so a result is readable for as
  long as that region lives and a failed `par` frees what its workers
  built. `W` of `[conc.task.par.chunk]` is 4 on every host. **The
  cost, stated:** one host thread per task that has started and not
  finished, each with the tier's 64 MiB of reserved stack
  (`[exec.checked.budget]`), made at the task's first schedule and
  gone at its end, and one for each dial waiting beside other tasks,
  gone when it answers; the step and byte budgets are the run's, summed
  over its tasks. A host with no thread to give answers `unsupported`
  at the first schedule of a second task. A trap in a task is
  `[conc.task.fail]`'s failure, re-raised at its scope's exit, or the
  `fault(kind)` its proc contains (`[conc.proc.exit]`); a UB finding,
  a refusal, an exhausted budget or `os_exit` on any task ends the run
  with that answer at once — a proc does not contain a UB finding.
  (Deviation from lupin 0.1.49, which hands a proc's UB finding to its
  monitor as `error` — wolf-interp#228; ruled A (#63), 2026-10-11.) A run whose root domain is killed
  (`[conc.proc.root]`) exits 121, the native runtime's number. A host
  call that would park the machine's one running thread — an accept, a
  read on a socket, a dial the kernel holds (`net_connect` or
  `net_connect_within` to a listener whose backlog is full), a readiness
  wait over a set
  (`net_wait`), a write
  to a socket whose buffers are full (`net_write`, `net_write_bytes`,
  `net_writev`, `net_writev_head`), a signal wait, a sleep — waits a
  millisecond at a time while other tasks exist
  and lets them run between waits, so the peer that will resolve it gets
  the cpu (`corpus/net/spawn_accept.lu`,
  `corpus/os/signal_supervisor.lu`); a wait's own deadline still
  decides when it answers, and a `net_wait` with deadline `0` asks once
  and hands nothing on, as the reference interpreter's does. (Until
  wolf-lang#776 `net_wait` was one host poll for its whole deadline, so a loop
  waiting on a task it had spawned never let that task run —
  wolf-lang#720, `crates/wolf_driver/tests/checked_net_wait.rs`.) A
  parked write sends what the socket takes at once, without blocking,
  and an armed write deadline (`net_deadline`) still ends it when no
  byte has gone for that long, with the row the blocking write gave;
  alone, the write is the one blocking call it always was. (Until wolf-lang#779
  each write was one blocking call for all its bytes, so a write past
  the socket's buffers to a task of the same machine that would read
  them never let that task run — wolf-lang#777,
  `crates/wolf_driver/tests/checked_net_write.rs`.) A parked dial
  makes its connect on that host thread of its own and asks for the
  answer between waits; nothing joins the thread, so a task killed
  while its dial waits ends at once and a run that ends first does not
  wait for the connect; alone, the dial is the one blocking connect it
  always was. (Until the fix for wolf-lang#718 a dial was one blocking
  connect, so a program that dialled past its own listener's backlog
  before accepting never let the accepting task run —
  `crates/wolf_driver/tests/checked_net_dials.rs`.) While a task waits
  in any of these host calls, the virtual clock of `[exec.checked.sched]`
  follows real elapsed time: before each turn the task hands on, the
  clock is raised to where it stood when the wait began plus the real
  time the wait has taken, never lowered, so a `timeout` arm beside a
  task parked in a read fires once the read has waited that long, as on
  the native tiers. (Until the fix for wolf-lang#728 the clock moved
  only when no task was ready, and a waiting task is ready again at
  once, so such an arm never fired —
  `crates/wolf_driver/tests/checked_kill_parked_read.rs`.)
- `[exec.checked.sched]` **The schedule is deterministic and a seed
  selects it.** The scheduler is the reference interpreter's
  (`sched-ev/0`, spec/07): a first-in-first-out ready queue; a spawn
  makes the child ready and the spawner keeps running; a task leaves
  the cpu only at a blocking point (`[conc.cancel.points]`: a scope's
  join, a channel operation that cannot complete, a `select` with no
  ready arm, a held `Mutex`, a proc's join) and is never preempted.
  Two things are decided: which ready task runs when more than one is
  ready, and which arm commits when more than one `select` arm is
  ready (`[conc.select.fair]`). With no `--seed`, or `--seed=0`, every
  decision takes the first candidate — tasks run in spawn order. Any
  other seed below 2^62 draws each decision from xorshift64 (shifts
  13, 7, 17) started at `seed | 1`, modulo the candidate count; a seed
  with bit 62 set and bit 63 clear is a packed schedule (`[sched.seed]`:
  its low 62 bits are the choices, mixed radix, first decision
  lowest). **Equal seeds are equal runs** — the same verdict and the
  same output bytes (`[sched.stable]`), and a record made under a seed
  says `"seeded": true` (`[proto.seed.flag]`). `timeout` arms run on a
  virtual clock that jumps to the earliest timer when no task is ready
  and, while a task waits on host I/O, follows real elapsed time
  (`[exec.checked.task]`, `[conc.select.timeout]`); when no task is
  ready and no timer is pending the run is `trap(deadlock)`
  (`[conc.deadlock.trap]`), its roster on stderr. **What it does not do:** it explores nothing. One
  seed is one interleaving, so a seed that passes says nothing about
  the schedules it did not take (`wolf test --schedules=N` on the
  native tier and lupin's explorer are the tools for that), and
  because a task is never preempted between blocking points, an
  interleaving that needs a preemption there is one this tier never
  shows. Every outcome it does show is one a real schedule can
  produce: the tier is a subset of the hardware's behaviours
  (`[conc.mm.atomic.raw.5]`), never a superset.
- `[exec.checked.race]` **A data race is `trap(race)`
  (`[conc.mm.race.3]`), found by happens-before, not by luck.** Every
  task carries a vector clock, and the edges are `[conc.mm.hb]`'s: a
  spawn (the child starts from its spawner's clock), a scope's join
  (each child into the owner), the k-th send into the k-th receive
  (the message carries its sender's clock; a moved region publishes
  with it) and, on a rendezvous channel, that receive back into the
  send's return, a `Mutex` release into the next acquisition, a proc's
  exit into each delivery of its reason, and each atomic operation
  through its location's clock (every order is run as `seq_cst`). The
  memory watched is what two tasks can both reach: the bytes of a raw
  allocation, a pool slot, a module `var`. Two accesses to overlapping
  bytes by two tasks, at least one a write, with no order between
  them, are a race, reported at the second access with both tasks
  named on stderr. Two atomic accesses never race; an atomic and a
  plain one do (`[conc.mm.race.1]`). Because the rule reads the order
  and not the interleaving, a race is found in whichever order the
  seed ran the two accesses, with no preemption needed; a race between
  accesses the run never reached is not found. The detector precedes
  the `[mem.ub]` rows on an access, as lupin's does. **The cost,
  stated:** nothing until a second task exists; after that one clock
  merge per edge and, per access, a scan of that allocation's
  remembered accesses — one entry per task, byte range and kind, so
  the memory is bounded by the program's distinct shared words, not by
  how long it loops. (wolf-lang#657. One difference from lupin 0.1.49 is
  measured: lupin adds no rendezvous back-edge, so a program ordered
  only by "the receive happens-before the send returns" is
  `trap(race)` there and runs here — `[conc.mm.hb.chan]` is the
  clause; wolf-interp#227, ruled A (#63), 2026-10-11. Witnesses: `corpus/conc/atomic_race_plain.lu`
  and the driver's `checked_tasks_lanes`.)
- `[exec.checked.argv]` `conform-run --checked` accepts repeated
  `--argv-hex=HEX`, one argument per occurrence in OS argv order,
  **argv[0] first**. HEX is an even number of hexadecimal digits;
  empty HEX is an empty argument; NUL bytes are rejected (an OS argv
  element cannot contain NUL). Without the option the machine has
  an empty argv, never the compiler process's own arguments.
  The option is refused by name unless `--checked` is selected and
  neither `--native` nor `--release` is selected. It does not change
  the input for any other execution tier. `wolf run --checked` is a
  native checked build, not this machine's execution interface.
- `[exec.checked.budget]` **The tier keeps two budgets — steps AND
  bytes — and exhausting either is `unsupported`, never a verdict.**
  The *step* budget counts evaluation steps (default 20,000,000).
  The checked runs of `wolf conform-run`, `wolf test`, and `wolf test
  --doc` accept `--steps=N` and `--alloc=N` (bytes). Each accepts an
  unsigned decimal or `none`, which lifts only that limit. The machine
  reports the counters, limits and the actual stopping site on exhaustion.
  A step beyond the limit is not executed or counted. The *byte* budget
  counts allocation volume in the machine's own units, cumulatively over
  the run (default 256 MiB): every
  allocation the program performs — a container and its growth, a
  materialized `List[byte]`, a `str` built by `+`, `+=`, `repeat` or
  an interpolation with a hole — is charged when it is made and the
  charge is never refunded (the ledger is monotone, as a region's
  `[mem.region.account.1]` ledger is). Bytes are not a step cost and
  steps are not a byte cost: a loop that allocates nothing runs to its
  step budget, a single expression that allocates runs to its byte
  budget, and a program whose per-step cost is O(n) in memory is
  refused by the byte budget long before a step budget could see it.
  **What the byte budget buys is the invariant behind it: the machine
  retains on the host nothing the ledger has not charged.** A view
  (`[mem.str.view]` — a consumed `s.bytes()`, a `str` slice, `trim`,
  `get`, `strip_*`) charges zero AND retains zero: the machine reads
  the receiver's own bytes and mints nothing; whatever the program
  asks the machine to keep is charged. The tier's resident set is
  therefore bounded, when the byte budget is enabled, by that budget
  times the machine's per-unit
  overhead (one `Value` slot per charged unit), plus the program's own
  live sources — a constant, not a term that grows with steps — so a
  bounded host sees the refusal, not the kill. (Ruled 2026-09-11 by
  wolf-lang#322 for #308. Between wolf-lang#236 and wolf-lang#322 the consumed `bytes()` view was
  charged zero — correctly, per `[mem.str.view]` — and STILL
  materialized and retained a list per call: the ledger said 0 while
  the host paid O(len) per step for the rest of the run, ×3.8 per
  doubling of wolf-std#22's twelve-line reduction, 16.6 GiB on
  `cavp_sha384_long.lu`, flat on native and lupin. Weighed and
  rejected: bytes as a step cost, one ceiling — it prices a 64 KiB
  walk and a 64 KiB allocation the same, and the whole finding was
  that they are not. Witnesses: `corpus/strings/bytes_view_walk.lu`
  and the driver's `checked_budget` test, which asserts the peak
  resident set of the reduction as a subprocess.)
  **Call depth is bounded as well, and the bound is the machine's, not
  the host's.** A call past 128 frames (`CALL_DEPTH_BUDGET`) is
  `unsupported` (`call depth budget exhausted`), and the machine runs
  on a thread whose stack it sizes itself — 64 MiB
  (`CHECKED_STACK_BYTES`), the same on every host — so reaching the
  bound is the same word on a windows host, whose main thread has
  1 MiB, as on a unix one with 8 MiB. What it costs: one thread per
  run and 64 MiB of reserved address space; resident memory is only
  the frames the program reaches. (wolf-lang#394 for #382: three wolf-std json
  rows reached the bound with ~1.2 MiB of host frames in a release
  build and overflowed the windows main thread with no record. Weighed
  and rejected: 8 MiB, the unix default — a debug build overflows it
  at the bound; and a depth budget derived from the host's stack,
  which makes the answer a property of the host. Witness:
  `ubcheck`'s `recursion_to_the_depth_budget_answers_on_any_callers_stack`,
  which runs the machine from a 256 KiB thread.)

## §6 Bare-name resolution `[conf.resolve]`

(Appended 2026-09-11 by wolf-lang#358 — wolf-lang#44, wolf-std F-0047. A std
module defining a fn named after an ambient one behaved differently
per implementation: the compiler's non-call references took the
module-local item, lupin took the ambient one and `read_line`
recursed forever. Silent divergence, the class `[conf]` exists to
close — and the compiler diverged from ITSELF, because its call path
re-derived dispatch from the spelled name instead of asking the
resolver.)

- `[conf.resolve.ambient]` **A declaration wins its own name.** A bare
  name in a call position resolves in exactly the order every other
  bare-name reference resolves in: the innermost lexical binding, then
  the file's imports, then the module's own items, and only then the
  ambient prelude. A module that declares `fn read_line()` calls its
  own `read_line` — from any file of that module, at any tier, with
  the ambient name unreachable from there by that spelling. The one
  exception is `[conf.trap.assert]`'s: the comptime intrinsics
  (`assert` and the sandbox allowlist) are primitives, not library
  surface, and a declaration cannot shadow them. Shadowing an ambient
  name is a WARNING and not an error (W0304 names the declaration and
  the name it covers), because the program is unambiguous — a reader
  is what is at risk, not the semantics. A local binding is a
  declaration too, by design (wolf-lang#824, wolf-lang#822, yew's fuzz fork):
  `let clock_ms = 5` hides the prelude's `clock_ms` for the rest of its
  scope and is W0304, fatal under `--deny-warnings`. Rename the local
  (`now_ms`); `wolf prelude` lists every ambient name and whether
  declaring it draws W0304; `#[allow(w0304)]` on the enclosing item
  (`[diag.level.attr]`) states a deliberate shadow.
