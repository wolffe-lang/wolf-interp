# wolf-interp#399 — a module's type as a generic argument: E0301 and E0418

`List[geometry.Nope]()` (no such item) and `Map[geometry.Point, int]()` (a struct as a key) ran on
lupin 0.1.63 where wolf 0.2.42 refuses them, E0301 and E0418. The constructor-site check read a bracket
argument as the type it spells only when it was one name, so a qualified one was never resolved. This
change resolves `m.T` there as a signature's type is resolved. The issue's third program, a private
type named from another module (E0304), is not this change's: whether type visibility is the
resolver's is a question the specification does not answer yet, and this machine's treatment of a
private type is unchanged.

## 1. Forbidden

- No `unsafe`, no dependency, pin, spec, vendored, CI or toolchain change.
- No visibility judgement for types (the E0304 half waits on its ruling).
- The interpreter shares no code with the compiler: the clauses, the issue's text and the released
  compiler's records are the inputs.
- No label, merge, tag, release or issue closed by this branch; no attribution trailer.

## 2. Inputs, verified

| input | re-derived |
|---|---|
| trunk | `b59cd01`, lupin 0.1.63 plus 32 commits, `vendor/upstream/PIN` `5f1f1c94` |
| the clauses | `[gram.amb.brackets]` (bracket arguments resolved in sema) and `[type.map.key]` ("E0418 where the key is spelled — in `Map[K, V]()` and in a signature position alike"), the same text at the pin and at `v0.2.42` |
| wolf 0.2.42 | release archive sha256 `0ff7cdd717795bb239622a51078667a46312c2f386656496fc8fb90642c9ef98`: `List[geometry.Nope]()` `fail(E0301)` at `[52,56]`, "module `geometry` has no item named `Nope`" (record sha256 `2d4bd7d3…557c`); `Map[geometry.Point, int]()` `fail(E0418)` at `[42,56]`, "`Point` cannot be a `Map` key" (`10ac0bb0…d661`); the private type `fail(E0304)` at `[52,58]` (`3d354aef…2610`, not this change's) |
| lupin 0.1.63 | release archive sha256 `8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`: all three `exit(0)`, `0` |
| the machine | `RowWalk::container_args` (`src/sema.rs`) read only a single-segment bracket argument as a type; `qualified_head` already answered `fn f(x: geometry.Nope)` E0301 and `map_key_refusal` answered `fn f(m: Map[geometry.Point, int])` E0418 |

## 3. Prediction, scored

Committed first (`c99e49f`, `notes/issue-399-prediction.md`).

- **Red at trunk's code: hit.** At `e55a196` both rows ran to `exit(0)`, `0`.
- **Green at the change: hit.** At `862a4c6` `generic_arg_missing_item` is `fail(E0301)` at `[52,56]`
  and `map_key_qualified_struct` `fail(E0418)` at `[42,56]`, the compiler's first errors.
- **The control and what must not move: hit** (the evidence index's green take).

## 4. Decisions

- **Which qualified names.** A two-segment bracket argument `m.T` whose head is a module the file's
  module uses and the program loaded, and is not shadowed by a local binding (that bracket may be an
  index). E0301 when `m` declares no `T`; E0418 when it is the key of `Map[…]()` and `T` is one of
  `m`'s structs. A key that names an enum or an alias of `m` is left as it was: this machine reads an
  enum's or an alias's meaning nowhere else in this check either.
- **Which report.** The earlier of the single-name and the qualified refusal, as the compiler reports
  its first.

## 5. Evidence index

`notes/issue-399-evidence/` holds the takes (worktrees pinned to the commits named, an Apple silicon
Mac behind its build lock; paths written `$LANE`):

- `red-9f9704c.log`: the red take at a local merge of this branch's rows (`e55a196`) with three
  sibling branches' rows; `qualified_type_args`: 0 passed, 2 failed.
- `final-759eebc.log`: the green take at `759eebc`, a local merge of the four branches' final
  changes (branch `is91-take-final2`), at CI's heavy-entry profile (opt-level 2, debug assertions
  and overflow checks on): the library 800 passed, `qualified_type_args` 3 passed, and
  every neighbouring target in it green.
- `clippy-fde53ad.log`: `cargo clippy --all-targets -- -D warnings`, clean, at `fde53ad` (branch
  `is91-take-final3`): the same four branches after clippy's one finding at `759eebc`, a hand-written
  `iter().any` in the qualified-argument check, which `fbecb0b` (#399's branch) writes as `contains`.

The gauntlet record at the final head and the plant record are in the pull request.

## 6. Done-when

- [x] the prediction committed first (`c99e49f`)
- [x] the rows red at trunk's code (`e55a196`)
- [x] green at the change (`862a4c6`)
- [x] the neighbours green, `cargo fmt --check` and clippy clean (`final-759eebc.log`,
      `clippy-fde53ad.log`)
- [ ] the gauntlet at the final head, every `END … exit=0`
- [ ] the plant `is91-plant-399`, red by name at `generic_arg_missing_item` and
      `map_key_qualified_struct`
