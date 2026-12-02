# wolf-interp#404 — a `read` parameter's value stored into a `mut` parameter is E1002

`fn replace(mut out: List[int], b: List[int]) { out = b }` stores a value it was only lent into its
caller's place. wolf 0.2.42 refuses it, E1002 at the place `out`; lupin 0.1.63 ran it. The program is
the pinned corpus's `memory/read_param_escape_mut.lu`, word for word. This change extends #402's
static check to the store.

## 1. Forbidden

- No `unsafe`, no dependency, pin, spec, vendored, CI or toolchain change.
- No trap, and no store judged that copies: an index store (`m[k] = v`) and a method call
  (`(mut out).push(b)`) are not this rule's.
- The interpreter shares no code with the compiler.
- No label, merge, tag, release or issue closed by this branch; no attribution trailer.

## 2. Inputs, verified

| input | re-derived |
|---|---|
| base | #402's head `36eb787`, `vendor/upstream/PIN` `5f1f1c94` |
| the clause | `[mem.tier0.mode.read]`: "… stored into module state or into a `mut` parameter … is E1002"; a plain index store copies (`memory/index_store_read_param.lu`, `run(exit=0)`), and the builtin `push` copies its element (`[mem.region.edge.elem]`) |
| wolf 0.2.42 | release archive sha256 `0ff7cdd717795bb239622a51078667a46312c2f386656496fc8fb90642c9ef98`: `out = b` `fail(E1002)` at `[51,54]`, the place; `let c = b` then `out = c` at `[65,68]`; `out.items = b` at `[79,88]`, the place `out.items`; `(mut out).push(b)` accepted |
| lupin 0.1.63 | release archive sha256 `8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`: every one runs |

## 3. Prediction, scored

Committed first (`f667f3a`, `notes/issue-404-prediction.md`).

- **Red at the base: hit.** At `839e2b2` (in the red take's tree, `cebec4d`) the three rows ran and the corpus file was
  conservatism; the red take shows the four rows red.
- **Green at the change: hit.** At `b1fc17f` the three rows are `fail(E1002)` at the compiler's
  places, and `read_param_escape_mut.lu` matches.
- **The run ledger and the census: hit.** The one file left by name; on Unix 954 entries reach `run`,
  903 match, 58 conservatism; on Windows 963, 908, 58.
- **What must not move: hit.** `index_store_read_param.lu` and `read_param_move_legal.lu` still run;
  `read_param_escape_static.lu`, a store into module state, stays declined by name.

## 4. Decisions

- **Which stores.** A plain `=` into a `mut` parameter, the whole parameter or a chain of fields from
  it, whose value carries a lent parameter by #402's reading. An index anywhere in the place copies and
  is not judged; a compound assignment is not a store of the value.
- **Span.** The assigned place, the compiler's.

## 5. Evidence index

`notes/issue-404-evidence/` holds the takes (worktrees pinned to the commits named, an Apple silicon
Mac behind its build lock; paths written `$LANE`):

- `red-cebec4d.log`: the red take at `cebec4d` (branch `is91-take-red2`): #408's head with the row
  commits of the four issues and none of their changes, at CI's heavy-entry profile. `read_param_escape`:
  `stored_into_mut`, `stored_through_a_local`, `stored_into_a_field` and `read_param_escape_mut_corpus_row` red.
- `final-81cc72e.log`: the final take at `81cc72e` (branch `is91-take-final4`), the four issues' heads
  stacked on #408's, at CI's heavy-entry profile (opt-level 2, debug assertions and overflow checks
  on): the library 800 passed, every lane row target green (`use_scope` 3, `private_types` 11,
  `read_param_escape` 20, and the first batch's four), `run_corpus`, `conformance`, `doc_truth` (the
  census) and every neighbouring target green.
- `clippy-81cc72e.log`: `cargo clippy --all-targets -- -D warnings` at the same tree, clean.

The pool's gauntlet record at the final head and its record of the plant are in the pull request.

## 6. Done-when

- [x] the prediction committed first (`f667f3a`)
- [x] the rows red at the base (`839e2b2`)
- [x] green at the change (`b1fc17f`)
- [x] the corpus file out of the run ledger by name, the census moved with it
- [x] the neighbours green, `cargo fmt --check` and clippy clean
- [ ] the gauntlet at the final head, every `END … exit=0`
- [ ] the plant `is91-plant-404`, red by name at the three refusal rows and the corpus row
