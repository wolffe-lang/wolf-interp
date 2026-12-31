//! Unit tests for the tree-walk core.
//!
//! Every test here names the clause it exercises. The corpus-driven acceptance
//! lives in `tests/run_corpus.rs`; these are the litmuses the corpus does not
//! contain — the ones a *dynamic* machine has to get right and a static checker
//! would have rejected before they ran.

use super::*;

fn run(source: &str) -> Run {
    run_source("t.lu", source).expect("the fixture parses")
}

fn outcome(source: &str) -> Outcome {
    run(source).outcome
}

fn stdout(source: &str) -> String {
    String::from_utf8(run(source).stdout).expect("utf-8")
}

fn trap_kind(source: &str) -> TrapKind {
    match outcome(source) {
        Outcome::Trap(trap) => trap.kind,
        other => panic!("expected a trap, got {other:?}"),
    }
}

fn trap_of(source: &str) -> Trap {
    match outcome(source) {
        Outcome::Trap(trap) => *trap,
        other => panic!("expected a trap, got {other:?}"),
    }
}

// -- §2 moves --------------------------------------------------------------

#[test]
fn a_read_of_a_moved_from_place_traps_use_after_move() {
    // `[mem.tier0.move.2]`: "Use of an uninitialized or moved-from place is a
    // compile error (E1001) in the safe tiers. Dynamic meaning … the read traps
    // with kind `use-after-move`."
    let trap = trap_of(
        "struct Big { n: int }\n\
         fn consume(take b: Big) -> int { b.n }\n\
         fn main() -> int {\n\
         \x20   var b = Big { n: 1 }\n\
         \x20   let x = consume(take b)\n\
         \x20   let y = b.n\n\
         \x20   x + y\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::UseAfterMove);
    assert_eq!(trap.rule, Rule::UseAfterMove);
    assert_eq!(trap.rule.anchor(), "mem.tier0.move.2");
    // "the move site and the use site both spanned".
    let (move_site, _) = trap.secondary.expect("the move site is reported");
    assert!(
        move_site.start < trap.span.start,
        "{move_site} vs {}",
        trap.span
    );
}

#[test]
fn a_moved_from_place_may_be_re_initialised() {
    // `[mem.tier0.move.4]`: "A moved-from place may be re-initialized by
    // assignment; it is then live again."
    assert_eq!(
        outcome(
            "struct Big { n: int }\n\
             fn consume(take b: Big) -> int { b.n }\n\
             fn main() -> int {\n\
             \x20   var b = Big { n: 1 }\n\
             \x20   let x = consume(take b)\n\
             \x20   b = Big { n: 2 }\n\
             \x20   x + b.n\n\
             }\n"
        ),
        Outcome::Exit(3)
    );
}

#[test]
fn copy_duplicates_and_leaves_the_source_live() {
    // `[mem.tier0.move.3]`: "`copy x` produces an independent value from any
    // type."
    assert_eq!(
        outcome(
            "struct Big { n: int }\n\
             fn main() -> int {\n\
             \x20   var b = Big { n: 4 }\n\
             \x20   let c = copy b\n\
             \x20   b.n + c.n\n\
             }\n"
        ),
        Outcome::Exit(8)
    );
}

#[test]
fn move_states_are_field_granular() {
    // "Whole-value moves, field-granular states: `a.x` can be `Moved` while
    // `a.y` is `Live`."
    let source = "struct Inner { n: int }\n\
                  struct P { x: Inner, y: Inner }\n\
                  fn eat(take i: Inner) -> int { i.n }\n\
                  fn main() -> int {\n\
                  \x20   var p = P { x: Inner { n: 1 }, y: Inner { n: 2 } }\n\
                  \x20   let a = eat(take p.x)\n\
                  \x20   a + p.y.n\n\
                  }\n";
    assert_eq!(outcome(source), Outcome::Exit(3));

    // …and reading the moved field is still a trap.
    let source = source.replace("a + p.y.n", "a + p.x.n");
    assert_eq!(trap_kind(&source), TrapKind::UseAfterMove);
}

// -- §2 exclusivity --------------------------------------------------------

#[test]
fn disjoint_paths_may_be_mut_simultaneously() {
    // `[mem.tier0.excl.2]`: "`f(mut a.x, mut a.y)` is legal by
    // `[mem.model.path.disjoint]`".
    assert_eq!(
        outcome(
            "struct P { x: int, y: int }\n\
             fn bump(mut a: int, mut b: int) { a += 1\n b += 1 }\n\
             fn main() -> int {\n\
             \x20   var p = P { x: 1, y: 2 }\n\
             \x20   bump(mut p.x, mut p.y)\n\
             \x20   p.x + p.y\n\
             }\n"
        ),
        Outcome::Exit(5)
    );
}

#[test]
fn overlapping_mut_paths_trap_exclusivity() {
    // "`f(mut a.x, mut a.x)` faults — per-path state, not per-variable."
    let trap = trap_of(
        "struct P { x: int, y: int }\n\
         fn bump(mut a: int, mut b: int) { a += 1\n b += 1 }\n\
         fn main() -> int {\n\
         \x20   var p = P { x: 1, y: 2 }\n\
         \x20   bump(mut p.x, mut p.x)\n\
         \x20   p.x\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::Exclusivity);
    assert!(trap.secondary.is_some(), "both spans are printed");
}

#[test]
fn a_whole_value_and_one_of_its_fields_conflict() {
    // "`f(mut a, mut a.x)` is E1002" — dynamically, `exclusivity`.
    assert_eq!(
        trap_kind(
            "struct P { x: int }\n\
             fn both(mut p: P, mut n: int) { n += 1 }\n\
             fn main() -> int {\n\
             \x20   var p = P { x: 1 }\n\
             \x20   both(mut p, mut p.x)\n\
             \x20   p.x\n\
             }\n"
        ),
        TrapKind::Exclusivity
    );
}

#[test]
fn a_copy_read_argument_beside_a_mut_one_is_two_phase() {
    // `[mem.tier0.excl.4]`: a `mut` argument's claim takes
    // effect at call entry, and a bare `Copy` place passed `read` is a read
    // that ends before it — `f(mut p.x, p.x)` sees 1, and `a + b` is 2. Until
    // #161 this was the write barrier's caller-side overlap trap.
    assert_eq!(
        outcome(
            "struct P { x: int }\n\
             fn f(mut a: int, b: int) -> int { a + b }\n\
             fn main() -> int {\n\
             \x20   var p = P { x: 1 }\n\
             \x20   f(mut p.x, p.x)\n\
             }\n"
        ),
        Outcome::Exit(2)
    );
}

#[test]
fn a_copy_read_argument_before_its_own_mut_claim_lends_nothing() {
    // `[mem.tier0.excl.4]` the other way round (wolf-interp#403): the claim
    // takes effect at call entry, and only a non-`Copy` place passed `read`
    // is a lend into the call, so a `Copy` read written BEFORE the claim is a
    // read that ends before it, too. `a` is 1 from before the call, the
    // callee stores 5 through `b`: `a + b` is 6 and `p.x` is 5 after.
    assert_eq!(
        outcome(
            "struct P { x: int }\n\
             fn f(a: int, mut b: int) -> int {\n\
             \x20   b = 5\n\
             \x20   a + b\n\
             }\n\
             fn main() -> int {\n\
             \x20   var p = P { x: 1 }\n\
             \x20   let r = f(p.x, mut p.x)\n\
             \x20   r * 10 + p.x\n\
             }\n"
        ),
        Outcome::Exit(65)
    );
}

#[test]
fn a_copy_read_of_a_part_before_a_claim_of_the_whole_lends_nothing() {
    // The same clause over a prefix: `p.x` read (a `Copy` value) before
    // `mut p` is claimed. `a` is 1 from before the call; `p.x` is 9 after.
    assert_eq!(
        outcome(
            "struct P { x: int }\n\
             fn g(a: int, mut q: P) -> int {\n\
             \x20   q.x = 9\n\
             \x20   a\n\
             }\n\
             fn main() -> int {\n\
             \x20   var p = P { x: 1 }\n\
             \x20   let r = g(p.x, mut p)\n\
             \x20   r * 10 + p.x\n\
             }\n"
        ),
        Outcome::Exit(19)
    );
}

#[test]
fn a_non_copy_read_argument_conflicts_with_a_mut_one() {
    // `[mem.tier0.excl.1]` with `[mem.tier0.excl.4]`'s lend: a `mut`-held place
    // has "no other live access path" — a non-`Copy` place passed `read` into
    // the same call is held for the call's whole extent, and is one.
    assert_eq!(
        trap_kind(
            "struct P { xs: List[int] }\n\
             fn f(mut a: List[int], b: List[int]) -> int { a.len + b.len }\n\
             fn main() -> int {\n\
             \x20   var p = P { xs: [1] }\n\
             \x20   f(mut p.xs, p.xs)\n\
             }\n"
        ),
        TrapKind::Exclusivity
    );
}

#[test]
fn two_read_arguments_over_the_same_path_are_fine() {
    // `[mem.tier0.mode.read]`: several readers coexist; only `mut` excludes.
    assert_eq!(
        outcome(
            "struct P { x: int }\n\
             fn f(a: int, b: int) -> int { a + b }\n\
             fn main() -> int {\n\
             \x20   var p = P { x: 3 }\n\
             \x20   f(p.x, p.x)\n\
             }\n"
        ),
        Outcome::Exit(6)
    );
}

#[test]
fn a_mut_argument_is_written_back_at_the_call_boundary() {
    // `[mem.tier0.mode.mut]`: exclusive *inout*.
    assert_eq!(
        outcome(
            "fn bump(mut n: int) { n += 41 }\n\
             fn main() -> int {\n\
             \x20   var n = 1\n\
             \x20   bump(mut n)\n\
             \x20   n\n\
             }\n"
        ),
        Outcome::Exit(42)
    );
}

#[test]
fn a_read_argument_does_not_leak_the_callees_writes() {
    // `[mem.tier0.mode.read]`: "the callee reads a value that is immutable for
    // the whole call; the caller retains it."
    assert_eq!(
        outcome(
            "fn peek(n: int) -> int { 99 }\n\
             fn main() -> int {\n\
             \x20   var n = 7\n\
             \x20   let _seen = peek(n)\n\
             \x20   n\n\
             }\n"
        ),
        Outcome::Exit(7)
    );
}

#[test]
fn a_mut_borrow_holds_its_path_for_the_bindings_extent() {
    // `[mem.tier0.borrow.2]`: "While an `&mut` borrow of a path is live, that
    // path is exclusively held."
    assert_eq!(
        trap_kind(
            "fn f(mut a: int) { a += 1 }\n\
             fn main() -> int {\n\
             \x20   var n = 1\n\
             \x20   let r = &mut n\n\
             \x20   f(mut n)\n\
             \x20   n\n\
             }\n"
        ),
        TrapKind::Exclusivity
    );
}

#[test]
fn a_borrows_extent_ends_with_its_scope() {
    // The same program with the borrow confined to an inner block runs clean:
    // "a borrow's dynamic extent ends at its binding's death".
    assert_eq!(
        outcome(
            "fn f(mut a: int) { a += 1 }\n\
             fn main() -> int {\n\
             \x20   var n = 1\n\
             \x20   { let r = &mut n }\n\
             \x20   f(mut n)\n\
             \x20   n\n\
             }\n"
        ),
        Outcome::Exit(2)
    );
}

// -- §3 Tier 1: the dynamic region machine ---------------------------------

/// A program body wrapped in `fn main`, for the many small region litmuses.
fn main_of(body: &str) -> String {
    format!("fn main() -> int {{\n{body}\n}}\n")
}

#[test]
fn allocations_land_in_the_innermost_open_region() {
    // `[mem.region.create.3]`: "every function executes with a *current
    // region*; heap allocations land there … `in r { … }` sets the current
    // region to `r` for the block." The callee allocating into the *caller's*
    // region is the caller-region default, and it falls out of not pushing on a call.
    let run = run("fn fill() -> List[int] {\n\
         \x20   var xs = List[int]()\n\
         \x20   (mut xs).push(7)\n\
         \x20   xs\n\
         }\n\
         fn main() -> int {\n\
         \x20   region tmp {\n\
         \x20       let xs = fill()\n\
         \x20       xs[0] - 7\n\
         \x20   }\n\
         }\n");
    assert_eq!(run.outcome, Outcome::Exit(0));
    assert!(run.leaks.is_empty());
}

#[test]
fn a_sugar_block_frees_wholesale_at_its_closing_brace() {
    // `[mem.region.intra.2]`: "A region dies as a unit … every allocation in it
    // is freed **wholesale**. Per-allocation frees do not exist in safe code."
    let run = run(&main_of(
        "    region a { let xs = List[int]() }\n\
         \x20   region b { let ys = List[int]() }\n\
         \x20   0",
    ));
    assert_eq!(run.outcome, Outcome::Exit(0));
    assert!(run.leaks.is_empty(), "{:?}", run.leaks);
}

#[test]
fn a_first_class_region_is_freed_when_its_owner_dies() {
    // Scope exit, not last use — see `Machine::reclaim`'s note. The observable
    // is the same for a program with no destructors, which is every program
    // this machine can currently express.
    let run = run(&main_of("    let r = region(rc)\n\x20   in r { 0 }"));
    assert_eq!(run.outcome, Outcome::Exit(0));
    assert!(run.leaks.is_empty(), "{:?}", run.leaks);
}

// -- §3 accounting: `[mem.region.account]` ---------------------------------

#[test]
fn the_region_ledger_prints_the_relations_the_clause_pins() {
    // `[mem.region.account.1/.2]` end to end, through the two builtins and
    // in the witnesses' own shape: zero at creation, monotone while a
    // container fills, stable between allocations, the live total up while
    // the region holds bytes and back to its entry reading at the free.
    // The NUMBERS are lupin's measured units (`region::ledger`); the
    // BOOLEANS are what the corpus compares across the three lanes.
    let out = stdout(&main_of(
        "    let base = live_region_bytes()\n\
         \x20   var created = false\n\
         \x20   var grew = false\n\
         \x20   var stable = false\n\
         \x20   var live_up = false\n\
         \x20   region r {\n\
         \x20       let c0 = region_bytes(r)\n\
         \x20       created = c0 == 0\n\
         \x20       var xs = List[int]()\n\
         \x20       for i in 0..2000 { (mut xs).push(i) }\n\
         \x20       let c1 = region_bytes(r)\n\
         \x20       let c2 = region_bytes(r)\n\
         \x20       grew = c1 > c0\n\
         \x20       stable = c1 == c2\n\
         \x20       live_up = live_region_bytes() > base\n\
         \x20   }\n\
         \x20   let reclaimed = live_region_bytes() == base\n\
         \x20   print(\"{created} {grew} {stable} {live_up} {reclaimed}\")\n\
         \x20   0",
    ));
    assert_eq!(out, "true true true true true\n");
}

#[test]
fn the_ledger_charges_a_container_to_its_birth_region() {
    // `[mem.region.create.3]`'s attribution: growing a root-born list while
    // `r` is the ambient region moves `r`'s ledger not one byte.
    let out = stdout(&main_of(
        "    let r = region()\n\
         \x20   let c0 = region_bytes(r)\n\
         \x20   var root_born = List[int]()\n\
         \x20   in r {\n\
         \x20       var ys = List[int]()\n\
         \x20       for i in 0..500 { (mut ys).push(i) }\n\
         \x20   }\n\
         \x20   let c1 = region_bytes(r)\n\
         \x20   (mut root_born).push(1)\n\
         \x20   (mut root_born).push(2)\n\
         \x20   let c2 = region_bytes(r)\n\
         \x20   print(\"{c0 == 0} {c1 > c0} {c2 == c1}\")\n\
         \x20   0",
    ));
    assert_eq!(out, "true true true\n");
}

#[test]
fn a_frozen_region_keeps_its_ledger_and_its_place_in_the_live_total() {
    // `[mem.region.freeze.1]` makes a region `imm` **forever**: it is never
    // freed, so `[mem.region.account.2]`'s "a freed region's contribution
    // vanishes wholesale" never fires for it and the total keeps counting it.
    // Reading the ledger is a read, and frozen data is readable from
    // anywhere. The holder reaches storage: a struct of scalars would
    // charge the region nothing (#431).
    let out = stdout(
        "struct Holder { ns: List[int] }\n\
         fn main() -> int {\n\
         \x20   let base = live_region_bytes()\n\
         \x20   let r = region()\n\
         \x20   let h = in r { Holder { ns: [1] } }\n\
         \x20   let charged = region_bytes(r)\n\
         \x20   let f = freeze r\n\
         \x20   print(\"{charged > 0} {region_bytes(f) == charged} \
         {live_region_bytes() > base}\")\n\
         \x20   h.ns.len - 1\n\
         }\n",
    );
    assert_eq!(out, "true true true\n");
}

#[test]
fn the_ledger_builtins_decline_a_non_region_argument_by_name() {
    // The honest refusal, not a guessed zero: region typing is the checker's
    // and this machine says so where it cannot answer.
    match outcome(&main_of("    region_bytes(7)")) {
        Outcome::Unsupported(reason) => assert!(reason.contains("region"), "{reason}"),
        other => panic!("expected `unsupported`, got {other:?}"),
    }
}

#[test]
fn the_root_arena_is_never_in_the_live_total() {
    // `[mem.region.account.2]`: "the process-root arena is never counted."
    // Allocating in `main`'s own ambient region moves the total not at all.
    let out = stdout(&main_of(
        "    let before = live_region_bytes()\n\
         \x20   var xs = List[int]()\n\
         \x20   for i in 0..64 { (mut xs).push(i) }\n\
         \x20   print(\"{live_region_bytes() == before}\")\n\
         \x20   0",
    ));
    assert_eq!(out, "true\n");
}

#[test]
fn two_disjoint_regions_open_simultaneously() {
    // `[mem.region.multiopen]` — the Verona relaxation, executed. This is the
    // clause flagged for model checking, and this machine is its first
    // executable test.
    let run = run(&main_of(
        "    let a = region()\n\
         \x20   let b = region()\n\
         \x20   var total = 0\n\
         \x20   in a {\n\
         \x20       var xs = List[int]()\n\
         \x20       (mut xs).push(1)\n\
         \x20       in b {\n\
         \x20           var ys = List[int]()\n\
         \x20           (mut ys).push(2)\n\
         \x20           total += xs[0] + ys[0]\n\
         \x20       }\n\
         \x20   }\n\
         \x20   total - 3",
    ));
    assert_eq!(run.outcome, Outcome::Exit(0));
}

#[test]
fn reopening_the_region_you_are_already_inside_is_a_no_op() {
    // `corpus/memory/region_multiopen_swap.lu` writes exactly this shape and
    // pins it at `run(exit=0)`. `[mem.region.open.1]`'s "Open in at most one
    // scope at a time" does not say it, and the corpus requires it — the
    // finding is filed in `docs/approximation-contract.md`.
    let run = run(&main_of(
        "    region a {\n\
         \x20       var xs = List[int]()\n\
         \x20       in a { (mut xs).push(1) }\n\
         \x20       xs[0] - 1\n\
         \x20   }",
    ));
    assert_eq!(run.outcome, Outcome::Exit(0));
}

#[test]
fn an_ancestor_and_its_descendant_do_not_open_together() {
    // The other half of the multiopen finding: "distinct region values" is not
    // "disjoint regions" once `[mem.region.edge.iso]` lets one own the other.
    let trap = trap_of(
        "struct Holder { child: region }\n\
         fn main() -> int {\n\
         \x20   let c = region()\n\
         \x20   let outer = region()\n\
         \x20   let h = in outer { Holder { child: move c } }\n\
         \x20   in outer { in h.child { 1 } }\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule.anchor(), "mem.region.multiopen");
}

#[test]
fn a_dangling_handle_into_a_freed_region_faults_exactly() {
    // `[mem.region.intra.2]`: "Any later access through a surviving reference
    // faults … detection is exact (region id + generation), never
    // probabilistic."
    let trap = trap_of(
        "struct Node { value: int }\n\
         fn main() -> int {\n\
         \x20   var pool = Pool[Node]()\n\
         \x20   var h = pool.reserve()\n\
         \x20   region r: pool(Node) {\n\
         \x20       var inner = Pool[Node]()\n\
         \x20       h = inner.reserve()\n\
         \x20       inner.init(h, Node { value: 1 })\n\
         \x20       pool = move inner\n\
         \x20   }\n\
         \x20   pool[h].value\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule.anchor(), "mem.region.intra.2");
    assert!(trap.secondary.is_some(), "the dead region's creation site");
}

#[test]
fn an_illegal_cross_region_edge_faults_at_the_store() {
    // §3's edge table, "other region ❌ E1004", as the dynamic half. The check
    // happens at the *store*, which is why the fault's span is the struct
    // literal and not the later read.
    let trap = trap_of(
        "struct Node { value: int, link: handle Node }\n\
         fn main() -> int {\n\
         \x20   region a: pool(Node) {\n\
         \x20       var pa = Pool[Node]()\n\
         \x20       let ha = pa.reserve()\n\
         \x20       pa.init(ha, Node { value: 1, link: ha })\n\
         \x20       region b: pool(Node) {\n\
         \x20           var pb = Pool[Node]()\n\
         \x20           let hb = pb.reserve()\n\
         \x20           pb.init(hb, Node { value: 2, link: ha })\n\
         \x20       }\n\
         \x20   }\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule.anchor(), "mem.region.edge");
    assert!(trap.message.contains("E1004"), "{}", trap.message);
}

#[test]
fn intra_region_cycles_are_safe_by_construction() {
    // `[mem.region.intra.1]`: "cycles, back-edges, intrusive structures are
    // safe. Nothing dangles while the region lives." The doubly-linked ring is
    // the program Rust makes miserable.
    let run = run(
        "struct Node { value: int, next: handle Node, prev: handle Node }\n\
         fn main() -> int {\n\
         \x20   region r: pool(Node) {\n\
         \x20       var p = Pool[Node]()\n\
         \x20       let a = p.reserve()\n\
         \x20       let b = p.reserve()\n\
         \x20       p.init(a, Node { value: 1, next: b, prev: b })\n\
         \x20       p.init(b, Node { value: 2, next: a, prev: a })\n\
         \x20       p[p[a].next].value - 2\n\
         \x20   }\n\
         }\n",
    );
    assert_eq!(run.outcome, Outcome::Exit(0));
    assert!(run.leaks.is_empty());
}

#[test]
fn a_region_transfers_only_as_a_closed_subtree() {
    // `[mem.region.freeze.3]` (E1005's dynamic half): the open form faults and
    // the closed form is the legal twin.
    let trap = trap_of(
        "struct Holder { child: region }\n\
         fn main() -> int {\n\
         \x20   let r = region()\n\
         \x20   let h = in r { Holder { child: move r } }\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule.anchor(), "mem.region.freeze.3");

    assert_eq!(
        outcome(
            "struct Holder { child: region }\n\
             fn main() -> int {\n\
             \x20   let r = region()\n\
             \x20   let n = in r { 21 }\n\
             \x20   let h = Holder { child: move r }\n\
             \x20   n - 21\n\
             }\n",
        ),
        Outcome::Exit(0)
    );
}

#[test]
fn a_region_has_at_most_one_owning_edge() {
    // `[mem.region.edge.iso]`, the forest invariant. A second owner is
    // impossible to *write* — the region value is affine, so the second store
    // reads a moved-from place — which is exactly the static rule made
    // dynamic.
    let trap = trap_of(
        "struct Holder { child: region }\n\
         fn main() -> int {\n\
         \x20   let r = region()\n\
         \x20   let a = Holder { child: move r }\n\
         \x20   let b = Holder { child: move r }\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::UseAfterMove);
    assert_eq!(trap.rule.anchor(), "mem.tier0.move.2");
}

#[test]
fn a_returned_region_transfers_to_the_caller() {
    // wolf-interp#35, `corpus/memory/region_value_return.lu`'s shape: a
    // region is an affine first-class value (X4) and a return is a move, so
    // the callee's scope teardown must NOT free a region its return value
    // carries out — the caller's binding adopts identity + handle (the
    // ret-region rig) and opens it. Through `859a23b9` this trapped
    // `[mem.region.intra.2]` at the caller's `in`.
    let run = run("fn make() -> region {\n\
         \x20   let r = region()\n\
         \x20   r\n\
         }\n\
         fn main() -> int {\n\
         \x20   let r = make()\n\
         \x20   var t = 0\n\
         \x20   in r {\n\
         \x20       var xs = List[int]()\n\
         \x20       (mut xs).push(41)\n\
         \x20       t = xs[0] + 1\n\
         \x20   }\n\
         \x20   if t == 42 { 0 } else { 1 }\n\
         }\n");
    assert_eq!(run.outcome, Outcome::Exit(0));
    // The transfer is a move, not a leak: the adopting binding freed it.
    assert!(run.leaks.is_empty());
}

#[test]
fn a_region_returned_through_a_return_statement_transfers_too() {
    // The `Signal::Return` road (an early return unwinding through nested
    // scopes) transfers exactly as the block-tail road does.
    let run = run("fn make(flag: bool) -> region {\n\
         \x20   let r = region()\n\
         \x20   if flag {\n\
         \x20       return r\n\
         \x20   }\n\
         \x20   r\n\
         }\n\
         fn main() -> int {\n\
         \x20   let r = make(true)\n\
         \x20   in r {\n\
         \x20       var xs = List[int]()\n\
         \x20       (mut xs).push(1)\n\
         \x20       xs[0] - 1\n\
         \x20   }\n\
         }\n");
    assert_eq!(run.outcome, Outcome::Exit(0));
    assert!(run.leaks.is_empty());
}

#[test]
fn a_region_not_returned_still_frees_at_callee_scope_end() {
    // The other direction, pinned: when the region value does NOT ride the
    // return, teardown frees it exactly as before — were the skip too eager,
    // the region would outlive its binding and show up as a leak.
    let run = run("fn busywork() -> int {\n\
         \x20   let r = region()\n\
         \x20   in r {\n\
         \x20       var xs = List[int]()\n\
         \x20       (mut xs).push(7)\n\
         \x20       xs[0]\n\
         \x20   }\n\
         }\n\
         fn main() -> int {\n\
         \x20   busywork() - 7\n\
         }\n");
    assert_eq!(run.outcome, Outcome::Exit(0));
    assert!(run.leaks.is_empty());
}

#[test]
fn a_value_escaping_its_region_still_faults_after_the_free() {
    // The transfer is for the region VALUE only. A container merely
    // allocated in the dying region does not carry its home out: the callee's
    // teardown frees the region, and the caller's access faults through the
    // freed home (#25) — `region_escape_local.lu`'s class, unchanged by #35.
    let trap = trap_of(
        "fn make() -> List[int] {\n\
         \x20   let r = region()\n\
         \x20   in r {\n\
         \x20       var xs = List[int]()\n\
         \x20       (mut xs).push(1)\n\
         \x20       xs\n\
         \x20   }\n\
         }\n\
         fn main() -> int {\n\
         \x20   let xs = make()\n\
         \x20   xs[0]\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
}

#[test]
fn freezing_is_deep_and_forever_and_writes_through_it_fault() {
    // `[mem.region.freeze.1]`: "promotes the entire graph to `imm` — deep, in
    // place, no copy. Frozen data is immutable **forever**." The read is legal
    // from anywhere (`[mem.region.edge.imm]`); the write faults.
    let trap = trap_of(
        "struct Node { value: int }\n\
         fn main() -> int {\n\
         \x20   let r = region(pool(Node))\n\
         \x20   let p = in r { Pool[Node]() }\n\
         \x20   let frozen = freeze r\n\
         \x20   let h = p.reserve()\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule.anchor(), "mem.region.freeze.1");

    // `freeze region { … }` builds anonymously and promotes: the block's value
    // survives, and the region is never freed.
    let run = run(&main_of(
        "    let cfg = freeze region { 2 }\n\x20   cfg - 2",
    ));
    assert_eq!(run.outcome, Outcome::Exit(0));
    assert!(run.leaks.is_empty(), "a frozen region is not a leak");
}

#[test]
fn a_suspended_region_is_read_only() {
    // `[mem.region.open.3]`: "A Suspended region's contents are unreachable for
    // writing." The read of the same slot is fine, which is what makes the
    // O4 `invariant.load` entitlement sound.
    let source = "struct Node { value: int }\n\
                  fn main() -> int {\n\
                  \x20   let r = region(pool(Node))\n\
                  \x20   let p = in r { Pool[Node]() }\n\
                  \x20   let h = in r { p.reserve() }\n\
                  \x20   in r { p.init(h, Node { value: 42 }) }\n\
                  \x20   let seen = p[h].value\n\
                  \x20   seen - 42\n\
                  }\n";
    assert_eq!(outcome(source), Outcome::Exit(0));

    let trap = trap_of(
        "struct Node { value: int }\n\
         fn main() -> int {\n\
         \x20   let r = region(pool(Node))\n\
         \x20   let p = in r { Pool[Node]() }\n\
         \x20   let h = in r { p.reserve() }\n\
         \x20   p.init(h, Node { value: 42 })\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule.anchor(), "mem.region.open.3");
}

#[test]
fn a_write_through_a_frozen_value_path_traps_region_fault() {
    // `[mem.region.freeze.1]` on tier-0 value paths (wolf-interp#2): the
    // struct is homed in the region the sugar froze, so the write through
    // `cfg.limit` is E1012's shape executed — a trap, never a landed write.
    // #276 (wolf-interp#271): `Config` holds a `List`, so it is the frozen
    // region's data; a scalar-only one names no region (`[mem.region.scalar]`)
    // and the write lands in `cfg`'s own words (below).
    let trap = trap_of(
        "struct Config { limit: int, names: List[int] }\n\
         fn main() -> int {\n\
         \x20   var cfg = freeze region { Config { limit: 42, names: List[int]() } }\n\
         \x20   cfg.limit = 7\n\
         \x20   cfg.limit\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule, Rule::RegionFreeze);
    assert_eq!(trap.rule.anchor(), "mem.region.freeze.1");
    assert_eq!(
        outcome(
            "struct Config { limit: int }\n\
             fn main() -> int {\n\
             \x20   var cfg = freeze region { Config { limit: 42 } }\n\
             \x20   cfg.limit = 7\n\
             \x20   cfg.limit\n\
             }\n",
        ),
        Outcome::Exit(7),
        "a scalar-only value read out of a frozen region is the binding's own words"
    );

    // The named-region shape: built under `in r`, frozen after — the home
    // travels with the value, not with the sugar.
    let trap = trap_of(
        "struct Cfg { limit: int, names: List[int] }\n\
         fn main() -> int {\n\
         \x20   let r = region(rc)\n\
         \x20   var cfg = in r { Cfg { limit: 7, names: List[int]() } }\n\
         \x20   let frozen = freeze r\n\
         \x20   cfg.limit = 9\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule.anchor(), "mem.region.freeze.1");

    // Reads stay legal forever, and rebinding the binding replaces what it
    // holds without touching frozen storage — both halves of the twin.
    let source = "struct Config { limit: int }\n\
                  fn main() -> int {\n\
                  \x20   var cfg = freeze region { Config { limit: 42 } }\n\
                  \x20   let seen = cfg.limit\n\
                  \x20   cfg = Config { limit: 7 }\n\
                  \x20   if seen == 42 && cfg.limit == 7 { 0 } else { 1 }\n\
                  }\n";
    assert_eq!(outcome(source), Outcome::Exit(0));
}

#[test]
fn region_values_are_affine() {
    // `[mem.region.create.2]`: "Region values are **affine**: they move, are
    // never copied". Binding one to a second name moves it, and the first is
    // then a moved-from place — the Tier-0 rule doing Tier-1 work.
    let trap = trap_of(&main_of(
        "    let a = region()\n\
         \x20   let b = a\n\
         \x20   in a { 0 }",
    ));
    assert_eq!(trap.kind, TrapKind::UseAfterMove);
}

// -- §4 Tier 2: `shared` and `handle` --------------------------------------

#[test]
fn a_pool_is_two_phase_and_reading_a_reserved_slot_is_uninitialized() {
    // `[mem.shared.handle.1]`: "`reserve()` yields a handle; `init(h, v)` fills
    // it (grammar/corpus lock — **no null handles exist**)." Reading between
    // the two is a read of uninitialized storage, which `[mem.tier0.move.2]`
    // already names.
    let trap = trap_of(
        "struct Node { value: int }\n\
         fn main() -> int {\n\
         \x20   region r: pool(Node) {\n\
         \x20       var p = Pool[Node]()\n\
         \x20       let h = p.reserve()\n\
         \x20       p[h].value\n\
         \x20   }\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::UseAfterMove);
    assert_eq!(trap.rule.anchor(), "mem.shared.handle.1");
}

#[test]
fn a_stale_handle_faults_deterministically_and_slots_are_reused() {
    // `[mem.shared.handle.2]`: "Accessing a handle whose slot was freed or
    // re-generationed is a **deterministic fault** … in every profile. This is
    // defined behavior, not UB." And: "Freed slots may be reused; generation
    // bumps on reuse."
    let trap = trap_of(
        "struct Node { value: int }\n\
         fn main() -> int {\n\
         \x20   region r: pool(Node) {\n\
         \x20       var p = Pool[Node]()\n\
         \x20       let first = p.reserve()\n\
         \x20       p.init(first, Node { value: 1 })\n\
         \x20       p.remove(first)\n\
         \x20       let second = p.reserve()\n\
         \x20       p.init(second, Node { value: 2 })\n\
         \x20       p[first].value\n\
         \x20   }\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::StaleHandle);
    assert_eq!(trap.rule.anchor(), "mem.shared.handle.2");
    assert!(trap.message.contains("generation"), "{}", trap.message);
}

#[test]
fn refcounts_are_naive_and_the_payload_drops_at_the_last_release() {
    // `[mem.shared.rc.1]` and `[mem.shared.drop.3]`. The interpreter runs
    // honest non-atomic refcounts on purpose: Perceus elision is a compiler
    // optimization that must be *unobservable* against this baseline.
    let run = run("struct Cfg { limit: int }\n\
         fn main() -> int {\n\
         \x20   let a = shared (Cfg { limit: 7 })\n\
         \x20   let b = a.clone()\n\
         \x20   b.limit - 7\n\
         }\n");
    assert_eq!(run.outcome, Outcome::Exit(0));
    assert!(
        run.live_cells.is_empty(),
        "the cell outlived its owners: {:?}",
        run.live_cells
    );
}

#[test]
fn a_weak_edge_keeps_nothing_alive_and_upgrading_is_option_shaped() {
    // `[mem.shared.rc.3]`: "`weak T` does not keep the value alive; upgrading
    // yields an option-shaped result the caller must handle."
    let run = run("struct Cfg { limit: int }\n\
         fn weak_of() -> weak Cfg {\n\
         \x20   let a = shared (Cfg { limit: 7 })\n\
         \x20   a.downgrade()\n\
         }\n\
         fn main() -> int {\n\
         \x20   var w = weak_of()\n\
         \x20   let live = w.upgrade() else |_| { return 0 }\n\
         \x20   1\n\
         }\n");
    assert_eq!(run.outcome, Outcome::Exit(0));

    // While a strong owner is alive, the upgrade succeeds.
    assert_eq!(
        outcome(
            "struct Cfg { limit: int }\n\
             fn main() -> int {\n\
             \x20   let a = shared (Cfg { limit: 7 })\n\
             \x20   let w = a.downgrade()\n\
             \x20   let live = w.upgrade() else |_| { return 1 }\n\
             \x20   live.limit - 7\n\
             }\n",
        ),
        Outcome::Exit(0)
    );
}

#[test]
fn the_acyclicity_assertion_reports_a_strong_cycle_without_inventing_a_trap() {
    // `[mem.shared.rc.2]` is a *compile* error (E1006) and `[conf.trap.set]` is
    // closed with no kind for it, so the dynamic half is an assertion in the
    // trace — never a trap this implementation legislated into existence. The
    // missing counterpart is a spec finding.
    let program = crate::sema::load_source(
        "t.lu",
        "struct S { value: int }\n\
         fn main() -> int {\n\
         \x20   let inner = shared (S { value: 1 })\n\
         \x20   let outer = shared (inner)\n\
         \x20   0\n\
         }\n",
    )
    .expect("parses");
    let run = Machine::new(&program).tracing(super::Trace::Memory).run();
    assert_eq!(run.outcome, Outcome::Exit(0));
    assert!(
        run.trace
            .iter()
            .any(|line| line.contains("mem.shared.rc.2") && line.contains("acyclic")),
        "the acyclicity assertion never ran: {:?}",
        run.trace
    );
    assert!(!matches!(run.outcome, Outcome::Trap(_)));
}

// -- checked arithmetic (X3) ----------------------------------------------

#[test]
fn overflow_traps_in_every_profile() {
    let trap = trap_of("fn main() -> int {\n    var x: i32 = 2147483647\n    x += 1\n    0\n}\n");
    assert_eq!(trap.kind, TrapKind::Overflow);
    assert_eq!(trap.rule.anchor(), "arith.checked");
}

#[test]
fn wrapping_types_are_the_spelling_for_intended_overflow() {
    assert_eq!(
        outcome(
            "fn main() -> int {\n\
             \x20   var h: wrapping[u32] = 4294967295\n\
             \x20   h = h + 2\n\
             \x20   if h == 1 { 0 } else { 1 }\n\
             }\n"
        ),
        Outcome::Exit(0)
    );
}

#[test]
fn wrapping_shift_counts_mask_at_sixty_four_on_u64() {
    // #42: the shift COUNT masks to the TYPE's bit width on wrapping[T] —
    // `x << 64 == x` on wrapping[u64], the WIR shl contract all three
    // compiler lanes implement. Before this landed, lupin answered 0.
    // The `x << 32` line is the per-type half of the pin: on u64 a count
    // of 32 is a REAL shift (no one-constant-serves-all mask at 32).
    assert_eq!(
        stdout(
            "fn main() -> int {\n\
             \x20   let x: wrapping[u64] = 5\n\
             \x20   let a = (x << 64) as int\n\
             \x20   let b = (x >> 64) as int\n\
             \x20   let c = (x << 65) as int\n\
             \x20   let d = (x << 32) as int\n\
             \x20   print(\"{a} {b} {c} {d}\")\n\
             \x20   0\n\
             }\n"
        ),
        "5 5 10 21474836480\n"
    );
}

#[test]
fn wrapping_shift_counts_mask_at_thirty_two_on_u32() {
    // #42's other pinned width: wrapping[u32] masks at 32 — `y << 32 == y`,
    // and a count of 64 masks to 0 (64 % 32), NOT to a 64-bit behavior.
    // `y >> 33` masks to `y >> 1`.
    assert_eq!(
        stdout(
            "fn main() -> int {\n\
             \x20   let y: wrapping[u32] = 7\n\
             \x20   let a = (y << 32) as int\n\
             \x20   let b = (y << 64) as int\n\
             \x20   let c = (y >> 33) as int\n\
             \x20   print(\"{a} {b} {c}\")\n\
             \x20   0\n\
             }\n"
        ),
        "7 7 3\n"
    );
}

#[test]
fn a_full_range_wrapping_literal_types_in_container_argument_position() {
    // #43: the expected-type flow reaches call-argument position for
    // wrapping literals. `List[wrapping[u64]]`'s element annotation is the
    // literal's checking context at `push`, exactly as an annotated `let`
    // is — 0xc19bf174cf692694 has no `int` spelling at all (top bit set),
    // and before this landed the push trapped overflow against `i64` while
    // wolfc typed it. Both spellings of the annotation are pinned: the
    // constructor (`List[wrapping[u64]]()`) and the declared type
    // (`var l: List[wrapping[u64]] = List()`).
    assert_eq!(
        stdout(
            "fn main() -> int {\n\
             \x20   var k = List[wrapping[u64]]()\n\
             \x20   (mut k).push(0xc19bf174cf692694)\n\
             \x20   var l: List[wrapping[u64]] = List()\n\
             \x20   (mut l).push(0xc19bf174cf692694)\n\
             \x20   let hi = (k[0] >> 32) as int\n\
             \x20   let lo = (l[0] & 0xffffffff) as int\n\
             \x20   print(\"{hi} {lo}\")\n\
             \x20   0\n\
             }\n"
        ),
        "3248222580 3479774868\n"
    );
}

#[test]
fn a_bare_big_literal_into_a_plain_int_list_keeps_its_trap() {
    // #43's negative rail: only wrapping-typed expected positions adopt
    // the width. A bare full-range literal pushed into `List[int]` is
    // still outside `i64` and still traps — the fix must not widen PLAIN
    // int literal semantics.
    let trap = trap_of(
        "fn main() -> int {\n\
         \x20   var m = List[int]()\n\
         \x20   (mut m).push(0xc19bf174cf692694)\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::Overflow);
    assert_eq!(trap.rule.anchor(), "arith.checked");
}

#[test]
fn checked_shift_at_the_width_still_traps() {
    // #42 is a WRAPPING ruling only: on a checked type a shift whose result
    // leaves the range keeps X3's overflow trap — no count mask sneaks into
    // the checked family.
    let trap = trap_of(
        "fn main() -> int {\n\
         \x20   let x: u64 = 1\n\
         \x20   let y = x << 64\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::Overflow);
    assert_eq!(trap.rule.anchor(), "arith.checked");
}

#[test]
fn division_by_zero_traps_rather_than_being_ub() {
    // `[mem.ub.defined]`: "Division by zero | trap `div-zero`".
    let trap = trap_of("fn main() -> int {\n    var d = 0\n    let x = 10 / d\n    x\n}\n");
    assert_eq!(trap.kind, TrapKind::DivZero);
    assert_eq!(trap.rule.anchor(), "mem.ub.defined");
    assert_eq!(
        trap_kind("fn main() -> int {\n    var d = 0\n    let x = 10 % d\n    x\n}\n"),
        TrapKind::DivZero
    );
}

#[test]
fn out_of_bounds_indexing_traps() {
    // `[mem.ub.defined]`: "OOB index / split-code-point slice | trap
    // `bounds`".
    let trap = trap_of(
        "fn main() -> int {\n\
         \x20   var xs = List[int]()\n\
         \x20   (mut xs).push(1)\n\
         \x20   xs[3]\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::Bounds);
    assert_eq!(trap.rule.anchor(), "mem.ub.defined");
}

#[test]
fn a_slice_that_splits_a_code_point_traps() {
    assert_eq!(
        trap_kind("fn main() -> int {\n    let s = \"é\"\n    let head = s[..1]\n    0\n}\n"),
        TrapKind::Bounds
    );
}

#[test]
fn the_s37_str_surface_answers_the_corpus_shapes() {
    // `corpus/strings/builtin_methods.lu`'s gauntlet, as a unit litmus:
    // `[mem.str.get]`'s domain law (oob and split-code-point are the same
    // `none` miss, a hit is bit-identical to the checked slice), `^n`
    // end-relative slicing, byte-offset `find`, and the probe/view set.
    assert_eq!(
        stdout(
            "fn main() -> int {\n\
             \x20   let s = \"the wolf runs\"\n\
             \x20   let head = s[..8]\n\
             \x20   let tail = s[^4..]\n\
             \x20   let mid = s.get(4..8) else \"?\"\n\
             \x20   let miss = s.get(0..99) else \"?\"\n\
             \x20   let split = \"é\".get(0..1) else \"?\"\n\
             \x20   let off = s.find(\"wolf\") else 0 - 1\n\
             \x20   let gone = s.find(\"fox\") else 0 - 1\n\
             \x20   let words = s.words()\n\
             \x20   print(\"{head}|{tail}|{mid}|{miss}|{split}|{off}|{gone}|{words.len}\")\n\
             \x20   0\n\
             }\n"
        ),
        "the wolf|runs|wolf|?|?|4|-1|3\n"
    );
    // The rest of the 18-method set, each through its row where it has one.
    assert_eq!(
        stdout(
            "fn main() -> int {\n\
             \x20   let s = \"  three wolves  \"\n\
             \x20   let a = s.trim_start().trim_end()\n\
             \x20   let b = a.strip_prefix(\"three \") else \"?\"\n\
             \x20   let c = a.strip_suffix(\"three\") else \"missed\"\n\
             \x20   let parts = a.split(\" \")\n\
             \x20   let n = a.count(\"e\")\n\
             \x20   let r = a.replace(\"wolves\", \"wolf\")\n\
             \x20   let e = a.ends_with(\"wolves\")\n\
             \x20   let bytes = a.bytes()\n\
             \x20   print(\"{b}|{c}|{parts.len}|{n}|{r}|{e}|{bytes.len}|{bytes[0]}\")\n\
             \x20   0\n\
             }\n"
        ),
        "wolves|missed|2|3|three wolf|true|12|116\n"
    );
    // A negative repeat is a caller contract violation: the deterministic
    // `assert` trap on every lane, never a modular wrap ([mem.str.repeat],
    // wolf-lang `3d5cee6` — the older `bounds` spelling retired with the clause).
    assert_eq!(
        trap_kind(
            "fn main() -> int {\n    let n = 0 - 2\n    let s = \"ab\".repeat(n)\n    0\n}\n"
        ),
        TrapKind::Assert
    );
}

#[test]
fn debug_and_release_agree_because_there_is_only_one_semantics() {
    // X3/D2: one semantics everywhere. The machine has no profile switch at
    // all, which is the strongest form of the guarantee — this test exists to
    // fail loudly if one is ever added.
    for _ in 0..2 {
        assert_eq!(
            trap_kind("fn main() -> int {\n    var x: i32 = 2147483647\n    x + 1\n}\n"),
            TrapKind::Overflow
        );
    }
}

// -- errors as values -----------------------------------------------

#[test]
fn question_mark_propagates_an_error_without_unwinding() {
    assert_eq!(
        outcome(
            "fn inner() -> !int { Boom }\n\
             fn outer() -> !int {\n\
             \x20   let v = inner()?\n\
             \x20   v + 1\n\
             }\n\
             fn main() -> !int {\n\
             \x20   outer() else 7\n\
             }\n"
        ),
        Outcome::Exit(7)
    );
}

#[test]
fn else_defaults_in_all_three_forms() {
    assert_eq!(
        outcome(
            "fn bad() -> !int { Boom }\n\
             fn main() -> !int {\n\
             \x20   let a = bad() else 1\n\
             \x20   let b = bad() else { 2 }\n\
             \x20   let c = bad() else |err| { 3 }\n\
             \x20   a + b + c\n\
             }\n"
        ),
        Outcome::Exit(6)
    );
}

#[test]
fn an_error_payload_is_readable_through_the_handler_pattern() {
    assert_eq!(
        stdout(
            "struct ParseError { at: int }\n\
             fn bad() -> !int { BadDigit(ParseError { at: 3 }) }\n\
             fn main() -> !int {\n\
             \x20   let v = bad() else |err| {\n\
             \x20       match err {\n\
             \x20           BadDigit(e) => print(\"at {e.at}\"),\n\
             \x20           _ => print(\"other\"),\n\
             \x20       }\n\
             \x20       0\n\
             \x20   }\n\
             \x20   v\n\
             }\n"
        ),
        "at 3\n"
    );
}

#[test]
fn defers_run_lifo_at_scope_exit() {
    // `[mem.shared.drop.1]`: "Scope-exit effects run LIFO".
    assert_eq!(
        stdout(
            "fn main() -> int {\n\
             \x20   defer print_raw(\" second\")\n\
             \x20   defer print_raw(\" first\")\n\
             \x20   print_raw(\"body\")\n\
             \x20   0\n\
             }\n"
        ),
        "body first second"
    );
}

#[test]
fn errdefer_runs_on_the_error_path_only() {
    // `[err.errdefer]`, and the "only then" half is the one worth a test.
    assert_eq!(
        stdout(
            "fn ok() -> !int {\n\
             \x20   errdefer print_raw(\"cleanup\")\n\
             \x20   1\n\
             }\n\
             fn main() -> !int { ok() }\n"
        ),
        ""
    );
    assert_eq!(
        stdout(
            "fn bad() -> !int {\n\
             \x20   errdefer print_raw(\"cleanup\")\n\
             \x20   return Boom\n\
             }\n\
             fn main() -> !int { bad() else 0 }\n"
        ),
        "cleanup"
    );
}

#[test]
fn defer_runs_on_both_paths() {
    assert_eq!(
        stdout(
            "fn bad() -> !int {\n\
             \x20   defer print_raw(\"always\")\n\
             \x20   return Boom\n\
             }\n\
             fn main() -> !int { bad() else 0 }\n"
        ),
        "always"
    );
}

// -- control flow is expression-oriented ----------------------------------

#[test]
fn every_control_form_is_an_expression() {
    assert_eq!(
        outcome(
            "fn main() -> int {\n\
             \x20   let a = if true { 1 } else { 2 }\n\
             \x20   let b = match a { 1 => 10, _ => 20 }\n\
             \x20   var c = 0\n\
             \x20   for i in 1..4 { c += i }\n\
             \x20   var d = 0\n\
             \x20   while d < 3 { d += 1 }\n\
             \x20   let e = loop { break 100 }\n\
             \x20   let f = { 5 }\n\
             \x20   a + b + c + d + e + f\n\
             }\n"
        ),
        // 1 + 10 + 6 + 3 + 100 + 5
        Outcome::Exit(125)
    );
}

#[test]
fn an_inclusive_range_includes_its_end() {
    assert_eq!(
        outcome("fn main() -> int {\n    var s = 0\n    for i in 1..=4 { s += i }\n    s\n}\n"),
        Outcome::Exit(10)
    );
}

#[test]
fn break_and_continue_target_the_innermost_loop() {
    assert_eq!(
        outcome(
            "fn main() -> int {\n\
             \x20   var s = 0\n\
             \x20   for i in 0..10 {\n\
             \x20       if i == 3 { continue }\n\
             \x20       if i == 5 { break }\n\
             \x20       s += i\n\
             \x20   }\n\
             \x20   s\n\
             }\n"
        ),
        // 0 + 1 + 2 + 4
        Outcome::Exit(7)
    );
}

#[test]
fn boolean_operators_short_circuit() {
    // `[gram.expr.prec]`. The right operand would trap if it were evaluated,
    // which is how the test proves it was not.
    assert_eq!(
        outcome(
            "fn main() -> int {\n    var d = 0\n    if false && (10 / d) == 0 { 1 } else { 0 }\n}\n"
        ),
        Outcome::Exit(0)
    );
    assert_eq!(
        outcome(
            "fn main() -> int {\n    var d = 0\n    if true || (10 / d) == 0 { 0 } else { 1 }\n}\n"
        ),
        Outcome::Exit(0)
    );
}

#[test]
fn a_closure_used_after_a_write_to_its_captured_place_refuses_the_stale_read() {
    // wolf-interp#36, `corpus/memory/closure_borrow_write.lu`'s shape. This
    // test used to pin the OPPOSITE — "a later write to the captured local
    // is invisible inside it", exit on the stale copy — which is exactly the
    // divergence the issue filed: the compiler's closure env BORROWS its
    // captures (wolf-lang `de9b737`, `[abi.native.closure]`) and refuses the write with
    // E1002 whenever the closure is still needed. A dynamic machine learns
    // "still needed" at the use, so the use is where it faults, naming the
    // write.
    let trap = trap_of(
        "fn main() -> int {\n\
         \x20   var n = 1\n\
         \x20   let f = fn(x) x + n\n\
         \x20   n = 100\n\
         \x20   f(1)\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::Exclusivity);
    assert_eq!(trap.rule, Rule::BorrowExtent);
    assert_eq!(trap.rule.anchor(), "mem.tier0.borrow.2");
    assert!(trap.message.contains("E1002"), "{}", trap.message);
    let (write_site, _) = trap.secondary.expect("the write site is spanned");
    assert!(write_site.start < trap.span.start);
}

#[test]
fn a_write_after_the_closures_last_use_stays_legal() {
    // The NLL complement, dynamically exact: once nothing needs the closure
    // any more, the write is W1102's advisory shape, not E1002 — and this
    // machine runs it. Zero false positives is the point of checking at the
    // use instead of at the write.
    assert_eq!(
        outcome(
            "fn main() -> int {\n\
             \x20   var n = 1\n\
             \x20   let f = fn(x) x + n\n\
             \x20   let a = f(1)\n\
             \x20   n = 100\n\
             \x20   a - 2\n\
             }\n"
        ),
        Outcome::Exit(0)
    );
}

#[test]
fn a_closure_writing_its_own_captured_copy_keeps_running() {
    // `corpus/memory/closure_capture_write.lu`'s shape: the write INSIDE the
    // body lands on the closure's own frame-local copy — no loan on the
    // creating frame moves, so the program runs (the compiler refuses this
    // by name at `wir`; here it is the honest copy semantics executing).
    assert_eq!(
        outcome(
            "fn main() -> int {\n\
             \x20   var n = 0\n\
             \x20   let f = fn() { n = n + 1 }\n\
             \x20   f()\n\
             \x20   0\n\
             }\n"
        ),
        Outcome::Exit(0)
    );
}

#[test]
fn a_task_closure_is_a_capture_not_a_loan() {
    // the capture law: task captures are copies (`move`/copy/`imm`), and E1101 is
    // the code that polices writes to them — not E1002. A closure crossing
    // to a spawned task is exempt from the loan check even when the parent
    // keeps writing; the corpus's conc tier leans on this.
    assert_eq!(
        outcome(
            "fn main() -> !int {\n\
             \x20   let ch = channel[int](1)\n\
             \x20   var base = 10\n\
             \x20   scope s {\n\
             \x20       s.spawn(fn() { ch.send(base) })\n\
             \x20   }\n\
             \x20   base = 20\n\
             \x20   let got = ch.recv() else |_| { return 2 }\n\
             \x20   got - 10\n\
             }\n"
        ),
        Outcome::Exit(0)
    );
}

// -- strings ---------------------------------------------------------------

#[test]
fn f_strings_interpolate_and_print_appends_a_newline() {
    assert_eq!(
        stdout(
            "fn main() -> int {\n    let who = \"wolf\"\n    print(\"hello, {who}\")\n    0\n}\n"
        ),
        "hello, wolf\n"
    );
}

#[test]
fn format_specs_pad_to_a_width() {
    assert_eq!(
        stdout("fn main() -> int {\n    let n = 6\n    print(\"{n:>3}|\")\n    0\n}\n"),
        "  6|\n"
    );
}

// -- the sema-lite boundary ------------------------------------------------

#[test]
fn an_unresolved_name_is_unsupported_not_a_crash() {
    // "a sema-lite failure (unresolvable name, ambiguous dispatch) is verdict
    // `unsupported` … never a crash."
    let Outcome::Unsupported(reason) = outcome("fn main() -> int { nope() }\n") else {
        panic!("expected unsupported")
    };
    assert!(reason.contains("nope"), "{reason}");
}

#[test]
fn a_type_error_the_checker_owns_is_unsupported_not_a_trap() {
    // Arity is E0402's; a wrong-typed operand is E0401's. Neither is a fault of
    // a *defined* execution, so neither may borrow the trap vocabulary
    // (`[conf.trap.map]`).
    for source in [
        "fn area(w: int, h: int) -> int { w * h }\nfn main() -> int { area(3) }\n",
        "fn get() -> int { 41 }\nfn add(a: int, b: int) -> int { a + b }\nfn main() -> int { add(get, 1) }\n",
        "struct C { radius: int }\nfn main() -> int {\n    let c = C { radius: 2 }\n    let r = c.radbus\n    0\n}\n",
    ] {
        assert!(
            matches!(outcome(source), Outcome::Unsupported(_)),
            "{source}"
        );
    }
}

#[test]
fn an_ambiguous_definition_declines_to_dispatch() {
    let Outcome::Unsupported(reason) = outcome(
        "fn helper() -> int { 1 }\nfn helper() -> int { 2 }\nfn main() -> int { helper() }\n",
    ) else {
        panic!("expected unsupported")
    };
    assert!(reason.contains("more than once"), "{reason}");
}

#[test]
fn a_construct_outside_this_tier_names_the_tier_that_owns_it() {
    for (source, owner) in [
        // Tier 1 and Tier 2 moved *into* coverage at `ad995d98`; what is left
        // outside is the unsafe tier and concurrency.
        (
            "fn main() -> int {\n    var a = 1\n    let p = &a\n    let q = *p\n    0\n}\n",
            "Tier 3",
        ),
        // `unsafe { }` itself moved *into* coverage at `b8e33ab5`; what is left
        // outside it is the opaque C body, whose meaning is c10's.
        // (Concurrency left this list at `859df403`: `scope s { … }` runs now.)
        ("fn main() -> int {\n    unsafe c [] { }\n    0\n}\n", "c10"),
    ] {
        let Outcome::Unsupported(reason) = outcome(source) else {
            panic!("expected unsupported for {source}")
        };
        assert!(reason.contains(owner), "{reason}");
    }
}

#[test]
fn a_non_terminating_program_declines_rather_than_hangs() {
    // Not a trap: `[conf.trap.set]` has no kind for "did not finish", and
    // inventing one would extend a closed vocabulary.
    let program =
        crate::sema::load_source("t.lu", "fn main() -> int {\n    loop { }\n}\n").expect("parses");
    let machine = Machine::new(&program);
    machine
        .shared
        .steps
        .store(Machine::FUEL - 10, std::sync::atomic::Ordering::Relaxed);
    assert!(matches!(machine.run().outcome, Outcome::Unsupported(_)));
}

// -- the trace -------------------------------------------------------------

#[test]
fn the_trace_records_each_rule_as_it_fires() {
    let program = crate::sema::load_source(
        "t.lu",
        "fn main() -> int {\n    var x: i32 = 2147483647\n    x + 1\n}\n",
    )
    .expect("parses");
    let run = Machine::new(&program).tracing(super::Trace::All).run();
    assert!(matches!(run.outcome, Outcome::Trap(_)));
    let trace = run.trace.join("\n");
    // Rules render with their anchor, so the trace is self-citing too.
    assert!(
        trace.contains("[mem.tier0.move.1]") || trace.contains("[mem.model.place]"),
        "{trace}"
    );
    assert!(trace.contains("[conf.trap.set]"), "{trace}");
}

#[test]
fn tracing_is_off_by_default() {
    assert!(run("fn main() -> int { 0 }\n").trace.is_empty());
}

// -- 0.1.2: bare patterns resolve variants and row tags (issue #5) ----------

#[test]
fn a_bare_identifier_naming_a_variant_dispatches_rather_than_binding() {
    // wolf-std F-0007: `match Ordering.Greater { Less => 1, … }` yielded 1 —
    // the first arm always matched. An in-scope variant name is a variant
    // pattern (`[gram.pat]`; the checker resolves it against the scrutinee's
    // type, this machine against the module's variant table).
    assert_eq!(
        outcome(
            "enum Ordering { Less, Equal, Greater }\n\
             fn main() -> int {\n\
             \x20   let o = Ordering.Greater\n\
             \x20   match o { Less => 1, Equal => 2, Greater => 3 }\n\
             }\n"
        ),
        Outcome::Exit(3)
    );
}

#[test]
fn a_bare_variant_value_matches_its_qualified_and_bare_spellings() {
    // The value spelled bare (`Greater` resolves as a structural tag) still
    // matches the variant pattern through the table.
    assert_eq!(
        outcome(
            "enum Ordering { Less, Equal, Greater }\n\
             fn main() -> int {\n\
             \x20   let o = Greater\n\
             \x20   match o { Less => 1, Equal => 2, Greater => 3 }\n\
             }\n"
        ),
        Outcome::Exit(3)
    );
}

#[test]
fn a_payload_pattern_matches_the_enum_qualified_value() {
    // `corpus/typecheck/match_exhaustive.lu`'s shape: `Rgb(r, g, b)` against
    // a value built as `Color.Rgb(1, 2, 3)` — the same variant-table
    // resolution, payload half.
    assert_eq!(
        outcome(
            "enum Color { Red, Rgb(int, int, int) }\n\
             fn main() -> int {\n\
             \x20   match Color.Rgb(1, 2, 3) { Red => 0, Rgb(r, g, b) => r + g + b }\n\
             }\n"
        ),
        Outcome::Exit(6)
    );
}

#[test]
fn a_variant_value_dispatches_its_enums_impl_methods() {
    // wolf-interp#34's second shape (wolf-lang#23's surviving leg,
    // `corpus/typecheck/variant_value/` at unit size): a payload-free
    // variant as a bare VALUE owns its enum's nominal identity in method
    // dispatch — `favorite()`'s `Hue.Red` answers `.name()` through
    // `impl Hue`, whose own `match self` resolves the bare variant
    // patterns against the same variant table.
    assert_eq!(
        stdout(
            "enum Hue { Red, Blue }\n\
             impl Hue {\n\
             \x20   fn name(self) -> str {\n\
             \x20       match self { Red => \"red\", Blue => \"blue\" }\n\
             \x20   }\n\
             }\n\
             fn favorite() -> Hue { Hue.Red }\n\
             fn main() -> int {\n\
             \x20   print(favorite().name())\n\
             \x20   0\n\
             }\n"
        ),
        "red\n"
    );
}

#[test]
fn row_tags_dispatch_and_lowercase_still_binds() {
    // rows need no declaration: over a tag-shaped scrutinee a
    // capitalized bare identifier is a tag pattern; a lowercase one binds.
    assert_eq!(
        outcome(
            "fn risky(n: int) -> int ! {TooShort, BadDigit(int)} {\n\
             \x20   if n == 0 { return TooShort }\n\
             \x20   if n == 1 { return BadDigit(9) }\n\
             \x20   n\n\
             }\n\
             fn main() -> int {\n\
             \x20   let a = risky(0) else |err| {\n\
             \x20       match err { TooShort => 40, BadDigit(code) => code, other => 0 }\n\
             \x20   }\n\
             \x20   let b = risky(1) else |err| {\n\
             \x20       match err { TooShort => 0, BadDigit(code) => code, other => 1 }\n\
             \x20   }\n\
             \x20   a + b - 7\n\
             }\n"
        ),
        Outcome::Exit(42)
    );
}

// -- the index-read lend (issue #28) ---------------------------------------

#[test]
fn an_index_read_lends_the_container_and_leaves_it_where_it_was() {
    // Issue #28: `xs[i]` used to deep-copy `xs` to pick one element out of
    // it. The value now steps out of its slot for the length of one
    // `builtin::index` call and steps back, so every later read of the
    // container — and every nesting of one index inside another — sees it
    // exactly as before. `xs[xs[0]]` is the load-bearing shape: the inner
    // read runs while the outer lend has not been taken yet.
    assert_eq!(
        stdout(
            "fn main() -> !int {\n\
             \x20   var xs = List[int]()\n\
             \x20   (mut xs).push(1)\n\
             \x20   (mut xs).push(2)\n\
             \x20   (mut xs).push(3)\n\
             \x20   print(\"{xs[0]} {xs[xs[0]]} {xs[2]} {xs.len}\")\n\
             \x20   var m = Map[str, int]()\n\
             \x20   m[\"a\"] = 7\n\
             \x20   print(\"{m[\"a\"]} {m[\"absent\"]} {m.len}\")\n\
             \x20   0\n\
             }\n"
        ),
        // An absent key is the `none` row (`[mem.map.absent]`, wolf-lang#324) and a
        // hole renders the miss as its row — `none`, never `()`.
        "1 2 3 3\n7 none 1\n"
    );
}

#[test]
fn an_out_of_bounds_index_still_traps_through_the_lend() {
    // The lend ends before the trap is reported, so a faulting index read
    // leaves the container in its slot rather than in the machine's hand.
    assert_eq!(
        trap_kind(
            "fn main() -> !int {\n\
             \x20   var xs = List[int]()\n\
             \x20   (mut xs).push(1)\n\
             \x20   print(\"{xs[3]}\")\n\
             \x20   0\n\
             }\n"
        ),
        TrapKind::Bounds
    );
}

#[test]
fn an_index_expression_that_mutates_the_container_reads_the_mutated_one() {
    // The lend is taken *after* the index expression is evaluated — the
    // same ordering the receiver lend uses (issue #24) — so a write hidden
    // in the index is visible to the read it precedes. Pinned because it is
    // the one shape the lend moved: the copy path snapshotted the container
    // before evaluating the index, which made `xs[bump(mut xs) - 1]` trap
    // `bounds` against the stale length in interpolation position while the
    // identical `let v = xs[bump(mut xs) - 1]` answered 9. wolfgang answers
    // 9 (`--checked`, trunk 13b811f); the two spellings now agree with it
    // and with each other.
    assert_eq!(
        stdout(
            "fn bump(mut ys: List[int]) -> int {\n\
             \x20   (mut ys).push(9)\n\
             \x20   ys.len\n\
             }\n\
             fn main() -> !int {\n\
             \x20   var xs = List[int]()\n\
             \x20   (mut xs).push(1)\n\
             \x20   (mut xs).push(2)\n\
             \x20   let v = xs[bump(mut xs) - 1]\n\
             \x20   print(\"{v} {xs[bump(mut xs) - 1]}\")\n\
             \x20   0\n\
             }\n"
        ),
        "9 9\n"
    );
}

#[test]
fn an_index_read_under_a_for_loops_read_claim_is_allowed() {
    // the iteration-claim read claim over the iterated container is shared, so reading an
    // element of it inside the body is a read against a read — the lend
    // charges the same claim the copy did, at the same moment.
    assert_eq!(
        stdout(
            "fn main() -> !int {\n\
             \x20   var xs = List[int]()\n\
             \x20   (mut xs).push(4)\n\
             \x20   (mut xs).push(5)\n\
             \x20   for v in xs {\n\
             \x20       print(\"{v} {xs[0]}\")\n\
             \x20   }\n\
             \x20   0\n\
             }\n"
        ),
        "4 4\n5 4\n"
    );
}

#[test]
fn an_uppercase_name_over_a_non_error_scrutinee_binds_like_the_counterparty() {
    // Observed at pin a0c4564: `match 3 { Zed => Zed, _ => 9 }` — the
    // compiler treats `Zed` as a binding (E0802 unreachable on `_`) and the
    // program yields the scrutinee.
    assert_eq!(
        outcome("fn main() -> int {\n    match 3 { Zed => Zed, _ => 9 }\n}\n"),
        Outcome::Exit(3)
    );
}

#[test]
fn a_match_no_arm_of_which_applies_is_unsupported_not_a_wrong_answer() {
    // Exhaustiveness is the type checker's (E0801 has no dynamic half);
    // a dynamic miss is the honest `unsupported`, never first-arm-wins.
    assert!(matches!(
        outcome(
            "enum Signal { Go, Slow, Stop }\n\
             fn main() -> int {\n\
             \x20   match Signal.Stop { Go => 0, Slow => 1 }\n\
             }\n"
        ),
        Outcome::Unsupported(_)
    ));
}

#[test]
fn a_range_arm_is_two_comparisons_and_the_high_end_is_exclusive() {
    // `[gram.pat.range]` (s147/#287): "`lo..hi` matches every value from
    // `lo` up to but not including `hi`; `lo..=hi` includes `hi`" — and "a
    // range arm lowers to two comparisons on the scrutinee".
    let out = stdout(
        "fn edge(n: int) -> str {\n\
         \x20   match n {\n\
         \x20       0..10 => \"ex\",\n\
         \x20       10..=19 => \"inc\",\n\
         \x20       _ => \"out\",\n\
         \x20   }\n\
         }\n\
         fn main() -> int {\n\
         \x20   print(\"{edge(-1)} {edge(0)} {edge(9)} {edge(10)} {edge(19)} {edge(20)}\")\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(out, "out ex ex inc inc out\n");
}

#[test]
fn a_char_range_orders_by_scalar_value() {
    // `[type.char.order]`: `'a'..='z'` is the 26 ASCII lowercase letters and
    // nothing else — `'{'` is 123, one past `'z'`, and must fall through.
    let out = stdout(
        "fn kind(c: char) -> str {\n\
         \x20   match c { 'a'..='z' => \"lower\", 'A'..='Z' => \"upper\", _ => \"other\" }\n\
         }\n\
         fn main() -> int {\n\
         \x20   print(\"{kind('a')} {kind('z')} {kind('{')} {kind('Q')} {kind('7')}\")\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(out, "lower lower other upper other\n");
}

#[test]
fn the_first_matching_range_arm_wins() {
    // "Overlapping ranges are legal — the first arm wins, as with literals."
    let out = stdout(
        "fn main() -> int {\n\
         \x20   let n = 10\n\
         \x20   match n {\n\
         \x20       10..=19 => print(\"teens\"),\n\
         \x20       10 | 20 | 30 => print(\"round\"),\n\
         \x20       _ => print(\"other\"),\n\
         \x20   }\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(out, "teens\n");
}

#[test]
fn a_range_arm_binds_nothing_and_an_at_binding_names_the_value() {
    // "A range is a test, never a binding" — `n @ 1..=9` is how the matched
    // value gets a name.
    let out = stdout(
        "fn tenfold(n: int) -> int { match n { d @ 1..=9 => d * 10, _ => 0 } }\n\
         fn main() -> int {\n\
         \x20   print(\"{tenfold(3)} {tenfold(12)}\")\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(out, "30 0\n");
}

#[test]
fn a_range_arm_over_a_domain_it_cannot_order_is_unsupported() {
    // The sema boundary: a mixed pair is the counterparty's E0401 and a
    // `byte` scrutinee takes no literal arm at all (`[type.byte]`). This
    // machine owns neither code, and a range that merely fails to match
    // would run the program down the wrong arm — so it declines by name
    // rather than answering silently.
    for source in [
        "fn main() -> int { let b = 65 as byte
    match b { 0..10 => 1, _ => 0 } }\n",
        "fn main() -> int { let c = 'q'
    match c { 0..10 => 1, _ => 0 } }\n",
    ] {
        let Outcome::Unsupported(reason) = outcome(source) else {
            panic!("expected a declension for {source}");
        };
        assert!(reason.contains("gram.pat.range"), "{reason}");
    }
}

#[test]
fn same_scope_let_shadowing_reads_the_latest_binding() {
    // `corpus/typecheck/let_shadow_var_ok.lu`'s core, unit-sized: the
    // rposition repair — a second `let b` shadows the first in the same
    // scope, and reads and writes mean the latest one.
    assert_eq!(
        outcome(
            "fn main() -> int {\n\
             \x20   let b = 6\n\
             \x20   let b = b + 4\n\
             \x20   var b = b\n\
             \x20   b += 32\n\
             \x20   b - 42\n\
             }\n"
        ),
        Outcome::Exit(0)
    );
}

// -- integer literals meet their context (issue #14) ------------------------

#[test]
fn int_min_is_writable_in_every_annotated_spelling() {
    // wolf-std F-0025 shape 1: every spelling of -2^63 with an `int`/`i64`
    // context is the value, not an i32 overflow. The literal stays
    // unconstrained through negation and literal-only arithmetic
    // (`[arith.literal.default]` applies at the binding, not the operator).
    assert_eq!(
        outcome(
            "fn main() -> int {\n\
             \x20   const A: int = -9223372036854775808\n\
             \x20   let b: int = -9223372036854775807 - 1\n\
             \x20   let c: int = 0 - 9223372036854775807 - 1\n\
             \x20   let d: i64 = -9223372036854775808\n\
             \x20   if A == b { if b == c { if c == d { return 0 } } }\n\
             \x20   1\n\
             }\n"
        ),
        Outcome::Exit(0)
    );
}

#[test]
fn an_annotated_binding_widens_where_the_default_would_not() {
    // Shape 2 is a RULE, not a bug (wolfc agrees at pin ad6cef7: `var k = 0`
    // lowers to an i32 constant): the binding is the defaulting context, so
    // a literal that does not fit i32 traps THERE, and an annotation is the
    // spelling that widens it.
    assert_eq!(
        outcome("fn main() -> int {\n\x20   let x: int = 4503599627370496\n\x20   x - x\n}\n"),
        Outcome::Exit(0),
    );
}

#[test]
fn a_literal_outside_i32_traps_at_the_unannotated_binding() {
    let trap = trap_of("fn main() -> int {\n\x20   var k = 4503599627370496\n\x20   k - k\n}\n");
    assert_eq!(trap.kind, TrapKind::Overflow);
}

#[test]
fn the_declared_return_type_types_the_returned_literal() {
    // Shape 3: `int_max() - 1` is `int` arithmetic because the signature
    // says `-> int` — the same-file and cross-module cases go through the
    // same coercion, so the module boundary cannot lose the type again.
    assert_eq!(
        outcome(
            "fn int_max() -> int {\n\
             \x20   9223372036854775807\n\
             }\n\
             fn main() -> int {\n\
             \x20   let m = int_max() - 1\n\
             \x20   if m == 9223372036854775806 { 0 } else { 1 }\n\
             }\n"
        ),
        Outcome::Exit(0)
    );
}

// -- the X1 mode law's dynamic residue (issue #15) --------------------------

#[test]
fn a_fn_value_call_missing_the_declared_mut_is_refused_not_run_wrong() {
    // The static E1007 half lives in sema (resolve rejects direct calls);
    // a call through a function *value* is the residue the static tier
    // cannot see. Running it would copy the argument and lose the
    // writeback — a silently wrong answer — and `[conf.trap.map]` gives
    // E1007 no trap kind, so the machine refuses.
    let outcome = outcome(
        "fn bump(mut n: int) { n += 1 }\n\
         fn main() -> int {\n\
         \x20   let f = bump\n\
         \x20   var x = 1\n\
         \x20   f(x)\n\
         \x20   x - 1\n\
         }\n",
    );
    match outcome {
        Outcome::Unsupported(reason) => {
            assert!(reason.contains("E1007"), "{reason}");
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_mut_receiver_method_on_a_bare_call_site_traps_with_the_mode_named() {
    // wolf-interp#37, `corpus/typecheck/receiver_bare_mut.lu`'s shape: X1
    // binds receiver modes at the call site, and the compiler refuses the
    // bare spelling with E0804. This machine ran it to the mutated answer
    // through 0.1.13 (exit 42 on the corpus witness) — the silently wrong
    // class. Now the call-site marker is demanded at call evaluation:
    // `trap(exclusivity)`, the mode family's kind, with both spans (the
    // call and the `mut self` declaration).
    let trap = trap_of(
        "struct Counter { n: int }\n\
         impl Counter {\n\
         \x20   fn bump(mut self) -> int {\n\
         \x20       self.n = self.n + 1\n\
         \x20       self.n\n\
         \x20   }\n\
         }\n\
         fn main() -> int {\n\
         \x20   var c = Counter { n: 41 }\n\
         \x20   c.bump()\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::Exclusivity);
    assert_eq!(trap.rule, Rule::ModeMut);
    assert_eq!(trap.rule.anchor(), "mem.tier0.mode.mut");
    assert!(trap.message.contains("E0804"), "{}", trap.message);
    assert!(trap.message.contains("(mut c)"), "{}", trap.message);
    assert!(trap.secondary.is_some(), "the declaration site is spanned");
}

#[test]
fn the_marked_spellings_of_a_mut_receiver_still_run() {
    // The legal spellings are untouched: the user impl's `(mut c).bump()`
    // and the builtin pair `(mut xs).push`/`(mut xs).pop`.
    assert_eq!(
        outcome(
            "struct Counter { n: int }\n\
             impl Counter {\n\
             \x20   fn bump(mut self) -> int {\n\
             \x20       self.n = self.n + 1\n\
             \x20       self.n\n\
             \x20   }\n\
             }\n\
             fn main() -> int {\n\
             \x20   var c = Counter { n: 41 }\n\
             \x20   (mut c).bump() - 42\n\
             }\n",
        ),
        Outcome::Exit(0)
    );
    assert_eq!(
        outcome(
            "fn main() -> int {\n\
             \x20   var xs = List[int]()\n\
             \x20   (mut xs).push(7)\n\
             \x20   let last = (mut xs).pop() else 0\n\
             \x20   last - 7\n\
             }\n",
        ),
        Outcome::Exit(0)
    );
}

#[test]
fn the_recoverable_list_reads_answer_the_none_row() {
    // `[mem.list.pop]` (wolf-lang#274, wolf-lang#277): `pop` on an empty list, `get`
    // outside `0..len`, and `first`/`last` on an empty list are the
    // payload-free tag `none`. No third outcome: none of the four faults on
    // any input, and the tag is `none` in every case — never `OutOfBounds`,
    // the CapCase mark that retired with the clause (W0603).
    assert_eq!(
        stdout(
            "fn main() -> !int {\n\
             \x20   var xs = List[int]()\n\
             \x20   let e = (mut xs).pop()\n\
             \x20   print(\"{e}\")\n\
             \x20   let d = (mut xs).pop() else 7\n\
             \x20   let g = xs.get(0) else 8\n\
             \x20   let f = xs.first() else 9\n\
             \x20   let l = xs.last() else 10\n\
             \x20   print(\"{d} {g} {f} {l}\")\n\
             \x20   0\n\
             }\n",
        ),
        "none\n7 8 9 10\n"
    );
    // The four reads answer the value when there is one, so the `none` row is
    // absence and not a blanket refusal.
    assert_eq!(
        stdout(
            "fn main() -> !int {\n\
             \x20   var xs = List[int]()\n\
             \x20   (mut xs).push(3)\n\
             \x20   (mut xs).push(2)\n\
             \x20   let g = xs.get(0) else 0\n\
             \x20   let f = xs.first() else 0\n\
             \x20   let l = xs.last() else 0\n\
             \x20   let p = (mut xs).pop() else 0\n\
             \x20   print(\"{g} {f} {l} {p}\")\n\
             \x20   0\n\
             }\n",
        ),
        "3 3 2 2\n"
    );
}

#[test]
fn the_subscript_stays_the_faulting_twin_of_get() {
    // `[mem.list.pop]`: "The subscript `xs[i]` stays the faulting twin: an
    // index outside the list traps `bounds` (`[mem.ub.defined]`), which is
    // exactly the relation `s.get(a..b)` has to `s[a..b]`." Ruling the reads
    // recoverable did not make the subscript recoverable.
    let trap = trap_of(
        "fn main() -> int {\n\
         \x20   var xs = List[int]()\n\
         \x20   (mut xs).push(1)\n\
         \x20   xs[3]\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::Bounds);
    assert_eq!(trap.rule.anchor(), "mem.ub.defined");
}

#[test]
fn a_bare_builtin_mutating_call_traps_and_a_reading_one_does_not() {
    // `List.push` is the builtin surface's mut-receiver arm; a bare `len`
    // or `xs[i]` read keeps running exactly as before — the demand is only
    // where the receiver mode is `mut`.
    let trap = trap_of(
        "fn main() -> int {\n\
         \x20   var xs = List[int]()\n\
         \x20   xs.push(7)\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::Exclusivity);
    assert!(trap.message.contains("E0804"), "{}", trap.message);

    assert_eq!(
        outcome(
            "fn main() -> int {\n\
             \x20   var xs = List[int]()\n\
             \x20   (mut xs).push(3)\n\
             \x20   xs.len - xs[0] + 2\n\
             }\n",
        ),
        Outcome::Exit(0)
    );
}

#[test]
fn a_prim_impl_dispatches_through_the_trait_qualified_call() {
    // wolf-interp#34's third shape (upstream #119, the no-synthesis substrate):
    // `impl Text for int` registers under the spelling `int` exactly as a
    // nominal does, and the trait-qualified call reaches it for an
    // int-typed receiver. The literal leg stays undispatched on BOTH
    // machines (`Text.text(7)` types the literal i32 upstream —
    // prim_impl.lu's own header leaves it with the implementing
    // campaign), so the second program declines rather than guessing.
    let run = run("trait Text {\n\
         \x20   fn text(x: Self) -> str\n\
         }\n\
         impl Text for int {\n\
         \x20   fn text(x: Self) -> str { \"n\" }\n\
         }\n\
         fn main() -> !int {\n\
         \x20   let n: int = 7\n\
         \x20   print(Text.text(n))\n\
         \x20   0\n\
         }\n");
    assert_eq!(run.outcome, Outcome::Exit(0));
    assert_eq!(String::from_utf8(run.stdout).expect("utf-8"), "n\n");

    let literal = outcome(
        "trait Text {\n\
         \x20   fn text(x: Self) -> str\n\
         }\n\
         impl Text for int {\n\
         \x20   fn text(x: Self) -> str { \"n\" }\n\
         }\n\
         fn main() -> !int {\n\
         \x20   print(Text.text(7))\n\
         \x20   0\n\
         }\n",
    );
    assert!(
        matches!(literal, Outcome::Unsupported(_)),
        "the literal leg is D49's campaign, not this machine's guess: {literal:?}"
    );
}

// -- the lent receiver (issue #24) ------------------------------------------

#[test]
fn a_lent_receiver_is_the_same_machine_only_cheaper() {
    // `List.push` used to cost the whole list: `read_path` copied it out,
    // `eval_method` copied it again to compare against, the comparison walked
    // it, and the write-back copied it back — four traversals per element
    // appended, so a loop of pushes was quadratic. Lending the receiver
    // (`Lend`) removes all four without moving a single observable: what this
    // asserts is the *semantics*, and the corpus report being byte-identical
    // across the change is what asserts the rest.
    assert_eq!(
        stdout(
            "fn main() -> int {\n\
             \x20   var xs = List[int]()\n\
             \x20   var i = 0\n\
             \x20   while i < 200 {\n\
             \x20       (mut xs).push(i * 2)\n\
             \x20       i = i + 1\n\
             \x20   }\n\
             \x20   print(\"{xs.len} {xs[0]} {xs[199]}\")\n\
             \x20   0\n\
             }\n",
        ),
        "200 0 398\n"
    );
}

#[test]
fn a_lend_hands_the_receiver_back_when_the_method_traps() {
    // `push` of a literal outside the element type faults `overflow`
    // (`[arith.checked]`). The receiver was lent, so the slot held
    // `Value::Unit` while the builtin ran, and it has to be back in the slot
    // whatever the call did — were the placeholder left behind, a later
    // `xs.len` would refuse ("`()` has no member `len`").
    //
    // The provocation was `pop` on an empty list until wolf-lang#274:
    // `[mem.list.pop]` rules that answer to be the `none` row, so `pop` no
    // longer faults on any input. `push` lends its receiver at the same
    // `check_home_write` site and traps AFTER the lend and before the store,
    // so the claim under test is unchanged and only the trap kind moved.
    //
    // Until r05 this test read the slot from a `defer` that ran on the way
    // out. `[conf.trap.exit]` now rules that a trap runs NO defer anywhere
    // (wolf-lang#209), so in a compiled program the restored slot is no
    // longer observable from wolf code at all: the trap IS the end. What is
    // asserted here is therefore the half that survives — the trap's kind,
    // and that nothing was printed on the way out — and the restore itself is
    // observed where a session outlives its trap, in
    // `tests/repl_session.rs::a_lent_receiver_is_back_in_its_slot_after_the_trap`
    // (`[repl.trap.alive]`).
    let run = run("fn main() -> int {\n\
         \x20   var xs = List[int]()\n\
         \x20   (mut xs).push(1)\n\
         \x20   defer print(\"after={xs.len}\")\n\
         \x20   (mut xs).push(9223372036854775808)\n\
         \x20   xs.len\n\
         }\n");
    match &run.outcome {
        Outcome::Trap(trap) => assert_eq!(trap.kind, TrapKind::Overflow),
        other => panic!("expected the overflow trap, got {other:?}"),
    }
    assert_eq!(String::from_utf8(run.stdout).expect("utf-8"), "");
}

#[test]
fn a_trap_abandons_every_pending_defer_at_the_root() {
    // `[conf.trap.exit]` (r05's sentence, wolf-lang#209): "A trap runs no
    // `defer` or `errdefer`, anywhere" — in the root domain death is
    // immediate, so the pending scope-exit effects of the trapping scope AND
    // of every scope enclosing it are abandoned. This is the reduced form of
    // `corpus/faults/trap_skips_root_defers.lu`.
    //
    // The inner block is the control: its defer runs at the inner block's own
    // exit, BEFORE the trap. Without it a green here could not tell "the
    // pending defer was abandoned" from "defers do not run at all".
    let run = run("fn main() -> int {\n\
         \x20   defer print_raw(\" root-defer\")\n\
         \x20   {\n\
         \x20       defer print_raw(\" inner-defer\")\n\
         \x20       print_raw(\"inner\")\n\
         \x20   }\n\
         \x20   print_raw(\" before-trap\")\n\
         \x20   assert(1 == 2)\n\
         \x20   0\n\
         }\n");
    match &run.outcome {
        Outcome::Trap(trap) => assert_eq!(trap.kind, TrapKind::Assert),
        other => panic!("expected the assert trap, got {other:?}"),
    }
    assert_eq!(
        String::from_utf8(run.stdout).expect("utf-8"),
        "inner inner-defer before-trap"
    );
}

#[test]
fn a_trap_abandons_the_pending_defers_of_every_frame_it_unwinds() {
    // "…and of every scope enclosing it" reaches through CALLS too: the
    // callee's pending defer and the caller's are both abandoned, and so is
    // the caller's `errdefer` (a trap is not an error value — it never takes
    // the error path, it takes no path).
    let run = run("fn deep() -> int {\n\
         \x20   defer print_raw(\" callee-defer\")\n\
         \x20   assert(1 == 2)\n\
         \x20   0\n\
         }\n\
         fn main() -> int {\n\
         \x20   defer print_raw(\" caller-defer\")\n\
         \x20   errdefer print_raw(\" caller-errdefer\")\n\
         \x20   print_raw(\"before\")\n\
         \x20   deep()\n\
         }\n");
    match &run.outcome {
        Outcome::Trap(trap) => assert_eq!(trap.kind, TrapKind::Assert),
        other => panic!("expected the assert trap, got {other:?}"),
    }
    assert_eq!(String::from_utf8(run.stdout).expect("utf-8"), "before");
}

#[test]
fn a_two_phase_receiver_still_reads_itself_through_the_parent() {
    // The lend is taken AFTER the arguments are evaluated, precisely so
    // `(mut xs).push(xs.len)` still reads `xs` through its parent while the
    // receiver's fresh tag is Reserved (`corpus/memory/prov_two_phase.lu`).
    // Taking it earlier would hand the argument a placeholder.
    assert_eq!(
        stdout(
            "fn main() -> int {\n\
             \x20   var xs = List[int]()\n\
             \x20   (mut xs).push(7)\n\
             \x20   (mut xs).push(xs.len)\n\
             \x20   print(\"{xs[0]} {xs[1]} {xs.len}\")\n\
             \x20   0\n\
             }\n",
        ),
        "7 1 2\n"
    );
}

#[test]
fn a_read_only_method_on_a_lent_receiver_is_not_a_write() {
    // `[mem.region.freeze.4]` (issue #20): a method that only read its
    // receiver performed a read, legal through frozen data to any depth. The
    // lend must not turn putting the value back into a write, or every
    // `frozen.words()` would fault.
    assert_eq!(
        outcome(
            "fn main() -> int {\n\
             \x20   let held = freeze region r {\n\
             \x20       var xs = List[int]()\n\
             \x20       (mut xs).push(3)\n\
             \x20       xs\n\
             \x20   }\n\
             \x20   held.len - 1\n\
             }\n",
        ),
        Outcome::Exit(0)
    );
}

// -- #28: the CoW list spine ------------------------------------------------
//
// `Value::List` shares its element vector behind an `Arc`; every write path
// diverges its copy first (`Arc::make_mut`). These litmuses pin the property
// that makes the sharing invisible: no program can distinguish the CoW spine
// from the plain `Vec` it replaced — only the clock could, and the clock is
// not a value.

#[test]
fn a_read_mode_list_argument_shares_and_the_caller_keeps_its_list() {
    // `[mem.tier0.mode.read]`: the callee sees the caller's list, the caller
    // observes no change — under CoW the argument is a refcount bump, and
    // this pins that the caller's value survives the call intact.
    let out = stdout(
        "fn peek(xs: List[int]) -> int { xs.len }\n\
         fn main() -> !int {\n\
             var xs = List[int]()\n\
             (mut xs).push(7)\n\
             (mut xs).push(9)\n\
             let a = peek(xs)\n\
             let b = peek(xs)\n\
             print(\"{a} {b} {xs.len}\")\n\
             0\n\
         }\n",
    );
    assert_eq!(out, "2 2 2\n");
}

#[test]
fn a_donor_push_after_a_container_insert_diverges_the_spines() {
    // `(mut outer).push(inner)` retains the donor and shares the spine;
    // the donor's next push must diverge it — `outer[0]` is a snapshot,
    // exactly as the plain `Vec` copy left it.
    let out = stdout(
        "fn main() -> !int {\n\
             var inner = List[int]()\n\
             (mut inner).push(5)\n\
             var outer = List()\n\
             (mut outer).push(inner)\n\
             (mut inner).push(6)\n\
             print(\"{outer[0].len} {inner.len}\")\n\
             0\n\
         }\n",
    );
    assert_eq!(out, "1 2\n");
}

#[test]
fn a_donor_element_write_leaves_the_snapshot_element() {
    // The place-projection write (`inner[0] = …`) goes through the CoW
    // divergence too: the inserted snapshot's element is untouched.
    let out = stdout(
        "fn main() -> !int {\n\
             var inner = List[int]()\n\
             (mut inner).push(5)\n\
             var outer = List()\n\
             (mut outer).push(inner)\n\
             inner[0] = 9\n\
             print(\"{outer[0][0]} {inner[0]}\")\n\
             0\n\
         }\n",
    );
    assert_eq!(out, "5 9\n");
}

#[test]
fn a_moved_list_still_traps_use_after_move() {
    // The spine is shared machinery, not shared SEMANTICS: `let ys = xs`
    // is still a move (`[mem.tier0.move.1]`), and the CoW change must not
    // quietly turn moves into copies.
    let trap = trap_kind(
        "fn main() -> !int {\n\
             var xs = List[int]()\n\
             (mut xs).push(1)\n\
             let ys = xs\n\
             (mut xs).push(2)\n\
             print(\"{ys.len}\")\n\
             0\n\
         }\n",
    );
    assert_eq!(trap, TrapKind::UseAfterMove);
}

#[test]
fn the_same_list_twice_as_read_arguments_is_two_shares() {
    // `f(xs, xs)` — Shared + Shared is legal, and both parameters see the
    // same length; neither copy is ever materialized.
    let out = stdout(
        "fn both(a: List[int], b: List[int]) -> int { a.len + b.len }\n\
         fn main() -> !int {\n\
             var xs = List[int]()\n\
             (mut xs).push(3)\n\
             print(\"{both(xs, xs)}\")\n\
             0\n\
         }\n",
    );
    assert_eq!(out, "2\n");
}

#[test]
fn a_donor_pop_leaves_the_snapshot_whole() {
    // `pop` is the other write path; the container-insert snapshot keeps
    // both elements while the donor shrinks.
    let out = stdout(
        "fn main() -> !int {\n\
             var inner = List[int]()\n\
             (mut inner).push(4)\n\
             (mut inner).push(8)\n\
             var outer = List()\n\
             (mut outer).push(inner)\n\
             let last = (mut inner).pop()\n\
             print(\"{last} {inner.len} {outer[0].len}\")\n\
             0\n\
         }\n",
    );
    assert_eq!(out, "8 1 2\n");
}

// -- #25: the container knows its home ---------------------------------------
//
// `Value::List` carries the region charged at its allocation site, exactly as
// `Value::Struct` has since `7730fc52`, and every access consults it: a `Freed` home
// faults `[mem.region.intra.2]` at the access, a `Frozen` one faults writes
// `[mem.region.freeze.1]`. The compiler's half is E1010, a static refusal at
// `mem`; these litmuses pin the dynamic complement — and the negatives pin
// that the catch never fires early.

#[test]
fn a_list_escaping_its_freed_region_faults_on_read() {
    // The #25 reproducer, read arm (`corpus/memory/region_escape_container.lu`'s
    // shape): the escaped list's home is freed wholesale at the sugar-block
    // exit, so `keep.len` — an access through the container — faults with the
    // region named, instead of running to a clean exit.
    let trap = trap_of(
        "fn main() -> !int {\n\
         \x20   var keep = List[int]()\n\
         \x20   region tmp {\n\
         \x20       keep = List[int]()\n\
         \x20       (mut keep).push(7)\n\
         \x20   }\n\
         \x20   if keep.len == 1 { 0 } else { 1 }\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule, Rule::RegionFree);
    assert_eq!(trap.rule.anchor(), "mem.region.intra.2");
    // The region is named and its creation site is the secondary span.
    let (created, _) = trap.secondary.expect("the creation site is reported");
    assert!(created.start < trap.span.start);
}

#[test]
fn a_list_escaping_its_freed_region_faults_on_write() {
    // The write arm: `push` into the freed region's storage. The fault fires
    // at the receiver access, before anything diverges — a trapping write
    // mutates nothing.
    let trap = trap_of(
        "fn main() -> !int {\n\
         \x20   var keep = List[int]()\n\
         \x20   region tmp {\n\
         \x20       keep = List[int]()\n\
         \x20       (mut keep).push(7)\n\
         \x20   }\n\
         \x20   (mut keep).push(9)\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule.anchor(), "mem.region.intra.2");

    // The element-write spelling reaches the same fault through the path
    // walk (`write_refusal`), not the method surface.
    let trap = trap_of(
        "fn main() -> !int {\n\
         \x20   var keep = List[int]()\n\
         \x20   region tmp {\n\
         \x20       keep = List[int]()\n\
         \x20       (mut keep).push(7)\n\
         \x20   }\n\
         \x20   keep[0] = 5\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule.anchor(), "mem.region.intra.2");
}

#[test]
fn a_struct_escaping_its_freed_region_faults_the_same_way() {
    // `corpus/memory/region_escape_local.lu`'s shape — the struct sibling.
    // The home machinery existed since `7730fc52`; `859a23b9` makes ACCESS consult it,
    // so the read of `keep.value` faults instead of answering 7. #276
    // (wolf-interp#271): over a `List`-holding `Node`, as wolf-lang#824 rewrote the
    // row; the scalar-only `Node` names no region (`[mem.region.scalar]`)
    // and crosses the free as an `int` does.
    let trap = trap_of(
        "struct Node { value: int, seen: List[int] }\n\
         fn main() -> !int {\n\
         \x20   var keep = Node { value: 0, seen: List[int]() }\n\
         \x20   region tmp {\n\
         \x20       keep = Node { value: 7, seen: List[int]() }\n\
         \x20   }\n\
         \x20   if keep.value == 7 { 0 } else { 1 }\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule.anchor(), "mem.region.intra.2");
    assert_eq!(
        outcome(
            "struct Node { value: int }\n\
             fn main() -> !int {\n\
             \x20   var keep = Node { value: 0 }\n\
             \x20   region tmp {\n\
             \x20       keep = Node { value: 7 }\n\
             \x20   }\n\
             \x20   if keep.value == 7 { 0 } else { 1 }\n\
             }\n",
        ),
        Outcome::Exit(0),
        "a scalar-only struct names no region"
    );
}

#[test]
fn a_write_through_a_frozen_list_traps_region_fault() {
    // Freeze parity — the struct freeze litmus duplicated for a list
    // (`[mem.region.freeze.1]` on list value paths). The named-region shape:
    // built under `in r`, frozen after — the home travels with the value.
    let trap = trap_of(
        "fn main() -> !int {\n\
         \x20   let r = region(rc)\n\
         \x20   var xs = in r {\n\
         \x20       var l = List[int]()\n\
         \x20       (mut l).push(1)\n\
         \x20       l\n\
         \x20   }\n\
         \x20   let frozen = freeze r\n\
         \x20   (mut xs).push(2)\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule, Rule::RegionFreeze);
    assert_eq!(trap.rule.anchor(), "mem.region.freeze.1");

    // The element write is the other divergence point; same fault.
    let trap = trap_of(
        "fn main() -> !int {\n\
         \x20   let r = region(rc)\n\
         \x20   var xs = in r {\n\
         \x20       var l = List[int]()\n\
         \x20       (mut l).push(1)\n\
         \x20       l\n\
         \x20   }\n\
         \x20   let frozen = freeze r\n\
         \x20   xs[0] = 9\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule.anchor(), "mem.region.freeze.1");

    // Reads stay legal forever (`[mem.region.edge.imm]`), and rebinding the
    // binding replaces what it holds without touching frozen storage — the
    // same twin the struct litmus pins.
    let source = "fn main() -> !int {\n\
                  \x20   let r = region(rc)\n\
                  \x20   var xs = in r {\n\
                  \x20       var l = List[int]()\n\
                  \x20       (mut l).push(4)\n\
                  \x20       l\n\
                  \x20   }\n\
                  \x20   let frozen = freeze r\n\
                  \x20   let seen = xs[0]\n\
                  \x20   xs = List[int]()\n\
                  \x20   (mut xs).push(6)\n\
                  \x20   if seen == 4 && xs.len == 1 && xs[0] == 6 { 0 } else { 1 }\n\
                  }\n";
    assert_eq!(outcome(source), Outcome::Exit(0));
}

#[test]
fn a_list_outliving_a_scope_with_a_live_region_reads_clean() {
    // The catch must NOT fire early: a container outliving the block that
    // built it is legal while its region lives — only `Freed` faults. The
    // list here is built in `r` inside an `in r` block, read long after the
    // block closed, and `r` is still alive.
    let source = "fn build(n: int) -> List[int] {\n\
                  \x20   var xs = List[int]()\n\
                  \x20   var i = 0\n\
                  \x20   while i < n {\n\
                  \x20       (mut xs).push(i)\n\
                  \x20       i = i + 1\n\
                  \x20   }\n\
                  \x20   xs\n\
                  }\n\
                  fn main() -> !int {\n\
                  \x20   let r = region(rc)\n\
                  \x20   var xs = in r { build(4) }\n\
                  \x20   (mut xs).push(9)\n\
                  \x20   if xs.len == 5 && xs[2] == 2 && xs[4] == 9 { 0 } else { 1 }\n\
                  }\n";
    assert_eq!(outcome(source), Outcome::Exit(0));
}

// -- #38: nested named fns (the compiler's #116b twin) ----------------------

#[test]
fn a_capture_free_nested_fn_binds_like_a_let_and_runs_every_provenance() {
    // `typecheck/nested_fn_value.lu`'s three shapes in one fixture: direct
    // call, pass to a higher-order fn, bind-and-call. The nested fn is the
    // closure recipe with a declared signature and NO captures.
    let source = "fn apply(f: fn(int) -> bool, v: int) -> bool { f(v) }\n\
                  fn main() -> !int {\n\
                  \x20   fn odd(v: int) -> bool {\n\
                  \x20       let m = v % 2\n\
                  \x20       m == 1\n\
                  \x20   }\n\
                  \x20   if odd(3) { print(\"odd\") } else { return 1 }\n\
                  \x20   if apply(odd, 5) {} else { return 2 }\n\
                  \x20   let g = odd\n\
                  \x20   if g(7) { print(\"yes\") } else { return 3 }\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(outcome(source), Outcome::Exit(0));
    assert_eq!(stdout(source), "odd\nyes\n");
}

#[test]
fn a_nested_fn_may_call_module_items_and_prelude_names() {
    // Free names that resolve at module or prelude level are not captures:
    // the refused set is enclosing LOCALS only.
    let source = "fn double(v: int) -> int { v * 2 }\n\
                  fn main() -> !int {\n\
                  \x20   fn shout(v: int) -> int { print(\"{v}\"); double(v) }\n\
                  \x20   if shout(4) == 8 { 0 } else { 1 }\n\
                  }\n";
    assert_eq!(outcome(source), Outcome::Exit(0));
    assert_eq!(stdout(source), "4\n");
}

#[test]
fn a_nested_fn_capturing_an_enclosing_local_refuses_by_name() {
    // `typecheck/nested_fn_capture.lu`: a capture means an environment, and
    // the env machinery belongs to closure VALUES a binding claims. The
    // refusal names the local and points at the closure spelling — parity
    // with the compiler's scoped v1, never a silent miscompile of `base`.
    let Outcome::Unsupported(reason) = outcome(
        "fn main() -> !int {\n\
         \x20   let base = 4\n\
         \x20   fn plus(v: int) -> int { v + base }\n\
         \x20   if plus(1) == 5 { 0 } else { 1 }\n\
         }\n",
    ) else {
        panic!("a capturing nested fn must refuse");
    };
    assert!(reason.contains("`base`"), "{reason}");
    assert!(reason.contains("bind a closure instead"), "{reason}");
}

#[test]
fn the_nested_fn_scoped_out_shapes_refuse_by_name() {
    // Generics and an error row on the nested return are the compiler's
    // refused set too — refusing THERE and here is parity. Parameter modes
    // left the set at wolf-lang#485 (wolf-lang#466) and here at #172
    // (wolf-interp#169): `a_nested_fn_with_a_mode_is_a_module_fns_call`.
    for (source, needle) in [
        (
            "fn main() -> !int {\n\
             \x20   fn id[T](v: T) -> T { v }\n\
             \x20   if id(1) == 1 { 0 } else { 1 }\n\
             }\n",
            "generics",
        ),
        (
            "fn main() -> !int {\n\
             \x20   fn pick(v: int) -> int ! {none} { v }\n\
             \x20   if pick(1) == 1 { 0 } else { 1 }\n\
             }\n",
            "error row",
        ),
    ] {
        let Outcome::Unsupported(reason) = outcome(source) else {
            panic!("expected a by-name refusal for: {source}");
        };
        assert!(reason.contains(needle), "{reason} vs {needle}");
    }
}

#[test]
fn a_nested_fn_with_a_mode_is_a_module_fns_call() {
    // wolf-lang#485 (wolf-lang#466), mirrored at #172 (wolf-interp#169): a nested fn's
    // `mut` parameter is the module fn's — the write reaches the caller's
    // place — and a call that does not spell the mode is E1007's static rule,
    // which the evaluator refuses by name rather than run unwritten-back.
    let wrote = "fn main() -> !int {\n\
                 \x20   fn bump(mut v: int) { v = v + 1 }\n\
                 \x20   var n = 41\n\
                 \x20   bump(mut n)\n\
                 \x20   if n == 42 { 0 } else { 1 }\n\
                 }\n";
    assert_eq!(outcome(wrote), Outcome::Exit(0));
    let unspelled = "fn main() -> !int {\n\
                     \x20   fn bump(mut v: int) { v = v + 1 }\n\
                     \x20   bump(1)\n\
                     \x20   0\n\
                     }\n";
    let Outcome::Unsupported(reason) = outcome(unspelled) else {
        panic!("expected a by-name refusal");
    };
    assert!(reason.contains("call-site mode"), "{reason}");
}

#[test]
fn a_nested_fn_shadowing_is_scoped_to_its_block() {
    // The binding is a `let`: it lives in the block that declared it and is
    // gone after — a later same-name call resolves the module fn, exactly as
    // a shadowed `let` would.
    let source = "fn tag() -> int { 1 }\n\
                  fn main() -> !int {\n\
                  \x20   var first = 0\n\
                  \x20   {\n\
                  \x20       fn tag() -> int { 2 }\n\
                  \x20       first = tag()\n\
                  \x20   }\n\
                  \x20   if first == 2 && tag() == 1 { 0 } else { 1 }\n\
                  }\n";
    assert_eq!(outcome(source), Outcome::Exit(0));
}

// -- numeric-literal adoption (`[type.numlit]`) ------------------------

#[test]
fn an_integer_literal_adopts_a_float_annotation() {
    // `[type.numlit.adopt]`: a bare `{integer}` literal in a float
    // position resolves as that float — `let x: f64 = 5` binds `5.0`. The
    // proof it is genuinely a float, not an int that happens to print the
    // same, is a following float division reading `2.5`.
    let source = "fn main() -> !int {\n\
                  \x20   let x: f64 = 5\n\
                  \x20   print(\"{x / 2}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "2.5\n");
}

#[test]
fn float_division_is_sound_under_a_float_expectation() {
    // Numeric-literal soundness: `let x: f64 = 1 / 2` is `0.5` — both literals
    // adopt `f64` BEFORE `/` runs, so it is float division, not the C
    // integer-division footgun (`[type.numlit.propagate]`).
    assert_eq!(
        stdout("fn main() -> !int { let x: f64 = 1 / 2\nprint(\"{x}\")\n0 }\n"),
        "0.5\n"
    );
    // The int twin: no float context, so the literals default to int and `/`
    // is integer division (`[type.numlit.default]`).
    assert_eq!(
        stdout("fn main() -> !int { let n: int = 1 / 2\nprint(\"{n}\")\n0 }\n"),
        "0\n"
    );
}

#[test]
fn the_arithmetic_bridge_propagates_adoption_through_a_term() {
    // `[type.numlit.propagate]`: `c * 1.8 + 32` with `c: f64` adopts the
    // bare `32` as `f64` because the whole term is float.
    assert_eq!(
        stdout("fn main() -> !int { let c: f64 = 100.0\nprint(\"{c * 1.8 + 32}\")\n0 }\n"),
        "212\n"
    );
    // The comparison bridge (the no-synthesis lineage): `c <= 200` adopts the `200`.
    assert_eq!(
        stdout("fn main() -> !int { let c: f64 = 5.0\nif c <= 200 { print(\"yes\") }\n0 }\n"),
        "yes\n"
    );
}

#[test]
fn a_concrete_int_value_never_adopts_a_float_type() {
    // `[type.numlit.value]`: adoption is a LITERAL's privilege. Once
    // `let n = 0` names the value, `n` is an int value and `let x: f64 = n` is
    // REFUSED — a dynamic machine must not silently let the value adopt where
    // wolfc's `IntFrozen` state keeps them apart. The spelled fix is `n as f64`.
    let source = "fn main() -> !int {\n\
                  \x20   let n = 0\n\
                  \x20   let x: f64 = n\n\
                  \x20   0\n\
                  }\n";
    let Outcome::Unsupported(reason) = outcome(source) else {
        panic!("a value adopting a float type must be refused: {source}");
    };
    assert!(reason.contains("literal's privilege"), "{reason}");
}

#[test]
fn a_float_literal_never_satisfies_an_integer_expectation() {
    // `[type.numlit.adopt]`: adoption is one-directional. `let n: int =
    // 0.0` is REFUSED — `0.0` is not an integer denotation, and the kind
    // mismatch stays a mismatch (a leaner checker must not let it through).
    let source = "fn main() -> !int {\n\
                  \x20   let n: int = 0.0\n\
                  \x20   n\n\
                  }\n";
    let Outcome::Unsupported(reason) = outcome(source) else {
        panic!("a float literal satisfying an int expectation must be refused: {source}");
    };
    assert!(reason.contains("one-directional"), "{reason}");
}

// -- comma-grouped binders (`[gram.item.let]`) --------------------------

#[test]
fn a_grouped_binding_evaluates_left_to_right() {
    // the comma-group rule: semantics are exactly the sequence of single bindings — a later
    // binder may read an earlier one, and evaluation order is textual.
    let source = "fn main() -> !int {\n\
                  \x20   var i = 0, c = i + 1\n\
                  \x20   let a = 1, b = a + c\n\
                  \x20   print(\"{i}{c}{a}{b}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "0112\n");
}

#[test]
fn a_grouped_binder_destructures_like_a_single_one() {
    // Each binder carries its own pattern: `let a = 1, (x, y) = pair` is the
    // single-binding destructure twice ([gram.item.let]).
    let source = "fn main() -> !int {\n\
                  \x20   let a = 1, (x, y) = (2, 3)\n\
                  \x20   if a + x + y == 6 { 0 } else { 1 }\n\
                  }\n";
    assert_eq!(outcome(source), Outcome::Exit(0));
}

// -- s128: element-wise destructure moves (`[mem.tier0.move.2]`) -------------

#[test]
fn a_destructure_moves_only_the_elements_it_binds() {
    // The s128 discipline (#173): `let (x, _) = p` moves `p.0` ONLY — the
    // wildcard touches nothing, and `p.1` stays readable after the
    // destructure (each element its own place). The corpus pins this as
    // `memory/destructure_partial_live.lu`.
    let source = "struct Inner { n: int }\n\
                  fn main() -> !int {\n\
                  \x20   var p = (Inner { n: 1 }, Inner { n: 2 })\n\
                  \x20   let (x, _) = p\n\
                  \x20   let b = p.1.n\n\
                  \x20   print(\"{x.n} {b}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "1 2\n");
}

#[test]
fn reading_the_element_a_destructure_moved_traps_use_after_move() {
    // The fault twin (`memory/destructure_partial_move.lu`): the destructure
    // moved `p.0`, so `p.0.n` afterwards is use-after-move — E1001's dynamic
    // meaning per `[conf.trap.map]` — while the sibling `p.1.n` read on the
    // line before stays legal.
    let trap = trap_of(
        "struct Inner { n: int }\n\
         fn main() -> !int {\n\
         \x20   var p = (Inner { n: 1 }, Inner { n: 2 })\n\
         \x20   let (x, _) = p\n\
         \x20   let b = p.1.n\n\
         \x20   let c = p.0.n\n\
         \x20   x.n + b + c\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::UseAfterMove);
    assert_eq!(trap.rule.anchor(), "mem.tier0.move.2");
    // The secondary span names the element that moved, not the whole tuple.
    let (_, note) = trap.secondary.expect("the move site is reported");
    assert!(note.contains("p[0]"), "{note}");
}

#[test]
fn copy_shaped_elements_leave_the_source_whole() {
    // `[mem.tier0.move.3]`: copy-shaped elements copy, so destructuring a
    // tuple of ints leaves every source element live.
    let source = "fn main() -> !int {\n\
                  \x20   let t = (5, 6)\n\
                  \x20   let (m, n) = t\n\
                  \x20   print(\"{m} {n} {t.0} {t.1}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "5 6 5 6\n");
}

#[test]
fn a_nested_destructure_moves_leaf_wise() {
    // The product spine recurses: `let ((a, _), _) = q` consumes `q.0.0`
    // only — both untouched leaves stay live. (`(q.0).1` sidesteps
    // `[gram.lex.intdot]`'s float reading of `0.1`.)
    let source = "struct Inner { n: int }\n\
                  fn main() -> !int {\n\
                  \x20   var q = ((Inner { n: 3 }, Inner { n: 4 }), Inner { n: 5 })\n\
                  \x20   let ((a, _), _) = q\n\
                  \x20   print(\"{a.n} {(q.0).1.n} {q.1.n}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "3 4 5\n");
}

// -- wolf-lang#186: struct patterns (`[gram.pat.struct]`, #179) -----------------------

#[test]
fn a_struct_pattern_binds_shorthand_renamed_reordered_and_rest() {
    // `[gram.pat.struct]`: shorthand binds the field's own name (`x` is
    // `x: x`), `IDENT ':' pattern` renames, fields come in any order, and
    // a trailing `..` ignores the rest on purpose.
    let source = "struct Point { x: int, y: int }\n\
                  fn main() -> !int {\n\
                  \x20   let p = Point { x: 3, y: 4 }\n\
                  \x20   let Point { x, y } = p\n\
                  \x20   let q = Point { x: 9, y: 7 }\n\
                  \x20   let Point { y: seven, x: nine } = q\n\
                  \x20   let r = Point { x: 1, y: 2 }\n\
                  \x20   let Point { x: only, .. } = r\n\
                  \x20   print(\"{x} {y} {nine} {seven} {only}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "3 4 9 7 1\n");
}

#[test]
fn a_struct_destructure_moves_field_wise_and_omission_stays_live() {
    // The s128 element discipline over NAMED fields: `let Holder { a, .. }
    // = h` moves `h.a` ONLY — `h.b` stays readable (each field its own
    // place, `Proj::Field(name)`). The corpus pins this as
    // `memory/struct_destructure_partial_live.lu`.
    let source = "struct Inner { n: int }\n\
                  struct Holder { a: Inner, b: Inner }\n\
                  fn main() -> !int {\n\
                  \x20   var h = Holder { a: Inner { n: 1 }, b: Inner { n: 2 } }\n\
                  \x20   let Holder { a, .. } = h\n\
                  \x20   let k = h.b.n\n\
                  \x20   print(\"{a.n} {k}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "1 2\n");
}

#[test]
fn reading_the_field_a_struct_pattern_moved_traps_use_after_move() {
    // The fault twin (`memory/struct_destructure_partial_move.lu`): the
    // pattern moved `h.a`, so `h.a.n` afterwards is use-after-move —
    // E1001's dynamic meaning — while the sibling `h.b.n` read stays legal.
    let trap = trap_of(
        "struct Inner { n: int }\n\
         struct Holder { a: Inner, b: Inner }\n\
         fn main() -> !int {\n\
         \x20   var h = Holder { a: Inner { n: 1 }, b: Inner { n: 2 } }\n\
         \x20   let Holder { a, .. } = h\n\
         \x20   let ok = h.b.n\n\
         \x20   let bad = h.a.n\n\
         \x20   a.n + ok + bad\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::UseAfterMove);
    assert_eq!(trap.rule.anchor(), "mem.tier0.move.2");
    let (_, note) = trap.secondary.expect("the move site is reported");
    assert!(note.contains("h.a"), "{note}");
}

#[test]
fn copy_shaped_fields_leave_the_source_struct_whole() {
    // Field-granular value semantics: `int` fields copy, so the source
    // struct stays fully live after the destructure.
    let source = "struct Point { x: int, y: int }\n\
                  fn main() -> !int {\n\
                  \x20   let p = Point { x: 5, y: 6 }\n\
                  \x20   let Point { x, y } = p\n\
                  \x20   print(\"{x} {y} {p.x} {p.y}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "5 6 5 6\n");
}

#[test]
fn a_wildcard_field_touches_nothing() {
    // `y: _` names the field but consumes nothing — the wildcard rule of
    // the product spine, per field.
    let source = "struct Inner { n: int }\n\
                  struct Pair { a: Inner, b: Inner }\n\
                  fn main() -> !int {\n\
                  \x20   var p = Pair { a: Inner { n: 7 }, b: Inner { n: 8 } }\n\
                  \x20   let Pair { a, b: _ } = p\n\
                  \x20   print(\"{a.n} {p.b.n}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "7 8\n");
}

#[test]
fn struct_patterns_nest_through_tuples_and_structs_both_ways() {
    // The product spine recurses in both directions: a struct field holding
    // a tuple, a tuple element holding a struct ([gram.pat.struct] nesting;
    // the binder witness's own shapes).
    let source = "struct Point { x: int, y: int }\n\
                  struct Seg { a: Point, b: Point }\n\
                  fn mk() -> (Point, int) { (Point { x: 5, y: 6 }, 9) }\n\
                  fn main() -> !int {\n\
                  \x20   let (Point { x: px, y: py }, n) = mk()\n\
                  \x20   let s = Seg { a: Point { x: 11, y: 12 }, b: Point { x: 13, y: 14 } }\n\
                  \x20   let Seg { a: Point { x: ax, .. }, .. } = s\n\
                  \x20   print(\"{px + py + n} {ax} {s.b.y}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "20 11 14\n");
}

#[test]
fn a_grouped_binder_carries_a_struct_pattern_like_a_single_one() {
    // comma groups admit struct binders — each binder destructures
    // like a single binding, left to right.
    let source = "struct Point { x: int, y: int }\n\
                  fn main() -> !int {\n\
                  \x20   let p = Point { x: 4, y: 5 }\n\
                  \x20   let base = 10, Point { x, .. } = p, tail = base + x\n\
                  \x20   print(\"{tail}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "14\n");
}

#[test]
fn an_unknown_field_in_a_struct_pattern_is_refused_by_the_counterpartys_name() {
    // `[gram.pat.struct]`: unknown fields are the resolve tier's E0403.
    // This machine has no resolve tier for it, so the refusal names the
    // code — never a guess, never a silent skip.
    let Outcome::Unsupported(reason) = outcome(
        "struct Point { x: int, y: int }\n\
         fn main() -> !int {\n\
         \x20   let p = Point { x: 1, y: 2 }\n\
         \x20   let Point { x, z, .. } = p\n\
         \x20   x\n\
         }\n",
    ) else {
        panic!("an unknown field must decline");
    };
    assert!(reason.contains("E0403"), "{reason}");
    assert!(reason.contains("`z`"), "{reason}");
}

#[test]
fn a_struct_pattern_without_rest_names_every_field_or_is_refused() {
    // The loud default: WITHOUT `..` the pattern names every field — the
    // same rule a struct literal lives under. Upstream E0814.
    let Outcome::Unsupported(reason) = outcome(
        "struct Point { x: int, y: int }\n\
         fn main() -> !int {\n\
         \x20   let p = Point { x: 1, y: 2 }\n\
         \x20   let Point { x } = p\n\
         \x20   x\n\
         }\n",
    ) else {
        panic!("a missing field without `..` must decline");
    };
    assert!(reason.contains("E0814"), "{reason}");
    assert!(reason.contains("`y`"), "{reason}");
}

#[test]
fn a_duplicate_field_in_a_struct_pattern_is_refused() {
    // Each field at most once ([gram.pat.struct]; upstream E0814).
    let Outcome::Unsupported(reason) = outcome(
        "struct Point { x: int, y: int }\n\
         fn main() -> !int {\n\
         \x20   let p = Point { x: 1, y: 2 }\n\
         \x20   let Point { x, x, .. } = p\n\
         \x20   x\n\
         }\n",
    ) else {
        panic!("a duplicate field must decline");
    };
    assert!(reason.contains("E0814"), "{reason}");
    assert!(reason.contains("twice"), "{reason}");
}

#[test]
fn an_empty_struct_pattern_is_refused_toward_the_wildcard() {
    // A pattern that would ignore every field is spelled `_` — the
    // production requires at least one field_pat (upstream E0814).
    let Outcome::Unsupported(reason) = outcome(
        "struct Point { x: int, y: int }\n\
         fn main() -> !int {\n\
         \x20   let p = Point { x: 1, y: 2 }\n\
         \x20   let Point { .. } = p\n\
         \x20   0\n\
         }\n",
    ) else {
        panic!("an empty struct pattern must decline");
    };
    assert!(reason.contains("E0814"), "{reason}");
    assert!(reason.contains("`_`"), "{reason}");
}

#[test]
fn a_struct_pattern_in_a_match_arm_is_a_conjunction_of_field_tests() {
    // lupin 0.1.20 (#179): wolf-lang#194 retired the c06 deferral on the counterparty's side
    // and this machine's symmetric deferral died with it. The arm tests the
    // literal fields and binds the rest —
    // `corpus/grammar/struct_pattern_match_arm.lu`, phase `run` since wolf-lang#194.
    let source = "struct Flag { on: bool, n: int }\n\
                  fn main() -> !int {\n\
                  \x20   let f = Flag { on: true, n: 3 }\n\
                  \x20   let r = match f {\n\
                  \x20       Flag { on: true, n } => n,\n\
                  \x20       Flag { on: false, .. } => 0,\n\
                  \x20   }\n\
                  \x20   r - 3\n\
                  }\n";
    assert_eq!(outcome(source), Outcome::Exit(0));
}

#[test]
fn a_failing_field_test_moves_the_arm_chain_on() {
    // The conjunction's other half: the FIRST arm's literal field does not
    // hold, so the arm does not apply and the next one answers.
    let source = "struct Flag { on: bool, n: int }\n\
                  fn main() -> !int {\n\
                  \x20   let f = Flag { on: false, n: 3 }\n\
                  \x20   match f {\n\
                  \x20       Flag { on: true, n } => n,\n\
                  \x20       Flag { on: false, n } => n * 2,\n\
                  \x20   }\n\
                  }\n";
    assert_eq!(outcome(source), Outcome::Exit(6));
}

#[test]
fn a_match_arm_takes_the_whole_scrutinee_when_it_binds_a_non_copy_piece() {
    // The ARM-BOUNDARY ruling (s130/#179, `memory/match_arm_whole_move.lu`):
    // `[mem.tier0.move.1]`'s initialization reading gives a BINDER its
    // field-wise story; no clause extends partial moves to arms, so an arm
    // that binds `a` moves all of `h` and the field no arm touched is
    // use-after-move. E1001's dynamic counterpart, at the untouched field.
    let trap = trap_of(
        "struct Inner { n: int }\n\
         struct Holder { a: Inner, b: Inner }\n\
         fn main() -> !int {\n\
         \x20   let h = Holder { a: Inner { n: 1 }, b: Inner { n: 2 } }\n\
         \x20   let r = match h {\n\
         \x20       Holder { a, .. } => a.n,\n\
         \x20   }\n\
         \x20   let k = h.b.n\n\
         \x20   if r + k != 3 { return 1 }\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::UseAfterMove);
    assert_eq!(trap.rule.anchor(), "mem.tier0.move.2");
    let (move_site, note) = trap.secondary.expect("the arm's move site is reported");
    assert!(move_site.start < trap.span.start, "{move_site}");
    assert!(note.contains("`h`"), "{note}");
}

#[test]
fn an_all_copy_arm_leaves_the_scrutinee_live() {
    // Testing is not taking, and neither is copying: the arm binds `n`, an
    // `int`, so nothing a copy would forge left `f` and the scrutinee reads
    // again afterwards. `consume_place`'s `Copy` line, drawn at the arm
    // boundary — `struct_pattern_match_arm.lu` runs on exactly this.
    let source = "struct Flag { on: bool, n: int }\n\
                  fn main() -> !int {\n\
                  \x20   let f = Flag { on: true, n: 3 }\n\
                  \x20   let r = match f {\n\
                  \x20       Flag { on: true, n } => n,\n\
                  \x20       Flag { on: false, .. } => 0,\n\
                  \x20   }\n\
                  \x20   r + f.n - 6\n\
                  }\n";
    assert_eq!(outcome(source), Outcome::Exit(0));
}

#[test]
fn a_match_over_a_value_that_is_no_place_moves_nothing() {
    // The arm boundary is a move OF A PLACE. A call result has none, so the
    // arm binds out of a temporary and there is nothing to leave moved-from.
    let source = "struct Inner { n: int }\n\
                  struct Holder { a: Inner, b: Inner }\n\
                  fn mk() -> Holder { Holder { a: Inner { n: 1 }, b: Inner { n: 2 } } }\n\
                  fn main() -> !int {\n\
                  \x20   match mk() {\n\
                  \x20       Holder { a, .. } => a.n - 1,\n\
                  \x20   }\n\
                  }\n";
    assert_eq!(outcome(source), Outcome::Exit(0));
}

#[test]
fn a_struct_arm_declines_an_unknown_field_by_the_counterpartys_name() {
    // `[gram.pat.struct]`'s field-set rules hold in ARM position exactly as
    // they do in a binder: the same `check_struct_pattern`, so the same
    // refusal-by-name (upstream E0403). Arm position never guesses past a
    // field the value does not have.
    let Outcome::Unsupported(reason) = outcome(
        "struct Flag { on: bool, n: int }\n\
         fn main() -> !int {\n\
         \x20   let f = Flag { on: true, n: 3 }\n\
         \x20   match f {\n\
         \x20       Flag { z, .. } => z,\n\
         \x20   }\n\
         }\n",
    ) else {
        panic!("an unknown field must decline in arm position too");
    };
    assert!(reason.contains("E0403"), "{reason}");
    assert!(reason.contains("`z`"), "{reason}");
}

#[test]
fn a_struct_arm_nests_through_an_enum_payload() {
    // `corpus/grammar/match_arm_product_nested.lu`'s core: the tag test and
    // the field tests conjoin, and the binds are field-wise off the matched
    // payload.
    let source = "struct Point { x: int, y: int }\n\
                  enum Dots { Nil, Dot(Point) }\n\
                  fn dot_arms(s: Dots) -> int {\n\
                  \x20   match s {\n\
                  \x20       Nil => -5,\n\
                  \x20       Dot(Point { x, y: 0 }) => x,\n\
                  \x20       Dot(Point { x, y }) => x * y,\n\
                  \x20   }\n\
                  }\n\
                  fn main() -> !int {\n\
                  \x20   print(\"{dot_arms(Dots.Dot(Point { x: 8, y: 0 }))}\")\n\
                  \x20   print(\"{dot_arms(Dots.Dot(Point { x: 3, y: 4 }))}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "8\n12\n");
}

#[test]
fn an_at_binding_over_a_struct_arm_binds_the_whole_and_the_pieces() {
    // `corpus/grammar/match_arm_at_binding.lu`: `IDENT '@' closed_pattern`
    // binds the whole value under the name AND applies the sub-pattern's
    // tests and binds; a guard sees every product bind.
    let source = "struct Point { x: int, y: int }\n\
                  fn at_struct(p: Point) -> int {\n\
                  \x20   match p {\n\
                  \x20       q @ Point { x: 0, .. } => q.y * 2,\n\
                  \x20       Point { x, y } if x > y => x - y,\n\
                  \x20       Point { y, .. } => y,\n\
                  \x20   }\n\
                  }\n\
                  fn main() -> !int {\n\
                  \x20   print(\"{at_struct(Point { x: 0, y: 4 })}\")\n\
                  \x20   print(\"{at_struct(Point { x: 5, y: 2 })}\")\n\
                  \x20   print(\"{at_struct(Point { x: 1, y: 4 })}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "8\n3\n4\n");
}

#[test]
fn a_struct_pattern_binds_from_a_value_by_field_name() {
    // The value path (a call result — no place to walk): the struct comes
    // apart by field name over `Value::Struct`.
    let source = "struct Point { x: int, y: int }\n\
                  fn mk() -> Point { Point { x: 8, y: 9 } }\n\
                  fn main() -> !int {\n\
                  \x20   let Point { y, x } = mk()\n\
                  \x20   print(\"{x} {y}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "8 9\n");
}

// -- §3 region caps (`[mem.region.cap]`, lupin 0.1.22) ------------------------------

#[test]
fn a_charge_that_steps_past_the_cap_traps_alloc_contract_at_its_site() {
    // `[mem.region.cap.1]`: "a charge that would take the ledger *past* the
    // cap is the deterministic trap `alloc-contract` at the allocating site".
    // `cap: 0` is the sharpest budget there is — the constructor's own
    // container allocation already breaches it, so the trap's span is the
    // constructor, not the region's `}`.
    let trap = trap_of(
        "fn main() -> int {\n\
         \x20   region tight(cap: 0) {\n\
         \x20       var xs = List[int]()\n\
         \x20       (mut xs).push(1)\n\
         \x20   }\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::AllocContract);
    assert_eq!(trap.rule, Rule::RegionCap);
    assert_eq!(trap.rule.anchor(), "mem.region.cap.1");
    // Two spans: the site that charged, and the budget that refused.
    let (budget, why) = trap.secondary.expect("the cap clause is reported");
    assert!(budget.start < trap.span.start, "{budget} vs {}", trap.span);
    assert!(why.contains("budget is set here"), "{why}");
}

#[test]
fn a_ledger_standing_exactly_at_the_cap_is_not_a_breach() {
    // The clause's own boundary sentence: "A ledger standing **exactly at**
    // the cap is not a breach — the next byte is." Measured, not guessed: the
    // budget is read off an uncapped dry run of the same pattern, so this
    // holds in whatever units the ledger counts in.
    let source = "fn main() -> !int {\n\
                  \x20   let probe = region()\n\
                  \x20   var measured = 0\n\
                  \x20   in probe {\n\
                  \x20       var xs = List[int]()\n\
                  \x20       for i in 0..40 { (mut xs).push(i) }\n\
                  \x20       measured = region_bytes(probe)\n\
                  \x20   }\n\
                  \x20   let capped = region(cap: measured)\n\
                  \x20   in capped {\n\
                  \x20       var ys = List[int]()\n\
                  \x20       for i in 0..40 { (mut ys).push(i) }\n\
                  \x20   }\n\
                  \x20   print(\"{region_bytes(capped) == measured}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "true\n");
}

#[test]
fn one_byte_short_of_the_measured_charge_is_the_breach() {
    // The other half of the same boundary, and the shape
    // `corpus/faults/region_cap_breach.lu` uses to stay portable across
    // tiers: measured-minus-one must fail wherever measured succeeds.
    let source = "fn main() -> int {\n\
                  \x20   let probe = region()\n\
                  \x20   var measured = 0\n\
                  \x20   in probe {\n\
                  \x20       var xs = List[int]()\n\
                  \x20       for i in 0..40 { (mut xs).push(i) }\n\
                  \x20       measured = region_bytes(probe)\n\
                  \x20   }\n\
                  \x20   let tight = region(cap: measured - 1)\n\
                  \x20   in tight {\n\
                  \x20       var ys = List[int]()\n\
                  \x20       for i in 0..40 { (mut ys).push(i) }\n\
                  \x20   }\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(trap_kind(source), TrapKind::AllocContract);
}

#[test]
fn a_negative_cap_traps_at_the_creating_site() {
    // `[mem.region.cap.2]`: "The domain is nonnegative: a negative budget is
    // `trap(alloc-contract)` at the *creating* site (the same contract class
    // as a negative allocation size)". Nothing is allocated in this program:
    // the refusal is the region's creation, not any charge.
    let trap = trap_of(
        "fn main() -> int {\n\
         \x20   region bad(cap: 0 - 1) { }\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::AllocContract);
    assert_eq!(trap.rule, Rule::RegionCap);
    assert!(trap.secondary.is_none(), "the creating site is one span");
}

#[test]
fn a_capped_region_that_never_charges_lives_happily_under_cap_zero() {
    // `[mem.region.cap.2]`: "`cap: 0` is legal and every charge breaches it"
    // — legal, so a region that charges nothing runs clean, and the account
    // query answers on it exactly as on an uncapped region. The query's
    // answer leaves the block as its value and is printed OUTSIDE it: since
    // wolf-lang#322 a holed interpolation is itself a charge (`[mem.region.escape]`,
    // the test below), so `print("{…}")` inside `idle` would be the breach.
    let source = "fn main() -> !int {\n\
                  \x20   let n = region idle(cap: 0) {\n\
                  \x20       region_bytes(idle)\n\
                  \x20   }\n\
                  \x20   print(\"{n}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "0\n");
}

#[test]
fn the_cap_is_the_birth_regions_even_when_the_growth_happens_elsewhere() {
    // The cap bounds `[mem.region.account.1]`'s ledger, and that ledger is
    // attributed by BIRTH (`[mem.region.create.3]`). So a list born in the
    // root and grown inside a capped region charges the ROOT, and the capped
    // region's budget — zero here — is untouched. Caps are per-region, never
    // per-forest.
    let source = "fn main() -> !int {\n\
                  \x20   var xs = List[int]()\n\
                  \x20   let n = region idle(cap: 0) {\n\
                  \x20       for i in 0..40 { (mut xs).push(i) }\n\
                  \x20       region_bytes(idle)\n\
                  \x20   }\n\
                  \x20   print(\"{n}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "0\n");
}

// -- `[mem.region.escape]`: a built str is an allocation (wolf-lang#322, #88) --------

#[test]
fn a_built_str_charges_the_ambient_region_and_a_literal_does_not() {
    // `[mem.region.escape]` / `[exec.checked.budget]` (wolf-lang#322): `s + u` and an
    // interpolation with a hole are allocations in the ambient region; a
    // literal's bytes are static. Measured on wolf 0.2.11 (pin c9237c1)
    // `--checked`: both charging forms trap `alloc-contract` under `cap: 0`,
    // the literal runs; `--native` charges nothing, which is the checked
    // machine's to mirror, not the native tier's.
    let concat = "fn main() -> !int {\n\
                  \x20   region idle(cap: 0) {\n\
                  \x20       let s = \"a\" + \"b\"\n\
                  \x20       print(s)\n\
                  \x20   }\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(trap_kind(concat), TrapKind::AllocContract);
    let holed = "fn main() -> !int {\n\
                 \x20   let n = 7\n\
                 \x20   region idle(cap: 0) {\n\
                 \x20       print(\"{n}\")\n\
                 \x20   }\n\
                 \x20   0\n\
                 }\n";
    assert_eq!(trap_kind(holed), TrapKind::AllocContract);
    let literal = "fn main() -> !int {\n\
                   \x20   region idle(cap: 0) {\n\
                   \x20       let s = \"ab\"\n\
                   \x20       print(s)\n\
                   \x20   }\n\
                   \x20   0\n\
                   }\n";
    assert_eq!(stdout(literal), "ab\n");
}

#[test]
fn a_str_built_in_a_region_dies_with_it() {
    // wolf-interp#88 (wolf-lang#310, wolf-lang#322): the block's own value built by
    // `+` in the region it frees is the `[mem.region.intra.2]` fault at the
    // `}`; a `str` sent out of the region and read after is the same fault
    // at the read — `corpus/memory/region_str_concat_return.lu` and
    // `region_str_concat_send.lu`, E1010 on the compiler.
    let returned = "fn build() -> str {\n\
                    \x20   region scratch {\n\
                    \x20       let s = \"re\" + \"gions\"\n\
                    \x20       s\n\
                    \x20   }\n\
                    }\n\
                    fn main() -> !int {\n\
                    \x20   print(\"{build()}\")\n\
                    \x20   0\n\
                    }\n";
    assert_eq!(trap_kind(returned), TrapKind::RegionFault);
    // A literal's bytes are static: the same block over a literal is clean.
    let literal = "fn build() -> str {\n\
                   \x20   region scratch {\n\
                   \x20       let s = \"regions\"\n\
                   \x20       s\n\
                   \x20   }\n\
                   }\n\
                   fn main() -> !int {\n\
                   \x20   print(\"{build()}\")\n\
                   \x20   0\n\
                   }\n";
    assert_eq!(stdout(literal), "regions\n");
}

#[test]
fn both_creation_forms_carry_a_cap_and_the_value_form_takes_a_strategy_too() {
    // `[mem.region.cap.1]`'s two surfaces and `[gram.expr.region]`'s
    // production: `region r(cap: n) { … }` (cap parenthesis after the NAME),
    // `region(cap: n)`, and `region(rc, cap: n)` — strategy first, cap last.
    let source = "fn main() -> !int {\n\
                  \x20   let a = region(cap: 4096)\n\
                  \x20   let b = region(rc, cap: 4096)\n\
                  \x20   region c(cap: 4096) {\n\
                  \x20       print(\"{region_bytes(a)} {region_bytes(b)} {region_bytes(c)}\")\n\
                  \x20   }\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "0 0 0\n");
}

#[test]
fn cap_is_contextual_and_still_an_ordinary_name() {
    // `[gram.inv.ctx]`: `rc`, `pool` and `cap` are contextual keywords. Only
    // the two-token shape `cap` `:` inside a region's parenthesis opens the
    // budget clause; everywhere else `cap` is a name like any other.
    let source = "fn main() -> !int {\n\
                  \x20   let cap = 7\n\
                  \x20   print(\"{cap}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "7\n");
}

// -- `[type.list.lit.value]` (wolf-lang#357, wolf-interp#106) ------------------------

#[test]
fn a_list_literal_is_a_fresh_list_of_its_elements_in_order() {
    let source = "fn main() -> !int {\n\
                  \x20   let cents = [340, 275, 100]\n\
                  \x20   print(\"{cents.len}\")\n\
                  \x20   print(\"{cents[0]}\")\n\
                  \x20   print(\"{cents[2]}\")\n\
                  \x20   print(\"{[10, 20, 30][1]}\")\n\
                  \x20   let grid = [[1, 2], [3, 4]]\n\
                  \x20   print(\"{grid[1][1]}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "3\n340\n100\n20\n4\n");
}

#[test]
fn a_list_literal_written_twice_is_two_lists() {
    // `[type.list.lit.value]`: sugar with no static storage — pushing into
    // one leaves the other at its literal length, and an empty annotated
    // literal is a list `push` grows like any other.
    let source = "fn main() -> !int {\n\
                  \x20   var a = [1, 2]\n\
                  \x20   let b = [1, 2]\n\
                  \x20   (mut a).push(3)\n\
                  \x20   print(\"{a.len} {b.len}\")\n\
                  \x20   var names: List[str] = []\n\
                  \x20   (mut names).push(\"espresso\")\n\
                  \x20   print(\"{names.len}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "3 2\n1\n");
}

#[test]
fn a_list_literal_charges_its_region_exactly_as_list_plus_push_does() {
    // `[type.list.lit.value]`: "the same value `List[T]()` followed by a
    // `push` per element produces" — read through the ledger, in the
    // literal's own region, against the pushed spelling's.
    let source = "fn main() -> !int {\n\
                  \x20   var lit = 0\n\
                  \x20   var pushed = 0\n\
                  \x20   region a {\n\
                  \x20       let xs = [1, 2, 3, 4, 5]\n\
                  \x20       lit = region_bytes(a)\n\
                  \x20       if xs.len != 5 { return 1 }\n\
                  \x20   }\n\
                  \x20   region b {\n\
                  \x20       var ys = List[int]()\n\
                  \x20       (mut ys).push(1)\n\
                  \x20       (mut ys).push(2)\n\
                  \x20       (mut ys).push(3)\n\
                  \x20       (mut ys).push(4)\n\
                  \x20       (mut ys).push(5)\n\
                  \x20       pushed = region_bytes(b)\n\
                  \x20   }\n\
                  \x20   print(\"{lit == pushed} {lit > 0}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "true true\n");
}

#[test]
fn a_list_literal_s_elements_are_evaluated_once_each_left_to_right() {
    let source = "var n = 0\n\
                  fn tick() -> int {\n\
                  \x20   n = n + 1\n\
                  \x20   n\n\
                  }\n\
                  fn main() -> !int {\n\
                  \x20   let xs = [tick(), tick(), tick()]\n\
                  \x20   print(\"{xs[0]}{xs[1]}{xs[2]} {n}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "123 3\n");
}

// -- `[type.range]` (wolf-lang#357, wolf-interp#106) ----------------------------------

#[test]
fn start_and_end_read_the_endpoints_and_end_is_exclusive_always() {
    // `[type.range.accessor]`: `a..=b` normalizes at CONSTRUCTION to
    // `end = b + 1`, so one exclusive `end` makes `r.end - r.start` the
    // count for both spellings.
    let source = "fn width(r: range[int]) -> int { r.end - r.start }\n\
                  fn main() -> !int {\n\
                  \x20   let inc = 2..=7\n\
                  \x20   let exc = 2..7\n\
                  \x20   print(\"{inc.start} {inc.end} {width(inc)} {exc.end} {width(exc)}\")\n\
                  \x20   print(\"{inc} {exc}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "2 8 6 7 5\n2..8 2..7\n");
}

#[test]
fn an_inclusive_range_at_int_max_traps_overflow_where_it_is_built() {
    // `[type.range.accessor]`: the normalization runs under the checked
    // arithmetic `[mem.iter.range]` rules — trapped at the `let`, never at
    // a later read, and never a wrap or a panic.
    let source = "fn main() -> !int {\n\
                  \x20   let big = 0..=9223372036854775807\n\
                  \x20   print(\"never\")\n\
                  \x20   0\n\
                  }\n";
    let trap = trap_of(source);
    assert_eq!(trap.kind, TrapKind::Overflow);
    assert_eq!(
        &source[trap.span.start..trap.span.end],
        "0..=9223372036854775807"
    );
    assert!(run(source).stdout.is_empty());
}

#[test]
fn a_for_over_a_range_header_never_materializes_a_value_and_does_not_trap() {
    // `[type.range.value]`: `for` is unchanged — a header range lowers
    // without a value, its loop a counted walk to the INCLUSIVE bound, so
    // the same endpoints that trap as a value iterate here.
    let source = "fn main() -> !int {\n\
                  \x20   var n = 0\n\
                  \x20   for i in 9223372036854775805..=9223372036854775807 { n = n + 1 }\n\
                  \x20   var total = 0\n\
                  \x20   for i in 0..4 { total = total + i }\n\
                  \x20   print(\"{n} {total}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "3 6\n");
}

#[test]
fn a_range_value_passes_returns_binds_and_iterates() {
    let source = "fn window(n: int) -> range[int] { 0..n }\n\
                  fn main() -> !int {\n\
                  \x20   let w = window(4)\n\
                  \x20   var total = 0\n\
                  \x20   for i in w { total = total + i }\n\
                  \x20   let inc = 1..=3\n\
                  \x20   var seen = 0\n\
                  \x20   for i in inc { seen = seen + 1 }\n\
                  \x20   print(\"{w.start} {w.end} {total} {seen}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "0 4 6 3\n");
}

#[test]
fn a_char_range_has_char_endpoints_and_iterates_by_scalar_value() {
    // `[type.range.name]`: the family's second member. The FIRST endpoint
    // decides which, and `..=` steps the scalar value at construction.
    let source = "fn last_of(r: range[char]) -> char { r.end }\n\
                  fn main() -> !int {\n\
                  \x20   let cs: range[char] = 'a'..'d'\n\
                  \x20   let inc = 'a'..='d'\n\
                  \x20   var walked = \"\"\n\
                  \x20   for c in cs { walked = \"{walked}{c}\" }\n\
                  \x20   print(\"{cs.start} {last_of(cs)} {inc.end} {walked} {cs}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "a d e abc 'a'..'d'\n");
}

// -- `[gram.pat.nullary]`: a bare dotted path is a pattern (wolf-lang#358, #107) -----

#[test]
fn a_bare_dotted_path_matches_a_payload_less_variant() {
    // `corpus/grammar/match_nullary_variant.lu`'s enum half, plus the two
    // compositions the witness does not spell: an or-pattern of bare paths
    // and a bare path in the `else |pat|` handler position. Measured on
    // wolf 0.2.14 `--checked` (pin 30731a6): `true false 2`, byte for byte.
    let source = "enum Color { Red, Green, Blue }\n\
                  fn warm(c: Color) -> bool {\n\
                  \x20   match c {\n\
                  \x20       Color.Red | Color.Green => true,\n\
                  \x20       Color.Blue => false,\n\
                  \x20   }\n\
                  }\n\
                  fn rank(c: Color) -> int {\n\
                  \x20   match c { Color.Blue => 3, Color.Green => 2, Color.Red => 1 }\n\
                  }\n\
                  fn main() -> !int {\n\
                  \x20   print(\"{warm(Color.Red)} {warm(Color.Blue)} {rank(Color.Green)}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "true false 2\n");
}

#[test]
fn a_bare_path_over_a_variant_that_carries_values_declines_by_name() {
    // "a variant that carries values, written bare, is E0808 naming the
    // shape it wants" — wolf 0.2.14 answers `fail(E0808)` at typecheck on
    // this program. This machine owns no E0808, and the silent answer would
    // take the `_` arm and print `other`: a wrong answer is the worst shape
    // a permissive divergence takes, so the arm declines by name instead.
    let source = "enum Shape { Dot, Rgb(int, int, int) }\n\
                  fn name(s: Shape) -> str {\n\
                  \x20   match s {\n\
                  \x20       Shape.Rgb => \"rgb\",\n\
                  \x20       _ => \"other\",\n\
                  \x20   }\n\
                  }\n\
                  fn main() -> !int {\n\
                  \x20   print(name(Shape.Rgb(1, 2, 3)))\n\
                  \x20   0\n\
                  }\n";
    let Outcome::Unsupported(reason) = outcome(source) else {
        panic!("a bare path over a payload variant must decline")
    };
    assert!(reason.contains("E0808"), "{reason}");
    assert!(reason.contains("`Shape.Rgb(_, _, _)`"), "{reason}");
    // A bare path that names ANOTHER constructor is simply an arm that does
    // not apply: `Shape.Dot` over an `Rgb` value is no arity question.
    let other = "enum Shape { Dot, Rgb(int, int, int) }\n\
                 fn main() -> !int {\n\
                 \x20   let s = Shape.Rgb(1, 2, 3)\n\
                 \x20   let n = match s { Shape.Dot => 0, Shape.Rgb(r, _, _) => r }\n\
                 \x20   print(\"{n}\")\n\
                 \x20   0\n\
                 }\n";
    assert_eq!(stdout(other), "1\n");
}

// -- `[mem.tier0.mode.read]`: `take` of a `read` parameter (wolf-lang#358, #107) ------

#[test]
fn take_of_a_read_parameter_traps_exclusivity_at_the_call_site() {
    // `corpus/memory/read_param_take.lu` is the whole-binding shape; the
    // projection and a `Copy` element are the two the witness does not
    // spell. wolf 0.2.14 `--checked` (pin 30731a6) answers `fail(E1014)` on
    // all three, at the argument; E1014's dynamic row is `exclusivity`, the
    // same trap a write through the parameter already raises.
    let whole = "fn eat(take xs: List[int]) -> int { xs.len }\n\
                 fn hand_on(b: List[int]) -> int { eat(take b) }\n\
                 fn main() -> !int {\n\
                 \x20   var v = List[int]()\n\
                 \x20   (mut v).push(1)\n\
                 \x20   hand_on(v) - 1\n\
                 }\n";
    let trap = trap_of(whole);
    assert_eq!(trap.kind, TrapKind::Exclusivity);
    assert!(trap.message.contains("`take b`"), "{}", trap.message);
    let projected = "struct Bag { items: List[int], n: int }\n\
                     fn eat(take xs: List[int]) -> int { xs.len }\n\
                     fn hand_on(b: Bag) -> int { eat(take b.items) }\n\
                     fn main() -> !int {\n\
                     \x20   let b = Bag { items: List[int](), n: 1 }\n\
                     \x20   hand_on(b)\n\
                     }\n";
    assert_eq!(trap_kind(projected), TrapKind::Exclusivity);
    let scalar = "fn eat(take n: int) -> int { n }\n\
                  fn hand_on(b: int) -> int { eat(take b) }\n\
                  fn main() -> !int { hand_on(1) - 1 }\n";
    assert_eq!(trap_kind(scalar), TrapKind::Exclusivity);
}

#[test]
fn take_of_a_local_or_a_take_parameter_still_moves() {
    // The two shapes the clause leaves alone, both `exit(0)` on wolf 0.2.14:
    // a body-scope shadow is an ordinary local (the clause's own repair,
    // `copy` the parameter and hand the duplicate on), and a parameter
    // declared `take` is the caller's to give. The plain move-out
    // `fn f(b: T) -> T { b }` is wolf-lang#359's and not this rule's.
    let shadow = "fn eat(take xs: List[int]) -> int { xs.len }\n\
                  fn hand_on(b: List[int]) -> int {\n\
                  \x20   var b = copy b\n\
                  \x20   eat(take b)\n\
                  }\n\
                  fn main() -> !int {\n\
                  \x20   var v = List[int]()\n\
                  \x20   (mut v).push(1)\n\
                  \x20   print(\"{hand_on(v)}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(shadow), "1\n");
    let declared = "fn eat(take xs: List[int]) -> int { xs.len }\n\
                    fn hand_on(take b: List[int]) -> int { eat(take b) }\n\
                    fn main() -> !int {\n\
                    \x20   var v = List[int]()\n\
                    \x20   (mut v).push(1)\n\
                    \x20   print(\"{hand_on(take v)}\")\n\
                    \x20   0\n\
                    }\n";
    assert_eq!(stdout(declared), "1\n");
    let plain = "fn keep(b: List[int]) -> List[int] { b }\n\
                 fn main() -> !int {\n\
                 \x20   var v = List[int]()\n\
                 \x20   (mut v).push(1)\n\
                 \x20   let w = keep(v)\n\
                 \x20   print(\"{w.len}\")\n\
                 \x20   0\n\
                 }\n";
    assert_eq!(stdout(plain), "1\n");
}

// -- `[mem.region.escape]`: the materializing `str` producers (wolf-lang#373, #111) ----

fn scratch_return(expr: &str) -> String {
    format!(
        "fn build() -> str {{\n\
         \x20   region scratch {{\n\
         \x20       let s = {expr}\n\
         \x20       s\n\
         \x20   }}\n\
         }}\n\
         fn main() -> !int {{\n\
         \x20   print(\"{{build()}}\")\n\
         \x20   0\n\
         }}\n"
    )
}

#[test]
fn every_materializing_str_producer_dies_with_its_region() {
    // "`upper`, `lower`, `repeat` and `replace` build fresh bytes in the
    // ambient region, and so does the free producer `str_from_utf8` … each is
    // a site exactly as `+` is." wolf 0.2.14 `--checked` answers E1010 on
    // every one of these (pin 30731a6) — `repeat(0)` and an empty-needle
    // `replace` included, since a static checker cannot see the count or the
    // needle; the corpus witnesses two of the five.
    for expr in [
        "\"re\".upper()",
        "\"RE\".lower()",
        "\"re\".repeat(2)",
        "\"re\".repeat(0)",
        "\"re\".replace(\"r\", \"x\")",
        "\"re\".replace(\"\", \"x\")",
        "str_from_utf8(\"hi\".bytes()) else \"?\"",
    ] {
        assert_eq!(
            trap_kind(&scratch_return(expr)),
            TrapKind::RegionFault,
            "{expr}"
        );
    }
}

#[test]
fn a_view_product_is_no_site_and_escapes_clean() {
    // The other side of `[mem.str.view]`, "unchanged and allocates nothing":
    // a view of a LITERAL returned out of the region runs on both compiler
    // tiers and here. A view of a region-BUILT `str` is the other case since
    // wolf-lang#422 (wolf-lang#392): it carries its receiver's sites, E1010 on every
    // compiler tier and `region-fault` here (#172, wolf-interp#126,
    // `a_view_of_a_built_str_dies_with_its_region` below).
    for (expr, want) in [
        ("\"  re  \".trim()", "re\n"),
        ("\"re\".strip_prefix(\"r\") else \"?\"", "e\n"),
    ] {
        assert_eq!(stdout(&scratch_return(expr)), want, "{expr}");
    }
}

#[test]
fn a_view_of_a_built_str_dies_with_its_region() {
    // `[mem.region.escape]`, wolf-lang#422's extension: "a `[mem.str.view]` product
    // carries its receiver's sites" — the family `trim`/`trim_start`/
    // `trim_end`, `get`, `strip_prefix`/`strip_suffix` and the pieces of
    // `split`/`words`/`lines`, and the slice. wolf 0.2.20 answers E1010 on
    // every one of these on checked, native and release; 0.1.43 returned
    // the view and printed from the freed region (wolf-interp#126).
    for expr in [
        "(\"  re\" + \"gions  \").trim()",
        "(\"  re\" + \"gions\").trim_start()",
        "(\"re\" + \"gions  \").trim_end()",
        "(\"re\" + \"gions\").get(1..3) else \"?\"",
        "(\"re\" + \"gions\").strip_prefix(\"r\") else \"?\"",
        "(\"re\" + \"gions\").strip_suffix(\"s\") else \"?\"",
        "(\"re\" + \"gions\")[1..3]",
        "(\"re\" + \"gions\").split(\"g\")[0]",
    ] {
        assert_eq!(
            trap_kind(&scratch_return(expr)),
            TrapKind::RegionFault,
            "{expr}"
        );
    }
    // Only the receiver's sites flow: a view of a literal whose NEEDLE was
    // built in the region is a subslice of the literal, and escapes clean.
    let needle = "fn build() -> str {\n\
                  \x20   region scratch {\n\
                  \x20       let p = \"x\" + \"y\"\n\
                  \x20       \"xyz\".strip_prefix(p) else \"?\"\n\
                  \x20   }\n\
                  }\n\
                  fn main() -> !int {\n\
                  \x20   print(\"{build()}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(needle), "z\n");
}

#[test]
fn a_produced_str_is_charged_to_the_ambient_region() {
    // `[mem.region.account.1]`: the charge is what makes `region_bytes` move
    // and a `cap: 0` region refuse. wolf 0.2.14's NATIVE tier answers
    // `charged true` and `trap(alloc-contract)` for each producer, as the
    // clause says; its CHECKED tier answers `charged false` and runs the cap
    // clean for all four, while charging `+` — a two-tier split inside the
    // compiler, filed upstream. This machine follows the clause.
    for expr in [
        "base.upper()",
        "base.repeat(3)",
        "base.replace(\"e\", \"x\")",
    ] {
        let charged = format!(
            "fn main() -> !int {{\n\
             \x20   let base = \"re\"\n\
             \x20   var charged = 0\n\
             \x20   region pass {{\n\
             \x20       let s = {expr}\n\
             \x20       charged = region_bytes(pass)\n\
             \x20       if s.len == 0 {{ return 1 }}\n\
             \x20   }}\n\
             \x20   print(\"{{charged > 0}}\")\n\
             \x20   0\n\
             }}\n"
        );
        assert_eq!(stdout(&charged), "true\n", "{expr}");
        let capped = format!(
            "fn main() -> !int {{\n\
             \x20   let base = \"re\"\n\
             \x20   region idle(cap: 0) {{\n\
             \x20       let s = {expr}\n\
             \x20       print(s)\n\
             \x20   }}\n\
             \x20   0\n\
             }}\n"
        );
        assert_eq!(trap_kind(&capped), TrapKind::AllocContract, "{expr}");
    }
}

#[test]
fn a_projected_str_read_carries_its_places_region() {
    // `[mem.region.escape]`'s second half: "a `str` read carries its place's
    // sites through a projection, not only out of a whole local". The corpus
    // witnesses one field; a nested field, a tuple element and a list element
    // are the same rule, each E1010 on wolf 0.2.14 `--checked`.
    let nested = "struct Inner { title: str }\n\
                  struct Doc { inner: Inner, words: int }\n\
                  fn build() -> str {\n\
                  \x20   region scratch {\n\
                  \x20       let d = Doc { inner: Inner { title: \"re\" + \"gions\" }, words: 1 }\n\
                  \x20       d.inner.title\n\
                  \x20   }\n\
                  }\n\
                  fn main() -> !int {\n\
                  \x20   print(\"{build()}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(trap_kind(nested), TrapKind::RegionFault);
    assert_eq!(
        trap_kind(
            &scratch_return("(\"re\" + \"gions\", 1)").replace("        s\n", "        s.0\n")
        ),
        TrapKind::RegionFault
    );
    let element = "fn build() -> str {\n\
                   \x20   region scratch {\n\
                   \x20       var xs = List[str]()\n\
                   \x20       (mut xs).push(\"re\" + \"gions\")\n\
                   \x20       xs[0]\n\
                   \x20   }\n\
                   }\n\
                   fn main() -> !int {\n\
                   \x20   print(\"{build()}\")\n\
                   \x20   0\n\
                   }\n";
    assert_eq!(trap_kind(element), TrapKind::RegionFault);
}

#[test]
fn a_produced_str_held_outside_its_region_or_sent_from_a_proc_faults() {
    // The escape shapes besides a return, for a producer rather than `+`: a
    // binding declared outside the block, and `[mem.region.proc]`'s send out
    // of a proc's own ambient region. Both E1010 on wolf 0.2.14 `--checked`.
    let held = "fn main() -> !int {\n\
                \x20   var keep = \"\"\n\
                \x20   region scratch {\n\
                \x20       keep = \"re\".upper()\n\
                \x20   }\n\
                \x20   print(keep)\n\
                \x20   0\n\
                }\n";
    assert_eq!(trap_kind(held), TrapKind::RegionFault);
    let sent = "fn worker(n: int, out: channel[str]) -> !int {\n\
                \x20   out.send(\"ab\".repeat(n))?\n\
                \x20   0\n\
                }\n\
                fn main() -> !int {\n\
                \x20   let out = channel[str](4)\n\
                \x20   let c = spawn proc worker(2, out)\n\
                \x20   let m = c.monitor()\n\
                \x20   select {\n\
                \x20       exit(reason) from m => {},\n\
                \x20       timeout(1.s) => { return 1 },\n\
                \x20   }\n\
                \x20   out.close()\n\
                \x20   for line in out { print(line) }\n\
                \x20   0\n\
                }\n";
    let trap = trap_of(sent);
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert!(trap.message.contains("proc:worker"), "{}", trap.message);
}

// -- [type.method.resolve] step (1): the builtin table (#120) ---------------

#[test]
fn every_builtin_method_the_table_names_dispatches() {
    // `builtin::BUILTIN_METHODS` is the step-(1) set: a name in it must reach
    // an arm of `builtin::method`, or step (2) would never be consulted for a
    // name nothing answers. Called with no arguments, an arm may refuse its
    // argument shape — that is dispatch — but never "has no method".
    let receivers = [
        ("List", "var r = List[int]()"),
        ("Map", "var r = Map[str, int]()"),
        ("str", "var r = \"ab\""),
    ];
    for (ty, names) in builtin::BUILTIN_METHODS {
        let Some((_, bind)) = receivers.iter().find(|(name, _)| name == ty) else {
            assert!(names.is_empty(), "`{ty}` lists builtins but has no fixture");
            continue;
        };
        for name in *names {
            let source = format!(
                "fn main() -> !int {{\n    {bind}\n    let v = (mut r).{name}()\n    0\n}}\n"
            );
            if let Outcome::Unsupported(reason) = outcome(&source) {
                assert!(
                    !reason.contains("has no method"),
                    "`{ty}.{name}` is in the step-(1) table and no arm answers it: {reason}"
                );
            }
        }
    }
    // A receiver with NO home module keeps the fallthrough it always had.
    let Outcome::Unsupported(reason) =
        outcome("fn main() -> !int {\n    let p = Pool[int]()\n    let v = p.frob()\n    0\n}\n")
    else {
        panic!("a name outside the table and every arm must decline");
    };
    assert!(reason.contains("has no method"), "{reason}");
    // A home-typed receiver's unknown name reaches step (2) instead, and with
    // no std root configured that is E0301 ([type.method.root]) — still a
    // refusal by the counterparty's name, never a guess.
    let Outcome::Unsupported(reason) =
        outcome("fn main() -> !int {\n    var r = List[int]()\n    let v = r.frob()\n    0\n}\n")
    else {
        panic!("an unknown name on std data must decline");
    };
    assert!(reason.contains("E0301"), "{reason}");
}

#[test]
fn the_home_table_is_closed_at_four_types() {
    // `[type.method.home]`: List, Map, str and range have home modules, and
    // nothing else does — a struct, a scalar, a pool keep their old surface.
    assert_eq!(
        builtin::HOMES
            .iter()
            .map(|(ty, dir)| format!("{ty}:{dir}"))
            .collect::<Vec<_>>(),
        ["List:list", "Map:map", "str:str", "range:range"]
    );
    assert!(builtin::home_of(&Value::Int(1, IntTy::INT)).is_none());
    assert!(builtin::home_of(&Value::Bool(true)).is_none());
    assert_eq!(
        builtin::home_of(&Value::Str("x".into())),
        Some(("str", "str"))
    );
}

#[test]
fn list_clear_drains_in_place_through_a_mut_receiver() {
    // `[type.method.resolve]` step (1) lists `clear` among `List`'s builtins.
    let source = "fn main() -> !int {\n\
                  \x20   var xs = List[int]()\n\
                  \x20   (mut xs).push(1)\n\
                  \x20   (mut xs).push(2)\n\
                  \x20   (mut xs).clear()\n\
                  \x20   (mut xs).push(7)\n\
                  \x20   print(\"{xs.len} {xs[0]}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "1 7\n");
}

#[test]
fn map_clear_drains_and_a_bare_receiver_is_the_mode_refusal() {
    // `[type.map]`: "`m.clear()` drains (a `mut` receiver)". X1 binds the
    // mode at the call site, so the bare spelling is E0804's dynamic meaning.
    let source = "fn main() -> !int {\n\
                  \x20   var m = Map[str, int]()\n\
                  \x20   m[\"a\"] = 1\n\
                  \x20   m[\"b\"] = 2\n\
                  \x20   (mut m).clear()\n\
                  \x20   print(\"{m.len} {m.is_empty()}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "0 true\n");
    let bare = "fn main() -> !int {\n\
                \x20   var m = Map[str, int]()\n\
                \x20   m.clear()\n\
                \x20   0\n\
                }\n";
    assert_eq!(trap_kind(bare), TrapKind::Exclusivity);
}

// -- [conc.task.par]: the one builtin combinator (#120) ---------------------

#[test]
fn par_answers_in_input_order_whatever_the_chunking() {
    // `[conc.task.par.order]`: ten elements over W = 4 is four contiguous
    // chunks of 3/3/2/2, and `out[i]` is `f(xs[i])` for every `i`.
    let source = "fn main() -> !int {\n\
                  \x20   var xs = List[int]()\n\
                  \x20   var i = 1\n\
                  \x20   while i <= 10 {\n\
                  \x20       (mut xs).push(i)\n\
                  \x20       i = i + 1\n\
                  \x20   }\n\
                  \x20   let ys = xs.par(fn(x) x * 2)\n\
                  \x20   var line = \"\"\n\
                  \x20   for y in ys { line = \"{line} {y}\" }\n\
                  \x20   print(\"{ys.len}:{line}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "10: 2 4 6 8 10 12 14 16 18 20\n");
}

#[test]
fn par_on_an_empty_list_is_empty_and_one_element_runs_inline() {
    // `[conc.task.par.chunk]`: `n == 0` spawns nothing and answers `[]`; a
    // single chunk may run on the calling task.
    let source = "fn main() -> !int {\n\
                  \x20   let none_yet = List[int]()\n\
                  \x20   let a = none_yet.par(fn(x) x + 1)\n\
                  \x20   var one = List[int]()\n\
                  \x20   (mut one).push(41)\n\
                  \x20   let b = one.par(fn(x) x + 1)\n\
                  \x20   print(\"{a.len} {b.len} {b[0]}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "0 1 42\n");
}

#[test]
fn par_takes_a_named_function_as_its_fn_value() {
    let source = "fn sq(x: int) -> int { x * x }\n\
                  fn main() -> !int {\n\
                  \x20   var xs = List[int]()\n\
                  \x20   (mut xs).push(2)\n\
                  \x20   (mut xs).push(3)\n\
                  \x20   (mut xs).push(4)\n\
                  \x20   let ys = xs.par(sq)\n\
                  \x20   print(\"{ys[0]} {ys[1]} {ys[2]}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "4 9 16\n");
}

#[test]
fn a_failing_chunk_is_the_pars_row_and_never_a_partial_list() {
    // `[conc.task.par.fail]`: the first failure re-raises at the `par` after
    // the join, and a failed `par` has no value — the caller's `else` sees
    // the row, never a list with holes.
    let source = "fn half(x: int) -> int ! {odd} {\n\
                  \x20   if x % 2 == 1 { return odd }\n\
                  \x20   x / 2\n\
                  }\n\
                  fn run(xs: List[int]) -> int ! {odd} {\n\
                  \x20   let ys = xs.par(half)?\n\
                  \x20   ys.len\n\
                  }\n\
                  fn main() -> !int {\n\
                  \x20   var even = List[int]()\n\
                  \x20   var mixed = List[int]()\n\
                  \x20   var i = 0\n\
                  \x20   while i < 8 {\n\
                  \x20       (mut even).push(i * 2)\n\
                  \x20       (mut mixed).push(i)\n\
                  \x20       i = i + 1\n\
                  \x20   }\n\
                  \x20   let a = run(even) else 99\n\
                  \x20   let b = run(mixed) else 99\n\
                  \x20   print(\"{a} {b}\")\n\
                  \x20   0\n\
                  }\n";
    assert_eq!(stdout(source), "8 99\n");
}

#[test]
fn par_refuses_a_second_argument_by_the_counterpartys_code() {
    let Outcome::Unsupported(reason) = outcome(
        "fn main() -> !int {\n\
         \x20   var xs = List[int]()\n\
         \x20   (mut xs).push(1)\n\
         \x20   let ys = xs.par(fn(x) x, 2)\n\
         \x20   0\n\
         }\n",
    ) else {
        panic!("two arguments to `par` must decline");
    };
    assert!(reason.contains("E0402"), "{reason}");
}

// -- the moved element (#142, wolffe-lang/wolf-interp#141) -----------------
//
// `[mem.tier0.move.2]` under `[mem.model.place.elem]`: `move xs[0]` empties
// that one element, and reading it back traps `use-after-move` on EVERY path
// that picks the element out — not only through a place path (`resolve`,
// which always honoured the mark), but out of a value: the index read, the
// element methods, a slice, a `for`. A path that reads no element (`len`, a
// push, a store, another element) is untouched.

/// The trap a read of a moved element raises, with the move site reported
/// before the use site.
fn moved_element_trap(source: &str) {
    let trap = trap_of(source);
    assert_eq!(trap.kind, TrapKind::UseAfterMove, "{trap:?}");
    assert_eq!(trap.rule.anchor(), "mem.tier0.move.2");
    let (move_site, _) = trap.secondary.expect("the move site is reported");
    assert!(
        move_site.start < trap.span.start,
        "{move_site} vs {}",
        trap.span
    );
}

#[test]
fn an_index_read_of_a_moved_element_traps() {
    moved_element_trap(
        r#"fn main() -> !int {
            var xs = [1, 2]
            let a = move xs[0]
            print("{a} {xs[0]}")
            0
        }"#,
    );
}

#[test]
fn a_member_read_through_a_moved_element_traps() {
    // wolf-lang#461's witness, `elem_move_same_const_read`: `xs[0].len` reaches the
    // element through the index read, not through a place path.
    moved_element_trap(
        r#"fn main() -> !int {
            var xs = List[List[int]]()
            (mut xs).push([1])
            (mut xs).push([2, 3])
            let a = move xs[0]
            print("{a.len} {xs[0].len}")
            0
        }"#,
    );
}

#[test]
fn a_run_time_index_read_of_a_moved_element_traps() {
    moved_element_trap(
        r#"fn main() -> !int {
            var xs = [1, 2]
            var i = 0
            let a = move xs[i]
            print("{a} {xs[i]}")
            0
        }"#,
    );
}

#[test]
fn a_nested_index_read_through_a_moved_element_traps() {
    // `g[0][1]`: the outer index is not a place path, so it reaches
    // `builtin::index` through the copy path, not the lend.
    moved_element_trap(
        r#"fn main() -> !int {
            var g = List[List[int]]()
            (mut g).push([1, 2])
            (mut g).push([3])
            let a = move g[0]
            print("{a.len} {g[0][1]}")
            0
        }"#,
    );
}

#[test]
fn a_place_read_of_a_moved_element_still_traps() {
    // The path that always honoured the mark (`read_path` → `resolve`).
    moved_element_trap(
        r#"fn main() -> !int {
            var xs = [1, 2]
            let a = move xs[0]
            let b = xs[0]
            print("{a} {b}")
            0
        }"#,
    );
}

#[test]
fn a_map_read_of_a_moved_value_traps() {
    // The key stays bound, so the read is not the `none` row: the value it
    // names moved out.
    moved_element_trap(
        r#"fn main() -> !int {
            var m = Map[str, int]()
            m["a"] = 1
            let a = move m["a"]
            let b = m["a"] else 9
            print("{a} {b}")
            0
        }"#,
    );
}

#[test]
fn get_first_and_last_of_a_moved_element_trap() {
    for call in ["xs.get(0)", "xs.first()"] {
        moved_element_trap(&format!(
            "fn main() -> !int {{
                var xs = [1, 2]
                let a = move xs[0]
                let b = {call} else 9
                print(\"{{a}} {{b}}\")
                0
            }}"
        ));
    }
    moved_element_trap(
        r#"fn main() -> !int {
            var xs = [1, 2]
            let a = move xs[1]
            let b = xs.last() else 9
            print("{a} {b}")
            0
        }"#,
    );
}

#[test]
fn popping_a_moved_last_element_traps() {
    moved_element_trap(
        r#"fn main() -> !int {
            var xs = [1, 2]
            let a = move xs[1]
            let b = (mut xs).pop() else 9
            print("{a} {b}")
            0
        }"#,
    );
}

#[test]
fn removing_a_moved_map_value_traps() {
    moved_element_trap(
        r#"fn main() -> !int {
            var m = Map[str, int]()
            m["a"] = 1
            let a = move m["a"]
            let b = (mut m).remove("a") else 9
            print("{a} {b}")
            0
        }"#,
    );
}

#[test]
fn the_pairs_of_a_map_holding_a_moved_value_trap() {
    // `pairs()` used to rebuild every slot live, laundering the mark.
    moved_element_trap(
        r#"fn main() -> !int {
            var m = Map[str, int]()
            m["a"] = 1
            let a = move m["a"]
            let ps = m.pairs()
            print("{a} {ps.len}")
            0
        }"#,
    );
}

#[test]
fn par_over_a_moved_element_traps() {
    moved_element_trap(
        r#"fn dbl(v: int) -> int { v * 2 }
        fn main() -> !int {
            var xs = [1, 2]
            let a = move xs[0]
            let b = xs.par(dbl)
            print("{a} {b.len}")
            0
        }"#,
    );
}

#[test]
fn a_slice_covering_a_moved_element_traps_and_so_does_one_beside_it() {
    moved_element_trap(
        r#"fn main() -> !int {
            var xs = [1, 2, 3]
            let a = move xs[1]
            let ys = xs[0..2]
            print("{a} {ys.len}")
            0
        }"#,
    );
    // A slice reads the whole container whatever range it names (the
    // maintainer's ruling of 2026-09-30, wolffe-lang/wolf-interp#149): the
    // one beside the moved element ran here until #154, and traps now.
    use_after_move_after(
        r#"fn main() -> !int {
            var xs = [1, 2, 3]
            let a = move xs[0]
            let ys = xs[1..3]
            print("{a} {ys[0]} {ys[1]}")
            0
        }"#,
        "",
    );
}

#[test]
fn a_for_over_a_list_traps_when_it_reaches_the_moved_element() {
    // The walk reads each element as it reaches it: the first iteration ran
    // and printed, the second is the read of the moved element.
    let run = run(r#"fn main() -> !int {
            var xs = List[List[int]]()
            (mut xs).push([1])
            (mut xs).push([2, 3])
            let a = move xs[1]
            for v in xs {
                print("{v.len}")
            }
            print("{a.len}")
            0
        }"#);
    assert_eq!(String::from_utf8(run.stdout).expect("utf-8"), "1\n");
    let Outcome::Trap(trap) = run.outcome else {
        panic!("expected a trap, got {:?}", run.outcome);
    };
    assert_eq!(trap.kind, TrapKind::UseAfterMove);
    assert!(trap.secondary.is_some(), "the move site is reported");
}

#[test]
fn a_for_that_breaks_before_the_moved_element_reads_nothing_moved() {
    assert_eq!(
        stdout(
            r#"fn main() -> !int {
                var xs = [1, 2]
                let a = move xs[1]
                for v in xs {
                    print("{v}")
                    break
                }
                print("{a}")
                0
            }"#
        ),
        "1\n2\n"
    );
}

#[test]
fn a_for_over_a_map_traps_when_it_reaches_the_moved_value() {
    let run = run(r#"fn main() -> !int {
            var m = Map[str, int]()
            m["a"] = 1
            m["b"] = 2
            let a = move m["b"]
            for (k, v) in m {
                print("{k}={v}")
            }
            print("{a}")
            0
        }"#);
    assert_eq!(String::from_utf8(run.stdout).expect("utf-8"), "a=1\n");
    let Outcome::Trap(trap) = run.outcome else {
        panic!("expected a trap, got {:?}", run.outcome);
    };
    assert_eq!(trap.kind, TrapKind::UseAfterMove);
}

#[test]
fn what_reads_no_moved_element_is_untouched() {
    // Another element, another key, the header — `len`, and the header
    // METHODS `is_empty()` and `count()` (the ruling of
    // 2026-09-30, wolffe-lang/wolf-interp#149) — and a store that revives the
    // moved element, after which `push` and `get` read a whole container
    // again. Before the ruling this test pushed and `get`-ed beside the moved
    // element; those are whole reads and trap (#154's tests below).
    assert_eq!(
        stdout(
            r#"fn main() -> !int {
                var xs = List[List[int]]()
                (mut xs).push([1])
                (mut xs).push([2, 3])
                let a = move xs[0]
                print("{a.len} {xs[1].len} {xs.len} {xs.is_empty()} {xs.count()}")
                xs[0] = [7, 7, 7]
                (mut xs).push([4])
                let b = xs.get(2) else [9, 9]
                print("{b.len} {xs[0].len}")
                var m = Map[str, int]()
                m["a"] = 1
                m["b"] = 2
                let c = move m["a"]
                let d = m["b"] else 9
                print("{c} {d} {m.len} {m.count()}")
                0
            }"#
        ),
        "1 2 2 false 2\n1 3\n1 2 2 2\n"
    );
}

// -- the four mirrors (#150, wolffe-lang/wolf-interp#143 #144 #145 #146) ----
//
// wolf 0.2.18's gates pin lupin 0.1.41's answers on these by version; each
// test below is one read or store path a fix reaches, red at trunk `0cfc0cf`
// for the reason it names.

/// `[mem.tier0.move.2]`'s trap, with the move site reported before the use,
/// and the output the program printed before it.
fn use_after_move_after(source: &str, printed: &str) {
    let run = run(source);
    assert_eq!(
        String::from_utf8(run.stdout).expect("utf-8"),
        printed,
        "the lines before the trap"
    );
    let Outcome::Trap(trap) = run.outcome else {
        panic!("expected a trap, got {:?}", run.outcome);
    };
    assert_eq!(trap.kind, TrapKind::UseAfterMove, "{trap:?}");
    assert_eq!(trap.rule.anchor(), "mem.tier0.move.2");
    let (move_site, _) = trap.secondary.expect("the move site is reported");
    assert!(
        move_site.start < trap.span.start,
        "{move_site} vs {}",
        trap.span
    );
}

// #143 — a WHOLE read of a place holding a moved part traps.

#[test]
fn a_copy_of_a_list_holding_a_moved_element_traps() {
    use_after_move_after(
        r#"fn main() -> !int {
            var xs = [1, 2]
            let a = move xs[0]
            let ys = copy xs
            print("{a} {ys.len}")
            0
        }"#,
        "",
    );
}

#[test]
fn an_interpolation_of_a_list_holding_a_moved_element_traps() {
    use_after_move_after(
        r#"fn main() -> !int {
            var xs = [1, 2]
            let a = move xs[0]
            print("{a} {xs}")
            0
        }"#,
        "",
    );
}

#[test]
fn an_operand_holding_a_moved_element_traps() {
    use_after_move_after(
        r#"fn main() -> !int {
            var xs = [1, 2]
            let a = move xs[0]
            print("{a} {xs == [1, 2]}")
            0
        }"#,
        "",
    );
}

#[test]
fn a_binding_of_a_struct_with_a_moved_field_traps() {
    use_after_move_after(
        r#"struct P { x: List[int], y: int }

        fn main() -> !int {
            var p = P { x: [1], y: 2 }
            let a = move p.x
            print("{a.len} {p.y}")
            let q = p
            print("{q.y}")
            0
        }"#,
        "1 2\n",
    );
}

#[test]
fn a_binding_or_assignment_of_a_partly_moved_list_traps() {
    for stmt in ["let ys = xs", "ys = xs", "let t = (xs, 1)", "let l = [xs]"] {
        use_after_move_after(
            &format!(
                r#"fn main() -> !int {{
                    var xs = [[1], [2]]
                    var ys = [[5]]
                    let a = move xs[0]
                    print("{{a.len}}")
                    {stmt}
                    print("{{ys.len}}")
                    0
                }}"#
            ),
            "1\n",
        );
    }
}

#[test]
fn an_argument_holding_a_moved_element_traps_in_every_mode() {
    for (sig, call) in [
        ("v: List[List[int]]", "n(xs)"),
        ("mut v: List[List[int]]", "n(mut xs)"),
        ("take v: List[List[int]]", "n(take xs)"),
    ] {
        use_after_move_after(
            &format!(
                r#"fn n({sig}) -> int {{
                    v.len
                }}

                fn main() -> !int {{
                    var xs = [[1], [2]]
                    let a = move xs[0]
                    print("{{a.len}}")
                    let c = {call}
                    print("{{c}}")
                    0
                }}"#
            ),
            "1\n",
        );
    }
}

#[test]
fn a_push_argument_and_a_struct_literal_field_holding_a_moved_element_trap() {
    for stmt in [
        "(mut zs).push(xs)",
        "let s = S { v: xs }",
        "let s = S { v: copy xs }",
    ] {
        use_after_move_after(
            &format!(
                r#"struct S {{ v: List[List[int]] }}

                fn main() -> !int {{
                    var xs = [[1], [2]]
                    var zs = List[List[List[int]]]()
                    let a = move xs[0]
                    print("{{a.len}}")
                    {stmt}
                    0
                }}"#
            ),
            "1\n",
        );
    }
}

#[test]
fn a_returned_list_holding_a_moved_element_traps() {
    use_after_move_after(
        r#"fn g() -> List[List[int]] {
            var xs = [[1], [2]]
            let a = move xs[0]
            print("{a.len}")
            xs
        }

        fn main() -> !int {
            let ys = g()
            print("{ys.len}")
            0
        }"#,
        "1\n",
    );
}

#[test]
fn a_match_on_a_struct_with_a_moved_field_traps() {
    use_after_move_after(
        r#"struct P { x: List[int], y: int }

        fn main() -> !int {
            var p = P { x: [1], y: 2 }
            let a = move p.x
            print("{a.len}")
            let n = match p {
                P { y, .. } => y,
            }
            print("{n}")
            0
        }"#,
        "1\n",
    );
}

#[test]
fn a_whole_element_holding_a_moved_part_traps_on_every_read() {
    // `g[0]` is live, `g[0][1]` moved: binding it, printing it, and a
    // `for` that binds it are whole reads of `g[0]`; a `mut` lend of it too.
    for (stmt, printed) in [
        ("let row = g[0]\n print(\"{row.len}\")", "1\n"),
        ("print(\"{g[0]}\")", "1\n"),
        ("for row in g {\n print(\"{row.len}\")\n }", "1\n"),
        ("grow(mut g[0])", "1\n"),
    ] {
        use_after_move_after(
            &format!(
                r#"fn grow(mut v: List[List[int]]) {{
                    (mut v).push([3])
                }}

                fn main() -> !int {{
                    var g = [[[1], [2]], [[3]]]
                    let a = move g[0][1]
                    print("{{a.len}}")
                    {stmt}
                    0
                }}"#
            ),
            printed,
        );
    }
}

#[test]
fn a_whole_field_holding_a_moved_part_traps() {
    use_after_move_after(
        r#"struct Q { a: List[int], b: int }
        struct P { q: Q, z: int }

        fn main() -> !int {
            var p = P { q: Q { a: [1], b: 2 }, z: 3 }
            let t = move p.q.a
            print("{t.len} {p.q.b} {p.z}")
            let r = p.q
            print("{r.b}")
            0
        }"#,
        "1 2 3\n",
    );
}

#[test]
fn a_tuple_with_a_moved_position_traps_whole() {
    use_after_move_after(
        r#"fn main() -> !int {
            var t = ([1], 2)
            let a = move t.0
            print("{a.len} {t.1}")
            let u = t
            print("{u.1}")
            0
        }"#,
        "1 2\n",
    );
}

#[test]
fn a_map_with_a_moved_value_traps_whole() {
    use_after_move_after(
        r#"fn main() -> !int {
            var m = Map[str, List[int]]()
            m["a"] = [1]
            m["b"] = [2]
            let a = move m["a"]
            print("{a.len}")
            let c = copy m
            print("{c.len}")
            0
        }"#,
        "1\n",
    );
}

#[test]
fn what_projects_through_a_partly_moved_place_is_untouched() {
    // The header (the member and the header methods), another element, a
    // field beside the moved one, a `mut` lend of another element, and a
    // place revived whole or at the moved element: all run. (Until #154 this
    // also pushed and `get`-ed beside the moved element; those read the
    // whole container and trap by the ruling of 2026-09-30, #149.)
    assert_eq!(
        stdout(
            r#"struct P { x: List[int], y: int }

            fn grow(mut v: List[int]) {
                (mut v).push(3)
            }

            fn main() -> !int {
                var g = [[1, 2], [3]]
                let a = move g[0][1]
                grow(mut g[1])
                print("{a} {g.len} {g[0].len} {g[0][0]} {g[1].len}")
                var xs = [[1], [2, 3]]
                let b = move xs[0]
                let c = xs[1].len
                print("{b.len} {xs.len} {xs.count()} {xs.is_empty()} {c}")
                var p = P { x: [1], y: 2 }
                let d = move p.x
                print("{d.len} {p.y}")
                xs[0] = [7]
                p = P { x: [5, 5], y: 6 }
                let ys = copy xs
                let q = p
                print("{ys.len} {q.x.len} {xs}")
                0
            }"#
        ),
        "2 2 2 1 2\n1 2 2 false 2\n1 2\n2 2 [[7], [2, 3]]\n"
    );
}

#[test]
fn a_program_that_moves_no_part_reads_whole_values_as_before() {
    assert_eq!(
        stdout(
            r#"fn main() -> !int {
                var xs = [[1], [2]]
                let ys = copy xs
                let a = move xs
                print("{ys} {a}")
                0
            }"#
        ),
        "[[1], [2]] [[1], [2]]\n"
    );
}

// #144 — `else`/`?` over a `Map` read reads the value OUT.

#[test]
fn a_map_value_read_out_under_else_is_moved() {
    use_after_move_after(
        r#"fn main() -> !int {
            var m = Map[str, List[int]]()
            m["a"] = [1]
            var v = m["a"] else List[int]()
            print("{v.len}")
            let b = m["a"] else List[int]()
            print("{b.len}")
            0
        }"#,
        "1\n",
    );
}

#[test]
fn the_reassigned_key_revives_nothing() {
    // wolf-lang `corpus/memory/elem_key_reassigned_no_revive.lu`, verbatim.
    use_after_move_after(
        r#"fn main() -> !int {
            var m = Map[str, List[int]]()
            m["a"] = [1]
            var k = "a"
            var v = m[k] else List[int]()
            (mut v).push(7)
            k = "b"
            m[k] = take v
            let a = m["a"] else List[int]()
            print("{a.len}")
            0
        }"#,
        "",
    );
}

#[test]
fn every_read_out_of_a_map_value_moves_it() {
    // The operand of `else` wherever the `else` stands, a block handler, an
    // `int` key, a map reached through a field or an element, and `?`.
    for (setup, read) in [
        ("", "let n = (m[\"a\"] else List[int]()).len"),
        ("", "let n = len_of(m[\"a\"] else List[int]())"),
        ("", "var n = List[int]()\n n = m[\"a\"] else List[int]()"),
        ("", "let n = m[\"a\"] else { List[int]() }"),
        ("", "let n = first(mut m)"),
        (
            "var s = S { m: copy m }",
            "let n = s.m[\"a\"] else List[int]()\n let o = s.m[\"a\"] else List[int]()",
        ),
        (
            "var ms = List[Map[str, List[int]]]()\n (mut ms).push(copy m)",
            "let n = ms[0][\"a\"] else List[int]()\n let o = ms[0][\"a\"] else List[int]()",
        ),
    ] {
        use_after_move_after(
            &format!(
                r#"struct S {{ m: Map[str, List[int]] }}

                fn len_of(v: List[int]) -> int {{
                    v.len
                }}

                fn first(mut m: Map[str, List[int]]) -> int ! {{none}} {{
                    let v = m["a"]?
                    let w = m["a"]?
                    v.len + w.len
                }}

                fn main() -> !int {{
                    var m = Map[str, List[int]]()
                    m["a"] = [1]
                    {setup}
                    print("go")
                    {read}
                    let b = m["a"] else List[int]()
                    print("{{b.len}}")
                    0
                }}"#
            ),
            "go\n",
        );
    }
}

#[test]
fn an_int_keyed_map_value_read_out_is_moved() {
    use_after_move_after(
        r#"fn main() -> !int {
            var m = Map[int, List[int]]()
            m[1] = [1]
            var v = m[1] else List[int]()
            let b = m[1] else List[int]()
            print("{v.len} {b.len}")
            0
        }"#,
        "",
    );
}

#[test]
fn a_map_value_read_out_then_walked_traps_at_it() {
    let run = run(r#"fn main() -> !int {
            var m = Map[str, List[int]]()
            m["a"] = [1]
            m["b"] = [2]
            let v = m["b"] else List[int]()
            print("{v.len}")
            for (k, x) in m {
                print("{k}={x.len}")
            }
            0
        }"#);
    assert_eq!(String::from_utf8(run.stdout).expect("utf-8"), "1\na=1\n");
    let Outcome::Trap(trap) = run.outcome else {
        panic!("expected a trap, got {:?}", run.outcome);
    };
    assert_eq!(trap.kind, TrapKind::UseAfterMove);
}

#[test]
fn what_a_map_read_out_leaves_readable() {
    // A `Copy` value (`int`, `str`) is copied; a store back — `take` or a
    // fresh value — revives the key; another key, the header and an
    // interpolation hole read nothing out; an absent key moves nothing and
    // answers `none` once per evaluation of its key.
    assert_eq!(
        stdout(
            r#"fn key(k: str) -> str {
                print("key")
                k
            }

            fn main() -> !int {
                var n = Map[str, int]()
                n["a"] = 1
                let x = n["a"] else 0
                let y = n["a"] else 0
                var s = Map[str, str]()
                s["a"] = "p"
                let u = s["a"] else ""
                let w = s["a"] else ""
                print("{x} {y} {u} {w}")
                var m = Map[str, List[int]]()
                m["a"] = [1]
                m["b"] = [2, 3]
                print("{m["a"]} {m["a"]}")
                var v = m["a"] else List[int]()
                (mut v).push(7)
                m["a"] = take v
                let b = m["a"] else List[int]()
                m["a"] = [4, 4, 4]
                let c = m["a"] else List[int]()
                let d = m["b"] else List[int]()
                let e = m[key("z")] else [5]
                let f = m[key("z")] else [6, 6]
                print("{b.len} {c.len} {d.len} {m.len} {e.len} {f.len}")
                0
            }"#
        ),
        "1 1 p p\n[1] [1]\nkey\nkey\n2 3 2 2 1 2\n"
    );
}

// #145 — every operand of a store's place is evaluated once.

const AT: &str = r#"fn at(tag: str, i: int) -> int {
    print(tag)
    i
}

fn key(tag: str, k: str) -> str {
    print(tag)
    k
}
"#;

fn at_program(body: &str) -> String {
    format!("{AT}\nfn main() -> !int {{\n{body}\n0\n}}\n")
}

#[test]
fn a_nested_index_store_evaluates_each_operand_once() {
    // wolf-interp#145's program: the read was always once.
    assert_eq!(
        stdout(&at_program(
            r#"var g = [[0, 0], [0, 0]]
            let t = g[at("r1", 1)][at("r2", 0)]
            print("{t}")
            g[at("s1", 1)][at("s2", 0)] = 7
            var h = [[[0]]]
            h[at("a", 0)][at("b", 0)][at("c", 0)] = 9
            print("{g[1][0]} {h[0][0][0]}")"#
        )),
        "r1\nr2\n0\ns1\ns2\na\nb\nc\n7 9\n"
    );
}

#[test]
fn every_nested_store_shape_evaluates_each_operand_once() {
    for (body, want) in [
        // compound
        (
            "var g = [[0, 0], [0, 5]]\n g[at(\"i\", 1)][at(\"j\", 1)] += 2\n print(\"{g[1][1]}\")",
            "i\nj\n7\n",
        ),
        // `take`
        (
            "var g = [[[0]], [[0], [0]]]\n var v = [4, 4]\n g[at(\"i\", 1)][at(\"j\", 0)] = take v\n print(\"{g[1][0].len}\")",
            "i\nj\n2\n",
        ),
        // a field between the indices
        (
            "var rs = [R { xs: [0, 0] }, R { xs: [0, 0] }]\n rs[at(\"i\", 1)].xs[at(\"j\", 0)] = 7\n print(\"{rs[1].xs[0]}\")",
            "i\nj\n7\n",
        ),
        // a map inside a list
        (
            "var ms = List[Map[str, int]]()\n (mut ms).push(Map[str, int]())\n ms[at(\"i\", 0)][key(\"k\", \"a\")] = 3\n print(\"{ms[0][\"a\"] else 0}\")",
            "i\nk\n3\n",
        ),
        // a list inside a map
        (
            "var m = Map[str, List[int]]()\n m[\"a\"] = [0, 0]\n m[key(\"k\", \"a\")][at(\"i\", 1)] = 3\n print(\"{m[\"a\"]}\")",
            "k\ni\n[0, 3]\n",
        ),
        // four levels, and a right-hand side that is itself a nested read
        (
            "var h = [[[[0]]]]\n h[at(\"a\", 0)][at(\"b\", 0)][at(\"c\", 0)][at(\"d\", 0)] = 4\n print(\"{h[0][0][0][0]}\")",
            "a\nb\nc\nd\n4\n",
        ),
        (
            "var g = [[0, 0], [0, 8]]\n g[at(\"i\", 0)][at(\"j\", 0)] = g[at(\"k\", 1)][at(\"l\", 1)]\n print(\"{g[0][0]}\")",
            "i\nj\nk\nl\n8\n",
        ),
    ] {
        let program = format!("struct R {{ xs: List[int] }}\n{}", at_program(body));
        assert_eq!(stdout(&program), want, "{body}");
    }
}

#[test]
fn a_nested_place_outside_a_store_was_already_evaluated_once() {
    // A `mut` argument, a `mut` receiver, `move`, `take`, `copy`: each
    // reaches `place_of` once and never went through the raw-pointer probe.
    for (body, want) in [
        (
            "var g = [[0, 0], [0, 0]]\n bump(mut g[at(\"i\", 1)][at(\"j\", 0)])\n print(\"{g[1][0]}\")",
            "i\nj\n1\n",
        ),
        (
            "var g = [[[0]], [[1], [2]]]\n (mut g[at(\"i\", 1)][at(\"j\", 1)]).push(5)\n print(\"{g[1][1].len}\")",
            "i\nj\n2\n",
        ),
        (
            "var g = [[[0]], [[1], [2, 2]]]\n let a = move g[at(\"i\", 1)][at(\"j\", 1)]\n print(\"{a.len}\")",
            "i\nj\n2\n",
        ),
        (
            "var g = [[[0]], [[1], [2, 2]]]\n let c = n(take g[at(\"i\", 1)][at(\"j\", 1)])\n print(\"{c}\")",
            "i\nj\n2\n",
        ),
        (
            "var g = [[[0]], [[1], [2, 2]]]\n let c = copy g[at(\"i\", 1)][at(\"j\", 1)]\n print(\"{c.len}\")",
            "i\nj\n2\n",
        ),
    ] {
        let program = format!(
            "fn bump(mut x: int) {{\n x = x + 1\n}}\nfn n(take v: List[int]) -> int {{\n v.len\n}}\n{}",
            at_program(body)
        );
        assert_eq!(stdout(&program), want, "{body}");
    }
}

#[test]
fn a_nested_store_out_of_bounds_still_traps_bounds() {
    assert_eq!(
        trap_kind(&at_program(
            "var g = [[0, 0], [0, 0]]\n g[at(\"i\", 5)][at(\"j\", 0)] = 7"
        )),
        TrapKind::Bounds
    );
}

// #146 — a `mut` parameter left moved-out is moved-out in the caller.

#[test]
fn a_whole_mut_parameter_moved_out_is_moved_out_in_the_caller() {
    use_after_move_after(
        r#"fn f(mut xs: List[int]) {
            var t = move xs
            (mut t).push(9)
        }

        fn main() -> !int {
            var xs = [1]
            f(mut xs)
            print("{xs.len}")
            0
        }"#,
        "",
    );
}

#[test]
fn a_mut_parameter_stored_back_on_another_path_is_moved_out() {
    use_after_move_after(
        r#"fn f(mut xs: List[int], c: bool) {
            var t = move xs
            (mut t).push(9)
            if c {
                xs = t
            }
        }

        fn main() -> !int {
            var xs = [1]
            f(mut xs, false)
            print("{xs.len}")
            0
        }"#,
        "",
    );
}

#[test]
fn every_writeback_carries_the_moved_state() {
    // An early return, a second parameter, a struct parameter, a parameter
    // passed on to another callee that moved it, an `int` moved explicitly,
    // an argument that is a field or an element (a part: the whole read of
    // the container traps too), and an impl method's `mut self`.
    for (callee, main, printed) in [
        (
            "fn f(mut xs: List[int], c: bool) -> int {\n var t = move xs\n if c {\n return 1\n }\n xs = t\n 2\n}",
            "var xs = [1]\n let r = f(mut xs, true)\n print(\"{r}\")\n print(\"{xs.len}\")",
            "1\n",
        ),
        (
            "fn f(a: int, mut xs: List[int]) {\n var t = move xs\n (mut t).push(a)\n}",
            "var xs = [1]\n f(3, mut xs)\n print(\"{xs.len}\")",
            "",
        ),
        (
            "struct S { tags: List[int] }\nfn f(mut s: S) {\n var t = move s\n (mut t.tags).push(9)\n}",
            "var s = S { tags: [1] }\n f(mut s)\n print(\"{s.tags.len}\")",
            "",
        ),
        (
            "fn f(mut xs: List[int]) {\n var t = move xs\n (mut t).push(9)\n}\nfn g(mut xs: List[int]) {\n f(mut xs)\n}",
            "var xs = [1]\n g(mut xs)\n print(\"{xs.len}\")",
            "",
        ),
        (
            "fn f(mut n: int) {\n let t = move n\n print(\"{t}\")\n}",
            "var n = 1\n f(mut n)\n print(\"{n}\")",
            "1\n",
        ),
        (
            "struct P { xs: List[int], y: int }\nfn f(mut xs: List[int]) {\n var t = move xs\n (mut t).push(9)\n}",
            "var p = P { xs: [1], y: 2 }\n f(mut p.xs)\n print(\"{p.y}\")\n print(\"{p.xs.len}\")",
            "2\n",
        ),
        (
            "struct P { xs: List[int], y: int }\nfn f(mut xs: List[int]) {\n var t = move xs\n (mut t).push(9)\n}",
            "var p = P { xs: [1], y: 2 }\n f(mut p.xs)\n print(\"{p.y}\")\n let q = p",
            "2\n",
        ),
        (
            "fn f(mut xs: List[int]) {\n var t = move xs\n (mut t).push(9)\n}",
            "var g = [[1], [2]]\n f(mut g[0])\n print(\"{g[1].len}\")\n print(\"{g[0].len}\")",
            "1\n",
        ),
        (
            "struct S { v: List[int] }\nimpl S {\n fn drain(mut self) -> int {\n let t = move self\n t.v.len\n }\n}",
            "var s = S { v: [1, 2] }\n let n = (mut s).drain()\n print(\"{n}\")\n print(\"{s.v.len}\")",
            "2\n",
        ),
    ] {
        use_after_move_after(
            &format!("{callee}\n\nfn main() -> !int {{\n{main}\n0\n}}\n"),
            printed,
        );
    }
}

#[test]
fn a_mut_parameter_stored_back_or_revived_by_the_caller_runs() {
    for (callee, main, want) in [
        (
            "fn f(mut xs: List[int]) {\n var t = move xs\n (mut t).push(9)\n xs = t\n}",
            "var xs = [1]\n f(mut xs)\n print(\"{xs.len}\")",
            "2\n",
        ),
        (
            "fn f(mut xs: List[int], c: bool) {\n var t = move xs\n (mut t).push(9)\n if c {\n xs = t\n }\n}",
            "var xs = [1]\n f(mut xs, true)\n print(\"{xs.len}\")",
            "2\n",
        ),
        (
            "fn f(mut xs: List[int]) {\n var t = move xs\n (mut t).push(9)\n}\nfn g(mut xs: List[int]) {\n f(mut xs)\n xs = [4, 4, 4]\n}",
            "var xs = [1]\n g(mut xs)\n print(\"{xs.len}\")",
            "3\n",
        ),
        (
            "fn f(mut xs: List[int]) {\n var t = move xs\n (mut t).push(9)\n}",
            "var xs = [1]\n f(mut xs)\n xs = [5, 5]\n print(\"{xs.len}\")",
            "2\n",
        ),
        (
            "fn f(mut m: Map[str, List[int]], k: str) {\n var v = m[k] else List[int]()\n (mut v).push(9)\n m[k] = take v\n}",
            "var m = Map[str, List[int]]()\n m[\"a\"] = [1]\n f(mut m, \"a\")\n let a = m[\"a\"] else List[int]()\n print(\"{a.len}\")",
            "2\n",
        ),
    ] {
        assert_eq!(
            stdout(&format!(
                "{callee}\n\nfn main() -> !int {{\n{main}\n0\n}}\n"
            )),
            want,
            "{callee}"
        );
    }
}

#[test]
fn a_map_value_of_a_mut_parameter_read_out_is_moved_in_the_caller() {
    use_after_move_after(
        r#"fn f(mut m: Map[str, List[int]], k: str) {
            var v = m[k] else List[int]()
            (mut v).push(9)
        }

        fn main() -> !int {
            var m = Map[str, List[int]]()
            m["a"] = [1]
            f(mut m, "a")
            let a = m["a"] else List[int]()
            print("{a.len}")
            0
        }"#,
        "",
    );
}

// -- #154: the header reads and the whole reads (the ruling of
// 2026-09-30, wolffe-lang/wolf-lang#474 and wolffe-lang/wolf-interp#149) ----
//
// `len`, `count` and `is_empty` read a container's header; every other method,
// a slice and an impl method's `self` read the whole container, so on one
// holding a moved part they trap `use-after-move` at the receiver, before any
// argument runs. Red at trunk `c68c4d3`, which ran each of these.

#[test]
fn a_push_onto_a_list_holding_a_moved_element_traps_before_its_argument() {
    use_after_move_after(
        r#"fn f() -> List[int] {
            print("f")
            [3]
        }

        fn main() -> !int {
            var xs = [[1], [2]]
            let a = move xs[0]
            print("{a.len}")
            (mut xs).push(f())
            0
        }"#,
        "1\n",
    );
}

#[test]
fn a_get_of_a_live_index_beside_a_moved_element_traps() {
    use_after_move_after(
        r#"fn main() -> !int {
            var xs = [[1], [2, 3]]
            let a = move xs[0]
            let b = xs.get(1) else [9]
            print("{a.len} {b.len}")
            0
        }"#,
        "",
    );
}

#[test]
fn a_slice_of_a_list_holding_a_moved_element_traps_before_its_endpoints() {
    use_after_move_after(
        r#"fn e() -> int {
            print("e")
            2
        }

        fn main() -> !int {
            var xs = [[1], [2], [3]]
            let a = move xs[2]
            print("{a.len}")
            print("{xs[0..e()]}")
            0
        }"#,
        "1\n",
    );
}

#[test]
fn the_header_methods_run_on_every_container_above_a_moved_element() {
    assert_eq!(
        stdout(
            r#"fn main() -> !int {
                var g = [[[1], [2]], [[3]]]
                let a = move g[0][1]
                var m = Map[str, List[int]]()
                m["a"] = [1]
                m["b"] = [2]
                let b = move m["b"]
                print("{a.len} {g.count()} {g.is_empty()} {g[0].count()} {g[0].len} {g[1].count()}")
                print("{b.len} {m.count()} {m.is_empty()} {m.len}")
                0
            }"#
        ),
        "1 2 false 2 2 1\n1 2 false 2\n"
    );
}

#[test]
fn a_method_on_a_sibling_of_the_moved_element_runs() {
    assert_eq!(
        stdout(
            r#"fn main() -> !int {
                var g = [[[1], [2]], [[3]]]
                let a = move g[0][0]
                (mut g[1]).push([4])
                let r = g[1].get(1) else [9, 9]
                let s = g[1][0..1]
                print("{a.len} {g[1].len} {r.len} {s.len}")
                0
            }"#
        ),
        "1 2 1 1\n"
    );
}

// -- wolf-interp#163: a flow out of an argument list -------------------------

#[test]
fn a_flow_out_of_an_argument_list_withdraws_the_calls_claims_and_protectors() {
    // `[mem.tier0.excl.4]`: a `mut` argument's claim "takes effect when the
    // call is entered"; `[mem.prov.tag]`: the parameter-entry tag "is
    // protected for the whole call". `put(mut xs, v(ok)?)` with `ok` false
    // never enters `put`, so there is no extent: the claim and the protector
    // are withdrawn, and `(mut xs).push(3)` in the caller is an ordinary
    // write. Through 0.1.43 the protected Reserved child stayed in the tree
    // and that push answered `ub(mem.ub)` (`mem.prov.state` P1), where every
    // wolf tier prints `[1, 5, 3]`.
    let run = run_source_seeded(
        "t.lu",
        "fn v(ok: bool) -> int ! {parse} {\n\
         \x20   if ok { 5 } else { return parse }\n\
         }\n\
         fn put(mut xs: List[int], k: int) {\n\
         \x20   (mut xs).push(k)\n\
         }\n\
         fn add(mut xs: List[int], ok: bool) -> int ! {parse} {\n\
         \x20   put(mut xs, v(ok)?)\n\
         \x20   xs.len\n\
         }\n\
         fn main() -> !int {\n\
         \x20   var xs = [1]\n\
         \x20   print(\"{add(mut xs, true) else 9}\")\n\
         \x20   print(\"{add(mut xs, false) else 9}\")\n\
         \x20   (mut xs).push(3)\n\
         \x20   print(\"{xs}\")\n\
         \x20   0\n\
         }\n",
        None,
        Trace::All,
    )
    .expect("the fixture parses");
    assert!(
        matches!(run.outcome, Outcome::Exit(0)),
        "the next write runs: {:?}",
        run.outcome
    );
    assert_eq!(
        String::from_utf8(run.stdout).expect("utf-8"),
        "2\n9\n[1, 5, 3]\n"
    );
    // The abandoned list says so: one claim (`mut xs`) and one protector.
    assert!(
        run.trace.iter().any(|line| line
            .contains("1 claim(s) and 1 protector(s) withdrawn: the call was never entered")),
        "the withdrawal is traced:\n{}",
        run.trace.join("\n")
    );
}

/// #255 (wolf-interp#245): the wasm build declines the hosted-only process
/// and signal tier by name, and the reason fits a call that spawns nothing.
/// The arm itself is wasm-only; its words are this function, asserted here
/// on the host and read on the site's wasm module by the lane's witness.
#[test]
fn the_wasm_decline_names_the_hosted_tier_not_spawning() {
    for name in [
        "os_pid",
        "os_ppid",
        "os_signal_number",
        "os_signal_send",
        "os_spawn",
    ] {
        let why = builtin::hosted_tier_decline(name);
        assert!(why.starts_with(&format!("`{name}` ")), "{why}");
        assert!(why.contains("hosted-only process and signal tier"), "{why}");
        assert!(why.contains("declined rather than mocked"), "{why}");
        assert!(!why.contains("trio"), "{why}");
        // The name itself may say it (`os_spawn`); the reason around it may not.
        let around = why.replacen(&format!("`{name}`"), "", 1);
        assert!(!around.contains("spawn"), "{why}");
    }
}

#[test]
fn is81_container_values_ignore_homes_and_spare_capacity_in_equality() {
    let entry = || {
        (
            Value::Str(value::Str::new("key")),
            Slot::live(Value::Int(7, IntTy::INT)),
        )
    };
    let first = Value::Map(vec![entry()].into(), Some(1));
    let second = Value::Map(vec![entry()].into(), Some(2));
    assert!(value_eq(&first, &second));
    let small = Value::list(vec![Slot::live(first)], None, Some(1));
    let mut reserved = Value::list(vec![Slot::live(second)], None, Some(2));
    if let Value::List(items, _, _) = &mut reserved {
        Arc::make_mut(items).capacity = 128;
    }
    assert!(value_eq(&small, &reserved));
}

// -- `[mem.list.copy-within]`: a range copy inside one list (#435) ----------

/// The fixtures' list: `0 10 20 … 10 (n - 1)`, and a printer for it.
const COPY_WITHIN_HELPERS: &str = "fn fill(n: int) -> List[int] {\n\
     \x20   var xs = List[int]()\n\
     \x20   var i = 0\n\
     \x20   while i < n {\n\
     \x20       (mut xs).push(i * 10)\n\
     \x20       i += 1\n\
     \x20   }\n\
     \x20   xs\n\
     }\n\
     fn show(xs: List[int]) -> str {\n\
     \x20   var s = \"\"\n\
     \x20   for x in xs {\n\
     \x20       s = s + \" {x}\"\n\
     \x20   }\n\
     \x20   s\n\
     }\n";

fn copy_within_program(main_body: &str) -> String {
    format!("{COPY_WITHIN_HELPERS}fn main() -> int {{\n{main_body}\n    0\n}}\n")
}

#[test]
fn copy_within_copies_as_through_a_temporary_either_way() {
    // `[mem.list.copy-within]`: after the call `xs[to + k]` holds what
    // `xs[src.start + k]` held before it, for every `0 <= k < n`; every other
    // element is unchanged, and either overlap answers as a copy through a
    // temporary list would.
    let out = stdout(&copy_within_program(
        "    var a = fill(10)\n\
         \x20   (mut a).copy_within(3..9, 1)\n\
         \x20   print(\"down{show(a)}\")\n\
         \x20   var b = fill(10)\n\
         \x20   (mut b).copy_within(1..7, 3)\n\
         \x20   print(\"up{show(b)}\")\n\
         \x20   var c = fill(10)\n\
         \x20   (mut c).copy_within(6..9, 0)\n\
         \x20   print(\"disjoint-down{show(c)}\")\n\
         \x20   var d = fill(10)\n\
         \x20   (mut d).copy_within(0..3, 7)\n\
         \x20   print(\"disjoint-up{show(d)}\")\n\
         \x20   var e = fill(10)\n\
         \x20   (mut e).copy_within(2..8, 2)\n\
         \x20   print(\"onto-itself{show(e)}\")\n\
         \x20   var f = fill(10)\n\
         \x20   (mut f).copy_within(0..10, 0)\n\
         \x20   print(\"whole{show(f)}\")\n\
         \x20   var g = fill(10)\n\
         \x20   (mut g).copy_within(10..10, 10)\n\
         \x20   print(\"empty-at-len{show(g)}\")\n\
         \x20   var h = fill(10)\n\
         \x20   (mut h).copy_within(0..=2, 5)\n\
         \x20   print(\"inclusive{show(h)}\")\n\
         \x20   var j = fill(10)\n\
         \x20   let r = 7..10\n\
         \x20   let at = 0\n\
         \x20   (mut j).copy_within(r, at)\n\
         \x20   print(\"bound{show(j)}\")\n\
         \x20   var k = fill(10)\n\
         \x20   (mut k).copy_within(1..k.len, 0)\n\
         \x20   print(\"header-arg{show(k)}\")\n\
         \x20   var m = List[int]()\n\
         \x20   (mut m).copy_within(0..0, 0)\n\
         \x20   print(\"empty-list {m.len}\")\n\
         \x20   var n = fill(10)\n\
         \x20   (mut n).copy_within(0..3, 7)\n\
         \x20   print(\"exact-fit{show(n)}\")",
    ));
    assert_eq!(
        out,
        "down 0 30 40 50 60 70 80 70 80 90\n\
         up 0 10 20 10 20 30 40 50 60 90\n\
         disjoint-down 60 70 80 30 40 50 60 70 80 90\n\
         disjoint-up 0 10 20 30 40 50 60 0 10 20\n\
         onto-itself 0 10 20 30 40 50 60 70 80 90\n\
         whole 0 10 20 30 40 50 60 70 80 90\n\
         empty-at-len 0 10 20 30 40 50 60 70 80 90\n\
         inclusive 0 10 20 30 40 0 10 20 80 90\n\
         bound 70 80 90 30 40 50 60 70 80 90\n\
         header-arg 10 20 30 40 50 60 70 80 90 90\n\
         empty-list 0\n\
         exact-fit 0 10 20 30 40 50 60 0 10 20\n"
    );
}

#[test]
fn copy_within_keeps_the_length_and_each_element_s_width() {
    // The length is what it was (a reserved capacity too, though no wolf
    // program can read it), and an element keeps its own type: a
    // `List[u8]`'s and a `List[byte]`'s elements are copied as themselves.
    let out = stdout(&copy_within_program(
        "    var xs = List[u8]()\n\
         \x20   (mut xs).reserve(64)\n\
         \x20   (mut xs).push(1)\n\
         \x20   (mut xs).push(2)\n\
         \x20   (mut xs).push(255)\n\
         \x20   (mut xs).copy_within(1..3, 0)\n\
         \x20   var bs = List[byte]()\n\
         \x20   for b in \"abc\".bytes() {\n\
         \x20       (mut bs).push(b)\n\
         \x20   }\n\
         \x20   (mut bs).copy_within(0..2, 1)\n\
         \x20   print(\"{xs.len} {xs[0] as int} {xs[1] as int} {xs[2] as int} {bs[0] as int} {bs[1] as int} {bs[2] as int}\")",
    ));
    assert_eq!(out, "3 2 255 255 97 97 98\n");
}

#[test]
fn copy_within_writes_back_through_a_mut_parameter_and_a_field() {
    // The receiver is claimed `mut` for the call (`[mem.tier0.excl]`), and
    // the change is a write of its place, whatever place that is.
    let source = format!(
        "{COPY_WITHIN_HELPERS}struct Screen {{\n\
         \x20   cells: List[int],\n\
         }}\n\
         fn scroll(mut xs: List[int]) {{\n\
         \x20   (mut xs).copy_within(1..xs.len, 0)\n\
         }}\n\
         fn main() -> int {{\n\
         \x20   var xs = fill(4)\n\
         \x20   scroll(mut xs)\n\
         \x20   var s = Screen {{ cells: fill(4) }}\n\
         \x20   (mut s.cells).copy_within(0..3, 1)\n\
         \x20   print(\"{{show(xs)}} /{{show(s.cells)}}\")\n\
         \x20   0\n\
         }}\n"
    );
    assert_eq!(stdout(&source), " 10 20 30 30 / 0 0 10 20\n");
}

#[test]
fn copy_within_outside_its_domain_traps_bounds_before_any_change() {
    // `[mem.list.copy-within]`: the domain is `0 <= src.start <= src.end <=
    // xs.len` and `0 <= to <= xs.len - n`, compared without overflow; outside
    // it the call traps `bounds` (`[mem.ub.defined]`) before any element
    // changes, the reversed range included.
    for (call, why) in [
        ("0..11, 0", "a source range past the end"),
        ("0 - 1..2, 0", "a negative start"),
        ("3..2, 0", "a reversed range"),
        ("0..3, 8", "a destination with too little room"),
        ("0..0, 11", "an empty range past the end"),
        ("0..2, 0 - 1", "a negative destination"),
        ("0..2, 9223372036854775807", "the largest destination"),
        (
            "0 - 9223372036854775807 - 1..0, 0",
            "the most negative start",
        ),
    ] {
        let source = copy_within_program(&format!(
            "    var xs = fill(10)\n\
             \x20   print(\"before{{show(xs)}}\")\n\
             \x20   (mut xs).copy_within({call})\n\
             \x20   print(\"after{{show(xs)}}\")"
        ));
        let run = run(&source);
        let Outcome::Trap(trap) = run.outcome else {
            panic!("{why}: expected `bounds`, got {:?}", run.outcome);
        };
        assert_eq!(trap.kind, TrapKind::Bounds, "{why}");
        assert_eq!(trap.rule, Rule::Bounds, "{why}");
        assert!(
            trap.message.contains("[mem.list.copy-within]"),
            "{why}: {}",
            trap.message
        );
        assert_eq!(
            String::from_utf8(run.stdout).expect("utf-8"),
            "before 0 10 20 30 40 50 60 70 80 90\n",
            "{why}: nothing after the call ran"
        );
    }
}

#[test]
fn copy_within_refuses_an_element_that_reaches_storage_by_e1017() {
    // `[mem.list.copy-within]` and `[mem.region.scalar]`: a list whose
    // elements reach storage is the compiler's E1017 at the call. The resolve
    // rung refuses the shapes it can judge; the run refuses the rest by name,
    // `unsupported`, never a copy of a program the compiler refuses. The
    // element class is read before the domain, so a call out of its domain is
    // refused, not trapped.
    for (elements, call) in [
        ("var xs = [\"a\", \"b\", \"c\"]", "1..3, 0"),
        ("var xs = [[1], [2], [3]]", "1..3, 0"),
        (
            "var xs = [Named { name: \"a\" }, Named { name: \"b\" }]",
            "1..2, 0",
        ),
        ("var xs = [(1, \"a\"), (2, \"b\")]", "1..2, 0"),
        ("var xs = [\"a\", \"b\", \"c\"]", "0..9, 0"),
    ] {
        let source = format!(
            "struct Named {{\n\
             \x20   name: str,\n\
             }}\n\
             fn main() -> int {{\n\
             \x20   {elements}\n\
             \x20   (mut xs).copy_within({call})\n\
             \x20   0\n\
             }}\n"
        );
        let Outcome::Unsupported(reason) = outcome(&source) else {
            panic!("{elements} / {call}: expected the E1017 refusal");
        };
        assert!(reason.contains("E1017"), "{elements}: {reason}");
        assert!(
            reason.contains("[mem.region.scalar]"),
            "{elements}: {reason}"
        );
    }
}

#[test]
fn copy_within_judges_storage_by_the_values_it_holds() {
    // The run reads the element class off the values in hand: lupin's lists
    // carry a declared element type only for the integer widths and `byte`,
    // so a list with nothing in it, or whose values hold no storage, is
    // copied. The static half is the resolve rung's (`sema`'s E1017 tests).
    let out = stdout(&copy_within_program(
        "    var e = List[str]()\n\
         \x20   (mut e).copy_within(0..0, 0)\n\
         \x20   print(\"{e.len}\")",
    ));
    assert_eq!(out, "0\n");
}

#[test]
fn copy_within_refuses_an_argument_outside_its_signature() {
    // `copy_within(src: range[int], to: int)`: any other shape is the
    // checker's business, so it is `unsupported` naming the signature, never
    // a trap and never "has no method".
    for call in [
        "",
        "0..1",
        "'a'..'c', 0",
        "0..1, \"x\"",
        "1, 0",
        "0..1, 0, 0",
    ] {
        let source = copy_within_program(&format!(
            "    var xs = fill(4)\n\
             \x20   (mut xs).copy_within({call})"
        ));
        let Outcome::Unsupported(reason) = outcome(&source) else {
            panic!("`copy_within({call})`: expected a refusal by the signature");
        };
        assert!(
            reason.contains("copy_within(src: range[int], to: int)"),
            "`copy_within({call})`: {reason}"
        );
    }
}

#[test]
fn copy_within_on_a_frozen_list_faults_before_any_change() {
    // The receiver's home is consulted as `push` and `reserve` consult it
    // (`[mem.region.freeze.1]`): frozen data is immutable forever.
    let trap = trap_of(
        "fn main() -> !int {\n\
         \x20   let r = region(rc)\n\
         \x20   var xs = in r {\n\
         \x20       var l = List[int]()\n\
         \x20       (mut l).push(1)\n\
         \x20       (mut l).push(2)\n\
         \x20       l\n\
         \x20   }\n\
         \x20   let frozen = freeze r\n\
         \x20   (mut xs).copy_within(1..2, 0)\n\
         \x20   0\n\
         }\n",
    );
    assert_eq!(trap.kind, TrapKind::RegionFault);
    assert_eq!(trap.rule, Rule::RegionFreeze);
}

#[test]
fn copy_within_charges_no_region() {
    // `[mem.region.account.1]` and `[mem.list.copy-within]`: no allocation
    // and no ledger charge, neither to the list's birth region nor to the
    // region ambient at the call, nor to the live total.
    let out = stdout(&main_of(
        "    let home = region()\n\
         \x20   var xs = in home {\n\
         \x20       var l = List[int]()\n\
         \x20       for i in 0..100 { (mut l).push(i) }\n\
         \x20       l\n\
         \x20   }\n\
         \x20   var moved = 0 - 1\n\
         \x20   var ambient = 0 - 1\n\
         \x20   var live = 0 - 1\n\
         \x20   region turn {\n\
         \x20       let h0 = region_bytes(home)\n\
         \x20       let t0 = region_bytes(turn)\n\
         \x20       let l0 = live_region_bytes()\n\
         \x20       (mut xs).copy_within(50..100, 0)\n\
         \x20       moved = region_bytes(home) - h0\n\
         \x20       ambient = region_bytes(turn) - t0\n\
         \x20       live = live_region_bytes() - l0\n\
         \x20   }\n\
         \x20   print(\"{xs[0]} {xs[99]} {moved} {ambient} {live}\")\n\
         \x20   0",
    ));
    assert_eq!(out, "50 99 0 0 0\n");
}

#[test]
fn copy_within_spelled_without_mut_is_e0804s_counterpart() {
    // X1: a builtin whose receiver is `mut` demands the call-site marker; the
    // bare spelling is the compiler's E0804, this machine's `exclusivity`
    // trap, as for every other builtin `mut` receiver.
    let trap = trap_of(&copy_within_program(
        "    var xs = fill(4)\n\
         \x20   xs.copy_within(1..2, 0)",
    ));
    assert_eq!(trap.kind, TrapKind::Exclusivity);
    assert_eq!(trap.rule, Rule::ModeMut);
}
