//! Places, paths, and dynamic exclusivity.
//!
//! `[mem.model.place]`:
//!
//! > A **place** is a storage location denoted by a **path**: a base binding
//! > followed by field/index projections (`a.x.y`, `xs[i]`). Paths are
//! > field-granular: `a.x` and `a.y` are disjoint places.
//! > `[mem.model.path.disjoint]` Two paths conflict iff one is a prefix of the
//! > other (after identical projections); otherwise they are disjoint.
//!
//! That clause is implemented literally in [`Path::conflicts_with`], and it is
//! the *only* place disjointness is decided — the exclusivity check, the
//! borrow check and the argument check all call it. `f(mut a.x, mut a.y)` is
//! legal and `f(mut a, mut a.x)` is not, for the one reason the clause gives.
//!
//! Exclusivity itself (`[mem.tier0.excl.1]`) is a *set of held accesses* rather
//! than a per-slot counter, because the unit of the rule is a path and paths
//! are not slots: `a.x` and `a` are different paths over the same storage. The
//! set is a stack — accesses are pushed for a call's extent or a borrow's
//! extent and popped when it ends — so the check is "does this new access
//! conflict with anything still held", which is the clause read aloud.

use std::fmt;

use super::value::{HandleValue, IntTy, Value};
use crate::diag::Span;

/// A `Map` key as a place step — one of the four `[type.map.key]` admits
/// (`str`, `int`, `char`, `bool`), compared by value: two `str` keys are one
/// key when their bytes are, two `int`/`char`/`bool` keys when their values
/// are. Until is46 a key was its RENDERING (`Key(String)`), which was
/// faithful for `str` alone: an `int` key never reached here (the place
/// walk projected it as an ordinal `Index`, so `squares[i] = …` "did not
/// denote a place"), and a `char` or `bool` key rendered on the way in and
/// compared against the stored `Value` on the way out — every read missed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapKey {
    Str(String),
    Int(i128),
    Char(char),
    Bool(bool),
}

impl MapKey {
    /// The key a value is, when it is one of the four.
    #[must_use]
    pub fn of(value: &Value) -> Option<MapKey> {
        match value {
            Value::Str(s) => Some(MapKey::Str(s.text.clone())),
            Value::Int(i, _) => Some(MapKey::Int(*i)),
            Value::Char(c) => Some(MapKey::Char(*c)),
            Value::Bool(b) => Some(MapKey::Bool(*b)),
            _ => None,
        }
    }

    /// The value an entry stores for this key — what `pairs()` hands back.
    #[must_use]
    pub fn to_value(&self) -> Value {
        match self {
            MapKey::Str(s) => Value::Str(super::value::Str::new(s.clone())),
            MapKey::Int(i) => Value::Int(*i, IntTy::INT),
            MapKey::Char(c) => Value::Char(*c),
            MapKey::Bool(b) => Value::Bool(*b),
        }
    }

    /// Does this key name the entry stored under `key`?
    #[must_use]
    pub fn names(&self, key: &Value) -> bool {
        MapKey::of(key).as_ref() == Some(self)
    }
}

impl fmt::Display for MapKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MapKey::Str(s) => write!(f, "{s:?}"),
            MapKey::Int(i) => write!(f, "{i}"),
            MapKey::Char(c) => write!(f, "{c:?}"),
            MapKey::Bool(b) => write!(f, "{b}"),
        }
    }
}

/// One projection step of a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Proj {
    Field(String),
    /// A constant index. A *dynamic* index whose value the machine knows is
    /// recorded here too — at run time every index is constant.
    Index(i128),
    /// A map key, by value ([`MapKey`]): two keys are the same place iff
    /// they are the same key.
    Key(MapKey),
    /// A pool slot, including its owning pool and generation. Never a Map key.
    Pool(HandleValue),
    /// An index the machine could not reduce to a constant (a key expression
    /// with no evaluated value). Conservatively conflicts with every sibling
    /// index, which keeps the check sound in the only direction that matters.
    UnknownIndex,
}

impl fmt::Display for Proj {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Proj::Field(name) => write!(f, ".{name}"),
            Proj::Index(i) => write!(f, "[{i}]"),
            Proj::Key(key) => write!(f, "[{key}]"),
            Proj::Pool(h) => write!(f, "[pool#{}:{}@{}]", h.pool, h.index, h.generation),
            Proj::UnknownIndex => f.write_str("[?]"),
        }
    }
}

impl Proj {
    /// Whether two projection steps *may* denote the same storage.
    fn may_equal(&self, other: &Proj) -> bool {
        match (self, other) {
            (Proj::Field(a), Proj::Field(b)) => a == b,
            (Proj::Index(a), Proj::Index(b)) => a == b,
            (Proj::Key(a), Proj::Key(b)) => a == b,
            (Proj::Pool(a), Proj::Pool(b)) => a == b,
            (Proj::UnknownIndex, Proj::Pool(_)) | (Proj::Pool(_), Proj::UnknownIndex) => true,
            (Proj::UnknownIndex, Proj::Index(_) | Proj::Key(_) | Proj::UnknownIndex)
            | (Proj::Index(_) | Proj::Key(_), Proj::UnknownIndex) => true,
            _ => false,
        }
    }
}

/// A path: a base binding plus projections (`[mem.model.place]`).
///
/// The base is `(frame, name)` rather than a name alone, because two
/// activations of the same function have distinct locals and a recursive call
/// must not look like an exclusivity violation against its own caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    pub frame: usize,
    pub base: String,
    pub projections: Vec<Proj>,
}

impl Path {
    #[must_use]
    pub fn local(frame: usize, base: impl Into<String>) -> Path {
        Path {
            frame,
            base: base.into(),
            projections: Vec::new(),
        }
    }

    #[must_use]
    pub fn project(mut self, step: Proj) -> Path {
        self.projections.push(step);
        self
    }

    /// `[mem.model.path.disjoint]`, verbatim: two paths conflict iff one is a
    /// prefix of the other after identical projections.
    #[must_use]
    pub fn conflicts_with(&self, other: &Path) -> bool {
        if self.frame != other.frame || self.base != other.base {
            return false;
        }
        let shared = self.projections.len().min(other.projections.len());
        for i in 0..shared {
            if !self.projections[i].may_equal(&other.projections[i]) {
                // The paths diverge at step `i`: disjoint places.
                return false;
            }
        }
        // No divergence: the shorter is a prefix of the longer (or they are
        // equal). Either way, one contains the other.
        true
    }
}

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.base)?;
        for step in &self.projections {
            write!(f, "{step}")?;
        }
        Ok(())
    }
}

/// How a path is being touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// `read` passing and ordinary reads: several may coexist.
    Shared,
    /// `mut` passing, `&mut`, and writes: exclusive.
    Exclusive,
}

impl fmt::Display for Access {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Access::Shared => "read",
            Access::Exclusive => "mut",
        })
    }
}

/// One argument list's identity while it is being evaluated — what tells a
/// `mut` claim's own call apart from a nested one (ruling #17).
pub type CallId = u64;

/// Why an access is held open — the detail a conflict trap names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldWhy {
    /// A call argument's extent (`mut`/`read` passing).
    Call,
    /// A `mut` argument's claim while the rest of its call's arguments are
    /// still being evaluated: the maintainer's ruling #17 (2026-09-30) — "a
    /// `mut` argument's claim takes effect when the call is entered, not when
    /// its argument is evaluated". Until [`AccessSet::enter_call`] it meets
    /// a write, a move, a claim, a lend into its own call and a local borrow
    /// ([`Reach`]), and no read; then it is [`HeldWhy::Call`].
    Pending(CallId),
    /// A local borrow binding's extent.
    Borrow,
    /// D40: `for x in xs` holds a read claim on the container for the
    /// loop's whole extent, so a mut use inside the body is the
    /// `exclusivity` trap (`[conf.trap.map]`'s E1013 row) at the mutation.
    Iteration,
}

/// An access held open for some extent: a call's, a borrow binding's, or a
/// `for` loop's (D40).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub path: Path,
    pub access: Access,
    /// Where the access was taken — the second span a fault prints.
    pub span: Span,
    /// What holds it — decides the story a conflict trap tells.
    pub why: HeldWhy,
}

/// What a new access is, as far as a PENDING claim is concerned (ruling
/// #17). A claim that has taken effect meets every conflicting access the way
/// `[mem.tier0.excl.1]` says, whatever this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// An ordinary access. A shared one is a read that ends before the call —
    /// a `Copy` value, an operand, a header or member read, a whole read, a
    /// nested call's own argument — and meets no pending claim; an exclusive
    /// one (a write, a move, a claim) meets every pending claim.
    Access,
    /// A read lend INTO the call being evaluated: a bare place argument in
    /// `read` mode is held for the whole call, so it meets that call's pending
    /// claims (`bump(mut a, a)`, `both(mut xs[0], xs)`) — and only that call's.
    Lend(CallId),
    /// A local borrow (`&p`): held for its binding's extent, which a later
    /// argument does not end, so it meets every pending claim.
    Borrow,
}

/// The set of accesses currently held (`[mem.tier0.excl.1]`).
#[derive(Debug, Clone, Default)]
pub struct AccessSet {
    held: Vec<Held>,
    /// The next [`CallId`] [`AccessSet::open_call`] hands out.
    next_call: CallId,
}

/// Whether `held` meets a new `access` of `path` reaching as `reach`.
fn meets(held: &Held, path: &Path, access: Access, reach: Reach) -> bool {
    if !((held.access == Access::Exclusive || access == Access::Exclusive)
        && held.path.conflicts_with(path))
    {
        return false;
    }
    match held.why {
        HeldWhy::Pending(call) => {
            access == Access::Exclusive
                || match reach {
                    Reach::Access => false,
                    Reach::Lend(lent_to) => lent_to == call,
                    Reach::Borrow => true,
                }
        }
        HeldWhy::Call | HeldWhy::Borrow | HeldWhy::Iteration => true,
    }
}

impl AccessSet {
    #[must_use]
    pub fn new() -> AccessSet {
        AccessSet::default()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.held.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// The first held access that conflicts with `path` under `access`, if any.
    ///
    /// Two accesses conflict when their paths conflict *and* at least one of
    /// them is exclusive — `[mem.tier0.excl.1]` bans "any other live access
    /// path" only for `mut`; several `read`s coexist by
    /// `[mem.tier0.mode.read]`.
    ///
    /// An ordinary access ([`Reach::Access`]): a pending `mut` claim meets it
    /// only when it is exclusive (ruling #17).
    #[must_use]
    pub fn conflict(&self, path: &Path, access: Access) -> Option<&Held> {
        self.conflict_as(path, access, Reach::Access)
    }

    /// [`AccessSet::conflict`] for an access that reaches as `reach` — a lend
    /// into a call being evaluated, or a local borrow.
    #[must_use]
    pub fn conflict_as(&self, path: &Path, access: Access, reach: Reach) -> Option<&Held> {
        self.held
            .iter()
            .find(|held| meets(held, path, access, reach))
    }

    /// A fresh id for one argument list about to be evaluated.
    pub fn open_call(&mut self) -> CallId {
        self.next_call += 1;
        self.next_call
    }

    /// Call entry: every claim `call`'s arguments hold pending takes effect,
    /// and from here on meets every conflicting access (ruling #17).
    pub fn enter_call(&mut self, call: CallId) {
        for held in &mut self.held {
            if held.why == HeldWhy::Pending(call) {
                held.why = HeldWhy::Call;
            }
        }
    }

    /// Whether every held access that conflicts with `path` lies strictly
    /// BELOW it — an element or a field of it, never `path` itself or a
    /// prefix — and at least one does. A read of `path` then conflicts only
    /// because it would read the claimed part, so a read of a part of `path`
    /// can ask its own path instead (wolffe-lang/wolf-interp#152).
    #[must_use]
    pub fn conflicts_only_below(&self, path: &Path, access: Access) -> bool {
        let mut any = false;
        for held in &self.held {
            if meets(held, path, access, Reach::Access) {
                if held.path.projections.len() <= path.projections.len() {
                    return false;
                }
                any = true;
            }
        }
        any
    }

    /// A held access over the *same base* that this path does not conflict
    /// with — `[mem.tier0.excl.2]`'s "disjoint paths may be `mut`
    /// simultaneously", observed rather than merely permitted.
    #[must_use]
    pub fn disjoint_sibling(&self, path: &Path) -> Option<&Held> {
        self.held.iter().find(|held| {
            held.path.frame == path.frame
                && held.path.base == path.base
                && !held.path.conflicts_with(path)
        })
    }

    /// Holds an access open. The caller has already checked for conflicts.
    /// The live accesses, rendered deterministically — the REPL's `:mem`
    /// surfaces what `[mem.tier0.excl]` is holding instead of only faulting.
    #[must_use]
    pub fn dump(&self) -> Vec<String> {
        self.held
            .iter()
            .map(|held| format!("{:?} hold on `{}`", held.access, held.path))
            .collect()
    }

    pub fn push(&mut self, held: Held) {
        self.held.push(held);
    }

    /// Withdraws the claim `call` holds pending on `path` — a `(mut …)`
    /// receiver's, at its call's entry (wolffe-lang/wolf-lang#487): the
    /// receiver is then the call's own `self`, written back when it returns,
    /// and no longer a claim the caller holds. The first such claim, which is
    /// the receiver's: it is pushed before any argument's.
    pub fn withdraw(&mut self, call: CallId, path: &Path) {
        if let Some(index) = self
            .held
            .iter()
            .position(|held| held.why == HeldWhy::Pending(call) && held.path == *path)
        {
            self.held.remove(index);
        }
    }

    /// Withdraws the `read` lend held for a call's extent on `path` by the
    /// argument written at `span` — a `Copy` value that a later argument of
    /// the same call claims `mut`, which was never a lend
    /// (wolffe-lang/wolf-interp#403). Whether there was one.
    pub fn retract_lend(&mut self, path: &Path, span: Span) -> bool {
        let found = self.held.iter().rposition(|held| {
            held.why == HeldWhy::Call
                && held.access == Access::Shared
                && held.span == span
                && held.path == *path
        });
        if let Some(index) = found {
            self.held.remove(index);
        }
        found.is_some()
    }

    /// Releases the most recently held `count` accesses — the end of a call's
    /// or a borrow's extent.
    pub fn release(&mut self, count: usize) {
        let keep = self.held.len().saturating_sub(count);
        self.held.truncate(keep);
    }

    /// Releases every access whose base lives in `frame` or deeper — a frame's
    /// locals dying takes their borrows with them (`[mem.tier0.borrow.1]`: no
    /// borrow outlives its function activation).
    pub fn release_frame(&mut self, frame: usize) {
        self.held.retain(|held| held.path.frame < frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(base: &str, steps: &[&str]) -> Path {
        let mut path = Path::local(0, base);
        for step in steps {
            path = path.project(match step.parse::<i128>() {
                Ok(i) => Proj::Index(i),
                Err(_) => Proj::Field((*step).to_owned()),
            });
        }
        path
    }

    #[test]
    fn the_disjointness_clause_reads_exactly_as_written() {
        // "`f(mut a.x, mut a.y)` is legal by `[mem.model.path.disjoint]`;
        //  `f(mut a, mut a.x)` is E1002."
        assert!(!p("a", &["x"]).conflicts_with(&p("a", &["y"])));
        assert!(p("a", &[]).conflicts_with(&p("a", &["x"])));
        assert!(p("a", &["x"]).conflicts_with(&p("a", &[])));
        assert!(p("a", &["x"]).conflicts_with(&p("a", &["x"])));
        assert!(!p("a", &["x"]).conflicts_with(&p("b", &["x"])));
        // Deeper: divergence at any step makes them disjoint.
        assert!(!p("a", &["x", "u"]).conflicts_with(&p("a", &["x", "v"])));
        assert!(p("a", &["x", "u"]).conflicts_with(&p("a", &["x"])));
    }

    #[test]
    fn indices_are_paths_too() {
        assert!(!p("xs", &["0"]).conflicts_with(&p("xs", &["1"])));
        assert!(p("xs", &["0"]).conflicts_with(&p("xs", &["0"])));
        assert!(p("xs", &[]).conflicts_with(&p("xs", &["7"])));
        // An index the machine could not reduce conflicts with every sibling —
        // conservative in the direction that keeps the check sound.
        let unknown = Path::local(0, "xs").project(Proj::UnknownIndex);
        assert!(unknown.conflicts_with(&p("xs", &["3"])));
    }

    #[test]
    fn a_disjoint_sibling_is_found_and_a_conflicting_one_is_not() {
        let mut set = AccessSet::new();
        set.push(Held {
            path: p("a", &["x"]),
            access: Access::Exclusive,
            span: Span::new(0, 1),
            why: HeldWhy::Call,
        });
        assert!(set.disjoint_sibling(&p("a", &["y"])).is_some());
        assert!(set.disjoint_sibling(&p("a", &["x"])).is_none());
        assert!(set.disjoint_sibling(&p("b", &["y"])).is_none());
    }

    #[test]
    fn a_retracted_lend_no_longer_meets_a_claim() {
        // wolf-interp#403: the `read` lend of a `Copy` value, withdrawn when
        // a later argument of the same call claims the place.
        let mut set = AccessSet::new();
        set.push(Held {
            path: p("n", &[]),
            access: Access::Shared,
            span: Span::new(4, 5),
            why: HeldWhy::Call,
        });
        assert!(set.conflict(&p("n", &[]), Access::Exclusive).is_some());
        assert!(
            !set.retract_lend(&p("n", &[]), Span::new(9, 10)),
            "another argument's span"
        );
        assert!(set.retract_lend(&p("n", &[]), Span::new(4, 5)));
        assert!(set.conflict(&p("n", &[]), Access::Exclusive).is_none());
        assert!(set.is_empty());
    }

    #[test]
    fn different_activations_of_the_same_local_never_conflict() {
        let outer = Path::local(0, "n");
        let inner = Path::local(1, "n");
        assert!(!outer.conflicts_with(&inner));
    }

    #[test]
    fn reads_coexist_and_mut_excludes() {
        let mut set = AccessSet::new();
        set.push(Held {
            path: p("a", &[]),
            access: Access::Shared,
            span: Span::new(0, 1),
            why: HeldWhy::Call,
        });
        assert!(set.conflict(&p("a", &[]), Access::Shared).is_none());
        assert!(set.conflict(&p("a", &[]), Access::Exclusive).is_some());

        let mut set = AccessSet::new();
        set.push(Held {
            path: p("a", &["x"]),
            access: Access::Exclusive,
            span: Span::new(0, 1),
            why: HeldWhy::Call,
        });
        assert!(set.conflict(&p("a", &["x"]), Access::Shared).is_some());
        assert!(set.conflict(&p("a", &["y"]), Access::Exclusive).is_none());
        assert!(set.conflict(&p("a", &[]), Access::Exclusive).is_some());
    }

    /// wolf-interp#152: a read of `xs` meets a claim on `xs[1]` only below
    /// it, so an element read may ask its own path; a claim on `xs` itself or
    /// a prefix of it is not "below".
    #[test]
    fn a_claim_below_the_container_is_told_from_one_on_it() {
        let held = |steps: &[&str], access| Held {
            path: p("g", steps),
            access,
            span: Span::new(0, 1),
            why: HeldWhy::Call,
        };
        let mut set = AccessSet::new();
        assert!(!set.conflicts_only_below(&p("g", &[]), Access::Shared));
        set.push(held(&["1", "0"], Access::Exclusive));
        assert!(set.conflicts_only_below(&p("g", &[]), Access::Shared));
        assert!(set.conflicts_only_below(&p("g", &["1"]), Access::Shared));
        // Disjoint from the claim: nothing conflicts, so nothing is below.
        assert!(!set.conflicts_only_below(&p("g", &["0"]), Access::Shared));
        // The claimed element itself is not below itself.
        assert!(!set.conflicts_only_below(&p("g", &["1", "0"]), Access::Shared));
        set.push(held(&[], Access::Exclusive));
        assert!(!set.conflicts_only_below(&p("g", &["1"]), Access::Shared));

        // Two shared reads never conflict, so a read claim is never "below".
        let mut reads = AccessSet::new();
        reads.push(held(&["0"], Access::Shared));
        assert!(!reads.conflicts_only_below(&p("g", &[]), Access::Shared));
        assert!(reads.conflicts_only_below(&p("g", &[]), Access::Exclusive));
    }

    /// Ruling #17: a `mut` claim is pending until its call is entered. A read
    /// does not meet it; a write, a move or a claim does; a read lend meets it
    /// only when it is lent into the claim's own call; a local borrow always
    /// does. After `enter_call` it meets every conflicting access.
    #[test]
    fn a_pending_claim_meets_writes_and_its_own_lends_and_no_read() {
        let mut set = AccessSet::new();
        let outer = set.open_call();
        let inner = set.open_call();
        assert_ne!(outer, inner, "every argument list has its own id");
        set.push(Held {
            path: p("xs", &["0"]),
            access: Access::Exclusive,
            span: Span::new(0, 1),
            why: HeldWhy::Pending(outer),
        });
        let whole = p("xs", &[]);
        let other = p("xs", &["1"]);
        // A read of the claimed place, or of a prefix, runs.
        assert!(set.conflict(&whole, Access::Shared).is_none());
        assert!(set.conflict(&p("xs", &["0"]), Access::Shared).is_none());
        assert!(!set.conflicts_only_below(&whole, Access::Shared));
        // A write, a move or a second claim still meets it.
        assert!(set.conflict(&whole, Access::Exclusive).is_some());
        assert!(set.conflict(&p("xs", &["0"]), Access::Exclusive).is_some());
        assert!(set.conflicts_only_below(&whole, Access::Exclusive));
        // A lend into the SAME call meets it; into a nested call it does not.
        assert!(
            set.conflict_as(&whole, Access::Shared, Reach::Lend(outer))
                .is_some()
        );
        assert!(
            set.conflict_as(&whole, Access::Shared, Reach::Lend(inner))
                .is_none()
        );
        // A local borrow meets it.
        assert!(
            set.conflict_as(&whole, Access::Shared, Reach::Borrow)
                .is_some()
        );
        // Disjoint places stay disjoint in every phase.
        assert!(set.conflict(&other, Access::Exclusive).is_none());
        assert!(
            set.conflict_as(&other, Access::Shared, Reach::Lend(outer))
                .is_none()
        );
        // Another call's entry changes nothing; this call's makes it a claim.
        set.enter_call(inner);
        assert!(set.conflict(&whole, Access::Shared).is_none());
        set.enter_call(outer);
        assert!(set.conflict(&whole, Access::Shared).is_some());
        assert!(set.conflicts_only_below(&whole, Access::Shared));
    }

    /// wolf-lang#487: a `(mut …)` receiver's claim is pending for its own
    /// call, pushed before any argument's, and withdrawn at call entry — the
    /// argument claims of the same call stay, and so does every other hold.
    #[test]
    fn a_receiver_claim_is_withdrawn_at_its_call_entry() {
        let mut set = AccessSet::new();
        let outer = set.open_call();
        set.push(Held {
            path: p("ys", &[]),
            access: Access::Exclusive,
            span: Span::new(0, 1),
            why: HeldWhy::Pending(outer),
        });
        let call = set.open_call();
        let receiver = p("xs", &[]);
        set.push(Held {
            path: receiver.clone(),
            access: Access::Exclusive,
            span: Span::new(2, 3),
            why: HeldWhy::Pending(call),
        });
        set.push(Held {
            path: p("zs", &[]),
            access: Access::Exclusive,
            span: Span::new(4, 5),
            why: HeldWhy::Pending(call),
        });
        // While the arguments run, a write of the receiver meets its claim.
        assert_eq!(
            set.conflict(&receiver, Access::Exclusive).map(|h| h.span),
            Some(Span::new(2, 3))
        );
        // Withdrawing another call's claim, or another place's, does nothing.
        set.withdraw(outer, &receiver);
        set.withdraw(call, &p("other", &[]));
        assert_eq!(set.len(), 3);
        set.withdraw(call, &receiver);
        set.enter_call(call);
        assert_eq!(set.len(), 2);
        assert!(set.conflict(&receiver, Access::Exclusive).is_none());
        // The argument's claim took effect; the outer call's is still pending.
        assert!(set.conflict(&p("zs", &[]), Access::Shared).is_some());
        assert!(set.conflict(&p("ys", &[]), Access::Shared).is_none());
    }

    #[test]
    fn releasing_a_frame_drops_its_borrows() {
        let mut set = AccessSet::new();
        set.push(Held {
            path: Path::local(0, "outer"),
            access: Access::Exclusive,
            span: Span::new(0, 1),
            why: HeldWhy::Borrow,
        });
        set.push(Held {
            path: Path::local(1, "inner"),
            access: Access::Exclusive,
            span: Span::new(2, 3),
            why: HeldWhy::Borrow,
        });
        set.release_frame(1);
        assert_eq!(set.len(), 1);
        assert!(
            set.conflict(&Path::local(1, "inner"), Access::Exclusive)
                .is_none()
        );
    }
}
