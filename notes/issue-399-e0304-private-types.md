# wolf-interp#399, its first program — a private type named from another module is E0304

`List[geometry.Hidden]()`, where `geometry` declares `struct Hidden` without `pub`, ran on lupin 0.1.63
where wolf 0.2.42 refuses it, E0304 at `Hidden`. Measured position by position, the compiler refuses a
private struct, enum or type alias of another module wherever a type is spelled, and lupin ran every
one: it defined every type item as visible and recorded only a type path's head. This change gives a
type item the visibility it was written with and records a type path's member, so the resolver's
existing E0304 check refuses each position at the member. (The issue's other two programs, E0301 and
E0418, are #407's.)

## 1. Forbidden

- No `unsafe`, no dependency, pin, spec, vendored, CI or toolchain change.
- A trait's visibility is not this change's; it stays as it was.
- The interpreter shares no code with the compiler: the issue's text, the specification's sentences
  and the released compiler's records are the inputs.
- No label, merge, tag, release or issue closed by this branch; no attribution trailer.

## 2. Inputs, verified

| input | re-derived |
|---|---|
| base | #398's head `a9e8aa8` (stacked on #405 to #408; trunk `b59cd01`), `vendor/upstream/PIN` `5f1f1c94` |
| the rule | E0304 for a private item named from another module: `[mem.static.4]` (a static), `[type.err.alias.qualified]` (an alias: "the resolver's own refusal for a private member"), the corpus row `resolve/private/` (a function); no clause states it for a type yet |
| wolf 0.2.42 | release archive sha256 `0ff7cdd717795bb239622a51078667a46312c2f386656496fc8fb90642c9ef98`, `fail(E0304)` at the member in every position: a generic argument `[52,58]`, a parameter `[31,37]`, a parameter's generic argument `[36,42]`, a struct literal `[47,53]`, a return type's generic argument `[38,44]`, an annotation `[51,57]`, a field `[46,52]`, a value type in brackets `[56,62]`, a private enum `[31,36]`, a private type alias `[31,37]`; the `pub` control `exit(0)`, `1 0` (checked machine) |
| lupin 0.1.63 | release archive sha256 `8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`: every one `exit(0)` |
| the machine | `collect` (`src/sema.rs`) defined a struct, an enum and a type alias as visible ("A type is usable wherever its module is"); `collect_type_refs` recorded a type path's head only ("type visibility is the checker's half") |

## 3. Prediction, scored

Committed first (`7ebb54c`, `notes/issue-399-e0304-prediction.md`).

- **Red at the base: hit.** At `3054576` every position ran `exit(0)`; the red take shows the ten refusal rows red and the
  `pub` control green.
- **Green at the change: hit.** At `90a5782` every row is `fail(E0304)` at the compiler's first
  error, and the `pub` control runs with the compiler's stdout digest.
- **What must not move: hit.** No corpus file changed its verdict (`run_corpus` 16 passed at the
  change); the conformance walk, the frontend snapshots and the library unchanged.

## 4. Decisions

- **Which items.** A struct (and `type N = struct { … }`), an enum and a type alias carry their written
  visibility, as a function, a binding and an error alias already did. A trait does not change here.
- **Which positions.** Every type path `m.T` records `T` as a visibility reference, as a value path
  already did; a bracket argument and a struct literal's path were value paths already, so they are
  judged by the same check once the item is private.
- **What is not refused.** A value of a private type reached without naming it (returned by a `pub`
  function, read through a field) is not: nothing names the type.

## 5. Evidence index

`notes/issue-399-e0304-evidence/` holds the takes (worktrees pinned to the commits named, an Apple silicon
Mac behind its build lock; paths written `$LANE`):

- `red-cebec4d.log`: the red take at `cebec4d` (branch `is91-take-red2`): #408's head with the row
  commits of the four issues and none of their changes, at CI's heavy-entry profile. `private_types`: 1
  passed (the `pub` control), 10 failed, every position.
- `dev-b48aa81.log`: the change's neighbours at `b48aa81` (before the branch was restacked on #398's
  final head; the same patches): the library 800 passed, `private_types` 11 passed, `run_corpus` (16
  passed: no corpus verdict moved), `conformance`, `corpus_harness`, `frontend_snapshots`,
  `front_end_rulings_s288`, `qualified_type_args` and `use_scope` green.
- `final-81cc72e.log`: the final take at `81cc72e` (branch `is91-take-final4`), the four issues' heads
  stacked on #408's, at CI's heavy-entry profile (opt-level 2, debug assertions and overflow checks
  on): the library 800 passed, every lane row target green (`use_scope` 3, `private_types` 11,
  `read_param_escape` 20, and the first batch's four), `run_corpus`, `conformance`, `doc_truth` (the
  census) and every neighbouring target green.
- `clippy-81cc72e.log`: `cargo clippy --all-targets -- -D warnings` at the same tree, clean.

The pool's gauntlet record at the final head and its record of the plant are in the pull request.

## 6. Done-when

- [x] the prediction committed first (`7ebb54c`)
- [x] the rows red at the base (`3054576`)
- [x] green at the change (`90a5782`)
- [x] the neighbours green, `cargo fmt --check` and clippy clean
- [ ] the gauntlet at the final head, every `END … exit=0`
- [ ] the plant `is91-plant-399-e0304`, red by name at the ten refusal rows
