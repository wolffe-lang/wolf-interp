# wolf-interp#398 — a `use` binds its name for the file that wrote it

Two files of one module: `main.lu` imports `geometry`, `helper.lu` does not and calls
`geometry.area(1)`. wolf 0.2.42 refuses it, E0301 at the head in `helper.lu`; lupin 0.1.63 ran it,
because a call resolved through the module's merged imports. This change refuses a dotted name whose
module only a sibling file imports, in a value path and in a type path, as the compiler does.

## 1. Forbidden

- No `unsafe`, no dependency, pin, spec, vendored, CI or toolchain change.
- No change to how a module is found or loaded; a head no file of the module imports stays declined as
  before (`unsupported`, the module is never loaded).
- The interpreter shares no code with the compiler: the issue's text, the specification's sentences
  and the released compiler's records are the inputs.
- No label, merge, tag, release or issue closed by this branch; no attribution trailer.

## 2. Inputs, verified

| input | re-derived |
|---|---|
| base | #408's head `7ebc8e1` (trunk `b59cd01` with #405 to #408 stacked), `vendor/upstream/PIN` `5f1f1c94` |
| the rule | no clause of its own yet; the specification reads per file in `[type.err.alias.qualified]` ("one this file bound with `use m.Alias`") and `[type.method.home]` ("in a file that never wrote `use std.list` … `list` is still not in scope there"); the corpus's prose says "file-scoped" in `resolve/two_mod/main.lu` and `typecheck/method_scope/p.lu` |
| wolf 0.2.42 | release archive sha256 `0ff7cdd717795bb239622a51078667a46312c2f386656496fc8fb90642c9ef98`: the issue's program `fail(E0301)` at `helper.lu` `[25,33]`, "nothing named `geometry` is in scope … this file does not import it", help `add use geometry`; the same in a type position, `fn helper(s: geometry.Sq)`, at `helper.lu` `[13,21]`; both files importing, `exit(0)`, `5` (checked machine) |
| lupin 0.1.63 | release archive sha256 `8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`: the issue's program `exit(0)`, `5`; the type position `exit(0)`, `2` |
| the machine | `src/sema.rs`'s module doc says `use` binds "file-scoped", and `unused_check` judges per file (E0305); but calls and types resolve through `Module::use_paths`, merged across the module's files |

## 3. Prediction, scored

Committed first (`d940ae3`, `notes/issue-398-prediction.md`).

- **Red at the base: hit.** At `3e2749e` the issue's row ran `exit(0)`, `5`; the red take shows it and the type-position
  row red, the control green.
- **Green at the change: hit.** `use_binds_for_its_file` is `fail(E0301)` at `helper.lu` `[25,33]`, the
  compiler's first error; `type_in_a_file_that_did_not_import` at `[13,21]`; the control runs.
- **What must not move: hit.** No corpus file changed its verdict (`run_corpus` 16 passed at the
  change; the conformance walk, the frontend snapshots and the library unchanged).

## 4. Decisions

- **Which heads.** The first segment of a dotted value path or type path. A head this file imports, a
  head any parameter, local or `match` binding of the file spells (per file, which errs toward saying
  nothing), an item of the module and the module's own name are never judged. Only a head that names
  a module the program loaded because another file of the same module imports it under that name is
  refused.
- **Not a pattern or a row.** A dotted tag in a pattern or an error row is structural (`io.Error`) and
  is not read as a module reference here.
- **Where in the chain.** After the unused-import check and before the rest, with the other module
  laws.

## 5. Evidence index

`notes/issue-398-evidence/` holds the takes (worktrees pinned to the commits named, an Apple silicon
Mac behind its build lock; paths written `$LANE`):

- `red-cebec4d.log`: the red take at `cebec4d` (branch `is91-take-red2`): #408's head with the row
  commits of the four issues and none of their changes, at CI's heavy-entry profile. `use_scope`: 1
  passed (the control), 2 failed, `use_binds_for_its_file` and `type_in_a_file_that_did_not_import`.
- `dev-a22859a.log`: the change's neighbours at `a22859a`: the library 800 passed, `use_scope`, `run_corpus`
  (16 passed: no corpus verdict moved), `conformance`, `corpus_harness`, `frontend_snapshots`,
  `front_end_rulings_s288`, `qualified_type_args` and `try_row_inclusion` green.
- `final-81cc72e.log`: the final take at `81cc72e` (branch `is91-take-final4`), the four issues' heads
  stacked on #408's, at CI's heavy-entry profile (opt-level 2, debug assertions and overflow checks
  on): the library 800 passed, every lane row target green (`use_scope` 3, `private_types` 11,
  `read_param_escape` 20, and the first batch's four), `run_corpus`, `conformance`, `doc_truth` (the
  census) and every neighbouring target green.
- `clippy-81cc72e.log`: `cargo clippy --all-targets -- -D warnings` at the same tree, clean.

The pool's gauntlet record at the final head and its record of the plant are in the pull request.

## 6. Done-when

- [x] the prediction committed first (`d940ae3`)
- [x] the row red at the base (`3e2749e`)
- [x] green at the change (`a22859a`), with the type-position row and the control (`adfa4f4`)
- [x] the neighbours green, `cargo fmt --check` and clippy clean
- [ ] the gauntlet at the final head, every `END … exit=0`
- [ ] the plant `is91-plant-398`, red by name at `use_binds_for_its_file` and
      `type_in_a_file_that_did_not_import`
