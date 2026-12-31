# Wolf Language Specification — 03: Concurrency

Status: normative, v0. Anchors `[conc.*]` are stable. The
runtime (s32–`9c337ba`) implements §2–§5; the interpreter (`79ceec6`) executes them
and the explorer enumerates §5's events. Written in the Go memory
model document's shape — advice first, formalism beneath — because that
document's restraint is the correct register for memory models
(`.docs/refs/specs/go-memory-model.html`;
`.docs/refs/papers/boehm-threads-library.pdf` is why this is language
core and not a library README).

---

## §1 The memory model `[conc.mm]`

### The advice `[conc.mm.advice]`

Safe wolf code cannot data-race: sharing requires `move` (region
transfer), `freeze` (`imm`), or a `sync` wrapper, and everything else
does not typecheck. If a program has no `unsafe` and no FFI, every
execution is sequentially consistent and this section's remainder is not
needed to reason about it. Stop reading here.

### The formal core `[conc.mm.hb]`

*Happens-before* is the least partial order consistent with:

- `[conc.mm.hb.po]` **Program order** within one task.
- `[conc.mm.hb.spawn]` `s.spawn(f)` happens-before the first action of
  the spawned task; every action of a child task happens-before the
  scope-exit join in the parent (`[conc.task.join]`).
- `[conc.mm.hb.chan]` The *k*-th send on a channel happens-before the
  *k*-th receive completes; for unbuffered channels the receive also
  happens-before the send *returns* (rendezvous).
- `[conc.mm.hb.mutex]` The *n*-th release of a `Mutex` (or `when` block
  exit) happens-before the *n+1*-th acquisition.
- `[conc.mm.hb.freeze]` `freeze r` happens-before every cross-task read
  of the resulting `imm` data.
- `[conc.mm.hb.move]` A region `move` sent through any channel publishes
  the entire transferred graph: every prior write into the region
  happens-before every access by the receiver.
- `[conc.mm.hb.proc]` A proc's exit (normal or otherwise) happens-before
  the delivery of its exit reason to any monitor.

`[conc.mm.drf]` **DRF-SC guarantee:** an execution containing no data
race (two conflicting accesses unordered by happens-before, at least one
a write) has sequentially-consistent semantics. Safe code satisfies the
premise by construction.

### Atomics `[conc.mm.atomic]`

- `[conc.mm.atomic.sc]` `std.sync` atomics are sequentially consistent
  by default. The safe `std.sync` `Atomic[T]` is a later layer over the
  raw operations below (K5 = A, STATUS #31): it is not ruled yet, and
  nothing here implements it.
- `[conc.mm.atomic.relaxed]` Relaxed and acquire/release orderings exist
  only in the unsafe tier (Boehm's measurement: the fully-fenced cost is
  small; the reasoning cost of weak orderings is not). Their semantics
  follow the happens-before edges they document; no out-of-thin-air
  values in any execution. The orders are `[conc.mm.atomic.order]`'s
  marks; the operations that take them are `[conc.mm.atomic.raw]` and
  `[conc.mm.fence]`.
- `[conc.mm.atomic.order]` `Order` is a closed builtin enum of five
  lowercase marks, C++20's set without `consume`: `relaxed`, `acquire`,
  `release`, `acq_rel`, `seq_cst`. A mark is written `Order.<mark>`,
  and only as the **order operand** of an atomic operation or a fence:
  the operand is a mark, not an expression, so the order is known where
  the operation is compiled (it chooses the instruction) and means the
  builtin whatever else `Order` names in scope. Anything else in an
  order operand — a variable, a call, an unknown mark — and `Order`
  used as a value anywhere else are E1309. An `Order` value is not
  ruled; the `Atomic[T]` layer may widen this. The marks carry the
  happens-before edges C++20 gives them: a `release` (or stronger)
  write that an `acquire` (or stronger) read reads from makes every
  access program-ordered before the write happen before every access
  program-ordered after the read; `relaxed` orders nothing but the
  location's own modification order; `seq_cst` operations also fall in
  one total order consistent with every location's.
- `[conc.mm.atomic.raw]` On a raw pointer `p: *T`, inside `unsafe`
  (E1301 elsewhere), nine methods are each one indivisible operation on
  the `T` at `p`, ordered by its order operand(s) `o`:
  `p.atomic_load(o) -> T`; `p.atomic_store(v, o)`;
  `p.atomic_swap(v, o) -> T`; `p.atomic_add(v, o)`, `atomic_sub`,
  `atomic_and`, `atomic_or`, `atomic_xor` (each `-> T`, the value
  before the operation); and `p.atomic_cas(expected, new, success,
  failure) -> (T, bool)`, which writes `new` if and only if the value
  at `p` equals `expected`, and yields the value it read and whether it
  wrote. The read-modify-writes' arithmetic wraps at the width (two's
  complement; an atomic instruction cannot trap `overflow`). Operands
  evaluate left to right after the receiver (`[mem.model.order]`). An
  atomic operation is an access through `p` for every `[mem.ub]` row
  (`[mem.unsafe.raw.1]`), and two atomic accesses to one location never
  race (`[conc.mm.race.1]` is about non-atomic memory).
  - `[conc.mm.atomic.raw.1]` `T` is a fixed-width integer: `u8`, `u16`,
    `u32`, `u64`, `i8`, `i16`, `i32`, `i64`. Any other pointee — `int`
    and `uint` (the platform's integer, not a width), `byte` (no
    arithmetic), `bool`, a float, an aggregate — is E1308.
  - `[conc.mm.atomic.raw.2]` Each operation admits the orders that mean
    something for it, and any other is E1309: a load has no release
    half (`relaxed`, `acquire`, `seq_cst`); a store has no acquire half
    (`relaxed`, `release`, `seq_cst`); a read-modify-write admits all
    five; a compare-and-swap's success order is any of the five, and
    its failure order — the order of the load a failed exchange is — is
    `relaxed`, `acquire` (when the success order acquires: `acquire`,
    `acq_rel`, `seq_cst`) or `seq_cst` (when the success order is
    `seq_cst`), never stronger than the success order and never a
    release order.
  - `[conc.mm.atomic.raw.3]` The compiled tiers emit each call as the
    atomic instruction(s) of `T`'s width at `p`, in place, importing
    nothing, hosted and freestanding (`[abi.target]`), and never split,
    elided, merged or moved across another raw access. The native tier
    implements **every order as `seq_cst`**: Cranelift's atomic
    instructions are sequentially consistent, and the strongest order
    is a correct implementation of each weaker one (it admits no
    outcome a weaker order forbids). The release tier passes each order
    to LLVM as written (`relaxed` is LLVM's `monotonic`). What each
    lowers to on x86-64 and aarch64 is proven in the object by
    `atomic_disasm.rs` (on x86-64 a load is a plain `mov`, a
    read-modify-write a `lock`-prefixed instruction or `lock cmpxchg`
    loop; on aarch64 an exclusive pair or an LSE instruction).
  - `[conc.mm.atomic.raw.4]` `p` is a multiple of `T`'s size. An atomic
    operation at any other address is UB row L4 (`[mem.unsafe.raw.4]`):
    the instruction is emitted with no alignment check (x86-64 runs a
    split lock, aarch64 faults), and the checked machine and lupin
    report the row.
  - `[conc.mm.atomic.raw.5]` The checked machine and lupin are
    interleaving machines: they run every order as `seq_cst`, each
    operation whole, so every outcome they produce is one the hardware
    may produce. **Outside their reach** are the outcomes only a weaker
    order allows — a `relaxed` or acquire/release program's
    store-buffering (both of two tasks reading the other's old value),
    load-buffering and independent-reads-of-independent-writes outcomes
    — so a program whose correctness rests on those outcomes never
    arising is not checked by them: the checked machine is a subset of
    the hardware's behaviours, never a superset. The checked machine
    runs its tasks one at a time and never preempts one between
    blocking points (`[exec.checked.sched]`), so an atomic operation
    there is whole against every other task's, and its race detector
    orders the atomic operations on one location by a clock of that
    location's own (`[exec.checked.race]`).
    Witnesses: `conc/atomic_widths.lu`, `conc/atomic_orders.lu`,
    `conc/atomic_counter.lu` (exact counts on every cpu set,
    `atomic_witness.rs`).
- `[conc.mm.fence]` `fence(o)` is a builtin (`[conc.mm.atomic.order]`'s
  operand; `fence(Order.relaxed)` orders nothing and is E1309). An
  `acquire` fence after a load gives that load acquire semantics
  against everything program-ordered after the fence; a `release` fence
  before a store gives that store release semantics; `acq_rel` is both;
  a `seq_cst` fence is both and takes part in the `seq_cst` total
  order. `fence(Order.seq_cst)` is safe to write anywhere; every weaker
  fence is reasoned about only beside raw accesses and needs `unsafe`
  (E1301). The compiled tiers order every raw access against it (the
  native tier emits a full fence for every order; the release tier
  passes the order to LLVM, which emits nothing on x86-64 for the
  weaker three); the checked machine and lupin, which run one operation
  at a time, treat every fence as already in force. Witness:
  `conc/atomic_fence.lu`.

### Races in unsafe/FFI `[conc.mm.race]`

- `[conc.mm.race.1]` A data race on non-atomic memory (reachable only
  via Tier 3 or FFI) is UB — spec 02 §7 row **C1**, whose licensing this
  clause completes: sync-free stretches permit store motion, load/store
  combining, and register promotion of memory the model proves
  unshared.
- `[conc.mm.race.2]` Bounded outcome (Go's posture, adopted): a racy
  execution may not fabricate out-of-thin-air values, and the safe
  tier's memory safety is not voided wholesale — corruption is limited
  to memory reachable from the racing accesses' provenance.
- `[conc.mm.race.3]` Implementations may detect a race and halt with
  trap kind `race` (`--checked` builds; the schedule explorer).

## §2 Tasks `[conc.task]`

- `[conc.task.scope]` `scope name? { … }` opens a structured-concurrency
  scope. Scope handles are ordinary values: a function that spawns
  into its caller's scope takes the handle as a parameter — lifetime
  extension is visible at every call site. No detached spawn exists in
  the language or standard library.
- `[conc.proc.handle]` The two handles have **type names**, in the
  prelude: a scope handle is `Scope`, and a proc handle is `Proc[T]`
  where `T` is the completion value its join collects
  (`[conc.proc.join]`). `fn fan_out(s: Scope)` is how
  `[conc.task.scope]`'s "takes the handle as a parameter" is written,
  and `fn watch(p: Proc[int])` its proc twin. The lowercase `scope`
  and `proc` are the block and spawn KEYWORDS and are not admitted in
  type position; a program that writes one there is E0206, whose help
  names the capitalised spelling. (Added 2026-09-18, wolf-lang#430 — BACKLOG
  B21's ruling on wolf-lang#316: prelude names with a signature
  elaboration, not keywords in type position the way `region` is.)
- `[conc.task.spawn]` `s.spawn(closure)` schedules a task. The closure's
  captures obey the race-freedom rule: `Copy` values copy; `imm` shares; everything else
  must `move` (a captured region transfers). Capturing a `mut` borrow of
  enclosing state is a compile error (E1101) unless the state is a
  `sync` type.
- `[conc.task.join]` Scope exit joins all children: the block does not
  complete until every spawned task has completed or been cancelled and
  finished its cancellation.
- `[conc.task.fail]` A child completing with an error value or fault
  cancels its siblings (`[conc.cancel]`) and re-raises at the scope
  exit; multiple failures surface the first in schedule order (a
  recorded decision, `[conc.det.events]`), the rest attach as context.
- `[conc.task.order]` Spawn confers no ordering beyond
  `[conc.mm.hb.spawn]`; tasks may run in any interleaving consistent
  with happens-before. Implementations schedule on OS threads; a blocked
  task holds its thread; pool compensation is unobservable **to the
  program** — no value, ordering or exit depends on it — **and
  observable to the host.** Compensation has no cap of its own: the
  native runtime holds a thread for every task parked in a wait at
  once, beside one per core, so a program that parks one task per
  connection holds as many as the host lets it start. The host's thread
  limit is the last word, and a thread it refuses is reported once on
  stderr; a task queued then waits for a parked one to return. (Since
  wolf-lang#716, wolf-lang#713: compensation used to stop at eight threads a
  core, and `waitwolf loop 0 N`, which parks 2N + 1 tasks, stopped at
  N = 8 on one cpu, 16 on four and 64 on sixteen.) **The cost, stated**
  (measured, not derived): a parked task costs its thread and no cpu.
  On wolf's native tier on linux x86-64 the thread is about 15 KiB of
  resident memory — the stack pages its frames touch — plus the
  kernel's own record of a thread (wolf-lang#716's soak, 10,000 tasks parked at
  once on the 16-cpu Linux host: 15.1 KiB a task in a channel `recv`, 19.6 KiB in
  `net_read`, 15.3 KiB in `net_accept`). A wait parked in the reactor
  (`net_read`, `net_accept`, `net_write`), a channel operation or a
  `when` acquisition sleeps until its completion, its deadline or a
  cancellation, with no system call meanwhile: one task parked 8 s in
  an unbudgeted `net_accept` made 8 `futex` calls in its whole run,
  against 1,741 before wolf-lang#716, when every parked wait woke each 5 ms to
  look for a cancellation. **`os_signal_wait` makes none either** since
  0.2.31 (wolf-lang#771, wolf-lang#680, `[os.signal.wait]`): outside a scope that
  can be killed it has no timer, and an idle `os_signal_wait(INTERRUPT)`
  made **0** system calls on any of its threads in an 8 s window —
  `futex`, `poll`, `ppoll`, `epoll_wait`, `nanosleep`,
  `clock_nanosleep` and `read` counted under `strace -f -tt` (wolf-lang#789,
  wolf-lang#788: wolf 0.2.32 on the 16-cpu Linux host, linux 7.2.8, in a container,
  the dev and release tiers on all cpus and under `taskset -c 0-3`,
  the 16-cpu Linux host `~/lanes/s246/ev/idle788-trunk.log`). Inside a scope that can
  be killed it still looks for a kill every 5 ms. Until 0.2.31 every
  `os_signal_wait` woke on that 5 ms clock: ~196 `futex` calls a
  second, every one an error return, for as long as it stayed parked,
  and a process with two such waits paid two clocks — lobo's four
  measurements on ubuntu-latest (4 vcpus) under `strace -c -f`, 8 s
  idle windows: lobo#12 (wolf 0.2.9 and `fc07cc5`, runs 34553773533,
  34554207566), lobo#13 (0.2.11, run 34598620069), lobo#15 (0.2.11, run
  34603180650, 6,273 calls over four hands, and run 34603229602 for
  the per-wait increment). (That number was written 2026-09-15 by wolf-lang#399
  — wolf-lang#302 item 2; item 1, whether a deadline-less park can cost
  nothing, is now answered for every wait above, `os_signal_wait`
  included.)
- `[conc.task.name]` Tasks and procs carry names (spawn-site default,
  user-overridable) surfaced in the structured dump — the dump's
  *contents* are implementation-specified; its *existence* is contract.
- `[conc.task.par]` `xs.par(f)` is defined by desugaring to `scope { …
  spawn … }` — it adds no semantics, only shape — and it is the whole
  parallel iterator family this edition (a parallel `filter` or `fold`
  is not ruled). `xs` is a `List[T]` read, never moved; `f` is a fn
  value of type `fn(T) -> U` or `fn(T) -> U ! E`; the value is
  `List[U]`, or `List[U] ! E` when `f` carries a row. It is a builtin
  method (`[type.comb.builtin]`). The desugar, with `n = xs.len`, `k`
  the chunk count of `[conc.task.par.chunk]`, and chunk `c` the index
  range `lo(c)..hi(c)`:

  ```text
  var out = <n slots of U>
  scope par {
      for c in 0..k {
          par.spawn(fn() {
              for i in lo(c)..hi(c) { out[i] = f(xs[i])? }
          })
      }
  }
  out
  ```

  The two things this text does that a program cannot spell — every
  task reads the one `xs`, and every task writes `out` — are what the
  desugar is licensed to do: the reads share a read claim held for the
  whole expression (`[mem.iter.excl]`), the writes go to pairwise
  disjoint slots, and no slot is read before the scope joins, so no
  execution of the desugar has a data race (`[conc.mm.drf]`).
  (Completed 2026-09-15 by wolf-lang#409, wolf-lang#390 option 1. The clause was
  one sentence from v0 to this date; neither machine implemented it,
  and E1101's note stopped recommending it at 0.2.13 because nothing
  did.)
- `[conc.task.par.order]` **Results are in input order, whatever the
  schedule.** `out[i]` is `f(xs[i])` for every `i`, so `xs.par(f)`
  and `xs.map(f)` are the same `List` for every total `f` that
  performs no recorded event (`[conc.task.par.det]`) — the schedule decides when
  each slot is filled and never which. Cost: none beyond the desugar;
  order is a property of the slots, not a sort.
- `[conc.task.par.fail]` **Failure is `[conc.task.fail]`'s.** A chunk
  stops at its own first failure — an error value `f` raises, or a
  fault — and that failure cancels the sibling chunks
  (`[conc.cancel]`: each observes it at its next blocking point, or
  runs to its end) and re-raises at the `par`, after the join. Of
  several failures the first in schedule order surfaces and the rest
  attach as context. The partially filled `out` is never observable: a
  failed `par` has no value. So which later elements `f` ran on before
  the cancellation reached them is schedule-dependent, and is
  observable only through what `f` did besides return — a send, a
  `sync` write, output — each of which is a recorded event already. A
  fault in a root-domain `par` is process death, as the same fault in a
  serial loop is (`[conc.proc.root]`). Cost: nothing on the success
  path; a failure costs the cancellation `[conc.cancel]` already
  prices.
- `[conc.task.par.capture]` **`f` is checked as a spawned closure's
  body** (`[conc.task.spawn]`): `Copy` captures copy, `imm` and
  `sync` captures share, a captured `List` or other value is read
  through the shared loan every spawned closure's captures take, and a
  write to captured enclosing state is **E1101**, reported at the
  write with the `par` as the spawn site. A named function or a
  capture-free closure captures nothing. A region value captured by
  `f` is refused, because one value cannot move into `k` tasks. The
  check is spawn's, applied once to `f` and valid for every chunk,
  because nothing spawn accepts for one task depends on how many tasks
  run the same body. Cost: none at run time — it is a refusal.
- `[conc.task.par.chunk]` **Chunking is contiguous, bounded by the
  workers, and unobservable.** The runtime splits `0..n` into `k =
  min(n, W)` contiguous chunks whose lengths differ by at most one,
  in index order, where `W ≥ 1` is the number of workers the runtime
  schedules tasks onto (implementation-specified; the native tier's
  pool starts one per logical core). A task per element is not a
  conforming desugar: a spawn costs a record and a queue operation,
  most `f` cost less, and `k ≤ W` bounds the overhead by the machine
  rather than by the list. `n == 0` spawns nothing and answers `[]`;
  an implementation may run a single chunk (`k == 1`) on the calling
  task with no spawn at all. `k` is **unobservable except through
  `[conc.det]`'s recorded events**: results are in input order
  (`[conc.task.par.order]`), `f`'s captures cannot carry a write
  between chunks (`[conc.task.par.capture]`), and the only trace `k`
  leaves is the number of `spawn` events under the `par`'s scope — and
  the chunks' own events, if `f` performs any. No clause lets a
  program ask for `k`, and a program whose printed bytes change with
  `W` observes it through a `sync` object or a channel, each of which
  records.
- `[conc.task.par.det]` **Determinism.** Under record/replay
  (`[conc.det.modes]`) `k` is part of the stream — its `spawn` events —
  so a replay reproduces the same chunks; the schedule explorer
  (`--schedules=N`) runs with a worker count fixed by its configuration
  and recorded with the seed, so one seed is one `k`, and enumerates the chunk tasks' interleavings as
  it enumerates any spawned task's. When `f` performs no recorded
  event (its captures are `Copy`, `imm` or fn values and it neither
  sends, acquires nor does I/O), every schedule and every `k` produce
  the identical `List` — the chunks' actions touch disjoint slots and
  so commute — and a DPOR reduction may identify them all
  (`[conc.det.dpor]`). The **checked** execution (`wolf conform-run
  --checked`) runs it with `W = 4` on every host, one schedule per
  seed (`[exec.checked.sched]`), each worker in a region of its own
  (`[exec.checked.task]`). Cost: the recording costs the `spawn`
  events and nothing per element.
- `[conc.task.par.cost]` **The cost, stated.** One allocation of `n`
  slots in the ambient region of the `par` expression — exactly `map`'s
  (`[type.comb.set]`) — and no copy of `xs`. `k` task spawns, each
  `[conc.task.spawn]`'s price (a capture record in the scope's region
  and a pool enqueue), and one join. Per element, nothing beyond the
  call of `f`. A `copy` inside `f` is deep (`[mem.tier0.move.3]`): one
  allocation and a buffer copy for every `List` or `Map` it reaches,
  charged where the task allocates, so a `par` whose `f` copies a
  container pays that per element and not per list. What `f` allocates lands where a task's allocations land:
  tasks run with the process root as their ambient region. The
  native root arena gives each thread its own bump window and takes
  its lock only to refill one (once per 64 KiB, or for one large
  allocation), so an `f` that allocates on every call does not queue
  on the root; it still pays its allocations, and the memory each
  task leaves in the root lives as long as the process. Speedup is not promised: a list shorter than `W`,
  or an `f` cheaper than a spawn, can make `xs.par(f)` slower than
  `xs.map(f)`, and both are conforming.
- `[conc.task.root]` The process runs under a root supervisor scope of
  process lifetime; `spawn proc` targets it (or a nested supervisor).
  Daemon-shaped work is therefore named, supervised, and enumerable —
  never detached.
- `[conc.task.helper]` **A panic in one of the runtime's own threads
  ends the program.** The runtime starts threads for itself: one that
  receives signals (`wolf-signal`), one that waits for sockets
  (`wolf-reactor`), one for each name lookup (`wolf-resolve`), on macOS
  one for an open that may wait for a FIFO's other end (`wolf-open`),
  and those that tasks run on (`wolf-worker`), while they do the
  runtime's work and not a task's. The checked machine starts one for
  each name lookup and one for each dial (`wolf-checked-resolve`,
  `wolf-checked-dial`). Only a fault of the runtime itself can panic
  there. When one does, standard error gets one line, `wolf-rt: the
  runtime's own thread <name> panicked, so the program ends: <why>
  (<file>:<line>)`, and the process ends by `SIGABRT` (134 to a shell),
  whatever the program made of that signal. On windows it ends as abort
  does there. The line is at most 512 bytes and is written whole and
  once, also when several threads panic together. What the program has
  handed to the host stays done; a compiled program's `print` is.
  Nothing is flushed: text that the program, or a C library it links,
  keeps in a buffer of its own is lost, and on the checked machine what
  the program printed, which that machine keeps until the end. No
  `defer` runs, and a standard error that takes nothing holds the end up
  for two seconds at most. The rule is the same on every tier, with
  every linker, in a static program and a dynamic one. A panic in a
  task's body is still that task's exit reason, and one in a proc's exit
  sequence ends the process in this same way, with the line `wolf-proc:
  exit sequence panicked: <why> (<file>:<line>)`. Before this rule the
  thread alone ended and the program lived on without it: a lookup
  answered `io`, and signals or sockets were waited for in vain.
- `[conc.task.fail.owner]` `[conc.task.fail]`'s cancellation reaches
  the scope **owner** too: when a child fails, an owner blocked at a
  `[conc.cancel.points]` blocking point it entered inside the scope's
  extent is cancelled exactly like a sibling — the scope is the
  cancellation unit, owner included (the Trio posture, adopted
  2026-08-10 after `79ceec6`'s machine deadlocked `procs.lu`'s second
  scope without it — finding S-4). The failure still re-raises at the
  scope exit, after the join (`[conc.task.join]`).

## §3 Procs, channels, select, cancellation `[conc.proc]`

### Procs `[conc.proc.model]`

- `[conc.proc.1]` A proc is a failure domain owning its regions. At v1
  procs are in-process (03 Q1); every clause here is worded so an
  OS-process backend also satisfies it — nothing may assume shared
  address-space visibility into a proc beyond its channels. "Owning
  its regions" includes the **ambient** one the proc's body allocates
  into: `[mem.region.proc]` (wolf-lang#373, wolf-lang#355) reads that here, so
  a value built inside a proc and sent out of it is E1010, not a
  payload — the shape below rules the send, and that clause rules
  where the bytes live.
- `[conc.proc.2]` `w.link()` couples fates symmetrically: either side's
  abnormal exit kills the other. `w.monitor()` delivers the exit reason
  asynchronously to the monitor's channel.
- `[conc.proc.exit]` Exit reasons, closed set: `normal(value)`,
  `error(value)` (an error value crossed the proc boundary),
  `killed` (supervisor/link), `cancelled` (structured cancellation
  reached the proc), `fault(kind)` (a trap fired on a task inside the
  proc and was contained at the boundary — `kind` is one name from
  `[conf.trap.set]`'s closed vocabulary, so containment adds **no**
  new trap kind). Physical stack exhaustion is the exception:
  `[conf.trap.stack]` ends the process without entering containment,
  even on a task inside a proc. Reasons are values — never unwinding.
  (Amended 2026-09-01, wolf-lang#204 — the ruled fourth shape: the trap
  fires at its site, the proc is the failure domain that absorbs it.)
  The fault mapping: a contained trap runs the killed-proc sequence
  (`[conc.proc.kill]` — no further user code, regions bulk-free
  BEFORE delivery), `fault` is abnormal for links (`[conc.proc.2]`:
  a faulted partner is a dead partner), and the join observes the
  class as `is_fault()` — with `is_alloc_contract()` naming the one
  kind the region-cap contract pins (`[mem.region.cap.3]`,
  wolf-lang#187: the budget breach lobo's per-request 503 matches
  on). In the root domain a trap remains process death
  (`[conc.proc.root]`, `[conf.trap.exit]`). **What containment costs,
  stated.** On native and release the trapped task's thread is parked
  for the life of the process, because its frames can be neither
  unwound nor resumed (`[abi.native.nounwind]`). Each contained trap
  holds one OS thread and the stack pages it touched (measured: about
  14.5 kB on linux x86-64 and about 53 kB on macOS arm64), and the
  process ends when the host refuses another thread. The checked
  machine and the reference interpreter keep no thread for a trap.
  (Stated for wolf-lang#670: the runtime is to return the thread once
  every task of the proc has finished, and until it does, this is
  what each contained trap costs.)
- `[conc.proc.join]` `p.join()` blocks the calling task until `p`
  exits and yields its result: `T ! {error, killed, cancelled, fault}`,
  where the ok half is `[conc.proc.exit]`'s `normal(value)` read as a
  VALUE and each row tag is one abnormal class read as a tag. This is
  the proc's talk-back channel: before it, a proc could report only
  its exit class and its stdout. **A join returns only once `p` has
  exited.** The join is a blocking point, and cancellation of the
  JOINING task reaches it there (`[conc.cancel.points]`), but the join
  forwards it instead of surfacing it: the join delivers `p.cancel()`
  (`[conc.proc.cancel]`) and keeps waiting, then answers the reason
  `p` exits with — `cancelled`, or `normal(value)` when `p` completes
  despite the cancellation. The joining task stays cancelled, and its
  next blocking point surfaces the cancellation as usual. So a join
  that has returned always means `p` has exited, which
  `[conc.proc.arg]`'s obligation counts on: a join its own task's
  cancellation cut short would let the frame free bytes `p` still
  reads. A kill of the joining task is `[conc.proc.kill]`'s case. The
  join is not a second delivery of the exit reason, but the same one
  `w.monitor()` carries, read synchronously — a join after the proc
  has already exited answers immediately and never blocks. **The cost,
  stated.** Nothing when no cancellation arrives. A cancelled joiner
  waits for `p`'s cancellation to finish instead of leaving at once,
  and `p` receives one cancellation it would not otherwise have.
  (Amended for wolf-lang#732: the join used to return on its own
  task's cancellation with `p` still running, so a frame that joined
  on every path could still return, and its caller free, the bytes `p`
  was reading; native and release printed reused bytes in every run.)
  The row is payload-free at v1: an `error(tag)`'s tag rides the
  monitor channel, and a caller that needs it reads the reason there.
  (Added 2026-09-18, wolf-lang#430 — BACKLOG B21's ruling on wolf-lang#110: a
  typed result the supervisor collects at the join, NOT a channel
  handle as a proc parameter.)
  **What answering late costs.** Because a `Proc[T]` is a copyable id
  with no lifetime, the runtime cannot know that an id will not be
  asked about again, so it keeps every finished proc's reason for the
  life of the process: one word for a proc whose result differs from
  its neighbours', and almost nothing for procs that end alike (a
  block of 512 shares one word). A program that spawns without bound
  procs that each return their own value grows by 8 bytes a proc.
  (Stated for wolf-lang#671. Tying a reason's life to the region the
  proc was spawned in would remove the cost, and is a separate
  question, because it changes which programs are legal.)
  **What a proc can return, stated.** At v1 the completion value `T`
  is an integer type or `()`, carried in that one word. wolf answers
  any other `T` as unsupported (`[conf.exit.refused]`): a refusal, not
  a rejection. A proc with bytes to hand back sends them on a
  `channel[byte]` before it exits, and the spawner reads them after the
  join (`corpus/conc/chan_bytes_after_join.lu`). A proc with storage to
  hand back moves a closed region on `channel[region]`
  (`[conc.chan.move]`). The receiver owns the region and its charge,
  but has no way to find a list inside it (`[mem.region.root]`,
  `corpus/conc/chan_region_after_join.lu`). (Stated for wolf-lang#1480.)
- `[conc.proc.arg]` A `spawn proc` argument crosses into a domain
  that outlives the spawner, so it is **moved** — with one exception:
  FROZEN data is **shared, not moved**. `[mem.region.freeze.1]` makes
  frozen data immutable forever and shareable across threads and
  `[conc.chan.imm]` crosses `imm` by reference with no move, so
  neither reason to move an argument — a later write by the spawner,
  a free before the proc reads — can arise. One frozen snapshot may
  therefore be handed to any number of procs. (Added 2026-09-18,
  wolf-lang#430, wolf-lang#312: the mem tier moved it, so the same two calls
  compiled as plain calls and refused as spawns.)
  (Extended 2026-10-11 by wolf-lang#697 for wolf-lang#678, the spawn twin of
  wolf-lang#665; ruled A (#66), 2026-10-11. **A `spawn proc` argument outlives the
  spawning frame.** "Moved" does not move a `str`: it is `Copy`, the
  proc receives its view, and the bytes stay where they were built. So
  `region pass { let s = "built {n}"; spawn proc child(s) }` was
  accepted, the block closed while `child` ran, and native and release
  printed the chunk the next region reused. An argument that can name
  bytes a region owns — a `str`, or a list, map, struct, tuple or enum
  reaching one — is now demanded as a sent payload is
  (`[conc.chan.payload]`): E1010 at the argument when its bytes live
  in a frame-local region (a region block, a region value made in this
  frame, the spawning proc's own region). A literal, a scalar, frozen
  data and a parameter of the spawning function pass. **The cost,
  stated.** Nothing at run time. Refused though sound: a proc joined
  inside the block that built its argument
  (`region pass { let s = "…"; let w = spawn proc child(s); w.join() }`)
  — no join is tracked; the repair is the shape that is accepted, a
  function handed the bytes as parameters that spawns and joins before
  it returns. **Not covered, and it needs a different rule:** that same
  function when it does NOT join. A parameter's bytes outlive the
  frame, so `fn helper(s: str) { spawn proc child(s) }` is legal in
  `helper`, and nothing at `region pass { helper(s) }` says a callee
  may spawn with what it is handed — every callee may, so a signature
  rule would refuse every call that passes region bytes. What decides
  it is whether the proc is joined before the frame returns: a
  must-join check over the proc handle on every path (wolf-lang#727 adds it,
  below; a killed proc is not yet a finished one, wolf-lang#683, so the
  join and not the kill is the fact to track). Measured before it
  landed: the same census as `[conc.chan.payload]`'s, zero rows moved;
  lobo's two spawns that pass request-lived strings
  (`budget.run_small`, `budget.run_stream`) pass them as parameters and
  join, and compile unchanged. Witnesses: the gate
  `chan_sent_arg_lanes`'s spawn rows and
  `corpus/conc/chan_sent_arg_spawn.lu`.)
  (Extended 2026-10-12 by wolf-lang#727 for wolf-lang#678's helper half; ruled
  A (#71), 2026-10-12. **A function that may leave a proc running with its caller's
  bytes is held to the frame rule at every call.** A `spawn proc`
  whose arguments can name a parameter's bytes, or bytes in the
  function's caller's current region (`[mem.region.create.3]`), raises
  an obligation the frame meets on every path out of it: `p.join()`
  returns, an exit is received from `p.monitor()` (a `select` arm or a
  receive on that channel — `[conc.proc.kill]` delivers the reason
  after the proc's regions are freed), or `p` is handed to a function
  that meets it on every path of its own. A kill meets nothing
  (wolf-lang#683). "Every path" is a forward dataflow over the memory
  checker's control-flow graph: `return`, `?`, `defer` and loop edges
  included. **A path that ends in a trap meets nothing, and the
  dataflow does not ask it to:** a trap can end almost any path, so
  what keeps the proc from outliving the bytes on that path is the
  runtime, not the frame. In the root domain the trap ends the process
  and every proc in it (`[conc.proc.root]`); a trap contained at a
  proc boundary runs the killed-proc sequence, whose step (2) stops
  every proc the dying domain still owes before its regions free
  (`[conc.proc.kill]`). A kill of the spawning proc is the same case.
  A cancellation that reaches a `select` with no timeout arm leaves it
  as `?` would leave a receive (`[conc.select.ready]`), so that edge
  is a path out of the frame like any `?`. An `int` or `bool` local
  assigned a literal is carried across an `if` on it, so lobo's
  `cls = 4` on a `select`'s timeout arm followed by
  `if cls == 4 { end_body(w) }` is read path by path. A proc whose
  handle is rebound, stored, returned
  or spawned again while the first is open is never met. A function
  that misses an obligation **leaves a proc running** with those
  parameters (or its caller's region): a per-callee summary, the least
  fixpoint over the package's calls and spawns (a spawned proc that
  leaves a grandchild running makes its spawner answer for it; a call
  through a trait bound answers for every impl of the method). At a
  call of such a function the argument flowing into such a parameter —
  or, for the caller's region, the call's own current region — must
  outlive the calling frame: E1010 at the argument (at the call) when
  its bytes live in a region block, a region value made in the frame
  or the spawning proc's own region; when they are a parameter's or
  the caller region's, the calling function leaves the proc running in
  turn. A literal, a scalar, frozen and `shared` data pass anywhere.
  What no summary names is refused where it is made: a closure (or a
  nested fn) that may return while a proc it spawned still runs with a
  value that can name bytes and is not a literal (E1010 at the spawn
  argument), and a function that leaves a proc running taken as a fn
  value (E1010 at the name — a call through the value cannot be asked).
  **The cost, stated.** Nothing at run time; the summary is computed
  once per package. Sound programs refused: a closure spawning with a
  value nothing outlives-checks; a join through a value whose literal
  the dataflow does not carry (a `match` on it, a value computed rather
  than assigned); a handle joined from a list or a struct field; and,
  still, wolf-lang#697's proc joined inside the block that built its argument.
  Measured: the downstream census at the memory check (wolf-std,
  boreutils, lobo, pelt, pax, muzzle, the book, lobo's staged tests,
  1,383 records) moved zero rows; lobo compiles unchanged — its
  `run_small`/`run_stream` meet the obligation on every feasible path
  and `acme.daemon_start`, never joined, is handed bytes in `main`'s
  chain of caller regions — and with `end_body(w)` replaced by
  `w.kill()` it is refused at its three region blocks in `main.lu`.
  Witnesses: the gate `proc_must_join_lanes` and
  `wolf_mem::procjoin`.)
- `[conc.proc.kill]` **Killed-proc sequence, in order** (the decided
  rule): (1) the proc's task tree is cancelled *without running any
  further user code* — pending `defer`/`errdefer` in the killed proc
  **do not run**; (2) external frames are waited out or fenced (§4),
  **and every proc the dying proc still owes is killed and its own
  killed-proc sequence runs to its end**: a proc it owes is one a task
  of the dying proc spawned under `[conc.proc.arg]`'s obligation and has
  not yet met (not joined, its exit not received); (3) the proc's
  regions bulk-free; (4) exit reasons deliver. So no proc reads a region
  after the domain that owns the region has died: an owed proc has
  stopped before step (3) frees the bytes it was handed. An owed proc
  killed in step (2) exits `killed`, as any killed proc does, and the
  procs it owes in turn go first. **The cost, stated.** A spawn that
  raises the obligation records its proc on the spawning proc, and
  meeting the obligation removes the record: one entry per such spawn
  and nothing for a spawn that raises none. A kill, or a trap contained
  at the boundary, waits for its owed procs' teardown before its own
  regions free and its reason is delivered, bounded as step (2)'s
  fencing bounds any teardown. Consequence, stated normatively:
  resources shared *across* proc boundaries must be owned by
  channels/supervisors (release-on-exit messages), never by defers
  inside the proc. Contrast `[conc.cancel.defer]`. (Amended for
  wolf-lang#730: before step (2) waited out owed procs, a trap contained
  between a spawn and its join, or a kill of a proc waiting in that
  join, freed the region whose bytes the spawned proc was still reading,
  and native and release printed the bytes the next allocation left
  there. Witnesses: the gate `proc_must_join_lanes`'s trap and kill
  rows, each run on all four machines.) **Where a task goes no further**
  in a compiled program (wolf-lang#1641): in a wait that a kill ends;
  else at the return of its next call that waits, prints, or opens,
  reads, writes or syncs a file. This holds for a proc's body, for a
  task and for each part of an `xs.par(f)`, one inside another too. A
  task that computes and makes no such call runs until it does.
  While C runs the program back, the task goes on until its call into C has
  returned (`[conc.cancel.c]`), so a callback that never ends keeps the kill
  waiting for as long.
- `[conc.proc.cancel]` `w.cancel()` delivers **structured
  cancellation** to a proc: its task tree is cancelled cooperatively
  at `[conc.cancel.points]` blocking points, and its defers run
  (`[conc.cancel.defer]` — contrast `[conc.proc.kill]`, which skips
  them). A proc that exits because this cancellation reached it exits
  with reason `cancelled`; one that completes its value despite it
  keeps `normal(value)`. (Appended 2026-08-10: `79ceec6` found
  `[conc.proc.exit]`'s `cancelled` label unreachable from the pinned
  surface — finding S-6; this clause is the delivery mechanism.)
- `[conc.proc.link.pair]` `a.link(b)` couples two procs symmetrically
  — the two-proc spelling `79ceec6` found missing (finding S-7);
  `w.link()` is `w.link(<the calling task's proc>)`. Linking is
  idempotent per pair; delivery is `[conc.proc.2]`'s.
- `[conc.proc.root]` The **root supervisor's domain is the process**:
  `main`'s task tree runs in it, and `w.link()` called from `main`
  couples `w` to it. The root domain's abnormal death — a linked
  partner's abnormal exit, or a fault escaping `main` — runs the
  killed-proc sequence (`[conc.proc.kill]`) for every live proc and
  terminates the process with a nonzero, implementation-specified
  status (`[conf.trap.exit]` discipline: conforming tools compare the
  outcome class, never the number). A corpus witness spells that
  class `run(exit=nonzero)` (`[conf.directive.check]`; witness
  `conc/proc_link_root_death.lu`, where wolf's native tier exits 121
  and lupin 0.1.36 exits 1). (Appended 2026-08-10, finding S-7's
  second half: the machine reported the root kill `unsupported`; it is
  now specified. The spelling sentence, 2026-09-15, wolf-lang#399 —
  wolf-lang#371.)

### Channels `[conc.chan]`

- `[conc.chan.type]` `channel[T](n)` requires T sendable: `Copy`, `imm`,
  a region value (moved on send), or a `sync` type. Anything else is a
  compile error (E1102) pointing at the three task-boundary verbs.
  In a generic body the payload may name a type parameter. The body is
  checked once, as `[type.map.key]` checks a key, and asks nothing
  there: the call that picks a type the payload may not carry is E1102
  at that call, however many generic calls, methods or trait defaults
  lie between it and the constructor. For a trait object the cast picks
  the type. A function that only takes a `channel[T]` asks nothing of
  `T`. (wolf-lang#1512. Cost stated: nothing at run time; the
  signature does not show the requirement, as it does not for a key.)
- `[conc.chan.payload]` **A payload is any value the type system can
  move, and the channel owns it in flight.** `[conc.chan.type]`'s four
  kinds are payloads; so is a struct, an enum or a tuple whose every
  field is a payload other than a region value — a region crosses on
  its own (`[conc.chan.move]`), never inside another value, because a
  copied handle would be two owners. A `send` copies the payload into
  the channel (the `[conc.chan.imm]` reading: `Copy` and by-value data
  copy at the send, and the sender's binding is untouched); the
  channel owns that copy while it is buffered or parked with a blocked
  sender; `recv` — a `for` over the channel, a `select` arm — hands it
  to the receiver, who owns it from then on. A payload leaves the
  sending frame, so it must outlive it exactly as a returned value
  must: a payload built in a frame-local region is E1010 at the send
  (witness `corpus/conc/chan_payload_escape.lu`) — and a proc's own
  ambient region is frame-local to the proc (`[mem.region.proc]`,
  witness `corpus/conc/chan_payload_escape_proc.lu`). A `str` payload is
  its view: the bytes stay where they were built and cross by
  reference (`[conc.chan.imm]`). The cost, stated: a payload of
  one machine word or less (an `int`, a `bool`, a `char`, any integer
  width) crosses in the word; anything wider — a `str`, a struct, a
  tuple, a float, a handle — crosses in a heap box the sender fills
  and the receiver empties, one allocation and two copies per message.
  A send that fails (`closed`, `cancelled`) frees its box before it
  answers, and a channel freed while boxes are still in it frees them
  with itself. (Ruled 2026-09-10, wolf-lang#315 — wolf-lang#268's largest
  family: the native tier carried one word since `dae8ea0` and E1102 refused
  every aggregate, which held chapter 12 §12.1's `channel[Doc]` on one
  machine. Witness `corpus/conc/chan_struct_payload.lu`.)
  (Extended 2026-10-11 by wolf-lang#697 for wolf-lang#665; ruled A (#66), 2026-10-11. **What
  a call can send, it is taken to send.** The frame rule above was
  demanded at the builtin `send` alone, and a callee handed the channel
  sends too. `fn fwd(ch: channel[str], s: str) { ch.send(s) }` is legal
  in `fwd`, where `s` is a parameter and its bytes outlive `fwd`'s
  frame; so `region pass { let s = "built {n}"; fwd(ch, s) }` was
  accepted while `ch.send(s)` in its place was E1010. Native and
  release handed the receiver the chunk the next region reused, the
  checked machine stale bytes, and lupin traps `region-fault` wherever
  it reads the payload outside an interpolation. The rule, read off the
  call's SIGNATURE and never the callee's body, as
  `[mem.region.escape]`'s kept-argument rule is (a fn in another
  package, a generic and a trait method answer alike): at a call whose
  callee is **handed a channel that can carry bytes** — an argument or
  the receiver whose type reaches a `channel[T]` with `T` a `str` or a
  struct, tuple or enum reaching one, through any field, container,
  `Mutex` or channel of channels; a type parameter and a trait object
  count, because a bounded `S` may be a struct holding the channel —
  (a) **every argument that can name bytes a region owns is demanded
  to outlive the frame, as a sent payload is**: E1010 at the argument
  when its bytes live in a frame-local region (a region block, a region
  value made in this frame, a proc's own region, `[mem.region.proc]`);
  and (b) **so is the call's own site**: a callee allocates in its
  caller's current region (`[mem.region.create.3]`) and may send what
  it builds there, so a call that hands such a channel from inside a
  frame-local region is E1010 at the call even when no argument carries
  bytes — `region pass { emit(ch, n) }`, with `emit` sending
  `"built {n}"`, read freed bytes the same way. A `spawn proc`
  argument is demanded the same way whether or not a channel is handed
  over (`[conc.proc.arg]`); (b) does not apply there, a proc allocating
  in its own region. And (c) **what a callee builds in a region it was
  passed and sends lives in the caller's argument**
  (`[mem.region.escape]`): E1010 at the argument when that region is
  frame-local, whatever region is current at the call, and at a `spawn
  proc` always, because the region ends with the proc. This one reads the
  callee's body, so a callee that sends nothing it built there is
  unaffected; a callee the checker cannot see, a fn value or a trait's
  method, is taken to send it when it is handed such a channel. (Added
  2026-12-25 for wolf-lang#1511: (b) looks at the current region alone, so
  `in keep { emit(a, ch) }` with `keep` a parameter was accepted, and
  native and release printed freed storage. Witnesses
  `crates/wolf_driver/tests/fixtures/region_value/sent_out_named`,
  `sent_out_value` and `sent_out_trait`.) A channel is NOT a `mut` argument that
  shares bytes: a handle is a word that copies to any binding and
  crosses channels itself, and a channel is never freed with a region,
  so no binding's lifetime bounds its receiver's — the frame is the
  only bound there is, the one this clause already used. **A closure
  that captured such a channel** sends what it is called with and
  builds its payload wherever it is called, and its type says nothing
  of the capture. So the fact rides the value — a binding, a copy of
  it, an aggregate built around it: calling it is a call under (a) and
  (b); handing it to a callee, returning it, sending it or storing it
  in module state is E1010 there, where the capture is still known
  (`fn each(f: fn(str)) { region r { let t = "…"; f(t) } }` cannot be
  asked to refuse). A `scope`'s `spawn` is not a handing-over: the
  task's body is checked in the frame that wrote it. Untouched: a
  `channel[int]` and every payload of scalars, in any region; a call
  made where the bytes outlive the frame; a direct `send` of a received
  value. The diagnostic is E1010 at the argument (or the call), naming
  the callee, the argument and the channel; for a `str` argument under
  `in r { }` with `r` a region the function was handed, it offers
  `"{s}"`, which builds the bytes in `r`. **The cost, stated.** Nothing
  at run time on any tier — a refusal; no accepted program's code
  changes. What is refused that would have run correctly: a callee
  that only READS the argument beside a channel it sends something
  else on; any helper handed such a channel from inside a region block
  or a proc entry, even one that sends a literal, a parameter or a
  received value (so `[mem.region.proc]`'s parameter form sends from
  the proc entry itself); a channel made, used and drained inside one
  region block through a helper (the direct send there was E1010
  already); a closure that captured such a channel, handed to a callee
  that would have called it with long-lived bytes. A summary of what
  each callee sends would make (a) and (b) exact for a direct call
  inside one package, and is the debt, as for the kept-argument rule.
  Measured before it landed, the compiler before against after at the
  memory check (`conform-run --phase=mem`): every `.lu` file of
  wolf-std, boreutils, lobo, pelt, pax, muzzle and the book
  (1,165 files, 991 records reaching the check, lobo at `bea04ee`) and
  lobo's 122 staged tests — **zero rows moved**; downstream every channel but three is a
  `channel[int]`, and lobo has none outside two replay tests. The first
  cut moved six, all in the book and all sound: its walk of a recursive
  struct (`Node { kids: List[Node] }`) gave up at a depth bound and
  answered "may hold a channel"; a recursive type met again inside
  itself now adds nothing. **The alternative weighed, and owed a
  ruling:** a `send` that copies the payload's `str` bytes into the
  channel's box, and a receive that copies them into the receiver's
  current region, would make every shape here sound at run time and
  let this clause's E1010 go. Measured ceiling on linux x86-64,
  release, 2,000,000 round trips of a 29-byte `str` on a buffered
  channel: 33 ns a round trip as it is, 77 ns with two copies and a
  region per turn — about 40 ns a message, the bytes twice, and an
  allocation per message in the receiver's region. It changes this
  clause ("a `str` payload is its view") and parts from lupin, which
  keeps the bytes in the sender's region. lupin
  runs the shapes whose receive is read inside an interpolation to
  `exit(0)` on stale bytes (wolffe-lang/wolf-interp#232) and traps the
  rest. Witnesses `corpus/conc/chan_sent_arg_*.lu` and the legal
  companions `chan_sent_arg_legal.lu` and
  `chan_sent_arg_legal_tasks.lu`.)
- `[conc.chan.buf]` Capacity `n ≥ 1` buffers; `n = 0` is rendezvous.
  Sends on a full channel and receives on an empty one block (they are
  cancellation points and recorded events).
- `[conc.chan.default]` `channel[T]()` — no capacity argument — is the
  rendezvous channel: the default is `n = 0` (`[conc.chan.buf]`), by
  specification and not by omission. `channel[T]()` and
  `channel[T](0)` are the same channel: a send blocks until a receiver
  meets it. **The cost, stated:** a rendezvous channel reserves no
  buffer — its record is the channel's lock and its two waiter queues —
  and every send is one handoff through that lock, parking the sender
  until a receiver arrives; a capacity is spelled when a program wants
  the other trade. Witness: `conc/chan_default_rendezvous.lu`, whose
  receiver announces itself before it receives, so its line precedes
  the sender's on both machines, and `channel[int](1)` reverses the
  two. (Ruled 2026-09-11, BACKLOG B24 — wolf-lang#155's ch12 row: the
  default is specified as rendezvous; written by wolf-lang#399. Appended
  2026-08-11 as a draft from a ledger's spec-gap row: the
  reference machine defaulted to rendezvous with no clause behind it;
  this clause adopts that behavior as normative rather than repairing
  it. Rationale: rendezvous is the synchronization-first default —
  every send meets its receive, so the `[conc.mm.hb.chan]` edge pairs
  the parties directly and no message waits in a buffer nobody chose;
  a capacity is a throughput decision, and decisions are spelled.
  Go's precedent, deliberately shared: `make(chan T)` is unbuffered.)
- `[conc.chan.close]` `close` makes further sends return an error value
  (never UB, never a fault); buffered items drain; receives on a
  drained-closed channel return the closed error. Iterating a channel
  (`for v in ch`) ends at drained-close. The closed error is the
  payload-free row tag **`closed`**, and the cancellation that surfaces
  as an error value at a channel's blocking points
  (`[conc.cancel.points]`) is **`cancelled`**: lowercase, the house
  pact `[mem.str.parse]` restated — a payload-free mark is a lowercase
  word, CapCase names a payload's type (W0603). `recv`'s row is
  `T ! {closed, cancelled}`, and `send`'s is `() ! {closed, cancelled}`
  — the same two tags, since a send blocked on a full buffer is a
  blocking point too (`[conc.chan.buf]`, `[conc.cancel.points]`). A
  send whose value nobody reads — a loop body, an else-less `if` — is
  `[type.unit.discard]`'s warned discard, never a mismatch; `?` hands
  the failure to the enclosing row, a task's to its scope
  (`[type.unit.consume]`). (Typed 2026-09-10, wolf-lang#275, wolf-lang#288: the
  compiler had `send` as `()` for two releases after this clause said
  otherwise, and the fix waited on `[type.unit]` being written;
  `corpus/conc/chan_send_closed_row.lu` witnesses the send side, the
  file below the receive side.) (Spelled 2026-09-09, wolf-lang#273: the
  clause named the value and not its tag, the compiler's row said
  `closed` and the interpreter minted `Closed`; since `{err}` renders a
  caught row by its tag's name (`[type.interp.row]`) the spelling is
  observable, so it is one. The interpreter and the book's chapter 12
  follow in the same wave; `corpus/conc/chan_closed_row.lu` witnesses
  the receive side.)
- `[conc.chan.mailbox]` Procs communicate exclusively via typed channels
  + `select` (03 Q3): there is no selective receive; a proc's message
  handlers are atomic and non-blocking (a handler that must block
  spawns/awaits inside its own task tree instead).
- `[conc.chan.move]` Sending a region value **is its affine move**
  (`[mem.region.freeze.2]`): the send transfers the whole owned
  subtree to the receiver and publishes every prior write into it
  (`[conc.mm.hb.move]`). The transferred subtree must be **closed**
  (`[mem.region.freeze.3]`: sending an open region is a compile
  error, E1005; dynamically `region-fault`) and **disconnected** — at
  the send, no path from the sender's still-reachable graph leads
  into the transferred region other than the moved value itself.
  Static checkers get this from the forest invariant plus affine
  moves; dynamic machines re-check it at the send. (Appended
  2026-08-10, finding S-2 — the clause the sprint contract named.)
- `[conc.chan.staleuse]` After a moving send, the donor's binding is
  moved-from: any later use through it is `[mem.tier0.move.2]` —
  compile error E1001, dynamically `trap(use-after-move)`. The
  staleness is the *sender's* fault, reported at the use site, never
  the receiver's. (Appended 2026-08-10, finding S-2: the
  sender-stale-use fault the machine implements now has its clause.)
- `[conc.chan.imm]` `imm` data sends **by reference**: no move, no
  copy, and the sender's access survives the send
  (`[mem.region.edge.imm]`, `[conc.mm.hb.freeze]`). `Copy` values
  copy at the send. Only region values change hands on a send.

### Select `[conc.select]`

- `[conc.select.ready]` `select` evaluates readiness of its arms;
  exactly one ready arm's body runs. With no ready arm, `select`
  blocks (cancellation point). **A cancellation that reaches a blocked
  `select`** ends the wait without running a channel arm. If the
  select has a `timeout(…)` arm, that arm runs, as though its deadline
  had come: a cancellation is the earliest deadline. The task stays
  cancelled, so its next blocking point surfaces the cancellation
  again. A select without a timeout arm has no arm for it. There the
  cancellation leaves the select as the `cancelled` error value of the
  enclosing function, exactly as `?` would propagate it from a
  receive, so the function's row must admit `cancelled`. A select that
  can block, has no timeout arm and sits in a function whose row
  cannot carry `cancelled` is refused at the `select` with the code
  `?` reports there: **E0604** when the function has no row, **E0602**
  when its declared row lacks `cancelled` (an inferred row gains it).
  A `select` whose arms include one that is always ready (a
  drained-closed receive, `[conc.select.closed]`) cannot block and is
  unaffected. **The cost, stated.** Nothing when no cancellation
  arrives. A refusal at compile time for the one shape that had no
  answer. (Added for wolf-lang#1143: the compiled tiers trapped
  `assert` inside the select, and the checked machine and the
  reference interpreter returned early from a function typed `int`
  with the row in its result.)
- `[conc.select.fair]` Among simultaneously-ready arms the choice is
  **pseudo-random, seeded by the scheduler** — a recorded decision
  (`[conc.det.events]`), never wall-clock incidental. This wording is
  load-bearing: replay reproduces the same choices from the seed.
- `[conc.select.timeout]` `timeout(d)` arms become ready when the
  scheduler's clock (virtual under test, monotonic in production)
  reaches the deadline — timer fire is a recorded event.
- `[conc.select.io]` Completion-based I/O (X6) surfaces exclusively as
  select-able completion operations; no clause anywhere may assume
  readiness polling. An I/O completion's delivery is a recorded event.
- `[conc.select.closed]` A **drained-closed** channel makes its
  receive arm **ready** (`[conc.select.ready]`): the arm runs and
  receives the closed error value (`[conc.chan.close]`'s error, an
  ordinary error value). Go's posture, adopted 2026-08-10 from `79ceec6`'s
  machine (finding S-8): a `select` that blocked forever on a channel
  that can never deliver would contradict `[conc.chan.close]`'s
  never-a-fault discipline.

### `when` — whole-set acquisition `[conc.when]`

(Appended 2026-08-10. 03 Q6 decided `when` is a language construct;
the corpus exercised it with no clauses behind it — finding S-1.
`79ceec6`'s machine was the first executable evidence; these clauses adopt
its sound choices, per the approximation contract §10.5, and deviate
only where noted.)

- `[conc.when.order]` `when (a, b, …) { … }` acquires the **entire
  operand set** before the body runs, one object at a time in the
  **canonical order** — a single total order over all sync objects in
  the process (creation order; a recorded decision) — regardless of
  the order written at the site. `when (a, b)` and `when (b, a)`
  perform identical acquisitions. Each acquisition is an `acquire`
  event (`[conc.det.events]`), and `[conc.mm.hb.mutex]`'s edge counts
  per object.
- `[conc.when.nodeadlock]` **No lock-order deadlock, by
  construction:** every `when` acquires its whole set in the one
  canonical order, so a task blocked mid-set holds only objects
  earlier in that order than the one it awaits — no cycle of `when`
  acquisitions can form. This argument is exactly why
  `[conc.when.nonest]` forbids nesting: a nested `when` is
  incremental acquisition by another spelling.
- `[conc.when.body]` The body runs with **exclusive access** to every
  operand's payload. Operands named by simple paths rebind to their
  payloads inside the body (reads and writes go to the payload) and
  write back at release, in reverse canonical order; block exit is
  the release. Capturing or storing a payload path past the block is
  the same error surface as `[conc.task.spawn]`'s capture rule.
- `[conc.when.nonest]` A `when` lexically inside another `when` body
  is a **compile error (E1103)**. Reaching an acquisition of a sync
  object the task already holds *dynamically* (through a call) can
  never complete and is `trap(deadlock)` — `[conc.deadlock.self]`.
  (Deviation from the machine, with rationale: `79ceec6` trapped `assert`
  here only because no fitting kind existed; this amendment adds one,
  and `assert` was recorded as a stopgap, not a choice.)

### Deadlock `[conc.deadlock]`

(Appended 2026-08-10, findings S-3/S-4: a language whose concurrency
is schedulable and explorable needs a stable spelling for "this
schedule deadlocks"; `unsupported` was honest and insufficient.)

- `[conc.deadlock.def]` An execution state in which **every live task
  is blocked** at a `[conc.cancel.points]` blocking point, with no
  pending timer and no in-flight I/O completion, is a **deadlock** —
  a *defined outcome*, not UB and not silent nontermination: a
  deterministic scheduler can detect it exactly.
- `[conc.deadlock.trap]` A detected deadlock terminates the process
  with trap kind `deadlock` (added to `[conf.trap.set]` by this
  amendment — the deliberate spec/05 revision that clause's closure
  demands), reporting the blocked-task roster (names and blocking
  points; contents implementation-specified, existence contract,
  `[conc.task.name]`'s discipline). Detection is **required** in
  deterministic test modes (record/replay, the schedule explorer) and
  permitted elsewhere. `trap(deadlock)` is the verdict spelling
  the explorer reports per schedule. The checked tier (`[exec.checked]`) is
  one of the deterministic modes: its scheduler knows every task's
  state (`[exec.checked.sched]`), so when a task blocks and nothing
  else is ready and no timer is pending, every blocked task is woken
  with the verdict and the run answers `trap(deadlock)` at the
  blocking operation of the first one scheduled, the roster on
  stderr. With one task that is the block itself — a send on a full
  or rendezvous channel, a receive or a `for` on an empty open one —
  and it costs nothing to detect; with several it is one scan of the
  ready queue and the timers. A wait the host may still end — a
  socket, a signal — is not a blocking point of this definition and
  is never called a deadlock. The native tier is permitted not to
  detect it and, at 0.2.14, waits. (wolf-lang#394, wolf-lang#342: the checked
  tier served no channel method at all before; lupin 0.1.36 answers
  the same `trap(deadlock)` on the same four shapes. wolf-lang#657: the tier
  ran exactly one task until then and refused `spawn`, `scope`,
  `select` and `when` by name. Witnesses:
  `corpus/conc/chan_root_task.lu` for the operations that complete,
  `ubcheck`'s
  `a_blocking_channel_operation_on_the_only_task_is_deadlock` for the
  four that block, and the driver's `checked_tasks_lanes` for two
  tasks that wait on each other — none of which the corpus can carry,
  because the native tier would wait on them.)
- `[conc.deadlock.self]` Acquiring a sync object the acquiring task
  already holds can never complete: the same defined outcome,
  detected immediately — `trap(deadlock)`. (The lexical case is
  E1103, `[conc.when.nonest]`; this clause covers the through-a-call
  case no local check can see.)

### Cancellation `[conc.cancel]`

- `[conc.cancel.points]` Cancellation is cooperative, delivered at
  **runtime-owned blocking points**, closed set: channel send/receive,
  `select`, `Mutex`/`when` acquisition, I/O completion waits, timer
  waits, a proc join (which forwards the cancellation to the proc,
  `[conc.proc.join]`), and explicit `checkpoint()`. `--checked` builds
  additionally poll at function entry and loop back-edges; release
  builds do not (the kernel preempts for scheduling, not
  cancellation).
- `[conc.cancel.defer]` A **cancelled task** runs its own frames'
  `defer`/`errdefer` as its frames unwind-by-return (no unwinding
  mechanism — cancellation surfaces as an error value at blocking
  points, and ordinary returns do the rest). Side-by-side with
  `[conc.proc.kill]`: cancellation is polite (defers run); kill is
  structural (regions free, defers don't).
- `[conc.cancel.c]` C frames are never unwound and never interrupted: a
  task blocked in an FFI call is cancelled at its next safe point after
  return (§4). That holds for a kill too (wolf-lang#1641). A function that C
  calls back meanwhile runs to its end, with the tasks it starts, also in a
  killed proc: its blocking calls answer as cancelled ones. The task ends
  when the outermost call into C has returned, and nothing after that call
  runs. A program's own call of its `export fn` is no call into C.
  A signal handler that C installed and that calls an exported function is
  held in the same way, and so is inline assembly that calls one. Neither is
  a call into C, so the task ends at its next blocking point.

## §4 FFI safe points `[conc.ffi]`

- `[conc.ffi.points]` A safe point is any `[conc.cancel.points]`
  blocking point, plus (in `--checked` builds only) function entries and
  loop back-edges.
- `[conc.ffi.external]` Entering an `extern` C call moves the task to
  state *running-external*. The runtime may do nothing to a
  running-external task — no cancellation, no stack inspection, no
  migration — until the call returns or reaches a wolf-provided callback
  (which is a safe-point domain re-entry).
- `[conc.ffi.kill]` Proc kill with running-external members: region
  bulk-free (step 3 of `[conc.proc.kill]`) **waits out or fences**
  external frames — memory reachable by C per spec 02
  `[mem.boundary.ffi]` (handles / pinned `#[trusted]` regions) is not
  reclaimed while any external frame may hold it.

## §5 Determinism events `[conc.det]` (X12 — the unretrofittable contract)

Every scheduling-observable decision is a **recordable event** from a
closed taxonomy. This is semantics: the runtime's primitives are defined
as the things that emit these events.

- `[conc.det.events]` Event kinds, closed set (versioned as `sched-ev/0`):
  1. `spawn` (task created, parent scope, name)
  2. `steal` / `park` / `unpark` (scheduler placement)
  3. `chan` (send↔receive pairing, per channel, per k)
  4. `select` (chosen arm among the ready set — set recorded too)
  5. `acquire` (Mutex/`when` acquisition order per sync object)
  6. `timer` (fire order and virtual timestamps)
  7. `io` (completion delivery order)
  8. `procexit` (reason delivery order)
  9. `seed` (derivation for user-visible randomness — `std.random`
     draws from the schedule seed under test)
- `[conc.det.modes]` Conforming runtimes implement three modes:
  **record** (append events), **replay** (consume; any divergence is a
  hard fault naming the position and expected/actual event), **free**
  (neither). Test builds compile the hooks in; release builds may
  compile record/replay out but must keep primitive boundaries where the
  events *would* be (no fused fast paths that skip an event point).
- `[conc.det.flow]` All nondeterminism flows through runtime-owned
  primitives: stdlib concurrency paths may not call clocks, futexes, or
  OS randomness directly — s32–`9c337ba`'s enforcement hook, checked by
  review + the schedule explorer (an event the explorer cannot enumerate is
  a spec violation).
- `[conc.det.seed]` `--schedules=N` explores N seeds; `--replay=SEED`
  regenerates the identical event stream deterministically (the stream
  itself ships only in the v2 flight recorder; the taxonomy and ordering
  guarantees are fixed now).
- `[conc.det.chaos]` `--chaos` is defined as an event-stream rewrite
  (delaying `unpark`s, reordering `io` deliveries, injecting fault
  outcomes at blocking points) — chaos runs are therefore replayable by
  construction.
- `[conc.det.dpor]` Explorer obligation: reductions (DPOR) must
  preserve recorded-event semantics — two executions identified by the
  reduction must produce identical event streams up to the reduction's
  proven-commutative reorderings.

---

Cross-references: spec 02 §7 C1 licensing lives in `[conc.mm.race.1]`.
Error-value mechanics at boundaries: spec 04 §4. Trap kind `race`:
`[conc.mm.race.3]`.
