//! The tree-walking evaluator — `spec/02-memory-model.md` §2 as a machine.
//!
//! # What this is
//!
//! Every ownership rule in `[mem.tier0]` is enforced here as a **dynamic
//! check**, and every fault cites the clause it enforces ([`rules::Rule`]).
//! The compiler proves these properties statically and rejects; this machine
//! observes them at run time and traps. The approximation direction is
//! one-way and stated in the sprint: *the compiler accepts ⇒ the interpreter
//! must not fault; never the converse.* A program the compiler rejects that
//! runs clean here is static conservatism, not a bug.
//!
//! # There is no unwinding
//!
//! The error-row rule is load-bearing: `!T` is a tagged value, `?` is a return, `else` is a
//! branch, `errdefer` is a scope-exit list consulted on one of two paths. The
//! Rust-level [`Signal`] type carries `return`/`break`/`continue`/trap out of a
//! walk, and *that* is not unwinding either — it is a `Result` on the way back
//! up. A Rust `panic!` anywhere in this module is by definition an interpreter
//! bug; `tests/fuzz_smoke.rs` treats it as one.
//!
//! # Deliberately not clever
//!
//! No caching, no bytecode, no interning, per the sprint's non-targets: "a
//! tree-walk with per-access state checks is the design, not a compromise".

mod borrows;
pub mod builtin;
mod conc;
/// The wolf-lang `5be3dd2` and `17ba766` file family over real files (`[os.fs]`, #109 — no filesystem
/// on wasm, where the builtin arms decline as the net tier's do).
#[cfg(not(target_family = "wasm"))]
mod fs;
/// wolf-lang#847's host calls (`[os.uname]`, `[os.proc.core]`; wolf-interp#277).
mod host;
/// The wolf-lang `dae8ea0` net family over std::net (no sockets on wasm — the builtin
/// arms decline there, like the time tier).
#[cfg(not(target_family = "wasm"))]
mod net;
mod numbered;
/// The wolf-lang `73ea338` process trio's child table (no `std::process` on wasm — the
/// builtin arms decline there, like the time tier).
#[cfg(not(target_family = "wasm"))]
mod os;
pub mod place;
mod placetrace;
pub mod prov;
pub(crate) mod rawop;
pub mod region;
pub mod repl;
pub mod rules;
pub mod sched;
pub mod script;
mod slot;
pub mod value;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::ast::{
    Arg, AssignOp, BinOp, Binding, Block, ClosureParam, ElseHandler, Expr, ExprKind, FnDecl,
    IndexArg, Interpolation, Member, ParamKind, ParamMode, PatKind, Pattern, RegionStrategy, Stmt,
    StmtKind, StrPart, Type, TypeArg, TypeKind, UnOp,
};
use crate::diag::Span;
use crate::sema::{Def, MethodDef, Program};
use crate::trap::TrapKind;

use place::{Access, AccessSet, CallId, Held, HeldWhy, MapKey, Path, Proj, Reach};
pub use placetrace::PlaceTrace;
use placetrace::{CopyBy, MoveBy};
use prov::{AccessKind, Prov, Provenance, RawPtr, RetagKind, UbFinding, UbRow};
use region::{Edge, Ref, RegionId, RegionState, Store, Strategy};
use rules::Rule;
use slot::{SlotMut, SlotRef};
use value::{
    ArithMode, CaptureLoan, ClosureValue, ElemTy, ErrorValue, HandleValue, IntTy, RangeElem,
    RegionValue, Slot, SlotState, Value,
};

/// A trap: a fault of a *defined* execution, named by the closed vocabulary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trap {
    pub kind: TrapKind,
    /// The rule that fired, and through it the clause anchor.
    pub rule: Rule,
    /// Where the fault happened.
    pub span: Span,
    /// The second span the sprint asks every ownership fault to print — the
    /// move site for `use-after-move`, the conflicting access for
    /// `exclusivity`.
    pub secondary: Option<(Span, String)>,
    pub message: String,
    /// `[proto.record.trap]` (wolf-lang#427; wolf-interp#129 item 2): the text the
    /// PROGRAM supplied for its own fault — today exactly a failing
    /// `assert(cond, msg)`'s second argument, evaluated only on the failing
    /// path. `message` above is this machine's sentence about the fault;
    /// this is the program's, and it rides the record as `trap_message`.
    pub program_message: Option<String>,
}

impl std::fmt::Display for Trap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "trap({}): {} [{}] at {}",
            self.kind,
            self.message,
            self.rule.anchor(),
            self.span
        )?;
        if let Some((span, note)) = &self.secondary {
            write!(f, "; {note} at {span}")?;
        }
        Ok(())
    }
}

/// Attaches the program's own words to a trap signal on its way out
/// (`[proto.record.trap]`); every other signal passes through untouched.
pub(crate) fn with_program_message(signal: Signal, message: Option<String>) -> Signal {
    match signal {
        Signal::Trap(mut trap) => {
            trap.program_message = message;
            Signal::Trap(trap)
        }
        other => other,
    }
}

impl Trap {
    /// The human trap line for a caller holding the source: the
    /// [`std::fmt::Display`] grammar with every location spelled `line:col`
    /// (1-based, character columns — the repo's one line:col spelling,
    /// `tests/fault_snapshots.rs` first). `[conf.trap.render]`: the reference
    /// interpreter renders kind, message, clause, and the location as
    /// `line:col` in the same span grammar its diagnostics use; raw byte
    /// offsets remain available through `--json`. The REPL keeps the offset
    /// spelling deliberately — its offsets are entry-relative and a
    /// secondary span may point into an earlier entry (`docs/repl.md`).
    #[must_use]
    pub fn render(&self, source: &str) -> String {
        let mut line = format!(
            "trap({}): {} [{}] at {}",
            self.kind,
            self.message,
            self.rule.anchor(),
            self.span.position(source)
        );
        if let Some((span, note)) = &self.secondary {
            line.push_str(&format!("; {note} at {}", span.position(source)));
        }
        line
    }
}

/// Non-local control, carried up a `Result`'s error arm. Not unwinding.
#[derive(Debug, Clone, PartialEq)]
pub enum Signal {
    Return(Value),
    Break(Value),
    Continue,
    Trap(Box<Trap>),
    /// The task's proc was killed (`[conc.proc.kill]`): the frames return
    /// without running **any** further user code — `defer`/`errdefer`
    /// included, which is the decided capture distinction from cancellation
    /// (`[conc.cancel.defer]`: cancellation is polite; kill is structural).
    ProcKilled,
    /// `os_exit(code)` (wolf-lang `73ea338`): immediate termination with the code —
    /// everything printed so far stands, nothing after runs, defers do NOT
    /// run (the documented contract; supervised teardown is the proc
    /// tier's, `[conc.proc.kill]`). The code is already masked to the
    /// process range (`rem_euclid(256)`, identical on both lanes).
    Exit(u8),
    /// The provenance oracle reached a row of `[mem.ub]`'s closed enumeration.
    ///
    /// Distinct from [`Signal::Trap`] on purpose: a trap is a fault of a
    /// *defined* execution and the compiler must reproduce it, while this says
    /// the execution has no defined behavior at all. The protocol keeps them
    /// apart too — `trap(kind)` versus `ub(anchor)` (`[proto.record.verdict]`).
    Ub(Box<UbFinding>),
    /// Outside this evaluator's coverage, or a sema-lite failure (unresolvable name,
    /// ambiguous dispatch, a type error the checker owns). Becomes verdict
    /// `unsupported` with the reason on an `x-` key — never a crash, and never
    /// a trap, because the trap vocabulary is for faults of *defined*
    /// executions (`[conf.trap.map]`).
    Unsupported(String),
}

type EResult<T> = Result<T, Signal>;

/// What applying a callable produced.
#[derive(Debug, Clone)]
struct Applied {
    value: Value,
    /// The callee's parameters as they stood when the call ended — the
    /// "result" half of call-by-value-result, which is how `mut` is inout
    /// under value semantics (`[mem.tier0.mode.mut]`).
    params: Vec<Value>,
    /// For each parameter, the move site when its slot was left moved-out at
    /// the return — `None` when it was live, and empty for a callable with
    /// no parameter slots (a builtin, a closure). A `mut` argument's place
    /// takes this state back with the value (wolf-interp#146).
    moved: Vec<Option<Span>>,
}

/// The evaluated arguments of one call.
#[derive(Debug, Clone)]
struct Args {
    /// One value per argument, in source order.
    values: Vec<Value>,
    /// `(argument index, path)` for each `mut` argument — where the callee's
    /// final parameter value is stored back when the call ends.
    writebacks: Vec<(usize, Path)>,
    /// How many accesses this call pushed onto the access set, to release.
    held: usize,
    /// `(argument index, retag)` for each argument that got a fresh tag at
    /// parameter entry (`[mem.prov.tag]`).
    retags: Vec<(usize, PendingRetag)>,
    /// Tags protected for this call's extent, released when it ends.
    protectors: Vec<prov::TagId>,
}

/// A `read` lend of a `Copy` value that one argument list made
/// (wolf-interp#403): the argument's index, the place lent, where the
/// argument is written, and the protector its parameter-entry retag minted.
struct CopyLend {
    index: usize,
    path: Path,
    span: Span,
    tag: Option<prov::TagId>,
}

/// Module state's one copy between tasks (`[mem.static]`; wolf-interp#229).
/// The running task works on its own [`Machine::globals`]; this is where it
/// hands them over when it gives up the baton, and where the next task to
/// run takes them from.
#[derive(Debug, Default)]
struct Statics {
    /// The newest module state a task handed over.
    map: BTreeMap<String, Slot>,
    /// Bumped at every hand-over, so a task whose copy is current skips the
    /// clone.
    version: u64,
    /// One race-detector key per module `var` (`sched::RaceKey::Static`);
    /// `None` for a `const` or `let`, which no access can race on.
    ids: BTreeMap<String, Option<usize>>,
}

/// One declared parameter as an argument position sees it, where the
/// callee's declaration is in sight from the call site.
#[derive(Debug, Clone)]
struct ParamSite {
    /// The parameter's declared row tags: the declared-row expected row
    /// (`[gram.expr.tagident]`).
    row: Vec<String>,
    /// What the parameter's type makes of a literal term written as the
    /// argument (`[type.numlit.propagate]`).
    context: ArgContext,
}

impl ParamSite {
    fn of(param: &crate::ast::Param) -> ParamSite {
        match &param.kind {
            ParamKind::Named { ty, .. } => ParamSite {
                row: crate::sema::type_tags(ty),
                context: arg_context(ty),
            },
            ParamKind::SelfParam { .. } => ParamSite {
                row: Vec::new(),
                context: ArgContext::None,
            },
        }
    }
}

/// The numeric context a declared type gives a literal term
/// (wolf-interp#256): an integer type, a float type, or neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArgContext {
    None,
    Int(IntTy),
    /// [`ArgContext::Int`], and every literal has to fit the type
    /// ([`Machine::eval_int_operand`]): a builtin's parameter, whose value no
    /// declaration converts afterwards.
    Operand(IntTy),
    Float,
}

/// How a place-shaped expression's value is about to be used
/// (wolf-interp#143).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadAs {
    /// Handed on as a value — bound, passed, copied, printed, compared,
    /// returned. A value holding a moved part is a read of that part
    /// (`[mem.tier0.move.2]`), so it traps.
    Whole,
    /// The base of a projection — `e.f`, `e[i]`, `e.len`, a method receiver,
    /// a `for` head. The projection reads what it picks, and that read
    /// answers for its own part; the base itself hands nothing on. (A method
    /// receiver other than the header reads `len`/`count`/`is_empty` is then
    /// checked whole by `eval_method` — wolf-interp#149, ruled 2026-09-30.)
    Projected,
}

/// What the destination of a store turned out to be (`Machine::raw_target`).
enum RawTarget {
    /// Bytes in an allocation, through a raw pointer: the provenance machine
    /// takes the store.
    Raw(RawPtr),
    /// A slot in the value tree. For `e[k] = v` whose base `e` is a live
    /// place, that place — its operands already evaluated once
    /// (wolf-interp#145); otherwise `None`, and the store asks `place_of`.
    Place(Option<Path>),
}

/// Which side of the C membrane a call lands on (`[mem.boundary.ffi]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Callee {
    /// A wolf function, closure or std method: parameter modes apply, so
    /// parameter entry is a retag point.
    Wolf,
    /// A modelled C intrinsic: no wolf parameters, no modes, no retag —
    /// exposure and a foreign havoc instead.
    C,
}

impl Callee {
    fn of(target: &Value) -> Callee {
        match target {
            Value::Builtin(name) if name.starts_with("c.") => Callee::C,
            _ => Callee::Wolf,
        }
    }
}

/// One argument's retag, waiting to be bound to the callee's parameter place.
#[derive(Debug, Clone, Copy)]
struct PendingRetag {
    alloc: prov::AllocId,
    tag: prov::TagId,
    /// `mut` arguments bind: the callee writes *through* the borrow, so its
    /// parameter place is the child tag. `read` arguments do not — under MVS
    /// the callee's parameter is its own copy, and the Frozen child exists to
    /// witness "the caller's place is immutable for the call", which is what
    /// the protector enforces (`docs/approximation-contract.md` §7.3).
    bind: bool,
}

/// A method call's receiver: a place when the receiver denotes one (so a
/// mutating method's effect lands back in it), a plain expression otherwise.
#[derive(Debug, Clone)]
enum Receiver {
    Place(Path),
    Expr(Expr),
}

/// A method receiver that is **lent** to the call instead of copied into it
/// (issue #24).
///
/// Lending is not a semantic change; it is the same value semantics arranged
/// so the machine stops paying for them. `[mem.model.value]` says a receiver's
/// value passes whole and comes back whole, and it still does — the value
/// leaves its slot for the duration of the call and returns to it, and the
/// only thing that is *not* done is copying it twice and comparing the copies.
/// What that costs is the difference between appending to a `List` and
/// rebuilding it: `xs.push(v)` was four traversals of `xs`, so a loop of
/// pushes was quadratic and every `List`-returning std function with it.
///
/// The receivers that can be lent are the builtin containers, which is the
/// conjunction of three facts: [`Machine::method_of`] answers only for
/// `Value::Struct`, so they always dispatch to [`builtin::method`]; no
/// container arm of `builtin::method` re-enters the machine, so nothing can
/// observe the slot while the value is out of it; and their copies are the
/// expensive ones. An impl-block method keeps the copy — it runs arbitrary
/// user code, which can reach the receiver's place by other names.
#[derive(Debug, Clone, Copy)]
struct Lend {
    /// The method is one of the two arms of [`builtin::method`] that take the
    /// receiver's elements mutably, per [`builtin::mutates_receiver`]. Only a
    /// mutating lend can end in a write, and only a mutating lend has to ask
    /// whether that write could fault.
    mutating: bool,
}

/// What the `}` of a `region … { … }` block does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SugarExit {
    /// The sugar's own contract: create, scope, free (X4).
    Free,
    /// `freeze region { … }`: promote instead of free, and the block's value
    /// is `imm` forever (`[mem.region.freeze.1]`).
    Freeze,
    /// `copy region { … }` (wolf-lang `647b4d1`, `[mem.region.copyout]`): copy the
    /// block's value into the region the block was entered from, then free
    /// wholesale as [`SugarExit::Free`] does.
    CopyOut,
}

fn unsupported<T>(reason: impl Into<String>) -> EResult<T> {
    Err(Signal::Unsupported(reason.into()))
}

/// How a program ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Exit(u8),
    Trap(Box<Trap>),
    /// Oracle-detected UB (`[proto.record.ub]`).
    Ub(Box<UbFinding>),
    Unsupported(String),
}

/// What `--trace` was asked for.
///
/// `mem` is the sprint's own request — "`--trace=mem` logs every region event
/// (create/open/suspend/freeze/free, edge checks, RC ops, handle faults)" —
/// and is a *filter* over the same rule registry rather than a second trace
/// mechanism, so a memory rule cannot be traced by one and missed by the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Trace {
    #[default]
    Off,
    /// Every rule as it fires.
    All,
    /// Only rules citing a `mem.*` clause.
    Memory,
    /// Only the Tier-3 rules — §5 `mem.unsafe.*`, §6 `mem.prov.*`, §7
    /// `mem.ub.*`, and the FFI boundary clause. Derived from the anchor, not
    /// from a hand-kept list ([`Rule::is_provenance`]).
    Provenance,
}

impl Trace {
    #[must_use]
    pub fn is_on(self) -> bool {
        self != Trace::Off
    }

    #[must_use]
    pub fn keeps(self, rule: Rule) -> bool {
        match self {
            Trace::Off => false,
            Trace::All => true,
            Trace::Memory => rule.is_memory(),
            Trace::Provenance => rule.is_provenance(),
        }
    }
}

impl std::str::FromStr for Trace {
    type Err = String;

    fn from_str(s: &str) -> Result<Trace, String> {
        match s {
            "all" | "" => Ok(Trace::All),
            "mem" | "memory" => Ok(Trace::Memory),
            "prov" | "provenance" => Ok(Trace::Provenance),
            "off" | "none" => Ok(Trace::Off),
            other => Err(format!(
                "unknown trace filter `{other}` (all, mem, prov, off)"
            )),
        }
    }
}

/// How a caller asks for a schedule (`[proto.seed.flag]` and the `7a0de96a`
/// explorer's replay spelling).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SchedRequest {
    /// Unseeded: the strict-FIFO default; the record declares `seeded: false`.
    #[default]
    Default,
    /// `--seed=N`: a generator seed, or a packed schedule when bit 62 is set
    /// ([`sched::PACKED_SEED_TAG`]).
    Seed(u64),
    /// `--schedule=ev:c0,c1,…`: an explicit decision stream, replayed exactly
    /// (choices beyond the stream take the FIFO default). The spelling for
    /// counterexamples too large for the 62-bit packed-seed payload.
    Stream(Vec<usize>),
}

impl SchedRequest {
    /// Does the resulting record declare `seeded: true`? Any explicit
    /// schedule request is deterministic replay (`[proto.seed.equal]`).
    #[must_use]
    pub fn is_seeded(&self) -> bool {
        !matches!(self, SchedRequest::Default)
    }
}

/// Everything one run produced.
#[derive(Debug, Clone)]
pub struct Run {
    pub outcome: Outcome,
    pub stdout: Vec<u8>,
    /// One line per rule firing, when `--trace` asked for it.
    pub trace: Vec<String>,
    /// Regions still holding memory when the program ended: the sprint's leak
    /// assertion, exposed as a hook rather than only as an `assert!` so `859df403`'s
    /// crash-cleanup oracle can read it.
    pub leaks: Vec<RegionId>,
    /// `shared` cells whose payload outlived the program.
    pub live_cells: Vec<region::CellId>,
    /// C allocations never `free`d. A leak is **defined and safe**
    /// (`[mem.ub.defined]`), so this is a report and never a fault.
    pub host_leaks: Vec<prov::AllocId>,
    /// `Err` when the region forest invariant was broken at exit.
    pub forest: Result<(), String>,
    /// The run's reified `sched-ev/0` stream and op log — what the `7a0de96a`
    /// explorer branches over ([`crate::explore`]).
    pub schedule: sched::SchedTrace,
    /// #255 (wolf-interp#249): the ids of the processes this run started and
    /// ended because the run ended in a refusal (`unsupported`) — empty for
    /// every other outcome, which leaves children alone.
    pub ended: Vec<u32>,
}

/// A lexical scope: its locals and its scope-exit effects.
#[derive(Debug, Default)]
struct Scope {
    locals: Vec<(String, Slot)>,
    /// The region ambient at each binding's declaration.
    homes: Vec<RegionId>,
    /// A lexical `region`/`in` boundary, not an ordinary nested block.
    region_boundary: bool,
    /// What each local's binding statically recorded (#168,
    /// `[type.row.match]`): one entry per `declare`, in declaration order, so
    /// the last entry for a name is the live binding's. A `T ! {row}`
    /// annotation or initializer, or a `Map[K, V]`, is what a `match` over
    /// the name reads its row from; everything else records `None`.
    known: Vec<(String, Option<Arc<crate::rowmatch::Known>>)>,
    /// `(on_error, expr)` in registration order; run in reverse
    /// (`[mem.shared.drop.1]`).
    defers: Vec<(bool, Expr)>,
    /// Accesses held for this scope's extent (local borrows).
    held: usize,
}

#[derive(Debug)]
struct Frame {
    module: String,
    /// This activation's never-reused id (#36): frame *indices* are reused
    /// as frames push and pop, so a capture loan keyed by index could alias
    /// a stranger's local. Serials are minted once per activation per task.
    serial: u64,
    scopes: Vec<Scope>,
    /// The enclosing function's declared return-row tags — what a bare
    /// lowercase name at a raise site resolves against (issue #12, the
    /// interpreter half of wolf-lang#4): `return none` under
    /// `-> int ! {none}` produces the tag value `none`.
    row: Vec<String>,
    /// The parameters this activation bound in the default (unwritten) mode
    /// — read bindings, immutable for the whole call
    /// (`[mem.tier0.mode.read]`). The callee-side write barrier watches
    /// this list: a write through one traps `exclusivity`. Each entry
    /// carries the parameter's declaration span, the trap's second span.
    read_params: Vec<(String, Span)>,
    /// The parameters this activation bound `mut` (`self` included): a
    /// container store through one is outer to the callee's whole body,
    /// lexical block or not (`[mem.region.outer-write]`, wolf-interp#310).
    mut_params: Vec<String>,
    /// The function this activation runs, by its declared name — kept only
    /// while the place trace is on (#195), empty otherwise.
    name: String,
    /// The span of the function body this activation runs, when it runs
    /// one: the block whose tail the place trace reports (#195).
    body: Option<Span>,
    /// The integer type the function's declared return names, when it names
    /// one: the context a literal term in its tail or a `return` meets
    /// before its operators run (#255, wolf-interp#251; `fn f() ->
    /// wrapping[u8] { 1 << 9 }` is 2).
    ret_int: Option<IntTy>,
}

/// The state every task of one program run shares, behind locks.
///
/// The locks are for the borrow checker, not for parallelism: the scheduler's
/// baton guarantees at most one task runs at a time (`sched`), so every guard
/// here is uncontended by construction and the ordering of mutations is the
/// schedule's, deterministically. Each component gets its own mutex so a
/// transient store access can never deadlock against a trace line; no code
/// holds two of these at once except [`Machine::save_task_stack`]'s documented
/// store→sched ordering.
#[derive(Clone)]
struct Shared {
    program: Arc<Program>,
    /// `[mem.model.machine]` components 3 and 4: the region forest and the
    /// Tier-2 pools and cells. The open-stack half is per task, swapped in
    /// and out at context switches ([`Store::swap_open`]).
    store: Arc<Mutex<Store>>,
    /// The store's [`Store::teeth`] flag, readable without the store lock:
    /// set the first time any region is freed or frozen. While it is unset
    /// no home consult can fault, so the per-access walk (#25) is skipped
    /// entirely — a program that never frees or freezes a region pays one
    /// atomic load per access, not a path walk.
    region_teeth: Arc<std::sync::atomic::AtomicBool>,
    /// Set the first time any PART of a value — a field, an element, a map
    /// value — is left moved-out (a `move` through a projection, or a `mut`
    /// argument place the callee moved). Until then no value can hold a
    /// moved part, so a whole read skips its walk (wolf-interp#143) — the
    /// `region_teeth` pattern: one atomic load per whole read.
    parts_moved: Arc<std::sync::atomic::AtomicBool>,
    /// `[mem.model.machine]` component 2: the provenance forest (`b8e33ab5`).
    prov: Arc<Mutex<Provenance>>,
    stdout: Arc<Mutex<Vec<u8>>>,
    trace: Arc<Mutex<Vec<String>>>,
    /// Set when the forest invariant assertion ever failed. A broken invariant
    /// is an interpreter bug, so it is recorded rather than swallowed.
    forest: Arc<Mutex<Result<(), String>>>,
    /// Steps taken by every task together, against [`Machine::FUEL`].
    steps: Arc<AtomicU64>,
    /// The sim scheduler (`859df403`): tasks, channels, procs, virtual time.
    sched: Arc<sched::Sched>,
    /// Module state, the program's one copy (`[mem.static]`; wolf-interp
    /// #229). See [`Statics`].
    statics: Arc<Mutex<Statics>>,
    tracing: Trace,
    /// #195: `--trace-places`' tracer, when the front door asked for one.
    /// Read by nothing that decides an outcome.
    place_trace: Option<Arc<PlaceTrace>>,
    /// The front door's live pass-through. When set, every byte the
    /// program prints reaches the process stdout the moment it is produced,
    /// in addition to the buffered copy the observation keeps — `lupin
    /// FILE.lu` streams a long-running program's output instead of holding
    /// it to the end. Never set on the record-emitting surfaces.
    live_stdout: bool,
    /// The script host mode's limits and report, when `lupin script-host`
    /// built this machine. `None` everywhere else.
    script: Option<Arc<script::ScriptHost>>,
    /// Whether a program's file paths resolve against the USER's working
    /// directory (a front door a person is standing in front of) rather than
    /// a private observation root (`eval::fs`).
    ///
    /// Deliberately NOT `live_stdout`. The two were one flag for an hour and
    /// it was wrong in a way a REPL user would have paid for: stdout
    /// pass-through and "this is somebody's real directory" are different
    /// properties, and the REPL wants the second without necessarily wanting
    /// the first. `lupin run` and the REPL both set this; every embedded
    /// observation leaves it false.
    #[cfg(not(target_family = "wasm"))]
    fs_user_cwd: bool,
    /// `7730fc52`: the REPL session's type-generation map (`[repl.type.gen]`,
    /// `docs/repl.md`). Empty outside a session, in which case struct
    /// literals keep their written names and nothing here changes behavior.
    /// Inside a session, a literal `Point { … }` mints a value of the
    /// *current* generation (`Point#2`), so values created before a
    /// redefinition keep their old nominal identity exactly.
    repl_types: Arc<Mutex<BTreeMap<String, u32>>>,
    /// #212 (`[mem.unsafe.raw.5]`): the `#[repr(c)]` structs a raw pointer
    /// points at, by `(module, name)`; a [`RawPtr`]'s `strukt` indexes it.
    raw_structs: Arc<Mutex<Vec<(String, String)>>>,
    /// wolf-lang `73ea338` env v0: the machine-local environment OVERLAY — `env_set` writes
    /// here and `env_get` reads here, never the host's real environment
    /// (the checked-lane posture: the same program observes the same
    /// answers on any machine). #224 (`[os.env.unset]`): `None` is a name
    /// `env_unset` removed — a tombstone, so a child is handed the host's
    /// environment WITHOUT it (`eval::os::ChildTable`'s overlay).
    env: Arc<Mutex<BTreeMap<String, Option<String>>>>,
    /// `e2dbd40d`: the wolf-lang `73ea338` process trio's children, by handle — shared like the
    /// store because a handle is an `int` any task may hold. Wait reaps;
    /// kill never tombstones (`eval::os`).
    #[cfg(not(target_family = "wasm"))]
    children: Arc<Mutex<os::ChildTable>>,
    /// `e2dbd40d`: the wolf-lang `dae8ea0` net family's sockets, by fd — shared for the same
    /// reason (`net/spawn_accept.lu`'s task accepts on the fd main bound).
    #[cfg(not(target_family = "wasm"))]
    net: Arc<Mutex<net::NetTable>>,
    /// #109: the fs family's open files, by handle — shared for the same
    /// reason a socket fd is, and spent on close so a stale handle is `io`
    /// rather than a live file (`corpus/fs/fstat.lu`'s `closed_is_io`).
    #[cfg(not(target_family = "wasm"))]
    files: Arc<Mutex<fs::FsTable>>,
    /// wolf-lang `73ea338` time v0 (X12): `time_now_ms`'s process-local monotonic anchor —
    /// values compare and subtract; they are never wall timestamps.
    ///
    /// Absent on wasm, where `Instant::now` has no implementation to call and
    /// aborts the module. The anchor cannot be faked without inventing a clock,
    /// so `time_now_ms` reports `unsupported` there instead (see
    /// [`super::eval::builtin`]) and the conservatism ledger stays truthful.
    #[cfg(not(target_family = "wasm"))]
    epoch: std::time::Instant,
}

/// The program's argv (`[os.env.argv]`), as [`Machine::observe_with_argv`]
/// set it: empty until then.
static PROGRAM_ARGV: std::sync::OnceLock<Vec<Vec<u8>>> = std::sync::OnceLock::new();

/// The program's argv, argv[0] first; empty when none was supplied.
pub(crate) fn program_argv() -> &'static [Vec<u8>] {
    PROGRAM_ARGV.get().map_or(&[], Vec::as_slice)
}

/// The abstract machine — one **task's** view of the program run.
///
/// Frames, exclusivity, pending retags and the unsafe depth are per task;
/// everything with identity lives in [`Shared`]. `main` is task 0; spawned
/// tasks get their own `Machine` on their own thread, scheduled one at a
/// time (`sched`).
pub struct Machine {
    shared: Shared,
    /// This machine's task id in the scheduler.
    task: sched::TaskId,
    frames: Vec<Frame>,
    access: AccessSet,
    /// Item-level bindings — module state (`[mem.static]`), as the task now
    /// RUNNING sees it. Root items are evaluated at program start on task 0,
    /// a module's on first touch. Module state is "one value for the whole
    /// run of the program, shared by every task", and one task runs at a
    /// time, so this map travels with the baton through [`Shared::statics`]:
    /// a task hands its copy over whenever it parks or ends having touched
    /// it, and takes the newest copy whenever it starts or wakes
    /// ([`Machine::publish_statics`], [`Machine::pull_statics`]). Through
    /// 0.1.62 each task had a private snapshot taken at its spawn, and its
    /// writes were lost (wolf-interp#229).
    globals: BTreeMap<String, Slot>,
    /// The [`Statics::version`] this machine's `globals` were last taken
    /// from or handed over as.
    statics_seen: u64,
    /// This machine has resolved a `globals` slot for writing since its last
    /// hand-over (a read through the same route counts: conservative).
    statics_dirty: bool,
    /// The module initializers being evaluated, outermost first
    /// (`[mem.static.3]`; wolf-interp#190). An initializer that reaches one
    /// of these again depends on its own value, which the static check
    /// refuses E0705 where it can see the reference; one it cannot see (a
    /// call into a fn that reads the item) is declined here by name, never
    /// a recursion into the stack's end.
    initializing: Vec<String>,
    /// How many `unsafe { }` blocks are open. `[mem.ub]`'s enumeration is
    /// Tier-3-reachable only, so the rows that need "in unsafe code" in their
    /// wording (T1) ask this.
    unsafe_depth: u32,
    /// The sync objects held by `when` bodies currently open in THIS task.
    /// Re-acquiring one can never complete and is detected immediately —
    /// `trap(deadlock)` (`[conc.deadlock.self]`; the lexical nest is the
    /// compiler's E1103, `[conc.when.nonest]`).
    when_held: Vec<sched::MutexId>,
    /// Retags produced by the current call's arguments, waiting for
    /// [`Machine::call_fn`] to bind them to the callee's parameter places.
    pending_retags: Vec<Option<PendingRetag>>,
    /// The spans of `.bytes()` calls currently being evaluated in a CONSUMED
    /// position (`[mem.str.view]`, wolf-lang#232).
    ///
    /// `s.bytes()` "yields a view when it is consumed on the spot — iterated,
    /// indexed, asked for `len`/`count`/`is_empty`/`get`/`first`/`last` — and
    /// materializes a `List[byte]` in every other position". A view is the
    /// receiver's own `{ptr, len}` and allocates nothing; the materializing
    /// position charges the buffer. Only the ledger can tell the two apart in
    /// this machine — the value is the same list either way — and only the
    /// PARENT expression knows which position its child sits in, so the parent
    /// records the child's span here and the `bytes` arm asks.
    ///
    /// A span identifies one syntactic site, so a nested `.bytes()` inside the
    /// receiver of a consumed one keeps its own answer.
    consumed_views: Vec<Span>,
    /// The place a [`Machine::live_place`] evaluated an expression's operands
    /// into and then found no slot for (`g[f()].len`, `g[f()]` out of range),
    /// keyed by the expression's address: the `eval` of that same expression,
    /// which is always the caller's next call, reads it instead of running the
    /// operands a second time (wolffe-lang/wolf-interp#151). Taken by every
    /// `eval`, so it never outlives the one call it was left for.
    evaluated_place: Option<(usize, Path)>,
    /// The next [`Frame::serial`] this task will mint (#36).
    next_frame_serial: u64,
    /// The places some live closure has captured, `(frame serial, name)` —
    /// the filter that keeps [`Machine::note_captured_write`] O(1) for the
    /// programs that never create a capturing closure (#36).
    captured_places: BTreeSet<(u64, String)>,
    /// Write generations (and the last write's span) for captured places
    /// (#36). Entries are never removed: serials are never reused, so a
    /// stale entry can never alias, and the map is bounded by the distinct
    /// captured bindings a run actually writes.
    capture_gens: BTreeMap<(u64, String), (u64, Span)>,
    tracing: Trace,
    /// #195: what the statements now executing did to their places, for
    /// the place trace's `events`. Empty unless the trace is on.
    place_events: Vec<placetrace::Event>,
    /// #211 (wolf-lang#407, `[os.fs.error]`): the host's error number for
    /// this TASK's most recent fallible fs call, 0 when it succeeded or its
    /// failure was decided before the host. Per machine, so per task: no
    /// other task's call can move it, and a spawned task starts at 0.
    last_os_error: i128,
    /// The expression being evaluated: where the script host mode says a
    /// limit was reached. Read by nothing else.
    site: Span,
}

/// Set by [`Machine::set_fuel_limit`]; zero means [`Machine::FUEL`].
static FUEL_LIMIT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Machine {
    /// Evaluation steps a program may take before the machine gives up.
    ///
    /// A non-terminating program has no verdict — `[proto.record.verdict]`
    /// offers none — so the machine declines rather than hangs a CI job. It is
    /// generous enough that nothing in the pinned corpus comes close.
    pub const FUEL: u64 = 50_000_000;

    /// A tighter rail, for harnesses that run thousands of programs.
    ///
    /// [`Machine::FUEL`] is sized so nothing a person writes comes near it,
    /// which is right for one program and wrong for three thousand: a single
    /// mutant that reaches the rail costs about six seconds in release and
    /// thirty-seven in debug, so a few dozen runaways eat a CI job whole. They
    /// did — the fuzz smoke test took the interpreter's Windows lane past four
    /// hours and had the other two cancelled at the six-hour limit.
    ///
    /// A harness sets this once, and gets the same guarantee the rail already
    /// promises (decline rather than hang) at a bound it can afford. Zero means
    /// the default.
    pub fn set_fuel_limit(steps: u64) {
        FUEL_LIMIT.store(steps, Ordering::Relaxed);
    }

    /// The rail in force: whatever a harness set, else [`Machine::FUEL`].
    #[must_use]
    pub fn fuel_limit() -> u64 {
        match FUEL_LIMIT.load(Ordering::Relaxed) {
            0 => Machine::FUEL,
            n => n,
        }
    }

    #[must_use]
    pub fn new(program: &Program) -> Machine {
        Machine::with_seed(program, None)
    }

    /// As [`Machine::new`], with `--seed=N`'s deterministic schedule request
    /// (`[conc.det.seed]`; `[proto.seed.flag]`). `None` and `Some(0)` are both
    /// the strict-FIFO schedule; the record's `seeded` flag is the caller's.
    #[must_use]
    pub fn with_seed(program: &Program, seed: Option<u64>) -> Machine {
        let sched = match seed {
            // The packed-schedule half of the seed namespace ([`sched::PACKED_SEED_TAG`]):
            // the seed *is* the decision stream, replayed digit by digit.
            Some(seed) if sched::seed_is_packed(seed) => sched::Sched::packed(seed),
            other => sched::Sched::new(other.unwrap_or(0)),
        };
        Machine::with_sched(program, sched)
    }

    /// The explorer's door: force `plan`'s decision prefix, FIFO beyond it,
    /// with the completeness assertion armed ([`sched::Plan`]).
    #[must_use]
    pub fn with_plan(program: &Program, plan: sched::Plan) -> Machine {
        Machine::with_sched(program, sched::Sched::planned(plan))
    }

    /// The CLI's door: `--seed=N` or `--schedule=ev:…` ([`SchedRequest`]).
    #[must_use]
    pub fn with_request(program: &Program, request: &SchedRequest) -> Machine {
        match request {
            SchedRequest::Default => Machine::with_seed(program, None),
            SchedRequest::Seed(seed) => Machine::with_seed(program, Some(*seed)),
            SchedRequest::Stream(choices) => Machine::with_plan(
                program,
                sched::Plan {
                    choices: choices.clone(),
                    ..sched::Plan::default()
                },
            ),
        }
    }

    fn with_sched(program: &Program, sched: sched::Sched) -> Machine {
        let store = Store::new();
        let region_teeth = store.teeth();
        // #276 (wolf-interp#273): the machine runs its own copy of the
        // program, whose inferred integer counters are annotated
        // (`crate::numinfer`) — after every static check read the program as
        // written.
        let mut owned = program.clone();
        crate::numinfer::type_counters(&mut owned);
        let shared = Shared {
            program: Arc::new(owned),
            store: Arc::new(Mutex::new(store)),
            region_teeth,
            parts_moved: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            prov: Arc::new(Mutex::new(Provenance::new())),
            stdout: Arc::new(Mutex::new(Vec::new())),
            trace: Arc::new(Mutex::new(Vec::new())),
            forest: Arc::new(Mutex::new(Ok(()))),
            steps: Arc::new(AtomicU64::new(0)),
            sched: Arc::new(sched),
            tracing: Trace::Off,
            place_trace: None,
            live_stdout: false,
            script: None,
            #[cfg(not(target_family = "wasm"))]
            fs_user_cwd: false,
            repl_types: Arc::new(Mutex::new(BTreeMap::new())),
            raw_structs: Arc::new(Mutex::new(Vec::new())),
            env: Arc::new(Mutex::new(BTreeMap::new())),
            #[cfg(not(target_family = "wasm"))]
            children: Arc::new(Mutex::new(os::ChildTable::default())),
            #[cfg(not(target_family = "wasm"))]
            net: Arc::new(Mutex::new(net::NetTable::default())),
            #[cfg(not(target_family = "wasm"))]
            files: Arc::new(Mutex::new(fs::FsTable::default())),
            #[cfg(not(target_family = "wasm"))]
            epoch: std::time::Instant::now(),
            statics: Arc::new(Mutex::new(Statics::default())),
        };
        Machine::for_task(shared, 0)
    }

    /// A task's machine: its own frames over the shared world. Its module
    /// state is taken from [`Shared::statics`] when it is first scheduled
    /// ([`Machine::pull_statics`]).
    fn for_task(shared: Shared, task: sched::TaskId) -> Machine {
        let tracing = shared.tracing;
        Machine {
            shared,
            task,
            frames: Vec::new(),
            access: AccessSet::new(),
            globals: BTreeMap::new(),
            statics_seen: 0,
            statics_dirty: false,
            initializing: Vec::new(),
            unsafe_depth: 0,
            when_held: Vec::new(),
            pending_retags: Vec::new(),
            consumed_views: Vec::new(),
            evaluated_place: None,
            next_frame_serial: 0,
            captured_places: BTreeSet::new(),
            capture_gens: BTreeMap::new(),
            tracing,
            place_events: Vec::new(),
            last_os_error: 0,
            site: Span::new(0, 0),
        }
    }

    /// Hands this task's module state over (wolf-interp#229), as it gives
    /// up the baton: before it parks ([`Machine::sched_block`]) and when it
    /// ends. One task runs at a time, so the copy handed over last is the
    /// program's module state. Nothing to do when the task has not touched
    /// it since it last took or handed it.
    pub(super) fn publish_statics(&mut self) {
        if !self.statics_dirty {
            return;
        }
        let mut statics = self.shared.statics.lock().expect("statics lock");
        statics.map.clone_from(&self.globals);
        statics.version += 1;
        self.statics_seen = statics.version;
        self.statics_dirty = false;
    }

    /// Takes the newest module state (wolf-interp#229), as this task gets
    /// the baton: when it first runs and whenever it wakes from a park.
    pub(super) fn pull_statics(&mut self) {
        let statics = self.shared.statics.lock().expect("statics lock");
        if statics.version != self.statics_seen {
            self.globals.clone_from(&statics.map);
            self.statics_seen = statics.version;
        }
    }

    /// The race detector's key for module item `key` (wolf-interp#229), when
    /// the item is a `var`: a `const` or a `let` is immutable data
    /// (`[mem.static.1]`), and reads never race with reads.
    fn static_id(&self, key: &str) -> Option<usize> {
        let mut statics = self.shared.statics.lock().expect("statics lock");
        if let Some(id) = statics.ids.get(key) {
            return *id;
        }
        let (module, name) = split_qualified(key);
        let id = match self.shared.program.lookup(&module, &name, false) {
            Some(Def::Binding(binding)) if binding.kind == crate::ast::BindingKind::Var => {
                Some(statics.ids.values().flatten().count())
            }
            _ => None,
        };
        statics.ids.insert(key.to_owned(), id);
        id
    }

    /// One access to module state against the race detector
    /// (`[conc.mm.race.3]`; wolf-interp#229). Module state is one value
    /// shared by every task (`[mem.static]`), and every access to a `var`
    /// is raw-tier (`[mem.static.2]`), so two tasks' accesses to one item,
    /// at least one a write, with no happens-before order between them, are
    /// `[conc.mm.race.1]`'s data race — trapped at the second access, as the
    /// detector traps a raw allocation's or a pool slot's.
    fn race_check_static(&mut self, path: &Path, write: bool, span: Span) -> EResult<()> {
        let Some(id) = self.static_id(&path.base) else {
            return Ok(());
        };
        let report =
            self.shared
                .sched
                .race_check(self.task, sched::RaceKey::Static(id), 0, 1, write);
        self.drain_sched();
        if let Some(report) = report {
            return self.trap(
                TrapKind::Race,
                Rule::RaceDetect,
                span,
                format!(
                    "data race on module state `{}`: this {} conflicts with an unordered {} by \
                     {} — module state is one value shared by every task ([mem.static]), and no \
                     happens-before edge orders the two ([conc.mm.hb])",
                    path.base,
                    if write { "write" } else { "read" },
                    if report.other_write { "write" } else { "read" },
                    report.other_task
                ),
                None,
            );
        }
        Ok(())
    }

    /// Mints a [`Frame::serial`] — every frame construction calls this.
    fn mint_frame_serial(&mut self) -> u64 {
        self.next_frame_serial += 1;
        self.next_frame_serial
    }

    #[must_use]
    pub fn tracing(mut self, trace: Trace) -> Machine {
        self.set_tracing(trace);
        self
    }

    /// Tells everything that writes sentences which of them are wanted.
    fn set_tracing(&mut self, trace: Trace) {
        self.tracing = trace;
        self.shared.tracing = trace;
        self.shared.sched.set_tracing(trace);
        self.prov().set_tracing(trace);
    }

    /// Writes the place trace (#195, `--trace-places`) to `trace`'s sink:
    /// one JSON line per statement. Set before the run starts; spawned tasks
    /// inherit it.
    #[must_use]
    pub fn trace_places(mut self, mut trace: PlaceTrace) -> Machine {
        trace.set_entry_name(&self.shared.program.entry);
        self.shared.place_trace = Some(Arc::new(trace));
        self
    }

    /// Streams program output to the process stdout as it is produced (the
    /// front door). Set before the run starts; spawned tasks inherit it.
    #[must_use]
    pub fn live_stdout(mut self) -> Machine {
        self.shared.live_stdout = true;
        self
    }

    /// Runs under the script host mode (`lupin script-host`). Set before the
    /// run starts; spawned tasks inherit it.
    #[must_use]
    pub fn script_host(mut self, host: Arc<script::ScriptHost>) -> Machine {
        self.shared.script = Some(host);
        self
    }

    /// `conform-run --argv-hex` (wolf-lang#904, `[exec.checked.argv]`; wolf-interp
    /// #295): the argv every machine this process builds from now on reads,
    /// argv[0] first, byte for byte. Never called, argv is ABSENT — the
    /// checked machine's default, never this process's own arguments. Set
    /// once, for a process that observes ONE program (as
    /// [`Machine::observe_in_the_process_cwd`] is); a later call is ignored.
    pub fn observe_with_argv(argv: Vec<Vec<u8>>) {
        let _ = PROGRAM_ARGV.set(argv);
    }

    /// `lupin conform-run`'s door: every machine this process builds from now
    /// on resolves a program's paths against the process's own working
    /// directory, as the compiler's `conform-run` does (`[os.fs.path]`), not
    /// against a private observation root. For a process that observes ONE
    /// program; a walk that observes many in one process must not call it.
    #[cfg(not(target_family = "wasm"))]
    pub fn observe_in_the_process_cwd() {
        fs::serve_the_process_cwd();
    }

    /// Mark this machine a front door a PERSON is using, so file paths land
    /// in their own working directory rather than a private observation root
    /// ([`Machine::is_live`]). `lupin run` and the REPL both take it.
    #[must_use]
    #[cfg(not(target_family = "wasm"))]
    pub fn user_cwd(mut self) -> Machine {
        self.shared.fs_user_cwd = true;
        self
    }

    // -- the shared world's doors ------------------------------------------

    /// The region store, for this module and `builtin`'s Tier-2 surface.
    /// A transient guard: never held across another `self` call.
    pub(crate) fn store(&self) -> MutexGuard<'_, Store> {
        self.shared.store.lock().expect("store lock")
    }

    /// The provenance machine, for this module and `builtin`'s C intrinsics.
    pub(crate) fn prov(&self) -> MutexGuard<'_, Provenance> {
        self.shared.prov.lock().expect("prov lock")
    }

    /// The process trio's child table (`e2dbd40d`) — uncontended like the store:
    /// the scheduler's baton runs one task at a time.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn children(&self) -> MutexGuard<'_, os::ChildTable> {
        self.shared.children.lock().expect("children lock")
    }

    /// The net family's socket table (`e2dbd40d`) — same posture as the store.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn net(&self) -> MutexGuard<'_, net::NetTable> {
        self.shared.net.lock().expect("net lock")
    }

    /// The fs family's open-file table (#109) — same posture as the store.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn files(&self) -> MutexGuard<'_, fs::FsTable> {
        self.shared.files.lock().expect("files lock")
    }

    /// Whether this machine is a LIVE run (`lupin run`'s front door)
    /// rather than an embedded observation.
    ///
    /// The fs tier reads it to decide where a program's relative paths land:
    /// a live run writes in the user's own working directory, and an observed
    /// one gets a private project root so that the many programs this crate
    /// runs at once cannot interfere (`eval::fs::FsTable::observation_root`).
    ///
    /// Carries the fs tier's own `cfg`: nothing else reads it, so on wasm —
    /// where the tier declines — it would be dead code and `-D warnings` red.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn is_live(&self) -> bool {
        self.shared.fs_user_cwd || fs::process_cwd()
    }

    /// Stack the tree-walk runs on.
    ///
    /// The same argument the parser makes for [`crate::parse::PARSE_STACK`],
    /// one tier up: the machine's own limit — 512 activations, and
    /// [`Machine::FUEL`] steps — has to be the thing that stops a runaway
    /// program, because a stack overflow is a *crash* and `[proto.record]` has
    /// no verdict for one. `corpus/comptime/depth_spiral.lu` is the program
    /// that makes the point: an unbounded `comptime fn` recursion this machine
    /// does not fold must come back as `unsupported`, not as a SIGSEGV. The
    /// reservation is address space; only the pages the descent touches are
    /// committed.
    #[cfg_attr(
        target_family = "wasm",
        expect(dead_code, reason = "no thread to size")
    )]
    const RUN_STACK: usize = 64 * 1024 * 1024;

    /// Runs the program's `main`, on the ambient stack.
    ///
    /// The wasm half of the [`Machine::RUN_STACK`] bargain: there is no thread
    /// to size, so the embedder reserves the stack at link time
    /// (`-C link-arg=-zstack-size=…`) and a runaway program still meets the
    /// machine's own 512-activation and fuel rails first.
    #[cfg(target_family = "wasm")]
    pub fn run(self) -> Run {
        self.run_on_this_stack()
    }

    /// Runs the program's `main`, on a stack this machine chose.
    #[cfg(not(target_family = "wasm"))]
    pub fn run(self) -> Run {
        // Like the parser, carry the observation target onto the stack
        // thread: the bundle's host-row decisions must not fall back to
        // the exporter's OS here.
        let target = crate::attrs::build_target();
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(Machine::RUN_STACK)
                .name("wolf-interp-run".to_owned())
                .spawn_scoped(scope, || {
                    crate::attrs::with_build_target(target, || self.run_on_this_stack())
                })
                .expect("the machine's stack thread must spawn")
                .join()
                // The walk never panics; a panic here is an interpreter bug
                // (`tests/fuzz_smoke.rs` treats it as one) and is propagated
                // rather than turned into a verdict.
                .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
        })
    }

    fn run_on_this_stack(mut self) -> Run {
        let outcome = self.run_main();
        // #255 (wolf-interp#249): a run this machine REFUSED ends the
        // processes it started and has not reaped — the program would have
        // carried on (and signalled or waited them) on the compiler's
        // machines. An exit or a trap is the program's own end and leaves
        // its children as a native process does.
        #[cfg(not(target_family = "wasm"))]
        let ended: Vec<u32> = if matches!(outcome, Outcome::Unsupported(_)) {
            self.children()
                .end_unreaped()
                .into_iter()
                .map(|ended| ended.pid)
                .collect()
        } else {
            Vec::new()
        };
        #[cfg(target_family = "wasm")]
        let ended: Vec<u32> = Vec::new();
        // The root supervisor's teardown (`[conc.task.root]`): every daemon
        // proc still alive is killed per `[conc.proc.kill]`, every remaining
        // task thread is reaped one at a time, and the regions the killed
        // procs owned bulk-free here.
        let leftover = self.shared.sched.shutdown();
        for region in leftover {
            let freed = self.store().free(region);
            self.prov().region_freed(&freed, Span::new(0, 0));
        }
        // Step 4 after step 3 here too (`[mem.region.cap.3]`): the reaper's
        // kills parked their reasons, and they publish once the memory is
        // back. Nothing can observe them at this point — the run is over —
        // but the order is the code's everywhere or it is the code's nowhere.
        self.shared.sched.deliver_pending();
        self.shared.sched.join_all();
        self.drain_sched();
        // The program region is freed last, by the machine: `main`'s caller is
        // the runtime, and `[mem.region.intra.2]` frees at the owner's death.
        let freed = self.store().free(Store::root());
        // `[mem.prov.region]`: freeing a region Disables every tag tree it owns.
        self.prov().region_freed(&freed, Span::new(0, 0));
        let leaks = self.store().leaks();
        let live_cells = self.store().live_cells();
        let host_leaks = self.prov().live_host_allocs();
        let forest = match (
            &*self.shared.forest.lock().expect("forest lock"),
            self.store().assert_forest(),
        ) {
            (Err(broken), _) => Err(broken.clone()),
            (Ok(()), verdict) => verdict,
        };
        // The program region's own wholesale free is the last region event,
        // and the leak assertion is what it leaves behind.
        self.fire(
            Rule::RegionFree,
            Span::new(0, 0),
            format_args!(
                "program exit: {} region(s) created, {} leaked, {} live `shared` cell(s)",
                self.store().created(),
                leaks.len(),
                live_cells.len()
            ),
        );
        self.drain_prov();
        let stdout = std::mem::take(&mut *self.shared.stdout.lock().expect("stdout lock"));
        let trace = std::mem::take(&mut *self.shared.trace.lock().expect("trace lock"));
        let schedule = self.shared.sched.take_trace();
        Run {
            outcome,
            stdout,
            trace,
            leaks,
            live_cells,
            host_leaks,
            forest,
            schedule,
            ended,
        }
    }

    fn run_main(&mut self) -> Outcome {
        let serial = self.mint_frame_serial();
        self.frames.push(Frame {
            module: String::new(),
            serial,
            scopes: vec![Scope::default()],
            row: Vec::new(),
            read_params: Vec::new(),
            mut_params: Vec::new(),
            name: String::new(),
            body: None,
            ret_int: None,
        });

        // Item-level `let`/`var`/`const` evaluate once, in declaration order.
        let bindings = self.shared.program.root().bindings.clone();
        for name in bindings {
            let Some(Def::Binding(binding)) = self.shared.program.lookup("", &name, false).cloned()
            else {
                continue;
            };
            if self.globals.contains_key(&name) {
                // An earlier initializer read it first.
                continue;
            }
            match self.initialize(&name, &binding) {
                Ok(value) => {
                    self.globals.insert(name, Slot::live(value));
                    self.statics_dirty = true;
                }
                Err(signal) => return self.finish(Err(signal)),
            }
        }

        let Some(Def::Fn(main)) = self.shared.program.lookup("", "main", false).cloned() else {
            return Outcome::Unsupported(
                "the program has no `main` in its root module (D32: directory = module)".to_owned(),
            );
        };

        // `fn main(args: List[str])` receives the process arguments; conform-run
        // passes none, which is what `wordcount.lu`'s `check: run(exit=2)`
        // expects to observe.
        let args = if main.params.is_empty() {
            Vec::new()
        } else {
            vec![Value::list(Vec::new(), None, None)]
        };
        let result = self
            .call_fn(&main, "", args, main.span)
            .map(|applied| applied.value);
        self.finish(result)
    }

    /// Evaluates the module initializer of `name` once (`[mem.static.3]`),
    /// refusing by name an initializer that reaches its own item again or
    /// nests past the machine's frame rail (wolf-interp#190: 0.1.46 recursed
    /// until the stack overflowed, SIGABRT and no record).
    fn initialize(&mut self, name: &str, binding: &crate::ast::Binding) -> EResult<Value> {
        if self.initializing.iter().any(|open| open == name) {
            let chain = self
                .initializing
                .iter()
                .map(|open| format!("`{open}`"))
                .collect::<Vec<_>>()
                .join(" -> ");
            return unsupported(format!(
                "the module initializer of `{name}` depends on its own value ({chain} -> \
                 `{name}`): an initializer that needs itself is the compiler's E0705 \
                 ([mem.static.3])"
            ));
        }
        if self.initializing.len() >= 512 {
            return unsupported(
                "module initializers nested past 512 items ([mem.static.3])".to_owned(),
            );
        }
        self.initializing.push(name.to_owned());
        // #255 (wolf-interp#251): a module item's annotation is its term's
        // context, as a local binding's is.
        let value = match binding
            .ty
            .as_ref()
            .and_then(int_of_type)
            .filter(|_| is_int_term(&binding.value))
        {
            Some(ty) => self.eval_int_expected(&binding.value, ty),
            None => self.eval(&binding.value),
        };
        self.initializing.pop();
        let value = complement_adopt(&binding.value, value?, binding.ty.as_ref());
        // #276 (wolf-interp#272): a bare literal initializer takes the item's
        // declared integer type at the item, as a local binding's does — a
        // term already did, through `eval_int_expected` above. Until then a
        // `let SEED: wrapping[u32] = 4294967295` held an untyped literal, so
        // `SEED + 1` was literal arithmetic and met `i32` at its binding
        // (`trap(overflow)`) instead of wrapping to 0. A literal that does
        // not fit is the compiler's E0415; the run's reading is the overflow
        // trap, as for a local `let`.
        match (value, binding.ty.as_ref().and_then(int_of_type)) {
            (Value::Int(v, at), Some(ty)) if at.literal => {
                if ty.holds(v) {
                    Ok(Value::Int(v, ty))
                } else {
                    self.trap(
                        TrapKind::Overflow,
                        Rule::ArithChecked,
                        binding.value.span,
                        format!(
                            "the literal {v} is outside `{}`, the item's type — checked \
                             arithmetic traps in every profile (X3)",
                            ty.name()
                        ),
                        None,
                    )
                }
            }
            (value, _) => Ok(value),
        }
    }

    fn finish(&mut self, result: EResult<Value>) -> Outcome {
        match result {
            Ok(Value::Int(v, _)) => Outcome::Exit(u8::try_from(v.rem_euclid(256)).unwrap_or(0)),
            Ok(Value::Unit) => Outcome::Exit(0),
            Ok(Value::Error(err)) => {
                // `main` returned an error rather than an int. The protocol has
                // no verdict for "returned an error", and the spec does not fix
                // a status; 1 is the conventional one and the divergence, if
                // any, is a stdout/exit comparison the differ will surface.
                self.write_out(&format!("error: {}\n", err.tag));
                Outcome::Exit(1)
            }
            Ok(other) => Outcome::Unsupported(format!(
                "`main` returned {}; the exit status comes from an `int`",
                other.kind()
            )),
            Err(Signal::Trap(trap)) => Outcome::Trap(trap),
            Err(Signal::Ub(finding)) => Outcome::Ub(finding),
            Err(Signal::Unsupported(reason)) => Outcome::Unsupported(reason),
            Err(Signal::Return(value)) => {
                let result = Ok(value);
                self.finish(result)
            }
            Err(Signal::Break(_) | Signal::Continue) => {
                Outcome::Unsupported("`break`/`continue` outside a loop".to_owned())
            }
            Err(Signal::Exit(code)) => Outcome::Exit(code),
            Err(Signal::ProcKilled) => {
                // wolf-interp#228: the root domain was killed because a
                // proc's task found UB, which ends the run with the finding
                // (`[conc.proc.exit]` contains only traps), or met a
                // refusal, which ends it `unsupported`.
                match self.shared.sched.fatal() {
                    Some(sched::TaskEnd::Ub(finding)) => return Outcome::Ub(finding),
                    Some(sched::TaskEnd::Unsupported(reason)) => {
                        return Outcome::Unsupported(reason);
                    }
                    _ => {}
                }
                // `[conc.proc.root]`: the root supervisor's domain is the
                // process. A linked partner's abnormal exit reached it, so
                // the killed-proc sequence runs for every live proc (the
                // scheduler shutdown below is exactly that enumeration) and
                // the process terminates with a nonzero, implementation-
                // specified status — 1 here; conforming tools compare the
                // outcome class, never the number ([conf.trap.exit]).
                self.fire(
                    Rule::ProcRoot,
                    Span::new(0, 0),
                    "the root domain dies: killed-proc sequence for every live proc; nonzero exit",
                );
                Outcome::Exit(1)
            }
        }
    }

    // -- bookkeeping -------------------------------------------------------

    /// wolf-lang `73ea338` env v0: one overlay read (never the host environment).
    pub(crate) fn env_read(&self, name: &str) -> Option<String> {
        self.shared
            .env
            .lock()
            .expect("env lock")
            .get(name)
            .cloned()
            .flatten()
    }

    /// wolf-lang `73ea338` env v0: one overlay write (never the host environment).
    pub(crate) fn env_write(&self, name: &str, value: &str) {
        self.shared
            .env
            .lock()
            .expect("env lock")
            .insert(name.to_owned(), Some(value.to_owned()));
        #[cfg(not(target_family = "wasm"))]
        self.children().overlay(name, Some(value));
    }

    /// #224 (`[os.env.unset]`): one overlay removal — a tombstone, never
    /// the host environment. A child spawned after it does not receive the
    /// name, whether this program set it or the host did.
    pub(crate) fn env_remove(&self, name: &str) {
        self.shared
            .env
            .lock()
            .expect("env lock")
            .insert(name.to_owned(), None);
        #[cfg(not(target_family = "wasm"))]
        self.children().overlay(name, None);
    }

    /// #224 (`[os.proc.exec]`): the bytes this run has printed and not yet
    /// written, written to descriptor 1 before an exec replaces the
    /// process — a live run has written them already. The buffer is
    /// emptied, so a failed exec's record does not carry them twice.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn flush_for_exec(&self) {
        let pending = std::mem::take(&mut *self.shared.stdout.lock().expect("stdout lock"));
        if !self.shared.live_stdout {
            use std::io::Write;
            let mut out = std::io::stdout();
            let _ = out.write_all(&pending);
            let _ = out.flush();
        }
    }

    /// wolf-lang `73ea338` time v0: milliseconds since the process-local monotonic anchor.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn monotonic_ms(&self) -> i128 {
        i128::try_from(self.shared.epoch.elapsed().as_millis()).unwrap_or(i128::MAX)
    }

    /// wolf-lang#804 (`[os.clock.ns]`, wolf-interp#268): the same anchor at
    /// nanoseconds, saturating at the largest `int` (292 years in).
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn monotonic_ns(&self) -> i128 {
        i128::try_from(self.shared.epoch.elapsed().as_nanos())
            .unwrap_or(i128::MAX)
            .min(i128::from(i64::MAX))
    }

    /// Leaves a line in `--trace`, if the trace keeps `rule`. `detail` is
    /// written only then: callers say `format_args!`, not `format!`, so that
    /// a run nobody traces builds no sentence (wolf-interp#476).
    fn fire(&self, rule: Rule, span: Span, detail: impl std::fmt::Display) {
        if self.tracing.keeps(rule) {
            self.write_line(rule, span, &detail);
        }
    }

    /// Apart from [`Machine::fire`], so that the evaluator's own frames do
    /// not carry it.
    #[cold]
    #[inline(never)]
    fn write_line(&self, rule: Rule, span: Span, detail: &dyn std::fmt::Display) {
        #[cfg(test)]
        quiet_trace::wrote();
        self.shared.trace.lock().expect("trace lock").push(format!(
            "{:>6}..{:<6} {} {}",
            span.start, span.end, rule, detail
        ));
    }

    /// Moves the scheduler's decision log into `--trace`, in decision order.
    /// Called after every operation that can schedule, exactly as
    /// [`Machine::drain_prov`] does for the provenance machine.
    fn drain_sched(&mut self) {
        let notes = self.shared.sched.take_notes();
        for (rule, detail) in notes {
            self.fire(rule, Span::new(0, 0), detail);
        }
    }

    /// The forest invariant, re-walked after a mutation of the region graph.
    ///
    /// > After every mutation, a debug assertion re-walks the region graph and
    /// > asserts the forest invariant — O(heap) per store is fine, this is a
    /// > reference interpreter.
    ///
    /// It records rather than panics: a `panic!` in this module is by
    /// definition an interpreter bug (`tests/fuzz_smoke.rs` treats it as one),
    /// and the recorded failure surfaces on [`Run::forest`], which CI asserts
    /// over the whole corpus.
    fn assert_forest(&mut self, span: Span) {
        if self.shared.forest.lock().expect("forest lock").is_err() {
            return;
        }
        let verdict = self.store().assert_forest();
        if let Err(broken) = verdict {
            self.fire(
                Rule::RegionEdgeIso,
                span,
                format_args!("FOREST BROKEN: {broken}"),
            );
            *self.shared.forest.lock().expect("forest lock") = Err(broken);
        }
    }

    /// Moves the provenance machine's rule firings into `--trace`.
    ///
    /// Called after every operation that can produce them, so a `prov` trace
    /// interleaves with the `mem` one in execution order rather than arriving
    /// as a block at the end.
    fn drain_prov(&mut self) {
        let notes = self.prov().take_notes();
        for (rule, span, detail) in notes {
            self.fire(rule, span, detail);
        }
    }

    /// Reports one row of `[mem.ub]` and stops the execution.
    ///
    /// Not a trap: `[proto.record.verdict]` gives UB its own verdict, and
    /// `[proto.record.ub]` makes it the highest-severity divergence class. The
    /// D2 pairing rides along — every report names the optimization the row
    /// licenses, because a UB rule that licenses nothing is one this language
    /// does not have (`[mem.ub.closed]`).
    fn ub<T>(&mut self, finding: UbFinding) -> EResult<T> {
        self.drain_prov();
        self.fire(
            finding.row.rule(),
            finding.span,
            format_args!("§7/{}: {}", finding.row, finding.message),
        );
        self.fire(
            Rule::UbLicensed,
            finding.span,
            format_args!("§7/{} licenses {}", finding.row, finding.row.optimization()),
        );
        for line in &finding.tree {
            self.fire(Rule::ProvTag, finding.span, line);
        }
        self.fire(
            Rule::UbVerdict,
            finding.span,
            format_args!(
                "verdict ub({}) with x-ub-row={}",
                finding.anchor(),
                finding.row
            ),
        );
        Err(Signal::Ub(Box::new(finding)))
    }

    /// A UB row this machine raises without going through the tag tree.
    ///
    /// `alloc` is the allocation the row is *about*, when there is one: the
    /// report then carries the same two-spans-and-tree shape a tag-tree
    /// violation does. §7/T1 is the row with no allocation to name — it is
    /// about the representation of a value, not about a tag — and it says so by
    /// passing `None`.
    fn ub_row<T>(
        &mut self,
        row: UbRow,
        span: Span,
        alloc: Option<prov::AllocId>,
        message: impl Into<String>,
    ) -> EResult<T> {
        // One guard, one statement: two `self.prov()` temporaries in a single
        // expression would deadlock the non-reentrant lock against itself
        // (guard temporaries live to the end of the statement).
        let (tag_span, tree) = match alloc {
            Some(alloc) => {
                let prov = self.prov();
                (prov.alloc(alloc).map(|entry| entry.span), prov.tree(alloc))
            }
            None => (None, Vec::new()),
        };
        let finding = UbFinding {
            row,
            span,
            tag_span,
            message: message.into(),
            tree,
        };
        self.ub(finding)
    }

    /// Runs one provenance-checked access, turning a violation into the verdict.
    fn prov_access(
        &mut self,
        ptr: RawPtr,
        len: usize,
        kind: AccessKind,
        span: Span,
    ) -> EResult<()> {
        // The race detector first (`[conc.mm.race.3]`): raw memory is Tier
        // 3/FFI-reachable, exactly `[conc.mm.race.1]`'s surface, and two tasks
        // with copies of one pointer are the shape that can actually race in
        // this machine.
        if let Some(alloc) = ptr.alloc
            && self.shared.sched.ever_concurrent()
        {
            let lo = usize::try_from(ptr.offset.max(0)).unwrap_or(0);
            let report = self.shared.sched.race_check(
                self.task,
                sched::RaceKey::Alloc(alloc),
                lo,
                lo.saturating_add(len),
                kind == AccessKind::Write,
            );
            self.drain_sched();
            if let Some(report) = report {
                return self.trap(
                    TrapKind::Race,
                    Rule::RaceDetect,
                    span,
                    format!(
                        "data race: this {} of alloc#{alloc} conflicts with an unordered {} by {} \
                         — no happens-before edge orders them ([conc.mm.hb]); detection is exact \
                         at the interleaving this schedule realized",
                        if kind == AccessKind::Write {
                            "write"
                        } else {
                            "read"
                        },
                        if report.other_write { "write" } else { "read" },
                        report.other_task
                    ),
                    None,
                );
            }
        }
        let access = self.prov().access(ptr, len, kind, span);
        match access {
            Ok(()) => {
                self.drain_prov();
                Ok(())
            }
            Err(finding) => self.ub(finding),
        }
    }

    /// The provenance key of a place: the frame keeps two activations of one
    /// local apart, exactly as [`Path`] does — and the task keeps two tasks'
    /// frame 0 apart, because frames are per task (`859df403`). Without the task
    /// component, `ch` in two spawned closures would collide into one tag
    /// tree and mint spurious §7/P1 findings.
    fn place_key(&self, path: &Path) -> String {
        format!("t{}:{}:{path}", self.task, path.frame)
    }

    fn step(&mut self) -> EResult<()> {
        if let Some(host) = &self.shared.script {
            return match host.step() {
                None => Ok(()),
                Some((reason, detail)) => Err(self.script_stop(reason, detail, self.site)),
            };
        }
        let taken = self.shared.steps.fetch_add(1, Ordering::Relaxed);
        let limit = Machine::fuel_limit();
        if taken >= limit {
            return unsupported(format!(
                "the program did not terminate within {limit} evaluation steps"
            ));
        }
        Ok(())
    }

    /// Ends a run under the script host mode, by name. The signal is the
    /// machine's `unsupported`; the reason is the host's to report.
    pub(crate) fn script_stop(
        &self,
        reason: &'static str,
        detail: impl Into<String>,
        span: Span,
    ) -> Signal {
        let detail = detail.into();
        if let Some(host) = &self.shared.script {
            host.set_stop(script::Stop {
                reason,
                detail: detail.clone(),
                site: self.script_site(span),
            });
        }
        Signal::Unsupported(detail)
    }

    /// `span` in the running function's file, for the mode's report.
    fn script_site(&self, span: Span) -> Option<script::Site> {
        let module = self.frames.last().map_or("", |frame| frame.module.as_str());
        script::site(&self.shared.program, module, span)
    }

    /// One builtin call. Under the script host mode this is also where a
    /// refused call is refused and where a turn ends.
    fn call_builtin(&mut self, name: &str, args: Vec<Value>, span: Span) -> EResult<Value> {
        let Some(host) = self.shared.script.clone() else {
            return builtin::call(self, name, args, span);
        };
        if let Some(what) = script::refused(name, &args) {
            return Err(self.script_stop(
                "refused",
                format!("`{name}` is refused: {what} is not granted to this script"),
                span,
            ));
        }
        // A wait that may park, and a sleep, end a turn when they answer; a
        // look at a socket (a deadline of 0) does not.
        let parks = match name {
            "net_wait" => !matches!(args.get(1), Some(Value::Int(0, _))),
            "time_sleep_ms" => matches!(args.first(), Some(Value::Int(ms, _)) if *ms > 0),
            _ => false,
        };
        let answer = builtin::call(self, name, args, span)?;
        let served = !matches!(answer, Value::Error(_));
        // An empty answer brought nothing in: a read of no bytes never asks
        // the socket.
        let empty = match &answer {
            Value::Str(text) => text.is_empty(),
            Value::List(items, _, _) => items.is_empty(),
            _ => false,
        };
        // A read or an accept whose own deadline passed waited as a wait
        // does.
        let expired = matches!(&answer, Value::Error(e) if e.tag == "timeout");
        let input = match name {
            "net_read" | "net_read_bytes" => expired || (served && !empty),
            "net_accept" => expired || served,
            _ => served && parks,
        };
        if input {
            host.next_turn();
        }
        let over = match name {
            "net_wait" if served && parks && !empty => host.found_ready(),
            "net_wait" if served && parks => {
                host.progressed();
                None
            }
            "net_read" | "net_read_bytes" | "net_accept" if input => {
                host.progressed();
                None
            }
            "net_write" | "net_write_bytes" | "net_write_some" | "net_writev"
            | "net_writev_head" | "net_close"
                if served =>
            {
                host.progressed();
                None
            }
            _ => None,
        };
        match over.or_else(|| host.clock()) {
            None => Ok(answer),
            Some((reason, detail)) => Err(self.script_stop(reason, detail, span)),
        }
    }

    fn trap<T>(
        &mut self,
        kind: TrapKind,
        rule: Rule,
        span: Span,
        message: impl Into<String>,
        secondary: Option<(Span, String)>,
    ) -> EResult<T> {
        let message = message.into();
        self.fire(
            Rule::TrapVocabulary,
            span,
            format_args!("{kind}: {message}"),
        );
        if let Some(host) = &self.shared.script {
            host.set_fault(self.script_site(span));
        }
        Err(Signal::Trap(Box::new(Trap {
            kind,
            rule,
            span,
            secondary,
            message,
            program_message: None,
        })))
    }

    fn frame(&self) -> usize {
        self.frames.len() - 1
    }

    fn push_scope(&mut self) {
        let held = self.access.len();
        if let Some(frame) = self.frames.last_mut() {
            frame.scopes.push(Scope {
                held,
                ..Scope::default()
            });
        }
    }

    fn pop_scope(&mut self) {
        self.pop_scope_escaping(&[]);
    }

    /// As [`Machine::pop_scope`], naming the regions whose values are LEAVING
    /// the scope — on a block's tail, a `return`, or a `break` value.
    ///
    /// A region is an affine first-class value (X4, `[mem.region.create.2]`)
    /// and a return is a move: the escaping value carries the handle out, so
    /// teardown must not free the region under it — the adopting binding owns
    /// it now (wolf_mem's ret-region shape; wolf-interp#35). Only the
    /// region *value* transfers this way: a container merely allocated in a
    /// dying region does not carry its home out, and the freed-home fault
    /// (#25) still fires on any later access — `region_escape_local.lu` and
    /// its family trap exactly as before.
    fn pop_scope_escaping(&mut self, escapes: &[RegionId]) {
        let Some(frame) = self.frames.last_mut() else {
            return;
        };
        let Some(scope) = frame.scopes.pop() else {
            return;
        };
        // A borrow's dynamic extent ends at its binding's death
        // (`[mem.tier0.borrow.1]`).
        let extra = self.access.len().saturating_sub(scope.held);
        self.access.release(extra);
        self.reclaim(&scope, escapes);
        self.prov().prune();
    }

    /// The region ids riding out of a scope on its result value — the input
    /// to [`Machine::pop_scope_escaping`]. `Ok` is a block tail; `Return` and
    /// `Break` carry values across scopes the same way. Every other signal
    /// carries no user value, so nothing escapes on it.
    fn escaping_regions(result: &EResult<Value>) -> Vec<RegionId> {
        let value = match result {
            Ok(value) | Err(Signal::Return(value) | Signal::Break(value)) => value,
            Err(_) => return Vec::new(),
        };
        let mut refs = Vec::new();
        region::references(value, &mut refs);
        refs.into_iter()
            .filter_map(|granule| match granule {
                Ref::Region(id) => Some(id),
                _ => None,
            })
            .collect()
    }

    /// Scope-exit reclamation: the Tier-1 and Tier-2 half of `[mem.shared.drop]`.
    ///
    /// The bindings that die here are swept in reverse declaration order (LIFO,
    /// `[mem.shared.drop.1]`), *after* the scope's `defer`/`errdefer` have run.
    /// Two deliberate approximations, both recorded in
    /// `docs/approximation-contract.md`:
    ///
    /// - **Scope exit, not last use.** `[mem.region.intra.2]` frees at "the last
    ///   use of the region value" and `[mem.shared.drop.2]` reclaims
    ///   destructor-free values "any time after their last use". Both are
    ///   explicitly unobservable *except* through destructor timing, and this
    ///   machine has no user destructors to time — `[mem.shared.drop.1]`'s
    ///   scope-exit point is therefore the only observable one, and it is the
    ///   one implemented.
    /// - **Function parameters are not swept.** A `read`-mode argument copies
    ///   its value under MVS, so sweeping a parameter could free a region the
    ///   caller still owns. Declining to sweep leaks (defined and safe,
    ///   `[mem.ub.defined]`); sweeping would fault wrongly, and the
    ///   approximation direction forbids that.
    fn reclaim(&mut self, scope: &Scope, escapes: &[RegionId]) {
        for (name, slot) in scope.locals.iter().rev() {
            if !slot.is_live() {
                // Moved out: its new owner is responsible for it.
                continue;
            }
            let mut refs = Vec::new();
            region::references(&slot.value, &mut refs);
            for granule in refs {
                match granule {
                    Ref::Region(id) if escapes.contains(&id) => {
                        // The scope's result value carries this region out:
                        // the affine handle moves with it (X4, a return is a
                        // move — `[mem.region.create.2]`; wolf-interp#35).
                        // The adopting binding frees it at ITS death instead.
                        self.fire(
                            Rule::RegionAffine,
                            Span::new(0, 0),
                            format_args!(
                                "`{name}` moved out with the scope's value: the affine region \
                                 transfers instead of being freed"
                            ),
                        );
                    }
                    Ref::Region(id) => {
                        let freed = self.store().free(id);
                        self.prov().region_freed(&freed, Span::new(0, 0));
                        if !freed.is_empty() && self.tracing.keeps(Rule::RegionFree) {
                            let detail = format!(
                                "`{name}` dies: {} freed wholesale",
                                freed
                                    .iter()
                                    .map(|id| self.store().label(*id))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            );
                            self.fire(Rule::RegionFree, Span::new(0, 0), detail);
                        }
                    }
                    Ref::Shared(cell) => {
                        if self.store().release(cell) {
                            self.fire(
                                Rule::SharedDrop,
                                Span::new(0, 0),
                                format_args!("`{name}` dies: shared#{cell} released its payload"),
                            );
                        } else {
                            self.fire(
                                Rule::SharedRc,
                                Span::new(0, 0),
                                format_args!(
                                    "`{name}` dies: shared#{cell} strong count decremented"
                                ),
                            );
                        }
                    }
                    Ref::Weak(cell) => {
                        self.store().drop_weak(cell);
                        self.fire(
                            Rule::SharedWeak,
                            Span::new(0, 0),
                            format_args!("`{name}` dies: weak#{cell} dropped, nothing released"),
                        );
                    }
                    // Pools and handles are storage *in* a region; the region's
                    // wholesale free is what reclaims them.
                    Ref::Pool(_) | Ref::Handle(_) => {}
                }
            }
        }
    }

    fn declare(&mut self, name: &str, slot: Slot) {
        let home = self.current_region();
        if let Some(frame) = self.frames.last_mut()
            && let Some(scope) = frame.scopes.last_mut()
        {
            scope.locals.push((name.to_owned(), slot));
            scope.homes.push(home);
            scope.known.push((name.to_owned(), None));
        }
        self.trace_declare(name);
    }

    /// Records what the live binding of `name` statically holds (#168): the
    /// innermost scope's last entry for the name, which `declare` just
    /// pushed.
    fn set_known(&mut self, name: &str, known: crate::rowmatch::Known) {
        if let Some(frame) = self.frames.last_mut()
            && let Some(scope) = frame.scopes.last_mut()
            && let Some((_, slot)) = scope.known.iter_mut().rev().find(|(n, _)| n == name)
        {
            *slot = Some(Arc::new(known));
        }
    }

    /// What the live binding of `name` statically holds, innermost scope
    /// first (#168).
    fn known_of(&self, name: &str) -> Option<crate::rowmatch::Known> {
        let frame = self.frames.last()?;
        frame
            .scopes
            .iter()
            .rev()
            .find_map(|scope| scope.known.iter().rev().find(|(n, _)| n == name))
            .and_then(|(_, known)| known.as_deref().cloned())
    }

    /// The declared row of the `fn` a call's path names, unless a local
    /// shadows the name (`[type.row.match]`'s static reader, #168).
    fn callee_row(&self, path: &crate::ast::Path) -> Option<crate::rowmatch::RowTy> {
        if path.is_single() && self.local_exists(&path.segments[0].name) {
            return None;
        }
        let module = self
            .frames
            .last()
            .map(|f| f.module.as_str())
            .unwrap_or_default();
        crate::rowmatch::callee_row(&self.shared.program, module, path)
    }

    /// What an expression is statically known to hold, read as `sema` reads
    /// it (#168): the same reader, with this frame's locals and module.
    fn static_known(&self, expr: &Expr) -> Option<crate::rowmatch::Known> {
        let locals = |name: &str| self.known_of(name);
        let callee = |path: &crate::ast::Path| self.callee_row(path);
        crate::rowmatch::known_of_expr(expr, &locals, &callee)
    }

    /// The row a `match` scrutinee statically carries — `Some` exactly when
    /// the match is a row match under `[type.row.match]` (#168).
    fn static_fallible(&self, expr: &Expr) -> Option<crate::rowmatch::RowTy> {
        match self.static_known(expr)? {
            crate::rowmatch::Known::Fallible(row) => Some(row),
            crate::rowmatch::Known::Map { .. } => None,
        }
    }

    /// Did the innermost scope bind anything a copy would forge?
    ///
    /// The arm boundary's question (lupin 0.1.20): a `match` arm takes its whole
    /// scrutinee exactly when its pattern bound a non-`Copy` piece, so the
    /// answer is read off what the arm's own scope now holds — every binder,
    /// shorthand field and `@` name the pattern declared, and nothing else.
    /// The same `is_copy` line `consume_place` draws, asked of the bindings
    /// rather than of the source.
    fn scope_bound_a_non_copy(&self) -> bool {
        self.frames.last().is_some_and(|frame| {
            frame
                .scopes
                .last()
                .is_some_and(|scope| scope.locals.iter().any(|(_, slot)| !is_copy(&slot.value)))
        })
    }

    fn local_exists(&self, name: &str) -> bool {
        self.frames.last().is_some_and(|frame| {
            frame
                .scopes
                .iter()
                .any(|scope| scope.locals.iter().any(|(n, _)| n == name))
        })
    }

    /// The slot a path denotes, if the path is well-formed against the current
    /// state. `None` means "no such place", which the caller turns into a
    /// sema-lite gap rather than a trap.
    fn slot_at(&mut self, path: &Path) -> Option<SlotRef<'_>> {
        self.look(path).map(|(slot, _)| slot)
    }

    /// [`slot_at`](Machine::slot_at), for a write.
    fn slot_mut(&mut self, path: &Path) -> Option<SlotMut<'_>> {
        self.resolve(path).map(|(slot, _)| slot)
    }

    /// The slot a path denotes, plus the *earliest* move along the way.
    ///
    /// The second half is the whole of "reads of `Moved` trap": `a` moving out
    /// makes `a.x` unreadable too, because `a.x`'s storage went with it, and
    /// the fault has to name the move site that actually happened rather than
    /// the leaf's own state.
    ///
    /// Looking changes nothing, so a list that something else holds too is
    /// not duplicated on the way (wolf-interp#464).
    fn look(&mut self, path: &Path) -> Option<(SlotRef<'_>, slot::FirstMove)> {
        if path.frame == usize::MAX {
            self.statics_dirty = true;
        }
        let mut slot = self.base_slot(path)?;
        let mut moved = match slot.state {
            SlotState::Moved(at) => Some((at, 0usize)),
            SlotState::Live => None,
        };
        for (depth, step) in path.projections.iter().enumerate() {
            if let (Value::PoolRef(pool), Proj::Pool(handle)) = (&slot.value, step) {
                let rest = &path.projections[depth + 1..];
                let store = &self.shared.store;
                let (place, moved) = slot::enter_pool(store, *pool, *handle, rest, moved, depth)?;
                return Some((SlotRef::Pool(place), moved));
            }
            slot = slot::project(slot, step)?;
            if moved.is_none()
                && let SlotState::Moved(at) = slot.state
            {
                moved = Some((at, depth + 1));
            }
        }
        Some((SlotRef::Local(slot), moved))
    }

    /// [`look`](Machine::look), for a write: every shared list on the way is
    /// duplicated first (#28), so value semantics are exactly the plain
    /// `Vec`'s.
    fn resolve(&mut self, path: &Path) -> Option<(SlotMut<'_>, slot::FirstMove)> {
        let mut slot: &mut Slot = if path.frame == usize::MAX {
            self.statics_dirty = true;
            self.globals.get_mut(&path.base)?
        } else {
            let frame = self.frames.get_mut(path.frame)?;
            let mut found = None;
            for scope in frame.scopes.iter_mut().rev() {
                // `rposition`: a second `let x` in the same scope *shadows* the
                // first, so the latest entry is the one every later read and
                // write means (`upstream/corpus/typecheck/let_shadow_var_ok.lu`
                // pins this).
                if let Some(index) = scope.locals.iter().rposition(|(n, _)| *n == path.base) {
                    found = Some(&mut scope.locals[index].1);
                    break;
                }
            }
            found?
        };

        let mut moved = match slot.state {
            SlotState::Moved(at) => Some((at, 0usize)),
            SlotState::Live => None,
        };
        for (depth, step) in path.projections.iter().enumerate() {
            if let (Value::PoolRef(pool), Proj::Pool(handle)) = (&slot.value, step) {
                let rest = &path.projections[depth + 1..];
                let store = &self.shared.store;
                let (place, moved) = slot::enter_pool(store, *pool, *handle, rest, moved, depth)?;
                return Some((SlotMut::Pool(place), moved));
            }
            slot = slot::project_mut(slot, step)?;
            if moved.is_none()
                && let SlotState::Moved(at) = slot.state
            {
                moved = Some((at, depth + 1));
            }
        }
        Some((SlotMut::Local(slot), moved))
    }

    /// Checks a new access against everything currently held
    /// (`[mem.tier0.excl.1]`).
    fn check_access(&mut self, path: &Path, access: Access, span: Span) -> EResult<()> {
        self.check_access_as(path, access, Reach::Access, span)
    }

    /// [`check_access`](Machine::check_access) for an access that reaches
    /// as `reach` — a read lend into the call being evaluated, or a local
    /// borrow — which a pending `mut` claim meets where an ordinary read
    /// does not ([`Reach`]).
    fn check_access_as(
        &mut self,
        path: &Path,
        access: Access,
        reach: Reach,
        span: Span,
    ) -> EResult<()> {
        if let Some(held) = self.access.conflict_as(path, access, reach) {
            let (held_path, held_access, held_span, held_why) =
                (held.path.to_string(), held.access, held.span, held.why);
            // the iteration-claim ruling: the `for` loop's read claim makes mutation during
            // iteration THIS trap — one rule, two enforcement modes (wolfgang's
            // static E1013, `[conf.trap.map]`'s E1013 row here). The message
            // teaches what the fix-it teaches: collect-then-apply, or the
            // index loop.
            if held_why == HeldWhy::Iteration {
                return self.trap(
                    TrapKind::Exclusivity,
                    Rule::Exclusivity,
                    span,
                    format!(
                        "`{path}` is mutated while a `for` loop iterates `{held_path}`: the loop \
                         holds a read claim on the container for its whole extent (D40; \
                         wolfgang's E1013) — collect the changes and apply them after the loop, \
                         or use an index loop"
                    ),
                    Some((
                        held_span,
                        format!("the `for` loop's read claim on `{held_path}`"),
                    )),
                );
            }
            let rule = if path.projections.is_empty() && held_path == path.to_string() {
                Rule::Exclusivity
            } else {
                Rule::PathDisjoint
            };
            return self.trap(
                TrapKind::Exclusivity,
                rule,
                span,
                format!(
                    "`{path}` is accessed as `{access}` while `{held_path}` is held as `{held_access}`; \
                     the paths conflict"
                ),
                Some((held_span, format!("`{held_path}` held here"))),
            );
        }
        Ok(())
    }

    /// A path names slots by identity, never by a cached address. Recheck every
    /// pool hop at the actual access, including a store after its RHS ran.
    fn check_pool_path(&mut self, path: &Path, writing: bool, span: Span) -> EResult<()> {
        for step in &path.projections {
            let Proj::Pool(handle) = step else {
                continue;
            };
            self.check_pool_region(handle.pool, span, writing)?;
            let life = self
                .store()
                .slot(handle.pool, handle.index, handle.generation)
                .map(|s| s.life);
            match life {
                None => return self.stale_handle(*handle, span),
                Some(region::SlotLife::Reserved) if writing => {
                    return unsupported(
                        "Pool place store to reserved storage requires init".to_owned(),
                    );
                }
                Some(region::SlotLife::Reserved) => {
                    return self.uninitialized_pool_slot(*handle, span);
                }
                _ => {}
            }
            self.race_check_pool(handle.pool, handle.index, writing, span)?;
            self.fire(
                Rule::HandleAccess,
                span,
                format_args!(
                    "pool#{}[{}] {}",
                    handle.pool,
                    handle.index,
                    if writing { "write" } else { "read" }
                ),
            );
        }
        Ok(())
    }

    /// Reads through a path: exclusivity first, then the slot's own state.
    fn read_path(&mut self, path: &Path, span: Span) -> EResult<Value> {
        self.read_claim(path, span)?;
        match self.look(path) {
            Some((slot, _)) => Ok(slot.value.clone()),
            // `read_claim` already answered for the place; it cannot vanish
            // between the claim and the copy.
            None => unsupported(format!("`{path}` does not denote a place at run time")),
        }
    }

    /// `[mem.model.place.elem]` 1(c) (wolffe-lang/wolf-lang#472, ruled A):
    /// "an index step and a member step on the same container: `xs[i]` and
    /// `xs.len`, whatever `i` is — an element is never the container's
    /// header." A member that is not a stored field (`xs.len`, `m.len`) is
    /// read off its container, and through 0.1.41 that read checked the
    /// CONTAINER against what was held, so `bump(mut xs[0], xs.len)` met
    /// `xs[0]` as a prefix and trapped. The member's own path — the parent
    /// with a `Field` step — is what the read touches, and `Proj::may_equal`
    /// (`place.rs`) already keeps a field step apart from an index or key
    /// step. The header METHODS (`count()`, `is_empty()`, `len()`) ask it the
    /// same question with their own name as the member (#154,
    /// wolffe-lang/wolf-lang#474).
    ///
    /// `Some(value)` when a claim is held somewhere under `parent`'s binding
    /// and none of them conflicts with the member: the parent's value, read
    /// with every other part of a read (the `Moved` trap, the freed-region
    /// fault, the rule fire, the provenance read) exactly as before. `None`
    /// everywhere else — no claim on the binding, or one the member meets
    /// too (the whole container, a prefix, the element whose member it is)
    /// — and the caller reads the parent as it always did, so every trap
    /// that stays a trap keeps its record byte for byte.
    fn read_header(&mut self, parent: &Path, member: &str, span: Span) -> EResult<Option<Value>> {
        let binding = Path::local(parent.frame, parent.base.clone());
        if self.access.conflict(&binding, Access::Shared).is_none() {
            return Ok(None);
        }
        let header = parent.clone().project(Proj::Field(member.to_owned()));
        if self.access.conflict(&header, Access::Shared).is_some() {
            return Ok(None);
        }
        if let Some(sibling) = self.access.disjoint_sibling(&header) {
            self.fire(
                Rule::ExclusivityDisjoint,
                span,
                format_args!(
                    "`{header}` and `{}` are disjoint places: an element is never the \
                     container's header",
                    sibling.path
                ),
            );
        }
        self.read_claim_checked(parent, span)?;
        match self.look(parent) {
            Some((slot, _)) => Ok(Some(slot.value.clone())),
            None => unsupported(format!("`{parent}` does not denote a place at run time")),
        }
    }

    /// Whether `place.method(args)`, spelled bare, reads only the receiver's
    /// header: `len`, `count` or `is_empty`, with no argument, on a place
    /// holding a `List` or a `Map` (the ruling of 2026-09-30 on
    /// wolffe-lang/wolf-lang#474 and wolffe-lang/wolf-interp#149). The NAME
    /// alone is not enough: an impl method called `count` takes the whole
    /// `self`, and a `str`'s `count` takes a needle.
    fn header_read(
        &mut self,
        place: &Path,
        method: &str,
        mode: Option<ParamMode>,
        args: &[Arg],
    ) -> bool {
        mode.is_none()
            && args.is_empty()
            && matches!(method, "len" | "count" | "is_empty")
            && self.slot_at(place).is_some_and(|slot| {
                matches!(
                    &slot.value,
                    Value::List(..) | Value::Map(..) | Value::PoolRef(_)
                )
            })
    }

    /// Everything a read of `path` *does* — the exclusivity check, the
    /// `Moved` trap, the rule fire, the provenance access — with the copy of
    /// the value left out.
    ///
    /// [`read_path`] is this plus the copy. Splitting them is what lets a
    /// method receiver be **lent** rather than copied (issue #24): the read
    /// is charged at exactly the moment and in exactly the order it always
    /// was, but a `List` receiver need not be deep-copied to be handed to
    /// `List.push`. See [`Machine::lend_path`].
    fn read_claim(&mut self, path: &Path, span: Span) -> EResult<()> {
        self.check_access(path, Access::Shared, span)?;
        self.read_claim_checked(path, span)
    }

    /// [`read_claim`](Machine::read_claim) after its exclusivity check: the
    /// `Moved` trap, the freed-region fault, the rule fire and the provenance
    /// read. A member read ([`Machine::read_header`]) makes its exclusivity
    /// check on the member's own path and the rest of the read here.
    fn read_claim_checked(&mut self, path: &Path, span: Span) -> EResult<()> {
        self.check_pool_path(path, false, span)?;
        let resolved = self.look(path).map(|(_, moved)| moved);
        match resolved {
            None => unsupported(format!("`{path}` does not denote a place at run time")),
            Some(None) => {
                // #25: any access through a container whose home region was
                // freed wholesale faults, with the region named. Only
                // `Freed` — a live (or frozen) home reads clean, and the
                // `Moved` arm below still owns moved slots: home is not
                // identity, moves stay moves.
                if let Some(freed) = self.freed_region_on_read(path) {
                    return self.region_freed_fault(&format!("`{path}`"), freed, span);
                }
                self.fire(Rule::PlacePath, span, format_args!("read `{path}`"));
                self.trace_touch(path);
                self.access_place(path, AccessKind::Read, span)
            }
            Some(Some((moved_at, depth))) => {
                // Name the path that actually moved, which may be a *prefix* of
                // the one being read: moving `p.x` is what makes `p.x.n`
                // unreadable, and blaming `p.x.n` would send the reader to the
                // wrong line.
                let moved_path = prefix(path, depth);
                self.trap(
                    TrapKind::UseAfterMove,
                    Rule::UseAfterMove,
                    span,
                    format!("`{path}` was moved out and is uninitialized here"),
                    Some((moved_at, format!("`{moved_path}` moved here"))),
                )
            }
        }
    }

    /// Takes a lent receiver's value out of its slot, leaving [`Value::Unit`]
    /// behind for the duration of the call.
    ///
    /// The placeholder is unobservable: a receiver is only lent when it is a
    /// builtin container (`List`, `Map`, `str`), those dispatch to
    /// [`builtin::method`] and never to an impl block ([`Machine::method_of`]
    /// answers only for `Value::Struct`), and no container arm of
    /// `builtin::method` re-enters the machine. The arguments have already
    /// been evaluated by this point, so `xs.push(xs.len)` read `xs` through
    /// its parent while the value was still home.
    ///
    /// The slot's [`SlotState`] is deliberately untouched: lending is not
    /// moving. A receiver whose slot is `Moved` still lends its bytes, exactly
    /// as the copy path would have copied them.
    fn lend_path(&mut self, path: &Path) -> Value {
        match self.resolve(path) {
            Some((mut slot, _)) => std::mem::replace(&mut slot.value, Value::Unit),
            None => Value::Unit,
        }
    }

    /// Ends a lend that did not change the value: the bytes go back where they
    /// came from, and *nothing else happens*. `[mem.region.freeze.4]` (issue
    /// #20) says a method that only read its receiver performed a read, so
    /// there is no write to check, to guard against a freeze, or to fire.
    fn restore_lent(&mut self, path: &Path, value: Value) {
        if let Some((mut slot, _)) = self.resolve(path) {
            slot.value = value;
        }
    }

    /// Whether [`write_path`](Machine::write_path) would fault *before* it
    /// stored — the three guards it consults ahead of touching the slot.
    ///
    /// Pure: it reports, it never fires or traps. A lend is only taken when
    /// this is false, which is what keeps the lend honest. `write_path`
    /// faults before it writes, so on a faulting write-back the receiver has
    /// to survive the call intact — and a lend, having handed the value to
    /// the method, cannot produce the old one again. Asking first costs three
    /// cheap lookups; being wrong would cost a wrong program.
    fn writeback_would_trap(&self, path: &Path) -> bool {
        self.read_param_write(path).is_some()
            || self.access.conflict(path, Access::Exclusive).is_some()
            || self.write_refusal(path).is_some()
    }

    /// Moves out of a path: the source place becomes uninitialized
    /// (`[mem.tier0.move.1]`).
    fn move_path(&mut self, path: &Path, span: Span) -> EResult<Value> {
        self.move_path_by(path, span, MoveBy::Plain)
    }

    /// [`move_path`](Machine::move_path), naming the spelling that moved the
    /// place for the place trace (#195). The spelling decides nothing here.
    fn move_path_by(&mut self, path: &Path, span: Span, by: MoveBy) -> EResult<Value> {
        self.check_access(path, Access::Exclusive, span)?;
        self.check_pool_path(path, true, span)?;
        let moved = match self.look(path).map(|(_, moved)| moved) {
            None => {
                return unsupported(format!("`{path}` does not denote a place at run time"));
            }
            Some(moved) => moved,
        };
        if let Some((moved_at, depth)) = moved {
            let moved_path = prefix(path, depth);
            return self.trap(
                TrapKind::UseAfterMove,
                Rule::UseAfterMove,
                span,
                format!("`{path}` was already moved out"),
                Some((moved_at, format!("`{moved_path}` moved here"))),
            );
        }
        // #25: a move reads the value out, so a `Freed` home faults exactly
        // as a read does — after the `Moved` check above, which keeps moves
        // moves (home is not identity).
        if let Some(freed) = self.freed_region_on_read(path) {
            return self.region_freed_fault(&format!("`{path}`"), freed, span);
        }
        // A move hands the whole value on: one holding a moved part is a
        // read of that part (wolf-interp#143).
        if self.parts_moved() {
            let found = self.moved_part_at(path);
            self.moved_part_trap(found, Some(path), span)?;
        }
        let Some((mut slot, _)) = self.resolve(path) else {
            return unsupported(format!("`{path}` does not denote a place at run time"));
        };
        let value = slot.take_value(span);
        drop(slot);
        self.note_part_moved(path);
        self.trace_move(path, by, span);
        self.fire(Rule::Move, span, format_args!("move out of `{path}`"));
        // A move ends the captured place's life as surely as a write ends
        // its loan (#36): the generation advances either way.
        self.note_captured_write(path, span);
        Ok(value)
    }

    /// Records that `path`, when it names a PART of a value, has been left
    /// moved-out, or holds a value that has a part missing — from here on a
    /// whole read must search what it reads, and the lists `path` lies in
    /// are the ones to search (wolf-interp#465).
    fn note_part_moved(&mut self, path: &Path) {
        if path.projections.is_empty() {
            return;
        }
        self.shared
            .parts_moved
            .store(true, std::sync::atomic::Ordering::Relaxed);
        for depth in 0..path.projections.len() {
            if let Some(mut slot) = self.slot_mut(&prefix(path, depth))
                && let Value::List(items, _, _) = &mut slot.value
            {
                slot::own(items).gap = true;
            }
        }
    }

    /// Whether `value` is on its way into a place with a part missing: what a
    /// `mut` parameter or receiver can be when it is written back.
    fn lacks_a_part(&self, value: &Value) -> bool {
        self.parts_moved() && moved_part(value).is_some()
    }

    /// `[mem.tier0.move.2]` for a WHOLE read (wolf-interp#143): a value that
    /// holds a moved part — an element, a field, a map value — hands that
    /// part on with it, so reading the value whole is a read of the moved
    /// part and traps `use-after-move` at the whole read, naming the part
    /// and its move site. `whole` names the value read (`None` for a value
    /// picked out of another value, which has no path of its own).
    ///
    /// Cost: nothing until the program first leaves a part moved-out (one
    /// atomic load); after that a walk of the value's slots, except those of
    /// a list that never lost a part.
    fn pool_moved_part(&self, pool: region::PoolId) -> Option<(Vec<Proj>, Span)> {
        let store = self.store();
        let pool = store.pool(pool)?;
        pool.slots.iter().enumerate().find_map(|(index, slot)| {
            if slot.life != region::SlotLife::Live {
                return None;
            }
            let step = Proj::Pool(HandleValue {
                pool: pool.id,
                index,
                generation: slot.generation,
            });
            match slot.state {
                SlotState::Moved(at) => Some((vec![step], at)),
                SlotState::Live => moved_part(&slot.value).map(|(mut steps, at)| {
                    steps.insert(0, step);
                    (steps, at)
                }),
            }
        })
    }

    fn moved_part_at(&mut self, path: &Path) -> Option<(Vec<Proj>, Span)> {
        let (found, pool) = self.look(path).map(|(slot, _)| {
            (
                moved_part(&slot.value),
                match &slot.value {
                    Value::PoolRef(id) => Some(*id),
                    _ => None,
                },
            )
        })?;
        found.or_else(|| pool.and_then(|pool| self.pool_moved_part(pool)))
    }

    fn check_whole(&mut self, value: &Value, whole: Option<&Path>, span: Span) -> EResult<()> {
        if !self.parts_moved() {
            return Ok(());
        }
        let found = match value {
            Value::PoolRef(pool) => self.pool_moved_part(*pool),
            _ => moved_part(value),
        };
        self.moved_part_trap(found, whole, span)
    }

    fn parts_moved(&self) -> bool {
        self.shared
            .parts_moved
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The trap [`check_whole`](Machine::check_whole) raises for the part it
    /// found, if it found one.
    fn moved_part_trap(
        &mut self,
        found: Option<(Vec<Proj>, Span)>,
        whole: Option<&Path>,
        span: Span,
    ) -> EResult<()> {
        let Some((steps, moved_at)) = found else {
            return Ok(());
        };
        let (message, label) = match whole {
            Some(whole) => {
                let mut part = whole.clone();
                part.projections.extend(steps);
                (
                    format!(
                        "`{whole}` is read whole, and `{part}` was moved out of it and is \
                         uninitialized here"
                    ),
                    format!("`{part}` moved here"),
                )
            }
            None => {
                let steps: String = steps.iter().map(ToString::to_string).collect();
                (
                    format!(
                        "this value is read whole, and its part `{steps}` was moved out and is \
                         uninitialized here"
                    ),
                    format!("`{steps}` moved here"),
                )
            }
        };
        self.trap(
            TrapKind::UseAfterMove,
            Rule::UseAfterMove,
            span,
            message,
            Some((moved_at, label)),
        )
    }

    /// A whole read through a path: [`read_path`](Machine::read_path), then
    /// [`check_whole`](Machine::check_whole) on what it read.
    fn read_whole(&mut self, path: &Path, span: Span) -> EResult<Value> {
        let value = self.read_path(path, span)?;
        self.check_whole(&value, Some(path), span)?;
        Ok(value)
    }

    /// Has any region ever been freed or frozen? While false, no home
    /// consult can fault, and the per-access walks skip themselves — the
    /// bounded perf tax the `859a23b9` acceptance pins.
    fn region_teeth(&self) -> bool {
        self.shared
            .region_teeth
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The slot `path`'s base binding currently holds, if it denotes one.
    fn base_slot(&self, path: &Path) -> Option<&Slot> {
        if path.frame == usize::MAX {
            self.globals.get(&path.base)
        } else {
            let frame = self.frames.get(path.frame)?;
            frame.scopes.iter().rev().find_map(|scope| {
                scope
                    .locals
                    .iter()
                    .rev()
                    .find(|(n, _)| *n == path.base)
                    .map(|(_, slot)| slot)
            })
        }
    }

    /// Walks the containers a `path` access touches — the base binding's
    /// value, then every projection target in turn — calling `visit` with
    /// the home of each one that carries a home (`Value::home`: structs
    /// since `7730fc52`, lists since `859a23b9`/#25). The walk stops early when `visit`
    /// answers, so the cost is one Vec-indexed region lookup per container
    /// the ACCESS actually reaches, never per element.
    ///
    /// `include_target` says whether the *resolved* value's own home counts.
    /// A read copies the resolved value itself, so it does; a write replaces
    /// the resolved slot's value and touches only the containers ABOVE it,
    /// so it does not — which is also what keeps rebinding the base (no
    /// projections) legal: such a write visits nothing.
    fn walk_homes<T>(
        &self,
        path: &Path,
        include_target: bool,
        mut visit: impl FnMut(RegionId) -> Option<T>,
    ) -> Option<T> {
        if path
            .projections
            .iter()
            .any(|step| matches!(step, Proj::Pool(_)))
        {
            // Collect while the store is guarded, then release it before a
            // visitor consults region state (and therefore locks the store).
            let store = self.store();
            let mut current = self.base_slot(path);
            let mut homes = Vec::new();
            for step in &path.projections {
                let Some(slot) = current else {
                    break;
                };
                homes.extend(slot.value.home());
                current = match (&slot.value, step) {
                    (Value::PoolRef(pool), Proj::Pool(handle)) if *pool == handle.pool => {
                        homes.extend(store.pool_region(*pool));
                        store
                            .slot(*pool, handle.index, handle.generation)
                            .map(|slot| &slot.payload)
                    }
                    _ => slot::project(slot, step),
                };
            }
            if include_target && let Some(slot) = current {
                homes.extend(slot.value.home());
            }
            drop(store);
            return homes.into_iter().find_map(visit);
        }
        let mut current: Option<&Slot> = self.base_slot(path);
        for step in &path.projections {
            let slot = current?;
            if let Some(id) = slot.value.home()
                && let Some(answer) = visit(id)
            {
                return Some(answer);
            }
            current = match (&slot.value, step) {
                (Value::Struct { fields, .. }, Proj::Field(name)) => {
                    fields.iter().find(|(f, _)| f == name).map(|(_, slot)| slot)
                }
                (Value::Tuple(items), Proj::Index(i)) => {
                    usize::try_from(*i).ok().and_then(|index| items.get(index))
                }
                (Value::List(items, _, _), Proj::Index(i)) => {
                    usize::try_from(*i).ok().and_then(|index| items.get(index))
                }
                (Value::Map(pairs, _), Proj::Key(key)) => pairs
                    .iter()
                    .find(|(k, _)| key.names(k))
                    .map(|(_, slot)| slot),
                _ => None,
            };
        }
        if include_target
            && let Some(slot) = current
            && let Some(id) = slot.value.home()
        {
            return visit(id);
        }
        None
    }

    /// The first region a write through `path` would reach into whose state
    /// refuses the write: `Freed` first (#25's write arm — the storage died
    /// with the region, `[mem.region.intra.2]`), then `Frozen`
    /// (`[mem.region.freeze.1]` — the value-path half of the check the
    /// granule paths already run). Rebinding the base (no projections)
    /// replaces what the *binding* holds and touches no region storage, so
    /// it passes. The walk stops where the value tree does: a path that
    /// grows a map key still writes through every container above the
    /// growth point.
    fn write_refusal(&self, path: &Path) -> Option<(RegionId, RegionState)> {
        if !self.region_teeth() {
            return None;
        }
        let mut frozen = None;
        let store = &self.shared.store;
        let freed = self.walk_homes(path, false, |id| {
            match store.lock().expect("store lock").state(id) {
                Some(RegionState::Freed) => Some(id),
                Some(RegionState::Frozen) => {
                    frozen.get_or_insert(id);
                    None
                }
                _ => None,
            }
        });
        freed
            .map(|id| (id, RegionState::Freed))
            .or_else(|| frozen.map(|id| (id, RegionState::Frozen)))
    }

    /// #25's read half: the first `Freed` region a read of `path` reaches
    /// into. Only `Freed` faults here — reads through `Frozen` data are
    /// legal forever (`[mem.region.edge.imm]`), and a container merely
    /// OUTLIVING a scope while its region lives is legal; the fault is the
    /// dynamic complement of the compiler's E1010, at the ACCESS
    /// (`[mem.region.intra.2]`).
    fn freed_region_on_read(&self, path: &Path) -> Option<RegionId> {
        if !self.region_teeth() {
            return None;
        }
        let store = &self.shared.store;
        self.walk_homes(path, true, |id| {
            (store.lock().expect("store lock").state(id) == Some(RegionState::Freed)).then_some(id)
        })
    }

    /// The `[mem.region.intra.2]` access fault: `what` reaches into a region
    /// that was freed wholesale, with the region named and its creation site
    /// as the secondary span — the same shape the granule paths give
    /// use-after-free (`check_pool_region`).
    fn region_freed_fault<T>(&mut self, what: &str, id: RegionId, span: Span) -> EResult<T> {
        let label = self.store().label(id);
        let created = self
            .store()
            .created_at(id)
            .map(|at| (at, "the region was created here".to_owned()));
        self.region_fault(
            Rule::RegionFree,
            span,
            format!("{what} reaches into {label}, which was freed wholesale; the value died with the region"),
            created,
        )
    }

    /// The home consult at a container's own mutating methods — `List.push`
    /// and `List.pop`, the two CoW divergence points (`286da1c2`). A method
    /// receiver's path has no projection for [`Machine::write_refusal`] to
    /// walk (the writeback is a whole-value store into the base), so the
    /// receiver value's own home is consulted here, before `Arc::make_mut`
    /// diverges anything: `Freed` faults `[mem.region.intra.2]` (#25's
    /// write arm), `Frozen` faults `[mem.region.freeze.1]` — exactly the
    /// consult a struct field write runs through its path walk.
    pub(crate) fn check_home_write(
        &mut self,
        home: Option<RegionId>,
        what: &str,
        span: Span,
    ) -> EResult<()> {
        let Some(id) = home else { return Ok(()) };
        if !self.region_teeth() {
            return Ok(());
        }
        let state = self.store().state(id);
        match state {
            Some(RegionState::Freed) => self.region_freed_fault(what, id, span),
            Some(RegionState::Frozen) => {
                let label = self.store().label(id);
                self.region_fault(
                    Rule::RegionFreeze,
                    span,
                    format!("{label} is frozen: `imm` data is immutable forever"),
                    None,
                )
            }
            _ => Ok(()),
        }
    }

    /// The read half's consult at an element read that walks no path (#232):
    /// the element an index read picks out of a container value (`xs[i]`,
    /// `m[k]`) and the one `get`, `first`, `last` and `pop` answer —
    /// `[mem.list.pop]`'s reads, the subscript's twins. A path read consults
    /// its target's own home ([`Machine::freed_region_on_read`]); this is the
    /// same consult for the element in hand, and only its own home: a `Freed`
    /// one is the `[mem.region.intra.2]` access fault, the dynamic
    /// counterpart of the compiler's E1010. Frozen data reads clean forever
    /// (`[mem.region.edge.imm]`), and the consult is free until a region has
    /// been freed or frozen. Handing a value over without reading it — a
    /// binding, `Map.remove`, a receive — consults nothing: the read that
    /// follows does.
    pub(crate) fn check_home_read(
        &mut self,
        value: &Value,
        what: impl FnOnce() -> String,
        span: Span,
    ) -> EResult<()> {
        let Some(id) = value.home() else {
            return Ok(());
        };
        if !self.region_teeth() || self.store().state(id) != Some(RegionState::Freed) {
            return Ok(());
        }
        self.region_freed_fault(&what(), id, span)
    }

    /// the callee-side write barrier (`[mem.tier0.mode.read]`): the span of
    /// the read-mode parameter `path` writes through, when it writes through
    /// one. The `take` barrier asks the same question (wolf-lang#358: a `read`
    /// parameter cannot be given away either). The innermost binding of the base decides — scope 0 of a call
    /// frame holds exactly the parameters, so a body-scope shadow of the name
    /// is an ordinary local and passes.
    fn read_param_write(&self, path: &Path) -> Option<Span> {
        let frame = self.frames.get(path.frame)?;
        let scope_index = frame
            .scopes
            .iter()
            .enumerate()
            .rev()
            .find(|(_, scope)| scope.locals.iter().any(|(n, _)| *n == path.base))
            .map(|(index, _)| index)?;
        if scope_index != 0 {
            return None;
        }
        frame
            .read_params
            .iter()
            .find(|(name, _)| *name == path.base)
            .map(|(_, span)| *span)
    }

    /// Writes through a path, making the place live again if it was moved from
    /// (`[mem.tier0.move.4]`).
    fn write_path(&mut self, path: &Path, value: Value, span: Span) -> EResult<()> {
        self.write_path_with_key(path, value, None, span)
    }

    fn write_path_with_key(
        &mut self,
        path: &Path,
        value: Value,
        key: Option<Value>,
        span: Span,
    ) -> EResult<()> {
        // the write-barrier dynamic mirror: a write through a read-mode binding traps in
        // the exclusivity family (`[conf.trap.map]`), the kind
        // `[mem.tier0.excl.1]` already gives every read/write conflict —
        // wolfgang rejects the same write statically (wolf-lang `26fa98e`'s memory-family
        // code); one rule, two enforcement modes.
        if let Some(param_span) = self.read_param_write(path) {
            return self.trap(
                TrapKind::Exclusivity,
                Rule::ModeRead,
                span,
                format!(
                    "write to `{path}` through the read-mode parameter `{}`: the default \
                     (unwritten) mode reads a value that is immutable for the whole call \
                     (`[mem.tier0.mode.read]`, D39) — declare the parameter `mut` and pass \
                     `f(mut …)` at the call site to write through it",
                    path.base
                ),
                Some((
                    param_span,
                    format!("`{}` bound in read mode here", path.base),
                )),
            );
        }
        self.check_access(path, Access::Exclusive, span)?;
        self.check_pool_path(path, true, span)?;
        if let Some(handle) = path.projections.iter().rev().find_map(|step| {
            if let Proj::Pool(handle) = step {
                Some(*handle)
            } else {
                None
            }
        }) {
            let owner = self.store().pool_region(handle.pool);
            self.check_edge_into(owner, &value, span, "pool place")?;
        }
        // `[mem.region.intra.2]` / `[mem.region.freeze.1]`: a write into a
        // freed region's storage is #25's write arm, and frozen data is
        // immutable forever — through value paths as much as through
        // granules. Both checked before the slot is touched, so a trapping
        // write mutates nothing.
        match self.write_refusal(path) {
            Some((freed, RegionState::Freed)) => {
                let display = path.to_string();
                return self.region_freed_fault(&format!("the write to `{display}`"), freed, span);
            }
            Some((frozen, _)) => {
                let label = self.store().label(frozen);
                return self.region_fault(
                    Rule::RegionFreeze,
                    span,
                    format!("{label} is frozen: `imm` data is immutable forever"),
                    None,
                );
            }
            None => {}
        }
        // A map grows on assignment to an absent key; every other path must
        // already denote a place.
        if self.slot_at(path).is_none() && !self.insert_map_key(path, key, span)? {
            return unsupported(format!("`{path}` does not denote a place at run time"));
        }
        let lacking = self.lacks_a_part(&value);
        let Some(mut slot) = self.slot_mut(path) else {
            return unsupported(format!("`{path}` does not denote a place at run time"));
        };
        let was_moved = !slot.is_live();
        slot.state = SlotState::Live;
        slot.value = value;
        drop(slot);
        if lacking {
            self.note_part_moved(path);
        }
        self.trace_write(path, was_moved, span);
        let rule = if was_moved {
            Rule::Reinit
        } else {
            Rule::Assign
        };
        self.fire(rule, span, format_args!("write `{path}`"));
        self.note_captured_write(path, span);
        self.access_place(path, AccessKind::Write, span)
    }

    /// Advances a captured place's write generation (#36). Free until a
    /// program creates a capturing closure: the `captured_places` filter is
    /// empty and the walk never starts. Keyed by the owning frame's serial
    /// plus the base name — a write anywhere under the binding (an element,
    /// a field) conflicts with the whole-binding capture exactly as
    /// `[mem.model.path.disjoint]` reads prefixes.
    fn note_captured_write(&mut self, path: &Path, span: Span) {
        if self.captured_places.is_empty() || path.frame == usize::MAX {
            return;
        }
        let Some(frame) = self.frames.get(path.frame) else {
            return;
        };
        let key = (frame.serial, path.base.clone());
        if !self.captured_places.contains(&key) {
            return;
        }
        let entry = self.capture_gens.entry(key).or_insert((0, span));
        entry.0 += 1;
        entry.1 = span;
    }

    /// One Tier-0 place access, against the provenance forest.
    ///
    /// **Lazy by design.** A place that no borrow ever named has no tag tree,
    /// and this returns immediately — so the cost of the machine is bounded by
    /// the borrows a program actually creates rather than by the reads it
    /// performs. The first retag of a place is what mints its root.
    fn access_place(&mut self, path: &Path, kind: AccessKind, span: Span) -> EResult<()> {
        // Module state is what two tasks can share in safe syntax
        // (wolf-interp#229): the race detector sees every access to it once
        // a second task exists, ahead of the `[mem.ub]` rows as for raw
        // memory.
        if path.frame == usize::MAX && self.shared.sched.ever_concurrent() {
            self.race_check_static(path, kind == AccessKind::Write, span)?;
        }
        let key = self.place_key(path);
        let access = self.prov().access_place(&key, kind, span);
        match access {
            Ok(()) => {
                self.drain_prov();
                Ok(())
            }
            Err(finding) => self.ub(finding),
        }
    }

    /// Grows a map when a path's last step is an absent key. Returns whether it
    /// did.
    fn insert_map_key(&mut self, path: &Path, stored: Option<Value>, span: Span) -> EResult<bool> {
        let Some(Proj::Key(key)) = path.projections.last() else {
            return Ok(false);
        };
        let key = key.clone();
        let mut parent = path.clone();
        parent.projections.pop();
        let Some(mut slot) = self.slot_mut(&parent) else {
            return Ok(false);
        };
        let Value::Map(pairs, home) = &mut slot.value else {
            return Ok(false);
        };
        pairs.push((
            stored.unwrap_or_else(|| key.to_value()),
            Slot::live(Value::Unit),
        ));
        // `[mem.region.account.1]`: an entry past the capacity is a growth of
        // the map's, charged to its birth region as a list's is.
        let len = pairs.len() as u64;
        let grown = region::ledger::growth_bytes(pairs.capacity, len);
        pairs.capacity = pairs.capacity.max(region::ledger::slot_capacity(len));
        let home = *home;
        drop(slot);
        if let Some(home) = home {
            let charged = self.store().charge_growth(home, grown);
            if let Err(breach) = charged {
                return self.cap_breach(breach, span, "a new key growing the map");
            }
        }
        Ok(true)
    }

    fn write_out(&mut self, text: &str) {
        self.write_out_bytes(text.as_bytes());
    }

    /// [`Machine::write_out`] for BYTES: `print`'s text and, since #211
    /// (wolf-lang#405, `[os.fs.std]`), a program's `fs_write*` on descriptor
    /// 1 — one capture, so the two land in program order and the record
    /// sees both.
    pub(crate) fn write_out_bytes(&mut self, bytes: &[u8]) {
        // A script runs for days and nobody reads its output back from here,
        // so under the script host mode it passes through and is not kept.
        if self.shared.script.is_none() {
            self.shared
                .stdout
                .lock()
                .expect("stdout lock")
                .extend_from_slice(bytes);
        }
        if self.shared.live_stdout {
            // The pass-through: the bytes reach the terminal now, not
            // at program exit. A failed write is the pipe's condition, never
            // the program's fault — the buffered copy remains authoritative.
            use std::io::Write;
            let mut out = std::io::stdout();
            let _ = out.write_all(bytes);
            let _ = out.flush();
        }
        // Printed bytes fold into the scheduler's canonical-state digest, so
        // observably-diverged schedules never merge under state hashing.
        self.shared.sched.stdout_mark(bytes);
    }

    /// `[os.fs.error]` (#211): the task's word, for `os_error()`.
    pub(crate) fn last_os_error(&self) -> i128 {
        self.last_os_error
    }

    /// `[os.fs.error]` (#211): set by `Machine::fs_call` after each
    /// fallible fs call, and by `os_hostname` (wolf-interp#401) on every
    /// target, the wasm library's included: there it answers `unsupported`
    /// and leaves the word 0, as on windows.
    pub(crate) fn set_last_os_error(&mut self, code: i128) {
        self.last_os_error = code;
    }

    // -- Tier 1: the region machine (§3) -----------------------------------

    /// Every §3 fault surfaces through one trap kind.
    ///
    /// `[conf.trap.set]` is closed at twelve kinds and `[conf.trap.map]` maps
    /// the region family onto `region-fault`: use-after-free, an illegal
    /// cross-region edge, a write through a frozen or suspended path, and an
    /// open-discipline violation are one *kind* with different rules and
    /// messages. The rule (and through it the clause anchor) is what tells them
    /// apart, which is why every call names one.
    fn region_fault<T>(
        &mut self,
        rule: Rule,
        span: Span,
        message: impl Into<String>,
        secondary: Option<(Span, String)>,
    ) -> EResult<T> {
        self.trap(TrapKind::RegionFault, rule, span, message, secondary)
    }

    /// `[mem.region.create.1]`'s strategy: arena by default, `rc`, or `pool(T)`.
    fn strategy_of(&mut self, strategy: Option<&RegionStrategy>) -> Strategy {
        match strategy {
            None => Strategy::Arena,
            Some(RegionStrategy::Rc(_)) => Strategy::Rc,
            Some(RegionStrategy::Pool { ty, .. }) => Strategy::Pool(type_name(ty)),
        }
    }

    /// Charges one allocation of `bytes` to the current region
    /// (`[mem.region.create.3]`, `[mem.region.account.1]`).
    ///
    /// "There is no `new` keyword. Allocation sites are struct literals,
    /// collection constructors, and closures" (`[mem.model.alloc]`) — so this
    /// is called from exactly those, and nowhere else. Every site states its
    /// own geometry through [`region::ledger`]; there is no default, because
    /// a site that does not know what it allocated cannot charge honestly.
    pub(crate) fn allocate(
        &mut self,
        span: Span,
        what: impl std::fmt::Display,
        bytes: u64,
    ) -> EResult<RegionId> {
        let charged = self.store().charge(bytes);
        let id = match charged {
            Ok(id) => id,
            // `[mem.region.cap.1]`: the breach is a trap AT the allocating
            // site, not at the region's `}` and not at the join.
            Err(breach) => return self.cap_breach(breach, span, &what.to_string()),
        };
        if self.tracing.keeps(Rule::RegionAmbient) {
            let label = self.store().label(id);
            self.fire(
                Rule::RegionAmbient,
                span,
                format_args!("{what} allocated in {label}"),
            );
        }
        Ok(id)
    }

    fn allocate_into(
        &mut self,
        into: RegionId,
        span: Span,
        what: &str,
        bytes: u64,
    ) -> EResult<RegionId> {
        self.check_home_write(Some(into), what, span)?;
        let charged = self.store().charge_into(into, bytes);
        if let Err(breach) = charged {
            return self.cap_breach(breach, span, what);
        }
        Ok(into)
    }

    /// The cap breach, rendered (`[mem.region.cap.1]`, `[conf.trap.map]`: a
    /// byte budget is an allocation contract, so the kind is the existing
    /// `alloc-contract` — containment adds no trap kind).
    ///
    /// The numbers are this machine's ledger units and the message says so:
    /// a reader comparing tiers must not read them as payload bytes
    /// (wolf-lang#203 measured an order of magnitude between the two).
    pub(crate) fn cap_breach<T>(
        &mut self,
        breach: region::CapBreach,
        span: Span,
        what: &str,
    ) -> EResult<T> {
        let label = self.store().label(breach.region);
        let would = breach.charged.saturating_add(breach.bytes);
        let budget = self
            .store()
            .region(breach.region)
            .and_then(|region| region.cap_span);
        self.trap(
            TrapKind::AllocContract,
            Rule::RegionCap,
            span,
            format!(
                "{what} would charge {} ledger byte(s) to {label}, taking it to \
                 {would} — past its {}-byte cap ({} already charged)",
                breach.bytes, breach.cap, breach.charged
            ),
            budget.map(|at| (at, format!("{label}'s budget is set here"))),
        )
    }

    /// `cap: n` (`[mem.region.cap.2]`): evaluated **once** at region creation,
    /// before any allocation can charge — so the budget is a number by the
    /// time the region exists, and nothing re-reads the expression.
    ///
    /// The domain is nonnegative: a negative budget is `trap(alloc-contract)`
    /// at the *creating* site, the same contract class as a negative
    /// allocation size. `cap: 0` is legal, and every charge breaches it.
    fn eval_region_cap(&mut self, cap: Option<&Expr>) -> EResult<Option<(u64, Span)>> {
        let Some(expr) = cap else {
            return Ok(None);
        };
        let value = self.eval(expr)?;
        match value {
            Value::Int(n, _) if n >= 0 => {
                Ok(Some((u64::try_from(n).unwrap_or(u64::MAX), expr.span)))
            }
            Value::Int(n, _) => self.fault(
                TrapKind::AllocContract,
                Rule::RegionCap,
                expr.span,
                format!(
                    "`cap: {n}` is a negative byte budget; the domain is \
                     nonnegative (`cap: 0` is the empty budget, and every \
                     charge breaches it)"
                ),
            ),
            other => unsupported(format!(
                "`cap:` takes an `int` byte budget, not {}",
                other.kind()
            )),
        }
    }

    /// The current (ambient) region.
    pub(crate) fn current_region(&self) -> RegionId {
        self.store().current()
    }

    /// Opens a region for a block (`[mem.region.open.1]`, `[mem.region.multiopen]`).
    fn enter_region(&mut self, id: RegionId, span: Span) -> EResult<()> {
        let entered = self.store().enter(id);
        match entered {
            Ok(()) => {
                if self.tracing.keeps(Rule::RegionOpen) {
                    let label = self.store().label(id);
                    self.fire(Rule::RegionOpen, span, format_args!("open {label}"));
                }
                let open = self.store().open_set().len();
                if open > 2 {
                    // More than the program region and this one: the relaxation
                    // past Verona's single window is in force here.
                    self.fire(
                        Rule::RegionMultiopen,
                        span,
                        format_args!("{open} regions open simultaneously"),
                    );
                }
                Ok(())
            }
            Err(refused) => {
                // The clause that refused is the clause the fault cites: an
                // open-discipline violation is `[mem.region.open.1]`, a
                // non-antichain open set is `[mem.region.multiopen]`.
                let rule = match refused {
                    region::EnterError::State(_) => Rule::RegionOpen,
                    region::EnterError::NotDisjoint(_) => Rule::RegionMultiopen,
                };
                let reason = refused.reason().to_owned();
                self.region_fault(rule, span, reason, None)
            }
        }
    }

    fn leave_region(&mut self, id: RegionId, span: Span) {
        self.store().leave(id);
        if !self.tracing.is_on() {
            return;
        }
        let label = self.store().label(id);
        let state = self
            .store()
            .state(id)
            .map_or_else(|| "gone".to_owned(), |state| state.to_string());
        self.fire(
            if state == "suspended" {
                Rule::RegionSuspended
            } else {
                Rule::RegionOpen
            },
            span,
            format_args!("close {label} → {state}"),
        );
    }

    /// The §3 edge table, applied to every reference a stored value carries.
    ///
    /// > On **every** store of a reference, check the edge rule: intra-region
    /// > references unrestricted …; cross-region references only to a region's
    /// > bridge (`iso` edge) or into `Frozen` (`imm`) data.
    ///
    /// `into` is `None` when the destination is a **stack** local, which §3's
    /// table does not cover: a local may name any region, and that is what
    /// makes a region value first-class.
    fn check_edges(
        &mut self,
        into: Option<RegionId>,
        value: &Value,
        span: Span,
        what: &str,
    ) -> EResult<()> {
        for granule in region::refs_of(value) {
            let edge = self.store().classify_edge(into, granule);
            match edge {
                Edge::Intra => self.fire(
                    Rule::RegionIntra,
                    span,
                    format_args!("{what}: intra-region reference — cycles and back-edges are safe"),
                ),
                Edge::Imm => self.fire(
                    Rule::RegionEdgeImm,
                    span,
                    format_args!("{what}: reference into frozen data, legal from anywhere"),
                ),
                Edge::Tier2 => self.fire(
                    Rule::SharedRc,
                    span,
                    format_args!("{what}: Tier-2 cell reference — §4 governs, not §3's table"),
                ),
                Edge::Iso(child) => {
                    if let Some(parent) = into {
                        self.store().adopt(parent, child);
                        self.assert_forest(span);
                    }
                    let label = self.store().label(child);
                    self.fire(
                        Rule::RegionEdgeIso,
                        span,
                        format_args!("{what}: owning `iso` edge to {label} — at most one"),
                    );
                }
                Edge::Illegal(reason) => {
                    self.fire(Rule::RegionEdge, span, format_args!("{what}: refused"));
                    return self.region_fault(
                        Rule::RegionEdge,
                        span,
                        format!(
                            "{what}: {reason} — the compiler rejects this edge statically (E1004)"
                        ),
                        None,
                    );
                }
            }
        }
        Ok(())
    }

    /// One-statement `freeze`: the guard must not live into the match arms.
    fn store_freeze(&mut self, id: RegionId) -> Result<Vec<RegionId>, String> {
        self.store().freeze(id)
    }

    /// `region name { … }` / `freeze region { … }` — the sugar (X4).
    ///
    /// Create, open, run, close, and then either free wholesale
    /// (`[mem.region.intra.2]`) or promote to `imm` (`[mem.region.freeze.1]`).
    /// The binder is declared *inside* the block's scope, which is what makes
    /// `region a { … in a { … } … }` — the corpus's own multiopen litmus —
    /// name something.
    fn eval_region_sugar(
        &mut self,
        name: Option<&crate::ast::Ident>,
        cap: Option<&Expr>,
        strategy: Option<&RegionStrategy>,
        body: &Block,
        span: Span,
        finish: SugarExit,
    ) -> EResult<Value> {
        let strategy = self.strategy_of(strategy);
        let binder = name.map(|ident| ident.name.clone());
        // `[mem.region.cap.2]`: the budget is evaluated BEFORE the region
        // exists, so nothing it does can charge the region it bounds.
        let cap = self.eval_region_cap(cap)?;
        let id = self
            .store()
            .create(binder.clone(), strategy.clone(), cap, span);
        let label = self.store().label(id);
        self.fire(
            Rule::RegionCreate,
            span,
            format_args!("create {label} with strategy {strategy} (sugar)"),
        );
        if let Some((budget, _)) = cap {
            self.fire(
                Rule::RegionCap,
                span,
                format_args!("{label} carries a {budget}-byte ledger budget for life"),
            );
        }
        self.fire(
            Rule::RegionIdentity,
            span,
            format_args!("{label} has identity in this machine and none in compiled code"),
        );

        self.push_scope();
        self.frames
            .last_mut()
            .unwrap()
            .scopes
            .last_mut()
            .unwrap()
            .region_boundary = true;
        if let Some(binder) = &binder {
            let generation = self.store().generation(id);
            self.fire(
                Rule::RegionAffine,
                span,
                format_args!("`{binder}` is an affine region value"),
            );
            self.declare(
                binder,
                Slot::live(Value::Region(RegionValue { id, generation })),
            );
        }
        let entered = self.enter_region(id, span);
        let result = match entered {
            Ok(()) => {
                let result = self.eval_block(body);
                self.leave_region(id, span);
                result
            }
            Err(signal) => Err(signal),
        };
        // `[mem.region.copyout]` (wolf-lang `647b4d1`): the block's own value, on
        // the closing brace's edge only, is copied into the region current
        // NOW — the one the block was entered from, `leave_region` having
        // just restored it — while the block's region is still live. Every
        // other edge (`return`, `?`, `break`, a trap) carries its value out
        // uncopied and meets the free below exactly as the plain block's does.
        let result = match (finish, result) {
            (SugarExit::CopyOut, Ok(value)) => self.copy_out(value, id, span),
            (_, other) => other,
        };

        // The exit action runs on the trap path too: a region whose block
        // faulted is still freed, which is the invariant `859df403`'s crash-cleanup
        // oracle checks.
        match finish {
            SugarExit::Free | SugarExit::CopyOut => {
                let freed = self.store().free(id);
                // `[mem.prov.region]`: the wholesale free Disables every tag
                // tree of every allocation the region owned.
                self.prov().region_freed(&freed, span);
                if !freed.is_empty() && self.tracing.keeps(Rule::RegionFree) {
                    let labels = freed
                        .iter()
                        .map(|id| self.store().label(*id))
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.fire(
                        Rule::RegionFree,
                        span,
                        format_args!("`}}` frees {labels} wholesale"),
                    );
                }
                // `[mem.region.escape]` (wolf-lang#322): a value whose allocation site
                // lies in the region must not be the block's OWN value — the
                // `}` frees its bytes and the value is what the block hands
                // out. E1010 statically; here the `[mem.region.intra.2]`
                // fault at the `}`, the read of freed bytes the block's value
                // is. A struct, a list, and since wolf-interp#88 a built
                // `str` (`region scratch { let s = "re" + "gions"; s }`
                // printed `regions` from freed bytes through 0.1.33).
                //
                // A `return` from inside the block hands the value to the
                // caller past the same `}` (wolf-interp#178: `return s`,
                // `return s.trim()`, a `for` piece — E1010 on the compiler,
                // "to be returned from the frame that owns the region"), so
                // it is the same fault.
                let (leaving, what) = match &result {
                    Ok(value) => (Some(value), "the block's own value"),
                    Err(Signal::Return(value)) => {
                        (Some(value), "the value a `return` carries out of the block")
                    }
                    Err(_) => (None, ""),
                };
                if let Some(value) = leaving
                    && let Some(home) = value.home()
                    && freed.contains(&home)
                {
                    self.pop_scope();
                    return self.region_freed_fault(what, home, span);
                }
            }
            SugarExit::Freeze => match self.store_freeze(id) {
                Ok(frozen) => {
                    // `[mem.prov.region]`: `freeze` transitions all its tags to
                    // Frozen, so a later write through any of them is §7/P2.
                    self.prov().region_frozen(&frozen, span);
                    let count = frozen.len();
                    self.fire(
                        Rule::RegionFreeze,
                        span,
                        format_args!(
                            "{label} and {} owned region(s) are `imm` forever",
                            count - 1
                        ),
                    );
                }
                Err(reason) => {
                    self.pop_scope();
                    return self.region_fault(Rule::RegionClosedSubtree, span, reason, None);
                }
            },
        }
        self.pop_scope();
        self.assert_forest(span);
        result
    }

    /// The copy `copy region { … }` hands out (wolf-lang `647b4d1`,
    /// `[mem.region.copyout]`): a deep copy of `value` homed in the CURRENT
    /// region, with every `str` re-materialized there (a plain `copy` of a
    /// `str` shares its bytes, `[mem.tier0.move.3]`; this one cannot, since
    /// the bytes' region is about to be freed), every list and struct a
    /// fresh allocation charged there, and tuples, maps and error/enum
    /// payloads rebuilt around their copied parts. A value with no copy that
    /// is independent of the region — a fn value or closure, a region, a
    /// pool, a cell, a raw pointer, a conc handle — is the dynamic half of
    /// the compiler's E1010 at the block: `region-fault`.
    fn copy_out(&mut self, value: Value, block: RegionId, span: Span) -> EResult<Value> {
        self.materialize(value, self.current_region(), block, span)
    }

    /// The same materializing copy at either boundary: a copy-out or a
    /// syntactic `copy` stored into an outer value. The destination is an
    /// explicit argument: evaluating a nested call never inherits it.
    fn materialize(
        &mut self,
        value: Value,
        into: RegionId,
        block: RegionId,
        span: Span,
    ) -> EResult<Value> {
        match value {
            Value::Str(s) => {
                self.allocate_into(
                    into,
                    span,
                    "a materialized str",
                    region::ledger::container_bytes(s.text.len() as u64),
                )?;
                Ok(Value::Str(value::Str::built(s.text, Some(into))))
            }
            Value::List(items, elem, _) => {
                let mut copied = Vec::with_capacity(items.len());
                for slot in items.iter() {
                    copied.push(Slot {
                        state: slot.state,
                        value: self.materialize(slot.value.clone(), into, block, span)?,
                    });
                }
                // Keep the List's rounded capacity, but use the same byte
                // stride as push/reserve. Inspect the homogeneous payload so
                // inferred byte lists work too; an empty list pays only its
                // header regardless of element type. This is shadow accounting,
                // not a change to the Slot-based Rust representation (#391).
                let capacity = region::ledger::slot_capacity(copied.len() as u64);
                let bytes = if copied
                    .first()
                    .is_some_and(|slot| matches!(slot.value, Value::Byte(_)))
                {
                    region::ledger::byte_buffer_bytes(capacity)
                } else {
                    region::ledger::alloc_bytes(capacity)
                };
                let home = self.allocate_into(into, span, "a copied-out List", bytes)?;
                Ok(Value::list(copied, elem, Some(home)).with_gap(items.gap))
            }
            Value::Struct { name, fields, .. } => {
                let mut copied = Vec::with_capacity(fields.len());
                for (field, slot) in fields {
                    copied.push((
                        field,
                        Slot {
                            state: slot.state,
                            value: self.materialize(slot.value, into, block, span)?,
                        },
                    ));
                }
                // `[mem.region.scalar]` (#276, #431): a scalar-only copy names
                // no region either, and is charged to none.
                let home = if fields_scalar_only(&copied) {
                    None
                } else {
                    Some(self.allocate_into(
                        into,
                        span,
                        &format!("a copied-out `{}`", crate::twins::shown(&name)),
                        region::ledger::alloc_bytes(copied.len() as u64),
                    )?)
                };
                Ok(Value::Struct {
                    name,
                    fields: copied,
                    home,
                })
            }
            Value::Tuple(slots) => {
                let mut copied = Vec::with_capacity(slots.len());
                for slot in slots {
                    copied.push(Slot {
                        state: slot.state,
                        value: self.materialize(slot.value, into, block, span)?,
                    });
                }
                Ok(Value::Tuple(copied))
            }
            Value::Map(entries, _) => {
                let mut copied = Vec::with_capacity(entries.len());
                for (key, slot) in entries.entries {
                    let key = self.materialize(key, into, block, span)?;
                    copied.push((
                        key,
                        Slot {
                            state: slot.state,
                            value: self.materialize(slot.value, into, block, span)?,
                        },
                    ));
                }
                self.allocate_into(
                    into,
                    span,
                    "a materialized Map",
                    region::ledger::container_bytes(copied.len() as u64),
                )?;
                Ok(Value::Map(copied.into(), Some(into)))
            }
            Value::Error(mut err) => {
                let payload = std::mem::take(&mut err.payload);
                let mut copied = Vec::with_capacity(payload.len());
                for p in payload {
                    copied.push(self.materialize(p, into, block, span)?);
                }
                err.payload = copied;
                Ok(Value::Error(err))
            }
            plain @ (Value::Unit
            | Value::Bool(_)
            | Value::Int(..)
            | Value::Float(_)
            | Value::Char(_)
            | Value::Byte(_)
            | Value::Range { .. }
            | Value::Handle(_)
            | Value::Duration(_)) => Ok(plain),
            other => {
                let label = self.store().label(block);
                self.region_fault(
                    Rule::RegionFree,
                    span,
                    format!(
                        "the block's value cannot be copied out of {label}: a {} has no copy \
                         independent of the region it names (the compiler's E1010, \
                         [mem.region.copyout])",
                        other.kind()
                    ),
                    None,
                )
            }
        }
    }

    /// `in r { … }` — set the current region for the block
    /// (`[mem.region.create.3]`).
    fn eval_in(&mut self, region: &Expr, body: &Block, span: Span) -> EResult<Value> {
        let value = self.eval(region)?;
        let id = self.region_id_of(&value, span, "`in`")?;
        self.enter_region(id, span)?;
        self.push_scope();
        self.frames
            .last_mut()
            .unwrap()
            .scopes
            .last_mut()
            .unwrap()
            .region_boundary = true;
        let result = self.eval_block(body);
        self.pop_scope();
        self.leave_region(id, span);
        result
    }

    /// `freeze r` (`[mem.region.freeze.1]`), including the anonymous
    /// `freeze region { … }` form the grammar exists for.
    fn eval_freeze(&mut self, operand: &Expr, span: Span) -> EResult<Value> {
        if let ExprKind::RegionSugar {
            name,
            cap,
            strategy,
            body,
        } = &*operand.kind
        {
            // `freeze region { … }` "builds anonymously and promotes": the
            // block's value is the frozen data, and the region is never freed.
            return self.eval_region_sugar(
                name.as_ref(),
                cap.as_ref(),
                strategy.as_ref(),
                body,
                span,
                SugarExit::Freeze,
            );
        }
        // `freeze r` *consumes* the region value (`[mem.region.create.2]`), so
        // the operand moves rather than being read.
        let value = match self.live_place(operand)? {
            Some(path) => self.move_path_by(&path, span, MoveBy::Freeze)?,
            None => self.eval(operand)?,
        };
        let id = self.region_id_of(&value, span, "`freeze`")?;
        let outcome = self.store().freeze(id);
        match outcome {
            Ok(frozen) => {
                self.prov().region_frozen(&frozen, span);
                let label = self.store().label(id);
                self.fire(
                    Rule::RegionFreeze,
                    span,
                    format_args!(
                        "{label} and {} owned region(s) are `imm` forever",
                        frozen.len().saturating_sub(1)
                    ),
                );
                let generation = self.store().generation(id);
                Ok(Value::Region(RegionValue { id, generation }))
            }
            Err(reason) => self.region_fault(Rule::RegionClosedSubtree, span, reason, None),
        }
    }

    /// The region a value names, checked live.
    ///
    /// A region value that outlived its region's wholesale free is *exactly*
    /// detectable — the generation moved — and that is the use-after-free this
    /// machine promises never to miss (`[mem.region.intra.2]`).
    fn region_id_of(&mut self, value: &Value, span: Span, what: &str) -> EResult<RegionId> {
        let Value::Region(handle) = value else {
            return unsupported(format!(
                "{what} needs a region value, got {}; region typing is the checker's",
                value.kind()
            ));
        };
        let live = self.store().generation(handle.id) == handle.generation
            && self.store().state(handle.id) != Some(RegionState::Freed);
        if live {
            // Cross-task claims (spec/03 §3, `859df403`): a region `move`d through
            // a channel is the receiver's wholesale; any later touch by the
            // sender — through any surviving path — faults. The clause id the
            // sprint names ([conc.chan.staleuse]) is one spec/03 still owes;
            // the machine cites the channel family and says so.
            let claim = self.store().claim_of(handle.id);
            match claim {
                Some(region::TaskClaim::Task(owner)) if owner != self.task => {
                    let label = self.store().label(handle.id);
                    return self.region_fault(
                        Rule::ChanStale,
                        span,
                        format!(
                            "{what} touches {label}, which was `move`d through a channel and is \
                             owned by task {owner} now; the sender's access is stale \
                             (the E1005 family's dynamic cross-task half)"
                        ),
                        None,
                    );
                }
                Some(region::TaskClaim::InChannel) => {
                    let label = self.store().label(handle.id);
                    return self.region_fault(
                        Rule::ChanStale,
                        span,
                        format!(
                            "{what} touches {label}, which is in flight inside a channel; \
                             nothing may touch a region between its `move` send and its receive"
                        ),
                        None,
                    );
                }
                _ => {}
            }
            return Ok(handle.id);
        }
        let label = self.store().label(handle.id);
        let created = self
            .store()
            .created_at(handle.id)
            .map(|at| (at, "the region was created here".to_owned()));
        self.region_fault(
            Rule::RegionFree,
            span,
            format!(
                "{what} names {label}, which was freed wholesale; every allocation in it died \
                 with it, and this reference is dangling"
            ),
            created,
        )
    }

    // -- Tier 2: `shared`, `weak`, pools and handles (§4) ------------------

    /// Reads a pool slot through a handle, with the generation check every
    /// deref performs (`[mem.shared.handle.2]`).
    pub(crate) fn read_slot(&mut self, handle: HandleValue, span: Span) -> EResult<Value> {
        self.check_pool_region(handle.pool, span, false)?;
        self.race_check_pool(handle.pool, handle.index, false, span)?;
        let slot = self
            .store()
            .slot(handle.pool, handle.index, handle.generation)
            .cloned();
        match slot {
            Some(slot) if slot.life == region::SlotLife::Live => {
                if let SlotState::Moved(at) = slot.state {
                    return self.trap(
                        TrapKind::UseAfterMove,
                        Rule::UseAfterMove,
                        span,
                        "the pool payload was moved out and is uninitialized here".to_owned(),
                        Some((at, "the pool payload moved here".to_owned())),
                    );
                }
                let value = slot.value.clone();
                self.check_whole(&value, None, span)?;
                self.fire(
                    Rule::HandleAccess,
                    span,
                    format_args!("pool#{}[{}] read", handle.pool, handle.index),
                );
                Ok(value)
            }
            Some(_) => {
                // Reserved but not yet `init`ed: the handle is valid and the
                // storage is uninitialized, which `[mem.tier0.move.2]` already
                // names — "use of an **uninitialized** … place".
                self.uninitialized_pool_slot(handle, span)
            }
            None => self.stale_handle(handle, span),
        }
    }

    /// Keep value-based and place-based reserved-slot faults byte-identical.
    fn uninitialized_pool_slot<T>(&mut self, handle: HandleValue, span: Span) -> EResult<T> {
        self.trap(
            TrapKind::UseAfterMove,
            Rule::HandleTwoPhase,
            span,
            format!(
                "pool#{}[{}] was reserved and never initialized; `reserve` yields the \
                 handle, `init` fills the slot",
                handle.pool, handle.index
            ),
            None,
        )
    }

    pub(crate) fn stale_handle<T>(&mut self, handle: HandleValue, span: Span) -> EResult<T> {
        let current = self
            .store()
            .pool(handle.pool)
            .and_then(|pool| pool.slots.get(handle.index))
            .map_or_else(
                || "no such slot".to_owned(),
                |slot| format!("generation {}", slot.generation),
            );
        self.trap(
            TrapKind::StaleHandle,
            Rule::HandleStale,
            span,
            format!(
                "handle into pool#{} slot {} carries generation {}, the slot is at {current}; a \
                 stale handle is a deterministic fault in every profile, never UB",
                handle.pool, handle.index, handle.generation
            ),
            None,
        )
    }

    /// A pool's region must be live to read and open to write.
    pub(crate) fn check_pool_region(
        &mut self,
        pool: region::PoolId,
        span: Span,
        writing: bool,
    ) -> EResult<()> {
        let Some(id) = self.store().pool_region(pool) else {
            return unsupported(format!("pool#{pool} does not exist"));
        };
        // A pool anchored in a transferred region is subject to the same
        // cross-task claim its region is (spec/03 §3, `859df403`).
        let claim = self.store().claim_of(id);
        match claim {
            Some(region::TaskClaim::Task(owner)) if owner != self.task => {
                let label = self.store().label(id);
                return self.region_fault(
                    Rule::ChanStale,
                    span,
                    format!(
                        "this handle reaches into {label}, which was `move`d through a channel \
                         and belongs to task {owner} now; the sender's access is stale"
                    ),
                    None,
                );
            }
            Some(region::TaskClaim::InChannel) => {
                let label = self.store().label(id);
                return self.region_fault(
                    Rule::ChanStale,
                    span,
                    format!(
                        "this handle reaches into {label}, which is in flight inside a channel"
                    ),
                    None,
                );
            }
            _ => {}
        }
        let label = self.store().label(id);
        let state = self.store().state(id);
        match state {
            Some(RegionState::Freed) => {
                // Detection is exact and it says so: the region that died, and
                // where it was created (`[mem.region.intra.2]`).
                let created = self
                    .store()
                    .created_at(id)
                    .map(|at| (at, "the region was created here".to_owned()));
                self.region_fault(
                    Rule::RegionFree,
                    span,
                    format!(
                        "this handle reaches into {label}, which was freed wholesale; the slot \
                         died with the region"
                    ),
                    created,
                )
            }
            Some(RegionState::Frozen) if writing => self.region_fault(
                Rule::RegionFreeze,
                span,
                format!("{label} is frozen: `imm` data is immutable forever"),
                None,
            ),
            Some(RegionState::Suspended) if writing => self.region_fault(
                Rule::RegionSuspended,
                span,
                format!(
                    "{label} is suspended here, so no live path may write into it; open it with \
                     `in`"
                ),
                None,
            ),
            _ => Ok(()),
        }
    }

    /// One pool-slot access against the race detector (`[conc.mm.race.3]`).
    ///
    /// Pool slots in an **unmoved** region are one of exactly two memories two
    /// tasks can share mutably in this machine (the other is raw allocations;
    /// see `sched::RaceKey`) — the shape the compiler rejects statically
    /// (E1101/E1102) and the dynamic machine detects exactly.
    pub(crate) fn race_check_pool(
        &mut self,
        pool: region::PoolId,
        index: usize,
        write: bool,
        span: Span,
    ) -> EResult<()> {
        if !self.shared.sched.ever_concurrent() {
            return Ok(());
        }
        let report =
            self.shared
                .sched
                .race_check(self.task, sched::RaceKey::Pool(pool, index), 0, 1, write);
        self.drain_sched();
        if let Some(report) = report {
            return self.trap(
                TrapKind::Race,
                Rule::RaceDetect,
                span,
                format!(
                    "data race: this {} of pool#{pool}[{index}] conflicts with an unordered {} \
                     by {} — share the region by `move`, `freeze` or a `sync` wrapper (D14)",
                    if write { "write" } else { "read" },
                    if report.other_write { "write" } else { "read" },
                    report.other_task
                ),
                None,
            );
        }
        Ok(())
    }

    /// The acyclicity assertion of `[mem.shared.rc.2]`, run at strong-edge
    /// creation.
    ///
    /// It is an **assertion**, not a trap: the rule is a compile error (E1006)
    /// and `[mem.ub.defined]` lists it as such, while `[conf.trap.set]` is
    /// closed at eleven kinds and has none for it. Inventing one would put this
    /// implementation's guess into a differential comparison. The assertion
    /// fires into the trace and is asserted directly in tests; the missing
    /// dynamic counterpart is a spec finding, recorded in
    /// `docs/approximation-contract.md`.
    pub(crate) fn assert_shared_acyclic(
        &mut self,
        from: region::CellId,
        value: &Value,
        span: Span,
    ) {
        for granule in region::refs_of(value) {
            let Ref::Shared(to) = granule else { continue };
            if self.store().would_cycle(from, to) {
                self.fire(
                    Rule::SharedAcyclic,
                    span,
                    format_args!(
                        "ASSERTION: a strong edge shared#{from} → shared#{to} would close a cycle \
                         (the compiler's E1006)"
                    ),
                );
            } else {
                self.fire(
                    Rule::SharedAcyclic,
                    span,
                    format_args!("strong edge shared#{from} → shared#{to} keeps the graph acyclic"),
                );
            }
            self.store().add_strong_edge(from, to);
        }
    }

    // -- calls -------------------------------------------------------------

    /// What a call produced: its value, and the *final* values of its
    /// parameters.
    ///
    /// `mut` is exclusive **inout** (`[mem.tier0.mode.mut]`), and with value
    /// semantics the only way inout is observable is call-by-value-result: the
    /// callee's parameter is copied back into the caller's place when the call
    /// ends. Exclusivity for the call's extent is exactly what makes that
    /// equivalent to sharing the storage — which is why the check and the
    /// write-back are the same mechanism.
    fn call_fn(
        &mut self,
        decl: &FnDecl,
        module: &str,
        args: Vec<Value>,
        span: Span,
    ) -> EResult<Applied> {
        // `comptime fn` is evaluated by the *compiler's* comptime engine (s16):
        // an absolute sandbox, fuel/heap/depth budgets, memoization on argument
        // hashes. `comptime` is a **reserved forward namespace**
        // (`[conf.anchor.ns]`) — no document this implementation reads pins any
        // of it — so running the body as an ordinary function would not be a
        // conservative approximation of comptime evaluation, it would be a
        // *different execution* reported under comptime's name. It also cannot
        // reproduce the outcome the corpus pins: a budget violation is a
        // diagnostic, and this machine's only bound is `Machine::FUEL`, which
        // arrives after fifty million steps rather than after the budget.
        if decl
            .quals
            .iter()
            .any(|qual| matches!(qual, crate::ast::FnQual::Comptime(_)))
        {
            return unsupported(format!(
                "`{}` is a `comptime fn`; compile-time evaluation with its sandbox and budgets is \
                 the compiler's engine (s16), and nothing in `spec/` pins it — the `comptime` \
                 namespace is still a reserved forward one",
                decl.name.name
            ));
        }
        if decl.variadic.is_some() {
            return unsupported(crate::variadic::call_refusal(decl));
        }
        let Some(body) = &decl.body else {
            return unsupported(format!(
                "`{}` has no body (extern or trait signature); the interpreter has no C ABI \
                 and no trait-method dispatch",
                decl.name.name
            ));
        };
        if args.len() != decl.params.len() {
            // Arity is the static type checker's (E0402). Declining is honest;
            // inventing a trap would put a static rejection in the run rung.
            return unsupported(format!(
                "`{}` takes {} argument(s) and was called with {}; argument arity is the type \
                 checker's (E0402), not this machine's",
                decl.name.name,
                decl.params.len(),
                args.len()
            ));
        }
        if self.frames.len() > 512 {
            return unsupported("call depth exceeded 512 frames".to_owned());
        }

        // A function of another module is named with it.
        let dot = if module.is_empty() { "" } else { "." };
        self.fire(
            Rule::Call,
            span,
            format_args!("call `{module}{dot}{}`", decl.name.name),
        );
        // `[mem.tier0.mode.read]`: parameters whose mode is unwritten
        // are read bindings — immutable for the whole call. The frame carries
        // the watch list for the callee-side write barrier in `write_path`.
        let read_params: Vec<(String, Span)> = decl
            .params
            .iter()
            .filter(|param| param.mode.is_none())
            .map(|param| {
                let name = match &param.kind {
                    ParamKind::Named { name, .. } => name.name.clone(),
                    ParamKind::SelfParam { .. } => "self".to_owned(),
                };
                (name, param.span)
            })
            .collect();
        let mut_params: Vec<String> = decl
            .params
            .iter()
            .filter(|param| param.mode == Some(ParamMode::Mut))
            .map(|param| match &param.kind {
                ParamKind::Named { name, .. } => name.name.clone(),
                ParamKind::SelfParam { .. } => "self".to_owned(),
            })
            .collect();
        let serial = self.mint_frame_serial();
        self.frames.push(Frame {
            module: module.to_owned(),
            serial,
            scopes: vec![Scope::default()],
            row: crate::sema::declared_raise_tags(decl),
            read_params,
            mut_params,
            name: if self.shared.place_trace.is_some() {
                decl.name.name.clone()
            } else {
                String::new()
            },
            body: Some(body.span),
            ret_int: decl.ret.as_ref().and_then(|ret| int_of_type(&ret.ty)),
        });
        // A selected function is a file-local binding to a declaration,
        // not a copy of the declaration in this module. Keep its qualified
        // identity so calls from its body reach its own private helpers.
        // Parameters and subsequent lexical bindings shadow these names.
        let program = Arc::clone(&self.shared.program);
        if let Some(home) = program.modules.get(module)
            && !home.use_paths.is_empty()
            && let Some(scope) = home.function_scope(decl)
        {
            for import in &scope.uses {
                if let Some((owner, item)) = &import.function
                    && import.name != "assert"
                    && matches!(program.lookup(owner, item, true), Some(Def::Fn(_)))
                {
                    self.declare(&import.name, Slot::live(Value::Fn(qualify(owner, item))));
                }
            }
        }
        let retags = std::mem::take(&mut self.pending_retags);
        let frame = self.frames.len() - 1;
        for (index, (param, value)) in decl.params.iter().zip(args).enumerate() {
            let name = match &param.kind {
                ParamKind::Named { name, .. } => name.name.clone(),
                ParamKind::SelfParam { .. } => "self".to_owned(),
            };
            let value = match &param.kind {
                ParamKind::Named { ty, .. } => coerce(value, Some(ty)),
                ParamKind::SelfParam { .. } => value,
            };
            // A `mut` parameter *is* the borrow: the callee's reads and writes
            // of it go through the child tag its caller minted, so a write is a
            // child write (Reserved → Active) and the caller's own access
            // during the call is foreign.
            if let Some(Some(retag)) = retags.get(index) {
                let key = format!("t{}:{frame}:{name}", self.task);
                self.prov().bind_place(&key, retag.alloc, retag.tag);
            }
            self.declare(&name, Slot::live(value));
            if let ParamKind::Named { ty, .. } = &param.kind
                && let Some(known) = crate::rowmatch::known_of_type(ty)
            {
                self.set_known(&name, known);
            }
        }
        self.drain_prov();

        let result = self.eval_block(body);
        let frame = self.frame();
        self.access.release_frame(frame);
        // The parameters' final values, read out before the frame dies — this
        // is the "result" half of call-by-value-result. The slot's state comes
        // with it: a parameter the callee moved out and never stored back is
        // moved-out in the caller too (`[mem.tier0.mode.mut]`, wolf-interp#146).
        let (params, moved): (Vec<Value>, Vec<Option<Span>>) =
            decl.params
                .iter()
                .map(|param| {
                    let name = match &param.kind {
                        ParamKind::Named { name, .. } => name.name.as_str(),
                        ParamKind::SelfParam { .. } => "self",
                    };
                    self.frames
                        .last()
                        .and_then(|frame| {
                            frame.scopes.iter().rev().find_map(|scope| {
                                scope.locals.iter().rev().find(|(n, _)| n == name).map(
                                    |(_, slot)| {
                                        let moved = match slot.state {
                                            SlotState::Moved(at) => Some(at),
                                            SlotState::Live => None,
                                        };
                                        (slot.value.clone(), moved)
                                    },
                                )
                            })
                        })
                        .unwrap_or((Value::Unit, None))
                })
                .unzip();
        self.frames.pop();
        let task = self.task;
        self.prov().drop_frame(task, frame);

        let value = match result {
            Ok(value) | Err(Signal::Return(value)) => value,
            Err(other) => return Err(other),
        };
        // `[type.unit.context]` (wolf-interp#103): the body of a function or
        // method whose result is `()`, declared or omitted, is a unit
        // context, and so is the operand of a `return` in one — the value is
        // `()` whatever the tail's type, a row included (the discard
        // `[type.unit.discard]` names; wolf 0.2.20's native and release exit
        // 0 on a unit `main` whose tail raises). Through 0.1.43 the tail's
        // value came back: `fn main() { …; 3 }` exited 3.
        let value = if returns_unit(decl) {
            Value::Unit
        } else {
            value
        };
        // The declared return type types the value it returns (issue #14's
        // third shape): `math.int_max() - 1` is `int` arithmetic because
        // `int_max` says `-> int`, wherever the callee lives. Without this a
        // returned literal stayed a literal and the caller's operator
        // defaulted it.
        let value = match &decl.ret {
            Some(ret) => coerce(value, Some(&ret.ty)),
            None => value,
        };
        Ok(Applied {
            value,
            params,
            moved,
        })
    }

    /// Evaluates the arguments of a call, applying call-site modes (X1).
    ///
    /// Exclusivity is checked as the arguments accumulate, which is what makes
    /// `f(mut a.x, mut a.y)` legal and `f(mut a, mut a.x)` a trap.
    fn eval_args(&mut self, args: &[Arg]) -> EResult<Args> {
        self.eval_args_for(args, Callee::Wolf, None)
    }

    /// the declared-row-first resolution at one checked position
    /// (`[gram.expr.tagident]`): a bare lowercase identifier the position's
    /// expected DECLARED row spells resolves as the tag — the raise value,
    /// not a name lookup. A *local binding* shadows it (the tightest scopes
    /// win, as everywhere; W0305's fire-at-use in `lint` warns there), while
    /// module items, imports and prelude names LOSE to the declared tag —
    /// which is why this is asked before any of those lookups would run.
    /// A name the row does not spell is `None`: the caller's ordinary
    /// resolution proceeds, and an unresolvable name keeps its refusal
    /// (`rows/negative/tag_undeclared_arg.lu` — E0301's fact, stated here
    /// as the honest unsupported).
    fn declared_row_tag(&mut self, expr: &Expr, row: &[String]) -> Option<Value> {
        let ExprKind::Path(path) = &*expr.kind else {
            return None;
        };
        if !path.is_single() {
            return None;
        }
        let name = &path.segments[0].name;
        if !name.starts_with(char::is_lowercase) || !row.contains(name) || self.local_exists(name) {
            return None;
        }
        let name = name.clone();
        self.fire(
            Rule::ErrRows,
            expr.span,
            format_args!("declared-row tag `{name}` at a checked position (D52)"),
        );
        Some(Value::Error(Box::new(ErrorValue {
            tag: name,
            payload: Vec::new(),
            // A name reached through a checked position's declared row is a
            // raise by construction, whatever else it spells.
            enum_variant: false,
            enum_module: None,
            // The row rides with the value (wolf-interp#29): handler arm
            // resolution asks the VALUE which row it came through.
            row: row.to_vec(),
        })))
    }

    /// As [`Machine::eval_args`], knowing what is being called.
    ///
    /// The distinction exists for exactly one reason and it is a spec reason:
    /// `[mem.prov.tag]`'s retag point is "`mut`/`read` **parameter** entry",
    /// and a C function has no wolf parameters and no wolf modes. Retagging its
    /// arguments would invent a `read` borrow the language never promised and
    /// then report the callee's own write through it as §7/P2 — a *spurious*
    /// UB verdict on `corpus/ffi.lu`, in the one direction the approximation
    /// contract forbids. What `[mem.boundary.ffi]` and `[mem.prov.expose]` say
    /// happens instead is exposure: "wildcard pointers from FFI behave as
    /// exposed", so a pointer handed to C joins the exposed set and the call is
    /// a foreign havoc that angelic resolution already models.
    ///
    /// `param_rows` carries the callee's declared parameter-row tags by index
    /// where a declaration is in sight (a direct call to a named `fn`) — the
    /// expected rows of the declared-row argument position. `None` means no declaration
    /// is visible from the call site (a closure value, the builtin surface, a
    /// trait-qualified call whose dispatch needs the arguments first): those
    /// positions keep ordinary resolution, honestly narrower than the clause,
    /// exactly as wide as what this machine can know without a type checker.
    ///
    /// The two-phase ruling (2026-09-30): "within one call, arguments
    /// are evaluated left to right, and a `mut` argument's claim takes effect
    /// when the call is entered, not when its argument is evaluated." Each
    /// `mut` claim is held [`HeldWhy::Pending`] while the rest of the list
    /// runs — a later argument may READ the place (`ensure(mut f, f.len + n)`,
    /// `ring_drop(mut r, ring_len(r))`, `fail(mut fl, "{fl.store}")`) but a
    /// write, a move, a second claim or a lend into this same call still
    /// meets it — and the list's end is the call's entry, where every claim
    /// takes effect for the callee's whole extent. A list that stops on a
    /// signal never reaches that entry: the call it was for is never made,
    /// so it is abandoned (wolffe-lang/wolf-interp#163, [`Machine::abandon_args`]).
    fn eval_args_for(
        &mut self,
        args: &[Arg],
        callee: Callee,
        params: Option<&[ParamSite]>,
    ) -> EResult<Args> {
        let call = self.access.open_call();
        let evaluated = self.eval_arg_list(args, callee, params, call)?;
        self.access.enter_call(call);
        Ok(evaluated)
    }

    /// [`eval_args_for`](Machine::eval_args_for)'s list, left to right, with
    /// its `mut` claims pending for `call`.
    ///
    /// A signal out of any argument — `?`'s return, a `return`, a `break`, a
    /// `continue`, a trap — leaves before the call is entered, and a call
    /// never entered has no extent: the list is abandoned, everything it
    /// held or protected withdrawn, and the signal leaves as it left the
    /// argument (wolffe-lang/wolf-interp#163).
    fn eval_arg_list(
        &mut self,
        args: &[Arg],
        callee: Callee,
        params: Option<&[ParamSite]>,
        call: CallId,
    ) -> EResult<Args> {
        let mut list = Args {
            values: Vec::with_capacity(args.len()),
            writebacks: Vec::new(),
            held: 0,
            retags: Vec::new(),
            protectors: Vec::new(),
        };
        match self.fill_arg_list(args, callee, params, call, &mut list) {
            Ok(()) => Ok(list),
            Err(signal) => {
                let span = args.first().map_or(Span::new(0, 0), |arg| arg.span);
                self.abandon_args(&list, span);
                Err(signal)
            }
        }
    }

    /// [`eval_arg_list`](Machine::eval_arg_list)'s loop, filling `list` as
    /// it goes so that what a signal interrupts is still in the caller's
    /// hands.
    fn fill_arg_list(
        &mut self,
        args: &[Arg],
        callee: Callee,
        params: Option<&[ParamSite]>,
        call: CallId,
        list: &mut Args,
    ) -> EResult<()> {
        let Args {
            values,
            writebacks,
            held,
            retags,
            protectors,
        } = list;
        // `read` lends of a `Copy` value this list has made so far, which a
        // later argument's claim on the same place withdraws (wolf-interp#403).
        let mut copy_lends: Vec<CopyLend> = Vec::new();

        for (index, arg) in args.iter().enumerate() {
            match arg.mode {
                Some(ParamMode::Mut) => {
                    let path = self.place_of(&arg.expr)?;
                    self.withdraw_copy_lends(&path, &mut copy_lends, held, retags, protectors);
                    self.check_access(&path, Access::Exclusive, arg.span)?;
                    let value = self.read_whole(&path, arg.span)?;
                    self.fire(
                        Rule::ModeMut,
                        arg.span,
                        format_args!("`mut {path}` held for the call"),
                    );
                    // `[mem.tier0.excl.2]`: `f(mut a.x, mut a.y)` is legal by
                    // `[mem.model.path.disjoint]`. The rule fires when it is
                    // actually being *used* — two exclusive holds over one
                    // base — which is the O1 alias fact made observable.
                    if let Some(sibling) = self.access.disjoint_sibling(&path) {
                        self.fire(
                            Rule::ExclusivityDisjoint,
                            arg.span,
                            format_args!("`{path}` and `{}` are disjoint places", sibling.path),
                        );
                    }
                    self.access.push(Held {
                        path: path.clone(),
                        access: Access::Exclusive,
                        span: arg.span,
                        why: HeldWhy::Pending(call),
                    });
                    *held += 1;
                    // `[mem.prov.tag]`: `mut` parameter entry is a retag point,
                    // and "parameter entry is protector-equivalent: the tag is
                    // protected for the whole call". The child is *Reserved*,
                    // not Active — creation is not a use, which is the
                    // two-phase window `corpus/memory/prov_two_phase.lu` needs.
                    let value = self.pass_argument(
                        callee,
                        &path,
                        value,
                        RetagKind::Mutable,
                        index,
                        retags,
                        protectors,
                        arg.span,
                    );
                    writebacks.push((index, path));
                    values.push(value);
                }
                Some(ParamMode::Take) => {
                    // `take` consumes: the argument moves at the call site
                    // (`[mem.tier0.mode.take]` → `[mem.tier0.move.1]`).
                    let value = self.take_operand(&arg.expr, arg.span)?;
                    values.push(value);
                }
                None => {
                    // `[mem.tier0.excl.4]`: a closure written as the argument
                    // lends its captures into this call.
                    if let ExprKind::Closure { .. } = &*arg.expr.kind {
                        let mut value = self.eval(&arg.expr)?;
                        self.mark_closure_lend(&mut value, call);
                        values.push(value);
                        continue;
                    }
                    // the declared-row argument position (`[gram.expr.tagident]`): the
                    // callee's declared parameter row is the expected row,
                    // asked FIRST — a local place would have shadowed inside
                    // `declared_row_tag`, and everything else (module items,
                    // prelude names, the unresolvable) loses to the tag.
                    let site = params.and_then(|sites| sites.get(index));
                    if let Some(site) = site
                        && let Some(value) = self.declared_row_tag(&arg.expr, &site.row)
                    {
                        values.push(value);
                        continue;
                    }
                    // wolf-interp#256, `[type.numlit.propagate]`: "into a call
                    // it reaches only the declared parameter type" — the
                    // parameter's type is a literal TERM's context, as an
                    // annotation is, so `id(1 << 12)` under `x: wrapping[u8]`
                    // computes at `wrapping[u8]` (16), `id(255 + 1 - 1)` under
                    // `x: u8` leaves `u8` at `255 + 1` (overflow), and
                    // `half(1 / 2)` under `x: f64` divides as floats (0.5).
                    // lupin 0.1.62 computed the term wide and converted the
                    // result at the parameter (4096, 255, 0). A bare literal,
                    // a name or a call keeps the route below.
                    match site.map(|site| site.context) {
                        Some(ArgContext::Int(ty)) if is_int_term(&arg.expr) => {
                            let value = self.eval_int_expected(&arg.expr, ty)?;
                            values.push(value);
                            continue;
                        }
                        Some(ArgContext::Operand(ty)) if is_literal_shaped(&arg.expr) => {
                            let value = self.eval_int_operand(&arg.expr, ty)?;
                            values.push(value);
                            continue;
                        }
                        Some(ArgContext::Float) if is_float_term(&arg.expr) => {
                            let value = self.eval_float_expected(&arg.expr)?;
                            values.push(value);
                            continue;
                        }
                        _ => {}
                    }
                    // Default mode: immutable for the whole call, caller retains
                    // (`[mem.tier0.mode.read]`).
                    let value: Value = match self.live_place(&arg.expr)? {
                        // `[mem.tier0.excl.4]`: a `Copy` value
                        // passed `read` beside this call's own pending claim
                        // on it (`bump(mut a, a)`, `bump(mut p, p.x)`) is a
                        // read that ends before the call, not a lend: it is
                        // read as an operand would be, seeing the value from
                        // before the call, and nothing is held or retagged
                        // for the callee's extent — the claim the call is
                        // about to enter writes that place.
                        Some(path) if self.copy_read_beside_own_claim(&path, call) => {
                            let value = self.read_whole(&path, arg.span)?;
                            self.fire(
                                Rule::ModeRead,
                                arg.span,
                                format_args!("`{path}` read before the call (two-phase)"),
                            );
                            value
                        }
                        Some(path) => {
                            // A read lend INTO this call: held for its whole
                            // extent, so this call's pending claims meet it
                            // (the two-phase ruling's "lend it into the same call").
                            self.check_access_as(
                                &path,
                                Access::Shared,
                                Reach::Lend(call),
                                arg.span,
                            )?;
                            let value = self.read_whole(&path, arg.span)?;
                            self.fire(Rule::ModeRead, arg.span, format_args!("`read {path}`"));
                            *held += 1;
                            // `read` parameter entry retags too, with a Frozen
                            // child: the caller's place is immutable for the
                            // whole call, which is O2 — the SB "holy grail"
                            // load-hoisting fact — as a protector.
                            let minted = protectors.len();
                            let value = self.pass_argument(
                                callee,
                                &path,
                                value,
                                RetagKind::Shared,
                                index,
                                retags,
                                protectors,
                                arg.span,
                            );
                            // wolf-interp#403: a `Copy` value lent here is a
                            // lend only until a later argument of this call
                            // claims the place `mut` (`withdraw_copy_lends`).
                            if is_copy(&value) {
                                copy_lends.push(CopyLend {
                                    index,
                                    path: path.clone(),
                                    span: arg.span,
                                    tag: protectors.get(minted).copied(),
                                });
                            }
                            self.access.push(Held {
                                path,
                                access: Access::Shared,
                                span: arg.span,
                                why: HeldWhy::Call,
                            });
                            value
                        }
                        None => self.eval(&arg.expr)?,
                    };
                    values.push(value);
                }
            }
        }
        // `[mem.model.order]`: "arguments left-to-right before the call". The
        // loop above is that order, and this records it so the trace can be
        // read as evidence rather than taken on trust.
        if !args.is_empty() {
            self.fire(
                Rule::EvalStrictOrder,
                args[0].span,
                format_args!("{} argument(s) evaluated left to right", args.len()),
            );
        }
        Ok(())
    }

    /// An argument list a signal left before its call was entered
    /// (wolffe-lang/wolf-interp#163).
    ///
    /// `[mem.tier0.excl.4]`: a `mut` argument's claim "takes
    /// effect when the call is entered"; `[mem.prov.tag]`: parameter entry's
    /// tag "is protected for the whole call". The call is never made, so
    /// there is no extent for the claim to take effect for and nothing for
    /// the protector to protect: every access this list pushed is released
    /// (its pending claims and its `read` lends — the newest entries of the
    /// set, since every scope and nested list inside an argument has popped
    /// its own), every protector it minted comes off, and the tags nothing
    /// reaches any more go away. Through 0.1.43 the protected Reserved
    /// child stayed, and the next write through the place was a foreign
    /// write to a protected tag — `ub(mem.ub)` on `put(mut xs, v(ok)?)`,
    /// which every wolf tier runs; the claim stayed held until its scope
    /// popped, which the REPL's top level never does.
    fn abandon_args(&mut self, list: &Args, span: Span) {
        self.access.release(list.held);
        for tag in &list.protectors {
            self.prov().unprotect(*tag, span);
        }
        self.prov().prune();
        self.drain_prov();
        if list.held > 0 || !list.protectors.is_empty() {
            self.fire(
                Rule::ModeMut,
                span,
                format_args!(
                    "{} claim(s) and {} protector(s) withdrawn: the call was never entered",
                    list.held,
                    list.protectors.len()
                ),
            );
        }
    }

    /// `[mem.tier0.excl.4]`: "a later argument may not [...] lend it into the
    /// same call (a non-`Copy` place passed `read`, [...] or a closure or `dyn`
    /// value that borrows it)". The compiler's closure env borrows its
    /// captures (`[abi.native.closure]`); this machine copies them where the
    /// closure is written, so through 0.1.42 nothing noticed a closure lent
    /// into the very call that claims one of them (wolffe-lang/wolf-interp#160).
    /// A closure literal written as a bare argument records each capture
    /// whose place meets a claim THIS call holds pending, with the claim's
    /// span; the closure call arm holds each such capture
    /// `mut` for the body's extent, so the body's first access to it traps
    /// `exclusivity` there — `grow2(mut xs, fn() { xs.len })`. A capture the
    /// body never touches traps nothing (the conservatism class). A closure
    /// created inside a nested call lends to that call, and one bound before
    /// the claim is passed as a plain value: neither reaches here.
    fn mark_closure_lend(&mut self, value: &mut Value, call: CallId) {
        let Value::Closure(closure) = value else {
            return;
        };
        let closure = Arc::make_mut(closure);
        let frame = self.frame();
        for (name, _) in &closure.captures {
            let path = Path::local(frame, name.clone());
            if let Some(held) = self
                .access
                .conflict_as(&path, Access::Shared, Reach::Lend(call))
                .filter(|held| held.why == HeldWhy::Pending(call))
            {
                closure.claimed.push((name.clone(), held.span));
            }
        }
    }

    /// Whether a bare place argument passed `read` is the two-phase ruling's `Copy`
    /// read rather than a lend: its value is `Copy`, and it meets a claim
    /// this same call holds pending (`[mem.tier0.excl.4]`: "a later argument
    /// may [...] read the claimed place [...]: a `Copy` value"; a non-`Copy`
    /// place passed `read` is the lend it may not make). Anywhere else the
    /// argument is the lend it always was.
    fn copy_read_beside_own_claim(&mut self, path: &Path, call: CallId) -> bool {
        self.access
            .conflict_as(path, Access::Shared, Reach::Lend(call))
            .is_some_and(|held| held.why == HeldWhy::Pending(call))
            && self.slot_at(path).is_some_and(|slot| is_copy(&slot.value))
    }

    /// wolf-interp#403, `[mem.tier0.excl.4]` the other way round: a `mut`
    /// claim on `path` withdraws every `read` lend of a `Copy` value that an
    /// EARLIER argument of the same list made on a conflicting place. The
    /// claim takes effect when the call is entered, and the lend the clause
    /// forbids is "a non-`Copy` place passed `read`": a `Copy` value passed
    /// `read` is a copy, a read that ended before the claim, exactly as
    /// [`Machine::copy_read_beside_own_claim`] reads one written after it.
    /// Its hold, its parameter-entry tag and its protector come off, so the
    /// claim meets nothing its own call lent. `f(n, mut n)` over an `int` and
    /// `f(name, mut name)` over a `str` run; `f(xs, mut xs)` over a `List`
    /// still meets the lend and traps `exclusivity`.
    fn withdraw_copy_lends(
        &mut self,
        path: &Path,
        copy_lends: &mut Vec<CopyLend>,
        held: &mut usize,
        retags: &mut Vec<(usize, PendingRetag)>,
        protectors: &mut Vec<prov::TagId>,
    ) {
        if copy_lends
            .iter()
            .all(|lend| !lend.path.conflicts_with(path))
        {
            return;
        }
        let mut unprotected = false;
        let mut kept = Vec::with_capacity(copy_lends.len());
        for lend in copy_lends.drain(..) {
            if !lend.path.conflicts_with(path) {
                kept.push(lend);
                continue;
            }
            if self.access.retract_lend(&lend.path, lend.span) {
                *held = held.saturating_sub(1);
            }
            retags.retain(|(index, _)| *index != lend.index);
            if let Some(tag) = lend.tag {
                protectors.retain(|minted| *minted != tag);
                self.prov().unprotect(tag, lend.span);
                unprotected = true;
            }
            self.fire(
                Rule::ModeRead,
                lend.span,
                format_args!(
                    "`{}` read before the call (two-phase): a `Copy` value lends nothing to \
                     the claim after it",
                    lend.path
                ),
            );
        }
        *copy_lends = kept;
        if unprotected {
            self.prov().prune();
            self.drain_prov();
        }
    }

    /// One argument crossing a call boundary.
    #[allow(clippy::too_many_arguments)]
    fn pass_argument(
        &mut self,
        callee: Callee,
        path: &Path,
        value: Value,
        kind: RetagKind,
        index: usize,
        retags: &mut Vec<(usize, PendingRetag)>,
        protectors: &mut Vec<prov::TagId>,
        span: Span,
    ) -> Value {
        match callee {
            Callee::Wolf => self.retag_argument(path, value, kind, index, retags, protectors, span),
            Callee::C => self.expose_to_c(value, span),
        }
    }

    /// A value handed across the C membrane.
    ///
    /// `[mem.prov.expose]`: "Wildcard pointers from FFI behave as exposed."
    /// The pointer keeps its tag — copies of raw pointers are unrestricted
    /// (`[mem.unsafe.raw.1]`) — and the *allocation* gains it as a resolution
    /// candidate, so anything C hands back later resolves angelically to it
    /// rather than to nothing.
    fn expose_to_c(&mut self, value: Value, span: Span) -> Value {
        if let Value::Raw(ptr) = value {
            self.prov().expose(ptr, span);
            self.fire(
                Rule::BoundaryFfi,
                span,
                format_args!(
                    "{ptr} crosses the C membrane: exposed, and the call is a foreign \
                     havoc over what it reaches"
                ),
            );
            self.drain_prov();
        }
        value
    }

    /// The retag at parameter entry (`[mem.prov.tag]`).
    ///
    /// Two shapes, because two things can carry provenance across a call:
    ///
    /// - a **raw pointer value**, which since #189 takes no retag at all: it
    ///   is a copy of the pointer (`[mem.unsafe.sig]`, wolf-interp#181), so
    ///   the callee's accesses are judged under the caller's tag;
    /// - a **Tier-0 place**, whose tag lives beside it in the provenance
    ///   forest. Only `mut` binds the callee's parameter to the child: under
    ///   MVS a `read` parameter is the callee's own copy, so its Frozen child
    ///   is a witness of the caller-side promise rather than an access path
    ///   (`docs/approximation-contract.md` §7.3).
    #[allow(clippy::too_many_arguments)]
    fn retag_argument(
        &mut self,
        path: &Path,
        value: Value,
        kind: RetagKind,
        index: usize,
        retags: &mut Vec<(usize, PendingRetag)>,
        protectors: &mut Vec<prov::TagId>,
        span: Span,
    ) -> Value {
        if let Value::Raw(ptr) = value {
            // `[mem.unsafe.sig]` (wolf-lang#549, R1; wolf-interp#181): "A raw pointer
            // passed by value is a copy of the pointer and nothing more: no
            // retag, no freeze of the pointee" — the compiled tiers give a
            // `*T` parameter no `readonly`/`noalias`, and `[mem.unsafe.raw.1]`
            // gives raw pointers no aliasing assumptions. Passed by `mut` it
            // is the caller's pointer variable, which the call's writeback
            // already is. Until #189 a `read`-mode `*T` parameter was a
            // Frozen, protected child, so a write through it was §7/P2.
            let _ = (kind, retags, protectors, index);
            self.fire(
                Rule::UnsafeRaw,
                span,
                format_args!("{ptr} passes as a copy of the pointer: no retag at parameter entry"),
            );
            return value;
        }
        let key = self.place_key(path);
        let (alloc, child) = self.prov().retag_place(&key, kind, true, span);
        protectors.push(child);
        retags.push((
            index,
            PendingRetag {
                alloc,
                tag: child,
                bind: kind == RetagKind::Mutable,
            },
        ));
        self.drain_prov();
        value
    }

    fn finish_args(
        &mut self,
        writebacks: &[(usize, Path)],
        final_values: &[Value],
        final_moved: &[Option<Span>],
        held: usize,
        protectors: &[prov::TagId],
        span: Span,
    ) {
        self.access.release(held);
        // The call's extent ended: every protector minted for it comes off,
        // and the tags nothing can reach any more go away
        // (`[mem.prov.tag]`'s "protected for the whole call").
        for tag in protectors {
            self.prov().unprotect(*tag, span);
        }
        self.prov().prune();
        self.drain_prov();
        for (index, path) in writebacks {
            let Some(value) = final_values.get(*index) else {
                continue;
            };
            let moved = final_moved.get(*index).copied().flatten();
            let mut was_moved = false;
            if let Some(mut slot) = self.slot_mut(path) {
                was_moved = !slot.is_live();
                slot.state = moved.map_or(SlotState::Live, SlotState::Moved);
                slot.value = value.clone();
            }
            if moved.is_some() || self.lacks_a_part(value) {
                self.note_part_moved(path);
            }
            match moved {
                Some(at) => self.trace_move(path, MoveBy::Mut, at),
                None => self.trace_write(path, was_moved, span),
            }
        }
        if !writebacks.is_empty() {
            self.fire(Rule::ModeMut, span, "`mut` arguments written back");
        }
    }

    // -- statements & blocks -----------------------------------------------

    fn eval_block(&mut self, block: &Block) -> EResult<Value> {
        self.push_scope();
        let result = self.eval_block_body(block);
        // The killed-proc rule (`[conc.proc.kill]`, the decided capture distinction):
        // a KILLED proc's frames unwind without running any further user code —
        // `defer`/`errdefer` included. Contrast cancellation, which flows
        // through the ordinary error-value paths below and runs them
        // (`[conc.cancel.defer]`).
        if matches!(result, Err(Signal::ProcKilled | Signal::Exit(_))) {
            self.pop_scope();
            return result;
        }
        // A TRAP RUNS NO `defer` OR `errdefer`, ANYWHERE (`[conf.trap.exit]`,
        // r05's amendment for wolf-lang#209). Two domains, one sentence:
        //
        //   - inside a proc, the trap is contained at the proc boundary
        //     (`[conc.proc.exit]`, wolf-lang#204's amendment) and containment "runs
        //     the killed-proc sequence", so no further user code runs BELOW
        //     the boundary — `conc/proc_cap_fault_join.lu` pins that by the
        //     marker its below-boundary defer never prints;
        //   - in the ROOT domain death is immediate, so the pending
        //     scope-exit effects of the trapping scope and of every scope
        //     enclosing it are abandoned too.
        //
        // lupin 0.1.22 left the root path running its defers because the clause
        // ruled only the proc and was silent about the root; the letter
        // closed that silence the consistent way — a trap is not an error
        // value and never unwinds (`[abi.native.nounwind]`), and effects
        // that had already run, ran. `faults/trap_skips_root_defers.lu` is
        // the witness: the inner block's defer runs at that block's own
        // exit (before the trap), the root `defer` never does.
        if matches!(result, Err(Signal::Trap(_))) {
            self.pop_scope();
            return result;
        }
        // `errdefer` runs when the scope is left on the error path, and only
        // then (`[err.errdefer]`); `defer` runs on both.
        let errored = match &result {
            Ok(value) => value.is_error(),
            Err(Signal::Return(value)) => value.is_error(),
            Err(Signal::ProcKilled | Signal::Exit(_) | Signal::Trap(_)) => {
                unreachable!("returned above")
            }
            Err(Signal::Ub(_) | Signal::Unsupported(_)) => true,
            Err(Signal::Break(_) | Signal::Continue) => false,
        };
        let defers = self.run_defers(errored);
        // A region value in the block's result moves OUT of the dying scope
        // (wolf-interp#35): name it so teardown skips its wholesale free.
        let escapes = Machine::escaping_regions(&result);
        self.pop_scope_escaping(&escapes);
        match (result, defers) {
            // A pending control transfer cannot mask a terminal outcome in
            // cleanup. An earlier refusal or UB finding keeps its own verdict.
            (
                Err(Signal::Return(_) | Signal::Break(_) | Signal::Continue),
                Err(
                    signal @ (Signal::Trap(_)
                    | Signal::Ub(_)
                    | Signal::Unsupported(_)
                    | Signal::Exit(_)),
                ),
            ) => Err(signal),
            (Ok(value), Ok(())) => Ok(value),
            (Err(signal), _) => Err(signal),
            (Ok(_), Err(signal)) => Err(signal),
        }
    }

    fn eval_block_body(&mut self, block: &Block) -> EResult<Value> {
        for stmt in &block.stmts {
            self.exec(stmt)?;
        }
        match &block.tail {
            // `[gram.expr.block]`: the block's value is its tail expression.
            Some(tail) => {
                let mark = self.place_events.len();
                let expected = self
                    .frames
                    .last()
                    .filter(|frame| frame.body == Some(block.span))
                    .and_then(|frame| frame.ret_int)
                    .filter(|_| is_int_term(tail));
                // A function's tail checks against its declared row, just
                // like `return`: a module function named `format` loses to
                // that mark here, but remains callable everywhere else.
                let tag = self
                    .frames
                    .last()
                    .filter(|frame| frame.body == Some(block.span))
                    .map(|frame| frame.row.clone())
                    .and_then(|row| self.declared_row_tag(tail, &row));
                let value = match (tag, expected) {
                    (Some(tag), _) => Ok(tag),
                    (None, Some(ty)) => self.eval_int_expected(tail, ty),
                    (None, None) => self.eval(tail),
                };
                // #195: a function body's tail is that activation's last
                // word, so the place trace reports it like a statement.
                if self.shared.place_trace.is_some()
                    && self
                        .frames
                        .last()
                        .is_some_and(|frame| frame.body == Some(block.span))
                {
                    let frame = self.frame();
                    self.trace_line(mark, frame, tail.span, true, &value, None);
                }
                let value = value?;
                self.fire(Rule::Block, block.span, "block yields its tail");
                Ok(value)
            }
            None => Ok(Value::Unit),
        }
    }

    fn run_defers(&mut self, errored: bool) -> EResult<()> {
        let Some(frame) = self.frames.last_mut() else {
            return Ok(());
        };
        let Some(scope) = frame.scopes.last_mut() else {
            return Ok(());
        };
        let defers = std::mem::take(&mut scope.defers);
        // LIFO (`[mem.shared.drop.1]`): scope-exit effects run in reverse
        // registration order.
        for (on_error, expr) in defers.into_iter().rev() {
            if on_error && !errored {
                continue;
            }
            let rule = if on_error {
                Rule::ErrDefer
            } else {
                Rule::DeferLifo
            };
            self.fire(rule, expr.span, "scope-exit effect");
            self.eval(&expr)?;
        }
        Ok(())
    }

    fn exec(&mut self, stmt: &Stmt) -> EResult<()> {
        if self.shared.place_trace.is_none() {
            return self.exec_stmt(stmt);
        }
        // #195: one place-trace line per statement, after it ran.
        let mark = self.place_events.len();
        let frame = self.frame();
        let result = self.exec_stmt(stmt);
        let to = match &stmt.kind {
            StmtKind::Binding(binding) => match &*binding.pattern.kind {
                PatKind::Binding(ident) => Some((binding.value.span, ident.name.as_str())),
                _ => None,
            },
            _ => None,
        };
        self.trace_line(mark, frame, stmt.span, false, &result, to);
        result
    }

    fn exec_stmt(&mut self, stmt: &Stmt) -> EResult<()> {
        self.step()?;
        match &stmt.kind {
            StmtKind::Binding(binding) => self.exec_binding(binding),
            StmtKind::Assign {
                place,
                op,
                value,
                take,
            } => self.exec_assign(place, *op, value, *take, stmt.span),
            StmtKind::Defer { on_error, expr } => {
                if let Some(frame) = self.frames.last_mut()
                    && let Some(scope) = frame.scopes.last_mut()
                {
                    scope.defers.push((*on_error, expr.clone()));
                }
                Ok(())
            }
            StmtKind::AssumeNoalias(operands) => self.exec_assume_noalias(operands, stmt.span),
            StmtKind::Expr(expr) => {
                self.eval(expr)?;
                Ok(())
            }
            StmtKind::Item(item) => {
                // #38 (wolf-lang#116b): a nested named `fn` RESOLVES — it
                // binds like a `let` whose value is a capture-free fn value
                // (the closure recipe with a declared signature). Every other
                // item kind in statement position stays inert, as before.
                if let crate::ast::ItemKind::Fn(decl) = &item.kind {
                    return self.exec_nested_fn(decl, stmt.span);
                }
                Ok(())
            }
        }
    }

    /// A nested named `fn` in statement position (#38, the compiler's #116b
    /// twin): the capture-free shape checks as a fn value with a name and
    /// binds like a `let`, so a direct call, a pass to a higher-order fn,
    /// and a call through a later binding all resolve.
    ///
    /// The scoped-out shapes refuse BY NAME — the counterparty's scoped v1
    /// refuses the same set, so an honest `unsupported` here is parity, not
    /// a gap: captures of enclosing locals (`typecheck/nested_fn_capture.lu`
    /// pins the refusal; "bind a closure instead"), generics, an error row
    /// on the nested return, and `self`. Parameter modes are not among them
    /// since #172 (wolf-lang#485, wolf-lang#466; wolf-interp#169): a nested fn that
    /// declares one binds with its declaration and is called with the module
    /// fn's convention ([`ClosureValue::decl`]).
    fn exec_nested_fn(&mut self, decl: &FnDecl, span: Span) -> EResult<()> {
        let name = &decl.name.name;
        if !decl.generics.is_empty() {
            return unsupported(format!(
                "nested fn `{name}` declares generics; a nested fn is the capture-free \
                 closure recipe and its scoped v1 holds no type parameters — lift it to \
                 the module (#38)"
            ));
        }
        // Both row spellings on the return refuse: the postfix row
        // (`-> int ! {none}` — RetType's own or the Fallible type's) and the
        // bang union (`-> !int`).
        let rowed_return = decl.ret.as_ref().is_some_and(|ret| {
            ret.row.is_some()
                || matches!(
                    &*ret.ty.kind,
                    TypeKind::ErrorUnion(_) | TypeKind::Fallible { .. }
                )
        });
        if rowed_return {
            return unsupported(format!(
                "nested fn `{name}` declares an error row on its return; rows on a nested \
                 return are outside the scoped v1 — lift it to the module (#38)"
            ));
        }
        if decl.variadic.is_some() {
            return unsupported(crate::variadic::call_refusal(decl));
        }
        let Some(body) = &decl.body else {
            return unsupported(format!(
                "nested fn `{name}` has no body; only `extern` items are bodyless and the \
                 extern surface is not a statement's"
            ));
        };
        let mut params = Vec::new();
        for param in &decl.params {
            let ParamKind::Named { name: pname, .. } = &param.kind else {
                return unsupported(format!(
                    "nested fn `{name}` takes `self`; methods belong to impl blocks"
                ));
            };
            params.push(pname.name.clone());
        }
        let body_expr = Expr {
            kind: Box::new(ExprKind::Block(body.clone())),
            span: decl.span,
            anchor: "gram.item.fn",
        };
        // The capture question, asked the way `eval_closure` asks it: the
        // body's free single names, minus the parameters. A free name that is
        // a live LOCAL of the enclosing frame is a capture, and captures are
        // the refused shape — an environment belongs to closure VALUES a
        // binding claims. Module items, globals and prelude names are not
        // captures; they resolve at call time as they do everywhere.
        let mut bound: BTreeSet<String> = params.iter().cloned().collect();
        let mut used = BTreeSet::new();
        // No module row vocabulary here (this machine's evaluator carries no
        // `sema::Module`), so every match arm reads as the binding it is —
        // the conservative half of `lint::pattern_is_tag`, and the direction
        // that cannot invent a capture (wolf-interp#45).
        crate::lint::free_names(&body_expr, &mut bound, &mut used, &BTreeSet::new());
        for free in &used {
            if self.local_exists(free) {
                return unsupported(format!(
                    "nested fn `{name}` captures the enclosing local `{free}` (bind a \
                     closure instead) — the scoped v1 is capture-free on every lane (#38)"
                ));
            }
        }
        let moded = decl.params.iter().any(|param| param.mode.is_some());
        self.fire(
            Rule::Call,
            span,
            format_args!(
                "nested fn `{name}` binds {}",
                if moded {
                    "capture-free with its declared modes: a call is a module fn's call \
                     (wolf-interp#169)"
                } else {
                    "as a capture-free fn value, like a `let`"
                }
            ),
        );
        self.declare(
            name,
            Slot::live(Value::Closure(Arc::new(ClosureValue {
                params,
                body: body_expr,
                captures: Vec::new(),
                loans: Vec::new(),
                claimed: Vec::new(),
                decl: moded.then(|| Box::new(decl.clone())),
            }))),
        );
        Ok(())
    }

    fn exec_binding(&mut self, binding: &Binding) -> EResult<()> {
        // #168 (`[type.row.match]`): what the binding's annotation or
        // initializer statically says the name holds, read before anything
        // runs (a shadowing `let m = m[k]` reads the outer `m`), recorded
        // once the pattern has bound.
        let known = match &*binding.pattern.kind {
            PatKind::Binding(_) => {
                let locals = |name: &str| self.known_of(name);
                let callee = |path: &crate::ast::Path| self.callee_row(path);
                crate::rowmatch::known_of_binding(binding, &locals, &callee)
            }
            _ => None,
        };
        let result = self.exec_binding_inner(binding);
        if result.is_ok()
            && let Some(known) = known
            && let PatKind::Binding(ident) = &*binding.pattern.kind
        {
            self.set_known(&ident.name, known);
        }
        result
    }

    fn exec_binding_inner(&mut self, binding: &Binding) -> EResult<()> {
        // the declared-row annotated-`let`/`var` position (`[gram.expr.tagident]`): the
        // annotation's declared row is the initializer's expected row, asked
        // before ordinary resolution — locals shadow, module items lose.
        // `rows/tag_let_position.lu` pins the spec reading (bind, run the
        // handler); the compiler's CHECKED lane mishandles this shape
        // (wolf-lang#122) and this machine matches spec/native, not checked.
        if let Some(ty) = &binding.ty {
            let row = crate::sema::type_tags(ty);
            if !row.is_empty()
                && let Some(value) = self.declared_row_tag(&binding.value, &row)
            {
                return self.bind_pattern(&binding.pattern, value);
            }
        }
        // The s128 element-move discipline (#173): an un-annotated product
        // pattern over a live place binds element-wise — each element is its
        // own place, so the pattern consumes exactly what it binds and a
        // wildcard touches nothing (`[mem.tier0.move.2]`). An annotated
        // binding keeps the value path below, so the annotation logic stays
        // the single owner of coercion.
        if binding.ty.is_none()
            && matches!(
                &*binding.pattern.kind,
                PatKind::Tuple(_) | PatKind::Struct { .. }
            )
            && let Some(path) = self.live_place(&binding.value)?
        {
            return self.bind_pattern_from_place(&binding.pattern, &path, binding.value.span);
        }
        // `[type.numlit.adopt]`: a float-typed binding is a float
        // expectation. Propagate it into the initializer so an integer-literal
        // term adopts float BEFORE its operators run — `let x: f64 = 1 / 2` is
        // `0.5`, float division, not the C integer-division footgun
        // (`[type.numlit.propagate]`). Its int twin (`let n: int = 1 / 2` → `0`)
        // takes the ordinary path and defaults to int.
        let expect_float = binding.ty.as_ref().and_then(float_ty_name).is_some();
        // The int twin of that expectation, for a TERM (#255,
        // wolf-interp#251): `let r: wrapping[u8] = 1 << 9` meets `wrapping[u8]`
        // before `<<` runs, so the count masks to the width and the answer is
        // 2 — the compiler's machines', where computing the two literals wide
        // made 512 and trapped. A bare literal keeps the range check below.
        let expect_int = binding
            .ty
            .as_ref()
            .and_then(int_of_type)
            .filter(|_| is_int_term(&binding.value));
        // Initialization moves (`[mem.tier0.move.1]`) unless the source is a
        // `Copy`-shaped value or is not a place at all.
        let value = if expect_float {
            self.eval_float_expected(&binding.value)?
        } else if let Some(ty) = expect_int {
            self.eval_int_expected(&binding.value, ty)?
        } else {
            self.eval_for_init(&binding.value)?
        };
        // The negatives the numeric-literal rules pin hard. Adoption is a LITERAL's privilege
        // (`[type.numlit.value]`): a concrete int VALUE never becomes a float —
        // `let n = 0; let x: f64 = n` is refused, the conversion is spelled
        // `n as f64`. And adoption is one-directional (`[type.numlit.adopt]`): a
        // `{float}` literal never satisfies an integer expectation —
        // `let n: int = 0.0` is refused. A tree-walk has no static E0401, so the
        // honest refusal is `unsupported` (the census conservatism class);
        // never a silent adopt.
        if expect_float && matches!(&value, Value::Int(_, ty) if !ty.literal) {
            return unsupported(
                "a concrete `int` value does not adopt a float type; adoption is a literal's \
                 privilege (D54.3, `[type.numlit.value]`) — spell the conversion `as f64`",
            )
            .map(|_: Value| ());
        }
        if !expect_float
            && binding
                .ty
                .as_ref()
                .is_some_and(|ty| int_of_type(ty).is_some())
            && matches!(&value, Value::Float(_))
        {
            return unsupported(
                "a `{float}` literal never satisfies an integer expectation; adoption is \
                 one-directional (D54.1, `[type.numlit.adopt]`) — `0.0` is not an integer",
            )
            .map(|_: Value| ());
        }
        // the negative ([type.char]): `char` is not an integer type and
        // adopts no numeric literal — `let c: char = 65` is the checker's
        // type error. A tree-walk has no static code for it, so the honest
        // refusal is `unsupported` (the conservatism class), never a silent
        // adoption; the conversion is spelled `65 as char`, and it traps on
        // a non-scalar. The reverse direction is refused on the same
        // grounds: a `char` value satisfies no numeric expectation.
        let char_expected = binding
            .ty
            .as_ref()
            .and_then(crate::sema::head_name)
            .is_some_and(|name| name == "char");
        if char_expected && matches!(&value, Value::Int(..) | Value::Float(_)) {
            return unsupported(
                "`char` adopts no numeric literal (D58, `[type.char]`) — spell the \
                 conversion `n as char`, which traps on a non-scalar",
            )
            .map(|_: Value| ());
        }
        if !char_expected
            && binding
                .ty
                .as_ref()
                .is_some_and(|ty| int_of_type(ty).is_some() || float_ty_name(ty).is_some())
            && matches!(&value, Value::Char(_))
        {
            return unsupported(
                "a `char` value satisfies no numeric expectation (D58, `[type.char]`) — \
                 the total direction is spelled `c as int`",
            )
            .map(|_: Value| ());
        }
        // the `byte` negative ([type.byte]), which is `[type.char]`'s for `char` word for
        // word: `byte` is not an integer type and adopts NO numeric literal in
        // any position. `let b: byte = 65` is not a narrowing — it is a
        // literal that has no byte to become — and the counterparty answers
        // E0401 whose note names the fix. A tree-walk has no static code for
        // it, so the honest refusal is `unsupported` (the conservatism class),
        // never a silent adoption; the spelling is `65 as byte`, which keeps
        // the low eight bits.
        let byte_expected = binding
            .ty
            .as_ref()
            .and_then(crate::sema::head_name)
            .is_some_and(|name| name == "byte");
        if byte_expected && matches!(&value, Value::Int(..) | Value::Float(_)) {
            return unsupported(
                "`byte` adopts no numeric literal (D72, `[type.byte]`) — spell the \
                 conversion `n as byte`, which keeps the low eight bits",
            )
            .map(|_: Value| ());
        }
        if !byte_expected
            && binding
                .ty
                .as_ref()
                .is_some_and(|ty| int_of_type(ty).is_some() || float_ty_name(ty).is_some())
            && matches!(&value, Value::Byte(_))
        {
            return unsupported(
                "a `byte` value satisfies no numeric expectation (D72, `[type.byte]`) — \
                 the total direction is spelled `b as int`",
            )
            .map(|_: Value| ());
        }
        let value = complement_adopt(&binding.value, value, binding.ty.as_ref());
        let was_literal = matches!(&value, Value::Int(_, ty) if ty.literal);
        let value = coerce(value, binding.ty.as_ref());
        // A literal meets its context HERE (issue #14): the annotation types
        // it (coerce above), or `[arith.literal.default]`'s i32 rule applies.
        // Either way the value is range-checked against the type it just
        // took, which is where `let x: i32 = 4_503_599_627_370_496` stops —
        // the checker's E0401 statically; the overflow trap is the closest
        // dynamic reading, never a silent out-of-range retag.
        let value = match value {
            Value::Int(v, ty) if was_literal => {
                let ty = if ty.literal {
                    self.fire(
                        Rule::LiteralDefault,
                        binding.value.span,
                        "literals default to i32",
                    );
                    IntTy::I32
                } else {
                    ty
                };
                if ty.holds(v) {
                    Value::Int(v, ty)
                } else {
                    return self
                        .trap(
                            TrapKind::Overflow,
                            Rule::ArithChecked,
                            binding.value.span,
                            format!(
                                "the literal {v} is outside `{}`, the binding's type — checked \
                                 arithmetic traps in every profile (X3)",
                                ty.name()
                            ),
                            None,
                        )
                        .map(|_: Value| ());
                }
            }
            value => value,
        };
        self.bind_pattern(&binding.pattern, value)
    }

    /// Evaluates an initializer under a float expectation. The
    /// expectation reaches down through the arithmetic/comparison operators that
    /// form one term (`[type.numlit.propagate]`), so an integer LITERAL at any
    /// leaf adopts float and the operator runs as float arithmetic. The reach is
    /// exactly those operators and a transparent `(…)` group: it does not cross
    /// into a call or any other expression shape, matching the clause's "the
    /// term connected by these operators". A concrete int VALUE leaf is left as
    /// an int, so `[type.numlit.value]`'s refusal still catches it.
    fn eval_float_expected(&mut self, expr: &Expr) -> EResult<Value> {
        match &*expr.kind {
            ExprKind::Group(inner) => self.eval_float_expected(inner),
            ExprKind::Binary { op, lhs, rhs }
                if matches!(
                    op,
                    BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Rem
                        | BinOp::Lt
                        | BinOp::Le
                        | BinOp::Gt
                        | BinOp::Ge
                        | BinOp::Cmp
                ) =>
            {
                let left = self.eval_float_expected(lhs)?;
                let right = self.eval_float_expected(rhs)?;
                self.binary(*op, left, right, expr.span)
            }
            ExprKind::Unary {
                op: UnOp::Neg,
                operand,
            } => match self.eval_float_expected(operand)? {
                Value::Float(v) => Ok(Value::Float(-v)),
                Value::Int(v, ty) if ty.literal => {
                    self.checked(IntTy::LITERAL_WIDE, v.checked_neg(), expr.span, "negation")
                }
                Value::Int(v, ty) => self.checked(ty, v.checked_neg(), expr.span, "negation"),
                other => unsupported(format!("`-` needs a number, got {}", other.kind())),
            },
            // A leaf: evaluate normally, then adopt an integer LITERAL to float.
            // A value or any non-numeric leaf is returned untouched.
            _ => {
                let value = self.eval_for_init(expr)?;
                Ok(match value {
                    Value::Int(v, ty) if ty.literal => Value::Float(v as f64),
                    other => other,
                })
            }
        }
    }

    /// Evaluates an integer TERM under the integer type `ty` its context
    /// declares (#255, wolf-interp#251): every integer literal at a leaf of
    /// the arithmetic and bitwise operators that form the term adopts `ty`
    /// before its operator runs, so the operator computes at `ty` — a
    /// `wrapping[T]` shift masks its count to `T`'s width (`1 << 9` at
    /// `wrapping[u8]` is 2, `255 >> 8` is 255) and a plain type traps where
    /// the term leaves it (`255 + 1 - 1` at `u8`), as on the compiler's
    /// machines. The reach is [`Machine::eval_float_expected`]'s: those operators, a
    /// `(…)` group and `-`; a call or any other shape is a leaf evaluated as
    /// ever, and a concrete value leaf keeps its own type.
    fn eval_int_expected(&mut self, expr: &Expr, ty: IntTy) -> EResult<Value> {
        match &*expr.kind {
            ExprKind::Group(inner) => self.eval_int_expected(inner, ty),
            ExprKind::Binary { op, lhs, rhs } if is_int_term_op(*op) => {
                let left = self.eval_int_expected(lhs, ty)?;
                let right = self.eval_int_expected(rhs, ty)?;
                self.binary(*op, left, right, expr.span)
            }
            ExprKind::Unary {
                op: UnOp::Neg,
                operand,
            } => match self.eval_int_expected(operand, ty)? {
                Value::Int(v, at) => self.checked(at, v.checked_neg(), expr.span, "negation"),
                other => unsupported(format!("`-` needs a number, got {}", other.kind())),
            },
            ExprKind::Int(_) => Ok(match self.eval(expr)? {
                Value::Int(v, at) if at.literal => Value::Int(v, ty),
                other => other,
            }),
            // An operand, read as any operand is (`binary`'s own `eval`):
            // never an initialiser's consume, so `i = i + 1` reads `i`
            // without a copy event in the place trace (`tests/place_trace`'s
            // `many` golden).
            _ => self.eval(expr),
        }
    }

    /// [`Machine::eval_int_expected`] for an operand no declared parameter
    /// converts afterwards (`[type.numlit.adopt]`, `[type.numlit.propagate]`).
    /// A literal that `ty` cannot hold is the compiler's E0415, on its own, in
    /// a term, and with the `-` that makes it negative; at run time it is the
    /// overflow trap, as at an annotated binding. `!` takes the type its
    /// context expects, as `-` does.
    fn eval_int_operand(&mut self, expr: &Expr, ty: IntTy) -> EResult<Value> {
        let literal = match &*expr.kind {
            ExprKind::Group(inner) => return self.eval_int_operand(inner, ty),
            ExprKind::Binary { op, lhs, rhs } if is_int_term_op(*op) => {
                let left = self.eval_int_operand(lhs, ty)?;
                let right = self.eval_int_operand(rhs, ty)?;
                return self.binary(*op, left, right, expr.span);
            }
            ExprKind::Unary {
                op: UnOp::Neg,
                operand,
            } if is_int_literal(operand) => self.eval(expr)?,
            ExprKind::Unary {
                op: op @ (UnOp::Neg | UnOp::Not),
                operand,
            } => {
                return match (op, self.eval_int_operand(operand, ty)?) {
                    (UnOp::Neg, Value::Int(v, at)) => {
                        self.checked(at, v.checked_neg(), expr.span, "negation")
                    }
                    // Every bit flips: `max - v` unsigned, `-1 - v` signed.
                    (_, Value::Int(v, at)) => Ok(Value::Int(
                        if at.signed { !v } else { at.range().1 - v },
                        at,
                    )),
                    (_, other) => {
                        unsupported(format!("`-` and `!` need a number, got {}", other.kind()))
                    }
                };
            }
            ExprKind::Int(_) => self.eval(expr)?,
            _ => return self.eval(expr),
        };
        match literal {
            Value::Int(v, at) if at.literal && !ty.holds(v) => self.trap(
                TrapKind::Overflow,
                Rule::ArithChecked,
                expr.span,
                format!(
                    "the literal {v} is outside `{}`, the parameter's type",
                    ty.name()
                ),
                None,
            ),
            Value::Int(v, at) if at.literal => Ok(Value::Int(v, ty)),
            other => Ok(other),
        }
    }

    /// The path an expression denotes, but only when that path denotes storage
    /// that exists right now.
    ///
    /// `xs[3]` on a one-element list *is* a well-formed place expression and is
    /// *not* a place: the difference is the `bounds` trap, and it belongs to the
    /// value path (`builtin::index`), not to a "this is not a place" gap.
    ///
    /// A member or index expression whose place has no slot (`g[f()].len`,
    /// `g[f()]` out of range) has had its operands evaluated here all the
    /// same; the path is left in [`Machine::evaluated_place`] for the `eval`
    /// of `expr` the caller makes next, so they run once (wolf-interp#151).
    fn live_place(&mut self, expr: &Expr) -> EResult<Option<Path>> {
        match self.place_of(expr) {
            Ok(path) if self.slot_at(&path).is_some() => Ok(Some(path)),
            Ok(path) => {
                if matches!(
                    &*expr.kind,
                    ExprKind::Member { .. } | ExprKind::BracketApply { .. }
                ) {
                    self.evaluated_place = Some((expr_key(expr), path));
                }
                Ok(None)
            }
            Err(Signal::Unsupported(_)) => Ok(None),
            Err(other) => Err(other),
        }
    }

    /// A cast's operand. #276 (wolf-interp#274; `[mem.tier0.move.3]`): an
    /// adapter cast is a value conversion (free, both ways), so a PLACE
    /// cast by value is consumed as an initializer consumes it — a
    /// `Copy`-shaped value copied, anything else moved. Every cast of a
    /// non-`Copy` value the cast set admits is an adapter cast (into or out
    /// of a `distinct` of a container or a struct). And `x as str` is one
    /// out of an adapter of `str` — nothing else casts to `str` — which
    /// moves although its `str` would copy: an adapter of `str` is not
    /// Copy (wolf-lang#824: "a Copy `distinct str` would let region bytes escape").
    /// `as dyn T` points AT its operand (E0810's rule) and a raw-pointer
    /// cast retypes an address: neither consumes.
    fn eval_cast_operand(&mut self, inner: &Expr, ty: &Type) -> EResult<Value> {
        if matches!(&*ty.kind, TypeKind::Dyn(_) | TypeKind::RawPointer(_)) {
            return self.eval(inner);
        }
        let Some(path) = self.live_place(inner)? else {
            return self.eval(inner);
        };
        let out_of_str_adapter = matches!(&*ty.kind, TypeKind::Path { path, args }
            if args.is_empty() && path.is_single() && path.segments[0].name == "str");
        if out_of_str_adapter && matches!(self.read_whole(&path, inner.span)?, Value::Str(_)) {
            self.fire(
                Rule::ValueSemantics,
                inner.span,
                "move (an adapter of `str` is not Copy)",
            );
            return self.move_path(&path, inner.span);
        }
        self.consume_place(&path, inner.span)
    }

    /// A field initializer has a numeric context before the field is ever
    /// read ([type.numlit]). Look up the declaration at the construction
    /// site, not in the module of a later reader of the value.
    fn integer_field(&self, path: &crate::ast::Path, field: &str) -> Option<IntTy> {
        let program = &self.shared.program;
        let current = &self.frames.last()?.module;
        let def = match path.segments.as_slice() {
            [name] => program.lookup(current, &name.name, false)?,
            [module, name] if program.modules.get(current)?.uses.contains(&module.name) => {
                program.lookup(&module.name, &name.name, true)?
            }
            _ => return None,
        };
        let Def::Struct(def) = def else { return None };
        let ty = &def.fields.iter().find(|f| f.name.name == field)?.ty;
        // An unresolved type parameter is not the default integer type.
        crate::lint::int_spelling(ty)?;
        int_of_type(ty)
    }

    fn field_initializer(
        &mut self,
        path: &crate::ast::Path,
        field: &crate::ast::FieldInit,
    ) -> EResult<Value> {
        let expr = &field.value;
        if is_int_term(expr)
            && let Some(ty) = self.integer_field(path, &field.name.name)
        {
            return self.eval_int_expected(expr, ty);
        }
        // Preserve the ordinary consume path for places and shorthand.
        let value = self.eval_for_init(expr)?;
        if let Value::Int(v, at) = value
            && at.literal
            && let Some(ty) = self.integer_field(path, &field.name.name)
        {
            if !ty.holds(v) {
                return self.fault(
                    TrapKind::Overflow,
                    Rule::ArithChecked,
                    expr.span,
                    format!(
                        "the literal {v} is outside `{}`, the field's type",
                        ty.name()
                    ),
                );
            }
            return Ok(Value::Int(v, ty));
        }
        Ok(value)
    }

    /// Evaluates an initializer: a bare place expression *moves*.
    fn eval_for_init(&mut self, expr: &Expr) -> EResult<Value> {
        match self.live_place(expr)? {
            Some(path) => self.consume_place(&path, expr.span),
            None => self.eval(expr),
        }
    }

    /// Consumes one place as an initializer does: a `Copy`-shaped value is
    /// copied, anything else moves out (`[mem.tier0.move.1]`/`.3`).
    fn consume_place(&mut self, path: &Path, span: Span) -> EResult<Value> {
        let value = self.read_whole(path, span)?;
        if is_copy(&value) {
            self.fire(Rule::ValueSemantics, span, "copy (Copy-shaped value)");
            self.trace_copy(path, CopyBy::Plain, span);
            Ok(value)
        } else {
            self.move_path(path, span)
        }
    }

    /// Binds a destructuring pattern element-wise FROM ITS PLACE.
    ///
    /// `[mem.tier0.move.2]`'s partial-move discipline, the s128 landing
    /// (#173): each element of a product is its own place, so `let (x, _) =
    /// p` consumes `p.0` ONLY — the wildcard touches nothing and `p.1` stays
    /// readable after the destructure. The corpus pins both halves
    /// (`memory/destructure_partial_live.lu` reads the untouched element;
    /// `memory/destructure_partial_move.lu` is the fault twin, E1001's
    /// dynamic counterpart at the element that DID move).
    ///
    /// Only the product spine is walked structurally; every other pattern
    /// shape consumes its whole sub-place and binds by value, exactly as the
    /// initializer path always did.
    fn bind_pattern_from_place(
        &mut self,
        pattern: &Pattern,
        path: &Path,
        span: Span,
    ) -> EResult<()> {
        match &*pattern.kind {
            // A wildcard consumes nothing: the element it discards is not
            // read, not claimed, and not moved.
            PatKind::Wildcard => Ok(()),
            PatKind::Tuple(items) => {
                let arity = match self.slot_at(path) {
                    Some(slot) => match &slot.value {
                        Value::Tuple(slots) => Some(slots.len()),
                        _ => None,
                    },
                    None => None,
                };
                let Some(arity) = arity else {
                    return unsupported(
                        "a tuple pattern needs a tuple place; shape mismatches are the type \
                         checker's"
                            .to_owned(),
                    );
                };
                if arity != items.len() {
                    return unsupported(
                        "tuple pattern arity does not match the value; the type checker owns this"
                            .to_owned(),
                    );
                }
                for (i, sub) in items.iter().enumerate() {
                    let elem = path.clone().project(Proj::Index(i as i128));
                    self.bind_pattern_from_place(sub, &elem, span)?;
                }
                Ok(())
            }
            PatKind::Struct {
                path: struct_path,
                fields,
                rest,
            } => {
                // `[gram.pat.struct]` over a place: named fields consume
                // their own sub-place (`Proj::Field(name)`, the s128 tuple
                // precedent generalized), omission and `..` stay live.
                let shape = self.slot_at(path).and_then(|slot| match &slot.value {
                    Value::Struct { name, fields, .. } => Some((
                        name.clone(),
                        fields.iter().map(|(f, _)| f.clone()).collect::<Vec<_>>(),
                    )),
                    _ => None,
                });
                let Some((value_name, field_names)) = shape else {
                    return unsupported(
                        "a struct pattern needs a struct place; shape mismatches are the type \
                         checker's"
                            .to_owned(),
                    );
                };
                check_struct_pattern(struct_path, fields, *rest, &value_name, &field_names)?;
                for field in fields {
                    let sub_place = path.clone().project(Proj::Field(field.name.name.clone()));
                    match &field.pattern {
                        Some(sub) => self.bind_pattern_from_place(sub, &sub_place, span)?,
                        // Shorthand: the field binds under its own name —
                        // a consuming leaf.
                        None => {
                            let value = self.consume_place(&sub_place, span)?;
                            self.declare(&field.name.name, Slot::live(value));
                        }
                    }
                }
                Ok(())
            }
            // The leaf (a binding, an `@`, or a refutable shape the value
            // path refuses): consume this sub-place whole and bind by value.
            _ => {
                let value = self.consume_place(path, span)?;
                self.bind_pattern(pattern, value)
            }
        }
    }

    fn bind_pattern(&mut self, pattern: &Pattern, value: Value) -> EResult<()> {
        match &*pattern.kind {
            PatKind::Wildcard => Ok(()),
            PatKind::Binding(ident) => {
                self.declare(&ident.name, Slot::live(value));
                Ok(())
            }
            PatKind::Tuple(items) => {
                let Value::Tuple(slots) = value else {
                    return unsupported(format!(
                        "a tuple pattern was given {}; shape mismatches are the type checker's",
                        value.kind()
                    ));
                };
                if slots.len() != items.len() {
                    return unsupported(
                        "tuple pattern arity does not match the value; the type checker owns this"
                            .to_owned(),
                    );
                }
                for (sub, slot) in items.iter().zip(slots) {
                    self.bind_pattern(sub, slot.value)?;
                }
                Ok(())
            }
            PatKind::Struct { path, fields, rest } => {
                // `[gram.pat.struct]` over a VALUE (a call result, an
                // element already bound out of its place): the struct comes
                // apart by field name over `Value::Struct`, the same field-
                // set rules as the place path.
                let Value::Struct {
                    name,
                    fields: mut slots,
                    ..
                } = value
                else {
                    return unsupported(format!(
                        "a struct pattern was given {}; shape mismatches are the type checker's",
                        value.kind()
                    ));
                };
                let field_names: Vec<String> = slots.iter().map(|(f, _)| f.clone()).collect();
                check_struct_pattern(path, fields, *rest, &name, &field_names)?;
                for field in fields {
                    let index = slots
                        .iter()
                        .position(|(f, _)| *f == field.name.name)
                        .expect("the field set was checked");
                    let value = std::mem::replace(&mut slots[index].1.value, Value::Unit);
                    match &field.pattern {
                        Some(sub) => self.bind_pattern(sub, value)?,
                        None => self.declare(&field.name.name, Slot::live(value)),
                    }
                }
                Ok(())
            }
            PatKind::At { name, pattern } => {
                self.declare(&name.name, Slot::live(value.clone()));
                self.bind_pattern(pattern, value)
            }
            _ => unsupported(
                "only irrefutable patterns bind here; a refutable one needs `match`".to_owned(),
            ),
        }
    }

    /// One `take` operand: a live place MOVES out (`[mem.tier0.mode.take]` →
    /// `[mem.tier0.move.1]`), anything else is evaluated. Shared by a `take`
    /// call argument and the one moded store, `xs[i] = take v`
    /// (`[gram.expr.assign]`, wolf-lang#438), which means what `push(take v)`
    /// means — so both give the same answer on a `read` parameter too.
    fn take_operand(&mut self, expr: &Expr, span: Span) -> EResult<Value> {
        let Some(path) = self.live_place(expr)? else {
            return self.eval(expr);
        };
        // `[mem.tier0.mode.read]` (wolf-lang#358, wolf-lang#60): "a `read` parameter
        // cannot be given away either, so spelling `take` on it at an inner
        // call site is refused with the same code as a write (E1014)". The
        // dynamic row is the write's — `exclusivity` — and the barrier is the
        // write's too: the innermost binding of the base decides, so `var b =
        // copy b` then `take b` gives away a local and passes, as it does on
        // the compiler.
        if let Some(param_span) = self.read_param_write(&path) {
            return self.trap(
                TrapKind::Exclusivity,
                Rule::ModeRead,
                span,
                format!(
                    "`take {path}` gives away the read-mode parameter `{}`: the default \
                     (unwritten) mode reads a value the caller retains, so it cannot be moved \
                     out any more than written through (`[mem.tier0.mode.read]`, wolf-lang#60) \
                     — `copy` it and hand the duplicate on, or declare the parameter `take`",
                    path.base
                ),
                Some((
                    param_span,
                    format!("`{}` bound in read mode here", path.base),
                )),
            );
        }
        self.fire(Rule::ModeTake, span, format_args!("`take {path}`"));
        self.move_path_by(&path, span, MoveBy::Take)
    }

    /// The store's lexical root decides whether it is outer; the old
    /// container header, when there is one, decides where the copy lands.
    fn copy_destination(&mut self, path: &Path) -> Option<RegionId> {
        let frame = self.frames.get(path.frame)?;
        let (scope_index, local_index) =
            frame
                .scopes
                .iter()
                .enumerate()
                .rev()
                .find_map(|(i, scope)| {
                    scope
                        .locals
                        .iter()
                        .rposition(|(name, _)| name == &path.base)
                        .map(|j| (i, j))
                })?;
        let ambient = frame.scopes[scope_index].homes[local_index];
        // `[mem.region.outer-write]` is lexical in this activation. A
        // caller's region context must not change how a callee compiled
        // once interprets `copy`. A mut parameter (scope 0) is outer to
        // every region/in block opened by this function.
        let outer = frame.scopes[scope_index + 1..]
            .iter()
            .any(|scope| scope.region_boundary);
        // wolf-interp#310: a CONTAINER store through a `mut` parameter — a
        // push, an index or `Map` store, a `List` or `Map` replaced — is one
        // of the clause's clean stores wherever it sits in the callee:
        // `copy e` there is made in the container's own region, so a
        // caller's block keeps nothing of it (wolf-lang#998's
        // `region_outer_write_push_copy_call.lu`, yew's allocator). A flat
        // field or whole store of anything else keeps the earlier reading:
        // with no lexical block, no copy materializes merely because the
        // parameter is inout.
        let through_mut = !outer && scope_index == 0 && frame.mut_params.contains(&path.base);
        if !outer && !through_mut {
            return None;
        }
        // An element store belongs to its containing buffer, even when
        // the element being replaced is itself a List or Map.
        if matches!(path.projections.last(), Some(Proj::Index(_) | Proj::Key(_))) {
            let mut parent = path.clone();
            parent.projections.pop();
            if let Some(home) = self.slot_at(&parent).and_then(|s| s.value.home()) {
                return Some(home);
            }
        }
        let container = self.slot_at(path).and_then(|s| match &s.value {
            Value::List(_, _, home) | Value::Map(_, home) => *home,
            _ => None,
        });
        if through_mut {
            return container;
        }
        container.or(Some(ambient))
    }

    /// The copy a PLAIN store makes (`[mem.region.edge.elem]`, wolf-lang#998,
    /// wolf-interp#310): a non-`Copy` element passed plainly to `push`, an
    /// index store or a `Map` store is copied into the container, and the
    /// copy is made where the store runs — every `List` and `Map` it
    /// reaches is a fresh buffer in the AMBIENT region (inside a block, the
    /// block's). A `str` keeps sharing its bytes (the `str` copy ruling), and a
    /// value whose containers are all homed in the ambient already is
    /// returned as it is, so a store in the region its parts were made in
    /// costs nothing new.
    fn plain_store_copy(&mut self, value: Value, span: Span) -> EResult<Value> {
        let ambient = self.current_region();
        if !reaches_container_outside(&value, ambient) {
            return Ok(value);
        }
        self.rehome_containers(value, ambient, span)
    }

    fn rehome_containers(&mut self, value: Value, into: RegionId, span: Span) -> EResult<Value> {
        match value {
            Value::List(items, elem, home) => {
                let copied: Vec<Slot> = if elem.is_some() {
                    // Scalar elements: the buffer is all there is to copy.
                    items.items.clone()
                } else {
                    let mut copied = Vec::with_capacity(items.items.len());
                    for slot in &items.items {
                        copied.push(Slot {
                            state: slot.state,
                            value: self.rehome_containers(slot.value.clone(), into, span)?,
                        });
                    }
                    copied
                };
                let home = match home {
                    Some(_) => Some(self.allocate_into(
                        into,
                        span,
                        "a plain store's copy of a List",
                        region::ledger::container_bytes(copied.len() as u64),
                    )?),
                    None => None,
                };
                Ok(Value::list(copied, elem, home).with_gap(items.gap))
            }
            Value::Map(entries, home) => {
                let mut copied = Vec::with_capacity(entries.len());
                for (key, slot) in entries.entries {
                    copied.push((
                        key,
                        Slot {
                            state: slot.state,
                            value: self.rehome_containers(slot.value, into, span)?,
                        },
                    ));
                }
                let home = match home {
                    Some(_) => Some(self.allocate_into(
                        into,
                        span,
                        "a plain store's copy of a Map",
                        region::ledger::container_bytes(copied.len() as u64),
                    )?),
                    None => None,
                };
                Ok(Value::Map(copied.into(), home))
            }
            Value::Struct { name, fields, home } => {
                let mut copied = Vec::with_capacity(fields.len());
                for (field, slot) in fields {
                    copied.push((
                        field,
                        Slot {
                            state: slot.state,
                            value: self.rehome_containers(slot.value, into, span)?,
                        },
                    ));
                }
                let home = match home {
                    Some(_) => Some(self.allocate_into(
                        into,
                        span,
                        &format!("a plain store's copy of `{}`", crate::twins::shown(&name)),
                        region::ledger::alloc_bytes(copied.len() as u64),
                    )?),
                    None => None,
                };
                Ok(Value::Struct {
                    name,
                    fields: copied,
                    home,
                })
            }
            Value::Tuple(slots) => {
                let mut copied = Vec::with_capacity(slots.len());
                for slot in slots {
                    copied.push(Slot {
                        state: slot.state,
                        value: self.rehome_containers(slot.value, into, span)?,
                    });
                }
                Ok(Value::Tuple(copied))
            }
            Value::Error(mut err) => {
                let payload = std::mem::take(&mut err.payload);
                let mut copied = Vec::with_capacity(payload.len());
                for part in payload {
                    copied.push(self.rehome_containers(part, into, span)?);
                }
                err.payload = copied;
                Ok(Value::Error(err))
            }
            other => Ok(other),
        }
    }

    fn materialize_store(
        &mut self,
        expr: &Expr,
        value: Value,
        into: Option<RegionId>,
    ) -> EResult<Value> {
        if let Some(into) = into
            && is_copy_syntax(expr)
        {
            return self.materialize(value, into, self.current_region(), expr.span);
        }
        Ok(value)
    }

    /// The right-hand side of a plain `=`, consumed the way its place says.
    ///
    /// An INDEX store follows `push` (`[mem.region.edge.elem]`, wolf-lang#438,
    /// ruled 2026-09-24): spelled plainly it COPIES the value in — the
    /// operand is read, never moved, so the binding it came from stays live
    /// and independent — and spelled `take` it MOVES. Every other place
    /// (`x = v`, `s.f = v`) is an initializer and consumes its operand as one
    /// (`[mem.tier0.move.1]`), exactly as before.
    fn store_operand(&mut self, place: &Expr, value: &Expr, take: bool) -> EResult<Value> {
        if take {
            return self.take_operand(value, value.span);
        }
        if place.is_index_place() {
            return self.eval(value);
        }
        self.eval_for_init(value)
    }

    fn exec_assign(
        &mut self,
        place: &Expr,
        op: AssignOp,
        value: &Expr,
        take: bool,
        span: Span,
    ) -> EResult<()> {
        // #212 (`[mem.unsafe.raw.5]`, wolf-lang#577): `p[i].f = v` — a field
        // of a raw element is bytes in the allocation too.
        if let Some((root, path)) = self.raw_field_shape(place) {
            return self.raw_field_store(root, &path, op, value, span);
        }
        // `p[0] = 1` / `*p = 1`: the destination is bytes in an allocation, not
        // a slot in the value tree, so the provenance machine takes it.
        let raw_base = match self.raw_target(place)? {
            RawTarget::Raw(ptr) => {
                let rhs = if take {
                    self.take_operand(value, value.span)?
                } else {
                    self.eval(value)?
                };
                let rhs = if op == AssignOp::Assign {
                    rhs
                } else {
                    let current = self.raw_load(ptr, place.span)?;
                    let binop = assign_binop(op);
                    self.binary(binop, current, rhs, span)?
                };
                return self.raw_store(ptr, &rhs, span);
            }
            RawTarget::Place(base) => base,
        };
        let path = match (raw_base, &*place.kind) {
            (Some(base), ExprKind::BracketApply { args, origin, .. }) => {
                self.project_index(base, args, *origin, place.span)?
            }
            _ => self.place_of(place)?,
        };
        // A map keeps its key too. Its index expression has already run;
        // rebuild the resolved key, never evaluate that expression twice.
        let stored_key = if op == AssignOp::Assign {
            match (&*place.kind, path.projections.last()) {
                (ExprKind::BracketApply { args, .. }, Some(Proj::Key(key))) => {
                    if let [IndexArg::Value(arg)] = args.as_slice() {
                        let into = self.copy_destination(&path);
                        Some(self.materialize_store(&arg.expr, key.to_value(), into)?)
                    } else {
                        None
                    }
                }
                _ => None,
            }
        } else {
            None
        };
        // #255 (wolf-interp#251): an integer place is its term's context, as
        // a binding's annotation is — `v = 1 << 10` and `v += 1 << 9` at
        // `wrapping[u8]` compute the term at `wrapping[u8]` (4 and 2 on the
        // compiler's machines; computed wide they were 0 and 0).
        let place_int = self.slot_at(&path).and_then(|slot| match &slot.value {
            Value::Int(_, ty) if !ty.literal && !take && is_int_term(value) => Some(*ty),
            _ => None,
        });
        if op == AssignOp::Assign {
            let syntax = value;
            let value = match place_int {
                Some(ty) => self.eval_int_expected(value, ty)?,
                None => self.store_operand(place, value, take)?,
            };
            let into = self.copy_destination(&path);
            let value = if !take && place.is_index_place() && !is_copy_syntax(syntax) {
                // A plain index or `Map` store copies its value in where the
                // store runs, as a plain push does (wolf-interp#310).
                self.plain_store_copy(value, syntax.span)?
            } else {
                self.materialize_store(syntax, value, into)?
            };
            // Keep the place's integer type: `x += 1` and `x = x + 1` agree.
            let value = match (self.slot_at(&path).map(|s| s.value.clone()), value) {
                (Some(Value::Int(_, ty)), Value::Int(v, lit)) if lit.literal => {
                    if !ty.literal && !ty.holds(v) {
                        // The place's type is this literal's context (issue
                        // #14): adopting it range-checks, like any checked op.
                        return self
                            .trap(
                                TrapKind::Overflow,
                                Rule::ArithChecked,
                                span,
                                format!(
                                    "the literal {v} is outside `{}`, the place's type — checked \
                                     arithmetic traps in every profile (X3)",
                                    ty.name()
                                ),
                                None,
                            )
                            .map(|_: Value| ());
                    }
                    Value::Int(v, ty)
                }
                (_, value) => value,
            };
            // `[type.byte]`: a `byte` adopts no numeric literal "in every
            // position", and `[type.byte.op]` draws the consequence by name —
            // "`byte` has no compound assignment: `b += 1` is the E0401 an
            // `int` assigned to a `byte` is, because `b + 1` is an `int`".
            // A `var` is typed once, so a slot holding a byte takes bytes; a
            // tree-walk has no declared type to consult but it has the value
            // that is there, which for this question is the same fact.
            //
            // Refusing matters more here than at the binding: assigning an
            // `int` over a byte does not merely run a program the compiler
            // rejects, it silently RETYPES the variable, and every later
            // `{b}` prints an int's rendering of whatever the arithmetic
            // produced. (The same hole is open one type over — `var c = 'a'`
            // then `c = 65` retypes a `char` here and has since wolf-lang `a900b8c` — and it
            // is filed rather than widened into this commit, because the fix
            // is one rule for every scalar and belongs in one place.)
            if matches!(
                self.slot_at(&path).map(|s| s.value.clone()),
                Some(Value::Byte(_))
            ) && !matches!(value, Value::Byte(_))
            {
                return unsupported(format!(
                    "a `byte` place takes no {} ([type.byte]) — a `byte` adopts no numeric \
                     literal and holds no result of `+`, so `b += 1` and `b = n` are both the \
                     mismatch; narrow the value back with `(…) as byte`",
                    value.kind()
                ))
                .map(|_: Value| ());
            }
            return self.write_path_with_key(&path, value, stored_key, span);
        }

        // `[mem.map.absent]` (wolf-lang#324): `m[k] op= v` is E0417 — `m[k]` is
        // `V ! {none}`, the entry may not exist, and a compound assignment
        // has nothing to read-modify-write. Sema refuses it at resolve where
        // the base is a binding it can name (`row_operand_check`); a `Map`
        // reached any other way is refused here in the checker's voice.
        // Until #101 an absent key read `()` here and was defaulted to an
        // `int` zero, which is the idiom the clause retires.
        if matches!(path.projections.last(), Some(Proj::Key(_))) {
            let mut parent = path.clone();
            parent.projections.pop();
            if matches!(
                self.look(&parent),
                Some((slot, _)) if matches!(slot.value, Value::Map(..))
            ) {
                return unsupported(format!(
                    "cannot update `{}` in place: the key may be absent — `m[k]` is `V ! \
                     {{none}}` ([mem.map.absent]), so a compound assignment has nothing to \
                     read-modify-write (the compiler's E0417); spell `m[k] = (m[k] else 0) \
                     + v`, or std's `map.tally(mut m, k)`",
                    path
                ))
                .map(|_: Value| ());
            }
        }
        let current = self.read_path(&path, place.span)?;
        let byte_place = Some(matches!(current, Value::Byte(_)));
        let rhs = match place_int {
            Some(ty) => self.eval_int_expected(value, ty)?,
            None => self.eval(value)?,
        };
        let binop = assign_binop(op);
        // `[type.byte.op]`'s named consequence, the compound half: `b += 1` is
        // refused because `b + 1` is an `int` and the place is a `byte`. The
        // test is on the place's CURRENT value rather than the result,
        // because the widening has already happened by the time `result`
        // exists — which is exactly the clause's reasoning.
        if matches!(byte_place, Some(true)) {
            return unsupported(
                "`byte` has no compound assignment ([type.byte.op]): every arithmetic and \
                 bitwise operator widens its byte operand to `int` first, so `b += 1` assigns \
                 an `int` to a `byte`. Spell it `b = (b + 1) as byte`",
            )
            .map(|_: Value| ());
        }
        let result = self.binary(binop, current, rhs, span)?;
        self.write_path(&path, result, span)
    }

    // -- places ------------------------------------------------------------

    /// The current module's key, `""` for the root.
    fn current_module(&self) -> String {
        self.frames
            .last()
            .map(|f| f.module.clone())
            .unwrap_or_default()
    }

    /// The [`Machine::globals`] key of `name` as the current module's state,
    /// when it has been initialized: module state is keyed by its module
    /// (#212), the root's by its bare name.
    fn global_key(&self, name: &str) -> Option<String> {
        let key = qualify(&self.current_module(), name);
        self.globals.contains_key(&key).then_some(key)
    }

    /// The current module's own `let`/`var`/`const` named `name`, touched
    /// (initialized if first) — its key; `None` when `name` is no such item.
    fn module_global(&mut self, name: &str, span: Span) -> EResult<Option<String>> {
        let module = self.current_module();
        match self.shared.program.lookup(&module, name, false) {
            Some(Def::Binding(_)) => self.touch_global(&module, name, span).map(Some),
            _ => Ok(None),
        }
    }

    /// `[mem.static.4]` (#212, wolf-lang#579): a path `m.X…` whose head names
    /// a module (no local or state of this module shadows it) and whose
    /// second segment is one of that module's `let`/`var`/`const` items.
    fn qualified_global(&self, path: &crate::ast::Path) -> Option<(String, String)> {
        let [head, item, ..] = path.segments.as_slice() else {
            return None;
        };
        if self.local_exists(&head.name) || self.global_key(&head.name).is_some() {
            return None;
        }
        if !self.shared.program.modules.contains_key(&head.name) {
            return None;
        }
        match self.shared.program.lookup(&head.name, &item.name, true) {
            Some(Def::Binding(_)) => Some((head.name.clone(), item.name.clone())),
            _ => None,
        }
    }

    /// Initializes `module`'s item `name` if this is its first touch, and
    /// answers its [`Machine::globals`] key.
    fn touch_global(&mut self, module: &str, name: &str, span: Span) -> EResult<String> {
        let key = qualify(module, name);
        if !self.globals.contains_key(&key)
            && let Some(def) = self.shared.program.lookup(module, name, true).cloned()
        {
            self.value_of_def(&def, module, name, span)?;
        }
        Ok(key)
    }

    /// The path an expression denotes, or `Unsupported` if it denotes no place.
    ///
    /// `Unsupported` here is a *control* answer, not a verdict: callers that
    /// have a value-expression fallback catch it. Only an unresolvable name
    /// escapes to the record.
    fn place_of(&mut self, expr: &Expr) -> EResult<Path> {
        match &*expr.kind {
            // `[gram.item.use]` folds `a.b.c` into one `path` production, so a
            // dotted expression is a *place* whenever its head names a local:
            // field projection and module qualification share a syntax and are
            // told apart here, by what the head turned out to be.
            ExprKind::Path(path) => {
                let name = &path.segments[0].name;
                let mut rest = 1;
                let mut base = if self.local_exists(name) {
                    Path::local(self.frame(), name.clone())
                } else if let Some(key) = self.global_key(name) {
                    Path {
                        frame: usize::MAX,
                        base: key,
                        projections: Vec::new(),
                    }
                } else if let Some(key) = self.module_global(name, expr.span)? {
                    // A module item of this module not yet initialized —
                    // a write is its first touch (wolf-interp#200: a
                    // non-root module's `var` written by its own fn).
                    Path {
                        frame: usize::MAX,
                        base: key,
                        projections: Vec::new(),
                    }
                } else if let Some((module, item)) = self.qualified_global(path) {
                    // `[mem.static.4]` (#212, wolf-lang#579): `m.V` is the
                    // other module's item, initialized on first touch.
                    rest = 2;
                    Path {
                        frame: usize::MAX,
                        base: self.touch_global(&module, &item, expr.span)?,
                        projections: Vec::new(),
                    }
                } else {
                    return unsupported(format!("`{name}` is not a local place"));
                };
                for segment in &path.segments[rest..] {
                    base = base.project(Proj::Field(segment.name.clone()));
                }
                Ok(base)
            }
            ExprKind::Group(inner) => self.place_of(inner),
            // `(mut p).norm()` — the place is `p`; the mode is the *call's*
            // concern (`[gram.expr.primary]`, the X1 receiver ruling) and is
            // read by `method_split`, not here.
            ExprKind::ModedReceiver { place, .. } => self.place_of(place),
            ExprKind::Member { base, member } => {
                let path = self.place_of(base)?;
                Ok(match member {
                    Member::Named(ident) => path.project(Proj::Field(ident.name.clone())),
                    Member::Index(index, _) => path.project(Proj::Index(i128::from(*index))),
                })
            }
            ExprKind::BracketApply { base, args, origin } => {
                // A bracket that cannot be a place — a range (a slice is a
                // value) or several arguments — is refused BEFORE the base's
                // operands run: every caller that hears "not a place"
                // evaluates the whole expression next, so a refusal after
                // `place_of(base)` ran `g[gi()][lo()..hi()]`'s `gi` twice, or
                // three times under a member read (wolf-interp#157,
                // `[mem.model.order]`: each operand once).
                match args.as_slice() {
                    [IndexArg::Value(arg)] if matches!(&*arg.expr.kind, ExprKind::Range { .. }) => {
                        return unsupported(
                            "a slice expression denotes a value, not a place".to_owned(),
                        );
                    }
                    [IndexArg::Value(_)] => {}
                    _ => {
                        return unsupported(
                            "only a single-argument index denotes a place".to_owned(),
                        );
                    }
                }
                let path = self.place_of(base)?;
                self.project_index(path, args, *origin, expr.span)
            }
            _ => unsupported("this expression denotes no place".to_owned()),
        }
    }

    /// The last step of an index place: `path` is the base's place, already
    /// evaluated; the one index operand is evaluated here, once, and projected.
    ///
    /// `place_of` reaches it for `e[k]`, and so does a store whose base
    /// `raw_target` already evaluated (wolf-interp#145): each operand of a
    /// place is evaluated exactly once, as `[mem.model.order]` reads.
    fn project_index(
        &mut self,
        path: Path,
        args: &[IndexArg],
        origin: u8,
        span: Span,
    ) -> EResult<Path> {
        let [IndexArg::Value(arg)] = args else {
            return unsupported("only a single-argument index denotes a place".to_owned());
        };
        // A range spelled in the brackets is a slice, a value (below), known
        // before its endpoints run: refused here, the slice evaluates them
        // once, where it is read (wolf-interp#151's family).
        if matches!(&*arg.expr.kind, ExprKind::Range { .. }) {
            return unsupported("a slice expression denotes a value, not a place".to_owned());
        }
        let key = self.eval(&arg.expr)?;
        // A map indexed by an int is a KEY, not a position, and
        // never shifts under origin 1 — the base's current value
        // tells the two apart, which is the same "after the brackets
        // resolve as ordinal indexing" moment the read path uses.
        // (`squares[i] = i * i` used to project an ordinal `Index`
        // here and "did not denote a place" — wolf-interp#91.)
        let map_base = matches!(
            self.look(&path),
            Some((slot, _)) if matches!(slot.value, Value::Map(..))
        );
        let pool_base = self.look(&path).and_then(|(slot, _)| match &slot.value {
            Value::PoolRef(pool) => Some(*pool),
            _ => None,
        });
        Ok(match key {
            Value::Handle(handle) if pool_base.is_some() => {
                if Some(handle.pool) != pool_base {
                    return unsupported("Pool place handle belongs to a different pool".to_owned());
                }
                path.project(Proj::Pool(handle))
            }
            Value::Int(i, _) if !map_base => {
                // An ordinal WRITE place shifts under origin 1
                // exactly as the read does (`xs[1] = v` stores the
                // first element).
                let ordinal = matches!(
                    self.look(&path),
                    Some((slot, _)) if matches!(slot.value, Value::List(..) | Value::Tuple(_))
                );
                let effective = if origin == 1 && ordinal {
                    self.origin_shift(i, span)?
                } else {
                    i
                };
                path.project(Proj::Index(effective))
            }
            // A slice expression is a *value*, not a place (issue
            // #10, wolf-std F-0021): refusing here sends
            // `d[0..1].upper()` down the by-value receiver path,
            // exactly where `"abc"[0..1].upper()` already runs.
            Value::Range { .. } => {
                return unsupported("a slice expression denotes a value, not a place".to_owned());
            }
            // `[type.map.key]`: the four keys, by value. Anything
            // else is the checker's E0418 where the key type is
            // spelled; a value of another kind reaching a key
            // position here is refused, never rendered into one.
            other => match MapKey::of(&other) {
                Some(key) => path.project(Proj::Key(key)),
                None => {
                    return unsupported(format!(
                        "{} is not a `Map` key — a key is `str`, `int`, `char` or \
                         `bool` ([type.map.key]; the compiler's E0418 where the key \
                         type is spelled)",
                        other.kind()
                    ));
                }
            },
        })
    }

    // -- expressions -------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    fn eval(&mut self, expr: &Expr) -> EResult<Value> {
        let evaluated = self
            .evaluated_place
            .take()
            .and_then(|(key, path)| (key == expr_key(expr)).then_some(path));
        self.site = expr.span;
        self.step()?;
        match &*expr.kind {
            ExprKind::Int(text) => Ok(Value::Int(parse_int(text)?, IntTy::LITERAL)),
            ExprKind::Float(text) => Ok(Value::Float(parse_float(text)?)),
            ExprKind::Bool(b) => Ok(Value::Bool(*b)),
            // A char literal is its decoded scalar ([type.char.lit]); the
            // lexer already collapsed every spelling to the value.
            ExprKind::Char(c) => Ok(Value::Char(*c)),
            ExprKind::Str(literal) => {
                let mut out = String::new();
                let mut holed = false;
                for part in &literal.parts {
                    match part {
                        StrPart::Text(text) => out.push_str(text),
                        StrPart::Interp(interp) => {
                            holed = true;
                            out.push_str(&self.eval_interp(interp)?);
                        }
                    }
                }
                self.fire(Rule::StrInterp, expr.span, "f-string");
                // `[mem.region.escape]`: an interpolation with at least one
                // hole builds a fresh `str` — an allocation in the ambient
                // region; a literal's bytes are static and it is no site.
                if holed {
                    return Ok(Value::Str(self.built_str(out, expr.span)?));
                }
                Ok(Value::Str(value::Str::new(out)))
            }
            ExprKind::Wildcard => {
                unsupported("`_` is never a value you can read (`[gram.lex.ident]`)".to_owned())
            }
            ExprKind::Path(_) => match self.eval_path_expr(expr, ReadAs::Whole)? {
                Value::Builtin(name) if builtin::never_a_value(name) => unsupported(format!(
                    "`{name}` is a builtin and no value: it can only be called"
                )),
                value => Ok(value),
            },
            ExprKind::Group(inner) => self.eval(inner),
            ExprKind::Block(block) => self.eval_block(block),
            ExprKind::Tuple(items) => {
                let mut slots = Vec::with_capacity(items.len());
                for item in items {
                    slots.push(Slot::live(self.eval_for_init(item)?));
                }
                Ok(Value::Tuple(slots))
            }
            // `[type.list.lit.value]` (wolf-lang#357, wolf-interp#106): a fresh
            // `List[T]` allocated into the ambient region, the elements
            // evaluated left to right exactly once each BEFORE the list
            // exists — the same value `List[T]()` followed by one `push` per
            // element produces. Written twice is two lists. The ledger agrees
            // with that spelling by construction: the container is charged
            // as `List()` charges it, and each element then charges the
            // growth `push` would have charged, at the same stride, to the
            // same birth region.
            ExprKind::List(items) => {
                let mut values = Vec::with_capacity(items.len());
                for item in items {
                    let value = match self.eval_for_init(item)? {
                        // An int literal adopts the container's element type
                        // — `int` when nothing stamps one (`[type.numlit]`),
                        // exactly as `push` adopts it (issue #21).
                        Value::Int(v, ty) if ty.literal => Value::Int(v, IntTy::INT),
                        value => value,
                    };
                    values.push(value);
                }
                let home = self.allocate(expr.span, "List", region::ledger::container_bytes(0))?;
                let mut slots = Vec::with_capacity(values.len());
                for value in values {
                    let stride = if matches!(value, Value::Byte(_)) {
                        region::ledger::BYTE_SLOT_BYTES
                    } else {
                        region::ledger::SLOT_BYTES
                    };
                    let was = slots.len() as u64;
                    slots.push(Slot::live(value));
                    let grown =
                        region::ledger::growth_bytes_strided(was, slots.len() as u64, stride);
                    let charged = self.store().charge_growth(home, grown);
                    if let Err(breach) = charged {
                        return self.cap_breach(breach, expr.span, "a list literal's elements");
                    }
                }
                self.note(Rule::Alloc, expr.span, "list literal");
                Ok(Value::list(slots, None, Some(home)))
            }
            ExprKind::StructLit { path, fields } => {
                let mut name = path
                    .segments
                    .last()
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                // A REPL session's types are generational ([repl.type.gen]):
                // the literal creates a value of the generation current NOW,
                // and the value keeps that identity across redefinitions.
                {
                    let types = self.shared.repl_types.lock().expect("repl types lock");
                    if let Some(generation) = types.get(&name) {
                        name = format!("{name}#{generation}");
                    } else {
                        name = self.nominal_here(path.segments.iter().map(|s| &s.name));
                    }
                }
                let mut built = Vec::with_capacity(fields.len());
                for field in fields {
                    // `Point { x }` is `Point { x: x }` (wolf-interp#159): a
                    // bare place initializes the field by moving, or copying
                    // a `Copy` value, either way it is spelled.
                    let value = self.field_initializer(path, field)?;
                    built.push((field.name.name.clone(), Slot::live(value)));
                }
                // `[mem.model.order]`: struct-literal fields evaluate in
                // written order, which the loop above is.
                self.fire(
                    Rule::EvalStrictOrder,
                    expr.span,
                    format_args!(
                        "`{}`'s {} field(s) evaluated in written order",
                        crate::twins::shown(&name),
                        built.len()
                    ),
                );
                self.fire(
                    Rule::Alloc,
                    expr.span,
                    format_args!("struct literal `{}`", crate::twins::shown(&name)),
                );
                // #276 and #431 (wolf-interp#271; wolf-lang#824,
                // `[mem.region.scalar]`): a value whose type reaches no storage
                // names no region. Its words are its own wherever it is held,
                // so it has no home to fault through and is charged to none.
                //
                // Any other literal is an allocation site
                // (`[mem.model.alloc]`): it lands in the current region
                // (`[mem.region.create.3]`), and every reference it carries is
                // a store into that region's data, so §3's table applies to
                // each one.
                let home = if fields_scalar_only(&built) {
                    None
                } else {
                    Some(self.allocate(
                        expr.span,
                        format_args!("struct literal `{}`", crate::twins::shown(&name)),
                        region::ledger::alloc_bytes(built.len() as u64),
                    )?)
                };
                let value = Value::Struct {
                    name,
                    fields: built,
                    home,
                };
                if home.is_some() {
                    self.check_edges(home, &value, expr.span, "struct field")?;
                }
                Ok(value)
            }
            ExprKind::Unary { op, operand } => self.eval_unary(*op, operand, expr.span),
            ExprKind::Binary { op, lhs, rhs } => {
                // `&&`/`||` short-circuit; everything else evaluates both
                // operands left to right (`[gram.expr.prec]`).
                if matches!(op, BinOp::And | BinOp::Or) {
                    let left = self.eval(lhs)?;
                    let Some(left) = left.as_bool() else {
                        return unsupported(format!(
                            "`{}` needs a bool, got {}",
                            if *op == BinOp::And { "&&" } else { "||" },
                            left.kind()
                        ));
                    };
                    self.fire(Rule::EvalOrder, expr.span, "short-circuit");
                    if (*op == BinOp::And && !left) || (*op == BinOp::Or && left) {
                        return Ok(Value::Bool(left));
                    }
                    let right = self.eval(rhs)?;
                    return match right.as_bool() {
                        Some(right) => Ok(Value::Bool(right)),
                        None => unsupported(format!(
                            "a bool operand was expected, got {}",
                            right.kind()
                        )),
                    };
                }
                let left = self.eval(lhs)?;
                let right = self.eval(rhs)?;
                if let Some(value) = self.dispatch_operator(*op, &left, &right, expr.span)? {
                    return Ok(value);
                }
                self.binary(*op, left, right, expr.span)
            }
            ExprKind::Cast { expr: inner, ty } => {
                let value = self.eval_cast_operand(inner, ty)?;
                self.eval_cast(value, ty, expr.span)
            }
            ExprKind::Call { callee, args } => self.eval_call(callee, args, expr.span),
            ExprKind::BracketApply { base, args, origin } => {
                if let Some(path) = evaluated
                    && let Some(element) = self.read_missing_element(&path, expr, ReadAs::Whole)?
                {
                    return Ok(element);
                }
                self.eval_bracket(base, args, *origin, expr.span, ReadAs::Whole)
            }
            ExprKind::Member { base, member } => {
                // #212 (`[mem.unsafe.raw.5]`): a field of a raw element.
                if let Some((root, path)) = self.raw_field_shape(expr) {
                    let index = evaluated
                        .as_ref()
                        .and_then(|p| match p.projections.first() {
                            Some(Proj::Index(i)) => Some(*i),
                            _ => None,
                        });
                    return self.raw_field_read(root, &path, index, expr.span);
                }
                // The member's own path, when `live_place` evaluated it: its
                // base is that path's parent, operands already run.
                let base_place = evaluated.map(|mut path| {
                    path.projections.pop();
                    path
                });
                self.eval_member_at(base, member, expr.span, ReadAs::Whole, base_place)
            }
            // A moded receiver evaluates as its place; the mode is consumed by
            // `method_split` when the member access is a call, and marks
            // nothing on a bare member read (`(mut p).x` — the grammar admits
            // it, and no pinned clause gives the mode a meaning there).
            ExprKind::ModedReceiver { place, .. } => self.eval(place),
            ExprKind::Try(inner) => {
                let mut value = self.eval_read_out(inner)?;
                if value.is_error() {
                    // `?` returns the error to the caller, widening the row by
                    // union (`[err.propagate]`). A return, not an unwind.
                    //
                    // The widening is LITERAL (wolf-interp#33, F-0079's
                    // sequel): the value carries the row it was raised
                    // through, and a tag raised in a sub-row (`{overflow}`)
                    // that `?` lifts into a wider row (`{syntax, deep,
                    // overflow}`) must arrive carrying the WIDE vocabulary,
                    // or a far-side handler reads the missing tags as
                    // binders and its first arm swallows every widened tag —
                    // the exact first-arm disease #29 fixed, one layer up.
                    if let Value::Error(e) = &mut value
                        && !e.enum_variant
                        && !e.row.is_empty()
                        && let Some(frame) = self.frames.last()
                    {
                        for tag in &frame.row {
                            if !e.row.contains(tag) {
                                e.row.push(tag.clone());
                            }
                        }
                    }
                    self.fire(Rule::ErrPropagate, expr.span, "`?` propagates");
                    return Err(Signal::Return(value));
                }
                self.fire(Rule::ErrUnion, expr.span, "`?` unwraps ok");
                Ok(value)
            }
            ExprKind::Range {
                start,
                end,
                inclusive,
            } => {
                let (Some(start), Some(end)) = (start, end) else {
                    return unsupported(
                        "an open-ended range is only meaningful as a slice endpoint".to_owned(),
                    );
                };
                let start = self.eval(start)?;
                let end = self.eval(end)?;
                self.range_value(start, end, *inclusive, expr.span)
            }
            ExprKind::FromEnd(_) => unsupported(
                "`^n` from-end indexing needs the string/collection surface s-tier owns".to_owned(),
            ),
            ExprKind::ElseDefault {
                expr: inner,
                handler,
            } => self.eval_else(inner, handler, expr.span),
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                let value = self.eval(cond)?;
                let Some(taken) = value.as_bool() else {
                    return unsupported(format!(
                        "an `if` condition must be a bool, got {}",
                        value.kind()
                    ));
                };
                self.fire(Rule::Flow, expr.span, "if");
                let value = if taken {
                    self.eval_block(then)?
                } else {
                    match otherwise {
                        Some(other) => self.eval(other)?,
                        None => Value::Unit,
                    }
                };
                // `[type.unit.context]` (wolf-interp#103): the then-block of
                // an `if` with no `else`, and every block of a chain that
                // ends without one, is a unit context — "the block's value
                // is `()` whatever the tail's type". Through 0.1.43 this
                // handed back the taken block's value, so `let mark = if c
                // { "*" }` bound `"*"`. A raised row is no exception
                // (wolf-interp#179): it is the
                // discard `[type.unit.discard]` says, wherever the `if`
                // sits — bound by a `let`, or the tail of a fallible fn.
                // Through 0.1.45 a raise out of the taken block left as the
                // `if`'s value, as it did on every compiler tier at such a
                // tail until wolf-lang#559. A `?` or a `return` inside the
                // block still leaves: neither is the block's value.
                Ok(if ends_without_else(otherwise.as_ref()) {
                    Value::Unit
                } else {
                    value
                })
            }
            ExprKind::Match { scrutinee, arms } => {
                // The ARM BOUNDARY, per the spec's letter (wolf-lang#194's ruling, lupin 0.1.20):
                // an arm takes the WHOLE scrutinee when it binds a non-`Copy`
                // piece. `[mem.tier0.move.1]`'s initialization reading is what
                // gives a *binder* its field-wise story (the element
                // discipline, `bind_pattern_from_place`); no clause extends
                // partial moves to arms, so neither machine invents finer-
                // grained arm semantics. `memory/match_arm_whole_move.lu` pins
                // it: the field NO arm touched is unreadable after the arm.
                //
                // Testing is not taking. The scrutinee is READ to run the arm
                // chain and only moved once an arm has matched, its guard has
                // held, and its binds are shown to include something a copy
                // would forge — an all-`Copy` arm leaves the scrutinee live,
                // exactly as `consume_place` copies rather than moves.
                //
                // `[type.row.match]` (#168): when the
                // scrutinee is statically a `T ! {row}`, the match has two
                // halves. A row value (a tag, not an enum variant) is tried
                // against the ROW ARMS only — a tag of the row named bare or
                // with its payload — and any other value against the VALUE
                // ARMS only; `_` covers both. The row is the static one, and
                // for a row value the row it travelled through joins it. The
                // static reading is `rowmatch`'s: a call to a declared `fn`, a
                // builtin with a row, a `Map` index, a local that recorded one
                // of those; a scrutinee it cannot name keeps the old dispatch,
                // unchanged. Nothing here guesses: a value no arm of its half
                // takes is refused by name, never run down the wrong arm.
                let row = self.static_fallible(scrutinee);
                let place = self.live_place(scrutinee)?;
                let value = match &place {
                    Some(path) => self.read_whole(path, scrutinee.span)?,
                    None => self.eval(scrutinee)?,
                };
                let is_row_value = matches!(&value, Value::Error(e) if !e.enum_variant);
                let tags: Option<Vec<String>> = row.as_ref().map(|row| {
                    let mut tags = row.tags.clone();
                    if let Value::Error(e) = &value {
                        for tag in &e.row {
                            if !tags.contains(tag) {
                                tags.push(tag.clone());
                            }
                        }
                    }
                    tags
                });
                if let Some(row) = &row
                    && self.tracing.keeps(Rule::RowMatch)
                {
                    self.fire(
                        Rule::RowMatch,
                        expr.span,
                        format_args!(
                            "`match` over a `{}`: {} half",
                            row.render(),
                            if is_row_value { "the row" } else { "the value" }
                        ),
                    );
                }
                for arm in arms {
                    if let Some(tags) = &tags {
                        let half = crate::rowmatch::arm_half(&arm.pattern, tags);
                        let tried = match half {
                            crate::rowmatch::Half::Both | crate::rowmatch::Half::Mixed => true,
                            crate::rowmatch::Half::Row(_) => is_row_value,
                            crate::rowmatch::Half::Value => !is_row_value,
                        };
                        if !tried {
                            continue;
                        }
                    }
                    self.push_scope();
                    let matched = self.match_pattern(&arm.pattern, &value)?;
                    let guard = if matched {
                        match &arm.guard {
                            Some(guard) => self.eval(guard)?.as_bool().unwrap_or(false),
                            None => true,
                        }
                    } else {
                        false
                    };
                    if guard {
                        self.fire(Rule::Flow, arm.span, "match arm taken");
                        if let Some(path) = &place
                            && self.scope_bound_a_non_copy()
                        {
                            let path = path.clone();
                            self.move_path_by(&path, scrutinee.span, MoveBy::Match)?;
                        }
                        let result = self.eval(&arm.body);
                        self.pop_scope();
                        return result;
                    }
                    self.pop_scope();
                }
                if let Some(row) = &row {
                    return unsupported(match &value {
                        Value::Error(e) if is_row_value => format!(
                            "`match` over a `{}`: no row arm covers the tag `{}` and there is no \
                             `_` ([type.row.match]); the checker's E0801 names it",
                            row.render(),
                            e.tag
                        ),
                        other => format!(
                            "`match` over a `{}`: no value arm covers the value half (`{}` here) \
                             and there is no `_` ([type.row.match]); the checker's E0801 names it",
                            row.render(),
                            other.kind()
                        ),
                    });
                }
                unsupported(
                    "no `match` arm applied; exhaustiveness is the type checker's".to_owned(),
                )
            }
            ExprKind::For {
                pattern,
                iter,
                body,
            } => self.eval_for(pattern, iter, body, expr.span),
            ExprKind::While { cond, body } => {
                loop {
                    self.step()?;
                    let value = self.eval(cond)?;
                    let Some(taken) = value.as_bool() else {
                        return unsupported(format!(
                            "a `while` condition must be a bool, got {}",
                            value.kind()
                        ));
                    };
                    if !taken {
                        break;
                    }
                    match self.eval_block(body) {
                        Ok(_) | Err(Signal::Continue) => {}
                        Err(Signal::Break(value)) => return Ok(value),
                        Err(other) => return Err(other),
                    }
                }
                Ok(Value::Unit)
            }
            ExprKind::Loop { body } => loop {
                self.step()?;
                match self.eval_block(body) {
                    Ok(_) | Err(Signal::Continue) => {}
                    Err(Signal::Break(value)) => return Ok(value),
                    Err(other) => return Err(other),
                }
            },
            ExprKind::Return(value) => {
                let value = match value {
                    Some(value) => {
                        // the declared-row return position, re-derived from the clause
                        // (`[gram.expr.tagident]`): the enclosing declared
                        // return row is the expected row, asked BEFORE the
                        // ordinary lookups so module items and prelude names
                        // lose to the declared tag (the wolf-lang `01ab40c` silent-wrong
                        // fix); a local still shadows. The wider frame-row
                        // fallback in `eval_path_expr` continues to serve
                        // the fallible tail — see the note there.
                        let row = self
                            .frames
                            .last()
                            .map(|frame| frame.row.clone())
                            .unwrap_or_default();
                        let expected = self
                            .frames
                            .last()
                            .and_then(|frame| frame.ret_int)
                            .filter(|_| is_int_term(value));
                        match (self.declared_row_tag(value, &row), expected) {
                            (Some(tag), _) => tag,
                            (None, Some(ty)) => self.eval_int_expected(value, ty)?,
                            (None, None) => self.eval_for_init(value)?,
                        }
                    }
                    None => Value::Unit,
                };
                self.fire(Rule::Flow, expr.span, "return");
                Err(Signal::Return(value))
            }
            ExprKind::Break(value) => {
                let value = match value {
                    Some(value) => self.eval(value)?,
                    None => Value::Unit,
                };
                Err(Signal::Break(value))
            }
            ExprKind::Continue => Err(Signal::Continue),
            ExprKind::Closure {
                params,
                body,
                block_bodied: _,
            } => self.eval_closure(params, body, expr.span),

            // -- Tier 1: regions (`ad995d98`) -------------------------------------
            ExprKind::RegionSugar {
                name,
                cap,
                strategy,
                body,
            } => self.eval_region_sugar(
                name.as_ref(),
                cap.as_ref(),
                strategy.as_ref(),
                body,
                expr.span,
                SugarExit::Free,
            ),
            ExprKind::RegionValue { strategy, cap } => {
                let strategy = self.strategy_of(strategy.as_ref());
                let cap = self.eval_region_cap(cap.as_ref())?;
                let id = self.store().create(None, strategy.clone(), cap, expr.span);
                let label = self.store().label(id);
                self.fire(
                    Rule::RegionCreate,
                    expr.span,
                    format_args!("create {label} with strategy {strategy} (first-class value)"),
                );
                if let Some((budget, _)) = cap {
                    self.fire(
                        Rule::RegionCap,
                        expr.span,
                        format_args!("{label} carries a {budget}-byte ledger budget for life"),
                    );
                }
                self.fire(
                    Rule::RegionAffine,
                    expr.span,
                    "the region value is affine: it moves and is never copied",
                );
                let generation = self.store().generation(id);
                Ok(Value::Region(RegionValue { id, generation }))
            }
            ExprKind::In { region, body } => self.eval_in(region, body, expr.span),
            ExprKind::Freeze(operand) => self.eval_freeze(operand, expr.span),

            // -- spec/03: the concurrency surface (`859df403`) --------------------
            ExprKind::Scope { name, body } => self.eval_scope(name.as_ref(), body, expr.span),
            ExprKind::SpawnProc { path, args } => self.eval_spawn_proc(path, args, expr.span),
            ExprKind::Select { arms } => self.eval_select(arms, expr.span),
            ExprKind::When { operands, body } => self.eval_when(operands, body, expr.span),
            // -- Tier 3: unsafe (`b8e33ab5`) --------------------------------------
            ExprKind::Unsafe { body } => {
                // `[mem.unsafe.scope]`: an `unsafe { }` block is a *marker*, not
                // a different evaluator — the same rules run, and the §7 rows
                // become reachable because raw pointers do.
                self.fire(
                    Rule::UnsafeScope,
                    expr.span,
                    "enter `unsafe { }`; the module is the audit granule",
                );
                self.unsafe_depth += 1;
                let result = self.eval_block(body);
                self.unsafe_depth -= 1;
                self.fire(Rule::UnsafeScope, expr.span, "leave `unsafe { }`");
                result
            }
            ExprKind::Borrow { place, from } => self.eval_door(place, from, expr.span),
            ExprKind::UnsafeC { .. } => unsupported(
                "`unsafe c { … }` is opaque token text whose meaning is c10's (`[gram.expr.unsafe]`);                  nothing here compiles C",
            ),
            ExprKind::Asm { .. } => unsupported(
                "inline `asm` has no pinned semantics in any document this implementation \
                 reads; executing a guessed instruction would put invented behavior into a \
                 differential comparison",
            ),
        }
    }

    /// The first `Freed` home rendering `value` reads (#232). An
    /// interpolation copies every byte of its operand (`[mem.region.escape]`:
    /// "the operands' bytes are copied, not shared"), so it reads the
    /// operand's own home and, through a list, a map, a struct, a tuple or an
    /// error payload, every part's. The walk costs what the rendering costs,
    /// and nothing until a region has been freed or frozen.
    fn freed_home_rendered(&self, value: &Value) -> Option<RegionId> {
        fn walk(store: &Store, value: &Value) -> Option<RegionId> {
            if let Some(id) = value.home()
                && store.state(id) == Some(RegionState::Freed)
            {
                return Some(id);
            }
            match value {
                Value::List(items, _, _) => items.iter().find_map(|slot| walk(store, &slot.value)),
                Value::Map(pairs, _) => pairs
                    .iter()
                    .find_map(|(key, slot)| walk(store, key).or_else(|| walk(store, &slot.value))),
                Value::Struct { fields, .. } => {
                    fields.iter().find_map(|(_, slot)| walk(store, &slot.value))
                }
                Value::Tuple(slots) => slots.iter().find_map(|slot| walk(store, &slot.value)),
                Value::Error(error) => error.payload.iter().find_map(|part| walk(store, part)),
                _ => None,
            }
        }
        if !self.region_teeth() {
            return None;
        }
        walk(&self.store(), value)
    }

    fn eval_interp(&mut self, interp: &Interpolation) -> EResult<String> {
        let value = self.eval(&interp.expr)?;
        // A value that sits in no place — a received payload, `remove`'s
        // answer — is first read here, where its bytes are copied (#232).
        if let Some(id) = self.freed_home_rendered(&value) {
            return self.region_freed_fault(
                "the operand this interpolation copies",
                id,
                interp.expr.span,
            );
        }
        let Some(parts) = &interp.format else {
            return Ok(value.to_string());
        };
        // A nested `{w}` inside the spec evaluates to text first
        // (`{m[k]:>{w}}`); the assembled text then parses as one spec.
        let mut text = String::new();
        for part in parts {
            match part {
                crate::ast::FmtPart::Text(part) => text.push_str(part),
                crate::ast::FmtPart::Interp(expr) => {
                    let value = self.eval(expr)?;
                    text.push_str(&value.to_string());
                }
            }
        }
        if text.is_empty() {
            return Ok(value.to_string());
        }
        // §7.4 (wolf-lang#28): parse, fit, render — never silently ignore
        // (#10). A malformed spec is statically E0412 and a fit failure
        // E0413; a program that reaches here anyway (sema-lite could not
        // see the literal or classify the hole) is refused, not guessed.
        let spec = match crate::fmtspec::parse(&text) {
            Ok(spec) => spec,
            Err(error) => {
                return unsupported(format!(
                    "format spec `{text}` is malformed (statically E0412): {}",
                    error.message()
                ));
            }
        };
        let char_text;
        let fmt_value = match &value {
            Value::Str(s) => Some(crate::fmtspec::FmtValue::Str(s)),
            // `[type.char.interp]`: a spec on a char hole takes the `str`
            // spec surface — fill/align/width, width in BYTES — and a
            // numeric spec (`{c:x}`) is the E0413 mismatch it looks like,
            // which `apply`'s class check reports below.
            Value::Char(c) => {
                char_text = c.to_string();
                Some(crate::fmtspec::FmtValue::Str(&char_text))
            }
            Value::Bool(b) => Some(crate::fmtspec::FmtValue::Bool(*b)),
            // `[type.byte.interp]`: a spec on a byte hole takes the INTEGER
            // spec surface — the same surface `int` has, because the hole
            // widens the byte to `int` before formatting. `{b:x}` is `ff` at
            // most, and `{b}` with no spec prints the decimal octet.
            Value::Byte(b) => Some(crate::fmtspec::FmtValue::Int(i128::from(*b))),
            Value::Int(v, _) => Some(crate::fmtspec::FmtValue::Int(*v)),
            Value::Float(v) => Some(crate::fmtspec::FmtValue::F64(*v)),
            _ => None,
        };
        let Some(fmt_value) = fmt_value else {
            return unsupported(format!(
                "format spec `{text}` on {} — the spec grammar speaks about strings, bools \
                 and numbers, and this machine will not guess what it means elsewhere",
                value.kind()
            ));
        };
        match crate::fmtspec::apply(&spec, fmt_value) {
            Ok(rendered) => Ok(rendered),
            Err(mismatch) => unsupported(format!(
                "format spec `{text}` does not fit its hole (statically E0413): {}",
                mismatch.message()
            )),
        }
    }

    fn eval_path_expr(&mut self, expr: &Expr, how: ReadAs) -> EResult<Value> {
        let ExprKind::Path(path) = &*expr.kind else {
            unreachable!("caller checked")
        };
        let head = &path.segments[0].name;
        if self.local_exists(head)
            || self.global_key(head).is_some()
            || self.qualified_global(path).is_some()
        {
            let place = self.place_of(expr)?;
            if self.slot_at(&place).is_some() {
                return match how {
                    ReadAs::Whole => self.read_whole(&place, expr.span),
                    ReadAs::Projected => self.read_path(&place, expr.span),
                };
            }
            // A dotted tail that is not a stored field: `xs.len`, `s.len`.
            let mut parent = place.clone();
            let Some(Proj::Field(member)) = parent.projections.pop() else {
                return self.read_path(&place, expr.span);
            };
            let value = match self.read_header(&parent, &member, expr.span)? {
                Some(value) => value,
                None => self.read_path(&parent, expr.span)?,
            };
            return builtin::property(self, &value, &member, expr.span);
        }

        if path.is_single() {
            let name = head;
            let module = self
                .frames
                .last()
                .map(|f| f.module.clone())
                .unwrap_or_default();
            let program = Arc::clone(&self.shared.program);
            if let Some(def) = program.lookup(&module, name, false) {
                return self.value_of_def(def, &module, name, expr.span);
            }
            if self.shared.program.modules.contains_key(name) {
                return Ok(Value::Module(name.clone()));
            }
            // The newly admitted cursor names are ordinary prelude names,
            // not primitives: an explicitly imported declaration wins.
            if crate::variadic::builtin_name(expr).is_some() {
                let imported = self
                    .shared
                    .program
                    .modules
                    .get(&module)
                    .and_then(|m| m.use_paths.iter().find(|(bound, _)| bound == name))
                    .and_then(|(_, parts)| parts.split_last())
                    .map(|(item, prefix)| (prefix.join("."), item.clone()));
                if let Some((target, item)) = imported
                    && let Some(def) = program.lookup(&target, &item, true)
                {
                    return self.value_of_def(def, &target, &item, expr.span);
                }
            }
            if let Some(builtin) = builtin::ambient(name) {
                return Ok(builtin);
            }
            // An unresolved capitalized name is a structural error tag: the error-row rule's
            // rows need no declaration (`[err.rows]`). Unless an `enum` in
            // scope declares it as a variant — then it is a VALUE of that
            // enum, and calling it an error is wolf-interp#16.
            if name.starts_with(char::is_uppercase) {
                let variant = self.declares_variant(None, name);
                self.fire(
                    Rule::ErrRows,
                    expr.span,
                    format_args!(
                        "{} `{name}`",
                        if variant { "enum variant" } else { "error tag" }
                    ),
                );
                return Ok(Value::Error(Box::new(ErrorValue {
                    tag: name.clone(),
                    payload: Vec::new(),
                    enum_variant: variant,
                    enum_module: variant.then_some(module),
                    row: Vec::new(),
                })));
            }
            // A lowercase bare tag resolves against the enclosing function's
            // declared row (issue #12, the interpreter half of wolf-lang#4):
            // `return none` under `-> int ! {none}` raises the tag. The
            // eager half lives in sema's `raise_check` — by the time this
            // runs, an unresolvable raise has already been refused.
            //
            // Re-derived against `[gram.expr.tagident]` (`67f58acf`): the
            // clause's return-position rule — the `return` operand and a
            // fallible function's TAIL check against the declared return
            // row, locals shadowing, module items losing — is implemented
            // by `declared_row_tag` at the `Return` arm (exact, items lose)
            // and the function-body tail (exact, items lose), plus this
            // fallback for expressions feeding it. This fallback still
            // answers in positions the clause does not check —
            // wider than the rule, but a program relying on that width is
            // one the compiler refuses E0301, so the differential lands it
            // in the refusal classes, never as a silent disagreement.
            if let Some(row) = self
                .frames
                .last()
                .filter(|frame| frame.row.iter().any(|tag| tag == name))
                .map(|frame| frame.row.clone())
            {
                self.fire(
                    Rule::ErrRows,
                    expr.span,
                    format_args!("declared-row tag `{name}`"),
                );
                return Ok(Value::Error(Box::new(ErrorValue {
                    tag: name.clone(),
                    payload: Vec::new(),
                    // A name reached through the enclosing function's declared
                    // ROW is a raise by construction, whatever else it spells.
                    enum_variant: false,
                    enum_module: None,
                    // The row rides with the value (wolf-interp#29): the
                    // handler's arm resolution asks the VALUE what row it came
                    // through, not the matching module's own signatures, so a
                    // module boundary between raise and handler changes
                    // nothing about which arm wins.
                    row,
                })));
            }
            // The module-membership teach-note (the compiler's E0301 situation (a), lupin's
            // voice): the name IS defined next door, in a file that opted out
            // of this module — say which file, which marker, and the fix.
            let module = self
                .frames
                .last()
                .map(|f| f.module.clone())
                .unwrap_or_default();
            if let Some(note) = self.standalone_note(&module, name) {
                return unsupported(format!("`{name}` does not resolve{note}"));
            }
            return unsupported(format!("`{name}` does not resolve"));
        }

        // A dotted path: module member, or a dotted error tag (`io.Error`).
        let head = path.segments[0].name.clone();
        let tail = path.segments[1].name.clone();
        if self.shared.program.modules.contains_key(&head) {
            let program = Arc::clone(&self.shared.program);
            // `view.Mark.Warm`: a variant, through its enum and its module.
            if let [_, _, case] = path.segments.as_slice()
                && matches!(
                    program.lookup(&head, &tail, true),
                    Some(Def::Opaque("enum"))
                )
                && let Some(enums) = program.modules[&head].variants.get(&case.name)
                && enums.contains(&tail)
            {
                let tag = format!("{tail}.{}", case.name);
                self.fire(
                    Rule::ErrRows,
                    expr.span,
                    format_args!("enum variant `{tag}`"),
                );
                return Ok(Value::Error(Box::new(ErrorValue {
                    tag,
                    payload: Vec::new(),
                    enum_variant: true,
                    enum_module: Some(head),
                    row: Vec::new(),
                })));
            }
            return match program.lookup(&head, &tail, true) {
                Some(def) => self.value_of_def(def, &head, &tail, expr.span),
                None => {
                    // The module-membership teach-notes, cross-module: the member lives in
                    // a standalone sibling of the imported directory (a), or
                    // the directory formed an empty module because every
                    // file opted out (b) / it holds no `.lu` files at all
                    // (c) — the compiler's three E0301 situations.
                    if let Some(note) = self.standalone_note(&head, &tail) {
                        return unsupported(format!("`{head}.{tail}` does not resolve{note}"));
                    }
                    if let Some(note) = self.empty_module_note(&head) {
                        return unsupported(format!("`{head}.{tail}` does not resolve{note}"));
                    }
                    unsupported(format!(
                        "`{head}.{tail}` does not resolve; it is either absent or not `pub` \
                         (`[mod.vis.private]` is the compiler's E0304)"
                    ))
                }
            };
        }
        if head == "c" && !self.local_exists("c") {
            let module = self
                .frames
                .last()
                .map(|f| f.module.clone())
                .unwrap_or_default();
            if self.shared.program.imports_c(&module) {
                return match builtin::c_intrinsic(&tail) {
                    Some(name) => {
                        self.fire(
                            Rule::BoundaryFfi,
                            expr.span,
                            format_args!("`c.{tail}` names an imported C function"),
                        );
                        Ok(Value::Builtin(name))
                    }
                    None => unsupported(format!(
                        "`c.{tail}` is an imported C function this machine does not model; the \
                         host-intrinsic set is documented in `docs/approximation-contract.md` §8, \
                         and inventing a body for a real libc call would put guessed behavior into \
                         a differential comparison"
                    )),
                };
            }
        }
        if let Some(builtin) = builtin::ambient_dotted(&head, &tail) {
            return Ok(builtin);
        }
        if tail.starts_with(char::is_uppercase) {
            // `W.Num` is an enum variant when `W` is an enum declaring `Num`,
            // and a dotted error tag (`io.Error`) otherwise. wolf-interp#16:
            // this is the construction site where an enum VALUE was being
            // minted as a raise, so that every `-> W ! {none}` function's
            // ordinary return read as an error at the call site.
            let variant = self.declares_variant(Some(&head), &tail);
            let tag = format!("{head}.{tail}");
            self.fire(
                Rule::ErrRows,
                expr.span,
                format_args!(
                    "{} `{tag}`",
                    if variant { "enum variant" } else { "error tag" }
                ),
            );
            return Ok(Value::Error(Box::new(ErrorValue {
                tag,
                payload: Vec::new(),
                enum_variant: variant,
                enum_module: self
                    .frames
                    .last()
                    .filter(|_| variant)
                    .map(|frame| frame.module.clone()),
                row: Vec::new(),
            })));
        }
        unsupported(format!("`{head}.{tail}` does not resolve"))
    }

    /// Does the constructor a pattern spells as `path` name `err`'s tag?
    ///
    /// The same resolution rule as bare identifiers (issue #5): a pattern
    /// spelled `Rgb(…)` matches a value built as `Color.Rgb(…)` when `Rgb` is
    /// an in-scope variant, and the enum-qualified spelling matches the
    /// bare-built value — the checker equates the two through the
    /// scrutinee's type; this machine equates them through the variant
    /// table. Shared by the payload form (`path '(' … ')'`) and the bare form
    /// (`[gram.pat.nullary]`), which differ only in what they ask of the
    /// payload.
    fn constructor_path_matches(&self, path: &crate::ast::Path, err: &ErrorValue) -> bool {
        if let [module, owner, case] = path.segments.as_slice()
            && let Some(origin) = &err.enum_module
        {
            // The loader indexes modules by their bound names, including
            // aliases. Compare the defining files, not those local names.
            let program = &self.shared.program;
            let imported = self
                .frames
                .last()
                .and_then(|frame| program.modules.get(&frame.module))
                .is_some_and(|m| m.use_paths.iter().any(|(bound, _)| bound == &module.name));
            if !imported
                || !matches!(
                    program.lookup(&module.name, &owner.name, true),
                    Some(Def::Opaque("enum"))
                )
            {
                return false;
            }
            let declaration = |key: &str| program.modules.get(key)?.item_files.get(&owner.name);
            return err.tag.split_once('.') == Some((owner.name.as_str(), case.name.as_str()))
                && declaration(origin).is_some_and(|file| declaration(&module.name) == Some(file));
        }
        let tag = path
            .segments
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join(".");
        if err.tag == tag {
            return true;
        }
        let module = self
            .frames
            .last()
            .map(|f| f.module.clone())
            .unwrap_or_default();
        let variants = self
            .shared
            .program
            .modules
            .get(&module)
            .map(|m| &m.variants);
        match path.segments.as_slice() {
            [single] => variants
                .and_then(|v| v.get(&single.name))
                .is_some_and(|enums| {
                    enums
                        .iter()
                        .any(|en| err.tag == format!("{en}.{}", single.name))
                }),
            [qualifier, name] => {
                err.tag == name.name
                    && variants
                        .and_then(|v| v.get(&name.name))
                        .is_some_and(|enums| enums.contains(&qualifier.name))
            }
            _ => false,
        }
    }

    /// Does an `enum` in the current module declare `variant`, optionally
    /// under the specific enum name `owner`?
    ///
    /// The map is sema's `Module::variants` (variant name → the enums that
    /// declare it), the same table the variant-pattern rule reads, so a name
    /// is a variant here exactly when it is a variant there. A module is a
    /// directory, which is why one module's map is the whole question.
    fn declares_variant(&self, owner: Option<&str>, variant: &str) -> bool {
        let module = self
            .frames
            .last()
            .map(|frame| frame.module.clone())
            .unwrap_or_default();
        self.shared
            .program
            .modules
            .get(&module)
            .and_then(|m| m.variants.get(variant))
            .is_some_and(|enums| match owner {
                Some(owner) => enums.iter().any(|declared| declared == owner),
                None => !enums.is_empty(),
            })
    }

    /// The module-membership teach-note when `name` misses in `module` but one of the
    /// directory's standalone entries defines it — the compiler's E0301
    /// situation (a), in this machine's voice: file, marker, and fix named
    /// (`[conf.directive.standalone]`).
    fn standalone_note(&self, module: &str, name: &str) -> Option<String> {
        let sibling = self
            .shared
            .program
            .modules
            .get(module)?
            .standalone
            .iter()
            .find(|s| s.names.iter().any(|n| n == name))?;
        Some(format!(
            "; it IS defined in `{}`, a standalone entry ({}) — a standalone entry is its own \
             program and never a member of its directory's module \
             (`[conf.directive.standalone]`, D59; the compiler's E0301). Drop the marker to \
             make that file a member",
            sibling.file, sibling.marker
        ))
    }

    /// The module-membership teach-notes for an import that formed an empty module: every
    /// file opted out (situation (b) — listed), or the directory holds no
    /// `.lu` files at all (situation (c) — a formation note, not a layout
    /// assertion).
    fn empty_module_note(&self, module: &str) -> Option<String> {
        let m = self.shared.program.modules.get(module)?;
        if !m.units.is_empty() {
            return None;
        }
        if m.standalone.is_empty() {
            return Some(
                "; the imported directory holds no `.lu` files, so no module formed \
                 (D32: a module is a directory of `.lu` files)"
                    .to_owned(),
            );
        }
        let opted_out: Vec<String> = m
            .standalone
            .iter()
            .map(|s| format!("`{}` ({})", s.file, s.marker))
            .collect();
        Some(format!(
            "; every `.lu` file in the imported directory is a standalone entry — {} — so the \
             import formed an empty module (`[conf.directive.standalone]`, D59; the compiler's \
             E0301). Drop a marker to give the module members",
            opted_out.join(", ")
        ))
    }

    fn value_of_def(&mut self, def: &Def, module: &str, name: &str, span: Span) -> EResult<Value> {
        match def {
            Def::Fn(_) => Ok(Value::Fn(qualify(module, name))),
            Def::Struct(_) => Ok(Value::Fn(qualify(module, name))),
            Def::Binding(binding) => {
                // Module state is keyed by its module (#212): `COUNT` in
                // `counter` and a `COUNT` of the root are two items.
                let key = qualify(module, name);
                if let Some(slot) = self.globals.get(&key) {
                    return Ok(slot.value.clone());
                }
                let binding = binding.clone();
                let value = self.initialize(name, &binding)?;
                self.globals.insert(key, Slot::live(value.clone()));
                self.statics_dirty = true;
                Ok(value)
            }
            // `[abi.link.extern]`: the symbol's address is the link's, and
            // this machine models no link (the checked machine's answer).
            Def::Opaque(crate::sema::LINK_SYMBOL) => unsupported(format!(
                "a link-time symbol (`extern \"c\" let {name}`): the link-time symbol `{name}` \
                 is defined by the image's link, which this machine does not model \
                 ([abi.link.extern])"
            )),
            Def::Opaque(what) => unsupported(format!(
                "`{name}` is a {what}; traits, enums and type-level items have no dynamic semantics here"
            )),
            Def::Ambiguous => {
                let _ = span;
                unsupported(format!(
                    "`{name}` is defined more than once in module `{module}`; dispatch is \
                     ambiguous (the compiler's E0302)"
                ))
            }
        }
    }

    fn eval_unary(&mut self, op: UnOp, operand: &Expr, span: Span) -> EResult<Value> {
        // `copy region { … }` (wolf-lang `647b4d1`, `[mem.region.copyout]`): not a
        // `copy` of the block's value after the fact — by then the region is
        // freed and the value with it — but the block's own exit, the third
        // beside free and freeze.
        if op == UnOp::Copy
            && let ExprKind::RegionSugar {
                name,
                cap,
                strategy,
                body,
            } = &*operand.kind
        {
            return self.eval_region_sugar(
                name.as_ref(),
                cap.as_ref(),
                strategy.as_ref(),
                body,
                span,
                SugarExit::CopyOut,
            );
        }
        match op {
            UnOp::Copy => {
                // `copy x` produces an independent value from any type
                // (`[mem.tier0.move.3]`) — and does NOT move the source.
                let value = match self.live_place(operand)? {
                    Some(path) => {
                        let value = self.read_whole(&path, span)?;
                        self.trace_copy(&path, CopyBy::Copy, span);
                        value
                    }
                    None => self.eval(operand)?,
                };
                self.fire(Rule::Copy, span, "explicit copy");
                Ok(value)
            }
            UnOp::Move => {
                let path = self.place_of(operand)?;
                let value = self.move_path_by(&path, span, MoveBy::Move)?;
                // `[mem.region.freeze.2]` transfers the region value, and
                // `[mem.region.freeze.3]` refuses to transfer an open one —
                // "the forest transfers as closed subtrees only". E1005's
                // dynamic half.
                if let Value::Region(handle) = &value {
                    let id = handle.id;
                    let depth = self.store().region(id).map_or(0, |region| region.depth);
                    if depth > 0 {
                        let label = self.store().label(id);
                        return self.region_fault(
                            Rule::RegionClosedSubtree,
                            span,
                            format!(
                                "{label} is open here and cannot be transferred; a region moves \
                                 as a closed subtree (the compiler's E1005)"
                            ),
                            None,
                        );
                    }
                    let label = self.store().label(id);
                    self.fire(Rule::RegionTransfer, span, format_args!("transfer {label}"));
                }
                Ok(value)
            }
            UnOp::Not => match self.eval(operand)? {
                Value::Bool(b) => Ok(Value::Bool(!b)),
                // `[type.int.not]` (#212, wolf-lang#575): `!` on
                // an integer flips every bit at its own width — total, so
                // it never traps. A byte widens to `int` first
                // (`[type.byte.op]`).
                Value::Byte(b) => Ok(Value::Int(-i128::from(b) - 1, IntTy::INT)),
                Value::Int(v, ty) => Ok(Value::Int(int_complement(v, ty), ty)),
                other => unsupported(format!(
                    "`!` needs a bool or an integer, got {}",
                    other.kind()
                )),
            },
            UnOp::Neg => match self.eval(operand)? {
                // `[type.trait.op]`: prefix `-` on a user type is `Neg.neg`.
                value @ Value::Struct { .. } => {
                    match self.dispatch_through("Neg", "neg", "-", vec![value], span)? {
                        Some(negated) => Ok(negated),
                        None => unsupported("`-` needs a number".to_owned()),
                    }
                }
                // Negating a still-unconstrained literal keeps it one
                // (issue #14): `-9223372036854775808` is a value of `int`,
                // and checking the negation at the i32 default before the
                // binding's declared type can arrive made it unwritable.
                Value::Int(v, ty) if ty.literal => {
                    self.checked(IntTy::LITERAL_WIDE, v.checked_neg(), span, "negation")
                }
                Value::Int(v, ty) => self.checked(ty, v.checked_neg(), span, "negation"),
                Value::Float(v) => Ok(Value::Float(-v)),
                // `[type.byte.op]` names `-b` among the operators that widen:
                // the operand is read through `[type.byte.cast]`'s widening
                // and the negation is `int`'s, so `-(200 as byte)` is `-200`.
                Value::Byte(b) => Ok(Value::Int(-i128::from(b), IntTy::INT)),
                other => unsupported(format!("`-` needs a number, got {}", other.kind())),
            },
            UnOp::Borrow | UnOp::BorrowMut => {
                // A local borrow gets the same slot states as a `mut` argument:
                // it holds its path for the extent of its binding
                // (`[mem.tier0.borrow.1]`, `[mem.tier0.borrow.2]`).
                let path = self.place_of(operand)?;
                let access = if op == UnOp::BorrowMut {
                    Access::Exclusive
                } else {
                    Access::Shared
                };
                // A borrow outlives the argument it is taken in, so a pending
                // `mut` claim meets it as it would a lend.
                self.check_access_as(&path, access, Reach::Borrow, span)?;
                let value = self.read_path(&path, span)?;
                self.fire(
                    if op == UnOp::BorrowMut {
                        Rule::BorrowExtent
                    } else {
                        Rule::Borrow
                    },
                    span,
                    format_args!("borrow `{path}` as `{access}`"),
                );
                self.access.push(Held {
                    path,
                    access,
                    span,
                    why: HeldWhy::Borrow,
                });
                Ok(value)
            }
            UnOp::Deref => {
                // `*p` is `p[0]`: one pointee, at the pointer's own offset.
                let value = self.eval(operand)?;
                let Value::Raw(ptr) = value else {
                    return unsupported(format!(
                        "`*` is the Tier 3 raw-pointer dereference (`[mem.unsafe.raw.1]`), and {} \
                         is not a raw pointer; `&`/`&mut` are Tier-0 borrows here and yield values, \
                         not pointers",
                        value.kind()
                    ));
                };
                self.raw_load(ptr, span)
            }
            UnOp::Shared => {
                // `shared X` builds the RC cell (`[mem.shared.rc.1]`). The
                // payload moves into it: the cell is now its place.
                let value = self.eval_for_init(operand)?;
                let cell = self.store().new_cell(value.clone(), span);
                self.fire(
                    Rule::SharedRc,
                    span,
                    format_args!("shared#{cell} created with one strong owner"),
                );
                self.assert_shared_acyclic(cell, &value, span);
                Ok(Value::Shared(cell))
            }
        }
    }

    fn checked(
        &mut self,
        ty: IntTy,
        computed: Option<i128>,
        span: Span,
        what: &str,
    ) -> EResult<Value> {
        let Some(raw) = computed else {
            return self.trap(
                TrapKind::Overflow,
                Rule::ArithChecked,
                span,
                format!("{what} overflowed the machine's widest integer"),
                None,
            );
        };
        match ty.reduce(raw) {
            Some(value) => {
                if ty.mode != ArithMode::Checked {
                    self.fire(
                        Rule::ArithWrapping,
                        span,
                        format_args!("{what} in {}", ty.name()),
                    );
                }
                Ok(Value::Int(value, ty))
            }
            None => self.trap(
                TrapKind::Overflow,
                Rule::ArithChecked,
                span,
                format!(
                    "{what} produced {raw}, outside `{}` — checked arithmetic traps in every \
                     profile (X3); spell intended overflow `wrapping[{}]`",
                    ty.name(),
                    ty.name()
                ),
                None,
            ),
        }
    }

    #[allow(clippy::too_many_lines)]
    /// `[type.trait.op]` (wolf-lang#328, #5; wolf-interp#92): **an operator
    /// dispatches through a trait when its left operand is a user type.**
    /// `a + b` IS `Add.add(a, b)`, the operands read arguments; `==`/`!=`
    /// are `Eq.eq` and its negation; the ordering family reads `Ord.cmp`
    /// against `Less`/`Greater` and `<=>` is the `Ordering` itself. Never
    /// two primitives: an `int`, a `str`, a `f64` on the left stays the
    /// builtin operation — which is also what a type parameter instantiated
    /// at a primitive runs, the clause's "the instance calls the impl, and
    /// the impl is the builtin". A struct with no impl of the trait is
    /// refused in the checker's voice (E0301/E0502 — sema answers them
    /// first where it can name the operand); nothing is synthesized,
    /// so a struct's `==` no longer compares structurally. An enum value
    /// with an impl dispatches; one without keeps this machine's structural
    /// tag comparison — the conservative side of the clause's "refused by
    /// name like a struct", left where the corpus still leans on it.
    fn dispatch_operator(
        &mut self,
        op: BinOp,
        left: &Value,
        right: &Value,
        span: Span,
    ) -> EResult<Option<Value>> {
        use BinOp::{Add, Cmp, Div, Eq, Ge, Gt, Le, Lt, Mul, Ne, Rem, Sub};
        let is_struct = matches!(left, Value::Struct { .. });
        let is_enum = matches!(left, Value::Error(e) if e.enum_variant);
        if !is_struct && !is_enum {
            return Ok(None);
        }
        // `[repl.type.gen]`: two generations of one REPL-redefined type are
        // distinct nominal types, and comparing them is `binary`'s refusal
        // with the rebuild hint — a better answer than "no `impl Eq`" for
        // the shape, and the one `tests/repl/redefinition.transcript` pins.
        if let (Value::Struct { name: a, .. }, Value::Struct { name: b, .. }) = (left, right)
            && a != b
            && let (Some((base_a, _)), Some((base_b, _))) = (a.split_once('#'), b.split_once('#'))
            && base_a == base_b
        {
            return Ok(None);
        }
        let (trait_name, method, spelling) = match op {
            Add => ("Add", "add", "+"),
            Sub => ("Sub", "sub", "-"),
            Mul => ("Mul", "mul", "*"),
            Div => ("Div", "div", "/"),
            Rem => ("Rem", "rem", "%"),
            Eq | Ne => ("Eq", "eq", if op == Eq { "==" } else { "!=" }),
            Lt | Le | Gt | Ge | Cmp => ("Ord", "cmp", spelling(op)),
            _ => return Ok(None),
        };
        let args = vec![left.clone(), right.clone()];
        let Some(answer) = self.dispatch_through(trait_name, method, spelling, args, span)? else {
            if is_enum {
                // No impl: the structural tag comparison this machine has
                // always made (see above), or the builtin refusal.
                return Ok(None);
            }
            return unsupported(format!(
                "`{spelling}` on {} is `{trait_name}.{method}` ([type.trait.op]) and {} has \
                 no `impl {trait_name}` in scope — nothing is synthesized (D49); the \
                 compiler's E0301 when nothing named `{trait_name}` is in scope, E0502 when \
                 the type does not implement it",
                left.kind(),
                left.kind()
            ));
        };
        let value = match op {
            Ne => match answer {
                Value::Bool(b) => Value::Bool(!b),
                other => other,
            },
            Lt | Le | Gt | Ge => {
                let Value::Error(ordering) = &answer else {
                    return unsupported(format!(
                        "`{trait_name}.{method}` answered {}, not an `Ordering`",
                        answer.kind()
                    ));
                };
                let tag = ordering.tag.rsplit('.').next().unwrap_or(&ordering.tag);
                Value::Bool(match op {
                    Lt => tag == "Less",
                    Le => tag != "Greater",
                    Gt => tag == "Greater",
                    _ => tag != "Less",
                })
            }
            _ => answer,
        };
        Ok(Some(value))
    }

    /// Runs `impl <trait> for <the first argument's type>`'s `method` on
    /// `args` when such an impl is in scope, the way the trait-qualified
    /// call does (`[ty.trait.qualified-call]`); `None` when there is none.
    fn dispatch_through(
        &mut self,
        trait_name: &str,
        method: &str,
        spelling: &str,
        args: Vec<Value>,
        span: Span,
    ) -> EResult<Option<Value>> {
        let Some(first) = args.first() else {
            return Ok(None);
        };
        let Some((impl_module, decl)) = self.trait_method_of(trait_name, method, first) else {
            return Ok(None);
        };
        self.fire(
            Rule::Flow,
            span,
            format_args!("`{spelling}` dispatches through `{trait_name}.{method}`"),
        );
        self.pending_retags = Vec::new();
        let applied = self.call_fn(&decl, &impl_module, args, span)?;
        Ok(Some(applied.value))
    }

    /// A built `str` (`[mem.region.escape]`, wolf-lang#322; wolf-interp#88): the
    /// fresh bytes are charged to the ambient region at the building
    /// expression — `[mem.region.create.3]`, the same site rule a struct
    /// literal or a container constructor follows — and the value carries
    /// that region as its home, so reading it after the region's wholesale
    /// free is the `[mem.region.intra.2]` fault (E1010's dynamic half).
    fn built_str(&mut self, text: String, span: Span) -> EResult<value::Str> {
        let home = self.allocate(
            span,
            "built str",
            region::ledger::container_bytes(text.len() as u64),
        )?;
        Ok(value::Str::built(text, Some(home)))
    }

    fn binary(&mut self, op: BinOp, left: Value, right: Value, span: Span) -> EResult<Value> {
        use BinOp::{
            Add, BitAnd, BitOr, BitXor, Cmp, Div, Eq, Ge, Gt, Le, Lt, Mul, Ne, Rem, Shl, Shr, Sub,
        };

        // `[type.byte.op]` (wolf-lang#229): **every arithmetic and bitwise
        // operator widens a `byte` operand to `int` first, and the result is
        // `int`.** `b + 1`, `b * 2`, `b & 0x0F`, `b >> 4` and `b1 + b2` are
        // `int`-typed, so `200 as byte + 200 as byte` is 400 (the term is
        // int's, never an 8-bit overflow) and `0 as byte - 1` is `-1` (no
        // wrap, no trap). The widening is `[type.byte.cast]`'s zero-extension
        // and it lands on `int`, not on a literal, so a `{integer}` literal
        // beside a byte operand adopts `int` at the rule below. Narrowing the
        // result back is spelled `(b + 1) as byte`; the consequence the clause
        // draws is that `byte` has no compound assignment, since `b + 1` is an
        // `int` and assigning one to a `byte` is the ordinary mismatch.
        //
        // COMPARISONS are deliberately not in this list: they are total and
        // closed on `byte` and answer below on the octets themselves.
        let (left, right) = match op {
            Add | Sub | Mul | Div | Rem | Shl | Shr | BitAnd | BitXor | BitOr => {
                (widen_byte(left), widen_byte(right))
            }
            _ => (left, right),
        };

        // Equality is over *values*, never over the type a value carries: an
        // `i32` 3 and an untyped literal 3 are the same value
        // (`[mem.model.value]` — "values have no identity beyond their current
        // place", and certainly none in their width).
        match op {
            Eq | Ne => {
                // [repl.type.mix]: two generations of one REPL-redefined type
                // are distinct nominal types; comparing them is a type error
                // with a hint, not a quiet `false`. Generational names exist
                // only inside a REPL session (`#` cannot appear in a source
                // identifier), so this arm is unreachable from the corpus.
                if let (Value::Struct { name: a, .. }, Value::Struct { name: b, .. }) =
                    (&left, &right)
                    && a != b
                    && let (Some((base_a, _)), Some((base_b, _))) =
                        (a.split_once('#'), b.split_once('#'))
                    && base_a == base_b
                {
                    return unsupported(format!(
                        "`{a}` and `{b}` are different generations of `{base_a}`: redefining a \
                         type mints a new nominal type ([repl.type.gen]); rebuild the older \
                         value to compare them"
                    ));
                }
                // `[type.char]`: char is not an integer — `'a' == 97` is the
                // checker's type error, and a quiet `false` here would run a
                // program the compiler rejects (the permissive divergence,
                // the harder kind to notice). One char operand demands the
                // other; the bridge is spelled `c as int`.
                if matches!(&left, Value::Char(_)) != matches!(&right, Value::Char(_)) {
                    return unsupported(format!(
                        "`{}` between {} and {} is the checker's refusal — `char` compares                          only with `char` ([type.char.order]); spell the bridge `c as int`",
                        spelling(op),
                        left.kind(),
                        right.kind()
                    ));
                }
                // `[type.byte.op]`: "`byte` against `int` is the ordinary type
                // mismatch — widen the byte". Same shape as `char`'s above and
                // for the same reason: a quiet `false` would run a program the
                // compiler rejects, which is the permissive divergence and the
                // harder kind to notice.
                if matches!(&left, Value::Byte(_)) != matches!(&right, Value::Byte(_)) {
                    return unsupported(format!(
                        "`{}` between {} and {} is the checker's refusal — a `byte` compares \
                         only with a `byte` ([type.byte.op]); widen it, `b as int`",
                        spelling(op),
                        left.kind(),
                        right.kind()
                    ));
                }
                return match op {
                    Eq => Ok(Value::Bool(value_eq(&left, &right))),
                    _ => Ok(Value::Bool(!value_eq(&left, &right))),
                };
            }
            _ => {}
        }

        // `[type.char.order]`: char orders by scalar value — total,
        // locale-free, deterministic, and honestly NOT collation
        // ('z' < 'é' because 0x7A < 0xE9). Only against another char: the
        // comparisons never bridge into the numeric tower, and arithmetic
        // on chars falls through to the generic refusal below — `char` is
        // not an integer type ([type.char]).
        if let (Value::Char(a), Value::Char(b)) = (&left, &right) {
            let (a, b) = (*a, *b);
            return match op {
                Lt => Ok(Value::Bool(a < b)),
                Le => Ok(Value::Bool(a <= b)),
                Gt => Ok(Value::Bool(a > b)),
                Ge => Ok(Value::Bool(a >= b)),
                Cmp => Ok(Value::int(i128::from(a.cmp(&b) as i8))),
                _ => unsupported(format!(
                    "`{}` is not defined on two chars — `char` is not an integer type                      ([type.char]); spell arithmetic through `c as int`",
                    spelling(op)
                )),
            };
        }

        // `[type.byte.op]`: comparisons between two `byte`s are total and
        // closed, and they compare OCTET values — the unsigned order, which is
        // the whole point of the type: `200 as byte > 100 as byte` is true
        // where a signed `i8` reading of the same eight bits says `-56 < 100`.
        // `<=>` yields `int`. Arithmetic never reaches here (it widened
        // above), so the refusal below is unreachable from a byte pair and
        // exists for the shapes `[type.byte.op]` leaves undefined.
        if let (Value::Byte(a), Value::Byte(b)) = (&left, &right) {
            let (a, b) = (*a, *b);
            return match op {
                Lt => Ok(Value::Bool(a < b)),
                Le => Ok(Value::Bool(a <= b)),
                Gt => Ok(Value::Bool(a > b)),
                Ge => Ok(Value::Bool(a >= b)),
                Cmp => Ok(Value::int(i128::from(a.cmp(&b) as i8))),
                _ => unsupported(format!(
                    "`{}` is not defined on two bytes ([type.byte.op]); the arithmetic and \
                     bitwise operators widen to `int` and this one has no byte rule",
                    spelling(op)
                )),
            };
        }

        // `[type.str.concat]` (wolf-lang#278, wolf-lang#279): **a `char` joins a `str`
        // by `+` in either order** — `s + c` is `"{s}{c}"` and `c + s` is
        // `"{c}{s}"`, the char contributing its scalar's UTF-8 bytes. A char
        // is text with exactly one rendering, so the conversion is not
        // a formatter's choice the way an `int`'s is (sign, radix, width),
        // which is why `[type.str.concat.mix]` keeps `str + int` /
        // `int + str` at E0409 and drops only the two char rows. `{c}` here
        // is the same rendering `[type.char.interp]` gives a char hole — the
        // character, never the code point. `+=` needs nothing of its own:
        // `assign_binop` maps `AssignOp::Add` onto `BinOp::Add`, so `s += c`
        // arrives here. Add only: no order, no equality, no `<=>` — a `str`
        // and a `char` are different types and the clause rules one operator.
        if let (Value::Str(a), Value::Char(c)) = (&left, &right)
            && op == Add
        {
            let text = format!("{a}{c}");
            return Ok(Value::Str(self.built_str(text, span)?));
        }
        if let (Value::Char(c), Value::Str(b)) = (&left, &right)
            && op == Add
        {
            let text = format!("{c}{b}");
            return Ok(Value::Str(self.built_str(text, span)?));
        }

        // Strings compare and concatenate.
        if let (Value::Str(a), Value::Str(b)) = (&left, &right) {
            return match op {
                // `[type.str.concat]` builds a fresh `str`, and
                // `[mem.region.escape]` makes it an allocation site in the
                // ambient region — never in an operand's.
                Add => {
                    let text = format!("{a}{b}");
                    Ok(Value::Str(self.built_str(text, span)?))
                }
                Lt => Ok(Value::Bool(a < b)),
                Le => Ok(Value::Bool(a <= b)),
                Gt => Ok(Value::Bool(a > b)),
                Ge => Ok(Value::Bool(a >= b)),
                Cmp => Ok(Value::int(i128::from(a.cmp(b) as i8))),
                _ => unsupported(format!("`{}` is not defined on two strings", spelling(op))),
            };
        }

        // `[type.numlit.propagate]`: the arithmetic/comparison bridge.
        // A float operand carries its float type onto an integer LITERAL in the
        // same term — `c * 1.8 + 32` and `c <= 200` with `c: f64` adopt the bare
        // `32`/`200` as f64 before the operator runs. Adoption is literal-only
        //: a concrete int VALUE never adopts, so the mixed-operand
        // `unsupported` refusal below still fires for it. A bare `{float}`
        // literal meeting a bare `{integer}` literal with no concrete float
        // context (`1 + 2.0`) is the static ambiguity `[type.numlit.ambig]`
        // names; a tree-walk carries no float-literal kind, so it computes the
        // f64 result here rather than issuing E0401 — the honest conservatism
        // class (documented for the merger; census-neutral, no stdout change).
        let (left, right) = adopt_numeric(left, right);

        if let (Value::Float(a), Value::Float(b)) = (&left, &right) {
            let (a, b) = (*a, *b);
            return match op {
                Add => Ok(Value::Float(a + b)),
                Sub => Ok(Value::Float(a - b)),
                Mul => Ok(Value::Float(a * b)),
                Div => Ok(Value::Float(a / b)),
                Rem => Ok(Value::Float(a % b)),
                Lt => Ok(Value::Bool(a < b)),
                Le => Ok(Value::Bool(a <= b)),
                Gt => Ok(Value::Bool(a > b)),
                Ge => Ok(Value::Bool(a >= b)),
                _ => unsupported(format!("`{}` is not defined on floats", spelling(op))),
            };
        }

        let (Value::Int(a, ta), Value::Int(b, tb)) = (&left, &right) else {
            return unsupported(format!(
                "`{}` is not defined on {} and {}; operand types are the checker's",
                spelling(op),
                left.kind(),
                right.kind()
            ));
        };
        let (a, b) = (*a, *b);
        // Literal defaulting and checking-context propagation
        // (`[arith.literal.default]`): an unconstrained literal adopts the
        // other operand's type. Two literals stay a literal (issue #14):
        // the i32 default is applied where the value meets its context — an
        // unannotated binding — because a declared type may still arrive to
        // type the whole expression (`let d: int = -9223372036854775807 - 1`
        // is INT_MIN, not an i32 overflow).
        let ty = match (ta.literal, tb.literal) {
            (true, false) => *tb,
            (false, true) | (false, false) => *ta,
            (true, true) => IntTy::LITERAL_WIDE,
        };

        match op {
            Lt => return Ok(Value::Bool(a < b)),
            Le => return Ok(Value::Bool(a <= b)),
            Gt => return Ok(Value::Bool(a > b)),
            Ge => return Ok(Value::Bool(a >= b)),
            Cmp => return Ok(Value::int(i128::from(a.cmp(&b) as i8))),
            _ => {}
        }

        if matches!(op, Div | Rem) && b == 0 {
            // Defined behavior, not UB (`[mem.ub.defined]`).
            return self.trap(
                TrapKind::DivZero,
                Rule::DivZero,
                span,
                "division by zero is defined behavior in wolf: it traps",
                None,
            );
        }

        // #42: on a wrapping type the shift COUNT masks to the TYPE's bit
        // width — `x << 64 == x` on wrapping[u64], `y << 32 == y` on
        // wrapping[u32] — the in-repo ruling all three compiler lanes
        // implement (the WIR shl contract; wolf-lang `21b129e`'s #130 mirrored it into the
        // checked tier). The width comes from the operand's type, never a
        // constant: u32 masks at 32, u64 at 64. Powers of two throughout, so
        // `rem_euclid` IS the bit mask, and it also reads a negative count
        // the way hardware reads its two's-complement pattern. Checked and
        // saturating types keep the overflow trap `checked` below imposes —
        // the spec's own wrapping-shift-count clause is still owed upstream
        // ([gram] has no arith rows), recorded on the issue.
        let shift_count = || {
            let masked = if ty.mode == ArithMode::Wrapping {
                b.rem_euclid(i128::from(ty.bits))
            } else {
                b
            };
            u32::try_from(masked).ok()
        };
        let computed = match op {
            Add => a.checked_add(b),
            Sub => a.checked_sub(b),
            // #219 (wolf-lang#538's sweep): two 64-bit operands can
            // multiply past i128 (`(2^64 - 2) * 2^63` does), which is no
            // overflow of a WRAPPING type — its answer is the product's
            // low bits, and i128's own wrapping product keeps all 128 of
            // them, so `reduce` reads the right residue. A saturating
            // product that large saturates by its sign; a checked one
            // still traps (it left every range this machine holds).
            Mul => a.checked_mul(b).or(match ty.mode {
                ArithMode::Wrapping => Some(a.wrapping_mul(b)),
                ArithMode::Saturating => Some(if (a < 0) == (b < 0) {
                    i128::MAX
                } else {
                    i128::MIN
                }),
                ArithMode::Checked => None,
            }),
            Div => a.checked_div(b),
            Rem => a.checked_rem(b),
            BitAnd => Some(a & b),
            BitOr => Some(a | b),
            BitXor => Some(a ^ b),
            Shl if ty.mode == ArithMode::Wrapping => shift_count().and_then(|s| a.checked_shl(s)),
            Shr if ty.mode == ArithMode::Wrapping => shift_count().and_then(|s| a.checked_shr(s)),
            // `[type.int.shift]` (#255, wolf-interp#251): on a
            // plain integer a shift is arithmetic on the VALUE — `x << n` is
            // `x * 2^n`, `x >> n` the floor of `x / 2^n`, a negative count
            // traps. A count at or past the width is no case of its own, and
            // neither is one at or past the 128 bits this machine computes
            // in: `255 >> 200` at `u8` is 0 (0.1.53 trapped there, out of
            // `i128` shift range), and a set bit shifted past every bit held
            // is the overflow it is (0.1.53 lost it: `2 << 127` printed 0).
            // `checked` below then holds the result to the operand's type;
            // a saturating type takes `Mul`'s posture past `i128`.
            Shl => shift_value_left(a, b).or(match (ty.mode, b >= 0) {
                (ArithMode::Saturating, true) => Some(if a < 0 { i128::MIN } else { i128::MAX }),
                _ => None,
            }),
            Shr => shift_value_right(a, b),
            _ => unreachable!("handled above"),
        };
        self.checked(ty, computed, span, &format!("`{}`", spelling(op)))
    }

    fn eval_else(&mut self, inner: &Expr, handler: &ElseHandler, span: Span) -> EResult<Value> {
        let value = self.eval_read_out(inner)?;
        if !value.is_error() {
            return Ok(value);
        }
        self.fire(Rule::ErrElse, span, "`else` defaults the error away");
        match handler {
            ElseHandler::Expr(expr) => self.eval(expr),
            ElseHandler::Block(block) => self.eval_block(block),
            ElseHandler::Handler { pattern, body } => {
                self.push_scope();
                // #339 (`[gram.pat.binder]` upstream): the handler's binder is
                // irrefutable, so a bare name that spells a variant this
                // module declares binds the error, as the compiler binds it
                // (and warns W0801), where the arm rule would read a test the
                // handler cannot make. Every other handler shape is unchanged.
                let matched = match &*pattern.kind {
                    PatKind::Binding(ident) if self.declares_variant(None, &ident.name) => {
                        self.declare(&ident.name, Slot::live(value.clone()));
                        Ok(true)
                    }
                    _ => self.match_pattern(pattern, &value),
                };
                let result = match matched {
                    Ok(true) => self.eval(body),
                    Ok(false) => unsupported(
                        "the `else |pat|` pattern did not match the error value".to_owned(),
                    ),
                    Err(signal) => Err(signal),
                };
                self.pop_scope();
                result
            }
        }
    }

    /// The operand of `else` or `?` (wolf-interp#144). `[mem.map.absent]`:
    /// "A `Map` index READ copies exactly when `V` copies" — so `m[k]` under
    /// `else` or `?`, which hands the looked-up value on, reads a bound value
    /// OUT: a `Copy` value is copied, anything else moves, leaving the entry
    /// moved-out until a store through the key revives it
    /// (`[mem.tier0.move.4]`), exactly as `let r = m[k]` always did. An absent
    /// key moves nothing and answers the `none` row. Every other operand
    /// evaluates as it always did.
    ///
    /// Each operand of the index is evaluated once: the base's place is
    /// found first (its own operands evaluated there), and only then the key
    /// — the order `eval_bracket` reads them in.
    fn eval_read_out(&mut self, expr: &Expr) -> EResult<Value> {
        let ExprKind::BracketApply { base, args, origin } = &*expr.kind else {
            return self.eval(expr);
        };
        let [IndexArg::Value(arg)] = args.as_slice() else {
            return self.eval(expr);
        };
        if matches!(&*arg.expr.kind, ExprKind::Range { .. }) {
            return self.eval(expr);
        }
        let base_path = match self.place_of(base) {
            Ok(path) => path,
            // Not a place (a call, a literal): nothing to read out of.
            Err(Signal::Unsupported(_)) => return self.eval(expr),
            Err(other) => return Err(other),
        };
        // The two evaluation steps `eval` charges the index expression and
        // its base.
        self.step()?;
        self.step()?;
        let map_base = matches!(
            self.look(&base_path),
            Some((slot, _)) if matches!(slot.value, Value::Map(..))
        );
        if !map_base {
            // A read of an element of anything else: the ordinary value
            // read, from the base already evaluated.
            let exists = self.look(&base_path).is_some();
            let target = if exists {
                self.read_path(&base_path, base.span)?
            } else {
                self.read_unresolved(&base_path, base.span)?
            };
            let index = self.eval(&arg.expr)?;
            let element = builtin::index(self, &target, &index, *origin, expr.span)?;
            self.check_whole(&element, None, expr.span)?;
            return Ok(element);
        }
        let path = self.project_index(base_path.clone(), args, *origin, expr.span)?;
        if self.slot_at(&path).is_some() {
            return self.consume_place(&path, expr.span);
        }
        // An absent key: the lookup's own answer, the `none` row. The map is
        // lent to it rather than copied, as the index read lends it.
        let Some(Proj::Key(key)) = path.projections.last() else {
            return unsupported(format!("`{path}` does not denote a place at run time"));
        };
        let key = key.to_value();
        self.read_claim(&base_path, base.span)?;
        let map = self.lend_path(&base_path);
        let answer = builtin::index(self, &map, &key, *origin, expr.span);
        self.restore_lent(&base_path, map);
        answer
    }

    /// The value a place read would produce when the place does not denote a
    /// slot — an index past the end, an absent key — computed from the
    /// deepest prefix that does, with the operands already evaluated: the
    /// same `bounds` trap or `none` row the value read answers, without
    /// evaluating any index a second time.
    fn read_unresolved(&mut self, path: &Path, span: Span) -> EResult<Value> {
        let mut depth = path.projections.len();
        while depth > 0 && self.look(&prefix(path, depth)).is_none() {
            depth -= 1;
        }
        let mut value = self.read_path(&prefix(path, depth), span)?;
        for step in &path.projections[depth..] {
            value = match step {
                Proj::Index(i) => {
                    builtin::index(self, &value, &Value::Int(*i, IntTy::INT), 0, span)?
                }
                Proj::Key(key) => builtin::index(self, &value, &key.to_value(), 0, span)?,
                Proj::Pool(handle) => {
                    builtin::index(self, &value, &Value::Handle(*handle), 0, span)?
                }
                Proj::Field(name) => match &value {
                    Value::Struct { fields, .. } => {
                        match fields.iter().find(|(field, _)| field == name) {
                            Some((_, slot)) => slot.value.clone(),
                            None => {
                                return unsupported(format!("no field `{name}` at run time"));
                            }
                        }
                    }
                    other => builtin::property(self, other, name, span)?,
                },
                Proj::UnknownIndex => {
                    return unsupported(format!("`{path}` does not denote a place at run time"));
                }
            };
        }
        Ok(value)
    }

    fn eval_for(
        &mut self,
        pattern: &Pattern,
        iter: &Expr,
        body: &Block,
        span: Span,
    ) -> EResult<Value> {
        // `[type.range.value]`: `for` over a range HEADER is unchanged by
        // wolf-lang#357 — it never materializes a range value, so `..=` is not
        // normalized here and `for i in 0..=int.MAX` does not trap where
        // `let r = 0..=int.MAX` does. Both endpoints are evaluated exactly
        // once, left to right, before the first test (`[mem.iter.range]`),
        // and the loop is a counted walk to the inclusive bound.
        if let ExprKind::Range {
            start: Some(lo),
            end: Some(hi),
            inclusive,
        } = &*iter.kind
        {
            let lo = self.eval(lo)?;
            let hi = self.eval(hi)?;
            let (elem, a, b) = match (lo, hi) {
                (Value::Int(a, ty), Value::Int(b, _)) => (
                    RangeElem::Int(if ty.literal { IntTy::INT } else { ty }),
                    a,
                    b,
                ),
                (Value::Char(a), Value::Char(b)) => {
                    (RangeElem::Char, i128::from(a as u32), i128::from(b as u32))
                }
                (a, b) => {
                    return unsupported(format!(
                        "a range needs two `int` or two `char` endpoints, got {} and {}",
                        a.kind(),
                        b.kind()
                    ));
                }
            };
            let last = if *inclusive { b } else { b - 1 };
            self.fire(Rule::Flow, span, "for over a range header");
            return self.eval_for_items(
                Self::range_iter(elem, a, last).map(Slot::live),
                false,
                pattern,
                iter,
                body,
            );
        }
        // The `for` head is `[mem.str.view]`'s first consumed position.
        // It reads the container element by element (#141), so the head is
        // a projection base, not a whole read (#143).
        let iterable = self.eval_projected(iter)?;
        // `for v in ch` iterates a channel lazily until drained-close
        // ([conc.chan.close]) — each iteration is a blocking point.
        if let Value::Chan(chan) = iterable {
            self.fire(Rule::Flow, span, "for over a channel");
            return self.eval_for_chan(chan, pattern, body, iter.span);
        }
        // A range VALUE iterates by the `Iter` `[mem.iter.range]` promises, to
        // its exclusive `end` (`[type.range.value]`). Taken before the
        // container match so it keeps the lazy walk the header gets: a range
        // is the one iterable whose length is not bounded by anything already
        // in memory.
        let iterable = match iterable {
            Value::Range { start, end, elem } => {
                return self.eval_for_items(
                    Self::range_iter(elem, start, end - 1).map(Slot::live),
                    false,
                    pattern,
                    iter,
                    body,
                );
            }
            other => other,
        };
        let is_container = matches!(&iterable, Value::List(..) | Value::Map(..));
        // The walk keeps each element's slot, state and all: it reads the
        // elements one at a time as it reaches them, and a moved one is a
        // read of a moved element (#141) — at that iteration, after the
        // earlier ones ran, which is where the read happens.
        let items: Vec<Slot> = match iterable {
            Value::List(slots, _, _) => std::sync::Arc::unwrap_or_clone(slots).items,
            Value::Map(pairs, _) => pairs
                .entries
                .into_iter()
                .map(|(key, slot)| Slot {
                    state: slot.state,
                    value: Value::Tuple(vec![Slot::live(key), Slot::live(slot.value)]),
                })
                .collect(),
            other => {
                return self.eval_for_iter(other, pattern, body, span);
            }
        };

        self.fire(Rule::Flow, span, "for");
        self.eval_for_items(items, is_container, pattern, iter, body)
    }

    /// A range VALUE from two evaluated endpoints (`[type.range]`, wolf-lang#357).
    ///
    /// `[type.range.name]`: the family is closed at `int` and `char`, and
    /// the FIRST endpoint decides which. `[type.range.accessor]`: **`end` is
    /// exclusive, always** — `a..=b` normalizes HERE to `end = b + 1`, under
    /// the checked arithmetic `[mem.iter.range]` already rules, so
    /// `0..=int.MAX` traps `overflow` where the range is built and not where
    /// it is read (`grammar/range_type_overflow.lu`). A char range's `end`
    /// steps the scalar value; a step off the end of the scalar domain is
    /// the same trap.
    fn range_value(&mut self, lo: Value, hi: Value, inclusive: bool, span: Span) -> EResult<Value> {
        match (lo, hi) {
            (Value::Int(a, ty), Value::Int(b, _)) => {
                let ty = if ty.literal { IntTy::INT } else { ty };
                let end = if inclusive {
                    let Value::Int(end, _) =
                        self.checked(ty, b.checked_add(1), span, "an inclusive range's `end`")?
                    else {
                        unreachable!("checked answers an int")
                    };
                    end
                } else {
                    b
                };
                Ok(Value::Range {
                    start: a,
                    end,
                    elem: RangeElem::Int(ty),
                })
            }
            (Value::Char(a), Value::Char(b)) => {
                let end = i128::from(b as u32) + i128::from(inclusive);
                if inclusive && char::from_u32(b as u32 + 1).is_none() {
                    return self.trap(
                        TrapKind::Overflow,
                        Rule::ArithChecked,
                        span,
                        format!(
                            "an inclusive range's `end` steps past {b:?}, and no `char` spells \
                             the next scalar value (`[type.char]`)"
                        ),
                        None,
                    );
                }
                Ok(Value::Range {
                    start: i128::from(a as u32),
                    end,
                    elem: RangeElem::Char,
                })
            }
            (a, b) => unsupported(format!(
                "a range needs two `int` or two `char` endpoints, got {} and {}",
                a.kind(),
                b.kind()
            )),
        }
    }

    /// The elements of a range from `start` to `last` INCLUSIVE, as the
    /// counted walk `[mem.iter.range]` describes (`+1` steps, ascending).
    /// A char range yields every scalar value in the interval; a code point
    /// no `char` spells is skipped rather than invented.
    ///
    /// **Lazy, and that is the point** (wolf-interp#121's pin item). This
    /// used to answer a `Vec<Value>`, so `for i in a..b` allocated the whole
    /// range BEFORE the first iteration: measured at 3.91 GB peak RSS for a
    /// 50-million-element range, and r20 hit one 5 GB allocation and 28 GB
    /// RSS on wolf-lang#394's two range witnesses when it tested re-pinning to
    /// `12ca8acc`, then reverted the pin. A range is the one iterable whose
    /// length is bounded by nothing already in memory — a `List` at least had
    /// to be built — so it is the one that must not be materialized.
    ///
    /// The walk is still COUNTED and the semantics are unchanged: both
    /// endpoints are evaluated exactly once before the first test, so the
    /// bound is fixed at entry whether or not the elements are, and nothing
    /// the body does can lengthen or shorten it. An empty range
    /// (`last < start`) yields nothing, as the `while at <= last` it replaces
    /// did.
    fn range_iter(elem: RangeElem, start: i128, last: i128) -> impl Iterator<Item = Value> {
        (start..=last).filter_map(move |at| match elem {
            RangeElem::Int(ty) => Some(Value::Int(at, ty)),
            // A code point no `char` spells is skipped rather than invented.
            RangeElem::Char => u32::try_from(at)
                .ok()
                .and_then(char::from_u32)
                .map(Value::Char),
        })
    }

    /// The loop proper over materialized items, shared by the range header,
    /// the range value and the containers.
    fn eval_for_items<I: IntoIterator<Item = Slot>>(
        &mut self,
        items: I,
        is_container: bool,
        pattern: &Pattern,
        iter: &Expr,
        body: &Block,
    ) -> EResult<Value> {
        // the iteration-claim rule (resolves S-11): `for x in xs` holds a READ claim on the
        // container for the loop's whole extent, so a mut use of the
        // container inside the body — push/pop/clear, an element write, a
        // `mut` pass — conflicts in `check_access` and traps `exclusivity`
        // at the mutation. One rule, two enforcement modes: wolfgang's
        // static E1013 and this claim ([conf.trap.map]'s E1013 row); the
        // held wolf-lang `955bb58` for-over-mutated lint died by promotion.
        let depth = self.access.len();
        if is_container && let Some(path) = self.iterated_container(iter) {
            self.check_access(&path, Access::Shared, iter.span)?;
            self.fire(
                Rule::Exclusivity,
                iter.span,
                format_args!("`{path}`: the `for` loop's read claim, held for its extent (D40)"),
            );
            self.access.push(Held {
                path,
                access: Access::Shared,
                span: iter.span,
                why: HeldWhy::Iteration,
            });
        }
        let mut outcome = Ok(Value::Unit);
        for item in items {
            if let Err(signal) = self.step() {
                outcome = Err(signal);
                break;
            }
            let item = match item.state {
                SlotState::Live => item.value,
                SlotState::Moved(at) => {
                    outcome = self.moved_element("the element this `for` reached", at, iter.span);
                    break;
                }
            };
            // The loop binds the element whole: one holding a moved part
            // hands that part on (wolf-interp#143).
            if let Err(signal) = self.check_whole(&item, None, iter.span) {
                outcome = Err(signal);
                break;
            }
            self.push_scope();
            let bound = self.bind_pattern(pattern, item);
            let result = match bound {
                Ok(()) => self.eval_block(body),
                Err(signal) => Err(signal),
            };
            self.pop_scope();
            match result {
                Ok(_) | Err(Signal::Continue) => {}
                Err(Signal::Break(value)) => {
                    outcome = Ok(value);
                    break;
                }
                Err(other) => {
                    outcome = Err(other);
                    break;
                }
            }
        }
        // The claim's extent ends with the loop, on every exit path.
        self.access.release(self.access.len().saturating_sub(depth));
        outcome
    }

    /// The container place a `for` loop iterates, when its operand is a
    /// side-effect-free place expression (`xs`, `state.items`) — the shape
    /// the iteration-claim read claim attaches to. Anything else (a call, a literal, an
    /// indexed element) iterates a value with no caller-visible place.
    fn iterated_container(&mut self, expr: &Expr) -> Option<Path> {
        fn placelike(expr: &Expr) -> bool {
            match &*expr.kind {
                ExprKind::Path(path) => path.is_single(),
                ExprKind::Member { base, .. } => placelike(base),
                ExprKind::Group(inner) => placelike(inner),
                _ => false,
            }
        }
        if !placelike(expr) {
            return None;
        }
        self.live_place(expr).unwrap_or_default()
    }

    /// `[mem.iter.for]` — `for pat in e { body }` over an `Iter[T]`
    /// implementor desugars to the explicit drive loop:
    ///
    /// ```text
    /// var it = e
    /// loop {
    ///     let pat = (mut it).next() else { break }
    ///     body
    /// }
    /// ```
    ///
    /// `next(mut self) -> T ! {done}` is called through the same
    /// call-by-value-result machinery as every method: the iterator value is
    /// the receiver, its post-call `self` is the next iteration's iterator.
    /// The desugar's bare `else { break }` catches *any* raise — `done` and
    /// anything else the row carries — exactly as spelled.
    fn eval_for_iter(
        &mut self,
        iterable: Value,
        pattern: &Pattern,
        body: &Block,
        span: Span,
    ) -> EResult<Value> {
        let Some((module, decl)) = self.iter_next_of(&iterable) else {
            if let Some((module, _)) = self.method_of(&iterable, "next") {
                let _ = module;
                return unsupported(format!(
                    "`for` iterates `Iter` implementors by name ([mem.iter.impl]): {} has a \
                     `next` method, but no `impl Iter for …` block declares it",
                    iterable.kind()
                ));
            }
            // wolf-lang#158's chapter 5 row: "`for` cannot iterate str" named no way
            // forward, and a `str` has three — the views this machine already
            // implements. A refusal that names the surface is the difference
            // between a dead end and a next step.
            if matches!(iterable, Value::Str(_)) {
                return unsupported(
                    "`for` cannot iterate str: a `str` is bytes, not a sequence of one \
                     thing — iterate `s.chars()` for Unicode scalar values, `s.words()` \
                     or `s.lines()` for the views ([mem.str.view])"
                        .to_owned(),
                );
            }
            return unsupported(format!("`for` cannot iterate {}", iterable.kind()));
        };
        self.fire(
            Rule::Flow,
            span,
            "for over an `Iter` implementor: the [mem.iter.for] drive loop",
        );
        let mut it = iterable;
        loop {
            self.step()?;
            // `let pat = (mut it).next() else { break }`
            self.pending_retags = Vec::new();
            let applied = self.call_fn(&decl, &module, vec![it], span)?;
            it = applied.params.into_iter().next().unwrap_or(Value::Unit);
            if applied.value.is_error() {
                self.fire(Rule::ErrElse, span, "the drive loop's `else { break }`");
                break;
            }
            self.push_scope();
            let bound = self.bind_pattern(pattern, applied.value);
            let result = match bound {
                Ok(()) => self.eval_block(body),
                Err(signal) => Err(signal),
            };
            self.pop_scope();
            match result {
                Ok(_) | Err(Signal::Continue) => {}
                Err(Signal::Break(value)) => return Ok(value),
                Err(other) => return Err(other),
            }
        }
        Ok(Value::Unit)
    }

    /// The `next` an `impl Iter for <type>` block declares for this value's
    /// type, if any — trait conformance is by name (`[mem.iter.impl]`), so an
    /// inherent `next` does not qualify.
    fn iter_next_of(&self, value: &Value) -> Option<(String, Arc<FnDecl>)> {
        let (module, defs) = self.method_defs_of(value, "next", None)?;
        defs.iter()
            .find(|def| def.trait_name.as_deref() == Some("Iter"))
            .map(|def| (module, def.decl.clone()))
    }

    /// An impl-block method for this value's type, by name, in the
    /// resolution order: the type's own impl wins over a trait's — no
    /// fallback chains (`[ty.method.order]`).
    fn method_of(&self, value: &Value, method: &str) -> Option<(String, Arc<FnDecl>)> {
        let (module, defs) = self.method_defs_of(value, method, None)?;
        defs.iter()
            .find(|def| def.trait_name.is_none())
            .or_else(|| defs.first())
            .map(|def| (module, def.decl.clone()))
    }

    /// The trait-qualified form: `Speak.speak(d)` reaches trait `Speak`'s
    /// method for `d`'s type even where an inherent method shadows it
    /// (`[ty.trait.qualified-call]`).
    ///
    /// Primitives dispatch here too (wolf-interp#34's third shape, upstream
    /// #119): `impl Text for int` registers under the spelling `int`
    /// exactly as a nominal does, so a prim receiver falls back to its
    /// TYPE-name lookup. Only the qualified call gets this road — the
    /// method-call syntax on prim receivers stays with the builtin surface,
    /// whose inherent tier wins the resolution order.
    fn trait_method_of(
        &self,
        trait_name: &str,
        method: &str,
        value: &Value,
    ) -> Option<(String, Arc<FnDecl>)> {
        let wanted = Some(trait_name);
        let (module, defs) = self.method_defs_of(value, method, wanted).or_else(|| {
            prim_type_names(value)
                .into_iter()
                .find_map(|name| self.method_defs_named(&name, method, wanted))
        })?;
        defs.first().map(|def| (module, def.decl.clone()))
    }

    fn method_defs_of(
        &self,
        value: &Value,
        method: &str,
        wanted: Option<&str>,
    ) -> Option<(String, Cow<'_, [MethodDef]>)> {
        let owned;
        let name: &str = match value {
            Value::Struct { name, .. } => name,
            // A declared enum's variant VALUE owns its enum's nominal
            // identity (wolf-interp#34's second shape, wolf-lang#23's
            // surviving leg): `Hue.Red` outside call position is the tag —
            // the same encoding call-form construction emits — and a method
            // on it dispatches through `impl Hue` exactly as a struct value
            // does through its type's impls. The tag never stops being the
            // tag (pattern matching, equality and rendering are untouched);
            // only dispatch learns the type's name.
            Value::Error(e) if e.enum_variant => {
                owned = self.enum_of_variant(e)?;
                &owned
            }
            _ => return None,
        };
        self.method_defs_named(name, method, wanted)
    }

    /// The enum a variant VALUE belongs to: the qualifier of a dotted tag
    /// (`Hue.Red` → `Hue`), or — for a bare tag minted where the variant
    /// name alone was in scope — the declaring enum, current module first
    /// (the same order every nominal lookup walks).
    fn enum_of_variant(&self, e: &ErrorValue) -> Option<String> {
        if let Some((owner, _)) = e.tag.split_once('.') {
            let module = e.enum_module.as_deref().unwrap_or_default();
            return Some(self.shared.program.nominal(module, owner));
        }
        let current = self
            .frames
            .last()
            .map(|f| f.module.clone())
            .unwrap_or_default();
        let first = e.enum_module.as_ref().unwrap_or(&current);
        let modules = &self.shared.program.modules;
        std::iter::once(first)
            .chain(modules.keys().filter(|k| *k != first))
            .find_map(|m| {
                let owner = modules.get(m)?.variants.get(&e.tag)?.first()?;
                Some(self.shared.program.nominal(m, owner))
            })
    }

    /// [`Machine::method_defs_of`] by the type's NAME alone — the nominal
    /// half of dispatch, split out so a caller holding only the name (the
    /// receiver-mode demand below peeks at the slot without reading it) can
    /// ask the same question.
    ///
    /// The methods stay where the program keeps them: a call asks several
    /// times, and takes one (wolf-interp#466).
    ///
    /// `wanted` is the trait a trait-qualified call names; without one any
    /// impl answers. A name with a twin in another module says which it means
    /// ([`crate::twins`]), and only impls about that one count.
    fn method_defs_named(
        &self,
        name: &str,
        method: &str,
        wanted: Option<&str>,
    ) -> Option<(String, Cow<'_, [MethodDef]>)> {
        let program = &self.shared.program;
        let marked = crate::twins::is_marked;
        // REPL generations (`Point#2`) impl under their base name.
        let base = name.split('#').next().unwrap_or(name);
        let current = self
            .frames
            .last()
            .map(|f| f.module.clone())
            .unwrap_or_default();
        let modules = &program.modules;
        let order = || std::iter::once(&current).chain(modules.keys().filter(|k| **k != current));
        let is_subject =
            |m: &str, path: &[String]| !marked(name) || program.nominal_of(m, path) == name;
        let is_wanted = |m: &str, path: &[String]| match wanted {
            None => true,
            Some(wanted) if marked(wanted) => program.nominal_of(m, path) == wanted,
            Some(wanted) => path.last().is_some_and(|last| last == wanted),
        };
        if let Some(hit) = order().find_map(|m| {
            let defs = modules.get(m)?.methods.get(base)?.get(method)?;
            if wanted.is_none() && !marked(name) {
                return Some((m.clone(), Cow::Borrowed(defs.as_slice())));
            }
            let defs: Vec<MethodDef> = defs
                .iter()
                .filter(|def| is_subject(m, &def.subject) && is_wanted(m, &def.trait_path))
                .cloned()
                .collect();
            (!defs.is_empty()).then(|| (m.clone(), Cow::Owned(defs)))
        }) {
            return Some(hit);
        }
        // The subject's own table missed: the floor under it is a default
        // body from a trait the subject implements (wolf-interp#32). The
        // impl link and the trait may live in different modules (an entry
        // file implementing an imported trait), so both lookups walk the
        // module order independently. The synthesized MethodDef carries the
        // trait's name — the same shape an explicit `impl` method records.
        let links = order().flat_map(|m| {
            let links = modules.get(m).and_then(|home| home.trait_links.get(base));
            links.into_iter().flatten().map(move |link| (m, link))
        });
        for (m, (subject, path)) in links {
            let Some(trait_name) = path.last() else {
                continue;
            };
            if !is_subject(m, subject) || !is_wanted(m, path) {
                continue;
            }
            let named = program.nominal_of(m, path);
            if let Some((home, decl)) = order().find_map(|home| {
                if marked(&named) && program.nominal(home, trait_name) != named {
                    return None;
                }
                let defaults = modules.get(home)?.trait_defaults.get(trait_name)?;
                Some((home.clone(), defaults.get(method)?.clone()))
            }) {
                return Some((
                    home,
                    Cow::Owned(vec![MethodDef {
                        decl,
                        trait_name: Some(trait_name.clone()),
                        subject: subject.clone(),
                        trait_path: path.clone(),
                        // A trait DEFAULT body, borrowed for a type that
                        // implements the trait: it came from no impl block,
                        // so there are no impl generics to carry.
                        impl_generics: Vec::new(),
                    }]),
                ));
            }
        }
        None
    }

    /// The type or trait a path names in the running module, marked if its
    /// name has a twin ([`crate::twins`]).
    fn nominal_here<S: std::borrow::Borrow<String>>(
        &self,
        path: impl Iterator<Item = S>,
    ) -> String {
        let module = self.frames.last().map_or("", |frame| &frame.module);
        let path: Vec<String> = path.map(|segment| segment.borrow().clone()).collect();
        self.shared.program.nominal_of(module, &path)
    }

    fn eval_closure(&mut self, params: &[ClosureParam], body: &Expr, span: Span) -> EResult<Value> {
        // Captured by value at construction (`[gram.expr.closure]`, Tier 0:
        // there is nothing to capture by reference).
        let mut captures = Vec::new();
        if let Some(frame) = self.frames.last() {
            for scope in &frame.scopes {
                for (name, slot) in &scope.locals {
                    if slot.is_live() {
                        captures.push((name.clone(), slot.value.clone()));
                    }
                }
            }
        }
        // wolf-interp#36: the compiler's closure env BORROWS its captures
        // (the wolf-lang `de9b737` loan design, `[abi.native.closure]`); this machine copies
        // the bits, and the shared loan is what keeps the copy unobservable.
        // Record a loan for every place the body actually USES (the copy
        // above over-captures the whole frame; the loans must not), so a
        // later call can notice a write that landed after the capture — the
        // one program that could tell copy from reference apart — and refuse
        // it instead of running the stale read.
        let mut bound: BTreeSet<String> = params.iter().map(|p| p.name.name.clone()).collect();
        let mut used = BTreeSet::new();
        crate::lint::free_names(body, &mut bound, &mut used, &BTreeSet::new());
        let mut loans = Vec::new();
        if let Some(frame) = self.frames.last() {
            let serial = frame.serial;
            for name in &used {
                if !captures.iter().any(|(captured, _)| captured == name) {
                    continue;
                }
                let generation = self
                    .capture_gens
                    .get(&(serial, name.clone()))
                    .map_or(0, |(generation, _)| *generation);
                loans.push(CaptureLoan {
                    name: name.clone(),
                    task: self.task,
                    serial,
                    generation,
                    span,
                });
            }
        }
        for loan in &loans {
            self.captured_places
                .insert((loan.serial, loan.name.clone()));
        }
        self.fire(Rule::Closure, span, "closure captures by value");
        Ok(Value::Closure(Arc::new(ClosureValue {
            params: params.iter().map(|p| p.name.name.clone()).collect(),
            body: body.clone(),
            captures,
            loans,
            claimed: Vec::new(),
            decl: None,
        })))
    }

    /// `[gram.pat.lit]` (wolf-lang#1058): a literal pattern takes its
    /// scrutinee's type, and one that type cannot hold is the compiler's E0415
    /// at the literal. This machine has no checker, so it answers as it
    /// answers every other E0415, with the dynamic counterpart: the overflow
    /// trap, at the literal, when `match` tests it. It compared the number
    /// instead, so `300` over a `u8` was a test that was never true, where
    /// native wrapped it and tested 44. The scrutinee's type is the one the
    /// value carries; an unconstrained literal reads as its `i32` default
    /// (`[arith.literal.default]`), and a `wrapping[T]` ranges at `T`.
    fn literal_pattern_fits(&mut self, literal: i128, scrutinee: IntTy, span: Span) -> EResult<()> {
        let ty = if scrutinee.literal {
            IntTy::I32
        } else {
            scrutinee
        };
        if ty.holds(literal) {
            return Ok(());
        }
        let (lo, hi) = ty.range();
        self.trap(
            TrapKind::Overflow,
            Rule::ArithChecked,
            span,
            format!(
                "the literal pattern {literal} is outside `{}`, its scrutinee's type, which \
                 holds {lo}..={hi}: a literal pattern takes its scrutinee's type \
                 ([gram.pat.lit]) and the checker refuses this arm (E0415), since no `{}` is \
                 {literal}",
                ty.name(),
                ty.name()
            ),
            None,
        )
    }

    fn match_pattern(&mut self, pattern: &Pattern, value: &Value) -> EResult<bool> {
        match &*pattern.kind {
            PatKind::Wildcard => Ok(true),
            PatKind::Binding(ident) => {
                let name = &ident.name;
                // The checker's resolution rule, dynamically (issue #5,
                // wolf-std F-0007): a bare identifier that names an in-scope
                // enum variant is a *variant pattern* — it matches that case
                // and binds nothing. Otherwise, over a tag-shaped scrutinee, a
                // capitalized identifier is a structural row-tag pattern (the error-row rule
                // rows need no declaration, and this machine already reads
                // unresolved capitalized names as tags in expression
                // position). Everything else binds, as before — including a
                // capitalized name over a non-error scrutinee, which the
                // counterparty also treats as a binding (observed at pin
                // a0c4564: `match 3 { Zed => Zed, _ => 9 }` warns E0802 on
                // the `_` arm).
                let module = self
                    .frames
                    .last()
                    .map(|f| f.module.clone())
                    .unwrap_or_default();
                if let Some(enums) = self
                    .shared
                    .program
                    .modules
                    .get(&module)
                    .and_then(|m| m.variants.get(name))
                {
                    let matched = matches!(value, Value::Error(e) if e.payload.is_empty()
                    && (e.tag == *name
                        || enums.iter().any(|en| {
                            e.tag.len() == en.len() + 1 + name.len()
                                && e.tag.starts_with(en.as_str())
                                && e.tag.as_bytes()[en.len()] == b'.'
                                && e.tag.ends_with(name.as_str())
                        })));
                    self.fire(
                        Rule::Flow,
                        pattern.span,
                        format_args!("`{name}` resolves to an enum variant: a variant pattern"),
                    );
                    return Ok(matched);
                }
                if name.starts_with(char::is_uppercase)
                    && let Value::Error(e) = value
                {
                    self.fire(
                        Rule::ErrRows,
                        pattern.span,
                        format_args!("`{name}` over a tag value: a row-tag pattern"),
                    );
                    return Ok(e.payload.is_empty() && e.tag == *name);
                }
                // The lowercase mirror (issue #12, wolf-lang#4's other
                // half): over a tag-shaped scrutinee, a lowercase identifier
                // that names a declared row tag is a row-tag pattern —
                // `match err { empty => …, negative => … }` under
                // `-> int ! {empty, negative}` dispatches on the tag. An
                // undeclared lowercase name still binds (`else |err| …` keeps
                // its binder), which is the sema-lite reading of the checker's
                // row-typed resolution.
                //
                // "Declared" is asked of the SCRUTINEE's own row first
                // (wolf-interp#29): the row the value was raised through
                // travels with it, so the answer is the same on either side of
                // a module boundary. Asking only the matching module's own
                // signatures — as this did — made every arm of a handler over
                // an imported callee's row a fresh binding, so the first arm
                // matched every tag and answered, silently, wrong. The
                // module's own vocabulary stays in the union behind it: a tag
                // the machine minted with no row still resolves where the
                // matching module declares it.
                if name.starts_with(char::is_lowercase)
                    && let Value::Error(e) = value
                    && (e.row.iter().any(|tag| tag == name)
                        || self
                            .shared
                            .program
                            .modules
                            .get(&module)
                            .is_some_and(|m| m.row_tags.contains(name)))
                {
                    self.fire(
                        Rule::ErrRows,
                        pattern.span,
                        format_args!("`{name}` names a declared row tag: a row-tag pattern"),
                    );
                    return Ok(e.payload.is_empty() && e.tag == *name);
                }
                self.declare(name, Slot::live(value.clone()));
                Ok(true)
            }
            PatKind::Literal(expr) => {
                let literal = self.eval(expr)?;
                // `[type.byte]`: a `byte` adopts no numeric literal "in every
                // position, a `match` arm included: a `byte` scrutinee binds
                // or wildcards, and a literal arm is spelled over `b as int`".
                // The counterparty answers E0401 at the arm; this machine has
                // no static code for it, so the honest answer is the by-name
                // refusal, and it must not be silence — a literal that simply
                // FAILS to match a byte does not merely run a rejected
                // program, it runs it down the wrong arm and prints a wrong
                // answer, which is the worst shape a permissive divergence
                // takes. The same rule the other way: a byte literal cannot
                // exist, so only the scrutinee side needs the guard.
                if matches!(value, Value::Byte(_)) && matches!(literal, Value::Int(..)) {
                    return unsupported(format!(
                        "a `byte` scrutinee takes no literal arm ([type.byte]) — `{literal}` \
                         here is an `int`, and a `byte` adopts no numeric literal in any \
                         position; match over `b as int`, or bind the byte and compare"
                    ));
                }
                if let (Value::Int(a, _), Value::Int(_, ty)) = (&literal, value) {
                    self.literal_pattern_fits(*a, *ty, expr.span)?;
                }
                Ok(match (&literal, value) {
                    (Value::Int(a, _), Value::Int(b, _)) => a == b,
                    _ => literal == *value,
                })
            }
            // `[gram.pat.range]` (s147/#287): "a range arm lowers to two
            // comparisons on the scrutinee ... `char` by scalar". Both
            // endpoints are literals of one type by the grammar, so the only
            // question left at this rung is whether the scrutinee is a value
            // those comparisons are defined over.
            //
            // Everything else is a STATIC refusal on the counterparty — mixed
            // endpoints are E0401, a `str`/float/`bool` endpoint is E0808, a
            // `byte` scrutinee takes no literal arm at all (`[type.byte]`) —
            // and this machine owns none of those codes. The sema boundary's
            // rule applies exactly as it does one arm up, for the same
            // reason: a range that merely FAILS to match runs the program
            // down the wrong arm and prints a wrong answer, which is the
            // worst shape a permissive divergence takes. So: decline by name.
            PatKind::Range { lo, hi, inclusive } => {
                let low = self.eval(lo)?;
                let high = self.eval(hi)?;
                match (&low, &high, value) {
                    (Value::Int(a, _), Value::Int(b, _), Value::Int(n, ty)) => {
                        // Each end is a literal pattern of the scrutinee's type
                        // (`[gram.pat.lit]`), the exclusive end included.
                        self.literal_pattern_fits(*a, *ty, lo.span)?;
                        self.literal_pattern_fits(*b, *ty, hi.span)?;
                        Ok(n >= a && if *inclusive { n <= b } else { n < b })
                    }
                    (Value::Char(a), Value::Char(b), Value::Char(c)) => {
                        Ok(c >= a && if *inclusive { c <= b } else { c < b })
                    }
                    _ => unsupported(format!(
                        "a range arm is two comparisons over one ordered type \
                         ([gram.pat.range]): the endpoints are `{low}` and `{high}` and the \
                         scrutinee is `{value}`. Integer and `char` ranges are the whole of \
                         the clause — a mixed pair is E0401, a `str`, float or `bool` \
                         endpoint is E0808, and a `byte` adopts no literal in any position \
                         ([type.byte]); match over `b as int`"
                    )),
                }
            }
            // `[gram.pat.nullary]` (wolf-lang#358, wolf-interp#107): a bare dotted path
            // matches a constructor that carries nothing — `Color.Green` for
            // a payload-less enum variant, `io.Eof` for a payload-less row
            // tag — by the payload form's own resolution rule, with no fields.
            //
            // "Arity is the checker's question and it asks it either way — a
            // variant that carries values, written bare, is E0808." This
            // machine owns no E0808, and the silent answer (the arm simply
            // does not apply) would run the program down a later arm and
            // print a wrong answer. So a bare path that NAMES the value's
            // constructor while the value carries a payload declines by name,
            // at the arm, citing the code the checker would have spelled.
            PatKind::Path(path) => {
                let spelled = path
                    .segments
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect::<Vec<_>>()
                    .join(".");
                let Value::Error(err) = value else {
                    return Ok(false);
                };
                if !self.constructor_path_matches(path, err) {
                    return Ok(false);
                }
                if !err.payload.is_empty() {
                    return unsupported(format!(
                        "`{spelled}` is written bare, but the `{}` it matches carries {} \
                         value(s): a bare path matches a constructor that carries nothing \
                         ([gram.pat.nullary]) and the checker refuses this arm with E0808 \
                         — spell the payload, like `{spelled}({})`",
                        err.tag,
                        err.payload.len(),
                        vec!["_"; err.payload.len()].join(", ")
                    ));
                }
                self.fire(
                    Rule::Flow,
                    pattern.span,
                    format_args!("`{spelled}` is a bare path: a payload-less constructor pattern"),
                );
                Ok(true)
            }
            PatKind::Variant { path, fields } => {
                let Value::Error(err) = value else {
                    return Ok(false);
                };
                let matched = self.constructor_path_matches(path, err);
                if !matched || err.payload.len() != fields.len() {
                    return Ok(false);
                }
                let payload = err.payload.clone();
                for (sub, item) in fields.iter().zip(payload) {
                    if !self.match_pattern(sub, &item)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            PatKind::Tuple(items) => {
                let Value::Tuple(slots) = value else {
                    return Ok(false);
                };
                if slots.len() != items.len() {
                    return Ok(false);
                }
                let values: Vec<Value> = slots.iter().map(|s| s.value.clone()).collect();
                for (sub, item) in items.iter().zip(values) {
                    if !self.match_pattern(sub, &item)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            PatKind::Struct { path, fields, rest } => {
                // wolf-lang#194 (#179) retired the c06 deferral on the counterparty's
                // side, so this machine's symmetric deferral dies with it
                // (lupin 0.1.20). An arm's struct pattern is a CONJUNCTION of field
                // tests over the value's own shape, exactly as the tuple arm
                // above is a conjunction of element tests: the field set is
                // checked by `[gram.pat.struct]`'s rules (the binder path's
                // `check_struct_pattern`, so an unknown/duplicate/empty/
                // missing field declines by the counterparty's code name in
                // arm position too), then each named field's sub-pattern is
                // matched against that field's value and a shorthand field
                // binds under its own name.
                //
                // Shape is the type checker's, so a non-struct or wrong-struct
                // value is simply an arm that does not apply (`Ok(false)`) —
                // the tuple arm's precedent, and the honest answer for a
                // pattern that can only meet its own type.
                let Value::Struct {
                    name,
                    fields: slots,
                    ..
                } = value
                else {
                    return Ok(false);
                };
                let want = path
                    .segments
                    .last()
                    .map(|s| s.name.as_str())
                    .unwrap_or_default();
                let name = crate::twins::shown(name);
                if want != name.rsplit('.').next().unwrap_or(name) {
                    return Ok(false);
                }
                let field_names: Vec<String> = slots.iter().map(|(f, _)| f.clone()).collect();
                let values: Vec<Value> = slots.iter().map(|(_, s)| s.value.clone()).collect();
                check_struct_pattern(path, fields, *rest, name, &field_names)?;
                for field in fields {
                    let index = field_names
                        .iter()
                        .position(|f| *f == field.name.name)
                        .expect("the field set was checked");
                    match &field.pattern {
                        Some(sub) => {
                            if !self.match_pattern(sub, &values[index])? {
                                return Ok(false);
                            }
                        }
                        None => self.declare(&field.name.name, Slot::live(values[index].clone())),
                    }
                }
                Ok(true)
            }
            PatKind::At { name, pattern } => {
                if self.match_pattern(pattern, value)? {
                    self.declare(&name.name, Slot::live(value.clone()));
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            PatKind::Or(alternatives) => {
                for alternative in alternatives {
                    if self.match_pattern(alternative, value)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    // -- calls, members, indexing -----------------------------------------

    /// Evaluates `expr` in a position that CONSUMES a byte view on the spot
    /// (`[mem.str.view]`, wolf-lang#232): a `for` head, an index base, a
    /// member base. When `expr` is syntactically `<receiver>.bytes()` the view
    /// is the receiver's own storage and charges nothing; everything else
    /// evaluates exactly as it did.
    ///
    /// The clause's own list is the reason the parent decides: `for b in
    /// s.bytes()` compiles to `ptr.off` + `load.i8` on the native tier and
    /// reads the string here, while `let bs = s.bytes()` materializes on both.
    /// Modelling the walk as the materializing fallback charged a full buffer
    /// for a payload the program never took — 16× on a 64 KiB `str` — which is
    /// why a `region r(cap: n)` derived on one tier mis-fired by an order of
    /// magnitude on the other, on the exact idiom `std.bytes` teaches.
    /// Evaluates the BASE of a projection (wolf-interp#143): a place-shaped
    /// base is read without the whole-read check, since what the projection
    /// picks out answers for itself; anything else evaluates as
    /// [`eval_consumed`](Machine::eval_consumed) does. One evaluation step per
    /// node, exactly as `eval` charges it.
    fn eval_projected(&mut self, expr: &Expr) -> EResult<Value> {
        match &*expr.kind {
            ExprKind::Path(_) => {
                self.step()?;
                self.eval_path_expr(expr, ReadAs::Projected)
            }
            // A parenthesized base keeps `eval`'s reading of what it wraps:
            // only a place-shaped one is a projection base, so `(s.bytes())`
            // stays an ordinary (materialized) value, as it always was.
            ExprKind::Group(inner) => {
                self.step()?;
                match &*inner.kind {
                    ExprKind::Path(_)
                    | ExprKind::Group(_)
                    | ExprKind::BracketApply { .. }
                    | ExprKind::Member { .. } => self.eval_projected(inner),
                    _ => self.eval(inner),
                }
            }
            ExprKind::BracketApply { base, args, origin } => {
                self.step()?;
                self.eval_bracket(base, args, *origin, expr.span, ReadAs::Projected)
            }
            ExprKind::Member { base, member } => {
                self.step()?;
                if let Some((root, path)) = self.raw_field_shape(expr) {
                    return self.raw_field_read(root, &path, None, expr.span);
                }
                self.eval_member(base, member, expr.span, ReadAs::Projected)
            }
            _ => self.eval_consumed(expr),
        }
    }

    fn eval_consumed(&mut self, expr: &Expr) -> EResult<Value> {
        if !is_byte_view_call(expr) {
            return self.eval(expr);
        }
        self.consumed_views.push(expr.span);
        let out = self.eval(expr);
        self.consumed_views.pop();
        out
    }

    /// Is the `.bytes()` call at `span` being consumed on the spot?
    pub(crate) fn is_consumed_view(&self, span: Span) -> bool {
        self.consumed_views.contains(&span)
    }

    /// Whether the running frame's module declares an item named `name`.
    fn module_declares(&self, name: &str) -> bool {
        let module = self
            .frames
            .last()
            .map(|f| f.module.clone())
            .unwrap_or_default();
        self.shared
            .program
            .modules
            .get(&module)
            .is_some_and(|m| m.items.contains_key(name))
    }

    fn eval_call(&mut self, callee: &Expr, args: &[Arg], span: Span) -> EResult<Value> {
        // A checked cursor is never materialized, advanced or ended here.
        // Refuse before interpreting a generic type argument as a value.
        if let Some(name) = crate::variadic::builtin_name(callee)
            && !self.local_exists(name)
            && !self.module_declares(name)
            && !self
                .shared
                .program
                .modules
                .get(&self.current_module())
                .is_some_and(|module| module.uses.iter().any(|bound| bound == name))
        {
            return unsupported(crate::variadic::builtin_refusal(name));
        }
        // A method call is a call whose callee projects a member out of a
        // *value*. `[gram.item.use]`'s `path` production swallows the dots, so
        // `xs.push` and `geometry.area` arrive in the same shape and are told
        // apart by whether the head names a local or a module.
        if let Some((receiver, method, mode)) = self.method_split(callee)? {
            let receiver_span = match &*callee.kind {
                ExprKind::Member { base, .. } => base.span,
                _ => callee.span,
            };
            return self.eval_method(&receiver, &method, mode, args, receiver_span, span);
        }

        // `assert` is an **intrinsic**, one name in both tiers, and is never
        // shadowed by a library function (`[conf.trap.assert]`; wolf-std
        // F-0009 observed a module-level `assert` severing callers from the
        // trap). The two-argument form's `msg` is evaluated **only** on the
        // failing path — which is why the intrinsic is handled here, before
        // the argument row is evaluated.
        if let ExprKind::Path(path) = &*callee.kind
            && path.is_single()
            && path.segments[0].name == "assert"
            && !self.local_exists("assert")
        {
            return self.eval_assert(args, span);
        }

        // `fence(o)` (`[conc.mm.fence]`; #201, wolf-interp#194): a prelude
        // name, so a local or a module fn of the name shadows it; its operand
        // is a mark, read before any argument would be evaluated.
        if let ExprKind::Path(path) = &*callee.kind
            && path.is_single()
            && path.segments[0].name == "fence"
            && !self.local_exists("fence")
            && !self.module_declares("fence")
        {
            return self.fence(args, span);
        }

        // `size_of`, `align_of`, `offset_of` (`[abi.layout.query]`; #199,
        // wolf-interp#188): comptime folds from the clause's layout, read
        // before the arguments are — the arguments are a type and a field
        // NAME, not values. A local of the same name shadows the query.
        if let ExprKind::Path(path) = &*callee.kind
            && path.is_single()
            && !self.local_exists(&path.segments[0].name)
        {
            let module = self
                .frames
                .last()
                .map(|f| f.module.clone())
                .unwrap_or_default();
            let program = std::sync::Arc::clone(&self.shared.program);
            if let Some(module) = program.modules.get(&module)
                && let Some((query, args)) = crate::layout::as_query(module, callee, args)
            {
                return match crate::layout::query(module, query, args, span) {
                    Ok(n) => Ok(Value::Int(i128::from(n), IntTy::INT)),
                    Err(reason) => unsupported(reason),
                };
            }
        }

        // `Speak.speak(d)` — the trait-qualified call reaches the trait's
        // method for the first argument's type, even where an inherent
        // method shadows it (`[ty.trait.qualified-call]`, the resolution
        // order's explicit escape).
        if let ExprKind::Path(path) = &*callee.kind
            && (path.segments.len() == 2 || path.segments.len() == 3)
            && !self.local_exists(&path.segments[0].name)
            && self.global_key(&path.segments[0].name).is_none()
        {
            let module = self
                .frames
                .last()
                .map(|f| f.module.clone())
                .unwrap_or_default();
            let head = path.segments[0].name.clone();
            // The head may be the trait's own definition, or a `use`-bound
            // name for a trait in another module (`use media.Show` then
            // `Show.show(v)` — wolf-interp#32's adapter case). A use decl
            // binds a path, not a Def, so the import is followed here: the
            // recorded segments' tail looked up in their module, visibility
            // honoured.
            //
            // Three segments — `tiny.Eq.eq(a, b)` after `use std.tiny` — is
            // the trait reached THROUGH its module (wolf-interp#96): the
            // head names an imported module, the middle a `pub` trait in
            // it, the tail the method. That shape used to fall to the path
            // evaluator, which answered "`Eq` is a trait; … no dynamic
            // semantics here" at resolve while the byte-identical trait
            // declared in the entry file dispatched — one trait, two
            // verdicts, decided by which FILE declared it. Dispatch is by
            // the trait's name either way; only the road to the name
            // differs.
            let (head, method, is_trait) = if path.segments.len() == 3 {
                let trait_name = path.segments[1].name.clone();
                let via_module = self.shared.program.modules.contains_key(&head)
                    && matches!(
                        self.shared.program.lookup(&head, &trait_name, true),
                        Some(Def::Opaque("trait"))
                    );
                let named = self.shared.program.nominal(&head, &trait_name);
                (named, path.segments[2].name.clone(), via_module)
            } else {
                let is_trait = matches!(
                    self.shared.program.lookup(&module, &head, false),
                    Some(Def::Opaque("trait"))
                ) || self
                    .shared
                    .program
                    .modules
                    .get(&module)
                    .into_iter()
                    .flat_map(|m| m.use_paths.iter())
                    .filter(|(bound, _)| *bound == head)
                    .any(|(_, segments)| {
                        let (Some(name), init) = (segments.last(), &segments[..segments.len() - 1])
                        else {
                            return false;
                        };
                        let target = init.join(".");
                        matches!(
                            self.shared.program.lookup(&target, name, true),
                            Some(Def::Opaque("trait"))
                        )
                    });
                let named = self.nominal_here(std::iter::once(&head));
                (named, path.segments[1].name.clone(), is_trait)
            };
            if is_trait {
                let evaluated = self.eval_args(args)?;
                let shown = crate::twins::shown(&head);
                let Some(first) = evaluated.values.first() else {
                    return unsupported(format!(
                        "`{shown}.{method}` is a trait-qualified call; the receiver is the \
                         first argument, and there is none"
                    ));
                };
                let dispatched = match self.trait_method_of(&head, &method, first) {
                    Some((impl_module, decl)) => {
                        self.pending_retags = Vec::new();
                        self.call_fn(&decl, &impl_module, evaluated.values.clone(), span)
                    }
                    None => unsupported(format!(
                        "`{shown}.{method}` does not resolve to an `impl {shown} for …` \
                         method of {}",
                        first.kind()
                    )),
                };
                let (finals, moved) = match &dispatched {
                    Ok(applied) => (applied.params.clone(), applied.moved.clone()),
                    Err(_) => (evaluated.values, Vec::new()),
                };
                self.finish_args(
                    &evaluated.writebacks,
                    &finals,
                    &moved,
                    evaluated.held,
                    &evaluated.protectors,
                    span,
                );
                return dispatched.map(|applied| applied.value);
            }
        }

        let target = match &*callee.kind {
            // The one place a name that is never a value stands for its
            // function ([`builtin::never_a_value`]).
            ExprKind::Path(path)
                if path.is_single() && builtin::never_a_value(&path.segments[0].name) =>
            {
                self.step()?;
                self.eval_path_expr(callee, ReadAs::Whole)?
            }
            _ => self.eval(callee)?,
        };
        // The X1 mode law's dynamic residue (issue #15): a direct call whose
        // spelling disagrees with the signature was already rejected at
        // resolve (sema's E1007 half), so a disagreement surviving to here
        // came through a function *value* the static tier could not see.
        // `[conf.trap.map]` gives E1007 no runtime meaning — no trap kind
        // exists for it — and running would compute a wrong answer (an
        // unspelled `mut` argument passes by value and the writeback never
        // happens), so the honest verdict is a refusal.
        //
        // The same declaration, where it is in sight, carries the parameter
        // rows the declared-row argument position resolves against, and the types a
        // literal term written as an argument adopts (`params` below).
        let mut params: Option<Vec<ParamSite>> = None;
        if let Value::Fn(qualified) = &target
            && let (module, name) = split_qualified(qualified)
            && let Some(Def::Fn(decl)) = self.shared.program.lookup(&module, &name, false)
        {
            for (param, arg) in decl.params.iter().zip(args) {
                if param.mode != arg.mode {
                    let param_name = match &param.kind {
                        ParamKind::Named { name, .. } => name.name.as_str(),
                        ParamKind::SelfParam { .. } => "self",
                    };
                    return unsupported(format!(
                        "`{name}` declares `{param_name}` with a call-site mode this call does \
                         not spell (X1); the disagreement is E1007's static rule, \
                         `[conf.trap.map]` gives it no dynamic meaning, and running it would \
                         produce a wrong answer — a call through a function value is refused, \
                         not guessed"
                    ));
                }
            }
            params = Some(decl.params.iter().map(ParamSite::of).collect());
        }
        // wolf-interp#169: a moded nested fn carries its declaration, so the
        // same residue holds for it — a direct call that disagreed was
        // refused at resolve, and one through a value is refused here.
        if let Value::Closure(closure) = &target
            && let Some(decl) = closure.decl.as_deref()
        {
            for (param, arg) in decl.params.iter().zip(args) {
                if param.mode != arg.mode {
                    let name = &decl.name.name;
                    return unsupported(format!(
                        "nested fn `{name}` declares a call-site mode this call does not spell \
                         (X1); the disagreement is E1007's static rule, and through a value it \
                         is refused, not guessed"
                    ));
                }
            }
            params = Some(decl.params.iter().map(ParamSite::of).collect());
        }
        // `[type.float.bits]` and `[type.wrap.wide]` declare their parameters
        // in the clause, not in a program, so a literal term's context is
        // stated here.
        if let Value::Builtin(name) = &target
            && let Some((count, context)) = match *name {
                "f64_bits" => Some((1, ArgContext::Float)),
                "f64_from_bits" => Some((1, ArgContext::Int(builtin::F64_BITS_TY))),
                builtin::MUL_WIDE => Some((2, ArgContext::Operand(builtin::MUL_WIDE_TY))),
                _ => None,
            }
        {
            let site = || ParamSite {
                row: Vec::new(),
                context,
            };
            params = Some((0..count).map(|_| site()).collect());
        }
        let evaluated = self.eval_args_for(args, Callee::of(&target), params.as_deref())?;
        // Handed to `call_fn` across `apply`, which performs no evaluation of
        // its own between here and the callee's parameter binding.
        self.pending_retags = vec![None; evaluated.values.len()];
        for (index, retag) in &evaluated.retags {
            if retag.bind && *index < self.pending_retags.len() {
                self.pending_retags[*index] = Some(*retag);
            }
        }
        let result = self.apply(target, evaluated.values.clone(), span);
        let (finals, moved) = match &result {
            Ok(applied) => (applied.params.clone(), applied.moved.clone()),
            Err(_) => (evaluated.values, Vec::new()),
        };
        self.finish_args(
            &evaluated.writebacks,
            &finals,
            &moved,
            evaluated.held,
            &evaluated.protectors,
            span,
        );
        result.map(|applied| match applied.value {
            // Issue #21: `List[i32]()` — the constructor's bracket type
            // argument is the element's checking context. `eval_bracket`
            // erases type arguments from values, so the annotation is read
            // off the callee's own syntax here and stamped onto the fresh
            // container.
            Value::List(items, None, home) => Value::List(items, list_elem_of(callee), home),
            value => value,
        })
    }

    /// `assert(cond)` / `assert(cond, msg)` — the intrinsic's own arities
    /// (`[conf.trap.assert]`). Silent and effect-free when the condition
    /// holds; on the failing path `msg` is evaluated, rendered as one line to
    /// stdout, and the `assert` trap fires at the call's own span.
    fn eval_assert(&mut self, args: &[Arg], span: Span) -> EResult<Value> {
        let (cond, msg) = match args {
            [cond] => (cond, None),
            [cond, msg] => (cond, Some(msg)),
            _ => {
                return unsupported(format!(
                    "`assert` is the intrinsic's own arity: a condition and an optional \
                     message, not {} argument(s)",
                    args.len()
                ));
            }
        };
        let value = self.eval(&cond.expr)?;
        let Some(holds) = value.as_bool() else {
            return unsupported(format!(
                "`assert` takes a bool condition, got {}",
                value.kind()
            ));
        };
        if holds {
            // Silent and effect-free — the message is *not* a second
            // condition and is never evaluated on the passing path
            // (the counterparty's #19 shape).
            self.fire(Rule::Assert, span, "assert holds; the message stays cold");
            return Ok(Value::Unit);
        }
        let mut program_message = None;
        if let Some(msg) = msg {
            let rendered = self.eval(&msg.expr)?;
            self.out(&format!("{rendered}\n"));
            program_message = Some(rendered.to_string());
        }
        self.fault(
            TrapKind::Assert,
            Rule::Assert,
            span,
            "assertion failed".to_owned(),
        )
        .map_err(|signal| with_program_message(signal, program_message))
    }

    /// Splits a callee into `(receiver, method, receiver mode)` when it is a
    /// method call. The mode is the X1 receiver spelling — `(mut c).bump()`,
    /// `(take conn).close()` — and `None` is the bare (`read self`) form.
    ///
    /// Finding the receiver's place evaluates its operands (`rows[idx()?]`
    /// runs `idx`). Only "not a place" sends the receiver down the value
    /// route, which evaluates it; any other signal — `?`'s return, a
    /// `return`, `break` or `continue` in an index, a trap — leaves from
    /// here, once (wolf-interp#162: it was swallowed and the operand ran
    /// again).
    fn method_split(
        &mut self,
        callee: &Expr,
    ) -> EResult<Option<(Receiver, String, Option<ParamMode>)>> {
        match &*callee.kind {
            ExprKind::Member {
                base,
                member: Member::Named(name),
            } if !self.is_module_expr(base) => {
                let (base, mode) = match &*base.kind {
                    ExprKind::ModedReceiver { mode, place } => (place, Some(*mode)),
                    _ => (base, None),
                };
                let receiver = match self.place_of(base) {
                    Ok(path) => Receiver::Place(path),
                    Err(Signal::Unsupported(_)) => Receiver::Expr(base.clone()),
                    Err(other) => return Err(other),
                };
                Ok(Some((receiver, name.name.clone(), mode)))
            }
            ExprKind::Path(path) if path.segments.len() >= 2 => {
                let head = &path.segments[0].name;
                if !self.local_exists(head) && self.global_key(head).is_none() {
                    return Ok(self.variant_path_receiver(callee, path));
                }
                let Ok(mut place) = self.place_of(callee) else {
                    return Ok(None);
                };
                let Some(Proj::Field(method)) = place.projections.pop() else {
                    return Ok(None);
                };
                Ok(Some((Receiver::Place(place), method, None)))
            }
            _ => Ok(None),
        }
    }

    /// `Line.Void.cents()` (wolf-interp#325, `[gram.expr.variant]`): a
    /// payload-less enum variant written as a path is a VALUE of its enum,
    /// and `.cents()` on it is an ordinary method call, as it is on a
    /// binding of the same value or on `Line.Item(3)`. The grammar's `path`
    /// production swallows the dots, so the call arrives as the one path
    /// `Line.Void.cents`, whose evaluation read only its first two segments
    /// and answered `Line.Void` itself (lupin 0.1.62). The receiver is the
    /// `Enum.Variant` prefix when the enum in scope declares the variant;
    /// any other shape keeps the routes it always took.
    fn variant_path_receiver(
        &self,
        callee: &Expr,
        path: &crate::ast::Path,
    ) -> Option<(Receiver, String, Option<ParamMode>)> {
        let [owner, variant, method] = path.segments.as_slice() else {
            return None;
        };
        if self.shared.program.modules.contains_key(&owner.name)
            || !variant.name.starts_with(char::is_uppercase)
            || !self.declares_variant(Some(&owner.name), &variant.name)
        {
            return None;
        }
        let span = Span::new(owner.span.start, variant.span.end);
        let receiver = Expr {
            kind: Box::new(ExprKind::Path(crate::ast::Path {
                segments: vec![owner.clone(), variant.clone()],
                span,
            })),
            span,
            anchor: callee.anchor,
        };
        Some((Receiver::Expr(receiver), method.name.clone(), None))
    }

    fn is_module_expr(&self, expr: &Expr) -> bool {
        match &*expr.kind {
            ExprKind::Path(path) if path.is_single() => {
                let name = &path.segments[0].name;
                !self.local_exists(name) && self.shared.program.modules.contains_key(name)
            }
            _ => false,
        }
    }

    fn apply(&mut self, target: Value, args: Vec<Value>, span: Span) -> EResult<Applied> {
        let unchanged = args.clone();
        let plain = move |value: Value| Applied {
            value,
            params: unchanged,
            moved: Vec::new(),
        };
        match target {
            Value::Fn(qualified) => {
                let (module, name) = split_qualified(&qualified);
                let program = Arc::clone(&self.shared.program);
                match program.lookup(&module, &name, false) {
                    Some(Def::Fn(decl)) => self.call_fn(decl, &module, args, span),
                    Some(Def::Struct(_)) => {
                        // A tuple-shaped constructor call. The corpus builds
                        // structs with literals, so this is only reached by a
                        // program the type checker would have caught.
                        unsupported(format!(
                            "`{name}` is a type; build it with a struct literal"
                        ))
                    }
                    _ => unsupported(format!("`{qualified}` is not callable")),
                }
            }
            Value::Closure(closure) => {
                // wolf-interp#169: a moded nested fn is the module fn's call,
                // resolved in the module of the frame that calls it — a
                // nested fn is capture-free, so that is its own.
                if let Some(decl) = closure.decl.as_deref() {
                    let module = self
                        .frames
                        .last()
                        .map(|f| f.module.clone())
                        .unwrap_or_default();
                    return self.call_fn(decl, &module, args, span);
                }
                if closure.params.len() != args.len() {
                    return unsupported(format!(
                        "a closure of {} parameter(s) was called with {}",
                        closure.params.len(),
                        args.len()
                    ));
                }
                // wolf-interp#36: the env borrows its captured places (wolf-lang `de9b737`,
                // `[abi.native.closure]`). This call is the moment "the
                // closure is still needed" becomes a fact rather than a
                // liveness guess, so the loan is checked here: a captured
                // place written since the capture means the compiler's NLL
                // engine refuses the WRITE as E1002, and running on would
                // read this machine's stale copy — the one observable
                // difference between copy and borrow. Refuse it, naming both
                // sites. A closure on a foreign task is exempt: task
                // captures are copies by the capture law, not loans.
                for loan in &closure.loans {
                    if loan.task != self.task {
                        continue;
                    }
                    let key = (loan.serial, loan.name.clone());
                    let Some((current, written_at)) = self.capture_gens.get(&key).copied() else {
                        continue;
                    };
                    if current != loan.generation {
                        let name = &loan.name;
                        return self.trap(
                            TrapKind::Exclusivity,
                            Rule::BorrowExtent,
                            span,
                            format!(
                                "this closure captured `{name}` and is still needed, but \
                                 `{name}` was written after the capture: the closure env \
                                 borrows its places, so the write ends the loan — the \
                                 compiler refuses it as E1002, and running on would read a \
                                 stale copy"
                            ),
                            Some((
                                written_at,
                                format!("`{name}` written here, after the closure captured it"),
                            )),
                        );
                    }
                }
                let serial = self.mint_frame_serial();
                self.frames.push(Frame {
                    module: self
                        .frames
                        .last()
                        .map(|f| f.module.clone())
                        .unwrap_or_default(),
                    serial,
                    scopes: vec![Scope::default()],
                    // A closure body raising a bare tag reads the enclosing
                    // function's declared row — the closure has no row of
                    // its own to declare.
                    row: self
                        .frames
                        .last()
                        .map(|f| f.row.clone())
                        .unwrap_or_default(),
                    // Closure parameters carry no declared modes; the read-mode write barrier's
                    // barrier watches `fn` parameters only.
                    read_params: Vec::new(),
                    mut_params: Vec::new(),
                    name: if self.shared.place_trace.is_some() {
                        "<closure>".to_owned()
                    } else {
                        String::new()
                    },
                    body: None,
                    ret_int: None,
                });
                for (name, value) in &closure.captures {
                    self.declare(name, Slot::live(value.clone()));
                }
                for (name, value) in closure.params.iter().zip(args) {
                    self.declare(name, Slot::live(value));
                }
                // `[mem.tier0.excl.4]`: a capture this closure was lent into a
                // call with is that call's claimed place — held `mut` for the
                // body, so the first access to it traps (`mark_closure_lend`).
                let frame = self.frame();
                for (name, claim) in &closure.claimed {
                    self.access.push(Held {
                        path: Path::local(frame, name.clone()),
                        access: Access::Exclusive,
                        span: *claim,
                        why: HeldWhy::Call,
                    });
                }
                let result = self.eval(&closure.body);
                let frame = self.frame();
                self.access.release_frame(frame);
                self.frames.pop();
                let task = self.task;
                self.prov().drop_frame(task, frame);
                match result {
                    Ok(value) | Err(Signal::Return(value)) => Ok(plain(value)),
                    Err(other) => Err(other),
                }
            }
            Value::Error(tag) if tag.payload.is_empty() => {
                // `BadDigit(payload)` — a structural row entry applied to its
                // payload (`[err.rows]`) — or `W.Num(3)`, an enum variant
                // applied to its. Applying a payload never changes WHICH of
                // the two the callee was, so the flag rides through:
                // wolf-interp#16's reproducer is the payload-carrying shape,
                // and dropping it here would re-open the bug one call deeper.
                self.fire(
                    Rule::ErrRows,
                    span,
                    format_args!(
                        "{} `{}` with payload",
                        if tag.enum_variant {
                            "enum variant"
                        } else {
                            "error"
                        },
                        tag.tag
                    ),
                );
                Ok(plain(Value::Error(Box::new(ErrorValue {
                    tag: tag.tag,
                    payload: args,
                    enum_variant: tag.enum_variant,
                    enum_module: tag.enum_module,
                    // The declared row survives the payload for the same
                    // reason the flag does: applying a payload says nothing
                    // about which row the tag was reached through.
                    row: tag.row,
                }))))
            }
            Value::Builtin(name) => self.call_builtin(name, args, span).map(plain),
            other => unsupported(format!("{} is not callable", other.kind())),
        }
    }

    /// Whether this receiver can be lent to this call rather than copied into
    /// it — see [`Lend`].
    ///
    /// `List`, `Map` and `str` qualify; everything else keeps the copy.
    /// `str.get(a..b)` is excluded because it reads its range off the *syntax*
    /// before ordinary argument evaluation, and so wants the value in hand
    /// before the point a lend hands it over.
    ///
    /// `List.copy_within` is excluded because the lend's mutation witness,
    /// [`builtin::container_write_stamp`], is the list's length and capacity,
    /// and a range copy changes neither (`[mem.list.copy-within]`). Lent, a
    /// copy that changed an element would be put back as unmodified: no write,
    /// so none of the write's checks and records. The copy path compares the
    /// whole value, so its change is written back as every other write is
    /// (#435).
    fn lendable(&mut self, path: &Path, method: &str, args: &[Arg]) -> Option<Lend> {
        if method == "get"
            && let [arg] = args
            && matches!(&*arg.expr.kind, ExprKind::Range { .. })
        {
            return None;
        }
        if method == "copy_within" {
            return None;
        }
        let (slot, _) = self.look(path)?;
        match &slot.value {
            // Only a step-(1) builtin lends: a home-module call runs std code,
            // which keeps the copy for the reason an impl method does.
            value @ (Value::List(..) | Value::Map(..) | Value::Str(_))
                if builtin::is_builtin_method(value, method) =>
            {
                Some(Lend {
                    mutating: builtin::mutates_receiver(value, method),
                })
            }
            _ => None,
        }
    }

    /// Does `method` on the value at `path` declare a `mut` receiver — the
    /// demand a bare call site fails (#37)?
    ///
    /// `Some(declaration_span)` when it does: the span is the `mut self`
    /// parameter's for a user impl method, `None`-inside for the builtin
    /// arms, whose declaration is the counterparty's prelude, not a span in
    /// this program. Outer `None` when the receiver's method wants no `mut`
    /// (or the place does not resolve/is not live — the ordinary read path
    /// reports those its own way).
    fn mut_receiver_demand(&mut self, path: &Path, method: &str) -> Option<Option<Span>> {
        let type_name = {
            let (slot, _) = self.look(path)?;
            if !slot.is_live() {
                return None;
            }
            match &slot.value {
                value @ (Value::List(..) | Value::Map(..) | Value::Str(_)) => {
                    if builtin::is_builtin_method(value, method) {
                        return builtin::mutates_receiver(value, method).then_some(None);
                    }
                    Err(builtin::home_of(value)?.0)
                }
                Value::Struct { name, .. } => Ok(name.clone()),
                _ => return None,
            }
        };
        // `[type.method.resolve]`: a home candidate whose first parameter is
        // `mut` is called `(mut xs).sort_by(less)`, and the bare spelling is
        // E0804 exactly as it is on a builtin's `mut` receiver.
        let type_name = match type_name {
            Ok(name) => name,
            Err(ctor) => {
                let module = self.shared.program.homes.get(ctor)?;
                let Some(Def::Fn(decl)) = self.shared.program.lookup(module, method, true) else {
                    return None;
                };
                return (decl.params.first()?.mode == Some(ParamMode::Mut)).then_some(None);
            }
        };
        let (_, defs) = self.method_defs_named(&type_name, method, None)?;
        let decl = defs
            .iter()
            .find(|def| def.trait_name.is_none())
            .or_else(|| defs.first())
            .map(|def| &def.decl)?;
        let receiver_param = decl
            .params
            .first()
            .filter(|param| matches!(param.kind, ParamKind::SelfParam { .. }))?;
        (receiver_param.mode == Some(ParamMode::Mut)).then_some(Some(receiver_param.span))
    }

    /// `[type.method.resolve]` step (2), at the depth a tree walk can state
    /// it: `None` for a receiver with no home module or a name step (1)
    /// answers; `Some` the home module's candidate; and a refusal by the
    /// counterparty's code where the clause names one — E0301 with no std root
    /// (`[type.method.root]`), E0403 for no candidate or a first parameter that
    /// does not fit, E0402 for a wrong count against the written arguments,
    /// E0804 for a `mut` receiver the candidate does not take `mut`. Each is
    /// the checker's decision, so each is `unsupported`, never a trap.
    fn home_candidate(
        &self,
        receiver: &Value,
        method: &str,
        argc: usize,
        mode: Option<ParamMode>,
    ) -> EResult<Option<(String, Arc<FnDecl>)>> {
        let Some((ctor, dir)) = builtin::home_of(receiver) else {
            return Ok(None);
        };
        if method == "take" || builtin::is_builtin_method(receiver, method) {
            return Ok(None);
        }
        let program = &self.shared.program;
        let kind = receiver.kind();
        let no_method = || {
            unsupported(format!(
                "`{kind}` has no method `{method}`: no builtin answers it, and `std.{dir}` under \
                 the configured std root has no `pub fn {method}` taking a `{ctor}` first — the \
                 counterparty's E0403 ([type.method.resolve])"
            ))
        };
        let Some(module) = program.homes.get(ctor) else {
            if !program.std_configured {
                return unsupported(format!(
                    "`{kind}.{method}` is no builtin, so it reaches `{ctor}`'s home module \
                     `std.{dir}` ([type.method.resolve] step 2), and no std root is configured: \
                     pass `--std-root DIR`, set `LUPIN_STD`, or put a `std/` beside the `lupin` \
                     binary (the compiler reads `WOLF_STD`, a `std` path dependency in \
                     `wolf.pkg`, or the `std/` its release archive ships beside `wolf`) — the \
                     counterparty's E0301 ([type.method.root])"
                ));
            }
            return no_method();
        };
        let Some(Def::Fn(decl)) = program.lookup(module, method, true) else {
            return no_method();
        };
        let decl = decl.clone();
        let Some(first) = decl.params.first() else {
            return no_method();
        };
        let ParamKind::Named { ty, .. } = &first.kind else {
            return no_method();
        };
        let generics: Vec<&str> = decl.generics.iter().map(|g| g.name.name.as_str()).collect();
        if !first_param_fits(ty, ctor, &generics, receiver) {
            return unsupported(format!(
                "`{kind}` has no method `{method}`: the candidate `std.{dir}.{method}` was found, \
                 and its first parameter does not fit this receiver's element type — the \
                 counterparty's E0403 ([type.method.resolve])"
            ));
        }
        if decl.params.len() != argc + 1 {
            return unsupported(format!(
                "`{kind}.{method}` is `std.{dir}.{method}`, which takes {} argument(s) after the \
                 receiver, and {argc} were written — the counterparty's E0402 \
                 ([type.method.resolve])",
                decl.params.len() - 1
            ));
        }
        if mode == Some(ParamMode::Mut) && first.mode != Some(ParamMode::Mut) {
            return unsupported(format!(
                "`(mut …).{method}` spells a `mut` receiver, and `std.{dir}.{method}` does not take \
                 its first parameter `mut` — the counterparty's E0804 (X1, [type.method.resolve])"
            ));
        }
        Ok(Some((module.clone(), decl)))
    }

    fn eval_method(
        &mut self,
        receiver: &Receiver,
        method: &str,
        mode: Option<ParamMode>,
        args: &[Arg],
        receiver_span: Span,
        span: Span,
    ) -> EResult<Value> {
        // wolf-interp#37 — receiver modes get teeth. X1 is locked surface:
        // mutation is visible where it happens, and the call site spells it.
        // A callee whose receiver mode is `mut` (a user impl's `fn m(mut
        // self)`, or the builtin surface's two receiver-mutating arms,
        // `List.push`/`List.pop`) demands the call-site `(mut …)` marker; the
        // compiler refuses the bare spelling with E0804
        // (`corpus/typecheck/receiver_bare_mut.lu`). This machine performs no
        // static receiver-mode check, so the demand is made here, at call
        // evaluation, with the mode named — E0804's dynamic meaning, kind
        // `exclusivity` (the mode family's row, beside E1013/E1014; see
        // `ledger::dynamic_meaning`).
        if mode != Some(ParamMode::Mut)
            && let Receiver::Place(path) = receiver
            && let Some(declared) = self.mut_receiver_demand(path, method)
        {
            let display = path.to_string();
            return self.trap(
                TrapKind::Exclusivity,
                Rule::ModeMut,
                span,
                format!(
                    "`{method}` takes its receiver `mut`, and X1 binds the mode at the call \
                     site: write `(mut {display}).{method}(…)` — the bare spelling is the \
                     compiler's E0804"
                ),
                declared.map(|at| (at, "the receiver mode is declared here".to_owned())),
            );
        }
        // `len`, `count` and `is_empty` on a `List` or `Map` read only its
        // header (the ruling on wolffe-lang/wolf-lang#474,
        // 2026-09-30; `[mem.model.place.elem]` 1(c)), so beside an element
        // claim the call is the member read `xs.len` already is: its own
        // path, not the container's. Only under a claim the header does not
        // meet — anywhere else the call takes the route below unchanged.
        if let Receiver::Place(path) = receiver
            && self.header_read(path, method, mode, args)
            && let Some(mut value) = self.read_header(path, method, span)?
        {
            return builtin::method(self, &mut value, method, Vec::new(), span);
        }
        // A receiver whose value is a builtin container is **lent** rather than
        // copied: the read is charged here exactly as it always was, but the
        // value stays in its slot until the arguments have been evaluated and
        // then moves — it is never deep-copied (issue #24). Copying it was
        // what made `xs.push(v)` cost the whole list: a copy out, a second
        // copy to compare against, a whole-value comparison and a copy back,
        // four traversals of `xs` for one element appended, so a loop of
        // pushes was quadratic and every `List`-returning std function with
        // it.
        let lend = match receiver {
            Receiver::Place(path) if mode != Some(ParamMode::Take) => {
                self.lendable(path, method, args)
            }
            _ => None,
        };
        let (path, value) = match receiver {
            Receiver::Place(path) if self.slot_at(path).is_some() => {
                if lend.is_some() {
                    self.read_claim(path, span)?;
                    (Some(path.clone()), None)
                } else {
                    let value = self.read_path(path, span)?;
                    (Some(path.clone()), Some(value))
                }
            }
            Receiver::Place(path) => {
                let display = path.to_string();
                return unsupported(format!("`{display}` does not denote a place at run time"));
            }
            Receiver::Expr(expr) => (None, Some(self.eval_projected(expr)?)),
        };
        // #201 (wolf-interp#185, #194): the volatile and atomic methods of a
        // raw receiver. A `*T` is a copy — no retag, no claim, no write-back
        // — and the order operands are marks, not expressions, so the call is
        // run here before the general path would evaluate them.
        if let Some(Value::Raw(ptr)) = &value
            && rawop::is_raw_method(method)
        {
            return self.raw_method(*ptr, method, args, span);
        }
        // Every method but the header reads takes its receiver WHOLE (the
        // maintainer's ruling of 2026-09-30, wolffe-lang/wolf-interp#149):
        // `push`, `get`, `pop`, an impl or home-module method's `self`, in any
        // mode. On a receiver holding a moved part that is a read of the part
        // (`[mem.tier0.move.2]`), so it traps here, at the receiver, before
        // any argument runs — #150's whole-read trap (#143), which kept a
        // receiver a projection base until the ruling.
        if let Some(path) = &path
            && self.parts_moved()
            && !self.header_read(path, method, mode, args)
        {
            let found = self.moved_part_at(path);
            self.moved_part_trap(found, Some(path), span)?;
        }
        // `[mem.str.get]`: the boundary primitive's argument is a RANGE
        // whose endpoints may be open (`s.get(..2)`) or `^n` end-relative —
        // shapes no `Value` carries — so, exactly as `eval_bracket` does for
        // slices, the range is read off the syntax before ordinary argument
        // evaluation would refuse it. `get` never mutates its receiver, so
        // the two-phase retag machinery below has nothing to observe here.
        if method == "get"
            && let Some(Value::Str(s)) = &value
            && let [arg] = args
            && let ExprKind::Range {
                start,
                end,
                inclusive,
            } = &*arg.expr.kind
        {
            let len = Some(s.len() as i128);
            let s = s.clone();
            // `.get` is origin-free in every mode (`[gram.expr.index.origin]`:
            // method arguments never shift), so the endpoint values are used
            // as resolved, whatever origin scope encloses the call.
            let from = match start {
                Some(expr) => Some(self.eval_index_endpoint(expr, len)?.0),
                None => None,
            };
            let to = match end {
                Some(expr) => Some(self.eval_index_endpoint(expr, len)?.0),
                None => None,
            };
            return builtin::str_get(self, &s, from, to, *inclusive, span);
        }
        // The receiver of a method call is a `mut` argument in all but
        // spelling, so it retags first — and the retag happens *before* the
        // arguments are evaluated, which is the whole of the two-phase shape:
        // `xs.push(xs.len)` reads `xs` through the parent while the receiver's
        // fresh tag is still Reserved. Stacked Borrows invalidates the receiver
        // there; a tree does not (`[mem.prov.state]`, "foreign read: Reserved
        // ok"), which is `corpus/memory/prov_two_phase.lu`'s entire point.
        let receiver_tag = match &path {
            Some(path) => {
                let key = self.place_key(path);
                let (alloc, child) = self
                    .prov()
                    .retag_place(&key, RetagKind::Mutable, true, span);
                self.drain_prov();
                Some((key, alloc, child))
            }
            None => None,
        };
        // `[mem.tier0.excl.4]`: "a receiver's `mut` claim was always
        // two-phase" — the receiver is the call's first argument. While the
        // arguments run, a `(mut …)` receiver's place is held exclusive and
        // pending for this call, exactly as a `mut` argument's is: a later
        // argument may read it, but a write, a move, a second claim or a lend
        // into this same call meets it and traps `exclusivity`
        // (wolffe-lang/wolf-lang#487: `(mut xs).push({ xs = [9]; 5 })` lost
        // the push, answered `ub(mem.ub)` by the tree). At call entry the
        // claim is withdrawn: the receiver is the callee's `self` from there,
        // written back when it returns.
        //
        // `[mem.tier0.excl.3]`: an impl method declared `mut self.{x, …}`
        // holds only its view set — "the caller may use `self.z` while the
        // callee holds `self.x`". Its pending claim is one claim per view-set
        // field, and its write-back below stores only those fields, so an
        // argument's write to a field outside the view set stands
        // (wolffe-lang/wolf-lang#494: `(mut p).set_x({ p.z = 9; p.z })` is
        // `10 9`; the whole write-back lost it, `10 3`).
        let view_set = match (&path, &value, mode) {
            (Some(_), Some(value), Some(ParamMode::Mut)) => self.receiver_view_set(value, method),
            _ => Vec::new(),
        };
        let call = self.access.open_call();
        let receiver_claims: Vec<Path> = match (&path, mode) {
            (Some(path), Some(ParamMode::Mut)) if view_set.is_empty() => vec![path.clone()],
            (Some(path), Some(ParamMode::Mut)) => view_set
                .iter()
                .map(|field| path.clone().project(Proj::Field(field.clone())))
                .collect(),
            _ => Vec::new(),
        };
        for claimed in &receiver_claims {
            self.access.push(Held {
                path: claimed.clone(),
                access: Access::Exclusive,
                span: receiver_span,
                why: HeldWhy::Pending(call),
            });
        }
        // wolf-interp#256: an impl method's declared parameter types are its
        // arguments' literal-term contexts, as a free function's are (the
        // `self` parameter is the receiver, so the rest line up with the
        // arguments). Only the numeric context: the declared-row argument
        // position keeps the reach it had here. A lent receiver is a
        // builtin container, whose methods have no declaration.
        let sites: Option<Vec<ParamSite>> = value
            .as_ref()
            .and_then(|value| self.method_of(value, method))
            .map(|(_, decl)| {
                decl.params
                    .iter()
                    .filter(|param| !matches!(param.kind, ParamKind::SelfParam { .. }))
                    .map(|param| ParamSite {
                        row: Vec::new(),
                        context: ParamSite::of(param).context,
                    })
                    .collect()
            });
        let evaluated = self
            .eval_arg_list(args, Callee::Wolf, sites.as_deref(), call)
            .and_then(|mut evaluated| {
                if method == "push"
                    && mode == Some(ParamMode::Mut)
                    && let Some(path) = &path
                {
                    let into = self.copy_destination(path);
                    for (arg, value) in args.iter().zip(&mut evaluated.values) {
                        *value = if is_copy_syntax(&arg.expr) {
                            self.materialize_store(&arg.expr, value.clone(), into)?
                        } else if arg.mode == Some(ParamMode::Take) {
                            value.clone()
                        } else {
                            // A plain push copies its element where the
                            // push runs (wolf-interp#310).
                            self.plain_store_copy(value.clone(), arg.span)?
                        };
                    }
                }
                Ok(evaluated)
            });
        for claimed in &receiver_claims {
            self.access.withdraw(call, claimed);
        }
        // A signal out of the list leaves before the call is entered: the
        // list has abandoned its own claims and protectors, the receiver's
        // claims are withdrawn above, and the receiver's protected child —
        // minted before the arguments, bound to nothing yet — comes off here
        // (wolffe-lang/wolf-interp#163: `(mut xs).push(v(ok)?)` left it, and
        // the next push through `xs` was a foreign write to a protected tag).
        let evaluated = match evaluated {
            Ok(evaluated) => evaluated,
            Err(signal) => {
                if let Some((_, _, child)) = &receiver_tag {
                    self.prov().unprotect(*child, span);
                    self.prov().prune();
                    self.drain_prov();
                    self.fire(
                        Rule::ModeMut,
                        receiver_span,
                        "the receiver's protector withdrawn: the call was never entered",
                    );
                }
                return Err(signal);
            }
        };
        self.access.enter_call(call);
        // Now the receiver's own accesses go through the child.
        let previous = receiver_tag
            .as_ref()
            .map(|(key, alloc, child)| self.prov().rebind_place(key, *alloc, *child));
        // The lend's second half. It happens *here*, after the arguments were
        // evaluated, so `xs.push(xs.len)` still reads the receiver through its
        // parent while the receiver's fresh tag is Reserved — the two-phase
        // window `corpus/memory/prov_two_phase.lu` pins is untouched by any of
        // this.
        //
        // A mutating lend asks first whether the write-back can fault: it
        // faults before it stores, so on that path the receiver must survive
        // the call unchanged, which only the copy can promise. The question is
        // asked now rather than at the read because `eval_args` is what
        // establishes the `mut` arguments' held claims.
        let mut lend = lend;
        if let (Some(kind), Some(path)) = (lend, &path)
            && kind.mutating
            && self.writeback_would_trap(path)
        {
            lend = None;
        }
        let mut receiver_value = match (value, &path) {
            (Some(value), _) => value,
            (None, Some(path)) if lend.is_some() => self.lend_path(path),
            // The lend was cancelled above; take the copy the general path
            // wants. One deep copy, on a path that is about to fault anyway.
            (None, Some(path)) => match self.look(path) {
                Some((slot, _)) => slot.value.clone(),
                None => Value::Unit,
            },
            (None, None) => unreachable!("a lend implies a place"),
        };
        // The lend's O(1) mutation witness, captured before the call.
        let lent_stamp = lend.map(|_| builtin::container_write_stamp(&receiver_value));
        // Kept for the `[mem.region.freeze.4]` comparison below: a method
        // that returns its receiver unmodified performed only reads, and an
        // unmodified write-back must not count as a write. A lend answers the
        // same question from the witness instead — except in a debug build,
        // where it keeps the copy too and checks the two agree.
        #[cfg(debug_assertions)]
        let original_receiver = receiver_value.clone();
        #[cfg(not(debug_assertions))]
        let original_receiver = if lend.is_some() {
            Value::Unit
        } else {
            receiver_value.clone()
        };
        let mut final_args = evaluated.values.clone();
        let mut final_moved: Vec<Option<Span>> = Vec::new();
        // The receiver's own `self` slot, when the impl method left it
        // moved-out (wolf-interp#146's receiver half).
        let mut self_moved: Option<Span> = None;
        // An impl-block method wins over the builtin surface for the types
        // that have one (user structs); the receiver is `self`, and its
        // post-call value is the writeback — call-by-value-result, the same
        // contract as every `mut` parameter.
        let result = match self.method_of(&receiver_value, method) {
            Some((module, decl)) => {
                let mut call_args = Vec::with_capacity(evaluated.values.len() + 1);
                call_args.push(receiver_value.clone());
                call_args.extend(evaluated.values.iter().cloned());
                self.pending_retags = Vec::new();
                self.call_fn(&decl, &module, call_args, span)
                    .map(|applied| {
                        let mut params = applied.params.into_iter();
                        // A match may move a field of read self inside the
                        // callee. The caller keeps the whole receiver
                        // ([mem.tier0.mode.read]); only mut is inout.
                        if let Some(next_self) = params.next()
                            && decl
                                .params
                                .first()
                                .is_some_and(|p| p.mode == Some(ParamMode::Mut))
                        {
                            receiver_value = next_self;
                        }
                        final_args = params.collect();
                        let mut moved = applied.moved.into_iter();
                        self_moved = moved.next().flatten();
                        final_moved = moved.collect();
                        applied.value
                    })
            }
            // `[type.method.resolve]` step (2): a receiver with a home module,
            // and a name no builtin answers, is the free call
            // `home.name(recv, args)` — the receiver the first argument, its
            // post-call value the writeback, exactly as an impl method's.
            None => {
                match self.home_candidate(&receiver_value, method, evaluated.values.len(), mode) {
                    Err(signal) => Err(signal),
                    Ok(Some((module, decl))) => {
                        let mut call_args = Vec::with_capacity(evaluated.values.len() + 1);
                        call_args.push(receiver_value.clone());
                        call_args.extend(evaluated.values.iter().cloned());
                        self.pending_retags = Vec::new();
                        self.call_fn(&decl, &module, call_args, span)
                            .map(|applied| {
                                let mut params = applied.params.into_iter();
                                if let Some(next_self) = params.next() {
                                    receiver_value = next_self;
                                }
                                final_args = params.collect();
                                let mut moved = applied.moved.into_iter();
                                self_moved = moved.next().flatten();
                                final_moved = moved.collect();
                                applied.value
                            })
                    }
                    Ok(None) => builtin::method(
                        self,
                        &mut receiver_value,
                        method,
                        evaluated.values.clone(),
                        span,
                    ),
                }
            }
        };
        self.finish_args(
            &evaluated.writebacks,
            &final_args,
            &final_moved,
            evaluated.held,
            &evaluated.protectors,
            span,
        );
        // A mutating method writes its receiver back — value semantics, so the
        // observable effect is a whole-value store into the receiver's place.
        // It is a *child* write through the retagged tag: Reserved → Active,
        // the activation the two-phase window was waiting for.
        //
        // A `(take c)` receiver is consumed instead (`[mem.tier0.mode.take]` →
        // `[mem.tier0.move.1]`): no writeback, and the place is moved-from
        // afterwards, so a later use traps `use-after-move`.
        //
        // `[mem.region.freeze.4]` (issue #20): a write-back of an UNMODIFIED
        // receiver is not a write. A method that only read its receiver is an
        // ordinary read — legal through frozen data to any depth, per
        // `[mem.region.edge.imm]` — so the store (and its exclusive-access
        // check and freeze guard) happens only when the method actually
        // changed the value. `frozen[0].body.words()` reads; it must not trap.
        //
        // A lent receiver ends its lend here, whatever the call did — a trap
        // on `pop` of an empty `List` returns the list to its slot just as a
        // successful `len` does. What is decided is only whether that return
        // is *also* a write.
        let written = match (&path, &result) {
            (Some(path), Ok(_)) if mode == Some(ParamMode::Take) => {
                self.fire(
                    Rule::ModeTake,
                    span,
                    format_args!("`take {path}` (receiver)"),
                );
                self.move_path_by(path, span, MoveBy::Take).map(|_| ())
            }
            (Some(path), result) if lend.is_some() => {
                let mutated = result.is_ok()
                    && lend.is_some_and(|kind| kind.mutating)
                    && lent_stamp.flatten() != builtin::container_write_stamp(&receiver_value);
                debug_assert_eq!(
                    mutated,
                    result.is_ok() && receiver_value != original_receiver,
                    "`builtin::mutates_receiver`/`container_write_stamp` disagreed with the whole-value \
                     comparison for `{method}`"
                );
                let value = std::mem::replace(&mut receiver_value, Value::Unit);
                if mutated {
                    // `writeback_would_trap` said this store cannot fault
                    // before it lands, so the slot never keeps the
                    // placeholder.
                    self.write_path(path, value, span)
                } else {
                    self.restore_lent(path, value);
                    Ok(())
                }
            }
            // A view-set receiver writes back its view set only: each field
            // the callee changed, and nothing it never held (#494).
            (Some(path), Ok(_)) if !view_set.is_empty() && receiver_value != original_receiver => {
                self.write_view_set(path, &view_set, &receiver_value, &original_receiver, span)
            }
            (Some(path), Ok(_)) if receiver_value != original_receiver => {
                self.write_path(path, receiver_value, span)
            }
            _ => Ok(()),
        };
        // `[mem.tier0.mode.mut]` for `mut self`: a method that moved its
        // receiver out and never stored it back leaves the receiver's place
        // moved-out, exactly as a `mut` argument's writeback does
        // (wolf-interp#146).
        if let (Some(path), Ok(_), Some(at), Ok(())) = (&path, &result, self_moved, &written)
            && mode == Some(ParamMode::Mut)
        {
            if let Some(mut slot) = self.slot_mut(path) {
                slot.state = SlotState::Moved(at);
            }
            self.note_part_moved(path);
            self.trace_move(path, MoveBy::Mut, at);
        }
        if let Some((key, _, child)) = receiver_tag {
            self.prov().unprotect(child, span);
            self.prov()
                .restore_place(&key, previous.expect("set beside receiver_tag"));
            self.prov().prune();
            self.drain_prov();
        }
        written?;
        result
    }

    /// The view set of the impl method `method` resolves to on `value`, when
    /// its receiver is declared `self.{f, …}` (`[mem.tier0.excl.3]`); empty
    /// for a whole `self`, a builtin, or a method that does not resolve.
    fn receiver_view_set(&self, value: &Value, method: &str) -> Vec<String> {
        let Some((_, decl)) = self.method_of(value, method) else {
            return Vec::new();
        };
        match decl.params.first().map(|param| &param.kind) {
            Some(ParamKind::SelfParam { view_set }) => {
                view_set.iter().map(|field| field.name.clone()).collect()
            }
            _ => Vec::new(),
        }
    }

    /// A view-set receiver's write-back (wolffe-lang/wolf-lang#494): each
    /// view-set field whose value the call changed is stored into its own
    /// place, so the rest of the receiver keeps what the caller's arguments
    /// wrote there. A field the value does not carry is skipped (the
    /// checker's concern, not this write's).
    fn write_view_set(
        &mut self,
        path: &Path,
        view_set: &[String],
        after: &Value,
        before: &Value,
        span: Span,
    ) -> EResult<()> {
        fn field<'v>(value: &'v Value, name: &str) -> Option<&'v Value> {
            match value {
                Value::Struct { fields, .. } => fields
                    .iter()
                    .find(|(field, _)| field == name)
                    .map(|(_, slot)| &slot.value),
                _ => None,
            }
        }
        for name in view_set {
            let Some(new) = field(after, name) else {
                continue;
            };
            if field(before, name) == Some(new) {
                continue;
            }
            let place = path.clone().project(Proj::Field(name.clone()));
            self.write_path(&place, new.clone(), span)?;
        }
        Ok(())
    }

    fn eval_member(
        &mut self,
        base: &Expr,
        member: &Member,
        span: Span,
        how: ReadAs,
    ) -> EResult<Value> {
        self.eval_member_at(base, member, span, how, None)
    }

    /// [`eval_member`](Machine::eval_member), given the base's place when
    /// its operands were already evaluated into it (`base_place`).
    fn eval_member_at(
        &mut self,
        base: &Expr,
        member: &Member,
        span: Span,
        how: ReadAs,
        base_place: Option<Path>,
    ) -> EResult<Value> {
        if self.is_module_expr(base)
            && let (ExprKind::Path(path), Member::Named(name)) = (&*base.kind, member)
        {
            let module = path.segments[0].name.clone();
            let program = Arc::clone(&self.shared.program);
            return match program.lookup(&module, &name.name, true) {
                Some(def) => self.value_of_def(def, &module, &name.name, span),
                None => unsupported(format!(
                    "`{module}.{}` does not resolve; it is either absent or not `pub`",
                    name.name
                )),
            };
        }

        // Finding the base's place runs its operands. "Not a place" sends
        // the base down the value route below, which evaluates it; any other
        // signal out of an operand — `?`'s return, `return`, `break`,
        // `continue`, a trap — leaves from here, once (wolf-interp#162:
        // `ss[idx()?].len` ran `idx` again on the value route).
        let base_place = match base_place {
            Some(path) => Some(path),
            None => match self.place_of(base) {
                Ok(path) => Some(path),
                Err(Signal::Unsupported(_)) => None,
                Err(other) => return Err(other),
            },
        };
        if let Some(path) = base_place {
            let projected = match member {
                Member::Named(ident) => path.clone().project(Proj::Field(ident.name.clone())),
                Member::Index(index, _) => path.clone().project(Proj::Index(i128::from(*index))),
            };
            if self.slot_at(&projected).is_some() {
                return match how {
                    ReadAs::Whole => self.read_whole(&projected, span),
                    ReadAs::Projected => self.read_path(&projected, span),
                };
            }
            // `(xs).len`, `g[0].len` under a claim on an element: the member
            // is read off the base's place (1(c), `read_header`), without
            // evaluating the base a second time. One step for the base, as
            // its evaluation below would have charged it first.
            if let Member::Named(ident) = member
                && self.slot_at(&path).is_some()
                && let Some(value) = self.read_header(&path, &ident.name, base.span)?
            {
                self.step()?;
                return builtin::property(self, &value, &ident.name, span);
            }
            // Anywhere no claim meets the base, the member is read off the
            // base's place — its operands already ran in `place_of` — rather
            // than by evaluating the base again (wolf-interp#151: `g[f()].len`
            // ran `f` three times). A base under a claim it meets keeps the
            // route below, whose container check traps before any operand
            // runs again, with trunk's record.
            if let Member::Named(ident) = member
                && self.access.conflict(&path, Access::Shared).is_none()
            {
                let value = if self.slot_at(&path).is_some() {
                    self.step()?;
                    Some(self.read_path(&path, base.span)?)
                } else {
                    self.read_missing_element(&path, base, ReadAs::Projected)?
                };
                if let Some(value) = value {
                    return builtin::property(self, &value, &ident.name, span);
                }
            }
        }

        // The member base is `[mem.str.view]`'s third consumed position:
        // `s.bytes().len` asks the receiver its byte length and materializes
        // nothing. The clause's `count`/`is_empty`/`get`/`first`/`last` arrive
        // as METHOD calls, whose receiver is evaluated in `eval_method`.
        let value = self.eval_projected(base)?;
        match member {
            Member::Named(ident) => builtin::property(self, &value, &ident.name, span),
            Member::Index(index, _) => match &value {
                Value::Tuple(slots) => {
                    match slots.get(usize::try_from(*index).unwrap_or(usize::MAX)) {
                        Some(slot) => Ok(slot.value.clone()),
                        None => self.trap(
                            TrapKind::Bounds,
                            Rule::Bounds,
                            span,
                            format!("tuple has no element {index}"),
                            None,
                        ),
                    }
                }
                other => unsupported(format!("{} has no numbered members", other.kind())),
            },
        }
    }

    /// The place an index read can be **lent** from, when there is one — see
    /// [`Lend`] and [`Machine::lendable`], of which this is the index-read
    /// half (issue #28, wolf-std F-0078).
    ///
    /// The same three containers, on the same three facts: the base denotes a
    /// stored place, so there is a slot to put the value back into;
    /// [`builtin::index`] never re-enters the machine, so nothing can observe
    /// the slot while the value is out of it; and their copies are the
    /// expensive ones.
    fn index_lend_place(&mut self, base: &Expr) -> Option<Path> {
        let ExprKind::Path(path) = &*base.kind else {
            return None;
        };
        let head = &path.segments[0].name;
        if !(self.local_exists(head) || self.global_key(head).is_some()) {
            return None;
        }
        let place = self.place_of(base).ok()?;
        let (slot, _) = self.look(&place)?;
        matches!(slot.value, Value::List(..) | Value::Map(..) | Value::Str(_)).then_some(place)
    }

    /// `[mem.model.place.elem]` 1(a) for an index read inside an expression
    /// (wolffe-lang/wolf-interp#152): `xs[0]` and `xs[1]` are distinct
    /// places, so `bump(mut xs[1], xs[0] + 1)` reads `xs[0]`, not `xs`. The
    /// index-read lend below checks the CONTAINER before the index is known,
    /// which meets a claim on any element of it; the bare argument
    /// (`live_place`) already checked the element's own path.
    ///
    /// Taken only for a bracket chain (`xs[i]`, `g[i][j]`, `b.xs[i]`) over a
    /// plain container path, and only while every claim that conflicts with
    /// the container lies strictly below it. The read is trunk's in every
    /// other respect and order: one step per node, the container's `Moved`
    /// trap, freed-region fault, rule fire and provenance read before any
    /// index operand, each operand once, innermost first, each element picked
    /// out by `builtin::index` (its bounds and moved-element traps). Then the
    /// element's FULL path is checked: when it meets the claim, the trap is
    /// the container's, as trunk reports it (path, clause, span) — only now
    /// after the index operands ran, as the bare form's does.
    ///
    /// `None` when the route does not apply, and the caller reads as trunk.
    fn read_elem_under_claim(
        &mut self,
        base: &Expr,
        args: &[IndexArg],
        origin: u8,
        span: Span,
    ) -> EResult<Option<Value>> {
        fn single(args: &[IndexArg]) -> Option<&Expr> {
            match args {
                [IndexArg::Value(arg)] if !matches!(&*arg.expr.kind, ExprKind::Range { .. }) => {
                    Some(&arg.expr)
                }
                _ => None,
            }
        }
        if self.access.is_empty() {
            return Ok(None);
        }
        let Some(outer) = single(args) else {
            return Ok(None);
        };
        // The chain, outermost first: each level's operand, origin and span.
        let mut levels = vec![(outer, origin, span)];
        let mut root = base;
        while let ExprKind::BracketApply { base, args, origin } = &*root.kind {
            let Some(operand) = single(args) else {
                return Ok(None);
            };
            levels.push((operand, *origin, root.span));
            root = base;
        }
        let Some(container) = self.index_lend_place(root) else {
            return Ok(None);
        };
        if !self.access.conflicts_only_below(&container, Access::Shared) {
            return Ok(None);
        }
        for _ in 0..levels.len() {
            self.step()?;
        }
        self.read_claim_checked(&container, root.span)?;
        let mut path = container.clone();
        let mut picked: Option<Value> = None;
        for (operand, origin, at) in levels.into_iter().rev() {
            let index = self.eval(operand)?;
            let element = match picked.take() {
                None => {
                    let step = match self.look(&container) {
                        Some((slot, _)) => element_step(&slot.value, &index, origin),
                        None => Proj::UnknownIndex,
                    };
                    path = path.project(step);
                    let lent = self.lend_path(&container);
                    let element = builtin::index(self, &lent, &index, origin, at);
                    self.restore_lent(&container, lent);
                    element?
                }
                Some(outer) => {
                    path = path.project(element_step(&outer, &index, origin));
                    builtin::index(self, &outer, &index, origin, at)?
                }
            };
            picked = Some(element);
        }
        if self.access.conflict(&path, Access::Shared).is_some() {
            self.check_access(&container, Access::Shared, root.span)?;
        }
        Ok(picked)
    }

    /// An index read whose place was already evaluated (`path`, operands
    /// run) and has no slot: an index out of range, or a `Map` key that is
    /// absent (wolf-interp#151's family — `let n = g[f()]` ran `f` twice
    /// before its bounds trap). `expr` is the bracket expression. The answer
    /// is trunk's: the container read off its place, then `builtin::index`
    /// with the index the writer wrote — the `bounds` trap and its line, or
    /// the `none` row.
    ///
    /// `None` when the container itself has no slot, the step is not an
    /// index or key, or a claim meets the container: the caller evaluates
    /// as trunk.
    fn read_missing_element(
        &mut self,
        path: &Path,
        expr: &Expr,
        how: ReadAs,
    ) -> EResult<Option<Value>> {
        let ExprKind::BracketApply { base, origin, .. } = &*expr.kind else {
            return Ok(None);
        };
        let mut container = path.clone();
        let Some(last) = container.projections.pop() else {
            return Ok(None);
        };
        let ordinal = match self.slot_at(&container) {
            Some(slot) => matches!(slot.value, Value::List(..) | Value::Tuple(_)),
            None => return Ok(None),
        };
        if self.access.conflict(&container, Access::Shared).is_some() {
            return Ok(None);
        }
        let index = match last {
            // `project_index` lowered an origin-1 position by one; the
            // writer's number goes back to `builtin::index`, which lowers it
            // again and renders it in the trap line.
            Proj::Index(i) if ordinal && *origin == 1 => Value::Int(i + 1, IntTy::INT),
            Proj::Index(i) if ordinal => Value::Int(i, IntTy::INT),
            Proj::Key(key) => key.to_value(),
            _ => return Ok(None),
        };
        self.step()?;
        let value = self.read_path(&container, base.span)?;
        let element = builtin::index(self, &value, &index, *origin, expr.span)?;
        if how == ReadAs::Whole {
            self.check_whole(&element, None, expr.span)?;
        }
        Ok(Some(element))
    }

    fn eval_bracket(
        &mut self,
        base: &Expr,
        args: &[IndexArg],
        origin: u8,
        span: Span,
        how: ReadAs,
    ) -> EResult<Value> {
        if let Some(element) = self.read_elem_under_claim(base, args, origin, span)? {
            if how == ReadAs::Whole {
                self.check_whole(&element, None, span)?;
            }
            return Ok(element);
        }
        // The index-read lend (issue #28, wolf-std F-0078) — the other half of
        // #24's shape. `xs[i]` evaluated `xs` in order to pick one element out
        // of it, and evaluating a place-valued `xs` deep-copies the whole
        // container: an indexed read cost O(n), an indexed walk O(n²) — four
        // times the work per doubling, where the identical `for v in xs` cost
        // twice. A read cannot observe a copy, so the value stays in its slot.
        // The read is charged here at exactly the moment and in exactly the
        // order it always was — `read_claim` before the index expression is
        // evaluated, which is where `eval(base)` charged it — and the
        // container steps out of its slot only for the length of one
        // `builtin::index` call, which cannot re-enter the machine.
        //
        // Slices keep the copy: `s[a..b]` reads its endpoints off the *syntax*
        // (`^n`, open ends), which is the same exclusion `lendable` makes for
        // `str.get(a..b)`. So does a base that is not a plain place path —
        // there would be nowhere to put the value back.
        if let [IndexArg::Value(arg)] = args
            && !matches!(&*arg.expr.kind, ExprKind::Range { .. })
            && let Some(place) = self.index_lend_place(base)
        {
            // The base's own evaluation step, which the copy path charged on
            // the way into `eval`. `index_lend_place` evaluates nothing — a
            // path expression's place is read off the syntax — so charging it
            // here keeps the fuel account identical step for step. A lend must
            // not let a program run one step further than the copy would.
            self.step()?;
            self.read_claim(&place, base.span)?;
            let index = self.eval(&arg.expr)?;
            let value = self.lend_path(&place);
            let element = builtin::index(self, &value, &index, origin, span);
            self.restore_lent(&place, value);
            let element = element?;
            if how == ReadAs::Whole {
                self.check_whole(&element, None, span)?;
            }
            return Ok(element);
        }
        // The index base is `[mem.str.view]`'s second consumed position:
        // `s.bytes()[i]` picks one octet out of the receiver's own storage and
        // materializes nothing.
        let target = self.eval_projected(base)?;

        // `e[…]` is one production (`[gram.amb.brackets]`): generic application
        // or indexing, told apart here by what the base turned out to be.
        if matches!(target, Value::Builtin(_) | Value::Fn(_))
            || args.iter().any(|a| matches!(a, IndexArg::Type(_)))
        {
            return Ok(target);
        }

        let [IndexArg::Value(arg)] = args else {
            return unsupported("indexing takes exactly one argument".to_owned());
        };
        // A range in index position is a *slice*, and its endpoints are
        // optional (`s[..8]`, `s[4..]`) or end-relative (`s[^4..]`) — shapes
        // no `Value` carries, so the range is read off the syntax here
        // rather than evaluated to one.
        if let ExprKind::Range {
            start,
            end,
            inclusive,
        } = &*arg.expr.kind
        {
            // A slice reads the whole container, whatever range it names
            // (the ruling of 2026-09-30,
            // wolffe-lang/wolf-interp#149): one holding a moved part traps
            // here, before either endpoint runs. `builtin::slice` still
            // answers for a moved element inside the range (#141).
            if self.parts_moved() {
                let whole = match &*base.kind {
                    ExprKind::Path(_) => self.place_of(base).ok(),
                    _ => None,
                };
                self.check_whole(&target, whole.as_ref(), span)?;
            }
            let len = slice_len_of(&target);
            let start_ep = match start {
                Some(expr) => Some(self.eval_index_endpoint(expr, len)?),
                None => None,
            };
            let end_ep = match end {
                Some(expr) => Some(self.eval_index_endpoint(expr, len)?),
                None => None,
            };
            if origin == 1 {
                // `[gram.expr.index.origin]`, the coupling: subscript-position
                // ranges are INCLUSIVE under origin 1, so a spelled plain END
                // is numerically the 0-based exclusive bound and lowers
                // UNCHANGED (`..=` means the same set — redundant-but-legal);
                // only a spelled plain START shifts down by one, checked; `^n`
                // endpoints and open sides resolve exactly as in origin 0, in
                // every position, including after `..=`.
                let writer_from = start_ep.map_or(1, |(v, _)| v);
                let writer_to = end_ep.map_or(len.unwrap_or_default(), |(v, _)| v);
                let start0 = match start_ep {
                    Some((v, false)) => Some(self.origin_shift(v, span)?),
                    Some((v, true)) => Some(v),
                    None => None,
                };
                let (end0, incl0) = match end_ep {
                    Some((v, false)) => (Some(v), false),
                    Some((v, true)) => (Some(v), *inclusive),
                    None => (None, *inclusive),
                };
                return builtin::slice(
                    self,
                    &target,
                    start0,
                    end0,
                    incl0,
                    Some((writer_from, writer_to)),
                    span,
                );
            }
            return builtin::slice(
                self,
                &target,
                start_ep.map(|(v, _)| v),
                end_ep.map(|(v, _)| v),
                *inclusive,
                None,
                span,
            );
        }
        let index = self.eval(&arg.expr)?;
        if let Value::Raw(ptr) = target {
            // The unsafe tier speaks the machine's 0-based offsets in every
            // mode (`[gram.expr.index.origin]`) — no shift, same posture as
            // the ABI.
            let Value::Int(i, _) = index else {
                return unsupported(format!(
                    "a raw pointer is indexed by an integer, got {}",
                    index.kind()
                ));
            };
            return self.raw_load(ptr.offset_by(i), span);
        }
        let element = builtin::index(self, &target, &index, origin, span)?;
        if how == ReadAs::Whole {
            self.check_whole(&element, None, span)?;
        }
        Ok(element)
    }

    /// The origin-1 checked shift (`[gram.expr.index.origin]`): a
    /// spelled ordinal position lowers by one CHECKED subtraction — the one
    /// index value with no representable predecessor, `int.min`, traps
    /// `overflow` BEFORE the bounds question is asked (X3, the cast-overflow kind).
    pub(crate) fn origin_shift(&mut self, i: i128, span: Span) -> EResult<i128> {
        if i <= i128::from(i64::MIN) {
            return self.fault(
                TrapKind::Overflow,
                Rule::ArithChecked,
                span,
                format!("the 1-origin shift computes {i} - 1, and no int holds it"),
            );
        }
        Ok(i - 1)
    }

    /// A slice endpoint, resolved: the value, and whether it was spelled
    /// end-relative (`^n` — already `len - n` here). The flag is what
    /// lets the origin-1 lowering leave `^` endpoints exactly as origin 0
    /// resolves them.
    fn eval_index_endpoint(&mut self, expr: &Expr, len: Option<i128>) -> EResult<(i128, bool)> {
        // `^n` counts from the end: it resolves to `len - n` BEFORE
        // the bounds/boundary question is asked, exactly as `[mem.str.get]`
        // words it for the recoverable twin.
        if let ExprKind::FromEnd(inner) = &*expr.kind {
            let Some(len) = len else {
                return Err(Signal::Unsupported(
                    "`^n` counts from the end of a string or List; this target has no length \
                     to count from"
                        .to_owned(),
                ));
            };
            return match self.eval(inner)? {
                Value::Int(n, _) => Ok((len - n, true)),
                other => Err(Signal::Unsupported(format!(
                    "`^n` takes an integer, got {}",
                    other.kind()
                ))),
            };
        }
        match self.eval(expr)? {
            Value::Int(v, _) => Ok((v, false)),
            other => Err(Signal::Unsupported(format!(
                "a slice endpoint must be an integer, got {}",
                other.kind()
            ))),
        }
    }

    // -- Tier 3: raw pointers, casts and the door (§5–§7) ------------------

    /// Are we inside an `unsafe { }` block? `[mem.ub]`'s rows are Tier-3
    /// reachable only, and T1's wording says so out loud.
    pub(crate) fn in_unsafe(&self) -> bool {
        self.unsafe_depth > 0
    }

    /// Reports a UB row from `builtin` (the C intrinsics raise P1/L2).
    pub(crate) fn ub_from_builtin<T>(
        &mut self,
        row: UbRow,
        span: Span,
        alloc: Option<prov::AllocId>,
        message: impl Into<String>,
    ) -> EResult<T> {
        self.ub_row(row, span, alloc, message)
    }

    /// `assume noalias p, q (, r)*` (`[mem.unsafe.raw.2]`).
    ///
    /// The *only* assertion-created UB in the language, and the only way raw
    /// code takes on an aliasing obligation at all — everything else about
    /// `*T` is unrestricted by `[mem.unsafe.raw.1]`.
    fn exec_assume_noalias(&mut self, operands: &[Expr], span: Span) -> EResult<()> {
        let mut ptrs = Vec::with_capacity(operands.len());
        for operand in operands {
            let value = match self.live_place(operand)? {
                Some(path) => self.read_path(&path, operand.span)?,
                None => self.eval(operand)?,
            };
            match value {
                Value::Raw(ptr) => ptrs.push(ptr),
                other => {
                    return unsupported(format!(
                        "`assume noalias` asserts about pointed-to *ranges*, and {} names none",
                        other.kind()
                    ));
                }
            }
        }
        let checked = self.prov().assume_noalias(&ptrs, span);
        match checked {
            Ok(()) => {
                self.drain_prov();
                Ok(())
            }
            Err(finding) => self.ub(finding),
        }
    }

    /// `borrow r from ptr` — the singular unsafe→safe door
    /// (`[mem.unsafe.door]`).
    ///
    /// > Obligation: `ptr` addresses a live allocation wholly inside region
    /// > `r`'s footprint, correctly typed, for the borrow's extent.
    /// > Discharging a door's obligation falsely is UB at the *door* (§7/P6),
    /// > not later — the safe tier stays safe by construction.
    ///
    /// Which is why every part of the obligation is checked *here*, and the
    /// result carries a fresh child tag under the region's node rather than a
    /// wildcard: safe code above the door never sees one.
    fn eval_door(&mut self, place: &Expr, from: &Expr, span: Span) -> EResult<Value> {
        let region = self.eval(place)?;
        let id = self.region_id_of(&region, span, "`borrow … from`")?;
        let pointer = match self.live_place(from)? {
            Some(path) => self.read_path(&path, from.span)?,
            None => self.eval(from)?,
        };
        let Value::Raw(ptr) = pointer else {
            return unsupported(format!(
                "`borrow r from ptr` launders a *raw pointer*, got {}",
                pointer.kind()
            ));
        };
        let label = self.store().label(id);
        let (alloc, tag) = match (ptr.alloc, ptr.prov) {
            (Some(alloc), Prov::Tag(tag)) => (alloc, tag),
            (Some(alloc), Prov::Wildcard) => {
                // A wildcard pointer discharges nothing: the door's obligation
                // is about a *specific* allocation, and an angelically-resolved
                // pointer names no tag to reborrow from.
                return self.ub_row(
                    UbRow::P6,
                    span,
                    Some(alloc),
                    format!(
                        "`borrow` from a wildcard pointer into alloc#{alloc}: the door needs a \
                         pointer with provenance, and an exposed one carries none"
                    ),
                );
            }
            (None, _) => {
                return self.ub_row(
                    UbRow::P6,
                    span,
                    None,
                    "`borrow` from a null pointer: the door's obligation is that `ptr` addresses \
                     a live allocation",
                );
            }
        };
        let (live, owner) = match self.prov().alloc(alloc) {
            Some(entry) => (entry.live, entry.owner),
            None => (false, None),
        };
        if !live {
            return self.ub_row(
                UbRow::P6,
                span,
                Some(alloc),
                format!(
                    "`borrow {label} from` a pointer into alloc#{alloc}, which is not live: the \
                     door's obligation is a *live* allocation, and discharging it falsely is UB \
                     here rather than at the first use"
                ),
            );
        }
        if owner != Some(id) {
            return self.ub_row(
                UbRow::P6,
                span,
                Some(alloc),
                format!(
                    "`borrow {label} from` a pointer into alloc#{alloc}, which is owned by {} — \
                     the obligation is that the allocation lies wholly inside the named region's \
                     footprint",
                    owner.map_or_else(|| "no region".to_owned(), |owner| self.store().label(owner))
                ),
            );
        }
        // `[mem.prov.tag]`: `borrow r from ptr` is a retag point.
        let child = self.prov().retag(
            alloc,
            tag,
            RetagKind::Mutable,
            false,
            "`borrow … from`",
            span,
        );
        self.drain_prov();
        self.fire(
            Rule::UnsafeDoor,
            span,
            format_args!(
                "door discharged: alloc#{alloc} is live and inside {label}; tag#{child} is the \
                 region-scoped reborrow, so nothing above this line sees a wildcard"
            ),
        );
        Ok(Value::Raw(RawPtr {
            prov: Prov::Tag(child),
            ..ptr
        }))
    }

    /// The pointer an address word names: into the allocation it lands in,
    /// with wildcard provenance (resolved at the access), or a pointer no
    /// allocation owns that keeps the address (`[mem.prov.expose]`).
    pub(crate) fn pointer_at(
        &mut self,
        word: i128,
        elem: usize,
        signed: bool,
        kind: prov::Pointee,
    ) -> RawPtr {
        match self.prov().resolve_address(word) {
            Some((alloc, offset)) => RawPtr {
                alloc: Some(alloc),
                offset,
                prov: Prov::Wildcard,
                elem,
                signed,
                kind,
                strukt: None,
            },
            None => RawPtr::foreign(word, elem, signed, kind),
        }
    }

    /// `*T as N` (wolf-lang#565's integer side, wolf-interp#184): the address's bits
    /// when `N` is 64 bits wide — a higher-half address read as `int` is
    /// negative — and otherwise the address as `uint` under
    /// `[type.numlit.cast.narrow]`: kept in range, `overflow` outside.
    pub(crate) fn address_into(
        &mut self,
        ptr: RawPtr,
        word: i128,
        ty: &Type,
        span: Span,
    ) -> EResult<Value> {
        let Value::Int(_, to) = coerce(Value::Int(0, IntTy::INT), Some(ty)) else {
            return unsupported(format!(
                "a raw pointer does not cast to `{}`",
                type_name(ty)
            ));
        };
        let value = if to.bits == 64 && to.signed && word >= 1i128 << 63 {
            word - (1i128 << 64)
        } else {
            word
        };
        match to.reduce(value) {
            Some(reduced) => Ok(Value::Int(reduced, to)),
            None => self.trap(
                TrapKind::Overflow,
                Rule::ArithChecked,
                span,
                format!(
                    "`{ptr} as {}`: the address {word} read as `uint` is outside `{}` — a \
                     pointer narrows to an integer under [type.numlit.cast.narrow]",
                    to.name(),
                    to.name()
                ),
                None,
            ),
        }
    }

    /// `e as T`.
    ///
    /// Three of the four arms are Tier 3: ptr→int exposes, int→ptr resolves
    /// angelically, and a cast that *produces* a restricted type's value in
    /// unsafe code is §7/T1's whole subject.
    fn eval_cast(&mut self, value: Value, ty: &Type, span: Span) -> EResult<Value> {
        // An adapter cast MOVES the nominal identity (wolf-interp#32's
        // adapter case): `s as Cover` where `type Cover = distinct
        // media.Song` renames the struct value, and the reverse cast
        // renames it back — free and bidirectional (layout identity),
        // and dispatch-by-name follows the new name. Only a RECORDED
        // distinct pair rebrands; unrelated struct casts keep their
        // existing behavior.
        if let Value::Struct { name, fields, home } = &value
            && let Some(target) = crate::sema::head_name(ty)
        {
            let base = name.split('#').next().unwrap_or(name);
            let modules = &self.shared.program.modules;
            let relates = modules.values().any(|m| {
                m.distincts.get(&target).is_some_and(|t| t == base)
                    || m.distincts.get(base).is_some_and(|t| *t == target)
            });
            if relates && target != base {
                self.fire(
                    Rule::ValueSemantics,
                    span,
                    format_args!("adapter cast renames `{base}` to `{target}` — layout identity"),
                );
                return Ok(Value::Struct {
                    name: self.nominal_here(crate::sema::type_path(ty).iter()),
                    fields: fields.clone(),
                    home: *home,
                });
            }
        }
        if let TypeKind::RawPointer(inner) = &*ty.kind {
            let (elem, signed, kind, strukt) = self.raw_pointee(inner);
            return match value {
                // A cast between raw pointer types keeps the tag:
                // `[mem.unsafe.raw.1]` makes casts of raw pointers unrestricted.
                Value::Raw(ptr) => {
                    self.fire(
                        Rule::UnsafeRaw,
                        span,
                        format_args!("raw→raw cast keeps {} — casts are unrestricted", ptr.prov),
                    );
                    Ok(Value::Raw(RawPtr {
                        elem,
                        signed,
                        kind,
                        strukt,
                        ..ptr
                    }))
                }
                Value::Int(address, _) => {
                    // `[mem.prov.expose]`: "Int→ptr casts produce a pointer with
                    // **exposed** provenance resolved angelically among exposed
                    // tags." The resolution happens at the *access*, so what the
                    // cast produces is a wildcard.
                    //
                    // The integer side (wolf-lang#565, wolf-interp#184): `N` widens to
                    // the address word by its own signedness and never traps,
                    // and an address no allocation owns keeps its value.
                    let ptr = RawPtr {
                        strukt,
                        ..self.pointer_at(prov::address_word(address), elem, signed, kind)
                    };
                    self.fire(
                        Rule::ProvExpose,
                        span,
                        format_args!("int→ptr: {address} becomes {ptr} with wildcard provenance"),
                    );
                    Ok(Value::Raw(ptr))
                }
                region @ Value::Region(_) => {
                    let id = self.region_id_of(&region, span, "`r as *T`")?;
                    let frozen = self.store().state(id) == Some(RegionState::Frozen);
                    let base = self.prov().region_block(id, frozen, span);
                    self.drain_prov();
                    Ok(Value::Raw(RawPtr {
                        elem,
                        signed,
                        kind,
                        strukt,
                        ..base
                    }))
                }
                other => unsupported(format!(
                    "a `*T` cast takes a raw pointer, a region or an integer address, got {}",
                    other.kind()
                )),
            };
        }

        let target = type_name(ty);
        if let Value::Raw(ptr) = value {
            if IntTy::named(&target).is_some() {
                // ptr→int **exposes** the tag (`[mem.prov.expose]`), which is
                // what later lets a wildcard resolve back to it.
                self.prov().expose(ptr, span);
                self.drain_prov();
                let word = self.prov().address_of(ptr);
                return self.address_into(ptr, word, ty, span);
            }
            return unsupported(format!("a raw pointer does not cast to `{target}`"));
        }

        // §7/T1 — "producing an invalid value of a restricted type in unsafe
        // code (bool ∉ {0,1} …)". The row exists to license O9's niche packing
        // and default-free jump tables, so the check is at the *production*.
        if target == "bool"
            && let Value::Int(v, _) = value
        {
            if v == 0 || v == 1 {
                return Ok(Value::Bool(v == 1));
            }
            if self.in_unsafe() {
                return self.ub_row(
                    UbRow::T1,
                    span,
                    None,
                    format!(
                        "`{v} as bool` produces a `bool` outside {{0, 1}}; the representation is \
                         restricted, which is what licenses niche packing and default-free jump \
                         tables"
                    ),
                );
            }
            return unsupported(
                "a safe-tier `int as bool` cast has no pinned meaning; the restricted-value rule \
                 that gives one is §7/T1, and it is Tier-3 reachable only"
                    .to_owned(),
            );
        }

        // `[type.char.cast]` (wolf-lang `a900b8c`) — the char type's two numeric
        // bridges, and the only ones. `char as int` is total: every scalar
        // names its code point. `int as char` traps on a non-scalar —
        // negative, above 0x10FFFF, or the surrogate gap 0xD800..=0xDFFF —
        // as the cast-overflow trapping family, `trap(overflow)`: an admitted surrogate
        // would mint a `char` no `str` could ever encode. The gap
        // EDGES 0xD7FF and 0xE000 are legal and convert. Other widths cast
        // through `int`; everything else is refused by name.
        if target == "char" {
            return match value {
                // `c as char` is the identity — no conversion, no retag.
                Value::Char(_) => Ok(value),
                Value::Int(v, _) => match u32::try_from(v).ok().and_then(char::from_u32) {
                    Some(c) => {
                        self.fire(
                            Rule::CharCast,
                            span,
                            format_args!("`{v} as char` converts — {v:#X} is a scalar"),
                        );
                        Ok(Value::Char(c))
                    }
                    None => {
                        let why = if v < 0 {
                            "negative, and no scalar is".to_owned()
                        } else if v > 0x0010_FFFF {
                            format!("{v:#X}, above the last scalar 0x10FFFF")
                        } else {
                            format!("{v:#X}, inside the surrogate gap 0xD800..=0xDFFF")
                        };
                        self.trap(
                            TrapKind::Overflow,
                            Rule::CharCast,
                            span,
                            format!(
                                "`{v} as char`: the value is {why} — it names no \
                                     character, and admitting it would mint a `char` that \
                                     cannot be UTF-8-encoded (D24), so the cast traps \
                                     ([type.char.cast], D56's family)"
                            ),
                            None,
                        )
                    }
                },
                other => unsupported(format!(
                    "`{} as char` is outside the cast set — only `int as char` bridges \
                     into `char` ([type.char.cast]); other widths cast through `int`",
                    other.kind()
                )),
            };
        }
        // `[type.byte.cast]` (wolf-lang#229) — the byte type's two numeric
        // bridges, and the only ones.
        //
        // `int as byte` TRUNCATES: it keeps the value's low eight bits and
        // discards the rest, so `255 as byte` is 255, `256 as byte` is 0,
        // `300 as byte` is 44 and `-1 as byte` is 255. It is **the only
        // narrowing `as` in the language that never traps**, ruled that way
        // because a byte type exists to hold the low octet of whatever
        // arithmetic produced it — a mask, a shift, a checksum step — and a
        // trap there would make every such site an `as wrapping[u8] as …`
        // dance. W0401 (a literal outside the target's range) does not fire
        // either: truncation is the clause, not an accident.
        //
        // Other widths cast through `int` (`x as int as byte`), and `byte`
        // and `char` bridge through `int` too — there is no `byte as f64`.
        if target == "byte" {
            return match value {
                // `b as byte` is the identity — no conversion, no retag.
                Value::Byte(_) => Ok(value),
                Value::Int(v, _) => {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let octet = (v & 0xFF) as u8;
                    self.fire(
                        Rule::ByteCast,
                        span,
                        format_args!("`{v} as byte` keeps the low eight bits — {octet}"),
                    );
                    Ok(Value::Byte(octet))
                }
                other => unsupported(format!(
                    "`{} as byte` is outside the cast set — only `int as byte` bridges into \
                     `byte` ([type.byte.cast]); other widths cast through `int`, and `char` \
                     bridges the same way (`c as int as byte`)",
                    other.kind()
                )),
            };
        }
        if let Value::Byte(b) = value {
            if target == "int" {
                self.fire(
                    Rule::ByteCast,
                    span,
                    format_args!("`{b} as int` is total — every octet fits an `int`"),
                );
                return Ok(Value::Int(i128::from(b), IntTy::INT));
            }
            return unsupported(format!(
                "`byte as {target}` is outside the cast set — `byte as int` is the total \
                 direction ([type.byte.cast], a zero-extension); other widths cast through \
                 `int`, and there is no `byte as f64`"
            ));
        }

        if let Value::Char(c) = value {
            if target == "int" {
                self.fire(
                    Rule::CharCast,
                    span,
                    format_args!("`{c:?} as int` is total — the code point {}", u32::from(c)),
                );
                return Ok(Value::Int(i128::from(u32::from(c)), IntTy::INT));
            }
            return unsupported(format!(
                "`char as {target}` is outside the cast set — `char as int` is the total \
                 direction ([type.char.cast]); other widths cast through `int`"
            ));
        }

        // The closed cast set's numeric family (`[ty.cast.closed-set]`,
        // issue #11 — wolf-std F-0022): `as` between numeric types
        // **converts**. It never merely retags: `3 as f64` is `3.0`, and a
        // value outside the target's range is an X3 trap (checked semantics
        // in every profile), not a silent re-label. `wrapping[T]` /
        // `saturating[T]` targets reduce by their own mode instead of
        // trapping — the cast into a wrapping type is how intended overflow
        // is spelled. Approximation-contract §6.9 records the float model
        // (every float is an f64; `as f32` rounds through f32 precision).
        let target_float = matches!(target.as_str(), "f32" | "f64");
        match value {
            Value::Bool(_) if target_float || IntTy::named(&target).is_some() => {
                return unsupported(
                    "`bool` does not cast to a numeric type: there is no truthiness bridge \
                     (the compiler's E0805); write the value out, e.g. `if b { 1 } else { 0 }`"
                        .to_owned(),
                );
            }
            Value::Int(v, _) if target_float => {
                #[allow(clippy::cast_precision_loss)]
                let wide = v as f64;
                let converted = if target == "f32" {
                    #[allow(clippy::cast_possible_truncation)]
                    f64::from(wide as f32)
                } else {
                    wide
                };
                self.fire(
                    Rule::EvalOrder,
                    span,
                    format_args!("`{v} as {target}` converts to {converted}"),
                );
                return Ok(Value::Float(converted));
            }
            Value::Float(f) => {
                if target_float {
                    let converted = if target == "f32" {
                        #[allow(clippy::cast_possible_truncation)]
                        f64::from(f as f32)
                    } else {
                        f
                    };
                    return Ok(Value::Float(converted));
                }
                if let Some(int_ty) = IntTy::named(&target) {
                    // Truncation toward zero, range-checked: a float that
                    // does not fit the target — NaN and the infinities
                    // included — traps rather than saturating silently.
                    let truncated = f.trunc();
                    #[allow(clippy::cast_precision_loss)]
                    let fits = truncated.is_finite()
                        && truncated >= int_ty.range().0 as f64
                        && truncated <= int_ty.range().1 as f64;
                    if !fits {
                        return self.trap(
                            TrapKind::Overflow,
                            Rule::ArithChecked,
                            span,
                            format!(
                                "`{f} as {target}` does not fit `{target}` — numeric casts \
                                 are checked conversions in every profile (X3)"
                            ),
                            None,
                        );
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    return Ok(Value::Int(truncated as i128, int_ty));
                }
                if target == "str" {
                    return unsupported(
                        "`as` does not bridge numbers and `str` (the compiler's E0805); \
                         interpolation `\"{x}\"` is the rendering surface"
                            .to_owned(),
                    );
                }
            }
            Value::Int(v, from) => {
                // `[type.numlit.adopt]`: an explicit adapter cast supplies
                // the base width; a valid u32 need not fit the i32 default.
                if from.literal
                    && let Some(frame) = self.frames.last()
                    && let Some(base) = crate::rowmatch::adapter::literal_base(
                        &self.shared.program,
                        &frame.module,
                        ty,
                    )
                {
                    if !base.holds(v) {
                        return self.fault(
                            TrapKind::Overflow,
                            Rule::ArithChecked,
                            span,
                            format!("{v} is outside `{}`, the base of `{target}`", base.name()),
                        );
                    }
                    return Ok(Value::Int(v, base));
                }
                if target == "str" {
                    return unsupported(
                        "`as` does not bridge numbers and `str` (the compiler's E0805); \
                         interpolation `\"{x}\"` is the rendering surface"
                            .to_owned(),
                    );
                }
                let coerced = coerce(Value::Int(v, from), Some(ty));
                if let Value::Int(v2, to) = coerced {
                    // A named integer target converts with a range check;
                    // wrapping/saturating targets reduce by their mode.
                    return match to.reduce(v2) {
                        Some(reduced) => Ok(Value::Int(reduced, to)),
                        None => self.trap(
                            TrapKind::Overflow,
                            Rule::ArithChecked,
                            span,
                            format!(
                                "`{v2} as {}` is outside `{}` — numeric casts are checked \
                                 conversions in every profile (X3); spell intended overflow \
                                 `wrapping[{}]`",
                                to.name(),
                                to.name(),
                                to.name()
                            ),
                            None,
                        ),
                    };
                }
                return Ok(coerced);
            }
            _ => {}
        }
        // Issue #17 ask 2, the runtime half. The fallthrough below RETYPES
        // without converting, which is right for an adapter cast (`m as
        // Meters` is free and bidirectional, the layout-identity fact)
        // and wrong for a conversion the matrix does not define — there it
        // handed the caller a value of the wrong kind and no diagnostic, the
        // silent-wrong-answer this issue was filed for.
        //
        // sema-lite refuses the shapes it can see (`s as int` on a
        // `str`-classified local, E0805, code and span identical to the
        // counterparty's). It cannot see through a call return — that is the
        // typecheck rung, which this machine does not perform — so the same
        // program written `name() as int` arrives here. An honest decline is
        // the answer the ladder allows: `unsupported`, naming the conversion,
        // which the conservatism ledger records against the counterparty's
        // E0805 instead of a wrong exit(0).
        if matches!(value, Value::Str(_))
            && (target == "bool" || target_float || IntTy::named(&target).is_some())
        {
            return unsupported(format!(
                "`str as {target}` is not in the cast set — `as` converts between numeric \
                 types and adapts `distinct` aliases; it does not parse text (the compiler's \
                 E0805). Parse the string instead of retyping it"
            ));
        }
        Ok(coerce(value, Some(ty)))
    }

    /// `[mem.unsafe.raw.4]` (wolf-lang#574; #193): an
    /// ordinary raw access of an integer pointee wider than a byte sits at a
    /// multiple of its width — its alignment — or it is §7 row L4. Asked
    /// before the provenance check and only of a pointer with an
    /// allocation, as the compiler's checked machine asks it (allocations
    /// sit at `Provenance::STRIDE` multiples, so the address alone decides
    /// it); a pointer no allocation owns keeps its own rows (L2).
    fn raw_align(&mut self, ptr: RawPtr, kind: AccessKind, span: Span) -> EResult<()> {
        self.raw_align_to(ptr, ptr.elem, kind, span)
    }

    /// [`Machine::raw_align`] at an explicit alignment: #212's field access
    /// asks the element struct's (`align_of(S)`, 1 when packed), not the
    /// field's width.
    fn raw_align_to(
        &mut self,
        ptr: RawPtr,
        align: usize,
        kind: AccessKind,
        span: Span,
    ) -> EResult<()> {
        if align <= 1 || ptr.alloc.is_none() {
            return Ok(());
        }
        let address = self.prov().address_of(ptr);
        if address.rem_euclid(align as i128) == 0 {
            return Ok(());
        }
        let what = match kind {
            AccessKind::Read => "a raw read",
            AccessKind::Write => "a raw write",
        };
        self.ub_row(
            UbRow::L4,
            span,
            ptr.alloc,
            format!(
                "{what} of a {align}-byte pointee at address {address:#x}, which is not a multiple \
                 of {align}: the compiled tiers emit the access at its natural alignment (O12)"
            ),
        )
    }

    /// #212 (`[mem.unsafe.raw.4]`): the pointee a `*T` cast names — its
    /// size, its signedness, and, for a `#[repr(c)]` struct of the current
    /// module, the struct's entry in the machine's table (its size is then
    /// the stride `p[i]` steps by). Any other pointee reads as it always
    /// did ([`pointee`]), and every pointee keeps its class for the
    /// volatile and atomic methods (#201).
    fn raw_pointee(&mut self, inner: &Type) -> (usize, bool, prov::Pointee, Option<u32>) {
        let (elem, signed, kind) = pointee(inner);
        if let TypeKind::Path { path, args } = &*inner.kind
            && args.is_empty()
            && path.is_single()
        {
            let name = path.segments[0].name.clone();
            let module = self.current_module();
            let program = Arc::clone(&self.shared.program);
            if let Some(m) = program.modules.get(&module)
                && let Ok(layout) = crate::layout::layout_of_name(m, &name)
                && !layout.fields.is_empty()
            {
                let mut table = self.shared.raw_structs.lock().expect("raw structs lock");
                let key = (module, name);
                let id = match table.iter().position(|k| *k == key) {
                    Some(i) => i,
                    None => {
                        table.push(key);
                        table.len() - 1
                    }
                };
                return (
                    usize::try_from(layout.size).unwrap_or(1),
                    false,
                    kind,
                    u32::try_from(id).ok(),
                );
            }
        }
        (elem, signed, kind, None)
    }

    /// #212 (`[mem.unsafe.raw.5]`, wolf-lang#577): a member chain rooted at
    /// a raw element — `p[i].f`, `(*p).f`, `p[i].a.b` — whose pointer is a
    /// place holding a pointer to a `#[repr(c)]` struct: the element
    /// expression and the field names, root-outward. Decided before any
    /// operand runs.
    fn raw_field_shape<'e>(&mut self, expr: &'e Expr) -> Option<(&'e Expr, Vec<String>)> {
        let mut path = Vec::new();
        let mut cur = expr;
        loop {
            match &*cur.kind {
                ExprKind::Member {
                    base,
                    member: Member::Named(ident),
                } => {
                    path.push(ident.name.clone());
                    cur = base;
                }
                ExprKind::Group(inner) => cur = inner,
                _ => break,
            }
        }
        if path.is_empty() {
            return None;
        }
        path.reverse();
        let ptr_expr = match &*cur.kind {
            ExprKind::BracketApply { base, args, .. }
                if matches!(args.as_slice(), [IndexArg::Value(_)]) =>
            {
                base
            }
            ExprKind::Unary {
                op: UnOp::Deref,
                operand,
            } => operand,
            _ => return None,
        };
        let ExprKind::Path(p) = &*ptr_expr.kind else {
            return None;
        };
        if !p.is_single() {
            return None;
        }
        let place = self.place_of(ptr_expr).ok()?;
        self.slot_at(&place)
            .is_some_and(|slot| matches!(&slot.value, Value::Raw(ptr) if ptr.strukt.is_some()))
            .then_some((cur, path))
    }

    /// The element a raw field path is rooted at: the pointer is read, then
    /// the index runs (`[mem.model.place.rhs]`; `index` is the value a
    /// caller's place walk already took), and the element is `p + i *
    /// size_of(S)`.
    fn raw_field_elem(&mut self, root: &Expr, index: Option<i128>) -> EResult<RawPtr> {
        let (ptr_expr, index_expr) = match &*root.kind {
            ExprKind::BracketApply { base, args, .. } => match args.as_slice() {
                [IndexArg::Value(arg)] => (base, Some(&arg.expr)),
                _ => return unsupported("a raw field path's element".to_owned()),
            },
            ExprKind::Unary { operand, .. } => (operand, None),
            _ => return unsupported("a raw field path's element".to_owned()),
        };
        let place = self.place_of(ptr_expr)?;
        let Value::Raw(ptr) = self.read_path(&place, ptr_expr.span)? else {
            return unsupported("a raw field path through a non-pointer".to_owned());
        };
        let i = match (index_expr, index) {
            (Some(_), Some(i)) => i,
            (Some(expr), None) => match self.eval(expr)? {
                Value::Int(i, _) => i,
                other => {
                    return unsupported(format!(
                        "a raw pointer is indexed by an integer, got {}",
                        other.kind()
                    ));
                }
            },
            (None, _) => 0,
        };
        Ok(ptr.offset_by(i))
    }

    /// The access to a field path at the element `elem`
    /// (`[mem.unsafe.raw.4]`, `.5`): row L4 is asked of the ELEMENT at the
    /// struct's alignment (1 when packed), then the field's bytes are
    /// provenance-checked at its offset. The pointer answered addresses the
    /// field, its `elem` the field's width.
    fn raw_field_at(
        &mut self,
        elem: RawPtr,
        path: &[String],
        kind: AccessKind,
        span: Span,
    ) -> EResult<RawPtr> {
        let Some(id) = elem.strukt else {
            return unsupported("a raw field path through a non-struct pointee".to_owned());
        };
        let (module, name) =
            self.shared.raw_structs.lock().expect("raw structs lock")[id as usize].clone();
        let program = Arc::clone(&self.shared.program);
        let Some(m) = program.modules.get(&module) else {
            return unsupported(format!("the module of `{name}`"));
        };
        let field = match crate::layout::field_path(m, &name, path) {
            Ok(field) => field,
            Err(why) => {
                return unsupported(format!(
                    "a raw field access this machine does not model: {why}"
                ));
            }
        };
        self.raw_align_to(
            elem,
            usize::try_from(field.struct_align).unwrap_or(1),
            kind,
            span,
        )?;
        let at = RawPtr {
            offset: elem.offset + i128::from(field.offset),
            elem: usize::try_from(field.size).unwrap_or(1),
            signed: field.signed,
            strukt: None,
            ..elem
        };
        self.prov_access(at, at.elem, kind, span)?;
        Ok(at)
    }

    /// The integer a field's bytes hold, at its width and signedness.
    fn raw_field_value(&mut self, at: RawPtr) -> Value {
        let raw = self.prov().load(at, at.elem);
        let bits = u32::try_from(at.elem * 8).unwrap_or(8);
        Value::Int(
            raw,
            IntTy {
                bits,
                signed: at.signed,
                mode: ArithMode::Checked,
                literal: false,
            },
        )
    }

    /// `p[i].f` read (#212; #193's row on the compiler).
    fn raw_field_read(
        &mut self,
        root: &Expr,
        path: &[String],
        index: Option<i128>,
        span: Span,
    ) -> EResult<Value> {
        let elem = self.raw_field_elem(root, index)?;
        let at = self.raw_field_at(elem, path, AccessKind::Read, span)?;
        self.fire(
            Rule::UnsafeRaw,
            span,
            format_args!("raw field read `.{}` at {at}", path.join(".")),
        );
        Ok(self.raw_field_value(at))
    }

    /// `p[i].f = v` / `p[i].f op= v` (#212, `[mem.unsafe.raw.5]`): pointer,
    /// index, then the right-hand side; a compound operator reads the field
    /// first; one store of the field's width.
    fn raw_field_store(
        &mut self,
        root: &Expr,
        path: &[String],
        op: AssignOp,
        value: &Expr,
        span: Span,
    ) -> EResult<()> {
        let elem = self.raw_field_elem(root, None)?;
        let rhs = self.eval(value)?;
        let rhs = if op == AssignOp::Assign {
            rhs
        } else {
            let at = self.raw_field_at(elem, path, AccessKind::Read, span)?;
            let current = self.raw_field_value(at);
            self.binary(assign_binop(op), current, rhs, span)?
        };
        let Value::Int(v, _) = rhs else {
            return unsupported(format!(
                "a raw field store writes an integer, got {}",
                rhs.kind()
            ));
        };
        let at = self.raw_field_at(elem, path, AccessKind::Write, span)?;
        self.fire(
            Rule::UnsafeRaw,
            span,
            format_args!("raw field store `.{}` at {at}", path.join(".")),
        );
        self.prov().store(at, at.elem, v);
        Ok(())
    }

    /// `p[i]` / `*p` — a provenance-checked load.
    fn raw_load(&mut self, ptr: RawPtr, span: Span) -> EResult<Value> {
        if ptr.strukt.is_some() {
            return unsupported(
                "a whole-aggregate raw load of a `#[repr(c)]` struct (`p[i]` of a `*S`): this \
                 machine models the struct's fields through the pointer (`p[i].f`, \
                 `[mem.unsafe.raw.5]`), not the aggregate"
                    .to_owned(),
            );
        }
        self.raw_align(ptr, AccessKind::Read, span)?;
        self.prov_access(ptr, ptr.elem, AccessKind::Read, span)?;
        let raw = self.prov().load(ptr, ptr.elem);
        let bits = u32::try_from(ptr.elem * 8).unwrap_or(8);
        let ty = IntTy {
            bits,
            signed: ptr.signed,
            mode: ArithMode::Checked,
            literal: false,
        };
        Ok(Value::Int(raw, ty))
    }

    /// `p[i] = v` / `*p = v` — a provenance-checked store.
    fn raw_store(&mut self, ptr: RawPtr, value: &Value, span: Span) -> EResult<()> {
        let Value::Int(v, _) = value else {
            return unsupported(format!(
                "a raw store writes an integer-shaped pointee, got {}",
                value.kind()
            ));
        };
        self.raw_align(ptr, AccessKind::Write, span)?;
        self.prov_access(ptr, ptr.elem, AccessKind::Write, span)?;
        self.prov().store(ptr, ptr.elem, *v);
        Ok(())
    }

    /// `c.memset` — one checked write over the whole range.
    ///
    /// A range write, not a loop of byte writes: `[mem.prov.state]` is
    /// per-location, so writing `[lo, hi)` in one access is the faithful
    /// reading, and it is also what makes the §7/P3 report name the *whole*
    /// out-of-bounds range rather than the first byte past the end.
    pub(crate) fn raw_fill(
        &mut self,
        ptr: RawPtr,
        byte: i128,
        len: usize,
        span: Span,
    ) -> EResult<()> {
        self.prov_access(ptr, len, AccessKind::Write, span)?;
        for i in 0..len {
            let at = RawPtr {
                offset: ptr.offset + i as i128,
                elem: 1,
                signed: false,
                ..ptr
            };
            self.prov().store(at, 1, byte & 0xff);
        }
        Ok(())
    }

    /// `c.memcpy` — a checked read of the source and a checked write of the
    /// destination, in that order.
    pub(crate) fn raw_copy(
        &mut self,
        dst: RawPtr,
        src: RawPtr,
        len: usize,
        span: Span,
    ) -> EResult<()> {
        self.prov_access(src, len, AccessKind::Read, span)?;
        self.prov_access(dst, len, AccessKind::Write, span)?;
        for i in 0..len {
            let from = RawPtr {
                offset: src.offset + i as i128,
                elem: 1,
                signed: false,
                ..src
            };
            let to = RawPtr {
                offset: dst.offset + i as i128,
                elem: 1,
                signed: false,
                ..dst
            };
            let byte = self.prov().load(from, 1);
            self.prov().store(to, 1, byte);
        }
        Ok(())
    }

    /// The pointer an assignment target denotes, when it is a raw one.
    ///
    /// `p[0] = 1` and `*p = 1` are not paths into this machine's slot tree —
    /// they name bytes in the provenance machine's allocations — so the
    /// assignment path asks here first and only falls back to [`Path`].
    fn raw_target(&mut self, expr: &Expr) -> EResult<RawTarget> {
        let (base, index) = match &*expr.kind {
            ExprKind::BracketApply { base, args, .. } => {
                let [IndexArg::Value(arg)] = args.as_slice() else {
                    return Ok(RawTarget::Place(None));
                };
                (base, Some(arg.expr.clone()))
            }
            ExprKind::Unary {
                op: UnOp::Deref,
                operand,
            } => (operand, None),
            _ => return Ok(RawTarget::Place(None)),
        };
        // The base's place, when it is one, is kept: its operands are
        // evaluated here, and a store that turns out not to be raw projects
        // its last index onto this path rather than evaluating them again
        // (wolf-interp#145).
        let (value, base_path) = match self.live_place(base)? {
            Some(path) => (self.read_path(&path, base.span)?, Some(path)),
            None => match self.eval(base) {
                Ok(value) => (value, None),
                Err(Signal::Unsupported(_)) => return Ok(RawTarget::Place(None)),
                Err(other) => return Err(other),
            },
        };
        let Value::Raw(ptr) = value else {
            return Ok(RawTarget::Place(if index.is_some() {
                base_path
            } else {
                None
            }));
        };
        let Some(index) = index else {
            return Ok(RawTarget::Raw(ptr));
        };
        match self.eval(&index)? {
            Value::Int(i, _) => Ok(RawTarget::Raw(ptr.offset_by(i))),
            other => unsupported(format!(
                "a raw pointer is indexed by an integer, got {}",
                other.kind()
            )),
        }
    }

    // -- the machine's own doors, used by `builtin` ------------------------

    pub(crate) fn out(&mut self, text: &str) {
        self.write_out(text);
    }

    /// The stderr half of the wolf-lang `5be3dd2` writers: live pass-through only. stderr
    /// is never part of the observation record (`[proto.record]` hashes
    /// stdout alone), so there is nothing to capture — but an embedded run
    /// (corpus walk, differ, explorer) must not scribble on the HARNESS's
    /// stderr, so the write follows the same live gate as stdout's
    /// pass-through.
    pub(crate) fn err_out(&mut self, text: &str) {
        self.err_out_bytes(text.as_bytes());
    }

    /// [`Machine::err_out`] for bytes: `eprint`'s text and, since #211, a
    /// program's `fs_write*` on descriptor 2.
    pub(crate) fn err_out_bytes(&mut self, bytes: &[u8]) {
        if self.shared.live_stdout {
            use std::io::Write;
            let mut err = std::io::stderr();
            let _ = err.write_all(bytes);
            let _ = err.flush();
        }
    }

    pub(crate) fn fault<T>(
        &mut self,
        kind: TrapKind,
        rule: Rule,
        span: Span,
        message: impl Into<String>,
    ) -> EResult<T> {
        self.trap(kind, rule, span, message, None)
    }

    /// `[mem.tier0.move.2]` for an element picked out of a VALUE: the slot's
    /// own state says it moved, and reading it traps `use-after-move` with the
    /// move site beside the use site (wolffe-lang/wolf-interp#141).
    ///
    /// A place read reaches the same trap through `resolve`, which walks the
    /// path's projections; the element reads that pick a slot out of a value
    /// they already hold — `xs[i]`, `get`/`first`/`last`, `pop`, `m[k]`,
    /// `remove`, `pairs`, `par`, a slice, a `for` — have no path to walk, so
    /// they ask the slot. `what` names the element as the read sees it.
    pub(crate) fn moved_element<T>(
        &mut self,
        what: &str,
        moved_at: Span,
        span: Span,
    ) -> EResult<T> {
        self.trap(
            TrapKind::UseAfterMove,
            Rule::UseAfterMove,
            span,
            format!("{what} was moved out and is uninitialized here"),
            Some((moved_at, format!("{what} moved here"))),
        )
    }

    pub(crate) fn keeps(&self, rule: Rule) -> bool {
        self.tracing.keeps(rule)
    }

    pub(crate) fn note(&self, rule: Rule, span: Span, detail: impl std::fmt::Display) {
        self.fire(rule, span, detail);
    }

    pub(crate) fn invoke(&mut self, target: Value, args: Vec<Value>, span: Span) -> EResult<Value> {
        self.apply(target, args, span).map(|applied| applied.value)
    }

    /// §3's edge table, for `builtin`'s stores into region data (pool slots).
    pub(crate) fn check_edge_into(
        &mut self,
        into: Option<RegionId>,
        value: &Value,
        span: Span,
        what: &str,
    ) -> EResult<()> {
        self.check_edges(into, value, span, what)
    }
}

// -- helpers ---------------------------------------------------------------

/// The first `depth` projections of a path, rendered — the place that actually
/// moved when a read of a deeper place traps.
/// The byte/element length a `^n` endpoint counts back from, when the
/// slicing target has one (`str` counts bytes, collections count
/// elements).
fn slice_len_of(target: &Value) -> Option<i128> {
    match target {
        Value::Str(s) => Some(s.len() as i128),
        _ => target.seq_slots().map(|items| items.len() as i128),
    }
}

/// The struct-pattern rules `[gram.pat.struct]` states, enforced against the
/// value's OWN shape (this machine's sema-lite depth): the path must name the
/// value's struct, and the field set must match — no unknowns, no
/// duplicates, at least one field, every field named unless `..` says
/// otherwise. Upstream these are the resolve tier's E0403 (unknown) and
/// E0814 (missing/duplicate/empty); a tree-walk has neither code, so each
/// class is refused by the name of the code that owns it, never guessed
/// past.
fn check_struct_pattern(
    path: &crate::ast::Path,
    fields: &[crate::ast::FieldPat],
    rest: bool,
    value_name: &str,
    field_names: &[String],
) -> EResult<()> {
    let want = path
        .segments
        .last()
        .map(|s| s.name.as_str())
        .unwrap_or_default();
    // A qualified value name (`Shape.Point`) answers to its last segment.
    let value_name = crate::twins::shown(value_name);
    let value_last = value_name.rsplit('.').next().unwrap_or(value_name);
    if want != value_last {
        return unsupported(format!(
            "a `{want}` pattern was given a `{value_name}` value; shape mismatches are the \
             type checker's"
        ));
    }
    if fields.is_empty() {
        return unsupported(format!(
            "a struct pattern names at least one field — ignoring every field of \
             `{value_name}` is spelled `_` ([gram.pat.struct]; the counterparty's E0814)"
        ));
    }
    for (index, field) in fields.iter().enumerate() {
        let name = &field.name.name;
        if fields[..index].iter().any(|f| f.name.name == *name) {
            return unsupported(format!(
                "`{name}` appears twice in this struct pattern — each field at most once \
                 ([gram.pat.struct]; the counterparty's E0814)"
            ));
        }
        if !field_names.iter().any(|f| f == name) {
            return unsupported(format!(
                "`{name}` is not a field of `{value_name}` — an unknown field in a struct \
                 pattern is the resolve tier's refusal ([gram.pat.struct]; the \
                 counterparty's E0403)"
            ));
        }
    }
    if !rest {
        let missing: Vec<&str> = field_names
            .iter()
            .map(String::as_str)
            .filter(|f| !fields.iter().any(|fp| fp.name.name == *f))
            .collect();
        if !missing.is_empty() {
            return unsupported(format!(
                "without `..` a struct pattern names every field of `{value_name}` — missing \
                 `{}`; ignore the rest on purpose with `..` ([gram.pat.struct]; the \
                 counterparty's E0814)",
                missing.join("`, `")
            ));
        }
    }
    Ok(())
}

/// An expression's identity for [`Machine::evaluated_place`]: its address in
/// the tree, which is stable for the one evaluation the key lives for.
fn expr_key(expr: &Expr) -> usize {
    std::ptr::from_ref(expr) as usize
}

fn prefix(path: &Path, depth: usize) -> Path {
    let mut prefix = path.clone();
    prefix.projections.truncate(depth);
    prefix
}

/// The path step an index read of `container` at `index` denotes — what
/// `project_index` projects for the same operand: a `Map` key by value, a
/// sequence position shifted under origin 1. Anything it cannot name is
/// `UnknownIndex`, which conflicts with every sibling (the sound direction).
fn element_step(container: &Value, index: &Value, origin: u8) -> Proj {
    match (container, index) {
        (Value::Map(..), key) => MapKey::of(key).map_or(Proj::UnknownIndex, Proj::Key),
        (Value::List(..) | Value::Tuple(_), Value::Int(i, _)) if origin == 1 => {
            i.checked_sub(1).map_or(Proj::UnknownIndex, Proj::Index)
        }
        (Value::List(..) | Value::Tuple(_), Value::Int(i, _)) => Proj::Index(*i),
        _ => Proj::UnknownIndex,
    }
}

/// A binary operator as the programmer wrote it. Fault messages quote source,
/// never a Rust variant name.
fn spelling(op: BinOp) -> &'static str {
    match op {
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
        BinOp::BitAnd => "&",
        BinOp::BitXor => "^",
        BinOp::BitOr => "|",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Gt => ">",
        BinOp::Le => "<=",
        BinOp::Ge => ">=",
        BinOp::Cmp => "<=>",
        BinOp::And => "&&",
        BinOp::Or => "||",
    }
}

/// Structural value equality, blind to the width an integer is carrying.
pub(crate) fn value_eq(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Int(a, _), Value::Int(b, _)) => a == b,
        (Value::Tuple(_) | Value::List(..), Value::Tuple(_) | Value::List(..)) => {
            let (Some(a), Some(b)) = (left.seq_slots(), right.seq_slots()) else {
                return false;
            };
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| value_eq(&x.value, &y.value))
        }
        (
            Value::Struct {
                name: an,
                fields: af,
                ..
            },
            Value::Struct {
                name: bn,
                fields: bf,
                ..
            },
        ) => {
            an == bn
                && af.len() == bf.len()
                && af
                    .iter()
                    .zip(bf)
                    .all(|((n, x), (m, y))| n == m && value_eq(&x.value, &y.value))
        }
        (Value::Map(a, _), Value::Map(b, _)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|((ak, av), (bk, bv))| value_eq(ak, bk) && value_eq(&av.value, &bv.value))
        }
        (Value::Error(a), Value::Error(b)) => {
            a.tag == b.tag
                && a.payload.len() == b.payload.len()
                && a.payload
                    .iter()
                    .zip(&b.payload)
                    .all(|(x, y)| value_eq(x, y))
        }
        (a, b) => a == b,
    }
}

fn qualify(module: &str, name: &str) -> String {
    if module.is_empty() {
        name.to_owned()
    } else {
        format!("{module}::{name}")
    }
}

/// Whether `decl` declares no result or `-> ()`: a unit fn.
fn returns_unit(decl: &FnDecl) -> bool {
    match &decl.ret {
        None => true,
        Some(ret) => {
            ret.row.is_none() && matches!(&*ret.ty.kind, TypeKind::Tuple(parts) if parts.is_empty())
        }
    }
}

/// Whether an `if` whose `else` is `otherwise` belongs to a chain that ends
/// without an `else` — `[type.unit.context]`'s "every block of an `if … else
/// if …` chain that ends without one".
fn ends_without_else(otherwise: Option<&Expr>) -> bool {
    match otherwise {
        None => true,
        Some(other) => match &*other.if_chain_branch().kind {
            ExprKind::If { otherwise, .. } => ends_without_else(otherwise.as_ref()),
            _ => false,
        },
    }
}

fn split_qualified(qualified: &str) -> (String, String) {
    match qualified.split_once("::") {
        Some((module, name)) => (module.to_owned(), name.to_owned()),
        None => (String::new(), qualified.to_owned()),
    }
}

/// The spellings a primitive value's type may register an `impl` under
/// (wolf-interp#34, upstream #119): `impl Text for int` mangles the
/// prim's spelling exactly as a nominal's, so the lookup tries the
/// language-default alias first where the value carries it (`int` IS i64,
/// `uint` IS u64), then the width name. A *literal* stays its
/// `[arith.literal.default]` i32 and binds no alias — `Text.text(7)` is
/// the leg prim_impl.lu's own header leaves with the implementing
/// campaign, on both machines.
fn prim_type_names(value: &Value) -> Vec<String> {
    match value {
        Value::Int(_, ty) => {
            let width = ty.name();
            if ty.literal {
                return vec![width];
            }
            match width.as_str() {
                "i64" => vec!["int".to_owned(), width],
                "u64" => vec!["uint".to_owned(), width],
                _ => vec![width],
            }
        }
        Value::Float(_) => vec!["float".to_owned(), "f64".to_owned()],
        Value::Str(_) => vec!["str".to_owned()],
        Value::Bool(_) => vec!["bool".to_owned()],
        _ => Vec::new(),
    }
}

/// Are values of this shape `Copy` (`[mem.tier0.move.3]`: "POD-shaped types
/// only")?
///
/// Scalars and `str` are; aggregates are not. `str` is the judgement call: it
/// owns bytes, but wolf strings are immutable views and treating them as
/// non-`Copy` would make the dynamic machine *stricter* than the compiler,
/// which is the one direction the sprint forbids.
///
/// The Tier-1/2 granules split: `handle` is `Copy`-shaped — spec/02 Appendix A
/// annotates `var cur = hs[0]` with `[mem.tier0.move.3]` — while region values
/// are affine by `[mem.region.create.2]`, and `shared`/`weak`/pool references
/// carry ownership that a silent duplicate would forge.
/// The first slot under `value` that was moved out, depth first in storage
/// order: its steps below `value` and its move site (wolf-interp#143). A
/// moved slot's own contents are not searched — the slot is the part.
///
/// A list that never lost a part is passed over by its own mark
/// ([`value::ListItems::gap`]). A debug build searches it all the same and
/// checks that the mark told the truth.
fn moved_part(value: &Value) -> Option<(Vec<Proj>, Span)> {
    fn visit(step: Proj, slot: &Slot, steps: &mut Vec<Proj>, trust: bool) -> Option<Span> {
        steps.push(step);
        let found = match slot.state {
            SlotState::Moved(at) => Some(at),
            SlotState::Live => walk(&slot.value, steps, trust),
        };
        if found.is_none() {
            steps.pop();
        }
        found
    }
    fn walk(value: &Value, steps: &mut Vec<Proj>, trust: bool) -> Option<Span> {
        if let Value::List(items, _, _) = value {
            if trust && !items.gap {
                return None;
            }
            #[cfg(test)]
            if trust {
                use slot::cost::SEARCHED;
                SEARCHED.set(SEARCHED.get() + items.len());
            }
        }
        if let Some(slots) = value.seq_slots() {
            return slots.iter().enumerate().find_map(|(i, slot)| {
                let index = i128::try_from(i).unwrap_or(i128::MAX);
                visit(Proj::Index(index), slot, steps, trust)
            });
        }
        match value {
            Value::Struct { fields, .. } => fields
                .iter()
                .find_map(|(name, slot)| visit(Proj::Field(name.clone()), slot, steps, trust)),
            Value::Map(pairs, _) => pairs
                .iter()
                .find_map(|(key, slot)| visit(Proj::Key(MapKey::of(key)?), slot, steps, trust)),
            _ => None,
        }
    }
    let search = |trust| {
        let mut steps = Vec::new();
        walk(value, &mut steps, trust).map(|at| (steps, at))
    };
    let found = search(true);
    debug_assert_eq!(
        found,
        search(false),
        "a list lost a part and was not marked"
    );
    found
}

/// `[mem.region.scalar]` (wolf-lang#824, wolf-lang#816, #801, #822; #276,
/// wolf-interp#271): a value that reaches no storage — a scalar, unit, and a
/// tuple, struct or enum value made only of them, at any depth. An adapter
/// of a scalar is that scalar here (the cast retypes nothing). A `str`
/// (its bytes live in the region that built them, `[mem.region.escape]`), a
/// container, and anything reference-shaped is storage. Read off the value:
/// a variant without a payload reaches nothing whatever its enum's other
/// variants carry — never looser than the static rule's soundness, since a
/// value with no storage cannot dangle.
pub(crate) fn scalar_only(value: &Value) -> bool {
    match value {
        Value::Unit
        | Value::Bool(_)
        | Value::Int(..)
        | Value::Float(_)
        | Value::Char(_)
        | Value::Byte(_) => true,
        Value::Tuple(slots) => slots.iter().all(|slot| scalar_only(&slot.value)),
        Value::Struct { fields, .. } => fields_scalar_only(fields),
        Value::Error(err) if err.enum_variant => err.payload.iter().all(scalar_only),
        _ => false,
    }
}

/// Whether a store's operand is spelled `copy e` (parentheses aside).
fn is_copy_syntax(expr: &Expr) -> bool {
    let mut syntax = expr;
    while let ExprKind::Group(inner) = &*syntax.kind {
        syntax = inner;
    }
    matches!(&*syntax.kind, ExprKind::Unary { op: UnOp::Copy, .. })
}

/// [`scalar_only`] over a struct's fields.
fn fields_scalar_only(fields: &[(String, Slot)]) -> bool {
    fields.iter().all(|(_, slot)| scalar_only(&slot.value))
}

/// Whether `value` reaches a `List` or `Map` homed outside `ambient` — the
/// one case a plain store's copy must rebuild ([`Machine::plain_store_copy`]).
/// A list of scalars is one buffer: its items are never walked.
fn reaches_container_outside(value: &Value, ambient: RegionId) -> bool {
    match value {
        Value::List(items, elem, home) => {
            home.is_some_and(|home| home != ambient)
                || (elem.is_none()
                    && items
                        .items
                        .iter()
                        .any(|slot| reaches_container_outside(&slot.value, ambient)))
        }
        Value::Map(entries, home) => {
            home.is_some_and(|home| home != ambient)
                || entries
                    .iter()
                    .any(|(_, slot)| reaches_container_outside(&slot.value, ambient))
        }
        Value::Struct { fields, .. } => fields
            .iter()
            .any(|(_, slot)| reaches_container_outside(&slot.value, ambient)),
        Value::Tuple(slots) => slots
            .iter()
            .any(|slot| reaches_container_outside(&slot.value, ambient)),
        Value::Error(err) => err
            .payload
            .iter()
            .any(|part| reaches_container_outside(part, ambient)),
        _ => false,
    }
}

fn is_copy(value: &Value) -> bool {
    matches!(
        value,
        Value::Unit
            | Value::Bool(_)
            // A `char` is a copy value in the tier-0 move discipline exactly
            // as `int` is: `[type.char]` rules it a Unicode SCALAR (i32-shaped at every
            // tier, ordered by scalar value), and nothing in `[type.char]`
            // makes it move-only. Measured at 0.1.16: `d = c` then `{c}`
            // trapped use-after-move while the compiler printed the char
            // twice — wolf-interp#50, the permissive-direction divergence.
            | Value::Char(_)
            // A `byte` is a copy value for the same reason and by the same
            // clause: the `byte` ruling makes it an 8-bit unsigned SCALAR modelled on
            // `[type.char]`, "an `i8`-shaped storage cell at every tier",
            // and nothing in `[type.byte]` makes it move-only. It is
            // wolf-interp#50's shape one type over, caught the day the type
            // landed rather than a release later: `let b = a` then `{a}`
            // trapped use-after-move here while the compiler prints the
            // octet twice — the permissive direction reversed, which is the
            // one this machine must never take on its own.
            | Value::Byte(_)
            | Value::Int(..)
            | Value::Float(_)
            | Value::Str(_)
            | Value::Range { .. }
            | Value::Fn(_)
            | Value::Module(_)
            | Value::Builtin(_)
            | Value::Handle(_)
            // `[mem.unsafe.raw.1]`: "copies of raw pointers are unrestricted".
            // A copy shares the tag — no retag, no obligation, which is the
            // whole of "simpler than safe".
            | Value::Raw(_)
            // The concurrency granules are reference-shaped ids into the
            // scheduler: scope handles are passable capabilities,
            // channels and Mutexes are `sync`-shaped and share, proc handles
            // name a failure domain, durations are plain data (spec/03).
            | Value::Scope(_)
            | Value::Chan(_)
            | Value::MutexRef(_)
            | Value::Proc(_)
            | Value::Duration(_)
    )
}

/// `[type.int.not]` (#212): the bitwise complement of `v` at `ty`'s width.
/// A signed width's is `-v - 1`; an unsigned width's is `max - v`; both
/// stay inside the type's range, so no mode (checked, wrapping,
/// saturating) has anything to do. An unconstrained literal is
/// complemented at the machine's signed computing width and stays a
/// literal: where it meets an unsigned type its two's-complement bits are
/// the complement there (`x & !0xfff`), and an annotated binding adopts it
/// first ([`Machine::complement_adopt`]).
fn int_complement(v: i128, ty: IntTy) -> i128 {
    if ty.literal || ty.signed {
        -v - 1
    } else {
        ty.range().1 - v
    }
}

/// `[type.int.not]` (#212): a literal operand adopts the type its context
/// expects FIRST, then complements — so `const MASK: u32 = !0xfff` is
/// `0xffff_f000`, not the literal `-4096` the machine's computing width
/// holds. The evaluator has no expected type at the `!`, so the binding
/// that annotates one re-reads its complemented literal at that width: the
/// two's-complement bits of `-v - 1` at an unsigned width ARE `max - v`.
/// Only a complement (through parentheses) is re-read; any other negative
/// literal keeps the binding's range check.
fn complement_adopt(init: &Expr, value: Value, ty: Option<&Type>) -> Value {
    let mut inner = init;
    while let ExprKind::Group(e) = &*inner.kind {
        inner = e;
    }
    let ExprKind::Unary { op: UnOp::Not, .. } = &*inner.kind else {
        return value;
    };
    match (value, ty.and_then(int_of_type)) {
        (Value::Int(v, lit), Some(named))
            if lit.literal && !named.signed && named.bits < 127 && v < 0 =>
        {
            Value::Int(v.rem_euclid(1i128 << named.bits), named)
        }
        (value, _) => value,
    }
}

/// A compound-assignment operator's binary operator.
fn assign_binop(op: AssignOp) -> BinOp {
    match op {
        AssignOp::Assign | AssignOp::Add => BinOp::Add,
        AssignOp::Sub => BinOp::Sub,
        AssignOp::Mul => BinOp::Mul,
        AssignOp::Div => BinOp::Div,
        AssignOp::Rem => BinOp::Rem,
        AssignOp::BitAnd => BinOp::BitAnd,
        AssignOp::BitOr => BinOp::BitOr,
        AssignOp::BitXor => BinOp::BitXor,
        AssignOp::Shl => BinOp::Shl,
        AssignOp::Shr => BinOp::Shr,
    }
}

/// A raw pointer's pointee size in bytes, signedness and class — `*u8` is
/// `(1, false, Width)`, `*int` is `(8, true, Platform)`. What `p[i]`
/// addresses, what `assume noalias` compares (`[mem.unsafe.raw.2]` asserts
/// about *ranges*), and whether the volatile and atomic methods admit it.
fn pointee(ty: &Type) -> (usize, bool, prov::Pointee) {
    // Only a plain path names a pointee class; `**T`, a tuple or a wrapper
    // is `Other`, whatever its last segment says.
    let kind = match &*ty.kind {
        TypeKind::Path { args, .. } if args.is_empty() => prov::Pointee::of_name(&type_name(ty)),
        _ => prov::Pointee::Other,
    };
    let name = type_name(ty);
    match IntTy::named(&name) {
        Some(int) => ((int.bits / 8).max(1) as usize, int.signed, kind),
        // An unknown pointee is one byte: the conservative choice, since a
        // narrower range can only *miss* an overlap, never invent one.
        None => (1, false, kind),
    }
}

/// The last segment of a type's path — `pool(Node)`'s `Node`, `Pool[Node]`'s.
fn type_name(ty: &Type) -> String {
    match &*ty.kind {
        TypeKind::Path { path, .. } => path
            .segments
            .last()
            .map(|segment| segment.name.clone())
            .unwrap_or_default(),
        TypeKind::Prefixed { ty, .. }
        | TypeKind::ErrorUnion(ty)
        | TypeKind::Fallible { ty, .. } => type_name(ty),
        _ => "_".to_owned(),
    }
}

/// The `wrapping`/`saturating` mode a wrapper name spells, if either.
fn arith_mode_named(name: &str) -> Option<ArithMode> {
    match name {
        "wrapping" => Some(ArithMode::Wrapping),
        "saturating" => Some(ArithMode::Saturating),
        _ => None,
    }
}

/// The operators an integer term is formed of: the arithmetic and bitwise
/// ones, every one of which takes two operands of one type and answers it.
fn is_int_term_op(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Rem
            | BinOp::Shl
            | BinOp::Shr
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::BitXor
    )
}

/// Whether `expr` (through `(…)` groups) is an integer term — an operator
/// [`is_int_term_op`] names — the shape a declared integer context reaches
/// into ([`Machine::eval_int_expected`]). A bare literal, a call or a name
/// is not: each keeps the path it always took.
fn is_int_term(expr: &Expr) -> bool {
    match &*expr.kind {
        ExprKind::Group(inner) => is_int_term(inner),
        ExprKind::Binary { op, .. } => is_int_term_op(*op),
        _ => false,
    }
}

/// A literal, a term ([`is_int_term`]), or the `-` or `!` of an operand,
/// through `(…)` groups: every shape a literal takes its context through.
fn is_literal_shaped(expr: &Expr) -> bool {
    match &*expr.kind {
        ExprKind::Group(inner) => is_literal_shaped(inner),
        ExprKind::Int(_)
        | ExprKind::Unary {
            op: UnOp::Neg | UnOp::Not,
            ..
        } => true,
        _ => is_int_term(expr),
    }
}

/// [`is_int_term`]'s float twin: an arithmetic term (through `(…)` groups),
/// the shape a declared float parameter reaches into
/// ([`Machine::eval_float_expected`]; wolf-interp#256). A bare literal keeps
/// its own adoption at the parameter, and a name or a call is no term. The
/// negation of a zero literal is one: `-0` is `-0.0` there, and an integer
/// `-0` converted at the parameter has lost its sign.
fn is_float_term(expr: &Expr) -> bool {
    match &*expr.kind {
        ExprKind::Group(inner) => is_float_term(inner),
        ExprKind::Unary {
            op: UnOp::Neg,
            operand,
        } => is_int_literal(operand),
        ExprKind::Binary { op, .. } => matches!(
            op,
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
        ),
        _ => false,
    }
}

/// An integer literal, through `(…)` groups.
fn is_int_literal(expr: &Expr) -> bool {
    match &*expr.kind {
        ExprKind::Group(inner) => is_int_literal(inner),
        ExprKind::Int(_) => true,
        _ => false,
    }
}

/// What a declared parameter type makes of a literal term written as its
/// argument (wolf-interp#256, `[type.numlit.propagate]`).
fn arg_context(ty: &Type) -> ArgContext {
    if float_ty_name(ty).is_some() {
        ArgContext::Float
    } else if let Some(int) = int_of_type(ty) {
        ArgContext::Int(int)
    } else {
        ArgContext::None
    }
}

/// The integer type a type annotation names, when it names one: a bare
/// width name (`i32`, `u64`, `int`…) or a `wrapping[uN]`/`saturating[uN]`
/// wrapper — the wrapper resolves in every position a bare width does
/// (#43, mirroring wolf-lang#132's container-element ruling; a bare
/// `wrapping` with no argument wraps the `int` default, as `coerce`
/// always read it).
fn int_of_type(ty: &Type) -> Option<IntTy> {
    match &*ty.kind {
        TypeKind::Path { path, args } => {
            let name = path.segments.last().map_or("", |s| s.name.as_str());
            if let Some(mode) = arith_mode_named(name) {
                let inner = args.iter().find_map(|arg| match arg {
                    TypeArg::Type(inner) => int_of_type(inner),
                    TypeArg::Expr(_) => None,
                });
                return Some(inner.unwrap_or(IntTy::INT).with_mode(mode));
            }
            IntTy::named(name)
        }
        _ => None,
    }
}

/// [`int_of_type`]'s value-position twin: the integer type a value-position
/// type SPELLING names. `e[…]` is one production and type-vs-value is
/// sema's call, so `List[i32]`'s element annotation arrives as a
/// value-position path and `List[wrapping[u64]]`'s as a value-position
/// bracket apply (#43); the prefix-keyword forms arrive as real types.
fn int_of_type_spelling(expr: &Expr) -> Option<IntTy> {
    match &*expr.kind {
        ExprKind::Path(path) if path.is_single() => IntTy::named(path.segments[0].name.as_str()),
        ExprKind::BracketApply { base, args, .. } => {
            let ExprKind::Path(path) = &*base.kind else {
                return None;
            };
            let mode = arith_mode_named(path.segments.last().map_or("", |s| s.name.as_str()))?;
            let [arg] = &args[..] else { return None };
            let inner = match arg {
                IndexArg::Type(ty) => int_of_type(ty),
                IndexArg::Value(arg) => int_of_type_spelling(&arg.expr),
            };
            Some(inner.unwrap_or(IntTy::INT).with_mode(mode))
        }
        _ => None,
    }
}

/// [`int_of_type`]'s ELEMENT twin: the container-element type a declared type
/// names, `byte` included (lupin 0.1.26, wolf-interp#62).
///
/// A `byte` is not an integer type (`[type.byte]`), so [`int_of_type`] cannot
/// answer for it — and until this existed, `List[byte]()` carried the same
/// `None` element context as a bare `List()`, which is exactly why
/// `push(256)` stored 256.
fn elem_of_type(ty: &Type) -> Option<ElemTy> {
    if let TypeKind::Path { path, args } = &*ty.kind
        && args.is_empty()
        && path.segments.last().is_some_and(|s| s.name == "byte")
    {
        return Some(ElemTy::Byte);
    }
    int_of_type(ty).map(ElemTy::Int)
}

/// [`elem_of_type`]'s value-position twin, for the `List[byte]` spelling that
/// `[gram.amb.brackets]` delivers as an ordinary expression argument.
fn elem_of_type_spelling(expr: &Expr) -> Option<ElemTy> {
    if let ExprKind::Path(path) = &*expr.kind
        && path.is_single()
        && path.segments[0].name == "byte"
    {
        return Some(ElemTy::Byte);
    }
    int_of_type_spelling(expr).map(ElemTy::Int)
}

/// `List[i32]()` — the element checking context on a `List` constructor's
/// callee, read off the syntax (issue #21): `eval_bracket` erases bracket
/// type arguments from values, so this is where the annotation survives.
fn list_elem_of(callee: &Expr) -> Option<ElemTy> {
    if let ExprKind::BracketApply { base, args, .. } = &*callee.kind
        && let ExprKind::Path(path) = &*base.kind
        && path.segments.last().is_some_and(|s| s.name == "List")
        && let [arg] = &args[..]
    {
        return match arg {
            IndexArg::Type(ty) => elem_of_type(ty),
            IndexArg::Value(arg) => elem_of_type_spelling(&arg.expr),
        };
    }
    None
}

/// The runtime half of the numeric-literal operator bridge (`[type.numlit.propagate]`): an
/// integer LITERAL meeting a float operand adopts that float's type, so the
/// operator runs as float arithmetic. Adoption is literal-only — a concrete int
/// VALUE (`ty.literal == false`) is left untouched so the mixed-operand refusal
/// still fires (`[type.numlit.value]`).
/// Is this expression syntactically `<receiver>.bytes()` — a zero-argument
/// `bytes` method call, the one shape `[mem.str.view]` speaks about?
///
/// Syntactic on purpose: the clause's rule is about the POSITION a call sits
/// in, and the position is a fact about the tree, not about the value that
/// comes back. A receiver that turns out not to be a `str` simply never
/// reaches the `bytes` arm and the recorded span is never asked about.
fn is_byte_view_call(expr: &Expr) -> bool {
    let ExprKind::Call { callee, args } = &*expr.kind else {
        return false;
    };
    if !args.is_empty() {
        return false;
    }
    // Two shapes reach `eval_method`, because `[gram.item.use]`'s `path`
    // production swallows the dots: `(mut xs).bytes()` arrives as a `Member`,
    // and the ordinary `s.bytes()` as a multi-segment `Path` whose last
    // segment is the method. `method_split` tells them apart with the local
    // scope in hand; this test needs only the name, so it reads both.
    match &*callee.kind {
        ExprKind::Member {
            member: Member::Named(name),
            ..
        } => name.name == "bytes",
        ExprKind::Path(path) => {
            path.segments.len() >= 2
                && path
                    .segments
                    .last()
                    .is_some_and(|last| last.name == "bytes")
        }
        _ => false,
    }
}

/// `[type.byte.cast]`'s widening, applied where `[type.byte.op]` says an
/// operator reads its operands: a `byte` becomes the `int` its octet names,
/// by ZERO-extension (the domain has no negatives, so `200 as byte as int` is
/// `200` and never `-56`). Everything else passes through untouched.
///
/// It lands on `IntTy::INT` rather than on a literal deliberately: the clause
/// says a `{integer}` literal beside a byte operand adopts `int`, and that
/// falls out of `[arith.literal.default]`'s "an unconstrained literal adopts
/// the other operand's type" once the byte has one.
fn widen_byte(value: Value) -> Value {
    match value {
        Value::Byte(b) => Value::Int(i128::from(b), IntTy::INT),
        other => other,
    }
}

/// `[type.int.shift]`'s `x << n` on a plain integer: `x * 2^n`, or `None`
/// when the count is negative or the product leaves the `i128` this machine
/// computes in (the operand's own type is the caller's `checked`). The
/// product fits exactly when the round trip returns `x` — the clause's own
/// cost sentence — and `0 << n` is 0 for every count.
pub(crate) fn shift_value_left(x: i128, n: i128) -> Option<i128> {
    if n < 0 {
        return None;
    }
    if x == 0 {
        return Some(0);
    }
    let n = u32::try_from(n).ok().filter(|n| *n < 128)?;
    let shifted = x << n;
    (shifted >> n == x).then_some(shifted)
}

/// `[type.int.shift]`'s `x >> n` on a plain integer: the floor of `x / 2^n`,
/// or `None` for a negative count. Every bit has left at 128 or more: 0, or
/// -1 for a negative `x`.
pub(crate) fn shift_value_right(x: i128, n: i128) -> Option<i128> {
    if n < 0 {
        return None;
    }
    Some(match u32::try_from(n).ok().filter(|n| *n < 128) {
        Some(n) => x >> n,
        None if x < 0 => -1,
        None => 0,
    })
}

fn adopt_numeric(left: Value, right: Value) -> (Value, Value) {
    match (left, right) {
        (Value::Float(f), Value::Int(v, t)) if t.literal => {
            (Value::Float(f), Value::Float(v as f64))
        }
        (Value::Int(v, t), Value::Float(f)) if t.literal => {
            (Value::Float(v as f64), Value::Float(f))
        }
        (left, right) => (left, right),
    }
}

/// The float type a declared type names (`f32`/`f64`), or `None`. The value-
/// position twin of [`int_of_type`] for the numeric-literal float expectation.
fn float_ty_name(ty: &Type) -> Option<&str> {
    match &*ty.kind {
        TypeKind::Path { path, .. } => match path.segments.last().map(|s| s.name.as_str()) {
            Some(name @ ("f32" | "f64")) => Some(name),
            _ => None,
        },
        _ => None,
    }
}

/// Applies a declared type to a value: the checking context sema-lite provides.
fn coerce(value: Value, ty: Option<&Type>) -> Value {
    let Some(ty) = ty else { return value };
    match (&*ty.kind, value) {
        // A `List[T]` annotation stamps the element checking context onto an
        // untagged container (issue #21) — `var l: List[i32] = …`, and the
        // declared type of a `mut`/`take` parameter.
        (TypeKind::Path { path, args }, Value::List(items, None, home))
            if path.segments.last().is_some_and(|s| s.name == "List") =>
        {
            let elem = args.iter().find_map(|arg| match arg {
                TypeArg::Type(inner) => elem_of_type(inner),
                TypeArg::Expr(_) => None,
            });
            Value::List(items, elem, home)
        }
        (TypeKind::Path { .. }, Value::Int(v, current)) => {
            // `[type.numlit.adopt]`: an integer LITERAL satisfies a float
            // expectation — `let x: f64 = 0` binds `0.0`, lossless because the
            // literal denotes an exact value. Literal-only: a concrete int VALUE
            // is left alone here (`[type.numlit.value]` refuses it at the
            // binding). One-directional — this never runs for a `{float}`
            // literal, which stays a float below.
            if current.literal && float_ty_name(ty).is_some() {
                return Value::Float(v as f64);
            }
            // `int_of_type` reads bare width names AND the wrapping/
            // saturating wrappers (its doc says how a bare wrapper reads);
            // an annotation naming neither leaves the value's type alone.
            match int_of_type(ty) {
                Some(named) => Value::Int(v, named),
                None => Value::Int(v, current),
            }
        }
        (TypeKind::Path { path, .. }, Value::Float(v)) => {
            let _ = path;
            Value::Float(v)
        }
        (TypeKind::ErrorUnion(inner), value) => coerce(value, Some(inner)),
        // `T ! {row}` checks the ok payload against `T`; an error value is
        // already row-shaped and passes through untouched.
        (TypeKind::Fallible { ty: inner, .. }, value) => match value {
            Value::Error(_) => value,
            value => coerce(value, Some(inner)),
        },
        (_, value) => value,
    }
}

fn parse_int(text: &str) -> EResult<i128> {
    let cleaned: String = text.chars().filter(|c| *c != '_').collect();
    let (radix, digits) = if let Some(rest) = cleaned.strip_prefix("0x") {
        (16, rest)
    } else if let Some(rest) = cleaned.strip_prefix("0o") {
        (8, rest)
    } else if let Some(rest) = cleaned.strip_prefix("0b") {
        (2, rest)
    } else {
        (10, cleaned.as_str())
    };
    i128::from_str_radix(digits, radix)
        .map_err(|_| Signal::Unsupported(format!("integer literal `{text}` does not fit in i128")))
}

fn parse_float(text: &str) -> EResult<f64> {
    let cleaned: String = text.chars().filter(|c| *c != '_').collect();
    cleaned
        .parse()
        .map_err(|_| Signal::Unsupported(format!("float literal `{text}` does not parse")))
}

/// Runs one program from source, with no filesystem module graph.
///
/// # Errors
///
/// The load error, when the source does not lex or parse.
pub fn run_source(name: &str, source: &str) -> Result<Run, crate::sema::LoadError> {
    let program = crate::sema::load_source(name, source)?;
    Ok(Machine::new(&program).run())
}

/// As [`run_source`], with a schedule seed and a trace filter — what the `859df403`
/// determinism tests replay (`[conc.det.seed]`).
///
/// # Errors
///
/// The load error, when the source does not lex or parse.
pub fn run_source_seeded(
    name: &str,
    source: &str,
    seed: Option<u64>,
    trace: Trace,
) -> Result<Run, crate::sema::LoadError> {
    let program = crate::sema::load_source(name, source)?;
    Ok(Machine::with_seed(&program, seed).tracing(trace).run())
}

#[cfg(test)]
mod hidden_ub;
#[cfg(test)]
mod long_regions;
#[cfg(test)]
mod quiet_trace;
#[cfg(test)]
mod shared_definitions;
#[cfg(test)]
mod shared_lists;
#[cfg(test)]
mod tests;

/// `[type.method.home]`'s candidate rule at a tree walk's depth: the first
/// parameter is spelled with the receiver's type constructor, and a CONCRETE
/// element type argument — one that is not the function's own generic — agrees
/// with the element the receiver holds (`sum(xs: List[int])` on a `List[str]`
/// does not fit). An empty receiver holds no element to read, so that half
/// cannot refuse, which is the permissive direction.
fn first_param_fits(
    ty: &crate::ast::Type,
    ctor: &str,
    generics: &[&str],
    receiver: &Value,
) -> bool {
    let crate::ast::TypeKind::Path { path, args } = &*ty.kind else {
        return false;
    };
    if path.segments.last().map(|segment| segment.name.as_str()) != Some(ctor) {
        return false;
    }
    let Value::List(items, _, _) = receiver else {
        return true;
    };
    let (Some(crate::ast::TypeArg::Type(elem)), Some(first)) = (args.first(), items.first()) else {
        return true;
    };
    let crate::ast::TypeKind::Path {
        path: elem_path,
        args: elem_args,
    } = &*elem.kind
    else {
        return true;
    };
    let [segment] = elem_path.segments.as_slice() else {
        return true;
    };
    let spelled = segment.name.as_str();
    if !elem_args.is_empty() || generics.contains(&spelled) {
        return true;
    }
    let held = prim_type_names(&first.value);
    held.is_empty()
        || held.iter().any(|name| {
            name == spelled
                || (spelled == "int" && name == "i64")
                || (spelled == "uint" && name == "u64")
        })
}
