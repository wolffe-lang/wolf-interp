# Wolf Language Specification — 02: Memory Model

Status: normative, v0. Clause anchors `[mem.*]` are stable and
cited by conformance tags, diagnostics, and the static checkers. The
reference interpreter (wolf-interp) implements this document as a
dynamic machine; the compiler implements a static approximation. Divergence
between them is, by definition, a bug in one of the two — the differential
protocol (spec 06) decides which.

Companion grammar: spec/01-grammar.md. Concurrency ordering: spec 03 (this
document stops at region transfer). Evidence: `.docs/refs/reports/01`,
papers cited per section.

Diagnostic codes: memory-tier static errors use the **E1xxx** family
(post-parse; corpus files carrying them must still parse — see the code
discipline in `[mem.codes]`). Trap kinds are drawn from the closed spec 06
vocabulary.

---

## §1 Model vocabulary & the abstract machine `[mem.model]`

- `[mem.model.value]` A **value** is data with MVS semantics: assignment
  and argument passing transfer or copy the *whole* value; values have no
  identity beyond their current place.
- `[mem.model.place]` A **place** is a storage location denoted by a
  **path**: a base binding followed by field/index projections (`a.x.y`,
  `xs[i]`). Paths are field-granular: `a.x` and `a.y` are disjoint places;
  they are element-granular exactly where `[mem.model.place.elem]` says,
  and no further.
  `[mem.model.path.disjoint]` Two paths conflict iff one is a prefix of
  the other (after identical projections); otherwise they are disjoint.
  `[mem.model.place.rhs]` **A store evaluates its right-hand side
  first, then mints its place.** In `place = expr` the storage location
  of `place` is computed AFTER `expr` has run to a value, so a
  right-hand side that grows, rehashes or otherwise moves the container
  under the place — `xs[0].n = grow(mut xs)`, `m["a"] = grow(mut m)`,
  `p[a].value = grow(mut p)` — stores into the container as it is after
  the call; an address minted before it would be dangling by the time
  the store lands. Every container's place lowering owes the re-mint.
  Ruled 2026-09-24 (wolf-lang#442's proposal 1, B123, path B): it pins what all
  three machines already do, and what makes the accepted program sound
  — under mint-once wolf-lang#442's pool witness printed `1 65` on native
  against `7 65` on checked with no diagnostic on either (wolf-lang#442
  §4). This is an evaluation-order sentence, not an exclusivity one:
  the right-hand side's claim on the container ends before the place
  is minted, so there are never two live paths and `[mem.tier0.excl.1]`
  is not engaged — wolf-lang#428's E1002 reaches a nested call under a `mut`
  ARGUMENT (`take2(mut xs[0], grow(mut xs))`), not a store's right-hand
  side. **The place's operands run before the right-hand side; only
  its address runs after.** Every index and key expression in the
  place — left to right, outermost first, each exactly once, as
  `[mem.model.order]` reads — is evaluated BEFORE `expr`; what "mints
  its place" above moves after `expr` is the address alone: walking
  the already-evaluated path through the container as it is once
  `expr` has run. The two sentences are one order: operands, then
  right-hand side, then address, then the store. So `xs[idx()] = val()`
  and `m[key()] = val()` print `idx val` and `key val`; `ys[i] =
  bump(mut i)` stores at the `i` read before `bump` changed it; and
  `xs[x()] = grow(mut xs)` evaluates `x()`, then `grow`, then stores
  at that index of the grown list. A compound store (`xs[i()] +=
  v()`: operands, right-hand side, then read-combine-write) and a
  raw-pointer element store (`p[i()] = v()`: pointer, index,
  right-hand side, write) follow the same order. Ruled 2026-09-26
  (wolf-lang#452, "index first, then value"): native, release and
  lupin (0.1.38 and 0.1.40, measured) already did this; the checked
  machine ran the right-hand side first (`val idx`, through 0.2.17)
  and moved in 0.2.18. lupin 0.1.40 evaluates a multi-index store's
  outer operands twice (wolf-interp#145). Witnesses
  `corpus/memory/ctl_store_order.lu` (wolf-lang#453's control) and
  `ctl_store_order_map.lu`, `ctl_store_order_nested.lu`,
  `ctl_store_order_nested_index.lu`, `ctl_store_order_captured.lu`,
  `ctl_store_order_compound.lu`, `ctl_store_order_raw.lu`. **Cost:**
  zero — the address computation moves after the
  right-hand side; it does not multiply. Witnesses
  `corpus/memory/store_rhs_first_list.lu`, `store_rhs_first_map.lu`,
  `store_rhs_first_pool.lu` (the pool one is `unsupported` on lupin,
  which declines `Pool` by name).
- `[mem.model.place.elem]` **Element places.** An index projection
  `c[e]` on a `List`, `Map` or `Pool` denotes one element of `c`. Two
  paths with the same base that first differ at an index step are
  **distinct places** — disjoint under `[mem.model.path.disjoint]` —
  only where the compiler can **prove** the two steps never denote the
  same element; everywhere else they are **one place**, and every rule
  that asks whether two paths conflict (the moves of `[mem.tier0.move]`,
  `[mem.tier0.excl]`, `[mem.tier0.borrow]`, `[mem.iter.excl]`) treats
  them as conflicting. The proof is static and reads the program's
  text: nothing is evaluated to decide it, and a program is never
  accepted because of a value it happens to compute.
  1. **Distinct.** (a) Two **integer-literal** indices of one `List`
     whose values differ: `xs[0]` and `xs[1]` (an origin shift,
     `[gram.expr.index.origin]`, moves both alike and changes nothing).
     (b) Two **literal keys** of one `Map` whose values differ after
     escape decoding: `m["a"]` and `m["b"]`, `m[1]` and `m[2]`,
     `m['x']` and `m['y']`, `m[true]` and `m[false]`. (c) An index step
     and a member step on the same container: `xs[i]` and `xs.len`,
     whatever `i` is — an element is never the container's header.
     The header is read by `len`, `count` and `is_empty` and by
     nothing else, so each is allowed beside a moved or claimed
     element on every machine — the member `xs.len` and the methods
     `xs.count()`, `xs.is_empty()` and a `Map`'s or `Pool`'s `len()`
     — while every other method (`push`, `get`, `pop`, an impl
     method's `self`) and a slice read the whole container, a prefix
     of each of its elements (item 2; ruled 2026-09-30,
     wolffe-lang/wolf-lang#474 and wolffe-lang/wolf-interp#149).
     (d) Tuple positions are field steps (`t.0`, `t.1`) and were
     distinct before this clause. A step pair that is distinct makes
     every path through it distinct: `g[0][1]` and `g[1][0]`,
     `xs[0].tags` and `xs[1].tags`.
  2. **One place.** Everything else: an index that is not a literal
     against any other index of the same container (`xs[i]` and
     `xs[0]`, `xs[i]` and `xs[j]`, `xs[i]` and `xs[i]`); the same
     literal twice; any `Pool` index (a handle is a run-time value); a
     `Map` key that is not a literal. The whole container against any
     of its elements is a prefix and conflicts, as it always did. This
     is the soundness bar, not a shortfall: whether two run-time
     indices differ is undecidable in general, and a refusal here is a
     documented conservatism — the reference interpreter, which sees
     every index as the value it has at run time, may run what the
     compiler refuses, never the reverse.
  3. **Re-initialization is a *must*.** `[mem.tier0.move.4]` revives a
     moved element only through a store that provably denotes it:
     `xs[1] = v` revives a moved `xs[1]`; a store at a different
     literal, or at an index that is not a literal and that R3 does not
     prove the same element, revives nothing, and the moved element
     stays unreadable (E1001). A store to the whole container revives
     every element.
  4. **Proof rules for run-time indices.** R3 is implemented for a
     store through the same plain local (`a = b = 0` below). R1's
     distinct half and R2 are implemented (EGC milestone EG3) for the
     claims of **one call** (`[mem.tier0.excl]`: two `mut` arguments,
     or a `mut` argument beside a lent `read` or a `take` one), for an
     index local that the call keeps unwritten — nothing its callee,
     receiver or arguments evaluate stores to it, moves it, or lends it
     `mut` or `take` — that no loan is ever taken on, in a body with no
     raw-tier statement. They are **NOT IMPLEMENTED** for moves
     (`[mem.tier0.move]`), local borrows (`[mem.tier0.borrow]`),
     iteration (`[mem.iter.excl]`), or a write or move inside a later
     argument (`[mem.tier0.excl.4]`): there each of their shapes is one
     place under 2. The compiler reads R1's offset only as `i + k`, with
     `i` a plain `int` local and `k` a positive integer literal, on a
     `List`; a difference (`xs[i - 1]`), a local offset (`xs[i + j]`), a
     reordered or parenthesized sum (`xs[1 + i]`, `xs[(i + 1)]`) and any
     other integer type are not read, and stay one place.
     **R1, offset:** `xs[i + a]` and `xs[i + b]`, with `a` and `b`
     integer literals (either may be absent, as `0`) over one local `i`
     of a `Copy` type — an integer index, a `str`, `char` or `bool`
     key, a `Pool` handle; an offset other than `0` needs an integer
     `i` — that is not assigned between the two uses, are distinct when
     `a ≠ b` and the same element when `a = b`. **R2, induction
     against a literal:** inside `for i in lo..hi` with integer-literal
     `lo` and `hi`, where the loop's body never assigns `i` (a `for`
     binding is assignable, and `i = 0` in the body puts it back in
     range), `xs[i]` and `xs[c]` for a literal `c` are distinct
     when `c < lo` or `c ≥ hi` (`..=` includes `hi`); an offset of the
     index (`xs[i + 1]`) against a literal is not R2's shape. **R3, revival:**
     a store `xs[e] = v`
     revives a moved `xs[e']` when R1 proves them the same element;
     `var t = move xs[i]` … `xs[i] = take t` is the shape it keeps, and
     on a `Map` with a `str` key `k`, `var v = m[k] else …` …
     `m[k] = take v`.
     A spelling the rules cannot relate stays one place even when the
     two indices are equal at run time — `xs[i]` against `xs[k + 1]`
     with `k = i - 1`.

  **Where the machines stand (wolf 0.2.35; lupin 0.1.56).** wolfgang makes moves element-granular: items
  1(a)–(c) hold for a moved element, item 3 holds (wolf-lang#460, where
  any index store revived a moved sibling and native aliased it, is
  fixed), and R3 holds for a store through the same plain local of a
  `Copy` type, never through an offset (`xs[i + 1]`). The compiler is
  stricter than R1's "not assigned between": a local some loan is taken
  on, and every local of a body with a raw-tier statement, never
  carries the proof. Exclusivity, borrows and iteration
  (`[mem.tier0.excl]`, `[mem.tier0.borrow]`, `[mem.iter.excl]`) are
  element-granular too (EG2): items 1(a)–(c) and the path rule hold
  for a claim, so `add2(mut xs[0], mut xs[1])`, `add2(mut g[0][1], mut
  g[1][0])` and `bump(mut xs[0], xs.len)` run, and every item 2 shape
  is still refused. EG3's R1 and R2 hold for the claims of one call
  (item 4), so `add2(mut xs[i], mut xs[i + 1])` and `for i in 1..3 {
  add2(mut xs[0], mut xs[i]) }` run; for moves, borrows and iteration
  their shapes are still refused as item 2's. A `Map` element is a place for moves and stores; a `mut`
  lend of `m[k]` is a typing question (the read is `V ! {none}`,
  `[mem.map.absent]`, E0401 today) that this clause does not answer.
  lupin separates elements at run time and is the oracle for which
  element a move empties and for the exclusivity trap; at 0.1.56 every
  read of a moved element traps (wolffe-lang/wolf-interp#141), a whole
  read of a place holding a moved part traps (wolffe-lang/wolf-interp#143),
  a non-`Copy` value read out of a `Map` moves out of it
  (wolffe-lang/wolf-interp#144), a member read or a header method (`len`,
  `count`, `is_empty`) beside an element claim or a moved element reads
  only the header (wolffe-lang/wolf-lang#472, #474), and any other method
  or a slice beside a moved part reads the whole container and traps
  (wolffe-lang/wolf-interp#149). **Cost:** none at run time — every rule here is static.
  Witnesses: `corpus/memory/elem_*.lu`, each asserted on checked,
  native, release and lupin by
  `crates/wolf_driver/tests/element_places_lanes.rs` or
  `element_move_conservatism_lanes.rs`; the EG3 rows
  `elem_offset_mut_pair.lu`, `elem_loop_induction_mut.lu` and
  `elem_dyn_proofs_legs.lu` run, and their twins where the proof fails
  or is not read (`elem_offset_{rebound,rebound_call,zero,vs_literal,
  negative,nonliteral}_mut.lu`, `elem_loop_{induction_written_mut,
  inclusive_covers_const,nonliteral_range_mut}.lu`) stay refused.
- `[mem.model.granule]` A **granule** is the unit of ownership reasoning:
  a value (Tier 0), a region (Tier 1), or a shared/handle cell (Tier 2).
- `[mem.model.machine]` The abstract machine state comprises:
  1. **Memory**: a set of allocations, each with base address, size,
     liveness bit, and owning region (or *stack* for locals).
  2. **Provenance forest**: per allocation, a tree of tags (§6).
  3. **Region forest**: regions with parent edges (≤1 each), state
     (Open/Suspended/Frozen/Freed), and strategy (arena/rc/pool).
  4. **Scope stack**: the currently-open regions and active borrows.
  Programs whose executions the machine defines are exactly the defined
  programs; §7 enumerates the machine's stuck states (UB) — reachable only
  through Tier 3.
- `[mem.model.alloc]` There is no `new` keyword. Allocation sites are
  struct literals, collection constructors, and closures whose values the
  implementation places in memory; whether a given value lives in a
  register, on the stack, or in its region is unobservable except as §3
  and §7 permit. A value whose type reaches no storage — a struct of
  scalars among them — is no site for §3's rules (`[mem.region.scalar]`).
- `[mem.model.order]` Evaluation of operands that execute is strict and
  **left-to-right**: operands before operators, arguments left-to-right
  before the call, receivers before arguments, struct-literal fields in
  written order. Control flow may skip an operand: `&&` and `||` obey
  `[type.bool.logic]`, and a skipped right operand is not evaluated.
  **When reading a `List` through a place, evaluate the path and
  subscripts once each, in written order, then read the list at that
  place** (wolf-lang#1529). Save each index value, not the list or its
  address. If `xs` starts as `[1, 2, 3, 4]`, then
  `xs[{ xs = [9, 8]; 1 }]` reads `8`. A receiver that is not a place,
  such as `make()` in `make()[i()]`, is evaluated to a value before
  its subscript, not evaluated again. A store follows
  `[mem.model.place.rhs]`: the right-hand side also runs before the
  address is taken.
  Nothing is unsequenced. `?` and error returns are ordinary
  control flow: `defer`/`errdefer` run at **scope exit**, LIFO with the
  destructor drops of `[mem.shared.drop.1]`, after the error value is
  formed. Scope, not frame: a `defer` in a loop body runs at the
  end of every turn, not when the enclosing function returns. An
  `errdefer` runs when its scope is left **on the error path**, and a
  scope has left on the error path when a `?` or an error `return`
  leaves it or when **its own value is an error** — a block whose
  trailing value is a row carrying an error runs its `errdefer` as a
  function whose tail value is an error does, before any `else` outside
  the block sees that error (ruled 2026-10-02,
  wolf-lang#509 — wolf-lang#499; witnesses `rows/errdefer_block_row.lu`,
  `rows/errdefer_block_nested.lu`, `rows/errdefer_block_loop_break.lu`,
  and the control `rows/errdefer_fn_tail_control.lu`). A `?` inside a
  deferred expression is refused, `[type.row.defer]`.
- `[mem.codes]` Diagnostic-code families by tier: `E000x` (spec-01 §9)
  + `E01xx` (lexer) + `E02xx` (parser) are syntax-tier — the file fails
  to lex or parse. `E03xx` (resolution), `E04xx` (types), `E1xxx`
  (memory), `E11xx` (concurrency), and `E12xx` (ABI) are post-parse
  static rejections. Traps are runtime outcomes of *defined* behavior.
  Nothing in this document is both an error and a trap.

## §2 Tier 0 — values `[mem.tier0]`

MVS lineage: `.docs/refs/papers/mutable-value-semantics.pdf`; exclusivity
law: `.docs/refs/papers/swift-ownership-manifesto.md`.

### Moves `[mem.tier0.move]`

- `[mem.tier0.move.1]` Assignment, initialization, `take` arguments, and
  `return` **move** non-`Copy` values. The source place becomes
  *uninitialized*.
- `[mem.tier0.move.2]` Use of an uninitialized or moved-from place is a
  **compile error** (E1001) in the safe tiers. Dynamic meaning (for the
  interpreter, which checks at runtime what the compiler proves statically):
  the read traps with kind `use-after-move`.
- `[mem.tier0.move.3]` `copy x` produces an independent value from any
  type; types opting into `Copy` copy implicitly on what would otherwise
  move. POD-shaped types only (no destructor, no Tier-2 members).
  **An adapter of a `Copy` scalar is `Copy`** (wolf-lang#824, wolf-lang#813,
  yew G24): `type ByteOff = distinct int` copies on what would
  otherwise move, as `int` does — an adapter has its base's layout
  and a scalar's copy semantics come with it. The same holds for
  an adapter of any integer type, `wrapping[T]`, a float, `bool`,
  `char`, `byte`, or of another such adapter. An adapter of a `str`, a
  container or a struct moves as its base's value does: a `str`'s bytes
  carry their region's sites through a `str`-typed read only
  (`[mem.region.escape]`), and an aggregate is not `Copy`. Nothing else
  opts in: there is no `Copy` to implement (E0301). Before 0.2.35 every
  nominal adapter moved, so `let x = a as int` followed by `let y = a
  as int` was E1001 on every compiling machine while lupin copied.
  **Cost:** none; a scalar is its own copy. Witnesses
  `corpus/memory/distinct_copy_scalar.lu` and
  `distinct_container_moves.lu` (`fail(E1001)`).
  **Independent means deep** (stated 2026-09-15, wolf-lang#384): a
  `List` copies its elements, a `Map` its entries, a struct or tuple its
  fields, each by this same rule, so no storage reachable from the copy
  is reachable from the original; a `str`'s bytes are immutable and the
  copy shares them. **Cost:** one allocation for each list or map
  reached, and a byte copy of its buffer, in the ambient region
  (`[mem.region.create.3]`); nothing for a value that reaches no heap
  storage, which is its own copy. Until this sentence the native tiers
  lowered `copy x` as `x` for heap values, the checked machine and the
  reference interpreter copied, and no program said so; witness
  `corpus/memory/copy_independent.lu`. Shapes the native tiers do not
  model yet refuse by name rather than share: a `Map` whose values
  reach the heap, an enum or row payload that does, a `Pool`, a
  `shared` cell.
- `[mem.tier0.move.4]` A moved-from place may be re-initialized by
  assignment; it is then live again.

### Parameter modes `[mem.tier0.mode]`

- `[mem.tier0.mode.read]` Default (unwritten) mode: the callee reads a
  value that is **immutable for the whole call**; the caller retains it.
  No syntax exists to name this mode — absence is the syntax. *The
  caller retains it* is a rule, not a description: a `read` parameter
  cannot be **given away** either, so spelling `take` on it at an inner
  call site is refused with the same code as a write (E1014). Ruled
  2026-09-11 (wolf-lang#60): move-out is the same immutability
  question as mutation, and the worse answer — the value the caller
  kept would be gone. `copy` the parameter and hand the duplicate on,
  or declare the parameter `take` and let the call site say so.
  The **plain** move-out — `fn f(b: T) -> T { b }`, no `take`
  spelled — is a DIFFERENT question, and this clause does not refuse
  it. Ruled 2026-09-12 (wolf-lang#359). `take` ends the caller's
  value: the binding the caller kept is gone, which is what the
  sentence above forbids in terms. A plain move-out does not do that.
  Measured at v0.2.13: the caller's binding survives the call and its
  value is intact — what the callee hands back is a SECOND live path
  to the same value. So the two spellings are not the same act by a
  quieter name; the plain one gives nothing away and instead creates
  an **undeclared alias**, with both paths writable and no `shared`
  spelling anywhere. The rule that breaks is `[mem.tier0.excl.1]`,
  not this one, and it carries that clause's code rather than E1014.
  **Enforced 2026-09-15 (wolf-lang#366).** A value reached by a move
  out of a `read` parameter — the parameter itself, a piece of it (an
  element, a field, a match binding, a `let` or `var` pattern
  binding, a match binding over a temporary built around a piece,
  whose every binding holds the temporary's lend as a `let` pattern's
  does, or an `else |e|` handler's binding of its error payload), or a
  binding it was moved into —
  is **lent**, and a lent value whose type can reach shared storage (a
  `List`, `Map` or `Pool`, directly or through a field, payload, tuple
  element or row — and a type parameter always can, because a generic
  body is checked once for every instantiation) may not outlive the
  activation: returned, sent, stored into module state or into a `mut`
  parameter, or carried inside a temporary into a `take` argument is
  E1002. A `mut` lend or a `take` of a binding that holds it, or a write
  that reaches the caller's storage through it (a step through a
  container: `c[0] = x`, `r.items[i] = x`), is the write or the
  give-away through the parameter, E1014. Not refused: a use that stays
  inside the activation (a match that moves a piece out and reads it; a
  rebinding that is read, or replaced whole; a write to a holder's own
  field, `r.pos = n`, which replaces inline words of this frame's
  aggregate and nothing of the caller's);
  a value that cannot reach shared storage (a struct of scalars, an
  `int ! {none}`, a `str`, whose view is immutable), the answer of an
  `else` included (`o else |e| 0` over an `int` ok type answers a copy,
  wolf-lang#1335); and every `take`
  parameter, which is the callee's own. The fix is `copy` at the move,
  or `take` in the signature. **Cost:** none at runtime — the rule is
  static, and a program pays only for the `copy` it then spells
  (`[mem.tier0.move.3]`). The builtin store that keeps a `read`
  argument inside its receiver (`push`, `[mem.region.edge.elem]`) is
  answered there, and the answer PRESERVES this rule rather than
  bending it: the element is copied into the container, so the caller
  keeps its value and nothing the caller still holds lands inside the
  receiver.
  Witnesses `corpus/memory/read_param_return.lu`, `read_param_escape_*`,
  `read_param_rebind_*` and `read_param_move_legal.lu`.
  **This clause governs over `[gram.pat.let]` for a `read` parameter**
  (decided 2026-12-09, wolf-lang#1258). That clause says a pattern
  binding holds its own value, never a place in what was matched; a
  value moved out of a `read` parameter is still the caller's value,
  lent, so a match binding of a piece of it holds that lend. Under
  `fn f(v: E)`, `match v { A(xs) => { xs[0] = 5 } }` is E1014, as the
  same write through a `let` or `var` pattern binding is, and so is a
  write through a `var` shadow of the binding (`var ys = xs`).
  `match copy v` writes the arm's own copy. Witnesses
  `corpus/memory/read_param_match_binding_write.lu` and
  `read_param_match_binding_legal.lu`.
  A closure's parameter written without a mode (`[gram.expr.closure]`)
  is a `read` parameter of the closure, lent exactly as a function's is
  (wolf-lang#1197): a piece of it that the closure answers, at its tail
  or through a `return`, is E1002, and a write through a binding that
  holds one is E1014. A capture is not a parameter: what a closure holds
  of an enclosing `read` parameter it names is `[type.fn.value]`'s copy.
  Witnesses `corpus/memory/closure_param_escape.lu`,
  `closure_param_escape_return.lu`, `closure_param_write_holder.lu` and
  `closure_param_read_legal.lu`.
  **A move out of a `read` parameter still moves, in this frame** (by
  design; wolf-lang#824, wolf-lang#822, yew's fuzz fork): `let tb = run.ec.tb`
  lends the field to `tb` and the caller keeps its value, but
  `run.ec.tb` is empty here from the binding on (`[mem.tier0.move.1]`),
  so a later `run.ec.tb.xs.len` is E1001 — on every compiling machine,
  and `trap(use-after-move)` on lupin. A reader who meant a read reads
  through the path each time (`run.ec.tb.xs.len`, no binding), or
  binds once and uses the binding from there on; `copy` at the move is
  a deep copy and the costly answer. E1001's report names the `read`
  parameter and these two ways. Witness
  `corpus/memory/read_param_field_rebound.lu` (`fail(E1001)`).
- `[mem.tier0.mode.mut]` `mut` parameters are **exclusive inout**: for the
  duration of the call no other access (read or write) to the argument
  place or any conflicting path may occur. Call sites must write `mut`
  (X1, grammar `[gram.item.fn]`). **A `mut` parameter is initialized at
  every return of the callee**: a path on which it, or any place under
  it (a field, an element, a map value), may be left moved-out is a
  compile error (E1001) in the safe tiers, and a store back before the
  return (`[mem.tier0.move.4]`) makes that path legal.
- `[mem.tier0.mode.take]` `take` consumes: the argument moves into the
  callee (`[mem.tier0.move.1]` applies at the call site).

### Exclusivity `[mem.tier0.excl]`

- `[mem.tier0.excl.1]` At every program point, a place accessed through a
  `mut` binding/parameter/borrow has **no other live access path**.
  Violations are compile errors (E1002); the dynamic machine traps with
  kind `exclusivity`.
- `[mem.tier0.excl.2]` Disjoint paths may be `mut` simultaneously:
  `f(mut a.x, mut a.y)` is legal by `[mem.model.path.disjoint]`;
  `f(mut a, mut a.x)` is E1002.
- `[mem.tier0.excl.3]` View sets declare a callee's path footprint:
  `fn norm(mut self.{x, y})` may touch only `self.x`/`self.y`; the caller
  may concurrently use `self.z`. The footprint is part of the signature.
- `[mem.tier0.excl.4]` **Arguments are two-phase.** Within one call the
  arguments are evaluated left to right (`[mem.model.order]`), and a
  `mut` argument's claim takes effect when the call is entered, not when
  its argument is evaluated. A later argument may therefore **read** the
  claimed place or any conflicting path, and every such read sees the
  value from before the call: a `Copy` value (`f(mut a, a.x)`), an
  operand (`bump(mut a, a + 1)`), a header or member read
  (`grow(mut xs, xs.len)`, `xs.count()`), a whole read such as string
  interpolation (`fail(mut fl, "{fl.store}")`), or a nested call whose
  result lends nothing from the place (`ring_drop(mut r, ring_len(r))`,
  `bump(mut xs[0], total(xs))`). A later argument may **not** write the
  place, move it, claim it again (`mut`), or lend it into the same call
  (a non-`Copy` place passed `read`, `both(mut xs[0], xs)`, or a closure
  or `dyn` value that borrows it): each is E1002, and the dynamic machine
  traps with kind `exclusivity`. So `bump(mut a, { a = 5; 1 })` is
  refused. `take` arguments are unchanged: a move happens where it is
  written. A receiver's `mut` claim was always two-phase
  (`(mut xs).push(xs.len)`). Ruled 2026-09-30 (wolffe-lang/wolf-lang#476):
  through 0.2.19 the compiler refused a direct `Copy` read after a
  `mut` argument and ran a nested one, and lupin through 0.1.42 trapped
  both; wolf 0.2.20 and lupin 0.1.43 run both.
  Witnesses `corpus/memory/mut_claim_nested_*.lu`,
  `mut_claim_operand_read.lu`, `mut_claim_two_phase_reads.lu` (reads
  that run) and `mut_claim_arg_block_write.lu`,
  `mut_claim_arg_block_move.lu` (a write and a move, refused).
  A non-`Copy` place passed `read` is not two-phase: its lend begins
  when its argument is evaluated, because the callee reads the value it
  was given (`[mem.tier0.mode.read]`). A receiver passed `read` is the
  call's first argument. A later argument may read the lent place, or
  lend it `read` again one call down, but may not write it, move it, or
  claim it (`mut`, `take`), directly or in a call it makes: each is
  E1002, as beside a `mut` claim, so `f(g[0], { (mut g[0]).push(5); 0 })`
  is refused. An inner call's own `read` lend ends when it returns, and a
  `Copy` value passed `read` is copied when it is evaluated and lends
  nothing, so a later argument may write either place. Decided
  2026-12-09 (wolffe-lang/wolf-lang#1275): through 0.2.46 the compiler
  ran the program above, the callee seeing the list as the later
  argument left it, and lupin 0.1.63 trapped `exclusivity`. Witnesses
  `corpus/memory/read_lend_later_arg_claim.lu` (refused) and
  `read_lend_later_arg_legal.lu` (what still runs).
  A `defer` or `errdefer` belongs to the scope that declares it, not to
  the argument being evaluated when it runs (`[mem.model.order]`). When
  a later argument leaves by `?`, `return`, `break` or `continue`, the
  call is never entered: no `mut` claim takes effect and no `read` lend
  reaches a callee. The deferred effects of the scopes around the call
  then run after control has left it, so they may write, move or claim
  a place an earlier argument lent or claimed. One declared inside the
  later argument's own block runs when that block closes, inside the
  argument, so it is the argument's own access and is refused as above.
  Decided 2026-12-23 (wolffe-lang/wolf-lang#1491): a release candidate
  of 0.2.48 refused `defer release(mut r)` followed by
  `read_loaded(r, parse(s)?)`, which 0.2.47 and lupin 0.1.64 ran, and
  0.2.47 refused the same `defer` beside `bump(mut r, parse(s)?)`, which
  lupin ran; 0.2.48 runs both. Witnesses
  `corpus/memory/read_lend_later_arg_defer_exit.lu` (runs) and
  `read_lend_later_arg_own_defer_claim.lu` (refused).

### Local borrows `[mem.tier0.borrow]`

- `[mem.tier0.borrow.1]` `&path` / `&mut path` create **local borrows**,
  legal only within a function body (01 Q4). The observable rule: **no
  borrow outlives its function activation** — returning, storing (in any
  heap tier), or capturing a borrow past the activation is a compile error
  (E1003). There is no reference type in signatures; parameter modes are
  the cross-function story.
- `[mem.tier0.borrow.2]` While an `&mut` borrow of a path is live, that
  path is exclusively held (`[mem.tier0.excl.1]`); while `&` borrows are
  live, the path is read-frozen. Liveness is last-use (NLL-grade), not
  scope-exit; the spec constrains observations, not the inference
  algorithm.

### Iteration exclusivity `[mem.iter.excl]`

(Added 2026-08-12, resolving the S-11 `for`-operand
question — wolf-lang#15 / wolf-interp#9.)

- `[mem.iter.excl.1]` `for x in xs` over a place: the loop holds a
  **read claim** on that place for the loop's whole extent. The claim
  is a read, not a move — the place stays live behind the walk and
  after the loop. A `Copy` iterable is copied at loop entry and
  carries no claim (the same instant-read model as `Copy` call
  arguments, `[mem.tier0.mode.mut]`'s leniency).
- `[mem.iter.excl.2]` While the claim is live, a mutating use of the
  claimed place or any conflicting path (`[mem.model.path.disjoint]`)
  — a write or element write, a `mut` lend, a move — is a **compile
  error** (E1013) in the safe tiers. Dynamic meaning (for the machine
  that checks at runtime what the compiler proves statically): the
  mutating operation traps with kind `exclusivity`.

## §3 Tier 1 — regions `[mem.region]`

Lineage: `.docs/refs/papers/cyclone-regions.pdf` (identity as a static
fact, polymorphism defaults), `.docs/refs/papers/verona-refcaps.pdf`
(granule ownership, imm).

### Creation & allocation `[mem.region.create]`

- `[mem.region.create.1]` `region name { … }` (sugar) and `region(…)`
  (first-class value) create a region. Strategy: arena (default), `rc`,
  or `pool(T)` — strategy changes cost and §4 availability, never safety.
- `[mem.region.create.2]` Region values are **affine**: they move, are
  never copied; a region variable denotes a distinct region from every
  other live region variable. `[mem.region.multiopen]` builds on this.
- `[mem.region.create.3]` **Ambient allocation**: every function executes
  with a *current region*; heap allocations land there. The default
  current region of a function body is its **caller's** current region
  ("caller decides where memory goes" is the language default).
  `in r { … }` sets the current region to `r` for the block. Memory
  that C allocates is not one of these allocations
  (`[abi.c.import.own]`).
- `[mem.region.create.4]` Region identity is a static type fact with
  **zero runtime representation**; the dynamic machine tracks it, compiled
  code need not.
- `[mem.region.proc]` **A proc entry's ambient is the proc's own
  region.** `[mem.region.create.3]`'s default names the *caller's*
  current region; a function named by `spawn proc f(args)` has no such
  caller. `spawn proc` starts a failure domain that owns its regions
  (`[conc.proc.1]`) and outlives the frame that spawned it by design,
  and `[conc.proc.kill]` step 3 bulk-frees those regions at the proc's
  exit — before any exit reason is delivered. So the body of a proc
  entry executes with a current region **frame-local to the proc**,
  and every `[mem.model.alloc]` site in it — a built `str` above all
  (`[mem.region.escape]`) — belongs to that region. Anything allocated
  there that leaves the proc is E1010 exactly as a `region scratch {
  }`-built value leaving its block is: sent on a channel
  (`[conc.chan.payload]`, the shape that matters, because a `str`
  payload crosses as its view and the bytes stay where they were
  built), stored into module state, or handed out any other way. A
  proc's PARAMETERS are untouched: their regions are the spawner's,
  which outlive the proc, so building the bytes in the spawner and
  handing them in is the fix — and the only fix, because a proc's
  extent cannot be widened the way a block's can. A function spawned
  in one place and called directly in another is checked under this
  rule in both places (the conservative reading: a reader can see a
  `spawn proc` naming the function without tracing every call site).
  **The cost, stated:** zero, on both tiers, in both directions. The
  rule is a static refusal — no instruction, no word, no allocation is
  added to any accepted program, and region identity keeps
  `[mem.region.create.4]`'s zero runtime representation. The refused
  program's repair costs nothing either: the payload is built once and
  copied once at the send whether the bytes were materialized in the
  proc or in the spawner; only the arena they are charged to changes.
  (Ruled 2026-09-12 by wolf-lang#373 for wolf-lang#355. `fn worker(n: int, out:
  channel[str]) { out.send("built {n} here")? }` under `spawn proc`
  printed `built 7 here` and exited 0 on wolf 0.2.12 and trapped
  `region-fault` on lupin 0.1.34, which models the proc's region — a
  two-machine disagreement the book's control run caught at wolf-book#41. The
  compiler's side was the unsound one, and the reason it printed
  rather than faulted is that the native tier realizes every ambient
  region as one process-lifetime root arena (wolf-lang#191): the bytes
  were leaked, not freed. When #191 lands and a proc's region becomes
  an arena that actually frees, this refusal is what stands between
  the program and a read of freed memory. Witnesses
  `corpus/conc/chan_payload_escape_proc.lu` (`fail(E1010)`) and
  `corpus/conc/chan_payload_proc_param.lu` (the accepted parameter
  form, `run(exit=0)`).)

- `[mem.region.host]` **Where a host builtin's answer lives.** A host
  builtin that answers bytes (`[os.host.sigs]`) places them in one of two
  homes, and the home decides everything else. Bytes in the **current
  region** (`[mem.region.create.3]`) are charged to that region's ledger
  (`[mem.region.account.1]`), so its cap can be passed inside the call
  (`[mem.region.cap.1]`), and an answer kept past the region is refused
  (`[mem.region.escape]`). Bytes in the **process root** live until the
  process ends, whatever region is current: no region is charged, no cap
  can be passed, and the answer may leave any region.

  | answer | home |
  |---|---|
  | every `List` answer, its elements' bytes included: `env_args`, `env_args_bytes`, `env_vars`, `fs_read_dir`, `fs_read_dir_entries`, `fs_read_bytes`, `fs_read_chunk`, `fs_read_at`, `fs_read_link`, … | the current region |
  | the `str` answers of `env_arg0`, `env_get`, `fs_read_text`, `net_read`, `os_cwd`, `os_hostname`, `os_term_pty_name` and `str_from_utf8` | the current region |
  | the `str` answers of `fs_read`, `fs_realpath`, `json_get`, `json_type`, `os_arch`, `os_exe`, `os_name`, `os_signal_text`, `read_line` | the process root |

  `os_error_text` is the one exception to the pairing: its bytes are in
  the root and charge nothing, and an answer kept past the region it was
  asked in is refused all the same. A failure places nothing, and neither
  does an empty text from `env_get` or `fs_read_text`. The
  ledger's units stay each tier's own (`[mem.region.account.1]`). The
  published entries of the ABI chapter (`[abi.native.host]`) state their
  own homes. In particular, the published `__wolf_rt_host1_fs_read_text`
  still places its answer in the process root; the Wolf-language
  `fs_read_text` places its answer in the current region. Witnesses:
  `region_env_get_charged.lu` and `region_fs_read_text_charged.lu`, and the storage rows of
  `crates/wolf_driver/tests/host_entries_abi.rs` (`env_args`,
  `fs_read_text`), `corpus/memory/byte_producers_ledger.lu` (the byte
  reads), `region_net_read_charged.lu`, `region_os_cwd_charged.lu` and
  `region_os_hostname_charged.lu`. (Written 2026-12-25,
  wolf-lang#1499: the homes were stated only in `[mem.region.escape]`'s
  dated records, two of which listed `env_args`, `env_vars` and
  `fs_read_dir`'s names in the root, where no release since 0.2.14 had
  put them.)

### Intra-region freedom `[mem.region.intra]`

- `[mem.region.intra.1]` Within one region, references are unrestricted:
  cycles, back-edges, intrusive structures are safe. Nothing dangles while
  the region lives.
- `[mem.region.intra.2]` A region dies as a unit: when a region is freed
  (sugar-block exit, or the end of a region value), every allocation in
  it is freed **wholesale**. Per-allocation frees do not exist in safe
  code. Memory that C allocated is in no region
  (`[abi.c.import.own]`), so no region's end frees it.
  **A region value is freed no earlier than the last use of the
  region or of data in it, and no later than the end of the scope of the
  binding that owns it**, on every path of control that leaves that scope,
  after the scope's `defer`s. One binding owns a region value at a time.
  `let r = region(…)`, a call that returns a region and a receive make
  their binding the owner. A move, a `return` or a send makes the next
  holder the owner, and the binding the region left frees nothing.
  **A parameter without a mode owns nothing**: the region is lent for the
  call and stays the caller's, so to return, send, freeze or rebind it
  would give it a second owner, and is E1002. That is stricter than
  `[mem.tier0.mode.read]`'s rule for other values, and it holds in a
  `spawn proc` entry too, because the same function can be called
  directly. A region passed to such a parameter by `spawn proc` belongs to
  the proc and is freed at its exit. A region that reaches no owner is
  freed at once: a result nobody binds, one bound to `_`, and one whose
  send failed. One passed to a call as a temporary (`f(make())`) is freed
  when the call ends. A frozen region is never freed
  (`[mem.region.freeze.1]`), and an implementation may also keep a region
  that only some paths of its scope freeze. (Added 2026-12-25 for
  wolf-lang#1092: the clause said "last use", which no engine did, and
  native and release never freed a region value. Witnesses
  `crates/wolf_driver/tests/fixtures/region_value/`.)

### Escape `[mem.region.escape]`

- `[mem.region.escape]` A value whose allocation site lies in a region
  must not outlive that region: it is E1010 (dynamically `region-fault`,
  `[conf.trap.map]`) for such a value to be the block's own value, to be
  returned from the frame that owns the region, sent on a channel
  (`[conc.chan.payload]`), stored into module state, or held by a
  binding declared outside the region's block. The sites are
  `[mem.model.alloc]`'s — struct and enum literals (of a type that
  reaches storage, `[mem.region.scalar]`), container
  constructors and their growth, closures, non-`Copy` call results —
  **and every built `str`**: `s + u`, `s += u` (`[type.str.concat]`) and
  an interpolation with at least one hole. A built `str` is an
  allocation in the ambient region of the building expression
  (`[mem.region.create.3]`) — never in an operand's region; the
  operands' bytes are copied, not shared. A `str` is `Copy` — its
  two-word view copies freely — but the bytes it views live where they
  were built, so a `str` read from a binding carries that binding's
  sites out with it. A binding carries the sites of the value it is
  bound from: a `let` or `var` pattern's binding, a `for` binding, and a
  `match` arm's binding, whether the scrutinee is a place, a temporary
  or a call's result; as for a `let` pattern, every binding of a value
  carries all of its sites (wolf-lang#1334: a `match` on a value that
  was not a place carried none, and a region's value left its block
  through it unrefused). An `else |e|` handler's binding is the error's
  payload: it carries the sites the payload may share, and where a
  callee built the payload in a region, the site of that call's result
  there; a payload whose bytes are static carries none (wolf-lang#1334:
  it carried none at all, and a region's payload left its block through
  it unrefused). A literal's bytes are static and a literal is no
  site; a slice and every `[mem.str.view]` product allocate nothing.
  The ambient region of a `spawn proc` entry's body is the proc's own,
  not its spawner's (`[mem.region.proc]`).
  **Data in a region value is held to the region's owner**
  (`[mem.region.intra.2]`), wherever the region was made. Data read after
  the region moved on and its new owner ended is E1010, as is data read
  after the region was sent; data read while the new owner is still in
  scope is accepted. The value of a block, an `if` arm or a `match` arm
  may not live in a region value bound inside it. **An operand waits for
  the ones after it** (`[mem.model.order]`): the arguments of a call, its
  receiver, the two sides of an operator, the parts of a literal and the
  holes of an interpolation are used together, once the last is evaluated.
  So a later operand that ends the region an earlier one lives in is
  E1010 at the earlier one, `at(xs, { let q = move r; 0 })`, whether that
  one has a name or not. A number already read out of the region is no
  data of it. A list waits for the endpoints of its slice
  (`[mem.list.slice]`), a closure for the arguments it is called with, and
  a value being stored for the index it is stored at. **Every later use
  counts, a write as much as a read**: `xs[0] = 5` after the region ended
  is E1010, and only a whole new value for `xs` is not. A `match` guard
  runs before the arms below it are tested, a `defer` after its block's
  value is made, and a loop's body before the next turn reads the
  iterable, so a region one of these ends is gone for what follows. A
  closure is used when it is called, and calling it uses what it captured,
  under any name and inside any value; `s.bytes()` read in place
  (`[mem.str.view.lend]`) is a use of `s`. (Added 2026-12-25 for
  wolf-lang#1092: all of these were accepted, and were harmless on native
  only because the region was never freed.)
  **What a callee builds in a region it was passed lives in the caller's
  argument**, not in the region current at the call: `fn make_in(r: region)
  -> List[int] { in r { … } }` answers a list in `r`, so `xs = make_in(a)`
  holds data of `a`, and `xs` must not outlive `a`. The same holds for what
  such a callee leaves in a `mut` argument and for an error's payload. The
  checker reads which of the three a callee does from the callee's body, so
  a callee that uses the region as scratch and lets nothing of it out is
  unaffected. **A callee whose body the checker cannot see, a fn value or
  a trait's method, is taken to do all three.** That can refuse a correct
  program: called that way, a function that only uses the region as
  scratch is E1010 when its result, its `mut` argument or its error's
  payload can hold storage and outlives the region. Calling the function
  by its name is accepted. Data let out of a region temporary
  (`make_in(fresh())`) is refused at the call, where that region ends.
  (Added 2026-12-25 for wolf-lang#1505: such a value was taken to live in
  the region current at the call, so it outlived its region unrefused and
  native and release read freed storage. Witnesses
  `crates/wolf_driver/tests/fixtures/region_param/`.)
  (Extended 2026-09-12 by wolf-lang#373 for wolf-lang#321, both halves one step
  out from #310. **First**, the site list is not only the operators:
  it is **every `str`-producing builtin that materializes** — `upper`,
  `lower`, `repeat` and `replace` build fresh bytes in the ambient
  region, and so does the free producer `str_from_utf8`, whose error
  row is why asking "is the result `str`" did not find it; each is a
  site exactly as `+` is. The other side of
  `[mem.str.view]` is unchanged and allocates nothing: `trim`,
  `trim_start`, `trim_end`, `get`, `strip_prefix`, `strip_suffix`, the
  byte view, and the pieces of `split`/`words`/`lines`. The mem tier
  minted a call result only for a non-`Copy` return, and a `str` is
  `Copy`, so `region scratch { let s = "re".repeat(2); s }` returned
  `rere` from freed bytes with no diagnostic on either tier. **Second**,
  a `str` read carries its place's sites through a **projection**, not
  only out of a whole local: `d.title` out of a region-local `Doc` was
  site-free because a `Copy` field read flows none — the rule that
  rightly stops an `int` field from pinning its parent's region, and is
  wrong for a `str` whose bytes live in that region. **The cost,
  stated.** The rules themselves cost nothing at run time on either
  tier: they are refusals, and the builtins they name were already
  allocating — what changes is that the bytes are now attributed, so a
  region holding only string work stops being called empty by W1001.
  The repair: hoisting the build out of the block is free, and so is
  `copy` — the first rung of the ladder — which for a `str` shares the
  bytes rather than materializing them (`[mem.tier0.move.3]`: "a
  `str`'s bytes are immutable and the copy shares them"). So `copy`
  repairs what crosses between regions that both outlive the use —
  E1004's cross-parameter-region store, below — and is no repair for
  bytes built inside the region, whose sites it carries.
  (Amended 2026-10-03, ruled share, by wolf-lang#559: this sentence said
  `copy` "materializes the bytes into the ambient region, one
  allocation and one copy of the value's length". No machine ever did
  — native, release and lupin share, and wolf-lang#547 made the mem tier carry
  the shared bytes' sites — and the mem clause said "shares them"; the
  two readings refuse the same region escapes and differ only on when
  E1004 fires, so the clause and the machines stand and the sentence
  moved.) The second half is also deliberately **conservative rather
  than precise**: there is no per-field site tracking, so a field read
  carries the parent's whole site set and a literal-initialized field
  (`region scratch { let d = Doc { title: "static" }; d.title }`) is
  refused too, though its bytes are static. Never unsound, sometimes
  strict; per-field attribution is the debt that would make it exact.
  Measured before it landed: over `corpus/`, wolf-std's 50 module
  entries and lobo's whole source, the first half moved **zero** rows
  and the second moved **one** — lobo's `acc.addr = pl.pt.authority`,
  an E1004 cross-parameter-region field store, which
  `[mem.region.edge]`'s field-store arm rules an error and whose repair
  is the one-word `copy`. Witnesses
  `corpus/memory/region_str_repeat_return.lu` and
  `corpus/memory/region_str_field_return.lu`.)
  (Extended 2026-09-17 by wolf-lang#422 for wolf-lang#392. **A `[mem.str.view]`
  product carries its receiver's sites.** The clause said "a slice and
  every `[mem.str.view]` product allocate nothing" and `[mem.str.view]`
  said every yielded `str` "is a subslice of the receiver's own
  storage"; read together as "allocates nothing, so no site", a view of
  a region-built `str` escaped clean:
  `region scratch { let s = "  re" + "gions  "; s.trim() }` returned a
  view into bytes the region had already freed, `exit(0)` on all three
  lanes, printing correctly only because the arena had not been reused.
  **Allocating nothing and pointing nowhere are different properties.**
  "Allocates nothing" governs the ACCOUNT — it is why a view charges
  zero and why `for w in s.words()` is legal under `#[noalloc]` — and
  it says nothing about WHERE the bytes a view names live. They live
  exactly where the receiver's live, because the view IS a subslice of
  the receiver's own storage. So a view product carries its receiver's
  sites, the same way "a `str` read from a binding carries that
  binding's sites out with it", and the shape above is E1010. What
  decides it is the asymmetry: `s` itself leaving was already E1010
  (`region_str_concat_return.lu`) while `s.trim()` — the same bytes,
  one word narrower — left clean, and it is not the refusal that is
  wrong. Only the RECEIVER's sites flow: `s.strip_prefix(p)` is a
  subslice of `s` and never of `p`, so the needle's sites do not
  attach. The family is `trim`/`trim_start`/`trim_end`, `get`,
  `strip_prefix`/`strip_suffix` and the pieces of
  `split`/`words`/`lines`; `bytes()` is deliberately excluded, because
  `[mem.str.view.lend]` materializes a real `List[byte]` copy in
  exactly the positions that would escape, and pinning the receiver's
  region on it would refuse programs that copy and are safe. A view of
  a LITERAL stays site-free: static bytes, no site. **The cost,
  stated.** Nothing at run time on either tier — this is a refusal, and
  no lane emits an instruction for it; `[mem.str.view]`'s allocation
  commitment is unchanged, a view still allocates nothing and still
  charges zero. The repair is to hoist the build out of the block.
  `copy` of the view is not one: it shares the receiver's bytes
  (`[mem.tier0.move.3]`) and carries their sites (amended 2026-10-03,
  ruled share, by wolf-lang#559; this sentence said `copy` "materializes
  the bytes into the ambient region", which no machine did). Measured before it
  landed, pre-fix binary against post: over `corpus/` (670 files),
  wolf-std (51 module entries, 419 test and 780 upstream files), lobo
  (151) and boreutils (61) — 23,722 `.lu` files in all, every one of
  them answering with a verdict — **zero rows moved**, and wolf-lang's
  own suite stayed at 2,305 tests green.
  Witnesses `corpus/memory/region_str_view_return.lu` and its legal
  companion `corpus/memory/region_str_view_inside.lu`. **lupin
  follows since 0.1.45** (wolffe-lang/wolf-interp#126, wolf-interp#172): it traps
  `region-fault` at the escape, the dynamic counterpart of the refusal,
  where 0.1.37 through 0.1.44 ran the refused shape to `exit(0)`.)
  (Extended 2026-10-03 by wolf-lang#547 for wolf-lang#540. **A `for` binding
  carries its iterable's sites.** wolf-lang#422 named "the pieces of
  `split`/`words`/`lines`" and the compiler refused a piece reached by
  index (`s.split(",")[0]`), but a piece bound by a `for` over the same
  call carried no site at all: `for w in s.words() { last = w }` handed
  `last` out of the region, `exit(0)` from freed bytes on all three
  lanes, while lupin traps `region-fault`. A loop binding is read out
  of its iterable exactly as `xs[i]` is, so it carries what `xs[i]`
  carries: a place's sites, or a value's — and a piece carries its
  receiver's. Two sites are not where an element's bytes live, and
  neither attaches: the `List` a `split`/`words`/`lines` call allocates
  ("the LIST is, never the strings inside it" — so the pieces of a
  literal, of a parameter, or of a `str` built outside the region
  still leave freely), and a channel's own allocation, whose payloads
  `[conc.chan.payload]` already refuses to let out of a region. A
  binding of a scalar type carries nothing, as a `Copy` field read
  carries nothing. The rule is not about views alone: `for w in mk()`,
  where `mk` builds a `List[str]` in its caller's region, binds strings
  whose bytes live there, and holding one past the region is the same
  E1010. **The cost, stated.** Nothing at run time on any tier — a
  refusal. The repair is to hoist the build out of the block. `copy` is
  not a repair for a `str`: "a `str`'s bytes are immutable and the copy
  shares them" (`[mem.tier0.move.3]`), and native and release lower
  `copy s` as `s`, so `copy w` names the receiver's bytes and carries
  its sites as `w` does — and so does `copy s` of a region-built `s`,
  which the mem tier had let leave site-free
  (`region_str_copy_return.lu`; lupin traps it). A parameter's
  pseudo-site does not ride a `copy`: a parameter's bytes outlive the
  frame and can escape no region in it, and E1004's fix-it keeps its
  meaning (lobo's `acc.addr = copy pl.pt.authority`, wolf-lang#373's one
  moved row, still compiles). wolf-lang#373's and wolf-lang#422's
  sentences that `copy` "materializes the bytes into the ambient
  region" disagreed with that clause and with the lowering; the ruling
  (share) amended them to match, with no code change (wolf-lang#559).
  Measured before it landed, trunk binary against head: boreutils' 54
  binaries and lobo's two build byte-identical with no diagnostic, and
  wolf-std's `std-test` answers as it did. Witnesses
  `corpus/memory/region_str_view_for_*.lu`,
  `region_str_list_for_held.lu`, `region_str_copy_return.lu`, and the
  legal companion
  `region_str_view_for_inside.lu`.)
  (Extended 2026-10-07 by `647b4d1` for wolf-lang#618. **A call's `str`
  result is a site.** The site list says "non-`Copy` call results",
  and wolf-lang#373 added the materializing builtins by name; a call to a
  DECLARED fn — a module or std fn, an impl method, a fn value, a
  nested fn — whose result is a `str` was neither, because `str` is
  `Copy`. But the callee builds where its caller decides
  (`[mem.region.create.3]`), so `build(i)` called inside
  `region scratch { }` builds its bytes in `scratch`, and
  `region scratch { out = build(7) }` handed `out` freed bytes on
  checked, native and release (`ZZZZZZZZ0` and NUL bytes under a
  region that reused the chunk) while lupin traps `region-fault`.
  So such a call is a site in the ambient region of the call, exactly
  as a non-`Copy` result is, and it also carries every argument's and
  the receiver's sites, because the callee may hand back a view of
  bytes they name (`fn title_of(d: Doc) -> str { d.title }`). The
  builtins keep their own rules: the `[mem.str.view]` family carries
  the receiver, the materializing producers are sites, a container
  method answering an element (`xs.last()`, `m.get(k)`) carries the
  receiver as `xs[i]` does, and a host builtin's `str` is no site,
  because the runtime places it in the process root or static data.
  **One precision rule:** a declared fn whose every result — its
  tail and every `return` — is a string literal, an `if`/`match` or
  block of such, or a call to such a fn, answers static bytes, and
  its call is no site (boreutils' `bore.io_error()`, held past a
  `region pass` in `cat`, is the measured case). **The cost,
  stated.** Nothing at run time on any tier — a refusal. What is
  refused that lupin runs: a fn that returns a parameter's bytes
  (`fn pick(a: str, b: str) -> str`) called inside a region and held
  past it; never unsound, sometimes strict. The repair is to make the
  call outside the region or to copy the result out of it with
  `copy region { }` (below). Measured before it landed, trunk compiler
  against head, both tiers: boreutils' 27 utilities, lobo, wolf-std's
  423 test files and pelt build with the same verdicts, diagnostics
  and byte-identical binaries. Witnesses
  `corpus/memory/region_str_call_*.lu`,
  `region_str_elem_call_held.lu`, and the legal companions
  `region_str_call_static.lu` and `region_str_call_inside.lu`.)
  (Extended 2026-10-10 by wolf-lang#668 for wolf-lang#374, the net half.
  **`net_read` is a site.** `647b4d1` left a host builtin's `str` no site
  "because the runtime places it in the process root or static data",
  and for `net_read` that placement was the defect: a server that read
  each request inside a region of its own kept every request's bytes
  for the life of the process, because the root gives nothing back
  (lobo with its workaround taken out: 17 MB over 4,000 keepalive
  requests). `net_read`'s bytes are now built in the ambient region
  like every other materialization (`[mem.region.create.3]`), and so
  the call is a site exactly as `str_from_utf8` is — by name, because
  its row (`str ! {closed, timeout, utf8, io}`) hides it from "is the
  result `str`". The order is #374's and it is not optional: the site
  first, then the bytes; the other way round, the programs that leaked
  would read freed memory instead. At the time, the remaining host
  producers — `fs_read_text`, `fs_read`, `read_line`, `env_get`, and
  the json accessors — still placed their bytes in the root and were no site
  (corrected 2026-12-25, wolf-lang#1499: this list also named
  `fs_read_dir`'s names and the argument family, whose lists were in the
  ambient region already; `[mem.region.host]` is the whole table).
  **The cost, stated.** Nothing at run time but where the copy lands;
  the checked machine charges `net_read`'s bytes to the ambient region's
  ledger as the native tiers do, so a `cap:` breach on a `net_read` traps
  on all three. Measured before
  it landed, trunk compiler against head: boreutils' 28 utilities, lobo
  and its 28 serve tests, pelt, wolf-std's 433 test files and the
  book's 357 samples and exercises build with the same verdicts and
  the same diagnostics — no site newly refused. Witnesses
  `corpus/memory/region_net_read_return.lu` and
  `region_net_read_charged.lu`.)
  (Extended 2026-10-21 by wolf-lang#848 for wolf-lang#834. **`os_cwd` is a
  site.** It was one of wolf-lang#668's "environment and argument family" — a
  host producer whose bytes the runtime placed in the process root — and
  that placement was the defect pelt#44 measured: a shell that asked
  the working directory's name every turn inside a region of its own
  kept every answer, 48 B a call for a 39-byte directory (the name
  rounded up to the root arena's 16-byte step; 32 B for a 28-byte one),
  native and release alike, where a string of the same length built by
  interpolation in the same region kept nothing. `os_cwd`'s bytes are
  now built in the ambient region like every other materialization
  (`[mem.region.create.3]`), and so the call is a site exactly as
  `net_read` is — by name, because its row (`str ! {io}`) hides it from
  "is the result `str`" — in #374's order: the site first, then the
  bytes. The other `str` producers of that record (`env_get`, `os_exe`,
  `fs_read_text`, `fs_read`, `read_line`, `fs_realpath`, the json
  accessors) still placed their bytes in the root at the time and were
  not sites. The current inventory is in `[mem.region.host]`.
  **The cost, stated.** Nothing at run time but where the copy lands;
  the checked machine charges the name to the ambient region's ledger as
  the native tiers do, so a `cap:` breach on it traps on all three.
  Measured before it landed, the published 0.2.34 against the head's
  dist build: every entry of the org's trees that reaches `os_cwd` —
  pelt's 4 entries, boreutils' 56, yew's 58 and lobo's 84, built as they
  stand (131 compile on both; 70 of lobo's tests and one pelt module
  refuse identically outside their package) and lobo's 139 directive
  tests staged as its corpus runner stages them (34 call `os_cwd`) —
  build with the same verdicts and the same diagnostics, 0 of 341
  differing: no site newly refused (wolf-std's one caller,
  `std/env/env.lu`'s `cwd`, returns the answer from no region). Measured
  after: pelt#44's `cwdregion` keeps 0 B a turn on both tiers
  (`crates/wolf_driver/tests/cwd_region_lanes.rs`, 4 B the bound; 79 B a
  turn for a 67-byte directory at the gate commit). Witnesses
  `corpus/memory/region_os_cwd_return.lu` and
  `region_os_cwd_charged.lu`; lupin 0.1.55 runs the first to `exit(0)`
  and reads `charged false` on the second, the old placement
  (wolf-interp owes both).)
  (Extended 2026-10-10 by wolf-lang#666 for wolf-lang#660; ruled A (#64), 2026-10-11. **What
  a call can keep, it is taken to keep.** `in r { … }` sets the
  current region, so it decides where the callee ALLOCATES
  (`[mem.region.create.3]`); it does not move an argument, whose bytes
  stay in the region that built them. And a callee may keep an
  argument past its return without being refused anywhere: a store
  through a container index or a `push` lends
  (`[mem.region.edge.elem]`), and `l.last = copy s` on a `str` shares
  the bytes (`[mem.tier0.move.3]`) — in the callee both are parameters,
  whose regions it cannot compare. So
  `region pass { let s = "built {n}"; in st { keep(mut l, s) } }`, with
  `l` living in `st`, left `l` naming bytes in `pass`: native and
  release printed the chunk the next region reused, the checked machine
  stale bytes, and lupin traps `region-fault`. The rule, read off the
  call's SIGNATURE and never the callee's body (so a fn value, a trait
  method, a generic and a callee in another package answer alike):
  every `mut` argument, the `mut` receiver included, **shares the
  bytes** of every other argument and of the receiver that can reach
  it — an argument declared `take` or `mut`, whose heap values the
  callee may move, always; an argument passed by `read` when its type
  can name bytes a read can share (a `str`, a fn value and what it
  captured, a type parameter, a trait object, or a container or
  aggregate reaching one) and the `mut` argument's type can name such
  bytes too. A non-`Copy` result, and a declared call's `str` result,
  share the `read` arguments' bytes the same way (the `take` and `mut`
  ones already rode a non-`Copy` result). A builtin container method
  keeps exactly its storing parameter (`push`'s value, `Pool.init`'s),
  and its result is drawn from its receiver alone (`m.pairs()`,
  `xs.pop()`). Not shared: a scalar; a `List[byte]` or any value that
  reaches no `str`, passed by `read` — the callee can only copy it, and
  the copy is a fresh allocation where the callee allocates; anything
  into a `mut` argument whose type can name no bytes (an `int`, a
  struct of scalars, a `List[int]`); a parameter's own bytes, which
  outlive the frame. **Shared is not placed.** A value that shares
  bytes with a site is not allocated there and embeds nothing allocated
  there, so no store asks it to be co-located with that site
  (`[mem.region.edge]` rules where a value is PLACED: a list built in a
  region block that holds strings from a longer-lived region is still
  stored into a struct built in the block), and no write, freeze or
  promotion fact reads it; what it may not do is OUTLIVE the site's
  region, so every arm of this clause — the block's value, a return, a
  send, module state, a binding declared outside the block — reads
  shared bytes exactly as it reads the sites a value holds. The same
  reading closes two doors that need no call: **a `copy` of a
  non-`Copy` value shares every `str` the original reaches**
  (`[mem.tier0.move.3]` says so of a `str`, and it holds at every
  depth: `in st { out = copy d }` handed `out.title` bytes in the block
  `d` was built in), and so does the copy a plain index store makes
  (`xs[i] = d`, `[mem.region.edge.elem]`). (Narrowed 2026-10-22 by
  wolf-lang#859: a `copy` written AT A STORE INTO AN OUTER VALUE is the
  materializing copy, made in the outer value's region
  (`[mem.region.outer-write]`), so that very witness — `o` declared
  under `in st { }`, `o = copy d` inside `pass` — re-makes the title's
  bytes in `st` and runs; `region_copy_shares_str.lu` is its run row
  now. A `copy` in any other position still shares.) And **a `Map` store keeps
  its key**: `m[k] = v` may insert, the map then holds `k`, and a `str`
  key's bytes are shared, so the map shares the bytes its key names —
  as it shares an argument a callee may store. This one never needed
  `in`: `region pass { let s = "built {n}"; m[s] = 1 }` with `m`
  declared outside was accepted, and on native and release
  `m[k] else 0` answered `0` for the key just stored once the next
  region reused the chunk (the value side, `m["k"] = s`, was E1004 all
  along). The diagnostic is E1010 at
  the argument, naming the callee, the argument whose bytes flow, the
  `mut` argument that outlives them and the region; for a `str`
  argument it offers the one edit that is sound at the call —
  `"{s}"`, an interpolation, which materializes the bytes in the
  current region, the one the callee allocates in. The other repairs:
  build the value outside the region block, or let the block's own
  value leave with `copy region { … }` and make the call after it
  (`[mem.region.copyout]`). **The cost, stated.** Nothing at run time
  on any tier — a refusal; no accepted program's code changes
  (measured: byte-identical binaries below). What is refused that
  would have run correctly: a call under `in r { }` that hands a
  region-built `str` to a callee which only READS it, beside a `mut`
  argument that could have held it (`fn count(mut l: Log, s: str)
  { l.seq += s.len }`) — never unsound, sometimes strict, and the
  `"{s}"` edit or a scalar argument (`s.len`) repairs it; a summary of
  what each callee keeps would make it exact for a direct call to a
  fn in the same package, and is the debt. Without `in`, nothing new
  is refused: the call's own site already pinned every `mut` argument
  to the current region. Measured before it landed, trunk `a027b643`
  against head at the memory check (`conform-run --phase=mem`): every
  `.lu` file of wolf-std, boreutils, lobo `c9eff15`, pelt, pax, muzzle
  and the book (1,156 files, 868 of them reaching the check) and
  lobo's 120 staged tests — **zero rows moved**; lobo (26 `in life
  { }` blocks in its entry), boreutils' 28 utilities and pelt
  build byte-identical binaries on both tiers. The first cut of the
  rule, which made a kept argument a site the `mut` argument HELD,
  moved five: wolf-book's `pargrep` and three exercises (a list of
  longer-lived strings embedded in a struct built in a `freeze region
  { }`) and lobo's reload (`conf: copy gens[ci].conf` inside `region
  rload`), all sound and all E1004 — which is why shared bytes are not
  placed. Not covered, filed: a callee that SENDS its argument on a
  channel it was handed (wolf-lang#665), and a `mut` argument that is
  module state (the raw tier answers for a module `var`). lupin runs
  five `List` shapes and the `Map` key to `exit(0)` on stale bytes
  (wolffe-lang/wolf-interp#232) and traps the rest. Witnesses
  `corpus/memory/region_kept_arg_*.lu`, `region_kept_result_*.lu`,
  `region_copy_shares_str.lu`, `region_copy_index_store.lu`, and the
  legal companion `region_kept_arg_legal.lu`.)
  (Extended 2026-10-11 by wolf-lang#697 for wolf-lang#665; ruled A (#66), 2026-10-11. The
  channel door the paragraph above left open is closed in
  `[conc.chan.payload]`, by that clause's own frame rule carried
  through the call and not by shared bytes: a callee handed a channel
  that can carry bytes may send any argument on it, or a value it
  builds in its caller's current region, so each such argument and the
  call's own site are demanded to outlive the frame as a sent payload
  is — "sent on a channel" is this clause's arm, reached through a
  call. A channel has no binding whose lifetime bounds its receiver's,
  which is why it is not a `mut` argument that shares. Witnesses
  `corpus/conc/chan_sent_arg_*.lu`.)
  (Ruled 2026-09-11 by wolf-lang#322 for wolf-lang#310: `region scratch { let s
  = "re" + "gions"; s }` returned from a function printed `regions`
  from freed bytes on wolf 0.2.10 and lupin 0.1.31 alike, with a W1001
  saying the region never allocates, while the same block with a
  `List[int]()` was E1010 all along — the escape rule saw the list and
  not the `str`. Witnesses `corpus/memory/region_str_concat_return.lu`
  and `region_str_concat_send.lu`.)
- `[mem.region.scalar]` **A value whose type reaches no storage names
  no region.** (wolf-lang#824, wolf-lang#816, #801 and #822's first finding;
  yew `docs/MAP.md` G18, G28.) A type **reaches no storage** when it is
  a scalar — an integer type, `wrapping[T]`, a float, `bool`, `char`,
  `byte` — or unit, or an adapter of one (`[mem.tier0.move.3]`), or a
  tuple, struct, enum or row all of whose fields and payloads reach no
  storage, transitively. A `str` reaches storage (its bytes live where
  they were built), and so do a container, a closure, a fn value, a
  handle, a region, a `shared` cell and a type parameter. A value of
  such a type is its own inline words on every machine — the compiling
  tiers keep it in registers or the frame, the checked machine as a
  value — so no region holds it and none can free it. It is no site
  for this section: built inside a region block and bound outside it,
  returned, stored into another parameter's region
  (`[mem.region.edge]`'s field store), passed `mut` to a call made
  inside a region (the callee may replace its words, never with
  storage), bound by a `for` over a region's `List` of them, or read
  out of a frozen region (the binding holds a copy of the words, never
  the region's data, so `[mem.region.freeze.1]` has nothing of it to
  keep immutable), it ties itself to no region: no E1010, E1004 or
  E1012 is about it. A struct with one `str` or `List` field keeps
  every rule. W1001's account is unchanged: a struct literal inside a
  region still counts as the region's work. **`copy e` of a non-place**
  — a call's result, a block — is the same fresh value in the ambient
  region a place's copy is (`[mem.tier0.move.3]`; the native tiers
  always made it so), sharing only the `str` bytes it reaches: so
  `copy`, E1004's own fix-it, repairs a call's result too (`sh.bag =
  copy fill(mut t)`). **What it replaced:** every struct and enum
  literal was a site and every non-`Copy` `mut` argument gained the
  call's ambient site, whatever the type held, so `bump(mut g)` of a
  one-`int` RNG state inside a region was E1010 (yew's fuzzers threaded
  the state functionally instead), a `Snap` of two `int`s assigned past
  a region was E1010 while the tuple `(1, 2)` crossed freely, and `m.s
  = copy g(mut t)` was E1004 "from `t`'s region" — a `copy` of a
  non-place passed its operand's sites through. **The cost, stated:**
  none at run time; refusals removed. **lupin** 0.1.54 and 0.1.55 run the `mut`
  shapes and the copied call result, and trap `region-fault` on the
  literal, binding, enum, `for`, `take`-store and frozen-write shapes:
  those are the pre-mirror answers. From 0.1.56, lupin implements this
  clause (wolf-interp#276, wolf-interp#271): the scalar-only shapes run, while
  storage keeps its region and its faults. Witnesses
  `corpus/memory/region_scalar_value.lu`, `region_scalar_mut.lu`,
  `region_scalar_store.lu`, `region_scalar_freeze.lu`, and what is
  still refused: `region_scalar_list_store.lu` (E1004),
  `region_scalar_str_escape.lu` and `region_scalar_list_mut.lu`
  (E1010). The rows that had used a scalar-only struct as a stand-in
  for region data (`region_conflict_params.lu`,
  `region_escape_local.lu`, `region_freeze_write.lu`) hold a `List`
  now. **Measured before it landed** (the 16-cpu Linux host, trunk `808ce11a` against
  the head, `conform-run --json --phase=mem` over every `.lu` file of
  boreutils, lobo, pelt, wolf-std and yew at their 2026-10-20 trunks,
  1,013 files): two verdicts moved, yew's `distinct-copy` and
  `region-copy` witnesses, from refused to accepted; no other verdict,
  diagnostic or warning moved.
- `[mem.region.outer-write]` **A write into an outer value keeps
  nothing of the block when the stored value names no region or is
  written `copy`.** (wolf-lang#859, wolf-lang#839, #856, #821, #844; ruled
  2026-10-22 in these words: "if we've hit the same wall twice
  in real projects, maybe it's time for the language adjustment".)
  The wall: a loop whose turn builds temporaries cannot open a
  `region` block per turn when the turn also writes to something
  long-lived — an editor's window and cursor set (yew#16: 337 B kept
  a typed key, 631 B a line move, ~63 MB over a 100,000-key session,
  where C yew is flat), a directory walk's output writer (aspen#4:
  59.9–157.6 MB on a 100,000-file tree against C aspen's 2.6–18.7) —
  because the block refused every write into a value living outside
  it, and `copy` was no repair (the copy landed in the dying region
  and, for a `str`, shared the bytes). Inside a `region` or `in` block,
  a write into an OUTER value — a field store or whole assignment to a
  binding declared before the block opened, a store through a `mut`
  parameter (always outer: its storage is the caller's), a `push`, an
  index store or a `Map` store into such a container — is admitted
  when the stored value **names no region** (`[mem.region.scalar]`; a
  literal's bytes are static and name none either) or is written
  **`copy e` at the store**. `copy` in that position is the
  **materializing** copy `copy region { }` makes
  (`[mem.region.copyout]`: every `str` reached has its bytes re-made,
  every `List` and `Map` gets a fresh buffer, structs, tuples, enums
  and rows are rebuilt around their copied parts — not the ruled
  sharing copy, which is the one for every other position), made in
  the **outer value's region**, never the block's: for a container
  store — a `push`, an index or `Map` store (the key included, since a
  map keeps its key, wolf-lang#666), a `List` or `Map` field or binding
  replaced — the container's OWN region, the one its header remembers
  and its growth already uses (`[mem.region.create.3]`'s birth region,
  `fa1ede7`); for any other store, the region that was **ambient where the
  outer binding was declared** — a parameter's is the function's entry
  ambient, the caller's current region, which the caller's own call
  site keeps longer-lived than the argument (below). A container's
  growth inside the block is its own region's too, never the block's:
  a `byte` pushed into an outer `List[byte]` was E1010 before this
  clause ("even a byte push", aspen#4 §6.8) because the push's receiver
  was modelled as an allocation at the push site, where the runtime
  had grown the list in its birth region since `fa1ede7`. Every other store
  from inside the block into an outer value is refused as before — a
  plain `str` push or index store shares the block's bytes (E1010), a
  plain field store of a block-built value is the cross-region field
  store (E1004) — with the report naming the store and the one-word
  repair. A value no copy can make independent (a region value, a fn
  value, a cell, a channel, a handle, a `Pool`, a raw pointer, a trait
  object, a type parameter) is E1010 at the `copy`, naming the part, as
  `copy region { }` refuses it. **A call inside the block passing a
  `mut` argument** (yew's turn is ten such calls; aspen's level
  recurses with the writer) gives the argument the call's region
  (`[mem.region.escape]`, the allocator rule: the callee builds in its caller's
  region, which is the block) **unless the callee's parameter is
  ambient-clean** — proven by the callee's own lowering, over its whole
  body: the parameter's root never holds or shares an allocation
  outside its own region (the generalized region its storage arrived
  in, where its containers grow and the copies aimed at it land) other
  than its own entry storage and the static region's. The callee's
  entry ambient (the caller's region; a `spawn proc` entry's own),
  another parameter's bytes or region (a `take` argument pushed, a
  `str` or fn-value argument stored), a region parameter's region
  (`in keep { }`) and a block's are all the caller's, and the callee
  cannot know that any of them outlives the parameter. A move out of
  the parameter, whole or in part, needs
  no rule of its own: the move checker's exit rule (wolf-lang#467,
  `[mem.tier0.mode.mut]`) makes every moved-out part re-initialized
  before the return, and that store is read like any other — yew's
  take-the-cursor-set-and-give-it-back pattern is clean when what comes
  back is. Under this clause that is exactly: scalar stores; container
  stores of
  scalars or of `copy`s (the container's own region); containers
  replaced by `copy` (the old header's region); calls handing the
  parameter, or a place in it, to an ambient-clean parameter; and the
  mutators that store nothing (`pop`, `clear`, `reset`, `reserve`). A
  flat (non-container) field or whole store of anything else makes it
  unclean — a `copy` there included, since that copy lands in the
  callee's entry ambient, which IS the block when the call is inside
  one. The verdicts are computed once per build over every checked
  body, callee-first; a recursive component starts from the optimistic
  answer and is re-lowered until no verdict moves (aspen's `walk_dir`
  calls itself inside its level). A fn value, a trait method, a C
  call, a host builtin and a callee whose body is not in the build are
  not clean. The diagnostic at the block's end names the callee's
  first keeping store, so the caller knows what to spell. **Why this
  is sound.** A scalar is its own inline words. A materialized copy
  shares no byte with the block: it was made in a region that outlives
  the block, before the free. A container's buffer lives in its birth
  region and so do its elements once copied there. The entry ambient
  of a callee outlives every `mut` parameter's storage because the
  caller's call site pins the argument to its own ambient whenever the
  call sits inside a block (this clause's refusal) — the pin is what
  makes the entry ambient safe, and an ambient-clean parameter never
  needs it because nothing of the entry ambient reaches it — and
  nothing of another argument's either, which the pin also covered
  (wolf-lang#666's `take` and closure rows). A value
  placed by `in r { }` and written from a block is still E1004 (the
  copy lands at the binding's ambient, not in `r`; the placement
  demand conflicts): strict, not unsound. The contract's fourth write
  form, "a captured `mut`", has no instance: a closure borrows its
  captures and a write through one is refused by name. **The cost,
  stated.** Nothing for a program with no such write. A `copy` at an
  outer store pays one deep copy of the value in the outer region —
  proportional to the value, not to the block's work — where before
  the same `copy` (into a `mut` parameter's place, outside any block)
  shared a `str`'s bytes: a byte copy per `str` reached, charged to
  the ledger of the region it lands in on every machine (the checked
  machine charges each `str` its length and each container its slots;
  the native arena its 16-byte-rounded bytes and 32-byte headers). The
  verdict pass lowers a recursive component's members once more per
  verdict that falls (measured over yew's and aspen's trees in wolf-lang#859's
  note). The repair for a refused program is one word at the store, or
  `reset` then pushes into storage the value already owns. **lupin**
  0.1.55 and 0.1.56 share `copy`'s bytes: each traps `region-fault` where a copied
  `str` is read back after its block (`region_outer_write_str_push`,
  `_struct`, `_map`, `_field`), runs the scalar-push, index and clean-call
  rows to the same answer, and resolves neither `reserve` nor `reset`
  (`unsupported`): wolf-interp owes this clause and
  `[type.list.reserve]`/`[type.list.reset]`. Witnesses
  `corpus/memory/region_outer_write_scalar.lu`, `_str_push.lu`,
  `_struct.lu`, `_field.lu`, `_map.lu`, `_index.lu`, `_call.lu`
  (yew's turn, 100,000 turns flat), `_reset.lu` (#821's rebuild),
  `_charged.lu` (the ledger: the copies in the outer region, the
  scratch in the turn's), and the refusals `_refused.lu` (a plain
  `str` push, E1010), `_refused_field.lu` (a plain field store, E1004),
  `_call_refused.lu` (an unclean callee, E1010 naming its store);
  `region_scalar_list_mut.lu` holds an unclean callee now (its `int`
  push, refused by the signature rule alone, is `_call.lu`'s run row),
  and wolf-lang#666's `region_copy_shares_str.lu` — `o = copy d` under
  `in st { }`, `o` declared there — is a run row: that `copy` sits at a
  store into an outer value and materializes the title in `st`.
  Measured before it landed (wolf-lang#859's note §5): the downstream census at
  `--phase=mem` over boreutils, lobo, pelt, wolf-std, yew and aspen,
  and the two witnesses' memory rows before and after.

### Copy-out `[mem.region.copyout]`

- `[mem.region.copyout]` **`copy region name? { … }`** — the region
  block with the `copy` prefix. The block runs exactly as
  `region name? { … }` does (`[mem.region.create.1]`; its region is
  the body's ambient, `[mem.region.create.3]`). At its closing brace,
  while the block's region is still live, the block's VALUE is copied
  into the region that was ambient where the block was entered — a
  deep copy in which every `str` the value reaches has its bytes
  materialized there (not shared, as a plain `copy` of a `str` shares
  them, `[mem.tier0.move.3]`), every `List` and `Map` gets a fresh
  buffer there, and structs, tuples, enums and error rows are rebuilt
  around their copied parts — and only then is the block's region
  freed wholesale (`[mem.region.intra.2]`). The expression's value is
  the copy. Nothing else changes: an outer binding, module state, a
  channel or any other holder of a value built in the block is E1010
  as for the plain block (`[mem.region.escape]`); a `return`, `break`
  or `?` leaving the block hands out no copy and frees the region on
  the way, so a value it carries out of the block is E1010 too. A
  value whose type has a part no copy can make independent of the
  region — a region value, a fn value, a `shared`/`weak` cell, a
  channel, mutex, task scope or proc handle, a `Pool`, a raw pointer,
  a trait object, an unresolved type parameter — is E1010 at the
  block, naming the part. In every other respect the block is
  `region { }`: a name, a strategy and a `cap:` budget are written and
  mean what they mean there, the budget binding the block's own work
  and not the copy, which is charged to the enclosing region.
  **Why this is sound.** The value that leaves is a fresh allocation in
  a region that outlives the block, made before the free; it shares no
  byte with the dying region, so it carries none of the block's sites,
  and the checked machine, native and release all free the region
  after the copy and before the expression's value is used. A raw
  pointer stashed into the block's region and read after the `}` is
  `[mem.ub]` row P4 (`[mem.prov.region]`), as for any freed region.
  **The cost, stated.** One deep copy of the block's value per
  execution, in time and in bytes in the enclosing region —
  proportional to the value, not to the work the block did — paid
  only where the prefix is written; a scalar value costs nothing to
  copy. Nothing changes for any program without the prefix.
  **What it is for, and what it leaves.** A long-running loop — a
  shell's command loop, a server's request loop, a kernel's event
  loop — computes each turn in the block and keeps the turn's result:
  #612's witness (twenty `str`s and a `List` per turn, one `str` kept
  in a map) peaked at 27,784 KB at 20,000 turns and 53,124 KB at 40,000
  with no region, and at 2,940 KB and 3,564 KB with the prefix (native;
  release 27,680 and 53,032 against 2,952 and 3,608), on linux x86-64.
  What still grows is the kept value itself: a superseded result is not
  freed by the region that holds the loop's state (here the process
  root, which frees nothing), about 32 bytes a turn in that witness;
  keeping a scalar, the loop is flat (2,428 and 2,436 KB). pelt's
  command loop, with a simple command's expansion, field splitting and
  pathname expansion computed inside the block in a throwaway copy,
  went from 163,072 KB (an empty directory) or 489,780 KB (24 files) at
  20,000 turns to 34,376 KB in either, on release. Bounding the state's own garbage — compacting it
  into a fresh region and freeing the old — is a separate question.
  The pattern the form asks of an interpreter is compute in the block,
  commit outside it: a `mut` argument passed to a call inside the block
  gains the call's site, so the state is written after the copy,
  not during the work.
  **The spelling, ruled A** (`647b4d1`, 2026-10-07, wolf-lang#612;
  ruled 2026-10-07). The
  problem: a `region` block frees a turn's temporaries, but every way
  to hand its result to longer-lived state is E1010 — rightly, since
  the result's bytes are in the dying region; `copy` inside the block
  allocates in the dying region (and for a `str` shares the bytes,
  as ruled), a `List[byte]` declared outside grows in it, and the
  one way past E1010 that existed was the unsound wolf-lang#618. Three
  designs: (A, implemented) `copy region { … }`: no new token, keyword
  or code; the second prefix that changes what a block's `}` does,
  beside `freeze region { … }`; the copy is the block's VALUE only, so
  a loop that keeps several things returns a struct of them. (B) a
  materializing copy aimed at a named outer region from inside the
  block, `copy v in outer` or `in outer { st.x = v }`: more general
  (several writes, straight into state, mid-block) but it needs a name
  for the region the block was entered from, which the allocator rule leaves
  anonymous, a second meaning for `copy` of a `str` in one position,
  and an outer-region window open inside the block that the antichain
  and edge rules (`[mem.region.multiopen]`, `[mem.region.edge]`) must
  then police. (C) a per-iteration region on a loop
  (`while c region { … }`): sugar that frees each pass but leaves the
  result question exactly where it was (A or B is still needed), and
  fixes a granularity an interpreter does not share (pelt's turn is a
  COMMAND, nested inside loops of the interpreted script, not a wolf
  loop pass). Recommendation A: the smallest surface that is sound by
  construction, implemented on every machine with machinery they
  already had (`freeze region`'s block, `copy`'s deep copy). A
  different spelling of A (`region name copy { }`, a `keep` keyword) is
  a rename of the same rule.
  Witnesses `corpus/memory/region_copyout_*.lu` and the driver gate
  `region_copyout_lanes.rs` (the bounded-memory rows read `VmHWM` at
  20,000 and 40,000 turns, with the no-region control).

### Cross-region edges `[mem.region.edge]`

Edge legality (source stores a reference to target):

| from \ to | same region | child region (iso) | other region | `imm` | Tier-2 cell |
|-----------|-------------|--------------------|--------------|-------|-------------|
| region data | ✅ `[mem.region.intra.1]` | ✅ via owning handle `[mem.region.edge.iso]` | ❌ E1004 | ✅ `[mem.region.edge.imm]` | ✅ (§4 rules) |

- `[mem.region.edge.iso]` A region has **at most one owning edge**
  (parent): the region forest invariant. The owning handle (the region
  value or the iso field holding it) is affine like the region itself.
- `[mem.region.edge.imm]` Frozen (`imm`) data may be referenced from
  anywhere, forever.
- `[mem.region.edge.elem]` A store **through a container index**
  (`m[k] = v`, `xs[i] = v`) LENDS the value: the container's region and
  the value's unify, and two independent parameter regions merging
  there is not an error (wolf-lang#350, wolf-lang#333). The builtin container
  methods already worked this way and never said so — `push`'s value
  parameter is a `read`, and a read is a lend — so
  `fn set_g[K, V](mut m: Map[K, V], k: K, v: V) { m[k] = v }` was E1004
  while its twin `fn push_g[T](mut xs: List[T], v: T) { (mut xs).push(v) }`
  was not: two operations that are one operation to a reader, needing
  different source for the same generic signature, and only one of them
  with a diagnostic explaining itself. The permissive reading is the one
  the whole container surface is already written against, so the index
  store joins it rather than `push` being tightened to meet it. Between
  wolf-lang#366 and #438 the stored `v` had to be the function's own —
  `take v: V` or `copy v` — because a plain store MOVED, so a `read` `v`
  stored into the caller's `m` would still be the caller's too (E1002,
  `[mem.tier0.mode.read]`). A plain store COPIES now (below), the copy
  is the function's own, and a `read` `v` is stored plainly — exactly
  as `push_copies_element.lu`'s `put` line already stores one through
  `push`; `m[k] = take v` on a `read` `v` is E1014, `push(take v)`'s
  answer. The regions merge at the index store exactly as before. A FIELD
  store (`holder.item = item`) keeps its E1004 — that is the one
  annotation Cyclone's measurement says exists — and so does a value
  provably outliving its region (`region tmp { xs[i] = … }`), which is
  a different claim and a different arm. The debt this defers is the
  signature surface for declaring that two parameters share a region,
  which E1004's own note has named as planned from early on and which would
  let both forms say what they mean instead of one of them guessing.

  **The builtin container stores that KEEP their argument** — `push`'s
  value parameter and `Pool.init`'s — read one way, ruled 2026-09-15
  (wolf-lang#385, option 3). A non-`Copy` element passed **plainly** is
  **COPIED into the container**: the stored element and the caller's
  binding are independent values. That is what `[mem.tier0.excl.1]`
  always required and what the implementation did not do — measured at
  v0.2.14, `(mut outs).push(xs)` followed by `(mut xs).push(4)` grew
  BOTH, on the native tiers and on the checked machine alike
  (`outs0=2 xs=2`): two writable paths to one value, no `shared`
  spelled anywhere and no diagnostic, while lupin 0.1.36 copied. Both
  wolf-lang tiers agreed with each other and disagreed with lupin, so
  the differ could not see it either. **`push(take x)` MOVES** the
  element instead: `x` is dead after the call and a later use is E1001,
  with the ladder's usual `copy x` fix-it. This is the one place a
  `read` parameter's call site may spell a mode at all — X1 otherwise
  demands the site's spelling equal the declaration (E1007) — and
  `take` is admitted here because a store is the one read position that
  KEEPS what it was lent. The default is the safe one and the fast path
  is the visible one: handing a value over plainly never destroys it,
  so a newcomer meets no use-after-move where plain code is supposed to
  be safe. **`Copy` elements are unaffected** and stay free — a value
  that reaches no heap storage IS its own copy — and so is a `str`,
  whose bytes are immutable and shared by the copy. **Cost:** exactly
  what `[mem.tier0.move.3]` states for `copy`, paid once per plain push
  of an element that reaches heap storage — one allocation for each
  list or map reached and a byte copy of its buffer, in the ambient
  region — and nothing at all for a scalar, a `str`, or a struct of
  them. A program that wants the old zero-cost handover spells `take`
  and says so. Witnesses `corpus/memory/push_copies_element.lu` and
  `corpus/memory/push_take_moves.lu`.

  **The index store reads the same way** — ruled 2026-09-24
  (wolf-lang#438: "align … follows `push`"), closing the half of #385's
  option 3 that said "`m[k] = v` and `xs[i] = v` read the same way" and
  shipped only for `push`. A non-`Copy` value stored PLAINLY through a
  container index is **COPIED into the container** by
  `[mem.tier0.move.3]`'s rule — the stored element and the binding it
  came from are independent, and the binding is live after the
  statement. `xs[i] = take v` and `m[k] = take v` **MOVE** it instead:
  `v` is dead after the statement and a later use is E1001 with the
  ladder's `copy v` fix-it; `[gram.expr.assign]` admits `take` in
  exactly this position and nowhere else in an assignment. **`Copy`
  elements and `str` are unaffected** and stay free, as for `push`.
  **Cost:** `[mem.tier0.move.3]`'s, paid once per plain store of a
  value that reaches heap storage, and nothing for a scalar, a `str`,
  or a struct of them; a program that wants the old zero-cost handover
  spells `take` and says so. **What moves at the boundary:** a program
  refused because it used `v` after a plain store (E1001 on the
  wolfgang lanes, `trap(use-after-move)` on lupin — wolf-lang#440's table on
  #438, trunk `2f8deb7f`, 0.2.15 and lupin 0.1.37) is accepted, and a
  `read` parameter stored plainly (E1002 under #366) is accepted; no
  printed byte of any program accepted before changes, and no corpus
  row changes verdict (wolf-lang#453: none of the corpus's `fail(E1001)` or
  `fail(E1002)` rows contains an index store). Until the three
  machines land it (wave 47: wolf-lang#456 on the wolfgang lanes, wolf-interp#139 on
  lupin) the ruled witnesses live outside
  this
  repository — `index_store_copies_list`, `index_store_copies_map`,
  `index_store_take_list`, `index_store_take_map`,
  `index_store_read_param` — each with its verdict per machine; they
  become `corpus/memory/index_store_*.lu` with the implementation. The
  `Copy` half holds on every machine today:
  `corpus/memory/index_store_copy_elem.lu`.
- `[mem.region.edge.raw]` Cross-region raw edges exist only in Tier 3 and
  carry §7 obligations.

### Open/close discipline `[mem.region.open]`

- `[mem.region.open.1]` A region is **Open** (mutable) in at most one
  scope at a time; entering `in r { … }` or the sugar block opens it;
  exit closes it (state Suspended). Re-entering a region that is already
  open in the current scope chain (`in a { … }` inside `region a { … }`)
  is **idempotent** — openness is depth-counted, not a violation
  (model-checking repair, 2026-08-09).
- `[mem.region.open.2]` `[mem.region.multiopen]` **Multiple disjoint
  regions may be open simultaneously.** The disjointness obligation
  (repaired 2026-08-09 after a dynamic machine found the original
  wording incoherent): the open set must be an **antichain in the region
  forest** — no open region may be an ancestor (owner, transitively via
  iso edges) of another open region. Distinctness of affine region
  values is *not* sufficient: `[mem.region.edge.iso]` lets one region
  own another, and an owner's open window reaches its child's data.
  Distinct *sibling* subtrees are always safely co-openable, which is
  the pattern every corpus litmus exercises. Opening a region through
  anything other than its value (e.g., a Tier-3 raw path) is outside
  this clause and lands in §7. **Model-checking priority**: an
  executable machine enforces the antichain; a schedule explorer explores schedules
  over it exhaustively; the fallback is single-open-window.
- `[mem.region.open.3]` A Suspended region's contents are unreachable for
  writing (no live path can write into it — its handle is busy being
  somewhere); the optimizer entitlement this creates is §7/O4.

### Freeze & transfer `[mem.region.freeze]`

- `[mem.region.freeze.1]` `freeze r` consumes the region value and
  promotes the entire graph to `imm` — deep, in place, no copy. Frozen
  data is immutable **forever** and shareable across threads. A
  value whose type reaches no storage, read out of a frozen region, is
  its binding's own words and not the region's data
  (`[mem.region.scalar]`).
- `[mem.region.freeze.2]` `move r` transfers the region value (affine
  move); cross-thread semantics in spec 03. After transfer, any use of
  the old binding is `[mem.tier0.move.2]`.
- `[mem.region.freeze.3]` Freezing or transferring a region containing an
  open child region is a compile error (E1005): the forest transfers as
  closed subtrees only.
- `[mem.region.freeze.4]` **Reads are never the fault.** Every read
  through frozen data — field and index projections to any depth, and
  a method call that only reads its receiver — is an ordinary read;
  `[mem.region.edge.imm]` is the affirmative permission, forever and
  from anywhere. Only a *write* into frozen data is a rejection
  (E1012; dynamically `region-fault`, `[mem.region.freeze.1]`). An
  implementation whose value semantics write a method receiver back
  must not count writing back an unmodified receiver as a write:
  `frozen[0].body.words()` is a legal read. (Appended 2026-08-11 —
  DRAFT, a ledger's frozen-read question: the book expected
  the read, the reference machine trapped `region-fault` on the
  receiver write-back. Ruling: the read is legal; the trap is an
  implementation defect to repair, not a spec ambiguity — this
  clause exists so the next machine cannot make the same choice.)

- `[mem.region.root]` **A region carries no root.** A transferred
  region hands the receiver a placement domain, not a container: there
  is no distinguished entry point inside it, and there is not going to
  be one. Two clauses already decide this. `[mem.region.intra.1]` makes
  every object in a region equally reachable from every other, so no
  object in it is privileged; and `[mem.region.create.4]` gives region
  identity **zero runtime representation**, so a root would be the one
  typed field in an object whose whole design is to have none — and it
  would make a region's type depend on what was allocated in it. The
  entry point travels **beside** the region, as a `handle T` into a
  `Pool[T]` the region owns (`[mem.shared.handle]`): a handle is plain
  data — an index and a generation — so carrying one across a `move r`
  is not a cross-region edge and `[mem.region.edge]` has nothing to say
  about it. The receiver opens the region and resolves the handle. The
  book's "side channel" is not a workaround for a missing feature; it
  is the mechanism. (Ruled 2026-09-18, wolf-lang#428, answering wolf-lang#155's
  ch16 row. The `Pool[T]`/`handle T` runtime shape this prescribes is
  stub 67's second lane; the clause is the answer, not the lowering.)
- `[mem.region.imm.ret]` **`imm` is not a type qualifier, in return
  position or anywhere else** — `-> imm List[Doc]` stays E0204. `imm`
  is not a property of a type; it is the state of a **region's
  contents** after `freeze` (`[mem.region.freeze.1]` promotes the
  entire graph, deep and in place), and `[mem.region.edge.imm]` is what
  makes that state referable from anywhere. A value-level `imm`
  qualifier would be a second immutability lattice beside the region
  one — two mechanisms for one property, and the duplicated one is the
  one the checker actually enforces. What the qualifier was wanted for
  already works: return the value out of the frozen region. Frozen
  sites are exempt from co-location, outlive every frame, and are
  shareable across threads, so "frozen data crosses by reference"
  is the behaviour today, with no copy and no annotation. (Ruled
  2026-09-18, wolf-lang#428, answering wolf-lang#155's ch12 row. A stated no is
  a result; silence was not.)

### Unobservable placement `[mem.region.promote]`

- `[mem.region.promote.1]` Stack promotion / escape analysis must not
  change any program observation: allocation placement is unobservable
  except through §7-licensed reasoning and address inspection in Tier 3
  (which carries no placement guarantees — `[mem.ub]` row T2 layout freedom).

### Accounting `[mem.region.account]`

- `[mem.region.account.1]` Every region carries a **byte ledger**: a
  cumulative count of the bytes the implementation charges for
  allocations placed in it (`[mem.region.create.3]`). The builtin
  `region_bytes(r)` reads a named region binding's ledger — the sugar
  block's name or a first-class value. Contractual on every tier:
  the ledger is **zero at creation**, **monotone within the region's
  lifetime** (a reallocation's abandoned buffer stays charged; nothing
  is ever subtracted while the region lives), and **stable between
  allocations** (two reads with no intervening charge agree). Memory
  that C allocates charges no region (`[abi.c.import.own]`). The
  ledger's *units* — what charges, and by how much — are
  implementation-measured facts per tier, not comparison surface: the
  native arena charges alignment-rounded container and region-alloc
  storage; the checked machine charges its shadow-memory model. The
  ledger is an accounting surface in the same carve-out class as
  Tier-3 address inspection, not a `[mem.region.promote.1]`
  observation: an allocation the implementation promotes or elides may
  charge nothing, and no program may read placement from the number.
  The per-tier gap this clause used to record is CLOSED (wolf-lang#373,
  wolf-lang#191): the native tier realized `str` materialization's
  ambient region as the process root, so string bytes appeared in no
  named region's ledger and a `region scratch { }` block reclaimed a
  `List`'s storage — the s76/#81 contract — while reclaiming not one
  byte of the string work beside it. `str` now charges the current
  region on both tiers, exactly as `[mem.region.create.3]` always
  said, and a `List[str]`'s ELEMENT bytes charge the list's own region
  rather than splitting header from contents across two. **The cost,
  stated, and it is a saving on one tier and nothing on the other.**
  On the checked tier: zero — it charged the ambient region already.
  On the native tier the materializing path swaps one process-global
  `Mutex`-guarded bump for the current region's unsynchronized one, so
  a materialization inside a named region gets *cheaper* by a lock
  acquisition; outside any named region the path is unchanged, because
  the root arena is still what "the current region" resolves to there.
  What changes is memory, and by a lot: a 20,000-iteration loop
  building a ~1.2 KB `str` by repeated interpolation inside `region
  pass { }` measured **481.8 MB** max RSS before and **2.5 MB** after
  (macOS/arm64, debug tier, standalone executables, the same loop
  without the region block unchanged at 481.6 MB both ways — the
  control that says the region is doing the work and not the
  allocator). Two consequences a program can see, both intended: a
  region's ledger and `live_region_bytes()` now count string bytes, so
  `[mem.region.cap]` budgets bind string building as they always bound
  container building; and bytes that used to leak are now genuinely
  freed, which turns any `str` escape the checker fails to refuse from
  a silent leak into a real use-after-free. That is why wolf-lang#355
  (`[mem.region.proc]`) and wolf-lang#321 landed first: they are the
  holes that closing this seam would otherwise have opened.
  (Added 2026-09-01, wolf-lang#202 — wolf-lang#187, the wolf-web
  `memory_budget` customer; the query half. A creation-time cap and
  its fault semantics are #187's second half, not this clause.)
- `[mem.region.account.2]` `live_region_bytes()` reads the
  **process-wide** total the implementation holds for live
  first-class/sugar regions — the reclamation counter, not an RSS
  proxy. Granularity is implementation-specified (the native tier
  counts backing-chunk capacity at chunk grant; the checked machine
  sums live regions' ledgers); the process-root arena is never
  counted. Contractual: the total **rises** while a region holds
  charged storage and a freed region's contribution **vanishes
  wholesale** at its free — `region scratch { … }` returns the total
  to its entry reading. Files: `memory/region_bytes_query.lu`,
  `memory/region_bytes_value.lu`. (Added 2026-09-01, wolf-lang#202 —
  wolf-lang#187.)

### Caps `[mem.region.cap]`

- `[mem.region.cap.1]` A region may carry a **creation-time byte
  budget** on its ledger: `region r(cap: n) { … }` (the sugar form —
  the cap parenthesis follows the name; an anonymous sugar block takes
  no cap) and `region(cap: n)` / `region(strategy, cap: n)` (the value
  form). Absent cap = unbounded, today's region exactly. The cap
  bounds `[mem.region.account.1]`'s ledger **in the tier's own
  units**: a charge that would take the ledger *past* the cap is the
  deterministic trap **`alloc-contract`** at the allocating site
  (`[conf.trap.map]`'s existing kind — a byte budget is an allocation
  contract; no new trap kind exists for it). A ledger standing
  **exactly at** the cap is not a breach — the next byte is. The cap
  is the region's for life: it crosses `move`/adoption with the
  region, and a frozen region's ledger no longer moves. **The budget
  is denominated in ledger units, not payload bytes**: the ledger is
  per-tier, cumulative and high-water (`[mem.region.account.1]` — a
  grown container's abandoned buffers stay charged, and a byte held
  as a container element charges the element's storage, not one
  byte), so a cap set by payload arithmetic can be out by an order
  of magnitude — wolf-lang#203 measured a 64 KiB io chunk at ~1 MiB
  of ledger (8× element storage × 2× growth history; `List[byte]`,
  `[type.byte]`, retires the 8× — the growth history stays charged).
  Portable programs derive caps from measured ledger readings
  (`region_bytes`) rather than hard-coding payload sizes or per-tier
  constants. (Added 2026-09-01, wolf-lang#204 — wolf-lang#187: the cap
  half; the units sentence sharpened the same day against the
  measurement, wolf-lang#203.)
- `[mem.region.cap.2]` `cap:` takes an `int`, evaluated once at
  region creation, before any allocation can charge. The domain is
  nonnegative: a negative budget is `trap(alloc-contract)` at the
  *creating* site (the same contract class as a negative allocation
  size); `cap: 0` is legal and every charge breaches it. (Added
  2026-09-01, wolf-lang#204.)
- `[mem.region.cap.3]` A breach **inside a proc** is contained at the
  proc boundary (`[conc.proc.1]`'s failure domain): the proc
  dies by the killed-proc sequence (`[conc.proc.kill]` — no further
  user code runs, so `defer`s in frames below the proc boundary do
  not run; defers on the join side are untouched and run per
  `[mem.model.order]`), and the reason reaches the join as the value
  `fault(alloc-contract)` (`[conc.proc.exit]`) — never unwinding, no
  catchable row. Teardown is free-then-deliver, measured and
  normative: the breaching proc's regions are reclaimed wholesale
  **before** the reason delivers, so at the join
  `live_region_bytes()` has already returned to its pre-spawn
  reading, and no postmortem query can observe the dead proc's
  charge. In the root domain a breach is a process trap
  (`[conf.trap.exit]`). Files: `faults/region_cap_breach.lu`,
  `memory/region_cap_boundary.lu`, `conc/proc_cap_fault_join.lu`.
  (Added 2026-09-01, wolf-lang#204.)

## §4 Tier 2 — `shared` and `handle` `[mem.shared]`

Lineage: `.docs/refs/papers/perceus.pdf` (RC insertion, drop timing).
Two escape types, two failure contracts (X5): `shared` can never dangle;
`handle` faults deterministically.

### `shared T` `[mem.shared.rc]`

- `[mem.shared.rc.1]` `shared T` is a reference-counted cell; clones share
  ownership; the value drops when the last strong reference drops.
- `[mem.shared.rc.2]` **Strong edges are acyclic at the type level**: a
  type participating in a `shared` graph may not contain a strong path
  back to itself; back-edges must be `weak` or `handle`. A strong cycle is
  a compile error (E1006) — wolf has no cycle collector, and a leak is not
  the answer (01 Q3).
- `[mem.shared.rc.3]` `weak T` does not keep the value alive; upgrading
  yields an option-shaped result the caller must handle.
- `[mem.shared.rc.4]` RC operations are unobservable (elision, fusing,
  non-atomic implementation when thread-exclusivity is statically known)
  **except** through destructor timing, which is normative:
  `[mem.shared.drop]`.

### Destructor timing `[mem.shared.drop]`

- `[mem.shared.drop.1]` Types with a user-defined destructor have an
  implicit *use* at scope exit: their drop runs at scope exit, LIFO with
  `defer`/`errdefer`, exactly once.
- `[mem.shared.drop.2]` Destructor-free values may be reclaimed any time
  after their last use (drop-at-last-use; Perceus): reclamation of plain
  data is unobservable.
- `[mem.shared.drop.3]` A `shared` cell whose payload has a destructor
  runs it when the last strong count drops, at that release point.

### `handle T` `[mem.shared.handle]`

- `[mem.shared.handle.1]` `handle T` is a generational index into a
  `pool(T)` region. Pools are two-phase: `reserve()` yields a handle;
  `init(h, v)` fills it (grammar/corpus lock — no null handles exist).
- `[mem.shared.handle.2]` Accessing a handle whose slot was freed or
  re-generationed is a **deterministic fault**: trap kind `stale-handle`,
  in every profile. This is defined behavior, not UB.
- `[mem.shared.handle.3]` `pool[h]` / `pool[mut h]` access the slot under
  Tier-0 exclusivity rules; the pool is the place base.

## §5 Tier 3 — unsafe `[mem.unsafe]`

Simpler than the safe tier, not stricter (anti-Stacked-Borrows lesson).

- `[mem.unsafe.raw.1]` Raw pointers `*T` carry **no aliasing assumptions**:
  the implementation treats them like C `char*` unless an `assume noalias`
  assertion says otherwise. Arithmetic, casts, and copies of raw pointers
  are unrestricted. Alignment is not: an access through `*T` is at `T`'s
  alignment (`[mem.unsafe.raw.4]`, UB row L4).
- `[mem.unsafe.raw.2]` `assume noalias p, q` asserts the pointed-to
  ranges do not overlap for the assertion's scope. A false assertion is
  UB (§7/P5) — the only *assertion-created* UB in the language.
- `[mem.unsafe.raw.3]` Volatile reads and writes are the two methods
  `[mem.unsafe.volatile]` defines on `*T`, not intrinsics: they are
  side-effecting, and never elided, split, merged or reordered against
  each other (K3 = B, STATUS #31).
- `[mem.unsafe.raw.4]` An ordinary raw access — `p[i]`, `*p`, their
  compound assignments, a field read or store through `p[i].f` or
  `(*p).f` (`.5`) — of pointee `T`
  is at an address that is a multiple of `T`'s alignment (`align_of(T)`,
  `[abi.layout.query]`: a scalar's is its size, a `#[repr(c)]` struct's
  its strictest field's, a `#[repr(c, packed)]` struct's 1). An access
  at any other address is UB row L4 (wolf-lang#574):
  the compiled tiers emit every ordinary raw access at the pointee's
  natural alignment, with no check and no split (O12), and the checked
  machine and lupin report the row. A packed struct's field is not
  this row — the struct's alignment is 1, and the compiled tiers load
  and store each field with the alignment its offset guarantees
  (`[abi.layout.packed]`). Misaligned data is read byte by byte, or
  through a packed struct. The volatile spelling's own row is L3
  (`[mem.unsafe.volatile.3]`); an atomic operation at a misaligned
  address is this row too (`[conc.mm.atomic.raw.4]`, wolf-lang#593). Witnesses:
  `memory/raw_ub_misaligned_u32_read.lu` and its five siblings,
  `memory/raw_ub_misaligned_repr_c_field.lu`,
  `memory/raw_aligned_control.lu`, `memory/packed_field_raw_read.lu`.
- `[mem.unsafe.raw.5]` A field of a raw element is a place in the
  pointee's memory: `p[i].f`, `(*p).f` and a nested path `p[i].a.b`
  read the field's bytes, and `p[i].f = v` / `p[i].f op= v` store them,
  at the offset the struct's layout gives the field (`[abi.layout.c]`,
  `[abi.layout.packed]`, `[abi.layout.align]`) — one access of the
  field's width; the other fields' bytes and the padding are not
  touched. The store is a raw write (`.1`, E1301 outside `unsafe`): the
  pointer, then the index, run before the right-hand side
  (`[mem.model.place.rhs]`), and a compound operator reads the field
  at its own type first. Row L4 (`.4`) is asked of the element — the
  struct's alignment at `p + i * size_of(S)` — so a packed struct's
  `u64` field at offset 2 is an ordinary defined access, and a plain
  `#[repr(c)]` element at a misaligned address is L4 whichever field
  is named. The checked machine models an integer-shaped (or `bool`)
  field; any other field type is refused by name there. (wolf-lang#577,
  `bc173bf`: an interrupt handler rewriting its frame's saved `rip`.)
  Witnesses: `memory/raw_field_store.lu`, `memory/raw_field_store_compound.lu`,
  `memory/raw_field_store_nested.lu`, `memory/raw_field_store_packed.lu`,
  `memory/raw_field_store_outside_unsafe.lu` (`fail(E1301)`),
  `memory/raw_ub_misaligned_repr_c_field_store.lu`.
- `[mem.unsafe.volatile]` `p.read_volatile()` yields the `T` at `p`;
  `p.write_volatile(v)` stores `v: T` there and yields unit. Both are
  raw-tier operations (E1301 outside `unsafe`). Ordinary raw accesses
  (`p[i]`) stay free for the optimizer to merge, drop or move
  (`[mem.unsafe.raw.1]`); these two are the spelling for memory whose
  every access is observable — a device register, a boot protocol's
  response written by firmware.
  - `[mem.unsafe.volatile.1]` The pointee `T` is a fixed-width integer
    (`u8`, `u16`, `u32`, `u64`, `i8`, `i16`, `i32`, `i64`) or `byte`.
    Any other pointee — `int`, `uint`, `bool`, a float, an aggregate —
    is E1307: its width is not one machine access, or its value set is
    restricted (T1).
  - `[mem.unsafe.volatile.2]` Each call is **exactly one** access of
    `T`'s width at `p`, aligned: never elided (a read whose value is
    unused still reads; two writes of one value both write), never
    split into narrower accesses, never merged with a neighbour, and
    never reordered against another volatile access. Ordering against
    ordinary accesses and against other threads is not promised here
    (that is F5's atomics and fences). The compiled tiers prove it in
    the object: one load or store instruction of the width per call
    (`volatile_disasm.rs`).
  - `[mem.unsafe.volatile.3]` On an allocation the access is an
    ordinary access of `T`'s width: the checked machine and lupin run
    it under the same rows as `p[0]` (P1–P4, L1, L2, T1). An address
    that is not a multiple of `T`'s size is UB row L3. An address no
    allocation owns is row L2 there; device memory is F9's clause
    (wolf-lang#565), not this one's.
- `[mem.unsafe.door]` Exactly two doors re-enter the safe world:
  1. `borrow r from ptr` — produces a region-scoped reference from a raw
     pointer. Obligation: `ptr` addresses a live allocation wholly inside
     region `r`'s footprint, correctly typed, for the borrow's extent.
     Memory that C allocated is in no region's footprint
     (`[abi.c.import.own]`), so a borrow from it is false for every `r`.
  2. Checked `handle` — a raw index laundered through a pool lookup,
     which re-validates generation (`[mem.shared.handle.2]`).
  Discharging a door's obligation falsely is UB at the *door* (§7/P6),
  not later — the safe tier stays safe by construction.
- `[mem.unsafe.scope]` `unsafe { }` blocks appear only inside functions
  whose signatures are fully safe outside the module
  (`[mem.unsafe.sig]`); the enclosing **module** is the audit granule
  (§8).
- `[mem.unsafe.sig]` A `*T` may appear in the signature of a
  **module-private** fn item (every caller is inside the audit
  granule) and of a function at the **C membrane** (`export fn`,
  `extern "c" fn`, either side — the pointer is C's there,
  `[abi.c.types]`). Anywhere else — a `pub` or `pub(pkg)` fn, every
  impl and trait method, an exported type's field or payload, an
  exported global — it is E1302 (K9(b) = B and R1, STATUS #31 and #32;
  wolf-lang#514). A raw pointer passed by value is a copy of the
  pointer and nothing more: no retag, no freeze of the pointee
  (`[mem.unsafe.raw.1]`; the compiled tiers give a `*T` parameter no
  `readonly`/`noalias`); passed by `mut` it is the caller's pointer
  variable, call-by-reference-result. Witnesses:
  `memory/raw_ptr_private_sig.lu`, `memory/raw_ptr_mut_param.lu`,
  `memory/unsafe_sig.lu` (the `pub` control).

### Module state `[mem.static]`

- `[mem.static]` A module-level `const`, `let` or `var` is **module
  state**: one value for the whole run of the program, shared by every
  task. Its type is written (E0407) and its initializer is evaluated at
  compile time (`.3`). K11 = A (STATUS #31): reading a `const` or `let`
  is safe; every access to a `var` is raw-tier.
  - `[mem.static.1]` A `const` or a `let` is immutable data, read in
    safe code; assigning to either is E0410. A `const` is its value — it
    has no storage, and each read is the value itself. A `let` is
    immutable data in the image's read-only data (`.rodata`), or in the
    section `#[section]` names (`[abi.link.section]`); a `str` `let` is
    its literal, like a `const`.
  - `[mem.static.2]` A `var` lives in the image's writable data: `.data`,
    or `.bss` when its initial value is all zero bytes, or the section
    `#[section]` names. Every read and every write of it — plain,
    compound, or as a `mut` argument — is a raw-tier operation, E1301
    outside `unsafe`: spec 03's data-race freedom is a property of the
    safe tier, and a module `var` is shared by every task. The program
    keeps its own discipline (one thread, or its own lock in the unsafe
    ring). On every machine a `var` is ordinary memory: a write is seen
    by every later read, across calls. A call may write any module state
    and any storage a raw pointer or an `extern "c" let` reaches, so no
    value read or stored before a call stands for that memory after it
    (wolf-lang#607, wolf-lang#598: native and release reused the caller's store
    across a callee's write at 0.2.24).
  - `[mem.static.3]` Initialization is at compile time, so there is no
    initialization order to observe: the comptime engine (the
    evaluator `const` items already used) evaluates every module initializer and the result is the image's
    initial bytes (a `let`/`var`) or the value (a `const`). An
    initializer that is not comptime-known — a call to a runtime
    function, ambient IO, a read of a `var` — is **E0705**, as is an
    initializer that depends on itself; an initializer may name any
    other `const` or `let` of its module, before or after it. The types
    module state holds at this cut are the integers — `wrapping[T]`
    over an integer type among them — `byte`, `bool` and the floats
    (and `str` for a `const` or `let`); any other type (a `List`, a
    struct) is refused by name, `unsupported`: it is not static data
    yet (a fixed-size array is a separate type question; a table a
    kernel needs lives in `.bss` reserved by assembly and named with
    `extern "c" let`, `[abi.link.extern]`). A `wrapping[T]` item is
    its width's bits, as the plain type's is, and its initializer folds
    with the type's own wrap (`const B: wrapping[u8] = A + 100` with
    `A` at `200` is `44`). (wolf-lang#824, wolf-lang#814, yew G25: until 0.2.35
    every machine refused a `wrapping[T]` item by name, read or not,
    where the same literal typed `u64` was accepted.) Witnesses:
    `memory/static_*.lu`, `memory/static_wrapping.lu` among them.
  - `[mem.static.4]` A `pub` module item is read through its module's
    name — `m.K` after `use m` — exactly as the bare name reads inside
    its own module: a `const` is its value, a `let` its immutable data,
    a `var` its writable data, read or (a `var`) written with `m.V = x`
    / `m.V op= x` only inside `unsafe` (`.2`, E1301 outside it). A
    module item that is not `pub` so named is E0304, as any private
    member is. (wolf-lang#579, `bc173bf`: pax's timer constants read by its
    interrupt module.) Witnesses: `memory/static_qualified/`,
    `memory/static_qualified_let/`, `memory/static_qualified_var/`,
    `memory/static_qualified_var_outside_unsafe/` (`fail(E1301)`).

## §6 Provenance `[mem.prov]`

Machine style: Stacked Borrows lineage
(`.docs/refs/papers/stacked-borrows.pdf`), tree-structured per Tree
Borrows (`.docs/refs/articles/tree-borrows-paper.txt`) — trees tolerate
the C-style pointer arithmetic and two-phase patterns SB rejects.

- `[mem.prov.tag]` Every pointer value carries a **tag**; every allocation
  carries a tree of tags. New tags are children of the tag they derive
  from. Retag points: borrow creation, `mut`/`read` parameter entry
  (parameter entry is protector-equivalent: the tag is protected for the
  whole call), Tier-2 cell access, and `borrow r from ptr`.
- `[mem.prov.state]` Each tag, per allocation range, is in one state:

  | state | meaning | child read | child write | foreign read | foreign write |
  |-------|---------|-----------|-------------|--------------|---------------|
  | Reserved | created, unused (two-phase window) | ok (stays Reserved) | → Active | ok | → Disabled |
  | Active | live unique/mutable | ok | ok | → Frozen | → Disabled |
  | Frozen | shared/read-only | ok | **UB §7/P2** | ok | → Disabled |
  | Disabled | dead | **UB §7/P1** | **UB §7/P1** | ok | ok |

  ("child" = access through this tag or a descendant; "foreign" = through
  a non-descendant. Reserved surviving child *reads* is what makes the
  two-phase window real — activation happens at the first child write
  (published Tree Borrows; repaired 2026-08-09, the original table
  activated on reads by transcription error). Protected tags escalate the foreign-write transition
  to immediate UB for the protection's duration.)
- `[mem.prov.expose]` Int→ptr casts produce a pointer with **exposed**
  provenance resolved angelically among exposed tags (a defined execution
  is chosen if one exists); ptr→int casts expose the tag. Wildcard
  pointers from FFI behave as exposed. The methods of `*T` are the
  strict-provenance spellings beside the casts: `p.addr()` reads the
  address without exposing the tag, `p.with_addr(a)` is `p`'s own
  provenance at address `a`, and `p.expose()` / `p.with_exposed(a)` are
  the two casts; `p.is_null()` compares the address with zero.
  Today no program can observe whether `addr` exposes: every raw
  pointer a program can hold is exposed already (a C function's result
  is a wildcard, an integer cast's result is exposed, and `with_addr`
  and `with_exposed` derive from those), so `p.with_exposed(p.addr())`
  finds an exposed tag on every machine. The reading above is the
  language's, and it takes effect when a program can hold a raw
  pointer to one of wolf's own allocations; the witness that separates
  the two readings is owed with that surface. (Amended for
  wolf-lang#580: the reference interpreter exposes the tag on `addr`,
  and no program can tell that apart from this clause's reading.)
  **Lowering** (K9(a), STATUS #31; wolf-lang#565): every cast and method lowers
  on every compiling tier — `ptrtoint`/`inttoptr` on the release tier,
  the identity on the native tier's 64-bit pointers — and `with_addr`
  is an offset from `p` (a non-`inbounds` `getelementptr`), so the
  compiled tiers keep `p`'s provenance as the checked machine does. The
  integer side of a cast: `N as *T` widens `N` to the address word by
  `N`'s own signedness and never traps; `*T as N` is the address's bits
  when `N` is 64 bits wide (`int`, `i64`, `uint`, `u64`; a higher-half
  address read as `int` is negative), and otherwise the address as
  `uint` under `[type.numlit.cast.narrow]` (kept in range, `overflow`
  outside). Prefix `*p` is `p[0]`, as a read and as a place (`*p = v`,
  `*p op= v`), under the same ring (E1301); `*` on anything but a `*T`
  is E0409. The checked machine's addresses are its own: each
  allocation has a range that no other shares or touches, its
  one-past-the-end address included, and starts at a multiple of 65,536.
  So output that prints an address is machine-specific; offsets,
  differences and round trips agree.
  Witnesses: `memory/prov_cast_round_trip.lu`,
  `memory/prov_expose_round_trip.lu`, `memory/prov_addr_with_addr.lu`,
  `memory/prov_is_null.lu`, `memory/prov_narrow_cast.lu`,
  `memory/raw_deref.lu`, `memory/raw_deref_signed.lu`.
- `[mem.prov.device]` An access through a pointer whose address no
  allocation owns is an access to **foreign memory**. On a hosted
  target it is UB row L2, as a dangling pointer is: the checked machine
  answers E1401 and lupin `ub(mem.ub)`, and a compiled tier does
  whatever the address does. On the freestanding target
  (`[abi.target]`) its meaning is the platform's — a device register, a
  physical frame, a boot protocol's table — and the compiling tiers
  emit the access as written: `0xb8000 as *u16` stores to `0xb8000`.
  Neither the checked machine nor lupin models a platform, so neither
  answers UB for one: both refuse a freestanding program by name before
  any access (`conform-run --target x86_64-unknown-none` is
  `unsupported` with the freestanding target named, `[abi.target]`),
  and a kernel's logic that touches no device runs on all four machines
  under the hosted target (K9(c), STATUS #31). Witness:
  `crates/wolf_driver/tests/int_ptr_lanes.rs`.
- `[mem.prov.region]` Region composition: freeing a region **Disables
  every tag tree** of every allocation it owns; `freeze` transitions all
  its tags to Frozen. Region identity partitions provenance: tags rooted
  in different regions never alias (§7/O3's ground truth). The tags of a
  block that C allocated are rooted in no region
  (`[abi.c.import.own]`): neither step reaches them, and `c.free`
  Disables them.

## §7 UB enumeration ⇄ licensed optimizations `[mem.ub]`

**The D2 contract.** This enumeration is **closed**: behavior not listed
here is defined (possibly as a trap) or implementation-specified and
documented. Adding UB requires a spec amendment naming its licensed
optimization. Safe-tier programs cannot reach any row — every row requires
Tier 3 (or an FFI boundary) in the execution.

Detection legend: **S** static checker · **O** reference-interpreter oracle ·
**Q** debug quarantine allocator.

| # | UB (unsafe-tier reachable only) | Licensed optimization | Detected |
|---|--------------------------------|----------------------|----------|
| P1 | Access through a Disabled tag (use-after-free, use of an invalidated borrow), or a foreign write to a **protected** tag | O1: `mut` params lower to `noalias` + `dereferenceable`; unique-tag stores forward without memory checks | O, Q |
| P2 | Write through a Frozen tag | O2: `read` params are immutable-for-the-call — loads hoist/CSE across opaque calls (the SB "holy grail") ; `imm` data const-propagates and needs no sync | O |
| P3 | Access outside an allocation's bounds | O3a: `dereferenceable(n)` on known-size accesses; bounds-based alias disproof between distinct allocations | O, Q |
| P4 | Access to an allocation whose region was freed | O3b: one alias-scope domain **per region** — pointers into distinct regions never alias (inter-procedural strength, unavailable to C/Rust); O4: regions not open in the current scope yield `invariant.load` | O, Q |
| P5 | Violated `assume noalias p, q` | O5: the asserted ranges get `noalias` treatment in Tier-3 code — vectorization/reordering as if proven | O (checks the assertion dynamically) |
| P6 | False discharge of a re-entry door (`borrow r from ptr` obligations, forged handle index laundering) | O6: safe-tier code after the door keeps **all** safe-tier entitlements (O1–O4) — the door is where trust concentrates, so safe code never re-checks | O, Q |
| L1 | Read of uninitialized or moved-from memory via raw pointers | O7: moves lower to memcpy-and-forget; dead-store elimination on moved-from places; no zero-init of locals | O, Q |
| L2 | Deref of a dangling raw pointer (freed C allocation, escaped stack address) | O8: escape analysis / stack promotion (`[mem.region.promote.1]`) without conservatively pinning addresses | O, Q |
| L3 | A volatile access (`[mem.unsafe.volatile]`) through an address that is not a multiple of the pointee's size | O11: each volatile call is one aligned machine access of its width — no split into narrower accesses, no alignment check, the instruction a device register expects | O |
| L4 | An ordinary raw access (`[mem.unsafe.raw.4]`) or an atomic operation (`[conc.mm.atomic.raw.4]`) through an address that is not a multiple of the pointee's alignment | O12: every ordinary raw access is emitted at the pointee's natural alignment (`align N` on the release tier's loads and stores, an aligned access on native) — no alignment check, no split into narrower accesses, aligned instructions and vector forms chosen freely; every atomic operation as its aligned atomic instruction(s), with no check | O |
| T1 | Producing an invalid value of a restricted type in unsafe code (bool ∉ {0,1}, out-of-range enum discriminant, non-UTF-8 `str` bytes) | O9: niche packing (`Option[handle T]` is one word); match jump tables without default arms; UTF-8 fast paths without re-validation | O |
| T2 | Torn write producing a partially-updated wide value observed through another tag | O10: layout freedom — field reorder, no address identity for value fields outside `#[repr(c)]` (I9); wide stores split freely | O |
| C1 | Data race on non-atomic memory reachable only from unsafe/FFI code (safe code cannot race — spec 03) | Licensing pairing lives in spec 03 §(DRF-SC): sync-free stretches permit store motion/combining | O (schedule-bounded), race detector |

**Deliberately defined (not UB), with their licensed recovery**
`[mem.ub.defined]`:

| behavior | outcome | licensed recovery |
|----------|---------|-------------------|
| Integer overflow (X3) | trap `overflow`, every profile | checked ops feed **value-range facts** the optimizer exploits (range-based CSE, bound-check elision) |
| Division by zero | trap `div-zero` | non-zero ranges elide the check |
| OOB index / split-code-point slice | trap `bounds` | range facts elide checks; slices carry `dereferenceable` |
| Stale handle | trap `stale-handle` | generation checks batch/hoist within provably-unfreed windows |
| Strong `shared` cycle | compile error E1006 | acyclicity ⇒ RC drops need no cycle detection ever |
| Memory leak (`shared` kept alive, region never freed, C block never freed) | defined, safe | — (leaks are safe; `wolf dbg` surfaces them) |

- `[mem.ub.closed]` Closing rule as above: **zero rows without a named
  optimization** is an invariant of this table; CI's spec review enforces
  it structurally (the D2 ratchet).

## §8 The boundary `[mem.boundary]`

- `[mem.boundary.module]` The **module** is the audit granule: an `unsafe`
  block's soundness argument may rely on invariants maintained by its
  module's private items, and nothing wider.
- `[mem.boundary.doc]` Every `unsafe` block carries a comment stating the
  safe-tier invariant it maintains; `wolf audit` (I13) lists modules with
  unsafe blocks, `#[trusted]` marks, and FFI imports as the three
  greppable rings.
- `[mem.boundary.trusted]` `#[trusted]` modules appear in the package
  manifest; a dependency adding one is a `wolf audit` diff event.
- `[mem.boundary.ffi]` A C call executes against an implicit region
  borrowed for the call's extent. That region does not own what C
  allocates in the call (`[abi.c.import.own]`). **C-held pointers**: any pointer a C
  callee may retain past the call must reference a `handle` (revalidated
  on wolf-side reuse) or an allocation in a pinned `#[trusted]` region
  (01 Q7); mechanism in c10. Everything else a C function may do with a
  wolf pointer ends at the call's return.

### Iteration — `for`, ranges, and `Iter[T]` `[mem.iter]`

(Appended 2026-08-10, wolf-std F-0008 / issue #8: the protocol was
prototyped executing in std.iter — range_iter/list_cursor driven by
`while` + `else`, exhaustion-stays-exhausted proven — and these clauses
adopt that design and give `for` its desugar.)

- `[mem.iter.trait]` `Iter[T]` is a **nominal prelude trait** with a
  single method `next(mut self) -> T ! {done}`. Yielded values are the
  ok payload; exhaustion is the payload-free lowercase tag `done`.
  Exhaustion is **stable**: after `next` raises `done`, every later
  `next` raises `done`. Weighed and rejected: an absence tag (`none`)
  as the end signal — iteration's end is its own noun, and `done` keeps
  absence and exhaustion separable in rows carrying both.
- `[mem.iter.for]` `for pat in e { body }` desugars by cases on `e`'s
  type. Builtin ranges iterate directly, with no trait machinery (the strings ruling;
  `[mem.iter.range]`). Otherwise `e`'s type must implement `Iter[T]`
  and the loop desugars to the explicit drive loop:

  ```text
  var it = e
  loop {
      let pat = (mut it).next() else { break }
      body
  }
  ```

  `break`/`continue` in `body` target the desugared `loop`; evaluation
  and `defer`/`errdefer` order per `[mem.model.order]`.
- `[mem.iter.range]` `a..b` / `a..=b` are a **closed builtin family**:
  `for` iterates ascending, `+1` steps, checked arithmetic (X3); both
  endpoints are evaluated exactly once, left-to-right, before the first
  test. An owned range value implements `Iter[int]` with identical
  semantics. Since wolf-lang#357 that value has a **name** — `range[int]` /
  `range[char]`, with `start` and `end` — and `[type.range]` has it;
  the loop is unchanged by that clause in every respect, `..=`
  normalizing to an exclusive `end` at construction under the same
  checked arithmetic this one already rules.
- `[mem.iter.impl]` `List[T]` and `Pool[T]` adopt `Iter` builtin-side
  (std surface); user types implement the trait **by name** — no
  structural conformance.
- `[mem.list.slice]` **`cs[a..b]` slices a `List`** (s128, #171): the
  subscript-position range takes the same endpoint surface `str`
  slices got — open sides default to the edges (`cs[1..]`,
  `cs[..n]`), `^n` counts from the end (`cs[a..^b]`, both ends may be
  end-relative), `..=` is inclusive, and the index-origin marker shifts
  spelled plain endpoints exactly as it does for `str`. That endpoint
  surface is **subscript-position only**, and `[type.range]` states it
  once for both slice clauses to cite: the open and end-relative
  spellings are resolved against this collection's length here, so
  they are not `range[T]` values and never escape the brackets. The domain is
  `lo <= hi <= len`; outside it the slice faults `bounds`
  (`[mem.ub.defined]`), the reversed range included. An endpoint may
  itself change the list, so the length is read **once the endpoints have
  run** (wolf-lang#1528): open sides and `^n` count from it, and the span
  is checked against it, as an index is. The list itself is selected
  after the endpoints if the receiver is a place (`[mem.model.order]`):
  `xs[{ xs = [9, 8]; 0 }..4]` faults `bounds` even if the former list
  had four elements. So an endpoint that shortens the
  list below the span faults, one that lengthens it may be sliced up to
  the new end, and an open side always reaches the end there is.
  The value is a **fresh `List[T]`** — the elements copied in order, the source
  untouched (a read, never a move; the interpreter's copy semantics,
  measured at lupin 0.1.16). A slice is therefore an allocation into
  the ambient region (`[mem.region.create.3]`), unlike the `str`
  slice's zero-copy view — element storage has an owner, a borrowed
  window into it does not exist at tier 0. A `for` over a slice value
  iterates the fresh `List` by `[mem.iter.impl]`; nothing new is
  ruled. The full-open `[..]` spelling stays refused at the grammar
  (`[gram.expr.primary]` requires an endpoint — lupin's letter).
  **The cost, stated** (wolf-lang#668, wolf-lang#663; wolf-lang#1191): one
  bounds check, one allocation of exactly the slice's elements and one
  copy of them; an element that reaches heap storage is copied whole,
  as `copy` copies it, and that copy is charged too. So a full-range
  slice charges what `copy` of the list charges: for a list of two
  4-int lists, 192 bytes natively and 160 on the checked machine,
  where the shallow slice charged 64 and 32. A flat element costs the
  one copy and nothing more. The native tiers used to append the elements
  one at a time into a buffer that grew by doubling, 1.9 ns a byte
  where a decode of the same bytes took 0.03 (7.8 µs against 0.13 µs
  for 4 KiB), and charged the region every abandoned buffer on the
  way: a 4,096-byte `List[byte]` slice charged 8,240 bytes, so it
  breached a `cap: 6000` the checked machine ran it under. It charges
  4,144 now (`[mem.region.account.1]`: the units stay each tier's
  own).
- `[mem.list.pop]` **The recoverable `List` reads answer the `none`
  row** (ruled 2026-09-09, wolf-lang#274; the `01ab40c` posture, the strings ruling's:
  absence is a row, not a sentinel and not a trap). `xs.pop() ->
  T ! {none}` removes and answers the last element, and on an empty
  list answers the payload-free tag `none`. `xs.get(i) -> T ! {none}`
  answers the element at the 0-based `i` — `get` is origin-free, the
  origin marker shifts subscripts only (W0317) — and `none` for any
  `i` outside `0..xs.len`; `xs.first()` and `xs.last()` are `get(0)`
  and `get(xs.len - 1)`, so an empty list answers `none` to both. No
  third outcome exists: none of the four faults on any input, and the
  tag is `none` in every case (never `OutOfBounds` — `[mem.str.parse]`'s
  pact, W0603). The subscript `xs[i]` stays the faulting twin: an
  index outside the list traps `bounds` (`[mem.ub.defined]`), which is
  exactly the relation `s.get(a..b)` has to `s[a..b]` (`[mem.str.get]`).
  A hit answers **a value of its own** (wolf-lang#1184,
  `[mem.model.value]`): an element that reaches heap storage is copied
  out whole, the copy a plain `push` makes of an element going in, so
  no write through the answer reaches the list and no later write to
  the list reaches the answer. **The cost, stated:** a hit on such an
  element allocates its copy in the ambient region, so a `get` of a
  `List[List[int]]` element charges what `copy` of that element
  charges; an element that reaches no heap storage, `str` included, is
  the value read and allocates nothing.
  `[mem.ub.defined]` rules indices and slices; `pop` takes no index,
  and reading it as one was an analogy, not a clause. Cost stated: the
  interpreter's `pop` arm and one of its REPL tests, and the book's
  chapter 5 (one fence, one sentence — `pop` is not bounds-checked).
  Witness: `corpus/memory/list_pop_empty.lu`, both tiers; the answer's
  own value and its cost, `corpus/memory/list_read_answers_own_value.lu`
  and `crates/wolf_driver/tests/list_read_copy_lanes.rs`.
- `[mem.list.bytes]` **The bulk byte scan** (wolf-lang#627, wolf-lang#411).
  **`bytes_find(xs: List[byte], b: byte, from: int) -> int ! {none}`**
  answers the first index `i >= from` with `xs[i] == b`, and the
  payload-free `none` when there is none — an absent byte, or a `from`
  outside `0..xs.len` (`xs.get(i)`'s posture: absence is a row, never
  a trap, and `from == xs.len` simply has nothing after it). **`bytes_count(xs:
  List[byte], b: byte) -> int`** answers how many elements equal `b`.
  The words are `str`'s (`s.find`, `s.count`) for the same questions
  over bytes; they are free builtins because `List`'s `count` method is
  its element count (`[mem.list.pop]`'s family) and a method that
  answered differently for one element type would be a second meaning
  of one name. Both READ `xs` (a lend, `[mem.tier0.mode.read]`) and
  allocate nothing. **Why builtins and not a loop**: counting newlines
  is the archetypal bulk byte operation (`wc -l`, a line splitter, a
  tokenizer's skip), and a wolf `for b in xs` loop is one compare per
  byte with no way to widen it — no reinterpreting view lets eight
  bytes enter one word — so boreutils' `wc -l` stood at 0.13x GNU on
  x86-64 (#411). **The lowering, stated:** on the native and release
  tiers each call is one runtime call over the list's buffer, into a
  loop written in the target's BASELINE vector instructions — SSE2 on
  x86-64, NEON on aarch64, present on every CPU of the target, so
  nothing is detected at run time — and a scalar loop on every other
  architecture: `count` compares 16 bytes at a time into a byte-wide
  accumulator it widens every 255 rounds, `find` compares 16 bytes at a
  time and walks only the 16 that hit. (A plain loop left to the
  runtime's optimiser was measured first and vectorised across rows,
  one gathered byte per row — 1.4x the wolf loop where the intrinsics
  are 8x.) The checked machine and lupin answer by the scalar
  definition above, element for element. **The cost, stated:** one call; `count` reads
  every byte once, `find` reads up to the hit (to the end of its
  16-byte block). Witnesses: `corpus/memory/bytes_scan.lu` (the edges:
  empty, `from` at and past the end, negative, a hit at the last
  index, a count over a block boundary, a line split); the vectorised
  loops against the scalar ones on every length around their block
  edges, `wolf_rt::bytes`'s crate tests; the speed, the micro-benchmark
  `bench/byte-scan/` measured in the wolf-lang#627 PR. (Written 2026-10-06,
  wolf-lang#627 — wolf-lang#411.)
- `[mem.list.copy-within]` **A range copy inside one list**
  (wolf-lang#1377). **`(mut xs).copy_within(src: range[int], to:
  int)`**, unit-valued, copies `xs[src.start..src.end]` to the
  positions from `to` on, in the same list: with `n = src.end -
  src.start`, after the call `xs[to + k]` holds the value
  `xs[src.start + k]` held before it, for every `0 <= k < n`, and
  every other element, the length and the capacity are what they
  were. The two ranges may overlap either way; the answer is the one
  a copy through a temporary list gives. The domain is `0 <= src.start
  <= src.end <= xs.len` and `0 <= to <= xs.len - n`; outside it the
  call traps `bounds` (`[mem.ub.defined]`) before any element
  changes, the reversed range included, and an empty range with `to`
  in `0..=xs.len` changes nothing. The arguments are values, not
  subscripts: `src` is a `range[int]` value (`[type.range]`), so the
  open and end-relative spellings are not admitted, and both count
  from 0 inside an `index(1)` scope, as a range value always does
  (`[gram.expr.index.origin]`). The arguments are evaluated left to
  right after the receiver (`[mem.model.order]`), and the domain is
  checked after both. **The element type reaches no storage**
  (`[mem.region.scalar]`): a list of any other element type, a type
  parameter included, is **E1017** at the call. Copying such an
  element is either a second holder of its storage or an allocation
  per element, and this operation is neither; for those, write the
  loop `xs[to + k] = copy xs[src.start + k]`, in the order that reads
  each element before it is overwritten. The receiver is claimed
  `mut` for the call (`[mem.tier0.excl]`; a later argument may read
  its header, `[mem.tier0.excl.4]`), the call reads the whole
  container (`[mem.model.place.elem]` item 1(c): a moved element
  anywhere in it is E1001), it is a mutating use under a `for` over
  the list (E1013, `[mem.iter.excl]`), and it stores nothing that
  names a region, so a `region` or `in` block may call it on a list
  declared outside the block (`[mem.region.outer-write]`). **The
  cost, stated:** no allocation and no ledger charge on any machine
  (`[mem.region.account.1]`). On the native and release tiers the call
  is one bounds check and one runtime call that moves the `n`
  elements' bytes as one block (the platform's `memmove`), where the
  loop `xs[to + k] = xs[src.start + k]` pays a bounds check and a
  field-by-field copy for every element; for a very short range the
  call's fixed cost can exceed the loop's. The checked machine and the
  reference interpreter answer by the definition, element by element.
  **lupin** 0.1.63 resolves no `copy_within` (`unsupported`):
  wolf-interp owes it. Witnesses: `corpus/memory/list_copy_within*.lu`,
  asserted on the checked machine, native, release and lupin by
  `crates/wolf_driver/tests/list_copy_within_lanes.rs`; the runtime
  entry against a model at every element size and overlap, and its
  refusal of a call outside the domain, in `wolf_rt`'s
  `list_copy_within` tests; the speed, the micro-benchmark
  `bench/list-move/`.
- `[mem.map.absent]` **An absent-key `Map` read is the `none` row**
  (ruled 2026-09-11, wolf-lang#324 — wolf-lang#11, #154; the key protocol is
  `[type.map.key]`). `m[k]` is **`V ! {none}`**: a bound key answers
  its value, an absent key answers the payload-free tag `none` —
  never `()` (the reference interpreter's answer through lupin 0.1.32,
  the one unchecked, untyped read the language had), never a zero
  value, never a trap. The row is handled as every row is (`else`,
  `?`, a `match`), and a hole renders the miss as its row
  (`[type.interp.union]`: `{m[k]}` prints `none`). The relation to
  the list subscript is the one chapter 5 already teaches: `xs[i]`
  traps `bounds` because an index the program computed and got wrong
  is a different event from a lookup that came up empty; `m[k]` IS
  that lookup, so it answers the way `xs.get(i)` does
  (`[mem.list.pop]`). **`m[k] = v` on an absent key inserts** and on
  a bound key replaces — the assignment is the one place an absent
  key is a place, and it never traps. **`m[k] op= v` is E0417**,
  E0416's sibling: the `str` index is not a place because a `str`
  never changes, the `Map` index is not a place because the entry may
  not exist, and a compound assignment has nothing to read-modify-
  write. The refusal is a type error in every profile, and its note
  names the two spellings that do the work — `m[k] = (m[k] else 0) +
  v`, and std.map's named operation `tally(mut m, k)`, which is that
  statement for an `int`-valued map. This closes F-0011's filed
  question (is absent-key-defaulting a language rule or a std
  function?): the language rules the ABSENCE — a row the program must
  read — and std owns the DEFAULTING, as the filing recommended,
  because a defaulting read hides a lookup miss the row makes
  visible. A `Map` index READ copies exactly when `V` copies (an
  `int`-valued map is read twice without a move; the union is the
  row, not storage). Cost stated: the interpreter's absent read and
  its index write through a computed key (wolf-interp, filed with the
  clause); the book's §5.2 (`+=`), its "one index is not checked"
  prose and the three tally samples (wolf-book#34); std.map's
  header (wolf-std#28). Witnesses: `corpus/memory/map_absent_else.lu`
  and `map_count.lu` (both tiers), `corpus/typecheck/map_compound_absent.lu`
  (E0417).

### `str` ordering `[mem.str]`

(Appended 2026-08-10, wolf-std F-0006 / issue #7. Interim home — a
future strings document may take the namespace over. This ruling adopts
lupin's executed byte-order behavior at its pins then.)

- `[mem.str.order]` The relational family `< <= > >= <=>` is
  **defined** on `str` × `str`: byte-lexicographic over the UTF-8
  bytes, unsigned byte compare, shorter string first on a shared
  prefix. The order is total on all `str` values and consistent with
  the byte-offset commitment of the strings ruling (`[gram.lex.source]`). `==`/`!=`
  remain byte equality. `<=>` on `str` yields the same ordering value
  as on integers (the v0 `int` read).
- `[mem.str.impl]` Consequence: `impl Ord for str` is shippable
  in-library with **no bytes accessor**; the operator family and the
  impl agree by definition.

(Appended 2026-08-10, `01ab40c` core types — wolf-std F-0018 / issue #17.
The boundary primitive: a byte-offset string library cannot ask
whether an offset is a code-point boundary without slicing at it, and
slicing at a non-boundary is a fault. `get` is the recoverable twin —
the one primitive that cannot be written in library code, because
writing it requires itself.)

- `[mem.str.get]` `s.get(a..b) -> str ! {none}` is defined for every
  `str` and every pair of `int` byte offsets. It answers the same
  question as the checked slice `s[a..b]` with the same domain:
  **exactly** the inputs on which `s[a..b]` faults `bounds` — an
  offset outside `0..=s.len`, `b < a`, or an offset that splits a
  UTF-8 code point — answer the tag `none`, and every other input
  answers the slice value `s[a..b]` would produce. No third outcome
  exists: `get` never faults on any input, and a hit is bit-identical
  to the checked slice. End-relative endpoints (`^n`) and open ends
  resolve exactly as in `s[a..b]` before the domain question is
  asked.

(Appended 2026-08-11, `3d5cee6` — wolf-std F-0055/F-0056, issues #56/#57.
Two lanes refused what one answered; a primitive whose meaning depends
on which rung ran it cannot be delegated to. Both rulings adopt total
definitions so `std.str` drops its guards and delegates.)

- `[mem.str.empty]` The searching family is **defined** on an empty
  needle, on every lane: an empty needle matches nothing.
  `s.count("") == 0`; `s.split("")` yields the whole string as one
  piece; `s.replace("", t) == s`. No lane refuses, no lane traps —
  the three answers above are the only conforming ones. (These are
  the answers the native runtime always gave; the checked lane and
  the interpreter move to them.)
- `[mem.str.repeat]` `s.repeat(n)` with `n < 0` is a caller contract
  violation: the deterministic trap **`assert`** (`[conf.trap.map]`),
  on every lane. It is not `bounds` — no access is out of range — and
  it is not the empty string (an early interpreter answer, retired
  deliberately here; the trap was already the executed behavior on all
  three lanes, previously spelled `bounds` and cited against
  `[mem.ub.defined]`, which never defined it). `n == 0` answers `""`.

(Appended 2026-08-13, `27cdb14` — wolf-lang#95. `words`, `lines` and `split`
had no ruling: the two lanes agreed only because one was written from
the other, and "whatever Rust's `split_whitespace` does" is not a
definition a third implementation can be held to. Lazy iteration forced
the question — a compiler cannot inline a predicate nobody has written
down — so the clauses come first and both implementations follow them.
Everything below was already the executed behaviour on both lanes: this
is a ruling, not a behaviour change, and the corpus now witnesses it on
the inputs that would have decided it either way.)

- `[mem.str.ws]` The **separator set is Unicode `White_Space`**: the 25
  scalars carrying that property, and no others.

  ```text
  U+0009..U+000D   U+0020   U+0085   U+00A0   U+1680
  U+2000..U+200A   U+2028   U+2029   U+202F   U+205F   U+3000
  ```

  This is the one set `words`, `trim`, `trim_start` and `trim_end` test
  against — and the only one: **the family takes no argument.** A
  cutset is not a parameter of `trim` (`s.trim(".,!?")` is E0402, the
  arity mismatch, on every implementation); a program that wants
  punctuation stripped spells the loop, and an implementation that
  accepted a cutset had grown a surface no clause describes, which is
  what `[proto.*]` exists to catch. Ruled 2026-09-21 (wolf-lang#440,
  wolf-interp#125): lupin 0.1.37 ran `word.trim(".,;!?")` and wolf
  0.2.15 refused it, and the differ could not see the split because
  the program never compiled on the compiler's arm. Witness
  `strings/trim_cutset_refused.lu`. A position in a `str` is a separator when the scalar
  **encoded** there is in the set — never when a byte of a longer
  encoding happens to resemble one. A UTF-8 continuation byte is
  therefore never a separator, so every boundary these operations
  produce is a code-point boundary and every `str` they yield is one
  `[mem.str.get]` would have handed back. U+180E is deliberately absent
  (it left `White_Space` in Unicode 6.3). The set is **frozen at v1**:
  a later Unicode revision does not silently re-split a program's text,
  and a lane whose host library grows a 26th scalar has diverged, which
  `[proto.*]` is entitled to catch. Weighed and rejected: "whatever the
  host's `is_whitespace` says" — that is a lane-dependent primitive,
  exactly what `[mem.str.empty]` was written to stop.

- `[mem.str.words]` `s.words()` yields the **maximal non-empty runs of
  non-separator scalars**, left to right. That single sentence settles
  the boundary cases, and they are the ruling: a yielded word is never
  empty; leading and trailing separators yield nothing; a RUN of
  separators is one boundary, not several; `"".words()` and
  `"   ".words()` yield nothing at all. Consequently `s.words()` and
  `s.trim().words()` agree for every `s`, and a word counter is a
  counter rather than a counter plus a non-empty filter. Weighed and
  rejected: the field reading, under which `" a ".words()` would be
  `["", "a", ""]`. `words` answers *which words are in this text*, and
  the empty string is never an answer to that; a caller who wants
  fields has `split`, which gives them exactly and keeps the two
  spellings meaning different things — which is the point of having
  both.

- `[mem.str.lines]` `s.lines()` splits on **U+000A (LF) only**, and
  absorbs one U+000D (CR) immediately preceding an LF. Precisely: `s`
  decomposes uniquely into segments, each either ending in LF or being
  a non-empty final segment containing no LF; each segment yields one
  line, being that segment minus its trailing LF, minus one further CR
  if a CR immediately preceded that LF. So `"".lines()` yields nothing;
  `"a"` and `"a\n"` both yield `["a"]`; `"\n"` yields `[""]`;
  `"a\n\nb"` yields `["a", "", "b"]`; and `"a\r"` yields `["a\r"]` —
  the CR is absorbed only when an LF followed it, never on its own.
  Empty lines are REAL (a blank line in a file is an empty yield); only
  a trailing LF at the very end produces none, because it terminates
  the line before it rather than opening one after it. U+2028, U+2029
  and U+0085 are separators for `words` and are **not** line
  terminators here. Weighed and rejected: the UAX #14 line-boundary
  set. `lines` is the operation that reads a FILE, and a file's lines
  are delimited by the bytes a writer wrote; splitting U+2028 out of a
  string literal that merely contains one loses data in the direction
  nobody asked for. The Unicode reading is writable in library code on
  top of this one; the file reading is not recoverable from it.

- `[mem.str.split]` `s.split(sep)` splits at every **leftmost,
  non-overlapping** occurrence of `sep`, scanning left to right, and
  yields the text between occurrences — **every** field, empty ones
  included. The count is exact, and it ties the two operations
  together: `s.split(sep)` yields exactly `s.count(sep) + 1` fields,
  for every `s` and every `sep` **including the empty one**
  (`[mem.str.empty]` makes an empty needle match nothing, so `count` is
  0 and `split` yields the one whole-string field — the rule and its
  apparent exception are the same rule). Hence a leading separator
  yields a leading empty field, a trailing separator a trailing empty
  field, a run of `k` adjacent separators the `k-1` empty fields
  between them, and `"".split(sep)` yields one empty field, never zero.
  Weighed and rejected: collapsing empty fields. `split` is the
  parser's primitive — `"a,,b"` has three fields and the middle one is
  empty, and a reader that cannot see that cannot round-trip.

- `[mem.str.view]` All three yield **views**: every yielded `str` is a
  subslice of the receiver's own storage — the same `{ptr, len}`
  representation `bytes()` and the `trim`/`get`/`strip_*` family
  already hand back — so iterating them allocates **nothing**, on every
  lane. This is a commitment, not an optimization note:
  `[mem.region.create.3]` charges every materialization to the ambient
  region and these operations perform none, which is what makes
  `for w in s.words()` legal under `#[noalloc]`. A `List[str]` in a
  non-iterating position is still an allocation — but the LIST is,
  never the strings inside it.

- `[mem.str.view.lend]` `s.bytes()` in an **argument position** is
  OFFERED as a lend, not a copy, and the lend is an optimization with a
  defined fallback — never a rule a program can violate. Which positions
  materialize is a rule of the language and not a property of a
  compiler: `s.bytes()` yields a view when it is *consumed on the spot*
  — iterated, indexed, asked for `len`/`count`/`is_empty`/`get`/
  `first`/`last`, or **passed as an argument to a function that only
  does those things with it** — and materializes a `List[byte]` in every
  other position, `let` bindings and returns included. Three cases at a
  call, decided by the callee's body: (1) a callee that only READS its
  parameter, in the positions above, is lent the receiver's own
  `{ptr, len}` and the call allocates nothing; the lend's deal is the
  region checker's, one scale down — the callee may read the bytes for
  the call's duration and may not keep them, and the caller's string
  stays borrowed across the call (a `str` is immutable at every tier,
  so nothing may change under the callee). (2) A callee whose use of
  the parameter this analysis cannot classify is not lent: the caller
  materializes for it, exactly as every caller did before views crossed
  calls. (3) A callee that provably KEEPS the parameter past the call —
  returns it, stores it, hands it on — is not lent either, for the same
  reason a region may not outlive its scope: the caller materializes.
  The compiler said so once, as W1004, until **wolf-lang#387 retired
  that warning (2026-09-15)**: wolf-lang#366 had already made every
  escape the analysis can PROVE a refusal in the CALLEE — E1002 or
  E1014, which names the problem where it can actually be fixed — so
  the warning either fired beside an error for one root cause (VOICE
  rule 5) or, on the one shape #366 leaves legal (a local that dies
  with the call), claimed something untrue. Cases (2) and (3) are now
  one verdict as well as one compilation: a copy, silently, exactly as
  every call did before views crossed calls. A callee that wants its
  own copy spells `copy bs`, which is a READ position (#387, sound
  only since #384 made native `copy` a real copy), so the call still
  lends for free and the copy happens once, inside the callee, where
  the program spells it. **The copy is observable only
  in cost**: in every case the program means what it meant when views
  materialized everywhere, and no program has a meaning under a lend
  that it lacks under the copy. There is deliberately no way to spell
  "keep these bytes and do not copy them", because that spelling has
  no meaning that is not a dangling `{ptr, len}`. A byte view has no
  write path in any position (`[mem.str.get]`'s UTF-8 guarantee
  survives construction: nothing may forge a `str` by writing one's
  bytes). *History:* `17cadba`–`04daf40` refused case (3) as E1015; `5d0d3ac` retired
  the refusal in favour of the copy-and-warn (#107, #108).

(Appended 2026-08-27 — wolf-std F-0018 / issue #17, the third
leg of the boundary-primitive family: `get` gave the recoverable
slice, `bytes()` the byte view, and this gives the scan that advances
by real UTF-8 width. The first version shipped it as `List[int]` and deliberately
left the `char` type a named open item; `a900b8c` ruled the type —
`[type.char]` — and this clause now speaks it. The width-walk
identity below is the original's, verbatim: the byte extent was a function of
the scalar's value before the value had a type, and it still is.)

- `[mem.str.chars]` `s.chars()` yields the **Unicode scalar values**
  encoded in `s`, in string order, one per code point, as `char`s —
  `List[char]` (`[type.char]`), materialized like `bytes()` (the
  zero-copy iterator view is the same trait follow-on `bytes()` names).
  The elements are exactly what UTF-8 decoding of `s`'s bytes
  produces; every `str` is valid UTF-8 (`[mem.str.get]`), so the
  decode is total — no yield is an error case, and a surrogate or
  out-of-range value cannot appear, which is precisely why every
  element fits `char`'s domain. The **byte extent of a yielded scalar
  `c` is determined by its value**: with `n = c as int` (total,
  `[type.char.cast]`), 1 when `n < 0x80`, 2 when `n < 0x800`, 3 when
  `n < 0x10000`, else 4. Hence the byte offset of the k-th code point
  is the sum of the widths before it, and a cursor advanced this way
  visits exactly the offsets `[mem.str.get]` accepts as boundaries —
  the identity that makes a byte-offset scanner writable in library
  code. `"".chars()` yields nothing; `s.chars().len` is the
  code-point count, `s.len` the byte count, and the two agree exactly
  when `s` is ASCII. The byte tier has its element type — `byte`
  (`[type.byte]`): `bytes()` returns `List[byte]` (wolf-lang#236,
  wolf-lang#231 — `List[int]` until then; the eight byte-producing
  and byte-consuming builtins moved together, and a program that did
  arithmetic on a byte without `as int` reads the E0401 note that
  names the cast), and `char` is the scalar tier, never a byte.

(Appended 2026-09-09, wolf-lang#272 — wolf-lang#265. The parse family. Every
implementation served `str.to_int()` — the reference interpreter
since before 0.1.13, wolf-std's corpus, the book's first chapter, and
from wolf-lang#269 both compiler tiers — and no clause said a word about it:
`grep to_int spec/` was empty. Four agreeing implementations of an
unwritten rule are four chances to drift apart on the next input, so
the rule is written down here, in the `[mem.str]` group because
parsing is a read of the string's bytes by a builtin method, the same
register as searching and splitting. The witnesses predate the
clause: `corpus/strings/to_int.lu` is the battery and
`corpus/rows/to_int_parse.lu` the row leaving `main`. One thing does
change: the row's spelling.)

- `[mem.str.parse]` The parse family is **one method: `to_int`**.
  `to_float` and `to_bool` do not exist — not "not yet": a float parse
  needs the float TEXT grammar ruled (exponents, `inf`/`nan`, `_`,
  hex floats — `5be3dd2` ruled only the rendering direction, shortest
  round-trip), and a bool parse has no row to answer that
  `s == "true"` does not already answer. A lane that serves either
  has diverged. The row is the **lowercase, payload-free mark
  `parse`**: the text did not parse. Until wolf-lang#272 every implementation
  spelled it `NotAnInt`, the one CapCase payload-free tag on the
  builtin surface — and the language's own pact says otherwise:
  payload-free marks are lowercase bare words and CapCase names a
  payload's type (W0603 warns a program that breaks it, and lists
  `parse` among its examples); the OS families spell their conditions
  that way (`not_found`, `denied`, `utf8`, `closed`), and the json
  builtins already answer `parse` for exactly this condition, text
  that is not the shape asked for. One mark per condition, never per
  method (the wolf-std taxonomy), so a second parser would share it.
  Weighed and rejected: blessing `NotAnInt` because four
  implementations had copied it — a spec that enshrines a spelling
  the compiler's own lint calls a contradiction is worse than one
  wave's rename. The cost, stated: the interpreter's builtin and its
  two tests (wolf-interp), the book's chapter 1 (one printed block,
  two lines of prose, exercise 6-9 and its solution — which also
  declares a CapCase mark W0603 will flag), and here the three
  implementations, their tests and two witnesses; the compiler moves
  first, the mirror and the book in the same wave. The row carries no
  payload: the text is the caller's, and a payload would copy it.
- `[mem.str.to_int]` `s.to_int() -> int ! {parse}`. The surrounding
  `[mem.str.ws]` run is **ignored** — exactly the set `trim` removes,
  so `s.to_int()` and `s.trim().to_int()` are one value on every
  input. What remains must be an **optional sign (`+` or `-`)
  followed by one or more ASCII digits `0`–`9`**, and the number they
  spell must fit `int`; that number is the value. Leading zeros are
  digits (`"007"` is `7`), `"+5"` is `5`, `"-0"` is `0`. **Everything
  else is the row `parse`, never a trap**: the empty and the blank
  text, a sign alone, an interior space, a `_` separator, a radix
  prefix (`0x10`), a fraction, an exponent, a non-ASCII digit
  (U+0663), trailing text (`12a`) — and a magnitude outside `int`'s
  range (`9223372036854775808`), because there is no `int` the text
  names and X3 forbids a quiet wrap (the interpreter parsed a wider
  integer there until wolf-interp#69; both machines answer the row
  from lupin 0.1.28). The grammar is deliberately the literal's
  integer subset without its conveniences: `1_000` and `0x10` are
  things a PROGRAM spells, and a value read from the world gets no
  such courtesy.

(Appended 2026-09-10, wolf-lang#296 — wolf-lang#293. A `str` is immutable at
every tier; the chapter said so only in passing, inside
`[mem.str.view.lend]`'s parenthesis, and the compiler answered
`s[a..b] = …` with conservatism's voice — "cannot compile this yet …
not a bug in your program" — which told a reader the language would
one day allow it. It will not, and the rule is written down so the
refusal can cite it.)

- `[mem.str.imm]` **A `str` never changes after it is built.** Every
  operation on a `str` reads its bytes; the ones that yield a `str`
  yield a view of the receiver's own storage (`[mem.str.view]`) or a
  fresh string (`[type.str.concat]`, interpolation), never a write into
  it. Consequently an index or a slice of a `str` is **not a place**:
  `s[a..b] = v`, `s[i] = v`, and their compound forms are refused —
  E0416, naming the fix — in every profile, on every lane, and they
  are a type error, not a not-yet. The new text is built and assigned
  to the binding: `s = "{head}{bit}{tail}"` with the pieces sliced
  out, `s = head + bit + tail`, or `std.strbuf` when the loop is hot
  (`[type.str.concat.cost]`). This is what makes `[mem.str.view]`'s
  zero-copy views sound with no borrow bookkeeping — nothing can
  change under a view — and what `[mem.str.view.lend]` relies on when
  it lends a caller's bytes across a call. Witness:
  `typecheck/str_slice_assign.lu`.

---

- `[mem.dyn.unsize]` A trait object is constructed by an **explicit
  cast, from a place**: `v as dyn Trait`, where `v` denotes a
  binding, a field, or an index, and the concrete type carries the
  coherence-unique impl of the dyn-safe trait. There is no implicit
  coercion — the coercion table grows by addition, never by a new
  implicit mechanism — and a temporary is refused (E0810): the pair's
  data half points AT the operand, and a temporary has no home to
  point into. The cast is a **shared lend of the place** for as long
  as the pair is needed: writes to and moves of the place while the
  pair lives are refused, the same deal as every other borrow in this
  chapter, one object at a time. A pair lives in a local or crosses a
  call as an argument; it does not (yet) cross a return, enter a
  container, a field, or a row — each of those is a borrow story not
  yet written, refused by name rather than guessed. The vtable the
  cast builds is `[abi.native.dyn]`'s: one content-interned table per
  (trait, impl) pair, slots in the dyn report's canonical order,
  shims owned by the table.

## Appendix A — `corpus/regions.lu`, clause by clause `[mem.appendix]`

```text
region r {                       -- [mem.region.create.1] sugar: create+open
    var pool = Pool[Node]()      -- [mem.region.create.3] allocates in r (ambient)
    var hs = List[handle Node]() -- [mem.shared.handle.1] handles; list in r
    for _ in 0..n { hs.push(pool.reserve()) }
                                 -- [mem.shared.handle.1] two-phase: reserve
    for i in 0..n {
        pool.init(hs[i], Node {  -- [mem.shared.handle.1] init fills the slot
            value: i,
            next: hs[(i + 1) % n],      -- [mem.region.intra.1] cycle: SAFE,
            prev: hs[(i + n - 1) % n],  --   handles within one pool region
        })
    }
    var sum = 0
    var cur = hs[0]              -- [mem.tier0.move.3] handle is Copy-shaped
    for _ in 0..n {
        sum += pool[cur].value   -- [mem.shared.handle.3] checked slot access
        cur = pool[cur].next     --   (generation valid: nothing freed)
    }
    sum                          -- [mem.tier0.move.1] value moves out of block
}                                -- [mem.region.intra.2] r freed WHOLESALE:
                                 --   pool, list, all nodes — one operation

let r2 = region(rc)              -- [mem.region.create.1] rc strategy
let config = in r2 { build_config() }
                                 -- [mem.region.create.3] `in` sets ambient
let frozen = freeze r2           -- [mem.region.freeze.1] deep imm, no copy;
                                 --   r2 consumed [mem.region.create.2]
```

Every allocation in the program traces to `[mem.region.create.3]`; every
free to `[mem.region.intra.2]` or `[mem.shared.drop]`. No lifetime is
written anywhere — that is the point.
