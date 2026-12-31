//! `d540cab2` — the conformance bundle's own gates.
//!
//! Determinism (re-export is byte-identical — the I10 spirit), integrity
//! (a tampered bundle is refused), the consumption dry-run (pull → verify →
//! diff, with recorded results standing in for a second implementation), and
//! the coverage **ratchet**: the covered-anchor count may grow, never
//! shrink. The cross-OS half of determinism — linux/mac/windows bundles
//! hashing identical — is a CI assertion (`bundle determinism` +
//! `bundle-identical` in `.github/workflows/ci.yml`), because one machine
//! cannot test three.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use wolf_interp::export::{self, CheckImpl, ExportOptions, ExportSummary};

/// The coverage ratchet's floor: the covered-anchor count at the `d540cab2`
/// export, pin `cbde620`. A PR may move this number **up** (backfill, new
/// corpus files, a pin bump that adds cited clauses) and must then raise the
/// floor; a PR that drops it below the floor — deleting a tagged test,
/// losing a `conforms:` line — fails here, which is the ratchet doing its
/// job. Never lower this without the closeout-level negotiation the sprint
/// requires. Raised 86 → 90 at pin `f0da6e6` (0.1.5): the strings tier
/// cites `mem.str.get` and the lints tier `diag.level.attr` and
/// `mem.boundary.doc`, among the wave's new clauses. Raised 90 → 95 at pin
/// `13b811f` (0.1.6): the wolf-lang `955bb58` lint fixtures, the wolf-lang `b918bad` proc pair, the
/// P-project witnesses and the issue #20 freeze-read twin cite
/// `conc.when.nonest`, `conc.chan.default`, `mem.region.freeze.4` and the
/// wave's other new clauses. Raised 96 → 97 at pin `e94b879` (0.1.7): the
/// wave-six corpus (wolf-lang `e94b879` idiom lints, wolf-lang `feb29b8` match tier + X3 value paths, wolf-lang `73ea338`
/// os/time/json) lands with its `conforms:` citations. Raised 97 → 102
/// at pin `26fa98e` (0.1.8): the wolf-lang `3d5cee6` witnesses cite `[mem.str.empty]`,
/// `[mem.str.repeat]`, the wolf-lang `26fa98e` mode-teeth fail-files cite
/// `[mem.iter.excl.*]`, and the suite's write-barrier programs land with
/// theirs. Raised 102 → 103 at pin `613c3dc` (0.1.10): the mid-end pin's
/// `conc/select_two_timeouts.lu` — the #64 regression litmus, two timeout
/// selects in one body — is the first program in the whole corpus to cite
/// `[conc.select.timeout]`, and it runs clean here at first sight. Raised
/// 103 → 107 at pin `f8dca42` (0.1.11): four clauses gain their first
/// citing program in the wolf-lang `810973c` to wolf-lang `7935cbd` wave — `[gram.lex.shebang]` (the new
/// clause itself, by `grammar/shebang.lu`), `[conc.chan.close]` and
/// `[mem.iter.range]` (both by `conc/chan_drain_after_inclusive_loop.lu`,
/// the chapter 12 router shape) and `[mem.tier0.move]` (by
/// `memory/mut_param_aggregate_store.lu`). All four run clean here.
/// RATCHETED to 114 by pin `02c1e88`: the wolf-lang `ba5dcf8` to `17ba766` wave and lupin 0.1.13. wolf-lang `17cadba`
/// wrote `[mem.str.view.lend]` before the code and cites it from two new
/// corpus files; wolf-lang `17ba766`'s fs builtins and wolf-lang `ba5dcf8`'s three holes bring the rest.
/// A ratchet is a floor, not a target — it moves up when coverage does,
/// and never down without the gap list on the table.
// 114 → 118 at c9da6d9: the wave's four newly covered clauses —
// generics.mono/.nominal/.row-tail witnesses and ty.dyn.unsize.place — each
// cited by the new corpus files alone. Raised in the bump commit per the
// test's own instruction.
// 118 → 121 at b522b8a: the c25 wave's newly covered clauses —
// [abi.native.closure] (cited by closure_escape_refused/closure_value_paths),
// plus the region-value and explicit-application citations the new corpus
// files bring. Raised in the bump commit per the test's own instruction.
// 121 → 125 at 1b149ba: the wolf-lang `7187c6d` wave's newly covered clauses — the
// gram.lex.str.raw citation lands on run-reaching files (raw_fences +
// the advanced raw_interp_braces), and the nested-row/diverging-handler/
// entry-shape files bring the rest. Raised in the bump commit per the
// test's own instruction.
// 125 → 127 at 87405ac: the wolf-lang `87405ac` ruling wave's two new clauses gain their
// first citing programs in the same wave — [gram.expr.tagident] (the declared-row
// quartet) and [gram.type.row.flatten] (the nested-row pair plus the advanced
// nested_row_param/return). Raised in the bump commit per the test's own
// instruction.
// HELD at 127 by 21b129e (`1f425c53`): the wolf-lang `d27b5c9` and `21b129e` wave adds no anchor — the
// wrapping family still has no clause, so its six new files cite nothing new.
// 127 → 133 at da8582d (`17c5318f`): the wolf-lang `da8582d` constant-time tier's six covered
// clauses gain their first citing programs in the same wave — ct.attr.fn,
// ct.attr.public, ct.taint.prop, ct.taint.declassify (the two kernel
// flagships + public_len), ct.taint.sink (the five ct/ sink witnesses) and
// ct.taint.membrane (membrane.lu). Raised in the bump commit per the test's
// own instruction.
// 133 → 140 at 77466a3 (`b682bcf3`): the wolf-lang `77466a3` numeric-literal tier's seven covered
// clauses gain their first citing programs in the same wave — type.numlit.adopt,
// type.numlit.propagate, type.numlit.default, type.numlit.value, type.numlit.ambig
// (the nine numlit_* witnesses) and type.numlit.cast.widen / type.numlit.cast.trunc
// (the #138 cast witnesses). Raised in the bump commit per the test's own
// instruction.
// 140 → 144 at 90c90df (`7b136385`): the wolf-lang `d99d81a` to `90c90df` wave's four newly covered
// clauses — type.numlit.cast.wrap (the cast-overflow trio: wrap_as_int_in_range +
// the two faults/ trap witnesses) and os.signal.listen / os.signal.wait /
// os.signal.raise (cited by the signal pair, which this machine declines
// but the coverage table counts by citation, honestly). Raised in the
// bump commit per the test's own instruction.
// 144 → 153 at a900b8c (lupin 0.1.15): the wolf-lang `dde12aa` to `a900b8c` wave's nine newly covered
// clauses — the char family the sprint implements (type.char and its
// cast/order/interp children, cited by char_battery/char_order/char_interp
// and the three faults/char_cast_* twins; mem.str.chars, cited by
// char_battery and chars_walk) and the entropy family this machine
// declines by name (os.random, os.random.checked, os.random.fill,
// os.random.trap — counted by citation, honestly). Raised in the bump
// commit per the test's own instruction.
// 153 → 157 at e561c6f (lupin 0.1.16): the wolf-lang `e7abf03` to `e561c6f` wave's four newly covered
// clauses — conf.trap.report (oob_bounds cites the two-line report),
// conf.trap.render (the suite's trap_site.lu, this sprint's own witness),
// and the module-membership pair conf.directive.standalone /
// conf.directive.member (the resolve/ witnesses). Raised in the bump
// commit per the test's own instruction.
// 157 → 159 at addcd7f (lupin 0.1.17): the wolf-lang `c1ca543` wave's two newly covered clauses —
// gram.attr.index and gram.expr.index.origin, cited by the eight
// index_origin_* witnesses this sprint implements. Raised in the bump
// commit per the test's own instruction.
// 159 → 163 at c88ab64 (lupin 0.1.19): the v0.2.0 wave's four newly covered
// clauses — mem.list.slice (the #171 slice quartet: list_slice,
// list_slice_edges, and the oob/reversed fault twins) and the string-append concat
// family type.str.concat / type.str.concat.mix / type.str.concat.cost
// (concat_plus runs; the three mix refusals count by citation, honestly —
// this machine declines them by name at resolve). Raised in the bump
// commit per the test's own instruction.
// 163 → 164 at 83f83bb (lupin 0.1.19's second bump, the wolf-lang#186 merge): the one
// newly covered clause is gram.pat.struct itself, cited by all six
// struct-pattern witnesses — the clause this sprint implemented from.
// Raised in the bump commit per the test's own instruction.
// 164 → 165 at b80d239 (lupin 0.1.20, the wolf-lang#194 merge): the one newly covered
// clause is ty.match.reachable, cited by
// typecheck/match_arm_product_unreachable — E0802 over a product
// scrutinee, which this machine's reachability walk now judges
// column-wise. Raised in the bump commit per the test's own instruction.
// 165 → 168 at e6cf24e (lupin 0.1.21, the wolf-lang#202 merge + the ledger ritual): three
// newly covered clauses, measured against the previous matrix — the two
// this sprint implemented, mem.region.account.1 (both witnesses) and
// mem.region.account.2 (the query witness), plus gram.lex.char, which
// the corpus had never cited until r04's char_uni_seven_digits.lu (the
// char battery cites the type.char family, not the lexical clause).
// Raised in the bump commit per the test's own instruction.
// 168 → 173 at 2bfbe5e (lupin 0.1.22, the wolf-lang#204 merge): five newly covered clauses,
// measured against the previous matrix — the three this sprint implemented,
// mem.region.cap.1 (the breach and boundary witnesses), mem.region.cap.2 (the
// boundary witness's `cap: 0` and negative domain) and mem.region.cap.3 (the
// proc-join witness) — plus two the wave's files cite for the FIRST time:
// conc.proc.1, the failure-domain clause every proc program has relied on and
// none had ever named, and gram.expr.closure, which the comma tightening's
// closure_params_no_separator cites because no closure witness had. Raised in
// the bump commit per the test's own instruction.
// 173 → 175 at 8cda3aa (lupin 0.1.23, wolf-lang v0.2.2): two clauses the corpus had
// never cited until r05's letters gave them witnesses — conf.trap.exit, the
// trap-exit clause (`faults/trap_skips_root_defers.lu` is the FIRST file
// anywhere to name it, which is precisely how its root sentence stayed
// unwritten until #209), and gram.lex.str.escape, the string half of the
// escape bound (`grammar/str_uni_seven_digits.lu` +
// `strings/str_uni_leading_zeros.lu`; the char half's witness landed at the
// previous pin and cited gram.lex.char). Raised in the bump commit per the
// test's own instruction.
// 175 to 176 at 3befc3e (lupin 0.1.24, wolf-lang v0.2.3): one clause the corpus had
// never cited until #215's pair gave it witnesses - gram.lex.str.multi, the
// multiline literal itself. The FIRST citation only arrives now because the
// multiline had no productions before #215, so there was nothing to write a
// counter-example against; `grammar/multiline_bad_escape.lu` and
// `strings/multiline_escapes.lu` cite it together, the refusal and the
// running half. gram.lex.str.escape gains two more citers and was already
// covered at the previous pin. Raised in the bump commit per the test's own
// instruction.
// 176 -> 182 at v0.2.4 / 982f857 (lupin 0.1.25, the wolf-lang#236 merge): `type.byte` and its three
// children, cited by the byte witnesses the `byte` ruling landed, plus `os.net` and
// `os.net.unix` — the net tier's FIRST clause anchors, since the TCP family
// was the prelude's documentation until #227 wrote the second address family
// down. Raised in the bump commit per the test's own instruction.
// 182 -> 186 at v0.2.5 / 6ade878 (`4d64d901`, wolf-lang v0.2.5): the four wolf-lang#240
// clauses their witnesses cite — os.cpus, os.net.listen.opts, os.net.wait
// and os.proc.inherit. The fifth anchor the registry gained, `os.proc`, is
// the SECTION heading `[os.proc]` and no witness cites it, which is why the
// registry moves by five and the floor by four. Raised in the bump commit
// per the test's own instruction.
// 186 -> 187 at v0.2.6 / 398e5f5 (#65, wolf-lang v0.2.6): `os.net.accept`,
// cited by the witness wolf-lang#244 shipped with it (`net/accept_race.lu`). The other
// anchor the registry gained, `conf.anchor.ns.admit`, is a conformance clause
// no corpus program cites, which is why the registry moves by two and the
// floor by one. Raised in the bump commit per the test's own instruction.
// 187 -> 192 at v0.2.8 / 5c729e8 (#70, wolf-lang's own tag): FIVE, against
// twelve new anchors. Three are wolf-lang#262's, each cited by the witness that ships
// with it — `os.net.io` (`net/syscall_first.lu`), `os.net.writev`
// (`net/writev_gather.lu`), `os.net.nodelay` (`net/nodelay.lu`). The fourth is
// `sched.stable`, which `test/conc_schedules_test.lu` had been naming in PROSE
// because citing an unpublished anchor was a CI failure; wolf-lang#248 published it and
// `60e0bd2` promoted the comment to a real `conforms:` tag, so the citation
// arrives with the pin. The fifth is wolf-lang#269's `os.fs.fstat`, cited by
// `fs/fstat.lu` — coverage counts the CITATION, not the verdict, so a witness
// this machine declines by design still covers its clause. The six remaining
// `[sched.*]` and wolf-lang#269's `[os.fs]` section heading are published and uncited:
// a document's anchors outrunning the corpus that names them, the ordinary
// state and not a gap. Raised in the bump commit per the test's own
// instruction.
// 192 -> 199 at e9a17cb (#74, wolf-lang#272 dev-stamped): SEVEN, against nine new
// anchors. `mem.str.parse` and `mem.str.to_int` arrive cited by
// `strings/to_int.lu` (the battery, which stopped spelling the mark in its
// own `check:` and started citing the clauses that rule it) and the second by
// `rows/to_int_parse.lu` as well. Five of the six `[type.interp.*]` are cited
// by the witnesses wolf-lang#272 shipped with them — `type.interp.value`/`.agg`/`.row`/
// `.union` by `strings/interp_values.lu` (`.row` again by
// `grammar/else_default.lu`, which reaches `run` on the compiler for the first
// time now that `{err}` renders) and `type.interp.reason` by
// `conc/reason_interp.lu`. The two that do not move the floor are the §4c
// section heading `type.interp`, which no witness cites, and
// `type.interp.none` — uncitable BY CONSTRUCTION, because the clause it names
// says a conformance witness may not interpolate a value with no promised
// rendering. Raised in the bump commit per the test's own instruction.
// 199 -> 200 at 2c03ed9 (#80, wolf-lang#277 dev-stamped): ONE, against one new
// anchor. `mem.list.pop` arrives cited by `memory/list_pop_empty.lu`, the
// witness wolf-lang#277 shipped with the clause. wolf-lang#277's other two rulings amend
// clauses this corpus already cited — `gram.lex.newline` and `gram.amb.else`
// (both else witnesses), `conc.chan.close` (`conc/chan_closed_row.lu`) — so
// they raise nothing. Raised in the bump commit per the test's own
// instruction.
// 200 -> 201 at 4c60946 (#82, wolf-lang v0.2.9): ONE, against two new
// anchors. `type.closure.return` arrives cited by
// `typecheck/closure_return.lu`, the witness wolf-lang#279 shipped with the clause.
// The other, `type.closure`, is the §-heading anchor no witness cites, the
// same shape `type.interp` had one pin earlier. wolf-lang#279's other ruling amends
// clauses this corpus already cited — `type.str.concat` and
// `type.str.concat.mix`, both on the concat witnesses — so it raises
// nothing. Raised in the bump commit per the test's own instruction.
// 201 -> 205 at e0ce018 (#87, wolf-lang#294 and wolf-lang#295, dev-stamped): FOUR, against
// five new anchors. `gram.pat.range` arrives cited by wolf-lang#294 and wolf-lang#295's four range
// witnesses; `type.unit.context`, `type.unit.discard` and
// `type.unit.consume` arrive cited by wolf-lang#288's three
// (`typecheck/unit_context_discard.lu`, `conc/chan_send_closed_row.lu`,
// `conc/spawn_tail_send_raised_row.lu`). The fifth, `type.unit`, is the
// §-heading anchor no witness cites — the same shape `type.closure` had one
// pin earlier and `type.interp` two before that. Raised in the bump commit
// per the test's own instruction.
// 205 -> 209 at 662b14c (#93, wolf-lang v0.2.10 — the TAG): FOUR, against
// five new anchors. `type.row.operand` arrives cited by the two
// `rows/negative/row_operand_*.lu` witnesses, `type.fn.ret` by the two
// `typecheck/tail_declared_*.lu`, `mem.str.imm` by
// `typecheck/str_slice_assign.lu` — which also cites `mem.str.view`, an
// anchor registered since wolf-lang `5be3dd2` that no corpus file had cited until now (the
// prediction said three; the measurement said four, and this is why). The
// other two, `type.fn` and `type.row`, are §-heading anchors no witness
// cites — the shape `type.unit` had one pin earlier. Raised in the bump
// commit per the test's own instruction.
// 209 -> 221 at c9237c1 (#101): the thirteen new anchors minus the two
// the pin cites only from prose (`exec`, `exec.checked`) — every clause
// this sprint mirrored is covered by its own witnesses.
// 221 -> 223 at a7f517e (#108): TWO of the four new anchors arrive with a
// `conforms:` witness — `[mem.region.edge.elem]` on
// `memory/map_set_generic.lu` and `[type.float.rem]` on
// `typecheck/float_rem.lu`. The other two are `wolf fmt`'s
// (`[gram.fmt.break]`, `[gram.fmt.paren]`): this machine has no formatter,
// the corpus ships no file tagged with either, and coverage claims only what
// a witness actually exercises.
// 223 -> 236 at 30731a6 (#113, wolf-lang v0.2.14 — the TAG, two releases in
// one bump): THIRTEEN of the twenty-three new anchors arrive with a
// `conforms:` witness — the wolf-lang#357 families this lane mirrored
// (`gram.expr.list`, `gram.fmt.list`, `type.list.lit`, `gram.item.error`,
// `type.err.alias`, `type.range`) and wolf-lang#358's `gram.pat.nullary`, wolf-lang#368's
// `conf.resolve.ambient`, wolf-lang#373's `mem.region.proc` and `os.net.writev.head`.
// The rest are the sub-clauses (`type.list.lit.elem` …) the corpus tags
// only by their parent; coverage claims only what a witness exercises.
// 236 -> 248 at 41695e7 (#120, wolf-lang#409 rebased): TWELVE anchors gain
// their first `conforms:` witness, none loses one (tag sets diffed both ways
// across the bump). ELEVEN are wolf-lang#409's and this lane mirrors every one:
// `conc.task.par` with `.order`, `.chunk`, `.fail` and `.capture`
// (`conc/par_*.lu`, `methods/wordcount_par.lu`), `type.comb.set` and
// `type.comb.eager` (the `methods/comb_*.lu` rows), and `type.method.resolve`,
// `.home`, `.root` and `.take` (the `methods/method_*.lu` rows and
// `typecheck/method_home_no_std.lu`). The twelfth, `gram.expr.variant`, rides
// in with wolf-lang#401's `typecheck/variant_bare_value.lu`. Still uncovered at this
// pin: `conc.task.par.det` and `.cost`, `type.comb.builtin` and the two
// parents `type.method` and `type.comb` — the corpus tags sub-clauses by
// their parent only where a witness exercises them, and coverage claims
// nothing else.
// 248 -> 256 at 2e4ca769 (#133, wolf-lang v0.2.15 — the TAG, and the first
// pin on the RELEASED line): EIGHT anchors gain their first `conforms:`
// witness, none loses one (tag sets diffed both ways across the bump). All
// eight ride in on wolf-lang#399's, wolf-lang#410's and #342's new corpus files:
// `conc.chan.default` (`conc/chan_default_rendezvous.lu`), `gram.type` and
// `gram.type.start` (`grammar/type_position_keyword.lu`),
// `type.generic.bind` (the two `typecheck/generic_bind_*.lu`),
// `type.range.value` (`grammar/range_value_wide_iter.lu`), `os.fs.remove`
// (`fs/remove_dir_refused.lu`), `conf.directive.check`
// (`conc/proc_link_root_death.lu`, the first `exit=nonzero` file) and
// `type.interp.spec`, which rides on the six `strings/format*` and
// `strings/float_format.lu` headers rather than on a new file.
// 256 -> 264 at 93a5fe50 (#135, wolf-lang v0.2.16 — the TAG): EIGHT, each
// cited only by files the pin adds, computed from the bundle's own
// `coverage/matrix.jsonl` (every citing file new): `conc.proc.arg`
// (`conc/freeze_proc_snapshot.lu`), `conc.proc.handle` and `conc.proc.join`
// (the two `conc/proc_join_*.lu`), `gram.expr.assign`
// (`memory/mut_place_nested.lu`), `mem.model.place` (the four `memory/mut_*`
// place witnesses), `type.err.alias.qualified` and
// `type.err.alias.transparent` (wolf-lang#440's `rows/error_alias_*`), and
// `type.list.lit.elem` (the two `typecheck/list_lit_elem_*.lu`).
// 264 -> 268 at ec56a08f (r24, wolf-lang v0.2.18 — the TAG): FOUR, each
// cited first by files the pin adds (the corpus `conforms:` sets of the two
// pins diffed): `mem.model.place.elem` (the `memory/elem_*` rows),
// `mem.model.place.rhs` (the `memory/ctl_store_order*` rows),
// `mem.shared.handle` (`memory/elem_pool_handles_one_place.lu`) and
// `proto.record.diag` (`resolve/sibling_diag/main.lu`).
// 268 -> 271 at c2401f05 (r25, wolf-lang v0.2.19 — the TAG): THREE, each
// cited first by files the pin adds (the corpus `conforms:` sets of the two
// pins diffed): `mem.dyn.unsize` and `mem.tier0.borrow`
// (`memory/elem_{const,dyn}_dyn_loan.lu`) and `mem.iter.excl`
// (`memory/elem_{const,dyn}_iter_mut.lu`).
// 271 -> 273 at cdde128a (r26, wolf-lang v0.2.20 — the TAG): TWO, the two
// anchors the pin adds, each cited first by files the pin adds (the corpus
// `conforms:` sets of the two pins diffed, 374 -> 376 distinct):
// `mem.tier0.excl.4` (the `memory/mut_claim_*`, `recv_claim_arg_*` and
// `recv_view_arg_*` rows) and `type.row.else` (the seven `rows/else_*`).
// 273 -> 276 at dfcc2f13 (r27, wolf-lang v0.2.21 — the TAG): THREE, each
// cited first by files the pin adds (the corpus `conforms:` sets of the two
// pins diffed, 376 -> 379 distinct): `type.row.defer` and `type.row.match`,
// the two anchors the pin adds (the `rows/match_row_*`, `try_in_*` and
// defer rows), and `conf.trap.assert` (the four `faults/assert_msg_*`).
// 276 -> 290 at 8e36bc1a (r28, wolf-lang v0.2.22 — the TAG): FOURTEEN, each
// cited first by files the pin adds (the corpus `conforms:` sets of the two
// pins diffed, 379 -> 392 distinct: fourteen added, `perf.contract` dropped
// with `comptime.lu`'s `#[noalloc]`, a forward tag and never an anchor):
// `abi.c.export`, `abi.c.import`, `abi.c.types`, `abi.layout.c` (wolf-lang#543's and
// wolf-lang#549's `membrane/` and `memory/raw_*` rows), `gram.item.attr`,
// `gram.item.attr.cfg` (the `grammar/attr_*` and `cfg_*` rows), `gram.lex`
// and `proto.record.first` (wolf-lang#546's `first_*` rows), `mem.unsafe.sig`,
// `os.fs.read_at`, `os.fs.seek`, `os.fs.std`, `os.fs.tell` (#171's `fs/`
// rows) and `type.numlit.cast.narrow` (wolf-lang#552's casts).
// 290 -> 313 at 294d626d (r30, wolf-lang v0.2.24 — the TAG, two releases
// forward): TWENTY-THREE (the corpus `conforms:` sets of the two pins
// diffed, 392 -> 417 distinct, none dropped: twenty-four registered anchors
// newly cited, less `mem.prov.expose`, which a tagged test already covered;
// `comptime` is a forward tag): `abi.layout.{align,packed,query}`,
// `abi.native.layout` (wolf-lang#573), `abi.link.{extern,section}`,
// `mem.static{,.1,.2,.3}` (wolf-lang#576), `mem.unsafe.volatile{,.1,.3}` (wolf-lang#564),
// `mem.unsafe.raw.4` (#193), `conc.mm.atomic.order`,
// `conc.mm.atomic.raw{,.1,.2,.3,.4,.5}`, `conc.mm.fence` and
// `conc.mm.race.1` (wolf-lang#593).
// #296 and #303 / a5378e3f: the measured covered set grows 313 -> 375.
// #333 / 5f1f1c94: 375 -> 395, measured from the complete new corpus.
// 44dc409d: 395 -> 445, measured from the complete new corpus.
const RATCHET_FLOOR: usize = 445;

/// The registry size at pin `26fa98e` (306 → 315: `mem.str.empty`,
/// `mem.str.repeat`, §10's `gram.version` family ×4 — s71/r01's
/// grammar/1 declaration — and wolf-lang `26fa98e`'s `mem.iter.excl` family ×3). Held at
/// 315 by pin `613c3dc` (0.1.10), whose range touches no `spec/` file:
/// the mid-end and whole-program layers are compiler-internal and wolf-lang `3b3c521`'s diagnostic catalog lives
/// outside the spec tree. 315 → 316 at pin `f8dca42` (0.1.11): wolf-lang `de9ad24`'s
/// `[gram.lex.shebang]`, the ONLY `spec/` delta in the whole wave — `#!`
/// at byte offset zero, and at no other offset, is trivia, so an
/// executable script is an ordinary translation unit. MOVED to 323 by pin
/// `02c1e88`, the first bump in a while whose range does touch `spec/`:
/// wolf-lang `17cadba` added `[mem.str.view.lend]` to 02-memory-model.md — written before
/// the lend analysis it governs — and the rest of the delta is the wolf-lang `17ba766` fs
/// surface. Moves only with a pin bump, and then deliberately.
// 323 → 343 at c9da6d9: taskenv/procenv/dyn (c19, c22 and wolf-lang `4727bfb`), [mem.dyn.unsize]
// (wolf-lang `de9b737`), [mem.str.view.lend] retitles ride along, and wolf-lang `9107242`'s sixteen pkg.*
// rows — registered while [conf.anchor.ns] still lacks the namespace, the
// filed finding wolf-lang#120 (see export::FILED_REGISTRY_FINDINGS).
// 343 → 344 at b522b8a: [abi.native.closure], the wave's one spec/ delta —
// c25's closure ABI (the two-word pair, the borrowing env).
// HELD at 344 by 1b149ba: the wolf-lang `7187c6d` range touches no spec/ file at all —
// twelve corpus files, zero clauses; the nested-row meaning stays an open
// D-question by design.
// 344 → 346 at 87405ac: the wolf-lang `87405ac` ruling wave writes both open D-questions
// into spec/01 — [gram.expr.tagident] (the declared-row-first resolution,
// the return-position rule recorded for the first time) and
// [gram.type.row.flatten] (the nested-row union semantics, E0609 the counter).
// HELD at 346 by 21b129e: the wolf-lang `d27b5c9` and wolf-lang `21b129e` range touches no spec/ file — six
// corpus files, zero clauses. The wrapping family the wave completes still
// has no clause of its own (no arith.* namespace exists); the shift-count
// gap is recorded on wolf-interp#42 as owed upstream.
// 346 → 360 at da8582d (`17c5318f`): the wolf-lang `da8582d` constant-time tier writes
// spec/09-constant-time.md — fourteen `ct.*` anchors ([ct.attr] and its
// six children, [ct.taint] and its seven). The `ct` namespace is REGISTERED
// here now (the spec exists, every anchor is in anchors.json).
// 360 → 370 at 77466a3 (`b682bcf3`): the wolf-lang `77466a3` numeric-literal tier writes
// spec/10-types.md — ten `type.*` anchors ([type.numlit] and its four children
// adopt/propagate/default/value, [type.numlit.kind], [type.numlit.ambig], and
// [type.numlit.cast] with its widen/trunc pair). The `type` namespace is
// REGISTERED here now (the spec exists, every anchor is in anchors.json).
// 370 → 380 at 90c90df (`7b136385`): the wolf-lang `d99d81a` signal tier writes spec/11-os.md —
// nine `os.*` anchors ([os.signal] and its eight children), the `os`
// namespace REGISTERED here now (the spec exists, every anchor is in
// anchors.json) — and wolf-lang `77466a3`'s cast-overflow follow-up adds [type.numlit.cast.wrap].
// The `pkg` namespace is REGISTERED too: wolf-lang `64a38f3` amended [conf.anchor.ns]
// for #120, so the FILED_REGISTRY_FINDINGS waiver dies with the filing.
// 380 → 393 at a900b8c (lupin 0.1.15): the wolf-lang `dde12aa` to `a900b8c` wave writes thirteen anchors —
// wolf-lang `a900b8c`'s char tier ([gram.lex.char], [type.char] and its lit/order/cast/
// interp children), wolf-lang's [mem.str.chars] (restated over List[char] by
// wolf-lang `a900b8c`), and wolf-lang `54857aa`'s entropy family ([os.random] and its five children).
// 393 → 396 at e561c6f (lupin 0.1.16): the wolf-lang `de9593b` and `e561c6f` pair writes three —
// [conf.directive.standalone] (module membership), [conf.trap.report] (the
// native two-line report) and [conf.trap.render] (this sprint's contract
// anchor: the interpreter's line:col rendering).
// 396 → 397 at addcd7f (lupin 0.1.17): wolf-lang `c1ca543` writes [gram.attr.index] and
// [gram.expr.index.origin] (+2) while its regen DROPPED [gram.lex.ident]
// (−1) — the hole is an upstream finding, wolf-lang#177, carried as a
// FILED_REGISTRY_HOLES notice until the registry re-gains the anchor.
// 397 → 403 at c88ab64 (lupin 0.1.19): the wave to v0.2.0 —
// [gram.item.let] grows the grouped-binder clause, [mem.list.slice]
// lands (#171), [type.str.concat] and its mix/cost children land,
// and r03's spec-extract scanner fix RE-GAINS [gram.lex.ident]: the
// wolf-lang#177 hole closes, the FILED_REGISTRY_HOLES waiver dies, and
// the cross-check gates the token like any other again.
// 403 → 404 at 83f83bb (lupin 0.1.19's second bump, the wolf-lang#186 merge):
// [gram.pat.struct] — struct patterns exist, and this machine's parser
// cites the clause on every StructPat node. Nothing dropped.
// HELD at 404 by b80d239 (lupin 0.1.20, the wolf-lang#194 merge): the spec tree is
// BYTE-IDENTICAL to the 83f83bb pin — wolf-lang#194's whole delta is lowering,
// corpus and CHANGELOG, so the registry neither gains nor drops a row.
// 404 → 407 at e6cf24e (lupin 0.1.21, the wolf-lang#202 merge): [mem.region.account] and
// its two children land in spec/02 §3 — the byte ledger and the
// process-wide live total. The key SETS were diffed both ways: nothing
// dropped (the wolf-lang#177 lesson). The pin's other spec edits grow no
// anchor — the pattern-family comma sentence tightens [gram.pat]'s existing
// production and r04's UNI_ESC amends [gram.lex.char]'s EBNF in place.
// 407 → 411 at 2bfbe5e (lupin 0.1.22, the wolf-lang#204 merge): [mem.region.cap] and its
// three children land with the ruling. Key sets diffed BOTH ways — four
// added, NOTHING dropped (wolf-lang#177's lesson, still standing).
// 411 -> 417 at v0.2.4 / 982f857 (lupin 0.1.25, the wolf-lang#236 merge): `[type.byte]` with
// `.cast`/`.op`/`.interp` and `[os.net]` with `[os.net.unix]` (#227).
// Key sets diffed BOTH ways — six added, NOTHING dropped (wolf-lang#177's
// lesson, still standing).
// 417 -> 422 at v0.2.5 / 6ade878 (`4d64d901`, wolf-lang v0.2.5): wolf-lang#240's spec/11
// delta — `[os.net.listen.opts]`, `[os.net.wait]`, `[os.cpus]`, and the new
// §4 heading `[os.proc]` with its `[os.proc.inherit]`. Key sets diffed BOTH
// ways — five added, NOTHING dropped (wolf-lang#177's lesson, still
// standing).
// 422 -> 424 at v0.2.6 / 398e5f5 (#65, wolf-lang v0.2.6): `[os.net.accept]`
// (#242, the fair accept) and `[conf.anchor.ns.admit]` (#239, how the NEXT
// namespace is admitted). Key sets diffed BOTH ways — two added, NOTHING
// dropped, no owner changed (wolf-lang#177's lesson, still standing). wolf-lang#248's
// seven `[sched.*]` are NOT here: they land at `ed8f526`, one merge after
// this tag — see `tests/anchor_admission.rs`.
// 424 -> 436 at v0.2.8 / 5c729e8 (#70, wolf-lang's own tag): TWELVE, in two
// merges. wolf-lang#262's three — `[os.net.io]`, `[os.net.writev]`, `[os.net.nodelay]`
// — plus the seven `[sched.*]` #65 deferred, which arrive because this pin is
// past `ed8f526`; then wolf-lang#269's `[os.fs]` section heading and `[os.fs.fstat]`
// under it. Key sets diffed BOTH ways — twelve added, NOTHING dropped, no
// owner changed (wolf-lang#177's lesson, still standing).
// 436 -> 445 at e9a17cb (#74, wolf-lang#272 dev-stamped): NINE, in one merge. wolf-lang#272's
// two `[mem.str.*]` — `[mem.str.parse]` (the parse family is one method, and
// its row is the lowercase mark `parse`) and `[mem.str.to_int]` (the grammar,
// the `[mem.str.ws]` trim, the row incl. a magnitude outside `int`) — and
// spec/10's new §4c heading `[type.interp]` with its six children
// `.value`/`.agg`/`.row`/`.union`/`.reason`/`.none`. Key sets diffed BOTH ways
// — nine added, NOTHING dropped, no owner changed (wolf-lang#177's lesson,
// still standing).
// 445 -> 446 at 2c03ed9 (#80, wolf-lang#277 dev-stamped): ONE, in one merge —
// `[mem.list.pop]` under spec/02, the clause that rules the recoverable
// `List` reads to the `none` row (wolf-lang#274). wolf-lang#277's other two rulings
// amend clauses that already had anchors: `[gram.lex.newline]` and
// `[gram.amb.else]` take #276's lookahead, `[conc.chan.close]` takes #273's
// spelling. Key sets diffed BOTH ways — one added, NOTHING dropped, no owner
// changed (wolf-lang#177's lesson, still standing).
// 446 -> 448 at 4c60946 (#82, wolf-lang v0.2.9 — the TAG): TWO, in one
// merge — spec/10's `[type.closure]` heading and its child
// `[type.closure.return]`, the clause that rules a `return` inside a closure
// to return from the CLOSURE (wolf-lang#268). wolf-lang#279's other ruling amends a
// clause that already had an anchor: `[type.str.concat]` and
// `[type.str.concat.mix]` take #278's char rows. Key sets diffed BOTH ways —
// two added, NOTHING dropped, no owner changed (wolf-lang#177's lesson,
// still standing).
// 448 -> 453 at e0ce018 (#87, wolf-lang#294 and wolf-lang#295, dev-stamped): FIVE, over two
// sprints — spec/01 §5's `[gram.pat.range]` (the range arm, wolf-lang#287)
// and spec/10 §7's `[type.unit]` heading with its three children
// `[type.unit.context]`, `[type.unit.discard]` and `[type.unit.consume]`
// (wolf-lang#275). wolf-lang#294 and wolf-lang#295's other ruling (#286) and wolf-lang#288's `send` row amend
// clauses that already had anchors: `[gram.expr.flow]` and
// `[conc.chan.close]`. Key sets diffed BOTH ways — five added, NOTHING
// dropped, no owner changed (wolf-lang#177's lesson, still standing).
// 453 -> 458 at 662b14c (#93, wolf-lang v0.2.10 — the TAG): FIVE, all
// wolf-lang#296's — spec/10 §8's `[type.fn]` heading with `[type.fn.ret]`
// (wolf-lang#284), §9's `[type.row]` heading with `[type.row.operand]`
// (#284), and spec/02's `[mem.str.imm]` (#293). Key sets diffed BOTH ways —
// five added, NOTHING dropped, no owner changed (wolf-lang#177's lesson,
// still standing). wolf-lang#306's `[os.fs.open]` widening and wolf-lang#315's `[type.fn.value]`
// / `[conc.chan.payload]` are past the tag: not in this registry.
// 458 -> 471 at c9237c1 (#101, wolf-lang v0.2.11 — the TAG): THIRTEEN over
// five sprints — wolf-lang#306's `[os.fs.open]` (#289); wolf-lang#315's `[type.fn.value]` and
// `[conc.chan.payload]` (#300, #268); wolf-lang#317's `[gram.expr.if]` and
// `[gram.fmt.if]` (#307); wolf-lang#324's `[type.map]`, `[type.map.key]` and
// `[mem.map.absent]` (#11, #154); wolf-lang#322's `[exec]` heading with
// `[exec.checked]` and `[exec.checked.budget]`, and `[mem.region.escape]`
// (#308, #310); wolf-lang#328's `[type.trait.op]` and `[type.trait.op.alias]` (#5).
// Key sets diffed BOTH ways — thirteen added, NOTHING dropped, no owner
// changed. `exec` is a new NAMESPACE, registered in spec/05's list and in
// `anchor::REGISTERED_NAMESPACES` in one change (`[conf.anchor.ns.admit]`).
// 471 -> 475 at a7f517e (#108, wolf-lang v0.2.12 — the TAG): FOUR over two
// sprints — wolf-lang#338's `[gram.fmt.break]` and `[gram.fmt.paren]` (wolf-lang#339,
// #340: the break that achieves the width, and a binary `else` fallback
// keeping the author's parens); wolf-lang#350's `[mem.region.edge.elem]` (#333, a
// store through a container index lends) and `[type.float.rem]` (#327, `%`
// on a float is C's `fmod`). Key sets diffed BOTH ways — four added, NOTHING
// dropped, no owner changed (wolf-lang#177's lesson, still standing). No new
// NAMESPACE: all four sit under `gram`/`mem`/`type`, and
// `spec/05-conformance.md` is untouched across `c9237c1..a7f517e`, which is
// the independent check on that — `anchor::REGISTERED_NAMESPACES` holds at
// thirteen.
// 475 -> 498 at 30731a6 (#113, wolf-lang v0.2.14 — the TAG): TWENTY-THREE
// over three sprints — wolf-lang#358's `gram.pat.nullary` and `conf.resolve`/
// `conf.resolve.ambient`; wolf-lang#357's `gram.expr.list`, `gram.fmt.list`,
// `gram.item.error`, `type.list.lit` ×5, `type.range` ×5 and
// `type.err.alias` ×5 (wolf-interp#106, this lane's mirror); wolf-lang#373's
// `mem.region.proc` and `os.net.writev.head` (#111). Key sets diffed BOTH
// ways — twenty-three added, NOTHING dropped. No new NAMESPACE: every one
// sits under `gram`/`type`/`conf`/`mem`/`os`, and `type.err.alias` is in
// `type`, not the reserved `err` — `anchor::REGISTERED_NAMESPACES` holds at
// thirteen.
// 498 -> 514 at 41695e7 (#120, wolf-lang#409 rebased on trunk 4b56441):
// SIXTEEN. Fifteen are wolf-lang#409's — `type.method` ×5 and `type.comb` ×4 in
// spec/10, and `conc.task.par.{order,fail,capture,chunk,det,cost}` in spec/03
// — and the sixteenth is wolf-lang#401's, carried in by the rebase. Key sets diffed
// BOTH ways: sixteen added, NOTHING dropped, no owner changed. No new
// NAMESPACE (`type`, `conc`, `mem`): `anchor::REGISTERED_NAMESPACES` holds.
// 514 -> 524 at 2e4ca769 (#133, wolf-lang v0.2.15 — the TAG): TEN. Key sets
// diffed BOTH ways: ten added, NOTHING dropped, no owner changed. No new
// NAMESPACE either — spec/05-conformance.md gains the `[conf.exit]` section
// wolf-lang#427 ruled, but its anchors sit under the already-registered `conf`, so
// `anchor::REGISTERED_NAMESPACES` holds at thirteen.
// 524 -> 539 at 93a5fe50 (#135, wolf-lang v0.2.16 — the TAG): FIFTEEN. Key
// sets diffed BOTH ways: fifteen added, NOTHING dropped, no owner changed —
// `conc.proc.{arg,handle,join}`, `conf.exit` and its five children,
// `mem.region.{imm.ret,root}`, `proto.cmp.pass`, `proto.record.{pass,trap}`
// and `type.err.alias.qualified`. No new namespace.
// 539 -> 542 at ec56a08f (r24, wolf-lang v0.2.18 — the TAG): THREE. Key sets
// diffed BOTH ways: three added, NOTHING dropped, no owner changed —
// `mem.model.place.elem`, `mem.model.place.rhs` (spec/02) and
// `os.fs.path.domain` (spec/11). No new namespace.
// 542 -> 542 at c2401f05 (r25, wolf-lang v0.2.19 — the TAG): key sets diffed
// BOTH ways, the same set; spec/02 gains prose, no anchor.
// 542 -> 544 at cdde128a (r26, wolf-lang v0.2.20 — the TAG): TWO. Key sets
// diffed BOTH ways: two added, NOTHING dropped, no owner changed —
// `mem.tier0.excl.4` (spec/02) and `type.row.else` (spec/10).
// No new namespace.
// 544 -> 546 at dfcc2f13 (r27, wolf-lang v0.2.21 — the TAG): TWO. Key sets
// diffed BOTH ways: two added, NOTHING dropped, no owner changed —
// `type.row.defer` (spec/10) and `type.row.match` (spec/10).
// No new namespace.
// 546 -> 569 at 8e36bc1a (r28, wolf-lang v0.2.22 — the TAG): TWENTY-THREE.
// Key sets diffed BOTH ways: twenty-three added, NOTHING dropped —
// `abi.asm`, `abi.asm.inline`, `abi.asm.link`, `abi.asm.machines`,
// `abi.asm.roster`, `abi.c.export`, `abi.c.import`, `abi.layout.c`,
// `abi.target`, `abi.target.entry`, `abi.target.none`,
// `abi.target.none.alloc`, `abi.target.none.codegen`,
// `abi.target.none.hooks` (spec/04, wolf-lang#543 to wolf-lang#557), `gram.item.attr.cfg`,
// `gram.item.attr.set` (spec/01, wolf-lang#543), `mem.unsafe.sig` (spec/02, wolf-lang#549),
// `os.fs.read_at`, `os.fs.seek`, `os.fs.std`, `os.fs.tell` (spec/11, #171),
// `proto.record.first` (spec/06) and `type.numlit.cast.narrow`
// (spec/10, wolf-lang#552). No new namespace.
// 569 -> 595 at 294d626d (r30, wolf-lang v0.2.24 — the TAG, two releases
// forward): TWENTY-SIX. Key sets diffed BOTH ways: twenty-six added,
// NOTHING dropped — `abi.interrupt`, `abi.layout.{align,packed,query}`,
// `abi.link`, `abi.link.{extern,script,section}` (spec/04, wolf-lang#573 to wolf-lang#578),
// `mem.prov.device`, `mem.static{,.1,.2,.3}`, `mem.unsafe.raw.4`,
// `mem.unsafe.volatile{,.1,.2,.3}` (spec/02, wolf-lang#564, wolf-lang#576, #193),
// `conc.mm.atomic.order`, `conc.mm.atomic.raw{,.1,.2,.3,.4,.5}` and
// `conc.mm.fence` (spec/03, wolf-lang#593). No new namespace.
// #296 and #303 / a5378e3f: complete key sets diffed both ways, none lost.
// #312 / b16353e8: 705 -> 706, `abi.target.main` (wolf-lang#963, spec/04), none lost.
// 44dc409d: 724 -> 801, key sets diffed both ways, none lost, no new namespace.
const ANCHORS_TOTAL: usize = 801;

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn options(out: &str) -> ExportOptions {
    let root = crate_root();
    let upstream = root.join(wolf_interp::upstream_root());
    ExportOptions {
        corpus: upstream.join("corpus"),
        spec: upstream.join("spec"),
        suites: root.join("tests"),
        repl_doc: root.join("docs/repl.md"),
        pin: root.join("vendor/upstream/PIN"),
        out: root.join("target").join(out),
    }
}

/// The binary itself, run from the crate root.
fn lupin(args: &[&str]) -> std::io::Result<Output> {
    std::process::Command::new(env!("CARGO_BIN_EXE_lupin"))
        .args(args)
        .current_dir(crate_root())
        .output()
}

/// The work's result and when it started and ended.
fn timed<T>(work: impl FnOnce() -> T) -> (T, (Instant, Instant)) {
    let start = Instant::now();
    let value = work();
    (value, (start, Instant::now()))
}

/// The three exports this binary's tests compare: the bundle every test
/// shares, the re-export `re_export_is_byte_identical` holds it to, and the
/// CLI's own export `the_cli_speaks_the_bundle_end_to_end` checks. Each test
/// asserts on its own export's result; the spans are when each ran.
struct Exports {
    bundle: (ExportOptions, ExportSummary),
    again: (ExportOptions, Result<ExportSummary, String>),
    cli: (PathBuf, std::io::Result<Output>),
    spans: [(Instant, Instant); 3],
}

/// The three exports, made once, the first time any test asks for one, all
/// at once, each on its own thread (#357 and #359: the re-export and the CLI's export
/// used to start only after the bundle, so the binary was two exports long).
fn exports() -> &'static Exports {
    static EXPORTS: OnceLock<Exports> = OnceLock::new();
    EXPORTS.get_or_init(|| {
        let first = options("test-bundle");
        let again = options("test-bundle-again");
        let cli = crate_root().join("target/test-bundle-cli");
        let ((summary, bundle_span), (again_summary, again_span), (exported, cli_span)) =
            std::thread::scope(|scope| {
                let bundle = scope.spawn(|| timed(|| export::export(&first)));
                let again = scope.spawn(|| timed(|| export::export(&again)));
                let exported = scope.spawn(|| {
                    let out = cli.to_str().expect("utf-8");
                    timed(|| lupin(&["conformance", "export", "--out", out, "--json"]))
                });
                (
                    bundle.join().expect("the bundle's thread"),
                    again.join().expect("the re-export's thread"),
                    exported.join().expect("the CLI export's thread"),
                )
            });
        let summary = summary.expect("the export must succeed");
        Exports {
            bundle: (first, summary),
            again: (again, again_summary),
            cli: (cli, exported),
            spans: [bundle_span, again_span, cli_span],
        }
    })
}

/// One bundle, exported once, shared by every test in this binary.
fn bundle() -> &'static (ExportOptions, ExportSummary) {
    &exports().bundle
}

/// A fresh copy of the shared bundle, file for file, under `target/<name>`.
fn copy_of_bundle(name: &str) -> PathBuf {
    let (options, _) = bundle();
    let to = crate_root().join("target").join(name);
    if to.exists() {
        std::fs::remove_dir_all(&to).expect("removable");
    }
    for (relative, bytes) in tree(&options.out) {
        let path = to.join(&relative);
        std::fs::create_dir_all(path.parent().expect("under the copy")).expect("creatable");
        std::fs::write(&path, bytes).expect("writable");
    }
    to
}

#[test]
fn the_shared_exports_run_at_once() {
    // #357 and #359: the bundle, the re-export and the CLI's export run together, so
    // this binary is one export long end to end, not two. Each of the three
    // starts before any of them ends.
    let spans = &exports().spans;
    let origin = spans.iter().map(|span| span.0).min().expect("three spans");
    let last_start = spans.iter().map(|span| span.0).max().expect("three spans");
    let first_end = spans.iter().map(|span| span.1).min().expect("three spans");
    let seconds: Vec<(u64, u64)> = spans
        .iter()
        .map(|(start, end)| ((*start - origin).as_secs(), (*end - origin).as_secs()))
        .collect();
    assert!(
        last_start < first_end,
        "the bundle, the re-export and the CLI's export ran in turn, (start, end) in seconds: {seconds:?}"
    );
}

/// Every file under a directory, as (relative slash path, bytes), sorted.
fn tree(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
            .expect("readable")
            .map(|e| e.expect("entry").path())
            .collect();
        entries.sort();
        for entry in entries {
            if entry.is_dir() {
                walk(&entry, root, out);
            } else {
                let relative = entry
                    .strip_prefix(root)
                    .expect("under root")
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((relative, std::fs::read(&entry).expect("readable")));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
fn re_export_is_byte_identical() {
    let (first_options, first) = bundle();
    let (second_options, second) = &exports().again;
    let second = second.as_ref().expect("the re-export must succeed");
    assert_eq!(first.bundle_sha256, second.bundle_sha256);

    // The root hash covers every file except the manifest; compare the whole
    // trees byte-for-byte so the manifest is held to the same standard.
    let a = tree(&first_options.out);
    let b = tree(&second_options.out);
    assert_eq!(a.len(), b.len(), "the two exports differ in file count");
    for ((path_a, bytes_a), (path_b, bytes_b)) in a.iter().zip(&b) {
        assert_eq!(path_a, path_b);
        assert_eq!(bytes_a, bytes_b, "{path_a} differs between two exports");
    }
}

#[test]
fn the_bundle_opens_verified_and_its_records_reference_bundled_programs() {
    let (options, summary) = bundle();
    let verified = export::open_bundle(&options.out).expect("a fresh bundle verifies");
    assert_eq!(verified.pin, summary.pin);
    assert_eq!(verified.bundle_sha256, summary.bundle_sha256);
    assert_eq!(verified.expected.len(), summary.records);

    // The reference target is Linux even when the exporter is Windows.
    // These corpus programs handle Windows's error row and exit, whereas
    // this machine refuses the Unix host operation before it can run.
    for (path, name) in [
        ("corpus/os/ids_read.lu", "os_uid"),
        ("corpus/os/signal_reserved_rows.lu", "os_signal_realtime"),
    ] {
        let record = verified.expected.iter().find(|r| r.file == path).unwrap();
        assert_eq!(
            record.verdict,
            wolf_interp::protocol::Verdict::Unsupported,
            "{path}: {record:?}"
        );
        assert_eq!(record.phase_reached, wolf_interp::phase::Phase::Resolve);
        assert!(
            record.extensions["x-unsupported"]
                .as_str()
                .unwrap()
                .contains(name)
        );
    }

    // The far host number must use the same Linux target in the shape
    // check and the following error/refusal decision, even on Windows.
    let group_rows = verified
        .expected
        .iter()
        .find(|r| r.file == "corpus/os/group_rows.lu")
        .unwrap();
    assert_eq!(
        group_rows.verdict,
        wolf_interp::protocol::Verdict::Exit(0),
        "{group_rows:?}"
    );
    assert_eq!(group_rows.phase_reached, wolf_interp::phase::Phase::Run);
    assert_eq!(
        group_rows.stdout_sha256.as_deref(),
        Some("b9fad54da11591428f222c99522e3943008c8b77b46aa27ab4784f3ad328f6b4")
    );
    assert!(!group_rows.extensions.contains_key("x-unsupported"));

    // Every record names a program that ships in the bundle, by its
    // bundle-relative slash path, in sorted order (two exports of the same
    // trees diff cleanly).
    let mut previous = String::new();
    for record in &verified.expected {
        assert!(
            options.out.join(&record.file).is_file(),
            "{} is recorded but not bundled",
            record.file
        );
        assert!(
            record.file.starts_with("corpus/") || record.file.starts_with("suite/"),
            "{}",
            record.file
        );
        assert!(!record.file.contains('\\'), "{}", record.file);
        assert!(previous < record.file, "records must be sorted by file");
        previous.clone_from(&record.file);
    }
}

#[test]
fn the_pin_and_the_counts_are_the_ones_this_sprint_recorded() {
    // The count ledger, lupin 0.1.12 edition (pin `4e316ad`): 283 corpus
    // files (261 entries + 22 members) + 37 suite programs (7 UB triggers,
    // 8 twins, 9 fault litmuses + 7 twins, 5 witnesses — the T1 pair and
    // P1's protector form retired with issue #18: their `as bool` and `*u8`
    // signatures are outside the language now, see `UbRow::coverage` and
    // `tests/ub/`, plus the issue #20 freeze-read twin) = 320 programs,
    // 298 entries conform-run into reference records. The pin brought three
    // compiler sprints and no spec delta: wolf-lang `5b73bd8` (bench integrity), wolf-lang `430f5a4` (a
    // real miscompile — `region.foreign` roots are role-scoped now) and
    // wolf-lang `e794ea7` (str equality without a call, and `str_from_utf8`, the
    // language's first bytes-to-str path) — 3 new corpus files, one per
    // sprint. Two ran clean here at first sight; the third needed the
    // `str_from_utf8` builtin, this pin's only implementation work — see
    // the corpus-harness ledger. A pin bump or a new suite file moves
    // these numbers — move them *deliberately*, here and in the
    // corpus-harness ledger.
    // 340/317 → 364/338 at b522b8a (`d5a02cff`): the c25/s105/front-end wave's
    // 24 corpus files (21 entries) land; the suite programs are unmoved.
    // 364/338 → 376/348 at 1b149ba (`e2dbd40d`): the wolf-lang `7187c6d` wave's 12 corpus
    // files (10 entries) land; the suite programs are unmoved.
    // 376/348 → 382/354 at 87405ac (`67f58acf`): the wolf-lang `87405ac` ruling wave's 6 corpus
    // files (all entries) land; the suite programs are unmoved.
    // 382/354 → 388/360 at 21b129e (`1f425c53`): the wolf-lang `d27b5c9` and `21b129e` wave's 6 corpus
    // files (all entries) land; the suite programs are unmoved.
    // 388/360 → 398/370 at da8582d (`17c5318f`): the wolf-lang `da8582d` constant-time tier's 10
    // corpus files (all entries) land; the suite programs are unmoved.
    // 398/370 → 411/383 at 77466a3 (`b682bcf3`): the wolf-lang `77466a3` numeric-literal tier's 13
    // corpus files (all entries) land; the suite programs are unmoved.
    // 411/383 → 422/393 at 90c90df (`7b136385`): the wolf-lang `d99d81a` to `90c90df` wave's 11 corpus
    // files (10 entries, 1 member) land; the suite programs are unmoved.
    // 422/393 → 440/411 at a900b8c (lupin 0.1.15): the wolf-lang `dde12aa` to `a900b8c` wave's 18 corpus
    // files (all entries) land; the suite programs are unmoved.
    // 440/411 → 441/412 (lupin 0.1.16): the suite grows one — `trap_site.lu`, the
    // `[conf.trap.render]` cross-machine site witness (6:5 on both
    // machines); the corpus is unmoved.
    // 441/412 → 460/427 at e561c6f (lupin 0.1.16): the wolf-lang `e7abf03` to `e561c6f` wave's 19 corpus
    // files land — 15 entries (the module-membership resolve witnesses, the wolf-lang `e561c6f`
    // overflow-on-pop twins, the wolf-lang `30824b7` match/str cluster, the four numlit
    // witnesses) and the 4 bare members `[conf.directive.standalone]`
    // makes legible; the suite is unmoved.
    // 460/427 → 468/435 at addcd7f (lupin 0.1.17): the wolf-lang `c1ca543` wave's 8 corpus files
    // land, all entries — the index_origin_* witnesses this sprint
    // implements against (six run-reaching, the E0813 and E0211 fail
    // pins); the suite is unmoved.
    // 468/435 → 483/450 at c88ab64 (lupin 0.1.19): the wave to
    // v0.2.0 — 15 corpus files, all entries (the comma-group let_group quartet,
    // the s128 destructure trio, the #171 slice quartet, the string-append concat
    // quartet); the suite is unmoved.
    // 483/450 → 493/460 at 83f83bb (lupin 0.1.19's second bump, the wolf-lang#186 merge):
    // 10 corpus files, all entries — the six [gram.pat.struct] witnesses
    // and #184's slice quartet; the suite is unmoved.
    // 493/460 → 501/468 at b80d239 (lupin 0.1.20, the wolf-lang#194 merge): 8 corpus files,
    // all entries — the match ARM witness set (#179's table); the suite is
    // unmoved.
    // 501/468 → 512/479 at e6cf24e (lupin 0.1.21, the wolf-lang#202 merge + the ledger
    // ritual): 11 corpus files, all entries — the two [mem.region.account]
    // relation witnesses, the three pattern-family comma refusals, #196's two
    // or-pattern residue pins, r04's seven-digit escape witness, and the
    // region/lint/defer trio; the suite is unmoved.
    // 512/479 → 517/484 at 2bfbe5e (lupin 0.1.22, the wolf-lang#204 merge): 5 corpus files,
    // all entries — the three [mem.region.cap] witnesses and the comma tightening's two
    // separator refusals; the suite is unmoved.
    // 517/484 → 520/487 at 8cda3aa (lupin 0.1.23, wolf-lang v0.2.2): 3 corpus files,
    // all entries — #209's `faults/trap_skips_root_defers.lu` and #198's
    // string pair; the suite is unmoved (this sprint's new suite programs are
    // inline fixtures, which the extractor does not harvest).
    // 520/487 to 524/490 at 3befc3e (lupin 0.1.24, wolf-lang v0.2.3): 4 corpus files
    // - #215's multiline pair and wolf-lang#221's two-file `conc/proc_cross_module/`
    // module, whose member is a program but not a record, which is why the
    // two counts move by 4 and by 3; the suite is unmoved (lupin 0.1.24's new suite
    // programs are inline fixtures, which the extractor does not harvest).
    // 524/490 to 541/507 at 982f857 (lupin 0.1.25, wolf-lang v0.2.4): the seventeen
    // wolf-lang#236 adds, all entries.
    // 541/507 -> 545/511 at 6ade878 (`4d64d901`, wolf-lang v0.2.5): 4 corpus files
    // — wolf-lang#240's `net/{reuse_port,inherit_listener,wait_readiness}.lu` and
    // `os/cpus.lu`, all entries, so both counts move by 4; the suite is
    // unmoved (`4d64d901`'s new suite programs are inline fixtures, which the
    // extractor does not harvest).
    // 545/511 -> 546/512 at 398e5f5 (#65, wolf-lang v0.2.6): 1 corpus file
    // — wolf-lang#244's `net/accept_race.lu`, an entry, so both counts move by 1; the
    // suite is unmoved (#65's new suite programs are inline fixtures, which
    // the extractor does not harvest).
    // 546/512 -> 552/518 at v0.2.8 / 5c729e8 (#70, wolf-lang's own tag): 6
    // corpus files — wolf-lang#262's `net/{writev_gather,nodelay,syscall_first}.lu` and
    // wolf-lang#269's `strings/to_int.lu`, `rows/to_int_not_an_int.lu`, `fs/fstat.lu`,
    // all entries, so both counts move by 6; the suite is unmoved (#70's new
    // suite programs are inline fixtures, which the extractor does not
    // harvest).
    // 552/518 -> 555/521 at e9a17cb (#74, wolf-lang#272 dev-stamped — `3103577` plus one
    // bench-only commit, whose `spec/`+`corpus/` trees are byte-identical to the
    // merge's): a NET 3 corpus
    // files. Four arrive — `strings/interp_values.lu`, `conc/reason_interp.lu`,
    // `conc/chan_param_for.lu` and `rows/to_int_parse.lu` — and one leaves,
    // `rows/to_int_not_an_int.lu`, which is the same witness under the name
    // the mark it pins now has. All entries, so both counts move by 3; the
    // suite is unmoved (#74's new test is an inline fixture, which the
    // extractor does not harvest).
    // 555/521 -> 558/524 at 2c03ed9 (#80, wolf-lang#277 dev-stamped): 3 corpus files,
    // none leaving — `grammar/else_default_newline.lu`,
    // `conc/chan_closed_row.lu` and `memory/list_pop_empty.lu`, all entries,
    // so both counts move by 3. `grammar/else_chain.lu` is EDITED, not added,
    // and moves neither count; the suite is unmoved (#80's new tests are
    // inline fixtures, which the extractor does not harvest).
    // 558/524 -> 559/525 at 4c60946 (#82, wolf-lang v0.2.9): 1 corpus file,
    // none leaving — `typecheck/closure_return.lu`, an entry, so both counts
    // move by 1. `strings/concat_mix_char.lu` is EDITED, not added, and moves
    // neither count; the suite is unmoved (#82's new tests are inline
    // fixtures and one REPL transcript, neither of which the extractor
    // harvests).
    // 559/525 -> 567/533 at e0ce018 (#87, wolf-lang#294 and wolf-lang#295, dev-stamped): 8
    // corpus files, none leaving — wolf-lang#294 and wolf-lang#295's `grammar/match_range.lu`,
    // `grammar/match_range_char.lu`, `grammar/match_range_open.lu`,
    // `rows/match_range_empty.lu`, `grammar/match_switch.lu` and wolf-lang#288's
    // `conc/chan_send_closed_row.lu`,
    // `conc/spawn_tail_send_raised_row.lu`,
    // `typecheck/unit_context_discard.lu`, all entries, so both counts move
    // by 8; the suite is unmoved (#87's new tests are inline fixtures,
    // which the extractor does not harvest).
    // 567/533 -> 572/538 at 662b14c (#93, wolf-lang v0.2.10, the TAG): 5
    // corpus files, none leaving — wolf-lang#296's `rows/negative/row_operand_add.lu`,
    // `rows/negative/row_operand_compare.lu`, `typecheck/tail_declared_str.lu`,
    // `typecheck/tail_declared_union.lu`, `typecheck/str_slice_assign.lu`,
    // all entries, so both counts move by 5; the suite is unmoved (#93's
    // twelve `tests/s151/*.lu` witnesses are test-owned fixtures under a
    // directory the extractor does not harvest, and its other tests are
    // inline).
    let (_, summary) = bundle();
    // 572/538 -> 608/574 at c9237c1 (#101, wolf-lang v0.2.11 — the TAG):
    // thirty-six entries, `members` holds at 34.
    // 608/574 -> 618/583 at a7f517e (#108, wolf-lang v0.2.12 — the TAG): 10
    // corpus files, none leaving, so `programs` moves by 10 — but NINE of
    // them are entries and one is the member `traits/op_eq_imported/cmp/c.lu`,
    // so `records` moves by 9 and the two counts part company for the first
    // time in this ledger. The suite is unmoved (#108's new tests are inline
    // fixtures and one measured table, which the extractor does not harvest).
    // 618/583 -> 653/618 at 30731a6 (#113, wolf-lang v0.2.14 — the TAG): 35
    // corpus files, none leaving, every one an entry (no new members), so
    // both counts move by 35 and `members` holds at 35. The suite is unmoved
    // (#113's tests are inline fixtures the extractor does not harvest).
    // 653/618 -> 692/651 at 41695e7 (#120, wolf-lang#409 rebased on trunk
    // 4b56441): thirty-nine corpus files, none leaving, thirty-three of them
    // entries — so `programs` moves by 39 and `records` by 33, and the two
    // counts part company again by the six new members.
    // 692/651 -> 704/663 at 2e4ca769 (#133, wolf-lang v0.2.15 — the TAG, and
    // the first pin `merge-base --is-ancestor` answers yes for): twelve
    // corpus files, none leaving, every one an ENTRY — so both counts move by
    // twelve and `members` holds at 41, the first bump since #108 where the
    // two counts move together. The suite is unmoved (#133's new tests are
    // inline fixtures the extractor does not harvest).
    // 704/663 -> 728/684 at 93a5fe50 (#135, wolf-lang v0.2.16 — the TAG):
    // twenty-four corpus files, none leaving, twenty-one of them entries —
    // `programs` by 24, `records` by 21, the three new members the gap.
    // 728/684 -> 785/740 at ec56a08f (r24, wolf-lang v0.2.18 — the TAG):
    // fifty-seven corpus files, none leaving, fifty-six of them entries —
    // `programs` by 57, `records` by 56, the one new member the gap.
    // 785/740 -> 816/771 at c2401f05 (r25, wolf-lang v0.2.19 — the TAG):
    // thirty-one corpus files, none leaving, every one an entry — both
    // counts move by thirty-one.
    // 816/771 -> 899/854 at cdde128a (r26, wolf-lang v0.2.20 — the TAG):
    // eighty-three corpus files, none leaving, every one an entry — both
    // counts move by eighty-three.
    // 899/854 -> 930/884 at dfcc2f13 (r27, wolf-lang v0.2.21 — the TAG):
    // thirty-one corpus files, none leaving, thirty of them entries —
    // `programs` by 31, `records` by 30, the one new member the gap.
    // 930/884 -> 985/938 at 8e36bc1a (r28, wolf-lang v0.2.22 — the TAG):
    // fifty-five corpus files, none leaving, fifty-four of them entries —
    // `programs` by 55, `records` by 54, the one new member the gap.
    // 985/938 -> 987/940 at the same pin (#193): the bundle harvests
    // `tests/ub`, and row L4 brings a trigger and its twin — both counts by
    // two, the corpus unmoved.
    // 987/940 -> 1042/995 at 294d626d (r30, wolf-lang v0.2.24 — the TAG):
    // fifty-five corpus files, none leaving, every one an entry — both
    // counts move by fifty-five.
    // 1042/995 -> 1044/997 at the same pin (#201): row L3 brings a trigger
    // and its twin to `tests/ub` — both counts by two, the corpus unmoved.
    // #296 and #303: 223 corpus programs / 208 entry records added, none lost.
    // #312 / b16353e8: 14 corpus programs, 14 entry records, none lost.
    // Two UB triggers and a defined twin for borrows surviving a call or block
    // add three programs and three records without moving the corpus pin.
    // 1298/1236 -> 1601/1535 at 44dc409d: 303 corpus programs, 299 of them
    // entries, none lost.
    assert_eq!(summary.pin, "44dc409d6c85f3682af9bca6673122e69d1afbcd");
    assert_eq!(summary.programs, 1601);
    assert_eq!(summary.records, 1535);
    assert_eq!(summary.anchors_total, ANCHORS_TOTAL);
}

#[test]
fn coverage_is_ratcheted() {
    let (options, summary) = bundle();
    assert_eq!(summary.anchors_total, ANCHORS_TOTAL);
    assert!(
        summary.anchors_covered >= RATCHET_FLOOR,
        "coverage DROPPED: {} covered anchors, the ratchet floor is {RATCHET_FLOOR}. \
         A tagged test or a `conforms:` line was lost — restore it, or renegotiate \
         the floor with the gap list on the table (never silently).",
        summary.anchors_covered
    );
    // The floor tracks the count exactly: growth is recorded by raising it,
    // so the *next* drop is caught at the new water line, not the old one.
    assert_eq!(
        summary.anchors_covered, RATCHET_FLOOR,
        "coverage GREW (good!) — raise RATCHET_FLOOR to {} in the same commit",
        summary.anchors_covered
    );

    // The red path, demonstrated: dropping one covered clause's tests leaves
    // a count below the floor. This is the "red-test PR" of the acceptance
    // criterion, run against the real matrix rather than planted in a mock.
    let matrix = std::fs::read_to_string(options.out.join("coverage/matrix.jsonl"))
        .expect("the matrix ships in the bundle");
    let covered_lines = matrix
        .lines()
        .filter(|line| line.contains("\"status\":\"covered\""))
        .count();
    assert_eq!(covered_lines, summary.anchors_covered, "matrix vs manifest");
    assert!(
        covered_lines - 1 < RATCHET_FLOOR,
        "losing any single covered anchor must fall below the floor"
    );
}

#[test]
fn the_consumption_dry_run_is_green() {
    // The acceptance criterion: "a harness stands in for the compiler
    // (replaying recorded interpreter results) and exercises the full
    // pull → run → diff path". Replaying the bundle's own records must be
    // perfect agreement — anything else means the pipeline, not a program,
    // is broken.
    let (options, summary) = bundle();
    let verified = export::open_bundle(&options.out).expect("verifies");
    let outcome = export::check(
        &verified,
        &CheckImpl::Replay(options.out.join("expected/records.jsonl")),
        Duration::from_millis(30_000),
    )
    .expect("the dry run runs");
    assert_eq!(outcome.compared, summary.records);
    assert_eq!(outcome.divergences, Vec::new());
}

#[test]
fn a_tampered_bundle_is_refused() {
    // #357 and #359: the two bundles this test spoils are copies of the shared one,
    // file for file (`re_export_is_byte_identical` holds a fresh export to
    // it byte for byte), then spoiled and opened in turn as before.
    let tampered = copy_of_bundle("test-bundle-tampered");
    let truncated = copy_of_bundle("test-bundle-truncated");
    let hello = tampered.join("corpus/hello.lu");
    let mut bytes = std::fs::read(&hello).expect("readable");
    bytes.extend_from_slice(b"\n// tampered\n");
    std::fs::write(&hello, bytes).expect("writable");
    let err = export::open_bundle(&tampered).expect_err("a tampered bundle must be refused");
    assert!(err.contains("integrity"), "{err}");
    assert!(err.contains("corpus/hello.lu"), "{err}");

    // A missing file is refused just as loudly as a modified one.
    std::fs::remove_file(truncated.join("vocab/traps.json")).expect("removable");
    let err = export::open_bundle(&truncated).expect_err("a truncated bundle must be refused");
    assert!(err.contains("vocab/traps.json"), "{err}");
}

#[test]
fn the_vocabularies_ship_closed() {
    let (options, _) = bundle();
    let traps: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(options.out.join("vocab/traps.json")).expect("ships"),
    )
    .expect("json");
    let kinds = traps["kinds"].as_array().expect("kinds");
    // `stack-overflow` and `argument-utf8` close the set at the
    // pin's fourteen.
    assert_eq!(kinds.len(), 14, "[conf.trap.set] is the closed fourteen");
    assert_eq!(kinds[0], "overflow");
    assert_eq!(kinds[11], "deadlock");
    assert_eq!(kinds[12], "stack-overflow");
    assert_eq!(kinds[13], "argument-utf8");
    assert_eq!(traps["closed"], true);

    let rows: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(options.out.join("vocab/ub-rows.json")).expect("ships"),
    )
    .expect("json");
    let rows = rows["rows"].as_array().expect("rows");
    assert_eq!(
        rows.len(),
        13,
        "[mem.ub] is the closed thirteen (L4 since s209, L3 since is74)"
    );
    for row in rows {
        // D2 on the wire: every row names what it licenses, and its coverage
        // status is stated rather than implied ([proto.record.unsupported]'s
        // honesty contract, applied to the matrix).
        assert!(!row["licenses"].as_str().expect("licenses").is_empty());
        assert!(!row["coverage"].as_str().expect("coverage").is_empty());
    }
}

#[test]
fn the_anchor_registry_cross_check_holds_at_this_pin() {
    // Target 1 of the sprint: the pinned `anchors.json` is shared *data* —
    // consumed, and cross-checked against an independent extraction of the
    // spec markdown. A mismatch is an upstream finding; anything unfiled
    // refuses the export (`export::cross_check_registry`, red-tested in
    // the library). The pkg disagreement that stood here from c9da6d9 to
    // 77466a3 (wolf-lang#120) was fixed upstream by wolf-lang `64a38f3`.
    let spec = crate_root().join(wolf_interp::upstream_root()).join("spec");
    let text = std::fs::read_to_string(spec.join("anchors.json")).expect("readable");
    let value: serde_json::Value = serde_json::from_str(&text).expect("json");
    let registry: std::collections::BTreeMap<String, String> = value["anchors"]
        .as_object()
        .expect("anchors")
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned()))
        .collect();
    assert_eq!(registry.len(), ANCHORS_TOTAL);
    let notices =
        export::cross_check_registry(&spec, &registry).expect("nothing unfiled disagrees");
    // Zero notices at c88ab64: the one FILED hole that stood from addcd7f —
    // c1f54f2's anchors regen dropped `gram.lex.ident` while spec/01 §1.3
    // still defined it (wolf-lang#177) — died at this pin, exactly as the
    // waiver contract promised: upstream r03 fixed the spec-extract scanner,
    // the v0.2.0 registry re-gained the anchor, the FILED_REGISTRY_HOLES row
    // came out, and the cross-check gates the token like any other again.
    assert_eq!(notices, Vec::<String>::new());
}

#[test]
fn the_coverage_table_is_the_honesty_document() {
    let (options, summary) = bundle();
    let rendered = std::fs::read_to_string(options.out.join("coverage/coverage.md"))
        .expect("the table ships IN the bundle");
    // The headline numbers are in the prose, so a human reading the artifact
    // sees the same figures the manifest carries.
    assert!(rendered.contains(&format!(
        "{} / {} registered anchors",
        summary.anchors_covered, summary.anchors_total
    )));
    // The UB enumeration's dedicated section (D2): all twelve rows, each
    // detected-and-paired or carrying its named reason (L4 since #193).
    assert!(rendered.contains("The UB enumeration"));
    for id in [
        "P1", "P2", "P3", "P4", "P5", "P6", "L1", "L2", "L4", "T1", "T2", "C1",
    ] {
        assert!(rendered.contains(&format!("| {id} |")), "{id} missing");
    }
    assert!(rendered.contains("deferred(concurrency)"));
    assert!(rendered.contains("unreachable at this tier"));
    // The debt list is printed in full — part of the product, not a private
    // shame file.
    assert!(rendered.contains("Debt list"));
}

#[test]
fn the_cli_speaks_the_bundle_end_to_end() {
    // The process contract: export prints the summary and exits 0; check in
    // replay mode is the dry run and exits 0; check of a tampered bundle is
    // a *tool* error (exit 2) — corrupted expectations are never verdicts.
    // The export (`conformance export --out <out> --json`) is the CLI's
    // span in `exports()`.
    let run = |args: &[&str]| lupin(args).expect("the binary runs");
    let (out, exported) = &exports().cli;
    let exported = exported.as_ref().expect("the binary runs");
    assert!(exported.status.success());
    let summary: serde_json::Value =
        serde_json::from_slice(&exported.stdout).expect("the summary is JSON");
    assert_eq!(summary["bundle_sha256"], bundle().1.bundle_sha256);

    let records = out.join("expected/records.jsonl");
    let checked = run(&[
        "conformance",
        "check",
        out.to_str().expect("utf-8"),
        "--replay",
        records.to_str().expect("utf-8"),
    ]);
    assert!(checked.status.success(), "{checked:?}");
    let stdout = String::from_utf8_lossy(&checked.stdout);
    assert!(stdout.contains("divergences: 0"), "{stdout}");

    // Exactly one counterparty, or the tool refuses.
    let neither = run(&["conformance", "check", out.to_str().expect("utf-8")]);
    assert_eq!(neither.status.code(), Some(2));
}
