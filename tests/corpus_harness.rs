//! The corpus harness over the pinned corpus.
//!
//! Green here means: every `//!` header in `upstream/corpus` is legible to
//! this implementation's own directive parser. It is a weak claim about wolf
//! and a strong claim about the two tracks agreeing on the directive grammar —
//! which is the only claim `7e138967` is entitled to make.

use std::path::{Path, PathBuf};

use wolf_interp::anchor;
use wolf_interp::corpus::{self, CorpusReport, Outcome};

fn upstream() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(wolf_interp::upstream_root())
}

fn report() -> CorpusReport {
    let root = upstream().join("corpus");
    corpus::walk(&root, Some(&upstream().join("spec"))).unwrap_or_else(|e| {
        panic!(
            "could not walk {}: {e}\n\
             hint: the corpus is a pinned submodule — run `git submodule update --init upstream`",
            root.display()
        )
    })
}

#[test]
fn every_header_in_the_pinned_corpus_parses() {
    let report = report();
    let failures = report.failures();
    assert!(
        failures.is_empty(),
        "unparseable corpus headers:\n{}",
        failures
            .iter()
            .map(|(path, reason)| format!("  {path}: {reason}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn the_walk_is_green() {
    assert!(report().is_green());
}

#[test]
fn the_pin_holds_the_corpus_we_think_it_does() {
    // A pin bump that changes the corpus size is a deliberate act; this test
    // makes it deliberate rather than silent (the compiler's progress-ledger rule).
    //
    // Ledger of deliberate bumps:
    //   4a002aa → 74 files (`4d9ed236`: typecheck tier added 5)
    //   28ab5c9 → 91 files (`2db56b73`: the compiler's `corpus/traits/` added 17 — 12 entries
    //             and 5 members across three module directories; no other tier
    //             moved, and no existing file changed).
    //   bd41920 → 103 files (`ad995d98`: the compiler's `corpus/rows/` added 12 — 9 entries
    //             and 3 members, the members being `rows/propagate/`'s three
    //             module files. One existing file changed content without
    //             changing the count: `grammar/bang_errunion.lu`. s16's
    //             `corpus/comptime/` and `corpus/faults/` tiers had NOT landed
    //             at this pin, so no dedupe against `tests/faults/` was owed —
    //             see that directory's README.)
    //   ecea37c → 128 files (`b8e33ab5`: s16's `corpus/comptime/` added 19 entries
    //             and `corpus/faults/` added 6 — the six fault-class programs
    //             this repo authored at `ad995d98` and upstreamed. Per
    //             `tests/faults/README.md`, the vendored copies are now the
    //             source of truth and the local twins of those six are gone;
    //             the local directory keeps only the region/handle programs the
    //             corpus still has no counterpart for. Two existing files
    //             changed content without changing the count: `regions.lu`
    //             gained `build_config` and `comptime.lu` was rewritten. All
    //             new files are entries, so the member count is unmoved.)
    //   8b04edf → 149 files (`069d5e0f`: the compiler's sema completion. `corpus/typecheck/`
    //             grew 16 (14 entries plus `typecheck/method_scope/`'s two
    //             members alongside its entry `main.lu`), `corpus/grammar/`
    //             added `receiver_moded.lu` + `intdot_exponent.lu`,
    //             `corpus/memory/` added `view_set_norm.lu`, and
    //             `corpus/rows/` added `open_row_growth.lu` +
    //             `negative/open_into_closed.lu`. One existing file changed
    //             content without changing the count: `regions.lu`'s tail now
    //             uses only specified semantics — `config.limit == 42` under
    //             `[mem.region.freeze.1]`'s "frozen data readable forever" —
    //             which is the change that finally made it RUN here.)
    //   79ceec6 → 158 files (`7a0de96a`: the `859df403` debts paid — `conc/
    //             freeze_publish.lu` reports through a channel and
    //             `conc/when_multi.lu` expects 223, closing DIV-2026-008/009;
    //             the same pin's compiler fixes E0210's span, closing
    //             DIV-2026-007. `corpus/memory/` grew 9: the three
    //             `region_infer_*` annotation-freedom demonstrations, the
    //             E1004/E1010 litmuses `region_conflict_params.lu` +
    //             `region_escape_local.lu`, plus `exclusivity.lu`,
    //             `mode_missing_mut.lu`, `mut_arg_temporary.lu` and
    //             `view_set_violation.lu`. 29 existing files changed only
    //             their `phase:` directive (typecheck → mem — the compiler's
    //             region-inference rung exists now), which moves nothing
    //             here.)
    //   843174f → 164 files (`7730fc52`: the S-batch pin. `corpus/memory/`
    //             grew 6 — the region-checker tier: `region_freeze_ok.lu`,
    //             `region_freeze_open.lu`, `region_freeze_write.lu`,
    //             `region_multiopen_values_ok.lu`, `region_open_ancestor.lu`,
    //             `region_transfer_open.lu`. Four existing files changed
    //             content without changing the count: `procs.lu` and
    //             `conc/proc_kill_defers.lu` are self-contained now (S-5
    //             resolved — they RUN), and `conc/message_passing.lu` +
    //             `conc/when_multi.lu` cite the new `[conc.chan.move]` /
    //             `[conc.when.*]` clauses in their `conforms:` lines.)
    //   cbde620 → 164 files (`d540cab2`: the compiler's shared tier. No file added or
    //             removed — ten existing files changed only their `phase:`
    //             directive: nine advance to `mem` (`regions.lu`,
    //             `memory/{handle_stale,move_ok,oob_bounds,prov_two_phase,
    //             region_ambient_ok,region_multiopen_ok,region_multiopen_swap,
    //             shared_ok}.lu`) and `memory/prov_holy_grail.lu` to
    //             `typecheck`. The same pin renders the §3.2 operator climb
    //             into `spec/grammar.ebnf` — checked against our `4d9ed236`
    //             transcription in `tests/spec_extract.rs`.)
    //   a0c4564 → 175 files (0.1.2: the pin taken for issue #8's fail-files.
    //             `corpus/typecheck/` grew 3 — `let_reassign.lu` +
    //             `let_compound_assign.lu` pin E0410 and
    //             `let_shadow_var_ok.lu` is the ok-twin (wolf-lang#2's
    //             missing pin). `corpus/memory/` grew 8 — the unsafe/checked
    //             tier: `checked_unsigned.lu`, `unsafe_assume_malformed.lu`,
    //             `unsafe_creation_not_use.lu`, `unsafe_door_borrow.lu`,
    //             `unsafe_door_misuse.lu`, `unsafe_raw_outside.lu`,
    //             `unsafe_sig.lu`, `unsafe_trusted.lu` — plus a `wolf.pkg`
    //             manifest, which is not a source file and moves nothing
    //             here. A handful of existing files changed only their
    //             `phase:` directive as the compiler's wir rung landed.)
    //   d147a54 → 177 files (0.1.3: the spec grows
    //             `[mem.iter.*]`, `[mem.str.*]`, `[conf.trap.assert]` and the
    //             postfix-row type grammar (290 anchors). The corpus grows 2:
    //             `rows/qmark_defer.lu` (the control witness — `?`, defer
    //             chains, or-patterns under guards) and
    //             `faults/assert_msg_holds.lu` (the #19 regression witness —
    //             a two-arg assert whose message is not a second condition).
    //             Many existing files advance their `phase:` to `wir` as the
    //             compiler's backend landed.)
    //   ad6cef7 → 183 files (0.1.4: the wolf-lang `6bfff9a`+wolf-lang `8a5747d` pin. The corpus grows 6:
    //             `memory/unsafe_c_alloc_native.lu` (the C-set native litmus —
    //             the c.calloc(n,size) witness, issue #13),
    //             `rows/eu_main_err_exit.lu` (the erring-`!int`-main pin:
    //             `error: <tag>` + exit 1), `typecheck/float_nan_cmp.lu`
    //             (IEEE ordered/unordered comparison — `nan != nan` is TRUE;
    //             wolf-lang#22), and `resolve/same_name/` — an entry plus two
    //             members whose `len`s share a name and a signature
    //             (wolf-lang#26). The two E0410 fail-files re-pin their
    //             `phase:` resolve → parse as wolf-lang `6bfff9a` moves the emission to the
    //             resolve rung — DIV-2026-010 closes.)
    //   f0da6e6 → 199 files (0.1.5: the five-lane fan-out pin — s32 tasks,
    //             wolf-lang `f0da6e6` channels, wolf-lang `01ab40c` str core, wolf-lang `5be3dd2` fmt/io/fs, wolf-lang `5fb500e` warnings.
    //             The corpus grows 16, all entries: `strings/` ×9 (the wolf-lang `01ab40c`
    //             builtin surface + `[mem.str.get]`, E0411, and the §7.4
    //             format-spec suite — E0412/E0413 and three rendering pins),
    //             `lints/` ×4 (the wolf-lang `5fb500e` `#[allow]` granularity files and the
    //             W1301 safety-comment lint, carrying the new `warns:`
    //             directive), `fs/` ×2 and `io/` ×1 (the wolf-lang `5be3dd2` fs/io tier —
    //             fs is unsupported-by-design here; `eprint` runs). The
    //             spec grows the `diag` namespace (303 anchors),
    //             `[mem.str.get]`, `[proto.record.warn]`/`[proto.cmp.warn]`,
    //             and the directive-matcher trailing-newline allowance in
    //             `[conf.directive.check]`.)
    //   13b811f → 221 files (0.1.6: the wave-four pin — #41 capture law,
    //             wolf-lang `b918bad` procs, wolf-lang `bcbae98` io reactor, s39/s40/#40 native str/List/fs.
    //             The corpus grows 22: `lints/` ×12 (the wolf-lang `955bb58` shared-analysis
    //             wave, every file a `warns:` ledger), `conc/` ×3
    //             (`when_nested.lu` E1103 and the wolf-lang `b918bad` proc pair),
    //             `projects/` ×3 (count, rpn, wordtree — the P-project
    //             witnesses), `net/` ×2 (wolf-lang `bcbae98`; sockets are outside this
    //             machine by design), `comptime/sandbox_net_socket.lu` and
    //             `test/assert_test.lu` (the wolf-lang `dae8ea0` `test` namespace). The
    //             spec grows `[mem.region.freeze.4]`, `[conc.chan.default]`
    //             and the wolf-lang `b918bad` and wolf-lang `bcbae98` schedule points.)
    //   e94b879 → 254 files (0.1.7: the wave-six pin — wolf-lang `73ea338` os/time/json,
    //             wolf-lang `feb29b8` match tier + X3 value paths, wolf-lang `e94b879` idiom lints. The
    //             corpus grows 33: `lints/` ×15 (the wolf-lang `e94b879` idiom-arbiter wave
    //             — W0310–W0316, W0603/W0604, W1002/W1003 — plus the
    //             literal-precise E0802 str-match file), `os/` ×4 and
    //             `time/` ×1 and `json/` ×2 (the wolf-lang `73ea338` tier), `faults/` ×5
    //             (the X3 value-path overflow litmuses — issue #21's
    //             witnesses), `memory/list_elem_assign.lu` (#55),
    //             `strings/match_str_dispatch.lu` +
    //             `typecheck/match_str_nonexhaustive.lu` (#54),
    //             `rows/handler_match_tags.lu` (#48),
    //             `traits/coherence_orphan/` ×3 and
    //             `typecheck/method_scope/` ×2 members(+entry counted),
    //             `comptime/sandbox_exec.lu` (the wolf-lang `73ea338` exec category). The
    //             spec grows `[proto.cmp.rung]` — 306 anchors.)
    //   26fa98e → 262 files (0.1.8: the wave-seven + wolf-lang `26fa98e` pin, the v0.1.0
    //             pairing — one lawful mid-pass re-pin when wolf-lang `26fa98e` merged.
    //             wolf-lang `3d5cee6` grows 5: `strings/empty_needle.lu` +
    //             `faults/repeat_negative.lu` (the `[mem.str.empty]`/
    //             `[mem.str.repeat]` rulings, #56/#57),
    //             `rows/else_tag_payload.lu` +
    //             `rows/negative/handler_uncovered.lu` (the `else |Tag(p)|`
    //             row-coverage rule E0809, #43/#59), and
    //             `comptime/fold_reaches_lane.lu` (the ctfe fold table —
    //             the compiler's engine; this machine still declines
    //             comptime by name). wolf-lang `26fa98e` grows 3 — the write-barrier mode-teeth
    //             fail-files `memory/read_param_write.lu` (E1014),
    //             `memory/mut_read_overlap.lu` (E1002) and
    //             `memory/list_mutate_while_iter.lu` (E1013), each this
    //             machine's trap(exclusivity) dynamic counterpart. The
    //             spec grows `[mem.str.empty]`, `[mem.str.repeat]`,
    //             §10 `[gram.version]` (grammar/1) and `[mem.iter.excl]`.)
    //   0b4e79c → 263 files (0.1.9: the c09-wave pin — wolf-lang `c650e73` release tier,
    //             wolf-lang `9107242` package manager, wolf-lang `8f49989` NATIVE CONCURRENCY. The corpus
    //             grows 1: `test/conc_schedules_test.lu` (the wolf-lang `8f49989`
    //             `--schedules=N` dogfood witness). Nine files' headers
    //             advance to phase `run` (8× `conc/` + `procs.lu` — the
    //             compiler executes conc natively now; this machine's
    //             claims were already `run`, so both machines execute the
    //             tier), `memory/prov_holy_grail.lu` moves typecheck → mem,
    //             and `conc/proc_cancel_defers.lu`/`conc/proc_link.lu`
    //             gain `-> !int` rows (`?` needs the row, E0604). The
    //             spec's only delta: `[conf.trap.map]`'s exclusivity row
    //             now names E1014's read-mode write barrier — 0.1.8's
    //             filed nit, closed upstream. Anchors stay 315.)
    //   613c3dc → 267 files (0.1.10: the mid-end/whole-program pin — wolf-lang `c055bf8`
    //             (the optimizer), the whole-program layer (clusters, body dedup, the frozen
    //             summary index) and wolf-lang `3b3c521` (diagnostics polish: 144 codes /
    //             30 warnings, the E-cascade cap and `--error-limit=N`).
    //             The corpus grows 4, all entries, all `phase: run` with
    //             `check: run(exit=0)`: `conc/select_two_timeouts.lu` (the
    //             #64 GVN cross-arm-dominance regression litmus — two
    //             timeout selects in one body) and the wolf-lang `c055bf8` kernel tier
    //             `kernels/hot_counter.lu`, `kernels/hot_scale_versioned.lu`
    //             and `kernels/churn_b3.lu` (the checked-arith elimination
    //             and region-promotion shapes the mid-end's gates read).
    //             All four run clean on this machine at first sight, so the
    //             run ledger grows 4 and coverage ratchets 102 → 103:
    //             `[conc.select.timeout]` is covered for the first time,
    //             cited by the new select litmus alone. The spec is
    //             UNCHANGED in this range — the mid-end and whole-program layers are compiler-internal
    //             and wolf-lang `3b3c521`'s catalog lives outside `spec/` — so anchors stay
    //             315 and no new clause needs a reading.)
    //   f8dca42 → 280 files (0.1.11: the semantics wave — wolf-lang `810973c` (the
    //             correctness cluster), wolf-lang `c7b7f02` (List element access lowers to
    //             a load), wolf-lang `fa1ede7` (containers allocate in the AMBIENT region,
    //             dynamically scoped per the caller-region rule), the byte view (`s.bytes()` is a view
    //             over the receiver's own storage) and wolf-lang `7935cbd` (an affine
    //             relational channel in the range analysis), plus wolf-lang `de9ad24`'s
    //             script mode. The corpus grows 13. Eleven run clean on
    //             this machine at first sight — including all four of the
    //             wave's semantic witnesses (`memory/region_container_
    //             reclaim.lu`, `memory/region_container_freeze_ok.lu`,
    //             `strings/byte_view.lu`, `strings/slice_boundary_sweep.lu`),
    //             which is the differential's real finding: the compiler
    //             moved its lowering and this machine's independent reading
    //             already agreed. Two land as static conservatism
    //             (`memory/region_escape_container.lu`'s E1010, a compile-
    //             time region judgement this machine does not make; and
    //             `conc/capture_mut_arg.lu`/`capture_mut_lend.lu` became
    //             MATCHES this round when the capture law grew its lend
    //             spellings — see `lint::Walk::capture_lend`). Coverage
    //             ratchets 103 → 107 and anchors 315 → 316: wolf-lang `de9ad24`'s
    //             `[gram.lex.shebang]` is the wave's only spec delta, and
    //             it needed a reading here — a `#!` line at byte offset
    //             zero is trivia to the lexer AND to the directive header
    //             parser, which is why `grammar/shebang.lu` arriving broke
    //             all 14 sibling files in `grammar/` until it was read.)
    //   4e316ad → 283 files (0.1.12: three compiler sprints, one spec-silent
    //             wave. wolf-lang `5b73bd8` (bench integrity — the release runtime is now
    //             actually linked into what the benchmarks measure), wolf-lang `430f5a4` (a
    //             REAL MISCOMPILE fixed: `region.foreign` roots are
    //             role-scoped, and the release tier had been folding a
    //             program whose answer is `x=5 y=7` down to `x=5 y=5`), and
    //             wolf-lang `e794ea7` (str equality lowers without a call; `str_from_utf8`
    //             is the language's first bytes-to-str path, and it
    //             validates). The corpus grows 3, one witness per sprint.
    //             `memory/foreign_root_aliasing.lu` and
    //             `strings/equality_lanes.lu` ran clean here at first sight
    //             — the miscompile witness in particular, which is the
    //             differential's finding in miniature: this machine never
    //             had the bug there was to fix, on any tier.
    //             `strings/from_utf8_border.lu` needed the builtin (see
    //             `builtin::call`'s `str_from_utf8` arm), which is the only
    //             implementation work this pin asked for. `spec/` is
    //             UNCHANGED in the range — `str_from_utf8` has NO clause,
    //             and is specified only by its prelude signature, its doc
    //             comments and that witness — so anchors stay 316 and the
    //             ratchet stays 107: the three new files cite `str.views`,
    //             `mem.str.get` and `mem.region.intra`, all already covered.)
    //   c9da6d9 → 303 files (`34e8c512`: the compiler's biggest fortnight —
    //             c19 native conc closes (loop-spawned procs own a COPY
    //             of their argument record), c21 monomorphization, c22
    //             dispatch (static, `call.ind`, the dyn pair), wolf-lang `de9b737`'s unsize
    //             (`v as dyn Trait`, places only), c23 range facts. The
    //             corpus grows 9: two conc loop witnesses, six generics
    //             witnesses, and `traits/dyn_temp_refused.lu`. EIGHT of
    //             nine run clean here at first sight — every generics and
    //             conc witness byte-matches, which is the differential's
    //             finding again: the compiler built monomorphization and
    //             this machine's tree-walking reading already agreed on
    //             every answer. The ninth is the unsize fail-pin (E0810, a
    //             place judgement this machine does not make): static
    //             conservatism, the designed class, and wolf-interp#31's
    //             disposition in one ledger row.)
    //   b522b8a → 327 files (`d5a02cff`: the c25/s105/front-end wave. The
    //             corpus grows 24 — 21 entries and 3 members: the closure
    //             build's seven-file family (six legal shapes plus
    //             `closure_borrow_write.lu`, wolf-interp#36's witness), the
    //             region-value tier (`region_value_return.lu` is #35's
    //             witness; pass/container/elem beside it), explicit generic
    //             application (`explicit_apply.lu` + its E0812 arity
    //             fail-pin, #34's first shape), the prim-impl pair
    //             (`prim_impl.lu` and the orphan module, #34's survivor),
    //             the variant-value and fn-value-import module witnesses,
    //             two wolf-lang `fc7fdec` kernels, and two net files for the tier this
    //             machine declines whole. Existing files changed content
    //             without changing the count, two of them check-visible:
    //             `brackets_generic_call.lu` pass → run(exit=0) (#111
    //             landed explicit application) and `prov_holy_grail.lu`
    //             phase mem → run (the capture-free callback lambda-lifts
    //             now).)
    //   1b149ba → 339 files (`e2dbd40d`: the wolf-lang `7187c6d` front-end wave. The corpus
    //             grows 12 — 10 entries and 2 members: the nested-fn
    //             twins (wolf-interp#38's witness pair), the leaf_twins
    //             module-identity witness with its two same-leaf members
    //             (wolf-interp#39), the nested-row pair (#34 — parses
    //             upstream now, sema refuses the meaning by name), the
    //             diverging-handler pair (#35 narrowed; the trap twin is
    //             the corpus's first `stdout=` pin on a trap verdict),
    //             `raw_fences.lu` (#76 — the fence-width decode family),
    //             and the E0414 entry-shape pair. One existing file
    //             changed check-visibly: `raw_interp_braces.lu` advanced
    //             `phase: wir` → `run` (the shared raw-decode debt paid;
    //             lupin's side was fixed at v0.1.10).)
    //   87405ac → 345 files (`67f58acf`: the wolf-lang `87405ac` ruling wave — the nested-row and declared-row rulings land
    //             upstream. The corpus grows 6, all entries, all `rows/`:
    //             the nested-row pair `nested_row_merge_payload.lu` (same tag, same
    //             payload, both layers — one tag, runs) and
    //             `negative/nested_row_conflict.lu` (same tag, DIFFERENT
    //             payloads — E0609, the priced cost), and the declared-row quartet
    //             `tag_arg_position.lu`, `tag_let_position.lu`,
    //             `tag_shadow_local.lu` (warns: W0305 at the use) and
    //             `negative/tag_undeclared_arg.lu` (the E0301 counter). Two
    //             existing files changed check-visibly without moving the
    //             count: `nested_row_param.lu` and `nested_row_return.lu`
    //             advance `phase: resolve` → `run` — the ruled flattening is
    //             what this machine always executed, so the pins now gate
    //             both machines. The spec grows `[gram.expr.tagident]` and
    //             `[gram.type.row.flatten]` — 346 anchors.)
    //   21b129e → 351 files (`1f425c53`: the wolf-lang `d27b5c9` and `21b129e` span — the crypto probe's
    //             debts paid. The corpus grows 6, all entries:
    //             `kernels/sha256_block.lu` (wolf-lang#130's flagship — one
    //             full SHA-256("abc") compression over wrapping[u64]),
    //             `generics/list_wrapping_elem.lu` (#132 — a
    //             `List[wrapping[u64]]` K-table load; its constants ride
    //             annotated `let`s because of THIS repo's #43),
    //             `typecheck/wrap_narrow_cast.lu` (#131 — narrowing
    //             `int as wrapping[u32]` is mask-to-width),
    //             `memory/mut_param_field_lend.lu` (#133 —
    //             `f(mut param.field)` re-lends the caller's slot at the
    //             field's offset), and wolf-lang `d27b5c9`'s header-promotion pair
    //             `kernels/hot_header.lu` + `hot_header_alias.lu`. One
    //             existing file changed content without moving a count or
    //             a check: `rows/tag_let_position.lu`'s header records
    //             that wolf-lang `21b129e` closed wolf-lang#122 (a raw row BINDS at
    //             `let`; only `?` propagates), so all three compiler lanes
    //             now agree with the spec reading this machine executes.
    //             The spec is UNCHANGED in the range — 346 anchors; the
    //             wrapping family still has no clause of its own, which
    //             is the spec gap wolf-interp#42's comment records.)
    //   da8582d → 361 files (`17c5318f`: the wolf-lang `da8582d` constant-time tier. The corpus
    //             grows 10, all entries: `corpus/ct/` adds eight taint
    //             witnesses — `branch_secret.lu`, `callind_secret.lu`,
    //             `checked_secret.lu`, `divmod_secret.lu`, `index_secret.lu`
    //             (the five sink classes, E1601-E1604/E1606), `membrane.lu`
    //             (E1605), `public_len.lu` (the `public(…)` exemption runs)
    //             and `public_typo.lu` (E1607) — and `corpus/kernels/` adds
    //             the two flagships `ct_cswap.lu` + `ct_tag_compare.lu`. The
    //             `ct` namespace is now REGISTERED here (spec/09-constant-
    //             time.md landed with `[ct.attr]`/`[ct.taint]`, every `ct.*`
    //             in anchors.json); before that registration these files'
    //             headers failed to parse, so `belongs` swept them into a
    //             sibling's module and every `main` collided (E0302). The
    //             ct/ sink witnesses are static E16xx refusals this dynamic
    //             machine does not check — they run as conservatism, not
    //             mismatch. The spec grows `spec/09-constant-time.md`; no
    //             existing corpus file changed content.)
    //   77466a3 → 374 files (`b682bcf3`: the wolf-lang `77466a3` numeric-literal tier. The corpus grows
    //             13, all entries: `corpus/typecheck/` adds nine
    //             `numlit_*` witnesses (adopt/propagate/default/value/ambig and
    //             the c2f flagship) plus `cast_int_to_float.lu`, and
    //             `corpus/faults/` adds three `cast_float_*` witnesses (#138 —
    //             truncate, overflow trap, NaN trap). The `type` namespace is
    //             now REGISTERED here (spec/10-types.md landed with the
    //             `[type.numlit]` family, every `type.*` in anchors.json);
    //             before that registration these files' headers failed to parse,
    //             so `belongs` swept them into a sibling's module and every
    //             `main` collided (E0302) — the same lesson the `ct` namespace
    //             taught at da8582d. The two negative witnesses
    //             (`numlit_value_refused`, `numlit_float_to_int_refused`) are
    //             static E0401 refusals this machine performs dynamically
    //             (`unsupported`) — conservatism, not mismatch. The spec grows
    //             `spec/10-types.md`; no existing corpus file changed content.)
    //   90c90df → 385 files (`7b136385`: the wolf-lang `d99d81a` to `90c90df` wave. The corpus grows 11 —
    //             10 entries and 1 member. Six entries plus the member run
    //             clean at first sight: the cast-overflow wrap-cast trio
    //             `typecheck/wrap_as_int_in_range.lu`,
    //             `faults/wrap_high_as_i32.lu`, `faults/wrap_top_bit_as_int.lu`
    //             (value-preserving `wrapping[T] as int`, trap(overflow) out of
    //             range), wolf-lang `90c90df`'s `generics/list_struct_elem.lu` and
    //             `generics/list_imported_elem/` (#140 — `List[mod.Type]` as a
    //             bracket-position type head; `geo/point.lu` is the member),
    //             and `rows/iter_diverging_else_bound.lu`. Four entries are
    //             out-of-scope std surface this machine declines rather than
    //             guesses: wolf-lang `d99d81a`'s signal pair `os/signal_loopback.lu` +
    //             `os/signal_supervisor.lu` (`os_signal_*`) and wolf-lang `64a38f3`'s byte
    //             pair `net/byte_roundtrip.lu` + `net/line_reader_bytes.lu`.
    //             The `os` namespace is now REGISTERED here (spec/11-os.md
    //             landed with the `[os.signal]` family, every `os.*` in
    //             anchors.json); before that registration the signal files'
    //             headers failed to parse, so `belongs` swept them into the
    //             os/ siblings' modules and every `main` collided (E0302) —
    //             the ct (da8582d) and type (77466a3) lesson, third telling.
    //             `pkg` is registered too: wolf-lang `64a38f3` amended [conf.anchor.ns] for
    //             #120, retiring the standing export waiver. The spec grows
    //             `spec/11-os.md` and the `[type.numlit.cast.wrap]` — 380
    //             anchors; no existing corpus file changed content.)
    //   a900b8c → 403 files (lupin 0.1.15: the wolf-lang `dde12aa` to `a900b8c` wave. The corpus grows 18,
    //             all entries. Fourteen run and MATCH at this pin: the seven
    //             char witnesses this sprint exists for —
    //             `strings/char_battery.lu`, `char_order.lu`,
    //             `char_interp.lu`, `chars_walk.lu` and the three
    //             `faults/char_cast_*_trap.lu` twins (wolf-lang `a900b8c`; wolfc-lane
    //             evidence only until this sprint's lexer/eval landed) —
    //             plus `strings/boundary_battery.lu`, the wolf-lang `dde12aa` and wolf-lang `53f6191` value
    //             witnesses `memory/carried_quotient_{pair,nested}.lu`,
    //             `memory/closure_cluster_split.lu`,
    //             `memory/list_mixed_width_struct.lu`,
    //             `memory/list_session_struct.lu`, and
    //             `conc/spawn_cluster_split.lu`. Four are out-of-scope std
    //             surface declined by name: wolf-lang `54857aa`'s entropy trio
    //             `os/random_{differs,edges,negative_trap}.lu`
    //             (`os.random.fill` — no pinned std here) and
    //             `comptime/sandbox_os_random.lu` (the compiler's s16
    //             comptime engine). The spec grows `[gram.lex.char]`,
    //             the `[type.char]` family, `[mem.str.chars]` over
    //             `List[char]`, and the `[os.random]` family — 393 anchors;
    //             `strings/chars_walk.lu` is the one existing-name change,
    //             re-expressed over `char` by wolf-lang `a900b8c`.)
    //   e561c6f → 422 files (lupin 0.1.16: the wolf-lang `e7abf03` to `e561c6f` wave. The corpus grows 19 —
    //             15 entries and the FIRST 4 bare members: `[conf.directive.standalone]`'s
    //             [conf.directive.standalone] makes a directive-less file a
    //             member of its directory's module by default, and
    //             `resolve/bare_sibling/helper.lu`,
    //             `broken_sibling/mangled.lu`, `dup_bare/other.lu` and
    //             `plain_subdir/sub/sub.lu` are its witnesses — the walk
    //             learned the default in the same wave. Twelve of the
    //             thirteen new run-reaching entries MATCH at first sight
    //             (the run_corpus ledger names them); `numlit_fit` is
    //             conservatism (E0415 is the compiler's front-end tier);
    //             `broken_sibling/entry.lu` is the one MISMATCH, filed as
    //             DIV-2026-019 (E0202-vs-E0201 on junk recovery). The spec
    //             grows [conf.directive.standalone], [conf.trap.report] and
    //             [conf.trap.render] — 396 anchors; `oob_bounds.lu` is the
    //             one existing-content change, citing the report clause.)
    //   addcd7f → 430 files (lupin 0.1.17: the wolf-lang `c1ca543` wave. The corpus grows 8, all
    //             entries — the origin-marker witnesses this sprint
    //             implements against: `grammar/index_origin_file.lu`,
    //             `_closure.lu`, `_scopes.lu` (the statement form a 0.1.16
    //             lupin silently ignored — the bug class the sprint
    //             exists for), the E0813 argument pin `_bad.lu`, the
    //             E0211 position pin `_misplaced.lu`,
    //             `faults/index_origin_zero.lu` (bounds BY THE SHIFT),
    //             `faults/index_origin_min_overflow.lu` (the checked-shift
    //             corner) and `lints/index_origin_get.lu` (W0317 rides
    //             #167's lint-parity row, not this sprint). The spec grows
    //             [gram.attr.index] and [gram.expr.index.origin] and
    //             narrows [gram.lex.shebang]; its anchors regen DROPPED
    //             [gram.lex.ident] — filed as wolf-lang#177, carried as a
    //             FILED_REGISTRY_HOLES notice — 397 anchors.)
    //   c88ab64 → 445 files (lupin 0.1.19: the wave to v0.2.0. The
    //             corpus grows 15, all entries — the comma-group let_group quartet
    //             (two run, two E0201 refusal pins this parser already
    //             answers), the s128 destructure trio (bind + the
    //             partial-live/partial-move element-story twins the
    //             element-wise move commit landed for), the #171 slice
    //             quartet (all four run, lupin's own copy semantics were
    //             the measured reference), and the string-append concat quartet
    //             (concat_plus runs; the three fail(E0409) mixes are
    //             refused by name here, the out-of-scope class). Eleven
    //             new run-reachers, all MATCH at first sight;
    //             destructure_partial_move is the 14th dynamic
    //             counterpart (E1001 ⇄ use-after-move). The spec delta:
    //             [gram.item.let] grows the comma-group clause, [mem.list.slice]
    //             and the [type.str.concat] family land, and r03's
    //             scanner fix re-gains [gram.lex.ident] — 403 anchors,
    //             the wolf-lang#177 FILED_REGISTRY_HOLES waiver DEAD.)
    //   83f83bb → 455 files (lupin 0.1.19's second bump, taken the moment the
    //             orchestrator pushed trunk: the wolf-lang#186 merge itself, so the
    //             full witness set rides the census. The corpus grows 10,
    //             all entries — the six [gram.pat.struct] witnesses this
    //             sprint implemented against (binder sweep, the
    //             partial-live/partial-move element twins, the E0403/E0814
    //             refusal pins, the match-arm deferral pin at phase mem)
    //             and #184's slice quartet (the lent-view witness lupin
    //             ran all along, the two owned-isolation rows, the
    //             reversed-range fault twin). Seven new run-reachers, all
    //             MATCH at first sight; partial_move is the 15th dynamic
    //             counterpart; the arm pin and the two refusal pins are
    //             out-of-scope by the deferral/refusal-by-name design.
    //             The spec grows [gram.pat.struct] — 404 anchors, nothing
    //             dropped.)
    //   b80d239 → 463 files (lupin 0.1.20: the wolf-lang#194 merge — match arms take the
    //             product domain. The corpus grows 8, all entries, all the
    //             ARM: `grammar/tuple_pattern_match_arm.lu` (the s128 twin
    //             lupin already ran), `match_arm_product_nested.lu` (tag +
    //             product conjunction), `match_arm_at_binding.lu` (`@` over
    //             products, guards over product binds),
    //             `typecheck/match_arm_product_unreachable.lu` (E0802 over
    //             a split bool column) and `match_arm_product_nonexhaustive.lu`
    //             (E0801's product witness), `memory/match_arm_whole_move.lu`
    //             (the arm-boundary ruling), and the two c06 RESIDUE pins
    //             `match_arm_deep_tree.lu` + `match_arm_str_in_product.lu`
    //             (phase mem: the counterparty's native pipe refuses both by
    //             name, its checked lane runs them, and so does lupin). One
    //             existing file changed check-visibly: the flip this sprint
    //             exists for — `grammar/struct_pattern_match_arm.lu` advances
    //             `phase: mem` → `run`. The spec is BYTE-IDENTICAL to the
    //             83f83bb pin — 404 anchors, nothing gained, nothing dropped.)
    //   e6cf24e → 474 files (lupin 0.1.21: the wolf-lang#202 merge plus the 2026-09-01 ledger
    //             ritual. The corpus grows 11, all entries. The two this
    //             sprint exists for: `memory/region_bytes_query.lu` and
    //             `memory/region_bytes_value.lu`, the
    //             `[mem.region.account.1/.2]` relation witnesses (booleans,
    //             not byte counts — the clause leaves units per tier). The pattern-family rule's
    //             comma tightening lands three E0201 refusals
    //             (`struct_pattern_no_separator`, `struct_pattern_rest_bare`,
    //             `tuple_pattern_no_separator`) which this parser already
    //             answered — its letter was the measured one. #196 pins the
    //             two or-pattern residue halves at `phase: mem`
    //             (`match_arm_or_over_product` — EVERY wolfc lane refuses it
    //             by name and lupin runs it, a deliberate divergence in the
    //             differ's ledger; `match_arm_or_inside_product` — checked
    //             runs it, native refuses). r04's `char_uni_seven_digits.lu`
    //             is the ONE file that changed this machine: the amended
    //             `[gram.lex.char]` makes a `\u{…}` digit count outside one
    //             to six **E0101 at the escape**, where this lexer filed
    //             E0110 over the whole literal — the spec is unambiguous, so
    //             the implementation was the defendant. The rest run at first
    //             sight: `lints/region_call_allocates.lu`,
    //             `memory/region_unit_tail_call.lu`,
    //             `grammar/defer_loop_turn.lu`. The spec grows the three
    //             `mem.region.account*` anchors — 407, nothing dropped.)
    //   2bfbe5e → 479 files (lupin 0.1.22: the wolf-lang#204 merge. The corpus grows 5, all
    //             entries. The three this sprint exists for are the
    //             `[mem.region.cap]` witnesses — `faults/region_cap_breach.lu`
    //             (the budget is measured-minus-one, so the replay breaches in
    //             ANY tier's ledger units), `memory/region_cap_boundary.lu`
    //             (at-cap-exactly is not a breach, `cap: 0` is legal, and the
    //             account queries answer on capped regions) and
    //             `conc/proc_cap_fault_join.lu` (the containment story whole:
    //             `fault true | alloc-contract true | reclaimed true |
    //             main-defer-ran`, with the below-boundary defer pinned
    //             ABSENT). All three parse-refused at 0.1.21 — the cap was
    //             deferred by name — and all three run here. The comma tightening's two
    //             separator refusals (`struct_literal_no_separator`,
    //             `closure_params_no_separator`) answered at first sight, at
    //             E0201 and at the same token, exactly as the pattern-family trio did at
    //             the previous pin. The spec grows the four `mem.region.cap*`
    //             anchors — 411, nothing dropped.)
    //   8cda3aa → 482 files (lupin 0.1.23: wolf-lang v0.2.2, the tag itself — r05's
    //             merge adds nothing to spec/corpus beyond it. The corpus
    //             grows 3, all entries, and they are r05's three letters.
    //             `faults/trap_skips_root_defers.lu` is the one this sprint
    //             exists for and the only one that changed this machine:
    //             `[conf.trap.exit]` gained the ruling sentence — a trap runs
    //             NO `defer` or `errdefer`, ANYWHERE — and lupin 0.1.22's
    //             root domain ran the pending defer on its way out, so the
    //             file arrived carrying a measured divergence
    //             (`inner inner-defer before-trap root-defer` against every
    //             wolfc lane's `inner inner-defer before-trap`) and flips to
    //             agreement in the commit that takes the ruling — #209.
    //             #198's string half answered at first sight:
    //             `grammar/str_uni_seven_digits.lu` (E0101 at the escape,
    //             column 14, exactly where the `char` twin
    //             `grammar/char_uni_seven_digits.lu` reports it) and
    //             `strings/str_uni_leading_zeros.lu` (one, four and six
    //             digits all spelling `A`). The spec's escape productions
    //             become derivable — `STR_ESC` carries the set and
    //             `CHAR_ESC ::= STR_ESC | '\\' "'"` — with no anchor
    //             movement: 411, nothing gained, nothing dropped.)
    //   3befc3e → 486 files (lupin 0.1.24: wolf-lang v0.2.3, the tag itself — trunk
    //             and the r06 merge add nothing to spec/corpus beyond it.
    //             Four files: #215's multiline pair, where
    //             `grammar/multiline_bad_escape.lu` is the one this sprint
    //             exists for — it arrived carrying a MEASURED code
    //             divergence (wolf-lang#225: this machine answered E0103, a
    //             number the catalog spends on the multiline's opening line)
    //             and flips to agreement in the commit that takes the
    //             clause's long-standing E0101; its running twin
    //             `strings/multiline_escapes.lu` answered at first sight.
    //             Plus wolf-lang#221's `conc/proc_cross_module/`, the first
    //             MULTI-FILE addition in four pins, so `members` moves too.
    //             The spec grows nine productions and the registry holds:
    //             411, nothing gained, nothing dropped.)
    // (486 -> 503 at v0.2.4 / 982f857 (lupin 0.1.25, the wolf-lang#236 merge): twelve byte and
    //             unix-socket witnesses, the five layout counter-examples
    //             and `grammar/bom_at_start.lu` — the first corpus file
    //             whose FIRST THREE BYTES are a byte order mark, which is
    //             why `directive::without_bom` exists. `members` holds at
    //             34; the registry gains six anchors (`type.byte` ×4,
    //             `os.net` ×2) and drops none, key sets diffed both ways.)
    // (503 -> 507 at v0.2.5 / 6ade878 (`4d64d901`, wolf-lang's v0.2.5 tag): wolf-lang#240's
    //             four witnesses — `net/reuse_port.lu`,
    //             `net/inherit_listener.lu`, `net/wait_readiness.lu` and
    //             `os/cpus.lu`. All four are entries, so `members` holds at
    //             34; the registry gains five anchors (`os.cpus`,
    //             `os.net.listen.opts`, `os.net.wait`, `os.proc`,
    //             `os.proc.inherit`) and drops none, key sets diffed both
    //             ways.)
    // (507 -> 508 at v0.2.6 / 398e5f5 (#65, wolf-lang's v0.2.6 TAG): one
    //             witness, `net/accept_race.lu` — wolf-lang#244's #242, two hands on
    //             one inherited listener. An entry, so `members` holds at
    //             34; the registry gains two anchors (`conf.anchor.ns.admit`,
    //             `os.net.accept`) and drops none, key sets diffed both
    //             ways. NOT wolf-lang#248's seven `[sched.*]`: those land at ed8f526,
    //             one merge AFTER this tag — see `anchor::REGISTERED_NAMESPACES`.)
    // (508 -> 514 at v0.2.8 / 5c729e8 (#70, wolf-lang's own tag): SIX
    //             witnesses over two merges — wolf-lang#262's `net/writev_gather.lu`,
    //             `net/nodelay.lu` and `net/syscall_first.lu`, and wolf-lang#269's
    //             `strings/to_int.lu`, `rows/to_int_not_an_int.lu` and
    //             `fs/fstat.lu`. All six are entries, so `members` holds at
    //             34; the registry gains TWELVE anchors and drops none, key
    //             sets diffed both ways — wolf-lang#262's
    //             `os.net.io`/`os.net.writev`/`os.net.nodelay`, the seven
    //             `[sched.*]` #65 deferred (this pin is past ed8f526), and
    //             wolf-lang#269's `os.fs` heading with `os.fs.fstat` under it.)
    // (514 -> 517 at e9a17cb (#74, wolf-lang#272 dev-stamped): a NET THREE over one
    //             merge. FOUR arrive — wolf-lang#272's `strings/interp_values.lu`,
    //             `conc/reason_interp.lu`, `conc/chan_param_for.lu` and
    //             `rows/to_int_parse.lu`; ONE leaves,
    //             `rows/to_int_not_an_int.lu`, the same witness under the
    //             name the mark it pins now has. All entries, so `members`
    //             holds at 34; the registry gains NINE anchors and drops
    //             none, key sets diffed both ways — `mem.str.parse`,
    //             `mem.str.to_int`, and spec/10 §4c's `type.interp` heading
    //             with its six children.)
    // (517 -> 520 at 2c03ed9 (#80, wolf-lang#277 dev-stamped): THREE arrive over one
    //             merge and none leaves — wolf-lang#277's
    //             `grammar/else_default_newline.lu` (wolf-lang#276),
    //             `conc/chan_closed_row.lu` (#273) and
    //             `memory/list_pop_empty.lu` (#274). `grammar/else_chain.lu`
    //             is edited, not added. All entries, so `members` holds at
    //             34; the registry gains ONE anchor and drops none, key sets
    //             diffed both ways — `mem.list.pop`, 445 -> 446.)
    // (520 -> 521 at 4c60946 (#82, wolf-lang v0.2.9 — the TAG, not a dev
    //             stamp): ONE arrives and none leaves,
    //             `typecheck/closure_return.lu` (wolf-lang#268).
    //             `strings/concat_mix_char.lu` is edited, not added: #278
    //             flips its check from `fail(E0409)` to `run`. An entry, so
    //             `members` holds at 34; the registry gains TWO anchors and
    //             drops none, key sets diffed both ways — `type.closure`
    //             and `type.closure.return`, 446 -> 448.)
    // (521 -> 529 at e0ce018 (#87, wolf-lang#294 and wolf-lang#295, dev-stamped): EIGHT
    //             arrive over two sprints and none leaves. wolf-lang#294 and wolf-lang#295's five —
    //             `grammar/match_range{,_char,_open}.lu`,
    //             `rows/match_range_empty.lu` ([gram.pat.range], #287) and
    //             `grammar/match_switch.lu` (#286) — and wolf-lang#288's three —
    //             `conc/chan_send_closed_row.lu`,
    //             `conc/spawn_tail_send_raised_row.lu`,
    //             `typecheck/unit_context_discard.lu` ([type.unit], #275).
    //             All entries, so `members` holds at 34; the registry gains
    //             FIVE anchors and drops none, key sets diffed both ways —
    //             `gram.pat.range` and the `type.unit` family of four,
    //             448 -> 453.)
    // (529 -> 534 at 662b14c (#93, wolf-lang v0.2.10, the TAG): FIVE, all
    //             wolf-lang#296's and all entries — `rows/negative/row_operand_add.lu`,
    //             `rows/negative/row_operand_compare.lu`,
    //             `typecheck/tail_declared_str.lu`,
    //             `typecheck/tail_declared_union.lu`,
    //             `typecheck/str_slice_assign.lu`; `members` holds at 34.
    //             The registry gains FIVE anchors and drops none, key sets
    //             diffed both ways — `type.fn`, `type.fn.ret`, `type.row`,
    //             `type.row.operand`, `mem.str.imm`, 453 -> 458.)
    // (534 -> 570 at c9237c1 (#101, wolf-lang v0.2.11, the TAG):
    //             THIRTY-SIX, all entries — wolf-lang#306's `fs/open_nonblock.lu`
    //             and `net/accept_posture.lu`; wolf-lang#315's `conc/chan_*payload*`
    //             pair and `typecheck/fn_value_*` three; wolf-lang#317's twelve
    //             `grammar/if_then_*.lu`; wolf-lang#324's five `memory/map_*.lu` and
    //             two `typecheck/map_*.lu`; wolf-lang#322's `strings/bytes_view_walk.lu`
    //             and `memory/region_str_concat_{return,send}.lu`; wolf-lang#328's
    //             seven `traits/op_*.lu`. `members` holds at 34. The
    //             registry gains THIRTEEN anchors and drops none, key sets
    //             diffed both ways — `os.fs.open`, `type.fn.value`,
    //             `conc.chan.payload`, `gram.expr.if`, `gram.fmt.if`,
    //             `type.map`, `type.map.key`, `mem.map.absent`, `exec`,
    //             `exec.checked`, `exec.checked.budget`, `mem.region.escape`,
    //             `type.trait.op`, `type.trait.op.alias` — 458 -> 471 in
    //             this count (`exec` is a namespace heading, admitted to
    //             `anchor::REGISTERED_NAMESPACES` in the same change).)
    // (570 -> 580 at a7f517e (#108, wolf-lang v0.2.12, the TAG): TEN over
    //             two sprints. wolf-lang#338's `lints/else_arithmetic.lu` (W0318),
    //             `rows/negative/row_operand_rhs.lu` (E0409 on the right),
    //             `typecheck/let_field_assign.lu` (E0410 on a `let`'s
    //             field), `typecheck/receiver_bare_mut_param.lu` (W1002
    //             standing down beside a mode error) and
    //             `typecheck/unit_tail_value_discard.lu` (W0601's widened
    //             tail); wolf-lang#350's `memory/map_set_generic.lu`,
    //             `typecheck/float_rem.lu`,
    //             `typecheck/interp_spec_on_union.lu` and the two-file
    //             `traits/op_eq_imported/` module. NINE are entries and ONE
    //             is a MEMBER — `traits/op_eq_imported/cmp/c.lu` — so
    //             `members` moves for the first time since the `3befc3e` pin
    //             (lupin 0.1.24's `conc/proc_cross_module/`), 34 -> 35, and the
    //             member-reachability rule holds: its entry is
    //             `traits/op_eq_imported/main.lu`, one directory up. FIVE
    //             more files are EDITED rather than added and move no count:
    //             `grammar/interp_fmtcolon.lu`, `grammar/structlit_paren.lu`,
    //             `traits/op_total_num.lu`,
    //             `typecheck/fn_value_captured_int.lu` and `wordcount.lu`.
    //             The registry gains FOUR anchors and drops none, key sets
    //             diffed both ways — `gram.fmt.break`, `gram.fmt.paren`,
    //             `mem.region.edge.elem`, `type.float.rem`, 471 -> 475. No
    //             new namespace: spec/05-conformance.md is untouched in the
    //             range, so `anchor::REGISTERED_NAMESPACES` holds at 13.)
    // (654 -> 666 at 2e4ca769, #133, wolf-lang v0.2.15: TWELVE new files,
    //  every one an entry, none edited away. The registry gains TEN anchors,
    //  514 -> 524, and no new namespace: spec/05-conformance.md gains a
    //  [conf.exit] section in the range but no registered namespace, so
    //  `anchor::REGISTERED_NAMESPACES` holds at 13.)
    // (666 -> 690 at 93a5fe50, #135, wolf-lang v0.2.16: TWENTY-FOUR new
    //  files, twenty-one entries and three members, none edited away and no
    //  `check:` line changed — the fourteen modified files move `phase:` and
    //  prose only. The registry gains FIFTEEN anchors, 524 -> 539, and no new
    //  namespace: `conc`, `conf`, `mem`, `proto`, `type` are all registered.)
    // (690 -> 747 at ec56a08f, r24, wolf-lang v0.2.18: FIFTY-SEVEN new files,
    //  fifty-six entries and one member, none edited away and no `check:`
    //  line changed — `memory/list_session_struct.lu` changes its body
    //  (wolf-lang#462's `copy tbl[2]`), not its directives. The registry gains THREE
    //  anchors, 539 -> 542 (`mem.model.place.elem`, `mem.model.place.rhs`,
    //  `os.fs.path.domain`), and no new namespace.)
    // (747 -> 778 at c2401f05, r25, wolf-lang v0.2.19: THIRTY-ONE new files,
    //  every one an entry, none edited away; ONE `check:` line changed —
    //  `memory/mut_elem_excl.lu`, `fail(E1002)` -> `run(exit=0, stdout="2\n")`
    //  (wolf-lang#473). The registry holds at 542, the same key set, and no new
    //  namespace.)
    // (778 -> 861 at cdde128a, r26, wolf-lang v0.2.20: EIGHTY-THREE new
    //  files, every one an entry, none edited away; TWO `check:` lines
    //  changed — `memory/elem_dyn_read_after_mut.lu` and
    //  `memory/mut_read_overlap.lu`, `fail(E1002)` -> `run(exit=0, …)`
    //  (wolf-lang#491, wolf-lang#485). The registry gains TWO anchors, 542 -> 544
    //  (`mem.tier0.excl.4`, `type.row.else`), and no new namespace.)
    // (861 -> 892 at dfcc2f13, r27, wolf-lang v0.2.21: THIRTY-ONE new
    //  files, thirty entries and one member; no `check:` line moves
    //  (`faults/index_origin_min_overflow.lu` annotates its binding, the
    //  verdict unchanged). The registry gains TWO anchors, 544 -> 546
    //  (`type.row.defer`, `type.row.match`), and no new namespace.)
    // (892 -> 947 at 8e36bc1a, r28, wolf-lang v0.2.22: FIFTY-FIVE new
    //  files, fifty-four entries and one member (wolf-lang#549's
    //  `membrane/geo/geo.lu`); none leaves. FOUR files are edited:
    //  `comptime.lu` drops its `#[noalloc]` and `perf.contract`, `ffi.lu`
    //  gains its aarch64 asm twin (e951afbb), `memory/unsafe_sig.lu`'s
    //  `peek` becomes `pub` (be13b445; `check:` unchanged, E1302) and
    //  `typecheck/wrap_narrow_cast.lu`. The registry gains TWENTY-THREE
    //  anchors, 546 -> 569 (`abi.asm*`, `abi.c.export`, `abi.c.import`,
    //  `abi.layout.c`, `abi.target*`, `gram.item.attr.cfg`,
    //  `gram.item.attr.set`, `mem.unsafe.sig`, `os.fs.*`,
    //  `proto.record.first`, `type.numlit.cast.narrow`), none dropped, key
    //  sets diffed both ways, and no new namespace.)
    // (947 -> 1002 at 294d626d, r30, wolf-lang v0.2.24 — two releases
    //  forward: FIFTY-FIVE new files, every one an entry (wolf-lang#564's volatile,
    //  wolf-lang#573's layout, wolf-lang#576's static and link, wolf-lang#578's, #193's L4 rows and
    //  wolf-lang#593's ten `conc/atomic_*`); none leaves. THREE files are edited:
    //  `grammar/attr_repr_unimplemented.lu` (re-spelled
    //  `#[repr(c, transparent)]`), `grammar/attr_section.lu` and
    //  `rows/unit_discard_fallible_body_stmt.lu`. The registry gains
    //  TWENTY-SIX anchors, 569 -> 595 (`abi.interrupt`, `abi.layout.*`,
    //  `abi.link*`, `conc.mm.atomic.*`, `conc.mm.fence`, `mem.prov.device`,
    //  `mem.static*`, `mem.unsafe.raw.4`, `mem.unsafe.volatile*`), none
    //  dropped, key sets diffed both ways, and no new namespace.)
    // #296 and #303: 294d626d -> a5378e3f adds 223 files (208 entries, 15
    // members), loses none; the registry grows 595 -> 705 with no key lost.
    // #312: a5378e3f -> b16353e8 adds 14 files, every one an entry, loses
    // none; the registry grows 705 -> 706 (`abi.target.main`), none lost.
    // 5f1f1c94 -> 44dc409d (wolf-lang trunk, 376 commits on): 303 new files, 299 entries
    // and four members, none removed. Nine files are edited. The registry
    // grows 724 -> 801, none lost and no new namespace.
    let report = report();
    assert_eq!(
        report.total(),
        1556,
        "corpus size changed — was the pin bumped?"
    );
    assert_eq!(report.entries() + report.members(), report.total());
    // 545 -> 580 at 30731a6 (#113, wolf-lang v0.2.14): thirty-five new
    // files, every one an entry — `members` holds at 35.
    // 580 -> 613 at 41695e7 (#120, wolf-lang#409 rebased): thirty-nine new
    // files, thirty-three of them entries. `members` moves 35 -> 41: the five
    // `methods/std/` fixture modules (a std root the witnesses resolve
    // against, `[type.method.root]`) and wolf-lang#401's `traits/op_eq_item_import/cmp/c.lu`.
    // 613 -> 625 at 2e4ca769 (#133, wolf-lang v0.2.15): twelve new files,
    // every one an entry. `members` holds at 41.
    // 625 -> 646 at 93a5fe50 (#135, wolf-lang v0.2.16): twenty-four new
    // files, twenty-one of them entries; `members` moves 41 -> 44 with the
    // three sibling modules of wolf-lang#422's and wolf-lang#440's multi-file witnesses.
    // 646 -> 702 at ec56a08f (r24, wolf-lang v0.2.18): fifty-seven new
    // files, fifty-six of them entries; `members` moves 44 -> 45 with wolf-lang#454's
    // `resolve/sibling_diag/geometry/shapes.lu`.
    // 702 -> 733 at c2401f05 (r25, wolf-lang v0.2.19): thirty-one new files,
    // every one an entry. `members` holds at 45.
    // 733 -> 816 at cdde128a (r26, wolf-lang v0.2.20): eighty-three new
    // files, every one an entry. `members` holds at 45.
    // 816 -> 846 at dfcc2f13 (r27, wolf-lang v0.2.21): thirty-one new
    // files, thirty of them entries; `members` moves 45 -> 46 with wolf-lang#539's
    // `memory/versioned_loop_cross_module/ring/ring.lu`.
    // 846 -> 900 at 8e36bc1a (r28, wolf-lang v0.2.22): fifty-five new
    // files, fifty-four of them entries; `members` moves 46 -> 47 with
    // wolf-lang#549's `membrane/geo/geo.lu`.
    // 900 -> 955 at 294d626d (r30, wolf-lang v0.2.24): fifty-five new
    // files, every one an entry. `members` holds at 47.
    // 1191 -> 1490 at 44dc409d; `members` moves 62 -> 66.
    assert_eq!(report.entries(), 1490);
    assert_eq!(report.members(), 66);
}

#[test]
fn entries_carry_check_and_phase_and_members_carry_neither() {
    for file in &report().files {
        match &file.outcome {
            Outcome::Entry(directives) => {
                assert!(directives.check.is_some(), "{} has no check:", file.path);
                assert!(directives.phase.is_some(), "{} has no phase:", file.path);
                assert!(directives.is_entry());
            }
            Outcome::Member(directives) => {
                assert!(
                    directives.check.is_none(),
                    "{} is a member with check:",
                    file.path
                );
                assert!(
                    directives.phase.is_none(),
                    "{} is a member with phase:",
                    file.path
                );
                assert!(!directives.is_entry());
            }
            Outcome::Failed(reason) => panic!("{}: {reason}", file.path),
        }
    }
}

#[test]
fn member_files_live_beside_an_entry_file() {
    // `member: true` means "compiled through this directory's entry file"
    // (directory = module). A member with no entry anywhere up its package
    // would be unreachable — nothing would ever exercise it.
    let report = report();
    let entry_dirs: Vec<&str> = report
        .files
        .iter()
        .filter(|f| matches!(f.outcome, Outcome::Entry(_)))
        .map(|f| f.path.rsplit_once('/').map_or("", |(dir, _)| dir))
        .collect();

    for file in &report.files {
        if !matches!(file.outcome, Outcome::Member(_)) {
            continue;
        }
        let dir = file.path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let reachable = entry_dirs
            .iter()
            .any(|entry_dir| dir == *entry_dir || dir.starts_with(&format!("{entry_dir}/")));
        assert!(
            reachable,
            "{} is a member with no entry file in or above its directory",
            file.path
        );
    }
}

#[test]
fn every_conforms_tag_is_a_well_formed_anchor() {
    for file in &report().files {
        let Some(directives) = file.directives() else {
            continue;
        };
        for tag in &directives.conforms {
            anchor::classify(tag).unwrap_or_else(|e| panic!("{}: {e}", file.path));
        }
    }
}

#[test]
fn registered_namespace_tags_resolve_against_the_pinned_anchors_json() {
    let report = report();
    assert!(
        report.anchors_checked,
        "upstream/spec/anchors.json was not read — is the submodule sparse-checkout missing spec/?"
    );
    assert!(
        report.unknown_anchors.is_empty(),
        "corpus cites anchors absent from spec/anchors.json: {:?}",
        report.unknown_anchors
    );
}

#[test]
fn the_walk_is_deterministic_and_sorted() {
    // `read_dir` order is platform noise; the harness must not inherit it.
    let first = report();
    let paths: Vec<&str> = first.files.iter().map(|f| f.path.as_str()).collect();
    let mut sorted = paths.clone();
    sorted.sort_unstable();
    assert_eq!(paths, sorted);

    let again: Vec<String> = report().files.iter().map(|f| f.path.clone()).collect();
    assert_eq!(paths, again);
}

#[test]
fn paths_never_leak_platform_separators() {
    for file in &report().files {
        assert!(
            !file.path.contains('\\'),
            "{} carries a raw separator",
            file.path
        );
    }
}

/// The vendored snapshot must be byte-identical to the submodule at its
/// pin — verified whenever the submodule is initialized (locally always;
/// CI has no submodule and skips).
#[test]
fn vendor_matches_submodule() {
    use std::path::Path;
    if !Path::new("upstream/corpus").is_dir() {
        eprintln!("submodule absent; vendored snapshot not cross-checked here");
        return;
    }
    fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
        entries.sort_by_key(|e| e.path());
        for e in entries {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else {
                out.push(p);
            }
        }
    }
    for tree in ["spec", "corpus"] {
        let mut live = Vec::new();
        walk(Path::new("upstream").join(tree).as_path(), &mut live);
        for lp in live {
            let rel = lp.strip_prefix("upstream").unwrap();
            let vp = Path::new("vendor/upstream").join(rel);
            let a = std::fs::read(&lp).unwrap();
            let b = std::fs::read(&vp)
                .unwrap_or_else(|_| panic!("vendored file missing: {}", vp.display()));
            assert_eq!(a, b, "vendor drift: {}", rel.display());
        }
    }
}
