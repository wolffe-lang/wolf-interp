# wolf-interp#400 — `?` into a declared row that does not hold its tags is E0602

`?` propagates its operand's error out of the enclosing function, so the function's row must hold every
tag the operand can raise. lupin 0.1.63 had no such check anywhere: the issue's three programs ran, and
so did the pinned corpus's own `rows/negative/missing_tag.lu`. This change judges `?`'s width at the
resolve rung, where both rows are spelled, with the same discipline as the annotated-binding E0602
this machine already has: a `?` is judged only where both rows are known here.

## 1. Forbidden

- No `unsafe`, no dependency, pin, spec, vendored, CI or toolchain change.
- No judgement this reader cannot make with certainty: a builtin's row, a method call, an inferred or
  open receiving row, a row with a polymorphic tail, a `?` inside a closure, an `else`, a `scope`,
  `when` or `spawn` body are all left to run as before.
- E0604 (`?` in a function with no row at all) is not this change's; it is filed on its own.
- The interpreter shares no code with the compiler: the clauses, the issue's text and the released
  compiler's records are the inputs.
- No label, merge, tag, release or issue closed by this branch; no attribution trailer.

## 2. Inputs, verified

| input | re-derived |
|---|---|
| trunk | `b59cd01`, lupin 0.1.63 plus 32 commits, `vendor/upstream/PIN` `5f1f1c94` |
| the clauses | `[type.err.alias.transparent]` ("`?` propagates by width subtyping"), `[conc.select]` (E0602 is the code `?` reports when a declared row lacks a tag), `[gram.item.error]` (a path that names no alias is one tag), `[type.err.alias.qualified]`, `[gram.type.row.flatten]`; the same text at the pin and at `v0.2.42` |
| wolf 0.2.42 | release archive sha256 `0ff7cdd717795bb239622a51078667a46312c2f386656496fc8fb90642c9ef98`: `-> int ! disk.Nope` `fail(E0602)` at `[60,73]` (record sha256 in the row's `compiler.json`), `-> int ! {other}` `fail(E0602)` at `[58,71]`, "this can also fail with `io`, `not_found`, which `probe`'s row does not include", the whole `disk.size(p)?` |
| lupin 0.1.63 | release archive sha256 `8e6a14d7192170275af558f7258f1705c70ea9b7b7721ef87db9949d20d4482a`: all three of the issue's programs `exit(0)`, `3` |
| the corpus | `rows/negative/missing_tag.lu` and `rows/negative/open_into_closed.lu` pin `fail(E0602)`; the run ledger carried them as `exit(0)` and `exit(1)` from 2026-08-09 (`5ef5919`, `50d0aa6`) to this change, 114 days |

## 3. Prediction, scored

Committed first (`15c06c1`, `notes/issue-400-prediction.md`).

- **Red at trunk's code: hit.** At `8ceafa8` the two programs ran to `exit(0)`, and both corpus files
  were judged conservatism, not a match.
- **Green at the change: hit, after two misses.** The first take of the change (`24d57f3`) refused one
  file the compiler runs, `generics/two_level_raise.lu`: its rows name a generic parameter as a
  polymorphic tail (`-> int ! {TooBig(int), E}`), and the check read `E` as a tag. The corpus walk at
  that take moved exactly three files: the two predicted, and this one. The row that holds it
  (`generic_tail_corpus_row_runs`, `cb2bbd5`) was red there through the conformance walk, and green at
  `388482f`, which reads such an entry as a tail and never judges a row that spells one.
- **A second miss, read alone.** The take at the final heads (`8b87e90`) refused
  `rows/error_alias_qualified/main.lu` read alone, as the conformance walk reads every file: it names
  `disk.IoErrors`, an alias of a module that is not loaded there to expand it, and the check called it a
  tag. The row that holds it (`qualified_alias_read_alone_is_not_judged`, `039452c`) and the fix
  (`1cc4727`: a qualified entry is a tag only when its head is a loaded module that declares no alias of
  that name, and a name a `use` binds is never one) followed. A scan of every corpus file with a `?`,
  each read alone by that tree's `lupin check`, found no other.
- **The run ledger moved exactly as predicted**: the two files left it, by name, in `24d57f3`, and the
  census moved with them (961 entries reach `run`, 896 match, 65 conservatism, on Unix).

## 4. Decisions

- **Where the receiving row comes from.** The enclosing function's declared row, read through every
  layer, an entry that names no alias kept as the tag it is (`disk.Nope`). An inferred `-> !T` row, an
  open one, one with a polymorphic tail, and one that spells an entry this reader cannot call a tag
  (an alias by name, a name a `use` binds, a qualified entry of a module not loaded) are never judged.
- **Which operands.** A direct call of a module `fn` or a `use`d module's `pub fn` (its spelled row, or
  the row its body infers), or a local whose annotation spells a row. Builtins are left out on purpose:
  their rows here are this machine's transcription of the host table, and a transcription error would
  refuse a program the compiler runs.
- **E0604 apart.** The same `?` in a function with no row is a different condition and code; it is
  filed on its own rather than folded in here.

## 5. The run ledger: rows that pin an error this machine does not give

The run ledger had carried `missing_tag.lu` and `open_into_closed.lu` since the `rows/` tier arrived,
which is the ledger working as designed: it lists every file that RUNS, and a file whose header pins a
static refusal this machine does not make is judged conservatism there, not a mismatch. They are not
the only such rows. The published lupin 0.1.63's own corpus walk judges 66 entries conservatism (67 at
trunk's census before this change, 65 after it), every one a `fail(CODE)` header this machine runs:

| code | n | files |
|---|---|---|
| E0401 | 4 | `typecheck/coerce_no_widening.lu`, `generic_bind_scalar.lu`, `if_branch.lu`, `numlit_ambiguity_named.lu` |
| E0405 | 1 | `typecheck/ambiguous.lu` |
| E0415 | 5 | `typecheck/list_lit_elem_unfit.lu`, `numlit_binding_literal.lu`, `numlit_binding_literal_call.lu`, `numlit_binding_literal_term.lu`, `numlit_fit.lu` |
| E0504–E0510 | 7 | `traits/coherence_orphan/`, `prim_impl_orphan/`, `coherence_uncovered.lu`, `coherence_overlap.lu`, `dyn_generic_method.lu`, `dyn_assoc_escape.lu`, `dyn_self_position.lu` |
| E0602 | 2 | `rows/negative/missing_tag.lu`, `open_into_closed.lu` (this change) |
| E0605, E0606, E0609 | 3 | `rows/negative/pub_inferred.lu`, `payload_mismatch.lu`, `nested_row_conflict.lu` |
| E0707 | 1 | `comptime/norm_witness.lu` |
| E0801, E0803, E0807, E0808 | 6 | `typecheck/match_arm_product_nonexhaustive.lu`, `match_missing.lu`, `match_str_nonexhaustive.lu`, `method_ambiguous.lu`, `method_scope/main.lu`, `pattern_shape.lu` |
| E1001 | 4 | `memory/elem_dyn_move_const_read.lu`, `elem_dyn_take_while_mut.lu`, `field_shorthand_closure.lu`, `field_shorthand_task.lu` |
| E1002 | 13 | `memory/byte_view_escape.lu`, `elem_dyn_dyn_loan.lu`, `elem_dyn_mut_pair.lu`, `elem_dyn_nested_call.lu`, `elem_loop_nonliteral_range_mut.lu`, `elem_offset_negative_mut.lu`, `elem_offset_nonliteral_mut.lu`, `nested_fn_read_param_return.lu`, `read_param_escape_field.lu`, `read_param_escape_generic.lu`, `read_param_escape_local.lu`, `read_param_escape_mut.lu`, `read_param_return.lu` |
| E1003, E1004, E1006, E1008 | 4 | `memory/borrow_escape.lu`, `region_scalar_list_store.lu`, `shared_cycle.lu`, `view_set_violation.lu` |
| E1010–E1014 | 9 | `memory/region_net_read_return.lu`, `region_outer_write_refused.lu`, `region_scalar_list_mut.lu`, `region_open_ancestor.lu`, `region_freeze_write.lu`, `elem_dyn_iter_mut.lu`, `nested_fn_read_param_write.lu`, `read_param_rebind_take.lu`, `read_param_rebind_write.lu` |
| E1601–E1607 | 7 | `ct/branch_secret.lu`, `index_secret.lu`, `callind_secret.lu`, `divmod_secret.lu`, `membrane.lu`, `checked_secret.lu`, `public_typo.lu` |

At trunk a 67th joins them, `memory/elem_pool_handles_one_place.lu` (E1002), which trunk's Pool places
now run rather than decline.

Three of them are this change's family and still conservatism after it: `payload_mismatch.lu`
(E0606, a tag whose payload types disagree), `pub_inferred.lu` (E0605) and `nested_row_conflict.lu`
(E0609). Nothing in the ledger tells a deliberate conservatism row (the borrow checker's E1002 family,
the constant-time E16xx) from a check this machine simply never got to (the row family above); the
ledger's comments do, row by row. That is the finding: a pinned refusal can sit in the run ledger
indefinitely, and only reading its comment says whether that is by design.

## 6. Evidence index

`notes/issue-400-evidence/` holds the takes (worktrees pinned to the commits named, an Apple silicon
Mac behind its build lock; paths written `$LANE`):

- `red-9f9704c.log`: the red take at a local merge of this branch's rows (`8ceafa8`) with three sibling
  branches' rows; `try_row_inclusion`: 0 passed, 4 failed.
- `green-4b2348a.log`: the first take of the change, stopped once its result was known: the library
  and the lane rows pass, and the conformance walk names `generics/two_level_raise.lu`.
- `corpus-diff-4b2348a.txt`: every corpus entry whose verdict that tree's `lupin corpus` moved against
  the published 0.1.63's.
- `final-8b87e90.log`: the take after the first fix, at `8b87e90` (branch `is91-take-final`): the
  conformance walk names `rows/error_alias_qualified/main.lu`, read alone; every other target green.
- `final-759eebc.log`: the green take at `759eebc`, a local merge of the four branches' final
  changes (branch `is91-take-final2`), at CI's heavy-entry profile (opt-level 2, debug assertions
  and overflow checks on): the library 800 passed, `try_row_inclusion` 8 passed,
  `conformance` 10 passed, `run_corpus` and `doc_truth` (the census) green, and every neighbouring
  target in it green.
- `clippy-fde53ad.log`: `cargo clippy --all-targets -- -D warnings`, clean, at `fde53ad` (branch
  `is91-take-final3`): the same four branches after clippy's one finding at `759eebc`, a hand-written
  `iter().any` in the qualified-argument check, which `fbecb0b` (#399's branch) writes as `contains`.

The gauntlet record at the final head and the plant record are in the pull request.

## 7. Done-when

- [x] the prediction committed first (`15c06c1`)
- [x] the rows red at trunk's code (`8ceafa8`)
- [x] green at the change, each miss held by its own row (`24d57f3`; `cb2bbd5`, `388482f`; `039452c`, `1cc4727`)
- [x] the two corpus files out of the run ledger by name, the census moved with them
- [x] the neighbours green, `cargo fmt --check` and clippy clean (`final-759eebc.log`,
      `clippy-fde53ad.log`)
- [ ] the gauntlet at the final head, every `END … exit=0`
- [ ] the plant `is91-plant-400`, red by name at the issue's rows and the two corpus rows
