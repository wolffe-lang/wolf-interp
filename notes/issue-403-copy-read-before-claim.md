# wolf-interp#403 — a `Copy` read passed before its own `mut` claim lends nothing

A call that passes one place twice, first `read` and then `mut` (`f(n, mut n)` over an `int`,
`f(name, mut name)` over a `str`), trapped `exclusivity` on lupin 0.1.63 where wolf 0.2.42 runs it.
That is the one direction this machine must never take on its own: the compiler accepted the program
and the interpreter faulted on it. The cause was the order of the two arguments: a `Copy` read written
AFTER its claim was already read as an operand (`f(mut a, a)`, which trunk already runs), but one written BEFORE it
met no pending claim yet, so it was held as a `read` lend for the call, and the later claim met the
lend. This change withdraws that lend when the claim arrives.

## 1. Forbidden

- No `unsafe`, no new dependency, no pin, spec, vendored, CI or toolchain change: `vendor/upstream/`
  stays at `5f1f1c94`.
- The interpreter shares no code with the compiler: the clauses, the issue's text and the released
  compiler's records are the inputs, never the compiler's crates.
- No other argument shape moves: a non-`Copy` place passed `read` beside its own claim still traps,
  in either order; a `Copy` read with no claim beside it keeps its hold and its protector.
- No label, merge, tag, release or issue closed by this branch; no attribution trailer.

## 2. Inputs, verified

| input | re-derived |
|---|---|
| trunk | `b59cd01`, lupin 0.1.63 plus 32 commits, `vendor/upstream/PIN` `5f1f1c94` |
| the clauses | `[mem.tier0.excl.4]` and `[mem.region.escape]`, the same text at the pin and at wolf-lang `v0.2.42` (`95e4053f`) |
| wolf 0.2.42 | the `aarch64-apple-darwin` release archive, sha256 `0ff7cdd717795bb239622a51078667a46312c2f386656496fc8fb90642c9ef98` (binary `8fd2d8e3…bc4f`) |
| lupin 0.1.63 | the `aarch64-apple-darwin` release archive, sha256 `8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`: `trap(exclusivity)` on both of the issue's programs |
| the compiler's records | `wolf conform-run main.lu --json --checked` on each row's `main.lu`, stored as its `compiler.json`: the `str` program `exit(0)`, stdout `2\nxyz\n` (record sha256 `24e5e033…e3f3`); the `int` program `exit(0)`, `2\n7\n` (`3dcfc01b…4406`); the control `f(xs, mut xs)` over a `List[int]` `fail(E1002)` at `[174,176]`, "`xs` is lent for this call while `xs` goes `mut` in it" (`fdf5340a…5ba4`) |

## 3. Prediction, scored

Committed first (`5226de6`, `notes/issue-403-prediction.md`).

- **The two unit rows red at trunk's code: hit.** At `bfd8498` both trapped `exclusivity` at the claim
  ("`p.x` is accessed as `mut` while `p.x` is held as `read`"); the library's other 797 passed.
- **Green at the change: hit.** At `a42276f` the library's 800 pass, the two unit rows among them.
- **The compiler-held rows: hit.** `copy_str_read_before_claim` and `copy_int_read_before_claim` run to
  `exit(0)` with the compiler's stdout digests, and `non_copy_read_before_claim` traps `exclusivity`,
  the dynamic meaning of the compiler's E1002. These rows were added after the change (`2a8448e`),
  because the compiler's records were still queued when the change was committed; the plant shows
  them red without it.
- **What must not move: hit** (the evidence index's green take): the corpus walk and the run ledger,
  the fault and frontend snapshots.

## 4. Decisions

- **Withdraw at the claim, or look ahead.** (A) When a `mut` claim meets a `read` lend of a `Copy`
  value that an earlier argument of the same call made, withdraw that lend (its hold, its parameter
  tag, its protector) and enter the claim. (B) Before evaluating the arguments, scan the list for
  later `mut` arguments and read a `Copy` place as an operand when one would claim it. B would have to
  decide which place a later argument names before that argument runs, and an index inside it
  (`mut xs[g()]`) would run out of turn. **A, implemented.**
- **Which reads are withdrawn.** Only a `Copy` value's lend, and only by a claim of the same call on a
  conflicting place. A `Copy` read with no claim beside it keeps its Frozen protector, so
  `memory/prov_holy_grail.lu`'s load-hoisting fact is untouched.

## 5. Evidence index

`notes/issue-403-evidence/` holds the takes, each from a worktree pinned to the commit named, on an
Apple silicon Mac behind its build lock (two cargo jobs); paths in the logs are written `$LANE`:

- `red-9f9704c.log`: the red take. `9f9704c` is a local merge of this branch's rows (`bfd8498`) with
  three sibling branches' rows, so one build saw every lane row red; the library line is this
  branch's: 797 passed, 2 failed, the two rows above.
- `final-759eebc.log`: the green take at `759eebc`, a local merge of the four branches' final
  changes (branch `is91-take-final2`), at CI's heavy-entry profile (opt-level 2, debug assertions
  and overflow checks on): the library 800 passed, `copy_read_before_claim` 3
  passed, and every neighbouring target in it green.
- `final-8b87e90.log`: the take before it, at `8b87e90` (branch `is91-take-final`), which holds this
  branch's head unchanged: `divergence`, `region_machine` and `rule_registry` green
  there (its one red target, `conformance`, is the sibling width check's miss, fixed before `759eebc`).
- `clippy-fde53ad.log`: `cargo clippy --all-targets -- -D warnings`, clean, at `fde53ad` (branch
  `is91-take-final3`): the same four branches after clippy's one finding at `759eebc`, a hand-written
  `iter().any` in the qualified-argument check, which `fbecb0b` (#399's branch) writes as `contains`.

The gauntlet record at the final head and the plant record are in the pull request.

## 6. Done-when

- [x] the prediction committed first (`5226de6`)
- [x] the unit rows red at trunk's code, by name (`bfd8498`)
- [x] green at the change, with the compiler-held rows (`a42276f`, `2a8448e`)
- [x] the neighbours green, `cargo fmt --check` and clippy clean (`final-759eebc.log`,
      `final-8b87e90.log`, `clippy-fde53ad.log`)
- [ ] the gauntlet at the final head, every `END … exit=0`
- [ ] the plant `is91-plant-403`, red by name at `copy_str_read_before_claim`,
      `copy_int_read_before_claim` and the two unit rows
