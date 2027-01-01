//! The `run` rung against the pinned corpus — `2db56b73`'s acceptance test.
//!
//! Nothing here hardcodes an outcome except the **first-run ledger**, which is
//! deliberately a written list: the sprint asks for "the exact set of files that
//! reach `run` with their outcomes", and a set that is only ever computed cannot
//! regress visibly. Everything else is driven by the corpus's own directives.
//!
//! The load-bearing assertion is `no_corpus_file_mismatches_its_expectation`:
//! `[proto.cmp.triage]` makes a disagreement a *finding*, triaged by a human
//! with the spec as defendant — never silently absorbed by moving a number here
//! or, worse, by editing the corpus.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use wolf_interp::Observed;
use wolf_interp::corpus::{self, Outcome};
use wolf_interp::directive::{Check, Directives, ExitSpec};
use wolf_interp::ledger::{self, Judgement};
use wolf_interp::phase::Phase;
use wolf_interp::protocol::{ObservationRecord, Verdict};
use wolf_interp::trap::TrapKind;

mod common;

fn corpus_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(wolf_interp::upstream_root())
        .join("corpus")
}

/// One corpus entry, observed at the deepest rung this machine reaches:
/// exactly what `observe_record(path, source, None)` returned for it.
struct Observation {
    path: String,
    directives: Directives,
    source: Vec<u8>,
    record: ObservationRecord,
    observed: Observed,
}

/// THE WALK, ONCE (#357 and #359). Every test below that reads the corpus's
/// observations reads THESE: one `observe_record(path, source, None)` per
/// entry, taken the first time a test asks and shared by the rest. Each
/// test used to take its own, so this binary walked the whole corpus a
/// dozen times over, and on windows that was more than four hours of one
/// job (wolf-interp's nightly at 725d86da, cancelled at 330 minutes). The
/// assertions are the ones they were, over the same observations; only
/// the number of times the corpus is evaluated changed. The one test that
/// needs a SECOND observation, `evaluation_is_deterministic_over_the_corpus`,
/// takes its own fresh walk and compares it against this one.
///
/// The walk runs on up to four threads (`observe_each`, `common::each`). A
/// file whose observation panics is recorded as that panic, and every test
/// that reads the walk fails with it, rather than each re-walking the corpus
/// to find it again.
fn observations() -> &'static [Observation] {
    static WALK: OnceLock<Result<Vec<Observation>, String>> = OnceLock::new();
    let walk = WALK.get_or_init(|| {
        let root = corpus_root();
        let report = corpus::walk(&root, None).expect("the pinned corpus is walkable");
        let files: Vec<(String, Directives)> = report
            .files
            .into_iter()
            .filter_map(|file| match file.outcome {
                Outcome::Entry(directives) => Some((file.path, *directives)),
                _ => None,
            })
            .collect();
        let observed = observe_each(&root, files.iter().map(|(path, _)| path.as_str()));
        files
            .into_iter()
            .zip(observed)
            .map(|((path, directives), result)| {
                let (source, record, observed) =
                    result.map_err(|panic| format!("{path}: the observation panicked: {panic}"))?;
                Ok(Observation {
                    path,
                    directives,
                    source,
                    record,
                    observed,
                })
            })
            .collect()
    });
    match walk {
        Ok(observations) => observations,
        Err(panic) => panic!("the shared corpus walk failed: {panic}"),
    }
}

/// One file's observation by `observe_each`: its bytes, its record and the
/// human-facing half, or the message of the panic that stopped it.
type FileObservation = Result<(Vec<u8>, ObservationRecord, Observed), String>;

/// `observe_record(path, source, None)` for each corpus-relative path, on
/// up to `common::WALKERS` threads, answered in the order asked. The
/// scheduling is the only thing this adds: each file is still read and
/// observed exactly as the tests did one by one, and a panic stays that
/// file's own result.
fn observe_each<'a>(root: &Path, paths: impl Iterator<Item = &'a str>) -> Vec<FileObservation> {
    let paths: Vec<&str> = paths.collect();
    common::each(paths.len(), |i| {
        let full = root.join(paths[i]);
        let source = std::fs::read(&full).expect("readable");
        let (record, observed) = wolf_interp::observe_record(&full, &source, None);
        (source, record, observed)
    })
}

struct Entry {
    path: String,
    directives: Directives,
    verdict: Verdict,
    phase: Phase,
    stdout: String,
    judgement: Judgement,
    /// The record's `warnings` array (`[proto.record.warn]`): `None` when
    /// the analyses did not run (the program never loaded).
    warnings: Option<Vec<wolf_interp::protocol::Warning>>,
}

fn entries() -> Vec<Entry> {
    observations()
        .iter()
        .map(|observation| {
            let record = &observation.record;
            // The directive matcher compares "the program's stdout"
            // (`[conf.directive.check]`) — the observation's, whatever the
            // verdict. A trap pin with `stdout="…"` judges the bytes printed
            // before the fault (`rows/handler_diverge_trap.lu`), which the
            // wire record deliberately omits (`[proto.record.fields]`).
            let stdout = observation.observed.stdout.clone();
            let mut check = observation.directives.check.as_ref().expect("an entry pins a check").clone();
            if cfg!(windows) {
                let want = match observation.path.as_str() {
                    "os/chroot_rows.lu" => Some("missing: true\nmissing_number: true\ndot=unsupported\ndot_number=0\n"),
                    "os/priority_rows.lu" => Some("read=unsupported\nzero=unsupported\n"),
                    "os/signal_action_rows.lu" => Some("zero=invalid\ntwo_bits=invalid\npast_table=invalid\nfar_host_number: true\nterm=unsupported\n"),
                    "os/term_lf_rows.lu" => Some("lf_bit_on_a_file=unsupported\nlf_bit_restore_on_a_file=unsupported\npast_lf_bit=invalid\npast_lf_bit_restore=invalid\n"),
                    _ => None,
                };
                if let Some(want) = want {
                    check = Check::Run { exit: ExitSpec::Code(0), stdout: Some(want.to_owned()) };
                }
            }
            let judgement = ledger::judge(&check, record, &stdout);
            Entry {
                path: observation.path.clone(),
                directives: {
                    let mut directives = observation.directives.clone();
                    directives.check = Some(check);
                    directives
                },
                verdict: record.verdict.clone(),
                phase: record.phase_reached,
                stdout,
                judgement,
                warnings: record.warnings.clone(),
            }
        })
        .collect()
}

/// The files this implementation evaluates end to end, with what they produce.
///
/// **This list is the sprint's run ledger.** Adding to it is progress and
/// belongs in a commit message; losing an entry is a regression. A file leaves
/// this list only when the corpus drops it.
const RUN_LEDGER: &[(&str, &str)] = &[
    // The seed corpus.
    ("hello.lu", "exit(0)"),
    ("overflow.lu", "trap(overflow)"),
    // `wordcount.lu` stood here from `2db56b73` to #93 as `exit(2)`. It leaves
    // at the c9237c1 pin (#101) without the corpus dropping it: its
    // `tally[w] += 1` is E0417 under wolf-lang#324's `[mem.map.absent]` and the
    // file's header still pins the pre-clause verdict — DIV-2026-022,
    // wolf-lang#341. It returns the day the seed program is respelled.
    // `grammar/structlit_paren.lu` (`exit(0)` since `2db56b73`) leaves for the
    // same reason one clause over: its struct `==` is E0301 under wolf-lang#328's
    // `[type.trait.op]` — DIV-2026-023, the same filing.
    // Tier-0 memory litmuses.
    ("memory/defer_order.lu", "exit(0)"),
    ("memory/div_zero.lu", "trap(div-zero)"),
    ("memory/excl_disjoint_ok.lu", "exit(0)"),
    ("memory/excl_overlap.lu", "trap(exclusivity)"),
    ("memory/move_ok.lu", "exit(0)"),
    ("memory/move_use_after.lu", "trap(use-after-move)"),
    ("memory/oob_bounds.lu", "trap(bounds)"),
    ("memory/prov_holy_grail.lu", "exit(0)"),
    ("memory/prov_two_phase.lu", "exit(0)"),
    ("memory/shared_cycle.lu", "exit(0)"),
    // Tier-1/2 litmuses, newly reaching `run` at `ad995d98` (the dynamic region
    // machine). Every one matches its `check:` exactly.
    ("memory/handle_stale.lu", "trap(stale-handle)"),
    ("memory/region_ambient_ok.lu", "exit(0)"),
    ("memory/region_iso_edge_ok.lu", "exit(0)"),
    ("memory/region_multiopen_ok.lu", "exit(0)"),
    ("memory/region_multiopen_swap.lu", "exit(0)"),
    ("memory/shared_ok.lu", "exit(0)"),
    // The `rows/` tier, newly present at pin bd41920. Nothing in the evaluator
    // moved for these: the error rows are values, and `2db56b73`'s machine already
    // ran them — they arrived with the pin, not with the sprint.
    ("rows/coarsen.lu", "exit(0)"),
    ("rows/hof_tail.lu", "exit(0)"),
    ("rows/inferred_private.lu", "exit(0)"),
    // `rows/negative/dup_tags.lu` ran `exit(7)` here from the bd41920 pin
    // through 0.1.60 (conservatism: the corpus pins E0601). #356 refuses a
    // tag a row spells twice, E0601 at the second spelling
    // (`[gram.type.row.dup]`, wolf-lang#1065), as the corpus pins, so it LEFT
    // this ledger: a static refusal, not a lost run.
    // `rows/negative/errdefer_infallible.lu` ran `exit(1)` here from the
    // bd41920 pin through 0.1.45 (conservatism: the corpus pins E0607).
    // #189 (wolf-interp#179's errdefer half) refuses it E0607 at resolve,
    // as the corpus pins, so it LEFT this ledger: a static refusal, not a
    // lost run.
    // `rows/negative/missing_tag.lu` ran `exit(0)` here from 2026-08-09
    // (the bd41920 pin) through 0.1.63 (conservatism: the corpus pins
    // E0602). wolf-interp#400 refuses a `?` whose operand can raise a tag
    // the enclosing function's declared row lacks, E0602 at the `?`, as the
    // corpus pins, so it LEFT this ledger: a static refusal, not a lost run.
    ("rows/propagate/main.lu", "exit(0)"),
    // lupin 0.1.13's witness: three arms over an IMPORTED module's row, in both
    // orders. lupin used to answer the FIRST arm for every tag here,
    // silently and exit 0, because it asked the matching module's own
    // fn headers what counted as a tag. Nothing else in the corpus
    // takes a cross-module handler with named arms — rows/propagate
    // above uses a wildcard binder — which is why it went unseen.
    ("rows/cross_module_arms/main.lu", "exit(0)"),
    // The wolf-lang `ba5dcf8` to `17ba766` wave, reaching `run` as the pin advanced.
    //
    // Two of wolf-lang `ba5dcf8`'s: a `main` with no return type, and equality on two
    // bools. lupin ran both before they were corpus files; they are
    // here because wolfgang can now compile them too.
    ("entry_no_return.lu", "exit(0)"),
    ("typecheck/bool_cmp.lu", "exit(0)"),
    ("strings/split_clause.lu", "exit(0)"),
    ("kernels/hot_sum_reduce.lu", "exit(0)"),
    // `memory/byte_view_escape.lu` (wolf-lang `17cadba`'s escape witness, turned by wolf-lang `5d0d3ac`
    // and again by wolf-lang#401) stood here as `exit(0)` through 0.1.63: the
    // corpus pins E1002, because `keep` returns its `read` parameter.
    // wolf-interp#402 refuses that at resolve, as the corpus pins, so it
    // LEFT this ledger: a static refusal, not a lost run.
    // The grammar annex's accepted readings, now executed rather than parsed.
    ("grammar/bang_errunion.lu", "exit(0)"),
    ("grammar/bang_not.lu", "exit(0)"),
    ("grammar/brackets_generic_call.lu", "exit(0)"),
    ("grammar/brackets_index.lu", "exit(0)"),
    ("grammar/else_chain.lu", "exit(0)"),
    ("grammar/else_default.lu", "exit(0)"),
    ("grammar/intdot_range.lu", "exit(0)"),
    ("grammar/interp_fmtcolon.lu", "exit(0)"),
    ("grammar/interp_nested.lu", "exit(0)"),
    ("grammar/newline_trailing.lu", "exit(0)"),
    // lupin 0.1.20 (#179): the struct ARM runs. wolf-lang#194 retired the counterparty's c06
    // product-match refusal and this machine's symmetric deferral died in the
    // same motion — the arm is a conjunction of field tests.
    ("grammar/struct_pattern_match_arm.lu", "exit(0)"),
    // the module graph. `cycle` and `unused` left this ledger at `859df403`: the
    // resolve rung enforces the module laws now (E0303/E0305, closing
    // DIV-2026-002 and DIV-2026-005), so both fail at `resolve` exactly as
    // the corpus pins instead of running.
    ("resolve/forward/main.lu", "exit(0)"),
    ("resolve/pkgvis/main.lu", "exit(0)"),
    ("resolve/two_mod/main.lu", "exit(0)"),
    // Programs the type checker rejects and this machine runs anyway.
    ("typecheck/ambiguous.lu", "exit(0)"),
    ("typecheck/if_branch.lu", "exit(0)"),
    // Runs since pin 67c977f put the grammar's required commas into the file
    // (the upstream DIV-2026-001 repair).
    ("typecheck/match_exhaustive.lu", "exit(0)"),
    // -- `859df403`: the sim scheduler (spec/03) ----------------------------------
    // The conc litmus tier runs. `freeze_publish` and `when_multi` produced
    // exit(1) against the corpus's exit=0 through pin `67c977f`; pin `79ceec6`
    // paid both debts (DIV-2026-008: the file reports through a channel now;
    // DIV-2026-009: the expected total is 223) and both run exit(0).
    // `chan_unsendable` and `store_buffer` ran clean through 0.1.5 where the
    // compiler rejects statically (E1102/E1101 conservatism); since 0.1.6
    // (the 13b811f re-pin, issue #19) this machine rejects them at its
    // resolve rung with the counterparty's codes and spans, so they left
    // this ledger for the fail column — the conservatism rows became
    // agreements.
    ("conc/cancel_sibling.lu", "exit(0)"),
    ("conc/freeze_publish.lu", "exit(0)"),
    ("conc/message_passing.lu", "exit(0)"),
    ("conc/select_seeded.lu", "exit(0)"),
    ("conc/when_multi.lu", "exit(0)"),
    // `channel` exists now, so the E1005 dynamic-counterpart case finally
    // RUNS: the open region cannot be transferred, trap(region-fault) citing
    // the clause — [conf.trap.map]'s E1005 → region-fault row, exercised.
    ("memory/region_move_while_open.lu", "trap(region-fault)"),
    // A local borrow sent into a channel: E1003 is the *static* borrow
    // checker's; under MVS the borrow is a value and the send copies it, so
    // the program runs clean — the standing conservatism class.
    ("memory/borrow_escape.lu", "exit(0)"),
    // Trait-tier programs whose `main` is Tier-0.
    ("traits/coherence_orphan/main.lu", "exit(0)"),
    ("traits/coherence_overlap.lu", "exit(0)"),
    ("traits/coherence_uncovered.lu", "exit(0)"),
    ("traits/dyn_assoc_escape.lu", "exit(0)"),
    ("traits/dyn_generic_method.lu", "exit(0)"),
    ("traits/dyn_ok.lu", "exit(0)"),
    ("traits/dyn_self_position.lu", "exit(0)"),
    // -- `b8e33ab5` -------------------------------------------------------------
    // The unsafe litmuses. `unsafe_noalias.lu` runs *defined*: the assertion is
    // true, so `[mem.unsafe.raw.2]` is discharged and O5's `noalias` treatment
    // is licensed. `unsafe_ub_uaf.lu` is the oracle's first verdict — §7/P1
    // through a freed C allocation, satisfying the file's `run(exit=trap(ub))`
    // per `[conf.trap.map]`'s `ub` kind (see `ledger::ub_is_the_oracle_verdict`).
    ("memory/unsafe_noalias.lu", "exit(0)"),
    ("memory/unsafe_ub_uaf.lu", "ub(mem.ub)"),
    // Both cast a region to a pointer (wolf-interp#487). The first reads
    // through it after the region has ended, row P4.
    ("memory/region_copyout_raw_ub.lu", "ub(mem.ub)"),
    ("memory/unsafe_door_borrow.lu", "exit(0)"),
    // The six fault-class programs this repo authored at `ad995d98` and upstreamed;
    // they arrived in `corpus/faults/` with pin `ecea37c` and the machine
    // already reproduced every one (`tests/faults/README.md`).
    ("faults/assert_fails.lu", "trap(assert)"),
    ("faults/bounds_slice.lu", "trap(bounds)"),
    ("faults/div_zero_rem.lu", "trap(div-zero)"),
    ("faults/exclusivity_nested_path.lu", "trap(exclusivity)"),
    ("faults/overflow_add.lu", "trap(overflow)"),
    ("faults/use_after_move_field.lu", "trap(use-after-move)"),
    // Const-generic normalization: `Buf[N + 1]` needs `type_arg ::= expr` to
    // read as an expression, which `4d9ed236`'s parser only did for a *leading*
    // literal. Both files now parse, resolve and run.
    ("comptime/norm_linear.lu", "exit(0)"),
    ("comptime/norm_witness.lu", "exit(0)"),
    // -- `069d5e0f` (pin 8b04edf) -------------------------------------------------
    // `regions.lu` RUNS AT LAST: the tail now reads `config.limit` under
    // `[mem.region.freeze.1]`'s "frozen data readable forever" instead of the
    // unspecified `frozen.get(config).is_valid()` — the `ad995d98` §5.5 finding,
    // closed by the pin rather than by this machine guessing.
    ("regions.lu", "exit(0)"),
    // the compiler's typecheck tier: the Tier-0 bodies run; the static rejections the
    // files pin (E0401/E0801/E0808…) are the compiler's half and ledger as
    // conservatism.
    // `rows/negative/open_into_closed.lu` ran `exit(1)` here from 2026-08-09
    // (the bd41920 pin's `rows/` tier) through 0.1.63 (conservatism: the
    // corpus pins E0602). wolf-interp#400 judges `?`'s width at resolve, and
    // an open row into a closed one is E0602 at the `?`, as the corpus pins,
    // so it LEFT this ledger: a static refusal, not a lost run.
    ("rows/open_row_growth.lu", "exit(0)"),
    ("typecheck/cast_set.lu", "exit(0)"),
    ("typecheck/coerce_no_widening.lu", "exit(0)"),
    // exit(1) since 0.1.2: `Signal.Slow` dispatches to the `Slow` arm now
    // that bare identifiers resolve as variant patterns (issue #5) — the old
    // exit(0) was the first-arm-always bug's coincidence. The pinned
    // fail(E0801) stays the compiler's half (conservatism).
    ("typecheck/match_missing.lu", "exit(1)"),
    ("typecheck/match_unreachable.lu", "exit(0)"),
    ("typecheck/pattern_shape.lu", "exit(0)"),
    // -- `7a0de96a` (pin 79ceec6) --------------------------------------------------
    // The three region-inference demonstrations run with zero annotations —
    // the machine's dynamic region semantics needed nothing new. The E1004/
    // E1010 litmuses pin *static* rejections (`fail(E1004)`/`fail(E1010)`);
    // their Tier-0 bodies ran to exit(0) here from `7a0de96a` through `286da1c2` — the
    // conservatism the approximation contract ledgered, a use-after-free-
    // region executing to a clean exit. Since `859a23b9` (#25) containers and
    // structs carry their allocation-site region and any access through a
    // freed home faults `[mem.region.intra.2]`: both files trap now, the
    // dynamic counterpart of the codes they pin. `region_conflict_params`'s
    // own header said so all along ("Dynamically the call below ties
    // tmp-region data into a caller-region container: a region-fault once
    // tmp is freed"), and `region_escape_local`'s reads "Dynamically this
    // is a region-fault after the free."
    // (`mode_missing_mut.lu` ran `exit(1)` here from `7a0de96a` through 0.1.3 —
    // the X1 disagreement executing to a silently wrong answer. Since 0.1.4
    // it stops at `resolve` with E1007 (issue #15) and leaves this ledger,
    // exactly as the E0410 fail-files did.)
    //
    // #276 (wolf-interp#271): both leave the dynamic-counterpart class for
    // conservatism. Their `Item` and `Node` are scalar-only stand-ins, and
    // wolf-lang#824's `[mem.region.scalar]` (wolf-lang PR #824, `50e8d0f8`) makes
    // such a value name no region: it crosses the free and the parameter
    // boundary as an `int` does, so the run is clean. wolf-lang#824 rewrote both rows
    // over a `List` (still `trap(region-fault)` here, `tests/
    // region_scalar_is79.rs`); this pin (294d626) predates the rewrite, and
    // its `fail(E1004)`/`fail(E1010)` headers are the compilers' answers at
    // 0.2.34, which refuse the scalar shapes statically.
    ("memory/region_conflict_params.lu", "trap(region-fault)"),
    ("memory/region_escape_local.lu", "trap(region-fault)"),
    ("memory/region_infer_list_builder.lu", "exit(0)"),
    ("memory/region_infer_request_handler.lu", "exit(0)"),
    ("memory/region_infer_tree_transform.lu", "exit(0)"),
    // -- `7730fc52` (pin 843174f) --------------------------------------------------
    // The S-batch made `procs.lu` and `conc/proc_kill_defers.lu`
    // self-contained (S-5 resolved): the supervision showcase finally RUNS,
    // and kill-skips-defers prints exactly `released`. The region-checker
    // tier's pass files run; the fail litmuses' dynamic counterparts land on
    // `[conf.trap.map]`'s region-fault row (E1005/E1011).
    // `region_freeze_write`'s write used to land on a value-semantics copy
    // (the standing conservatism class, wolf-interp#2); struct values now
    // carry their allocation-site region, so the write through the frozen
    // value traps `[mem.region.freeze.1]` like every other frozen path.
    ("procs.lu", "exit(0)"),
    ("conc/proc_kill_defers.lu", "exit(0)"),
    ("memory/region_freeze_ok.lu", "exit(0)"),
    ("memory/region_freeze_open.lu", "trap(region-fault)"),
    // #276 (wolf-interp#271): `region_freeze_write`'s `Config` is
    // scalar-only, so under wolf-lang#824's `[mem.region.scalar]` the frozen value is
    // `cfg`'s own words and the write lands nowhere frozen: `exit(7)`, the
    // program's tail. wolf-lang#824 rewrote the row over a `List`
    // (`trap(region-fault)` here); this pin predates it.
    ("memory/region_freeze_write.lu", "trap(region-fault)"),
    ("memory/region_multiopen_values_ok.lu", "exit(0)"),
    ("memory/region_open_ancestor.lu", "trap(region-fault)"),
    ("memory/region_transfer_open.lu", "trap(region-fault)"),
    // -- 0.1.2 (pin a0c4564) -------------------------------------------------
    // The pin's new unsafe/checked litmuses ran clean here through 0.1.4
    // (`unsafe_raw_outside` and `unsafe_sig` pin static rejections
    // E1301/E1302, which this machine did not perform — their Tier-0
    // bodies ran as ledgered conservatism). At 0.1.5 issue #18 closed the
    // ring: both files now stop at resolve with the counterparty's codes
    // and spans, and leave this ledger (DIV-2026-012 carries the
    // rung-placement residue). `let_shadow_var_ok` is E0410's ok-twin: it
    // runs `exit(0)` now that same-scope `let` shadowing reads the *latest*
    // binding (the `rposition` repair) — its fail-twins `let_reassign` and
    // `let_compound_assign` stop at `resolve` with E0410 and so never enter
    // this ledger.
    ("memory/checked_unsigned.lu", "exit(0)"),
    ("memory/unsafe_creation_not_use.lu", "exit(0)"),
    ("memory/unsafe_trusted.lu", "exit(0)"),
    ("typecheck/let_shadow_var_ok.lu", "exit(0)"),
    // -- 0.1.3 (pin d147a54) -------------------------------------------------
    // The realignment's run-rung gains, two families:
    //
    // The pin's own new witnesses run to their pinned exit —
    // `rows/qmark_defer.lu` (postfix rows, `?` across defer chains, lowercase
    // declared tags dispatching in `match`) and `faults/assert_msg_holds.lu`
    // (the two-arg assert whose holding message stays cold).
    //
    // Impl-block methods dispatch now (`[mem.iter.for]` needed `next`; the
    // rest came with it): the method-shaped files that were `unsupported`
    // reach `run`. `method_inherent` prints both resolution orders
    // (inherent wins; `Speak.speak(d)` reaches the shadowed trait method);
    // `receiver_modes`, `exclusivity`, `view_set_norm`, `assoc_rewrite`
    // (`exit(7)` is its own pinned arithmetic) and `show_bound` run clean.
    // `method_ambiguous`, `method_scope/main` and `view_set_violation` run
    // where the compiler statically rejects — the standing conservatism
    // class, not divergences.
    // (`receiver_bare_mut` ran `exit(42)` here from 0.1.3 through 0.1.13 —
    // the X1 receiver-mode disagreement executing to a silently wrong
    // answer, the gap a wolf-book harvest exposed. Since `d5a02cff` (#37) a
    // `mut`-receiver method demands the call-site `(mut …)` marker at call
    // evaluation and the bare spelling traps `exclusivity` — E0804's
    // dynamic meaning, a counterpart row now, not conservatism.)
    ("faults/assert_msg_holds.lu", "exit(0)"),
    ("memory/exclusivity.lu", "exit(0)"),
    ("memory/view_set_norm.lu", "exit(0)"),
    ("memory/view_set_violation.lu", "exit(0)"),
    ("rows/qmark_defer.lu", "exit(0)"),
    ("traits/assoc_rewrite.lu", "exit(7)"),
    ("traits/show_bound.lu", "exit(0)"),
    ("typecheck/method_ambiguous.lu", "exit(0)"),
    ("typecheck/method_inherent.lu", "exit(0)"),
    ("typecheck/method_scope/main.lu", "exit(0)"),
    ("typecheck/receiver_bare_mut.lu", "trap(exclusivity)"),
    ("typecheck/receiver_modes.lu", "exit(0)"),
    // -- 0.1.4 (pin ad6cef7) -------------------------------------------------
    // The wolf-lang `6bfff9a`+wolf-lang `8a5747d` witnesses run to their pinned outcomes on this machine's
    // rungs too: the native C-set litmus (`c.calloc(8, 8)` is 64 bytes —
    // issue #13's fix; the modelled heap now agrees with real glibc), the
    // erring-`!int` main (`error: Boom` + exit 1, bit-for-bit with the
    // native rung), the IEEE comparison witness (`nan != nan` is TRUE —
    // wolf-lang#22 was the compiler's half; this machine's f64 model was
    // already IEEE), and the same-name two-module program (wolf-lang#26 —
    // `lista.len` and `stra.len` stay distinct functions here as they do
    // as mangled WIR names).
    ("memory/unsafe_c_alloc_native.lu", "exit(0)"),
    ("resolve/same_name/main.lu", "exit(0)"),
    ("rows/eu_main_err_exit.lu", "exit(1)"),
    ("typecheck/float_nan_cmp.lu", "exit(0)"),
    // -- 0.1.5 (pin f0da6e6) -------------------------------------------------
    // The five-lane fan-out pin's witnesses, on this machine's rungs:
    //
    // The strings tier runs — the wolf-lang `01ab40c` builtin surface with `[mem.str.get]`
    // and `^n` end-relative offsets (`builtin_methods`), the §7.4 format
    // specs rendering byte-exact with the corpus pins (`format_spec_width`,
    // `format_spec_full`, `float_format` — shortest-round-trip floats,
    // zero-pad after the sign, sign-magnitude bases), the value-position
    // interpolation the native lane still refuses (`interp_value_position`),
    // and the byte-offset first defined fault (`slice_oob_trap` traps `bounds`).
    //
    // The lints tier runs its programs: `#[allow(…)]` attributes parse and
    // the bodies execute. This machine runs no warning analyses, so its
    // records carry no `warnings` array — `[proto.record.warn]`'s
    // honest-absent, never a divergence — and the `warns:` directives are
    // accepted, enforced only for analyses an implementation has.
    //
    // `io/eprint.lu` runs: `eprint`/`eprint_raw` render through the same
    // fmt machinery onto stderr, and stdout stays clean — which is the pin.
    // (The fs tier stayed out by design until #109 built it; the five
    // `corpus/fs/` files are at the end of this ledger now.)
    ("io/eprint.lu", "exit(0)"),
    ("lints/allow_item.lu", "exit(0)"),
    ("lints/allow_nothing.lu", "exit(0)"),
    ("lints/allow_unknown_code.lu", "exit(0)"),
    ("lints/safety_comment_missing.lu", "exit(0)"),
    ("strings/builtin_methods.lu", "exit(0)"),
    ("strings/float_format.lu", "exit(0)"),
    ("strings/format_spec_full.lu", "exit(0)"),
    ("strings/format_spec_width.lu", "exit(0)"),
    ("strings/interp_value_position.lu", "exit(0)"),
    ("strings/slice_oob_trap.lu", "trap(bounds)"),
    // -- 0.1.6 (pin 13b811f) -------------------------------------------------
    // The wave-four pin's witnesses, on this machine's rungs:
    //
    // The wolf-lang `955bb58` lint fixtures run their programs — every one is advisory, the
    // program legal — and this machine now populates the `warnings` array
    // over them (the eleven shared-analysis lints plus W0302/W0303; the
    // compiler-only four stay honest-absent, so `binder_capitalized`,
    // `discarded_result`, `float_zero_minus` and `region_never_allocates`
    // run warning-clean *here* while their `warns:` ledgers name codes this
    // machine does not observe).
    //
    // The wolf-lang `b918bad` proc pair runs: cancellation defers fire under kill teardown,
    // and a linked exit delivers through the mailbox channel.
    //
    // Two of the three P-project witnesses run natively (`rpn`, `wordtree`);
    // `count` needed the fs tier this machine declined by design, and runs
    // since #109 — its row is at the end of this ledger.
    ("conc/proc_cancel_defers.lu", "exit(0)"),
    ("conc/proc_link.lu", "exit(0)"),
    ("lints/assume_reassigned.lu", "exit(0)"),
    ("lints/binder_capitalized.lu", "exit(0)"),
    ("lints/discarded_result.lu", "exit(0)"),
    ("lints/else_comparison.lu", "exit(0)"),
    ("lints/float_zero_minus.lu", "exit(0)"),
    ("lints/mut_in_interp.lu", "exit(0)"),
    ("lints/narrowing_literal.lu", "exit(0)"),
    ("lints/prefix_statement.lu", "exit(0)"),
    ("lints/raw_interp_braces.lu", "exit(0)"),
    ("lints/region_never_allocates.lu", "exit(0)"),
    ("lints/shadow_prelude.lu", "exit(0)"),
    ("lints/tag_name_collision.lu", "exit(0)"),
    ("projects/rpn.lu", "exit(0)"),
    ("projects/wordtree.lu", "exit(0)"),
    // -- 0.1.7 (pin e94b879) -------------------------------------------------
    // The wave-six pin's witnesses, on this machine's rungs:
    //
    // The five X3 value-path overflow litmuses trap — issue #21's fix:
    // container-element literals adopt the element's checking context
    // (`List[i32]`'s annotation travels on the value; a pushed literal with
    // no context adopts `int`, 64-bit, like every other literal), so
    // element loads, compound element writes, call results and field loads
    // all feed checked arithmetic at the sema width.
    //
    // The wolf-lang `e94b879` idiom-lint fixtures run their programs (all advisory); the
    // eleven idiom analyses are compiler-side, honest-absent here (see
    // `lint::HONEST_ABSENT`), so the files run warning-clean on this
    // machine while their `warns:` ledgers name compiler observations.
    //
    // The wolf-lang `feb29b8` match tier: str-literal matches dispatch by equality
    // (`match_str_dispatch`), a duplicated literal arm is advisory
    // (`match_str_arm_unreachable`), and `match_str_nonexhaustive` runs
    // here as conservatism (E0801 exhaustiveness is the compiler's);
    // `handler_match_tags` pins the #48 tag-before-binding rule this
    // machine's handler matches already implement.
    ("faults/overflow_call_result.lu", "trap(overflow)"),
    ("faults/overflow_elem_read.lu", "trap(overflow)"),
    ("faults/overflow_elem_write.lu", "trap(overflow)"),
    ("faults/overflow_field_read.lu", "trap(overflow)"),
    ("faults/overflow_interp_operand.lu", "trap(overflow)"),
    ("lints/as_view_consuming.lu", "exit(0)"),
    ("lints/get_prefix.lu", "exit(0)"),
    ("lints/get_without_row.lu", "exit(0)"),
    ("lints/match_str_arm_unreachable.lu", "exit(0)"),
    ("lints/mut_param_unwritten.lu", "exit(0)"),
    ("lints/one_item_module/main.lu", "exit(0)"),
    ("lints/pkg_item_unused/main.lu", "exit(0)"),
    ("lints/predicate_shape.lu", "exit(0)"),
    ("lints/pub_undocumented.lu", "exit(0)"),
    ("lints/tag_case_payload.lu", "exit(0)"),
    ("lints/take_returned.lu", "exit(0)"),
    ("memory/list_elem_assign.lu", "exit(0)"),
    // The wolf-lang `73ea338` env/time tier runs (0.1.7): overlay env (never the host's),
    // empty argv (the stdin posture mirrored), cwd as process state, X12
    // monotonic time, and `os_exit`'s defer-skipping termination. The
    // process trio and the json kernels decline honestly (exec surface /
    // the counterparty's reference parser) and stay out of scope.
    ("os/args_cwd.lu", "exit(0)"),
    // #285: [os.random], real OS entropy, including under --seed.
    ("os/random_differs.lu", "exit(0)"),
    ("os/random_edges.lu", "exit(0)"),
    ("os/random_negative_trap.lu", "trap(assert)"),
    ("os/env_roundtrip.lu", "exit(0)"),
    ("os/exit_code.lu", "exit(7)"),
    ("time/monotonic.lu", "exit(0)"),
    ("rows/handler_match_tags.lu", "exit(0)"),
    ("strings/match_str_dispatch.lu", "exit(0)"),
    ("typecheck/match_str_nonexhaustive.lu", "exit(0)"),
    // The wave-seven pin, `3d5cee6` (0.1.8, wolf-lang `3d5cee6`): the empty needle is
    // DEFINED (`[mem.str.empty]` — count 0, split one whole piece, replace
    // identity; two former declines run now), a negative repeat traps
    // `assert` per `[mem.str.repeat]`, and `else |Tag(p)|` binds the
    // payload on a total single-tag row (the run half of the E0809 pair —
    // its negative twin fails at resolve and never reaches this ledger).
    ("faults/repeat_negative.lu", "trap(assert)"),
    ("rows/else_tag_payload.lu", "exit(0)"),
    ("strings/empty_needle.lu", "exit(0)"),
    // The wolf-lang `26fa98e` mode-teeth fail-files (same pin): each pins a static code
    // whose dynamic meaning is exclusivity, and this machine traps it —
    // the write barrier (E1014), the caller-side overlap rule (E1002),
    // and the iteration claim (E1013). Dynamic counterparts, all three.
    ("memory/list_mutate_while_iter.lu", "trap(exclusivity)"),
    // #161: the two-phase ruling (`[mem.tier0.excl.4]`, wolf-lang#485) makes the `Copy` read of
    // `p.x` beside `mut p` two-phase — it runs, `p.x - 2` is 0. The pinned
    // header still says `fail(E1002)` until the re-pin carries wolf-lang#485's
    // re-spelled row; the census counts it static-conservatism meanwhile.
    // The cdde128a pin (r26) carries it: `check:` is `run(exit=0)`, a match.
    ("memory/mut_read_overlap.lu", "exit(0)"),
    // (#189 ledgered `memory/unsafe_sig.lu` here as `exit(0)`: wolf-lang#549's
    // `[mem.unsafe.sig]`, wolf-interp#181, admits `*T` in a module-private
    // fn's signature and the vendored 0.2.21 row's `peek` was private. The
    // 8e36bc1a pin (r28) carries wolf-lang be13b445's `pub fn peek`, so the
    // row stops at resolve with E1302 as pinned and leaves this ledger.)
    ("memory/read_param_write.lu", "trap(exclusivity)"),
    // The c09-wave pin, `0b4e79c` (0.1.9, wolf-lang `8f49989`): the corpus grows one —
    // the `--schedules=N` dogfood witness. Both select arms are conforming
    // ([conc.det.events]); either seed's choice exits 0 on this machine
    // exactly as it does natively now that wolfgang runs conc too.
    ("test/conc_schedules_test.lu", "exit(0)"),
    // The mid-end/whole-program pin, `613c3dc` (0.1.10): four
    // new files, and all four reach `run` here at first sight — no new
    // semantics were needed, which is the point. `select_two_timeouts.lu`
    // is wolfgang's #64 regression litmus (GVN hash-consing a second
    // select's timeout sentinel onto the first's non-dominating
    // definition); this machine has no GVN, so it is a plain oracle for
    // the answer the optimizer must not change. The three `kernels/` files
    // are wolf-lang `c055bf8`'s checked-arith and region-promotion shapes: every one of
    // them is an optimization *target* upstream and an ordinary program
    // here, which is exactly the differential's leverage over the
    // mid-end.
    ("conc/select_two_timeouts.lu", "exit(0)"),
    ("kernels/churn_b3.lu", "exit(0)"),
    ("kernels/hot_counter.lu", "exit(0)"),
    ("kernels/hot_scale_versioned.lu", "exit(0)"),
    // The semantics pin, `f8dca42` (0.1.11, wolf-lang `810973c` to `7935cbd` + wolf-lang `de9ad24`). The largest
    // semantic movement the compiler has had in one wave, and ten of the
    // thirteen new files reach `run` here at FIRST SIGHT — no new
    // semantics were written on this side for any of them. That is the
    // pass's headline, so be precise about what each one confirms:
    //
    // wolf-lang `fa1ede7` (containers allocate in the AMBIENT region, dynamically scoped
    // per the caller-region rule): `region_container_reclaim.lu` builds a `List` in a callee
    // that lands in its CALLER's region, grows it past the first chunk,
    // and frees it wholesale sixteen times. This machine models regions
    // dynamically and has always placed a callee's allocation in the
    // ambient region, so the compiler's move — from "containers opt out
    // of the region story" to "the ambient region at the allocation site"
    // — is a move TOWARD this machine's reading, and the answer (2096128
    // per round) is unchanged. `region_container_freeze_ok.lu` is the
    // `freeze`-outlives half ([mem.region.freeze.1]).
    // `region_escape_container.lu` ran to `exit(0)` here through `286da1c2` and
    // is E1010 upstream: the escape is a COMPILE-TIME region judgement
    // this machine does not make, and the container had no home to
    // consult at run time. Since `859a23b9` (#25) a `List` carries its
    // allocation-site region and any access through a freed home faults,
    // so the file traps `[mem.region.intra.2]` — the dynamic counterpart
    // of the code it pins, no longer mere conservatism.
    //
    // The byte view (`s.bytes()` is a view over the receiver's own storage):
    // `byte_view.lu` pins bytes UNSIGNED (`é` is 195, 169 — never
    // negative) and the view's length as the byte length;
    // `slice_boundary_sweep.lu` sweeps all 49 endpoint pairs of `é€` and
    // counts exactly 6 defined and 15 in-range misses, which is the
    // `lo <=u hi <=u len` domain plus a boundary probe per endpoint. Both
    // agree here without a line of new code — the strongest evidence in
    // the wave that the two slice domains are the same domain.
    //
    // wolf-lang `810973c` (the correctness cluster): `chan_drain_after_inclusive_loop.lu`,
    // `select_single_arm_loop.lu`, `mut_param_aggregate_store.lu` and
    // `match_narrow_scrutinee.lu` are all WIR/backend defects upstream —
    // a cascading Braun trivial-φ, a printing-order block walk, a
    // whole-aggregate store, an arm constant at the wrong width. This
    // machine is a tree-walker with none of those mechanisms, so it is a
    // clean oracle for every one of them, and it answers what the headers
    // pin.
    //
    // wolf-lang `de9ad24`: `shebang.lu` is the one file in the wave that DID need a
    // reading here — `[gram.lex.shebang]`, the wave's only spec delta.
    ("conc/chan_drain_after_inclusive_loop.lu", "exit(0)"),
    // The c9da6d9 pin (`34e8c512`): the compiler's c19-close/c21/c22/s98 wave.
    // All nine new files reach run here; eight match their pins outright,
    // and the ninth (dyn_temp_refused) runs where the corpus pins E0810 —
    // static conservatism by design (the unsize place rule is a sema judgement
    // this machine does not make; the ledger row is wolf-interp#31's
    // disposition).
    ("conc/proc_spawn_loop.lu", "exit(0)"),
    ("conc/spawn_fanout_loop.lu", "exit(0)"),
    ("generics/box_method.lu", "exit(0)"),
    ("generics/first_of_list.lu", "exit(0)"),
    ("generics/hundred_shapes.lu", "exit(0)"),
    ("generics/pair_of.lu", "exit(0)"),
    ("generics/two_instances.lu", "exit(0)"),
    ("generics/two_level_raise.lu", "exit(0)"),
    // `34e8c512`'s own two movers (#32): the dispatch floor under an impl is
    // the trait's default, and an adapter cast moves the nominal
    // identity. Both print what the checker's lanes print.
    ("traits/adapter_distinct/main.lu", "exit(0)"),
    ("typecheck/trait_default.lu", "exit(0)"),
    ("conc/select_single_arm_loop.lu", "exit(0)"),
    ("grammar/shebang.lu", "exit(0)"),
    ("memory/mut_param_aggregate_store.lu", "exit(0)"),
    ("memory/region_container_freeze_ok.lu", "exit(0)"),
    ("memory/region_container_reclaim.lu", "exit(0)"),
    ("memory/region_escape_container.lu", "trap(region-fault)"),
    ("strings/byte_view.lu", "exit(0)"),
    ("strings/slice_boundary_sweep.lu", "exit(0)"),
    ("typecheck/match_narrow_scrutinee.lu", "exit(0)"),
    // The 0.1.12 pin, `4e316ad` (wolf-lang `5b73bd8` + wolf-lang `430f5a4` + wolf-lang `e794ea7`). Three files, one per
    // sprint, and two of them reach `run` here at first sight.
    //
    // wolf-lang `430f5a4` (`region.foreign` roots are role-scoped, not region-scoped):
    // `foreign_root_aliasing.lu` is a REAL MISCOMPILE's witness — the
    // release tier was answering `x=5 y=5` for a program whose answer is
    // `x=5 y=7`. This machine prints `x=5 y=7` and always did, on the one
    // engine it has; there was never a bug here to fix, because the
    // aliasing question the optimizer got wrong is one an interpreter
    // never has to ask. It is the cleanest possible demonstration of what
    // the oracle is FOR, and it now agrees on all three counterparty
    // tiers including `--release`.
    //
    // wolf-lang `e794ea7` (the str-construction border): `equality_lanes.lu` pins that
    // `==` on `str` is the same answer however it is lowered, and ran
    // clean here at first sight. `from_utf8_border.lu` is the one file in
    // this wave that needed a reading — `str_from_utf8` is a new prelude
    // builtin with a `{utf8}` row and NO spec clause, so the implementation
    // here is written against the prelude signature, the counterparty's
    // doc comments and this witness (see `builtin::call`). Both machines
    // agree on all 38 ugly inputs probed beyond the witness: lone
    // continuations, truncations, overlongs, surrogates, past-U+10FFFF,
    // never-bytes, non-byte elements (256, -1), interior NUL and the
    // empty list.
    ("memory/foreign_root_aliasing.lu", "exit(0)"),
    ("strings/equality_lanes.lu", "exit(0)"),
    ("strings/from_utf8_border.lu", "exit(0)"),
    // -- `d5a02cff` (pin b522b8a) --------------------------------------------------
    // The c25/s105/front-end wave: the compiler's closure build, the
    // region-value tier, and explicit generic application. Sixteen new
    // files reach `run`; the two that are NOT plain matches are this
    // sprint's own divergence work, and both land as counterparts:
    //
    // `memory/region_value_return.lu` is wolf-interp#35's witness — a
    // returned region now TRANSFERS (a return is a move, a region is
    // affine) instead of being freed at callee scope end, so the file runs
    // to the compiled lanes' exit(0). Its siblings (`region_value_pass`,
    // `region_value_container`, `region_value_elem`) ran at first sight:
    // parameters are not swept, and the container/element shapes only
    // needed the ordinary scope-end free.
    //
    // `memory/closure_borrow_write.lu` is #36's witness — the stale-read
    // program that could tell copy-captures from the compiler's loans
    // apart. It STOPS running to its stale exit(255): the machine now
    // traps `exclusivity` at the closure's post-write use (E1002's dynamic
    // complement). The six legal closure files beside it
    // (`closure_capture_mut`, `closure_capture_write`,
    // `closure_escape_refused`, `closure_kill_list`,
    // `closure_region_capture`, `closure_value_paths`) all run exit(0) —
    // the loan machinery faults nothing the compiler accepts.
    //
    // `generics/explicit_apply_arity.lu` pinned fail(E0812) against this
    // machine's exit(0) from `d5a02cff` to `67f58acf` — the standing conservatism class
    // (wolf-interp#34's first shape, ledgered rather than hidden). `67f58acf`
    // closed it: explicit-application arity is one count against another,
    // both in the syntax, so the resolve rung owns it now
    // (`lint::Walk::explicit_apply`) and the file fails E0812 here exactly
    // as the corpus pins — it LEFT this ledger deliberately, a static
    // refusal, not a lost run. `explicit_apply.lu`, the two wolf-lang `fc7fdec` kernels
    // and the fn-value import all match at first sight.
    ("generics/explicit_apply.lu", "exit(0)"),
    ("kernels/guarded_stencil.lu", "exit(12)"),
    ("kernels/walk_twice.lu", "exit(0)"),
    ("memory/closure_borrow_write.lu", "trap(exclusivity)"),
    ("memory/closure_capture_mut.lu", "exit(0)"),
    ("memory/closure_capture_write.lu", "exit(0)"),
    ("memory/closure_escape_refused.lu", "exit(0)"),
    ("memory/closure_kill_list.lu", "exit(0)"),
    ("memory/closure_region_capture.lu", "exit(0)"),
    ("memory/closure_value_paths.lu", "exit(0)"),
    ("memory/region_value_container.lu", "exit(0)"),
    ("memory/region_value_elem.lu", "exit(0)"),
    ("memory/region_value_pass.lu", "exit(0)"),
    ("memory/region_value_return.lu", "exit(0)"),
    ("typecheck/fn_value_import/main.lu", "exit(0)"),
    // `d5a02cff`'s #34 probe takes the known survivor: `impl Text for int`
    // dispatches through the trait-qualified call now — a prim receiver
    // falls back to its TYPE-name lookup (`int` registers exactly as a
    // nominal, #119), so `prim_impl.lu` prints `n` and matches.
    // `prim_impl_orphan/main.lu` rides the same road where the compiler
    // refuses E0504: coherence is a static judgement this machine does not
    // make, so it runs exit(0) — the `coherence_orphan/main.lu` class,
    // ledgered conservatism, not a divergence.
    ("traits/prim_impl.lu", "exit(0)"),
    ("traits/prim_impl_orphan/main.lu", "exit(0)"),
    // -- `e2dbd40d` (pin 1b149ba) --------------------------------------------------
    // The wolf-lang `7187c6d` front-end wave. Six of the pin's twelve new files reach `run`
    // at first sight — no new semantics were written on this side for any of
    // them:
    //
    // `strings/raw_fences.lu` — the `#`-fenced raw forms (#76). lupin's
    // decoder stripped the whole opening delimiter first (the v0.1.10
    // differential caught the one-sided residue), so each fence width
    // answers its pinned bytes here already; the pin is wolfgang's decoders
    // catching up. `lints/raw_interp_braces.lu` advanced from `phase: wir`
    // to `run` in the same repair and its entry above is unchanged.
    //
    // `rows/nested_row_param.lu` / `rows/nested_row_return.lu` — #34's
    // nested rows now PARSE upstream (right-recursive row tail) and sema
    // refuses their meaning by name; both files pin `phase: resolve` with
    // the run expectation being lupin's own long-standing answer, so this
    // machine's exit(0) is the reading the pin advances toward.
    //
    // `rows/handler_diverge_call.lu` / `handler_diverge_trap.lu` — #35
    // narrowed: `assert(false)` in fallback position types as bottom
    // upstream; this machine never made that typing judgement, so the hit
    // path ran and the miss path trapped `assert` from the start. The trap
    // twin is the corpus's first `stdout=` pin on a TRAP verdict, which is
    // why the directive matcher now judges the observation's stdout
    // (`[conf.directive.check]`) rather than the record's exit-only inline.
    //
    // `typecheck/main_unit_row.lu` — E0414's legal fourth spelling
    // (`fn main() -> !()`); ran at first sight. Its refusing twin
    // `main_returns_str.lu` pins fail(E0414), a declaration judgement this
    // machine states as an honest unsupported (out-of-scope, not
    // conservatism: the refusal names the same fact).
    ("rows/handler_diverge_call.lu", "exit(0)"),
    ("rows/handler_diverge_trap.lu", "trap(assert)"),
    ("rows/nested_row_param.lu", "exit(0)"),
    ("rows/nested_row_return.lu", "exit(0)"),
    ("strings/raw_fences.lu", "exit(0)"),
    ("typecheck/main_unit_row.lu", "exit(0)"),
    // `e2dbd40d`'s #38 mover: a nested named fn RESOLVES — the capture-free shape
    // binds like a `let` whose value is a fn value, so the direct call, the
    // higher-order pass and the bind-and-call all run ("odd\nyes", the
    // compiled lanes' bytes). Its refusing twin `nested_fn_capture.lu`
    // refuses BY NAME here exactly as the compiler's scoped v1 refuses it
    // there — parity, not a gap — and stays out of this ledger.
    ("typecheck/nested_fn_value.lu", "exit(0)"),
    // `e2dbd40d`'s #39 mover: module identity is the FULL path. `use fmt.float`
    // resolves `<package root>/fmt/float` now (flat `<root>/<bound>` stays
    // the fallback), so two modules whose leaf is `float` coexist under
    // distinct bound names and the entry's aliased import answers "13 3".
    // The silent duplicate-leaf single-binding died with the same change:
    // same bound name, different directories is an honest E0306 naming
    // both paths and the `use … as` fix.
    ("resolve/leaf_twins/main.lu", "exit(0)"),
    // #39's free rider: `use outer.inner` resolves the nested directory at
    // its full path now, so the W0316 ancestor-import fixture finally runs
    // its program. It sat unsupported behind the flat `<root>/<bound>`
    // spelling since the pin brought it. `67f58acf`'s probe closed the loop: the
    // W0316 detection had stood ready since 0.1.6 and `e2dbd40d`'s loader was
    // exactly what it was waiting for — the warning fires at the `use`
    // target's ident ([92,97], the counterparty's own span), so W0316 left
    // `lint::HONEST_ABSENT` for `IMPLEMENTED` and the ledger is enforced.
    ("lints/ancestor_import/main.lu", "exit(0)"),
    // `e2dbd40d`'s json movers: the wolf-lang `73ea338` query tier runs on lupin's OWN RFC 8259
    // reading (`crate::json` — independence forbids porting wolf_mem::json;
    // the witnesses and the empirically probed edges are the contract).
    // `rows.lu` answers the three row kinds and `query.lu` the dotted-path
    // queries, byte-equal with the compiled lanes.
    ("json/query.lu", "exit(0)"),
    ("json/rows.lu", "exit(0)"),
    // `e2dbd40d`'s process mover: the wolf-lang `73ea338` trio runs over `std::process`
    // (`eval::os` — argv-array only, null-wired stdio, wait REAPS, kill
    // never tombstones, rows never traps). The witness spawns nothing and
    // answers its three rows; the live halves are `tests/os_process.rs`.
    ("os/spawn_rows.lu", "exit(0)"),
    // `e2dbd40d`'s net movers: the wolf-lang `dae8ea0` family runs over std::net (`eval::net` —
    // loopback + port 0, rows never traps, nonblocking polls under the
    // scheduler's baton). The roundtrip echoes, the dead dial answers
    // `refused` twice (handled, then propagated to exit 1), the armed 40ms
    // budget fires the `timeout` row against a silent peer, and
    // `spawn_accept` — the design question — parks its task's accept
    // through `Sched::net_yield` so main's dial resolves it: the machine's
    // own scheduling, never a hang, never a wrong answer.
    ("net/echo_roundtrip.lu", "exit(0)"),
    ("net/read_deadline.lu", "exit(1)"),
    ("net/refused_row.lu", "exit(1)"),
    ("net/spawn_accept.lu", "exit(0)"),
    // -- `67f58acf` (pin 87405ac) --------------------------------------------------
    // The wolf-lang `87405ac` ruling wave: the nested-row ruling (nested rows flatten) and the declared-row ruling (declared-row
    // tags resolve one position wider) land upstream. The pin-bump baseline,
    // before this sprint's own mirror work:
    //
    // `rows/nested_row_merge_payload.lu` — the nested-row silent-merge half. The
    // flattened union is what this machine always executed (its two miss
    // layers were indistinguishable, which the nested-row rule ratified as THE semantics),
    // so the file ran at first sight: both raise paths and the ok path.
    //
    // The conflicting-payload twin is E0609 at resolve (#410) even if
    // the function never raises the conflicted tag.
    //
    // `rows/tag_shadow_local.lu` — the declared-row priced hazard, and the baseline
    // AGREEMENT: locals shadow a declared tag in this machine exactly as the
    // ruling requires (the env is consulted before any tag fallback), so
    // `or(none, 9)` passes the local's 3 on both machines. W0305 fires at
    // the use from this machine's own warning channel (`lint::tag_shadow_use`
    // — the declared-row mirror's warning half, landed with the pin because the
    // warns ledger gates it).
    //
    // The other three wolf-lang `87405ac` rows were the split the declared-row mirror closed
    // (`Machine::declared_row_tag` — per-position expected-row lookup at
    // arguments, annotated `let`/`var` initializers, and the `return`
    // operand; the fallible tail keeps the frame-row fallback, re-derived
    // and documented at `eval_path_expr`):
    //
    // `rows/tag_arg_position.lu` — `or(none, 9)` injects against the
    // callee's declared parameter row exactly as at a raise site; declined
    // at the pin-bump baseline (`` `none` does not resolve ``), runs to the
    // compiled lanes' exit(0) now. Split → agreement.
    //
    // `rows/tag_let_position.lu` — the annotation's row is the expected
    // row of the initializer; `w` defaults to 5. This machine matches the
    // SPEC and the native/release lanes — the compiler's CHECKED executor's
    // wrong value at this shape is wolf-lang#122, its own filing, and is
    // not mirrored here. Split → agreement.
    //
    // `rows/negative/tag_undeclared_arg.lu` stays OUT of this ledger on
    // purpose: `gone` is not a tag the parameter's row declares, so the
    // deferral does not apply and the bare name keeps its refusal
    // (unsupported at resolve — E0301's fact stated by this machine's
    // honest class). The rule is exactly as wide as the declared row.
    ("rows/nested_row_merge_payload.lu", "exit(0)"),
    ("rows/tag_arg_position.lu", "exit(0)"),
    ("rows/tag_let_position.lu", "exit(0)"),
    ("rows/tag_shadow_local.lu", "exit(0)"),
    // `67f58acf`'s #34 closer: a declared enum's variant VALUE owns its enum's
    // nominal identity in method dispatch (`Machine::enum_of_variant` — the
    // tag stays the tag; only dispatch learns the type's name), so
    // `paint.favorite()`'s bare `Hue.Red` answers `.name()` through the
    // imported module's `impl Hue` and the entry prints "red". The wall was
    // exactly where `d5a02cff`'s probe said it was: `method_defs_of` had no name
    // to dispatch through for `Value::Error`, and the #16 enum_variant flag
    // is where the name was waiting.
    ("typecheck/variant_value/main.lu", "exit(0)"),
    // -- `1f425c53` (pin 21b129e) --------------------------------------------------
    // The wolf-lang `d27b5c9` and wolf-lang `21b129e` wave: the crypto probe's four debts (wolf-lang #130-#133)
    // and the header-promotion pair. ALL SIX run and match at the pin-bump
    // baseline — the wave's finding is the differential's favorite shape
    // again: the compiler grew the wrapping family's semantics and this
    // machine's independent reading already agreed on every answer.
    //
    // `kernels/sha256_block.lu` — one full SHA-256("abc") compression
    // (FIPS 180-4 §6.2) over wrapping[u64] rotations; every shift here has
    // a count < 64, which is why it never tripped this repo's #42.
    //
    // `generics/list_wrapping_elem.lu` — the SHA-512 K-table shape:
    // `List[wrapping[u64]]` with full-range constants. The constants ride
    // annotated `let`s because of THIS repo's #43 (a full-range wrapping
    // literal trapped in argument position at 0.1.13); once #43 lands the
    // detour is unnecessary — noted for upstream, their corpus to simplify.
    //
    // `typecheck/wrap_narrow_cast.lu` — `int as wrapping[u32]` is
    // mask-to-width in both directions (300 survives, 0x1_0000_002c wraps
    // to 44, -1 reads back 4294967295), the committed dual of widening.
    //
    // `memory/mut_param_field_lend.lu` — `f(mut param.field)` lends the
    // caller's slot at the field's offset, one and two levels deep; X1's
    // field-granular exclusivity was already this machine's semantics.
    //
    // `kernels/hot_header.lu` / `hot_header_alias.lu` — wolf-lang `d27b5c9`'s
    // header-promotion witness and its aliasing refusal twin; both pin
    // semantics by exit code (62 = sum of j & 7 over 0..20; 9 = a[3]+b[3])
    // and a tree-walk has no headers to promote, so they run at sight.
    ("generics/list_wrapping_elem.lu", "exit(0)"),
    ("kernels/hot_header.lu", "exit(62)"),
    ("kernels/hot_header_alias.lu", "exit(9)"),
    ("kernels/sha256_block.lu", "exit(0)"),
    ("memory/mut_param_field_lend.lu", "exit(0)"),
    ("typecheck/wrap_narrow_cast.lu", "exit(0)"),
    // -- `17c5318f` (pin da8582d) --------------------------------------------------
    // The wolf-lang `da8582d` constant-time tier. All ten of its witnesses reach `run` here,
    // because the constant-time guarantee is a STATIC taint analysis (the
    // E16xx family, a compile-time gate) and this dynamic machine does not
    // carry that pass. The seven `ct/` sink witnesses pin a static refusal
    // upstream (`check: fail(E16xx)`); lupin executes them and they reach
    // their value — the honest `conservatism` class in the census, and here
    // a pinned `run` verdict like any other executed program. The two kernel
    // flagships and the `public(…)`-exemption program declare `phase: run`
    // outright.
    //
    // `kernels/ct_tag_compare.lu` — four wrapping[u64] limb pairs XORed and
    // OR-folded unconditionally, ONE declassified compare decides the exit;
    // a tree-walk has no secret-dependent branches to leak, so it runs at
    // sight. `kernels/ct_cswap.lu` — the conditional-swap shape, the mask
    // built from a public bit. `ct/public_len.lu` — a `public(len)`-exempt
    // parameter used as a bound; the exemption is the compiler's concern,
    // the value is this machine's. The sink witnesses exit by what their
    // bodies compute past the point the verifier would have refused:
    // `divmod_secret` exits 2, `index_secret` exits 4, the rest exit 0.
    ("ct/branch_secret.lu", "exit(0)"),
    ("ct/callind_secret.lu", "exit(0)"),
    ("ct/checked_secret.lu", "exit(0)"),
    ("ct/divmod_secret.lu", "exit(2)"),
    ("ct/index_secret.lu", "exit(4)"),
    ("ct/membrane.lu", "exit(0)"),
    ("ct/public_len.lu", "exit(0)"),
    ("ct/public_typo.lu", "exit(0)"),
    ("kernels/ct_cswap.lu", "exit(0)"),
    ("kernels/ct_tag_compare.lu", "exit(0)"),
    // -- `b682bcf3` (pin 77466a3) --------------------------------------------------
    // the `[type.numlit]` witnesses. The POSITIVES run byte-for-byte with the
    // compiled lanes: an integer literal adopts a float expectation
    // (`numlit_annotation_float`), the adoption propagates through an arithmetic
    // or comparison term (`numlit_c2f`, `numlit_arith_through`,
    // `numlit_compare_adopts`), and the soundness twins pin float-vs-integer
    // division by the operands' resolved type — `let x: f64 = 1 / 2` is `0.5`,
    // `let n: int = 1 / 2` is `0`. The two hard NEGATIVES — value non-adoption
    // (`numlit_value_refused`) and the kind mismatch (`numlit_float_to_int_refused`)
    // — do NOT appear here: this machine REFUSES them (`unsupported`), so they
    // never reach `run`. `numlit_ambiguity_named` (`1 + 2.0` with no concrete
    // float context) is the one conservatism: a tree-walk carries no float-
    // literal kind, so it computes the f64 result and exits 0 rather than
    // issuing the static E0401 ambiguity — census-neutral (the file prints
    // nothing), documented for the merger.
    ("typecheck/numlit_annotation_float.lu", "exit(0)"),
    ("typecheck/numlit_arith_through.lu", "exit(0)"),
    ("typecheck/numlit_ambiguity_named.lu", "exit(0)"),
    ("typecheck/numlit_c2f.lu", "exit(0)"),
    ("typecheck/numlit_compare_adopts.lu", "exit(0)"),
    ("typecheck/numlit_div_float.lu", "exit(0)"),
    ("typecheck/numlit_div_int.lu", "exit(0)"),
    // #138's numeric casts. `int as float` is the free widening direction and
    // `float as int` truncates toward zero (`[type.numlit.cast]`); the two trap
    // witnesses join the checked-arithmetic family — an out-of-range or NaN
    // `float as int` is `trap(overflow)`, the numeric-literal posture this machine already
    // held (`17c5318f` confirmed the float→int trap).
    ("typecheck/cast_int_to_float.lu", "exit(0)"),
    ("faults/cast_float_to_int_truncate.lu", "exit(0)"),
    ("faults/cast_float_overflow_trap.lu", "trap(overflow)"),
    ("faults/cast_float_nan_trap.lu", "trap(overflow)"),
    // -- `7b136385` (pin 90c90df) --------------------------------------------------
    // The wolf-lang `d99d81a` to wolf-lang `90c90df` wave's six run-reaching entries, all clean at first
    // sight. The cast-overflow wrap-cast trio: `wrapping[T] as int` is value-preserving —
    // in range it converts unchanged (`wrap_as_int_in_range`), out of range
    // it joins the checked-arithmetic trap family (`[type.numlit.cast.wrap]`,
    // the top-bit u64 and the high u32→i32 witnesses both `trap(overflow)`).
    // wolf-lang `90c90df`'s #140 pair: `List[mod.Type]` and `List[LocalStruct]` as bracket-
    // position type heads (`list_imported_elem/` brings the corpus's newest
    // member file, `geo/point.lu`). And `rows/iter_diverging_else_bound.lu`.
    // The wave's other four entries (`os/signal_*`, `net/byte_roundtrip`,
    // `net/line_reader_bytes`) are std surface with no pinned semantics
    // here — declined, never run.
    ("faults/wrap_high_as_i32.lu", "trap(overflow)"),
    ("faults/wrap_top_bit_as_int.lu", "trap(overflow)"),
    ("generics/list_imported_elem/main.lu", "exit(0)"),
    ("generics/list_struct_elem.lu", "exit(0)"),
    ("rows/iter_diverging_else_bound.lu", "exit(0)"),
    ("typecheck/wrap_as_int_in_range.lu", "exit(0)"),
    // -- lupin 0.1.15 (pin a900b8c) --------------------------------------------------
    // The wolf-lang `dde12aa` to wolf-lang `a900b8c` wave, fourteen run-reaching entries — all matching at
    // first sight of the pin, because this sprint taught lupin the scalar
    // BEFORE bumping it. The seven char witnesses are the sprint's point
    // (wolf-lang `a900b8c`: at 0.1.14 the lexer refused `'` outright, fail(E0101), so
    // every one was wolfc-lane evidence only): the battery (literals at all
    // four UTF-8 widths, both casts, the legal edges 0xD7FF/0xE000/0x10FFFF),
    // scalar-value order ('z' < 'é'), `{c}` printing the character with the
    // byte-width spec surface, the chars() width-identity walk, and the three
    // trapping twins — surrogate gap, past-0x10FFFF, negative — all
    // trap(overflow), the cast-overflow family. `boundary_battery` rides the existing
    // `get` surface; the memory/conc value witnesses ran on sight. The wave's
    // os/random_* were declined until #285 implemented [os.random]. Their
    // three entries now run below; comptime/sandbox_os_random stays declined
    // with the rest of the compiler's sandboxed comptime engine.
    ("conc/spawn_cluster_split.lu", "exit(0)"),
    ("faults/char_cast_negative_trap.lu", "trap(overflow)"),
    ("faults/char_cast_range_trap.lu", "trap(overflow)"),
    ("faults/char_cast_surrogate_trap.lu", "trap(overflow)"),
    ("memory/carried_quotient_nested.lu", "exit(0)"),
    ("memory/carried_quotient_pair.lu", "exit(0)"),
    ("memory/closure_cluster_split.lu", "exit(0)"),
    ("memory/list_mixed_width_struct.lu", "exit(0)"),
    // #142 (#141): the `for` read `tbl[2]`, which the row's plain `let`
    // moved, and trapped — DIV-2026-026 while the pin was 93a5fe50. The
    // ec56a08f pin (r24) carries wolf-lang#462's `copy tbl[2]`
    // (wolffe-lang/wolf-lang#460): the element is copied, not moved, and the
    // row runs to its header's `exit(0)`. DIV-2026-026 retires.
    ("memory/list_session_struct.lu", "exit(0)"),
    ("strings/boundary_battery.lu", "exit(0)"),
    ("strings/char_battery.lu", "exit(0)"),
    ("strings/char_interp.lu", "exit(0)"),
    ("strings/char_order.lu", "exit(0)"),
    ("strings/chars_walk.lu", "exit(0)"),
    // The e561c6f pin (lupin 0.1.16): the wolf-lang `e7abf03` to `e561c6f` wave. Twelve of the thirteen new
    // run-reaching entries MATCH at first sight — the module-membership quartet
    // (`bare_sibling/pair`, `plain_subdir/main`, `standalone_pair/left`+
    // `right`, once `[conf.directive.standalone]`'s plain-member default
    // landed in the walk), the wolf-lang `e561c6f` overflow-on-pop twins, the wolf-lang `30824b7`
    // match/str cluster, and three of the four numlit witnesses.
    // `numlit_fit` pins the compiler's new E0415 front-end rejection; this
    // machine has no typecheck tier, executes it, and traps overflow at the
    // same literal — the conservatism class, stated deliberately.
    ("faults/overflow_list_pop_i32.lu", "trap(overflow)"),
    ("faults/overflow_list_pop_i64.lu", "trap(overflow)"),
    // lupin 0.1.17's own movers: the six run-reaching origin-marker witnesses
    // (the E0813/E0211 pins fail before run, as pinned). All six MATCH at
    // first sight of the addcd7f pin — the sprint implemented from the index-origin ruling
    // ruling text and the two machines agree on every answer, including
    // the scopes witness a 0.1.16 lupin ran to the WRONG answer by
    // silently ignoring the statement marker. One honest nuance:
    // `min_overflow` traps overflow here at the un-annotated literal
    // (this machine's numeric-literal default-int reading) where the compiler traps
    // at the shift — same verdict, different site; the shift's own
    // int.min corner is pinned with an annotated `let` in
    // tests/index_origin.rs.
    ("faults/index_origin_min_overflow.lu", "trap(overflow)"),
    ("faults/index_origin_zero.lu", "trap(bounds)"),
    ("grammar/index_origin_closure.lu", "exit(0)"),
    ("grammar/index_origin_file.lu", "exit(0)"),
    ("grammar/index_origin_scopes.lu", "exit(0)"),
    ("lints/index_origin_get.lu", "exit(0)"),
    ("resolve/bare_sibling/pair.lu", "exit(0)"),
    ("resolve/plain_subdir/main.lu", "exit(0)"),
    ("resolve/standalone_pair/left.lu", "exit(0)"),
    ("resolve/standalone_pair/right.lu", "exit(0)"),
    ("strings/match_str_const_scrutinee.lu", "exit(0)"),
    ("typecheck/match_chain_reuse.lu", "exit(0)"),
    ("typecheck/match_guard_const.lu", "exit(0)"),
    ("typecheck/numlit_extremes.lu", "exit(0)"),
    ("typecheck/numlit_fit.lu", "trap(overflow)"),
    ("typecheck/numlit_list_element_width.lu", "exit(0)"),
    ("typecheck/numlit_u64_edge.lu", "exit(0)"),
    // The c88ab64 pin (lupin 0.1.19): the wave to v0.2.0. Ten new
    // run-reachers, and every one answers its pin at first sight. The comma-group rule
    // group pair and the s128 destructure trio land against work already
    // in this tree — the grouped binder rode lupin 0.1.17, and the element-wise
    // move discipline landed one commit before this bump
    // (`bind_pattern_from_place`), so `destructure_partial_live` reads its
    // untouched element and `destructure_partial_move` traps
    // use-after-move at the element that DID move (E1001's dynamic
    // counterpart, the census's 14th). The #171 slice quartet runs on the
    // slicing this machine has had since 0.1.16 — the corpus files
    // themselves say lupin's copy semantics were the measured reference —
    // and `concat_plus` is the string-append legal chain, witnessed here at 0.1.18
    // (its three fail(E0409) mix siblings are refused by name at resolve,
    // the out-of-scope class).
    ("grammar/let_group.lu", "exit(0)"),
    ("grammar/let_group_destructure.lu", "exit(0)"),
    ("memory/destructure_bind.lu", "exit(0)"),
    ("memory/destructure_partial_live.lu", "exit(0)"),
    ("memory/destructure_partial_move.lu", "trap(use-after-move)"),
    ("memory/list_slice.lu", "exit(0)"),
    ("memory/list_slice_edges.lu", "exit(0)"),
    ("faults/list_slice_oob.lu", "trap(bounds)"),
    ("faults/list_slice_reversed.lu", "trap(bounds)"),
    ("strings/concat_plus.lu", "exit(0)"),
    // lupin 0.1.19's F-0102 movers (wolf-interp#52, wolf-std F-0102): the wolf-lang `7b5897b` net
    // BYTE tier resolves now — `net_read_bytes`/`net_write_bytes` with the
    // str calls' own List[int] marshalling and no utf8 row — so the two
    // byte-tier witnesses that sat out-of-scope since the c88ab64 corpus
    // landed them leave the conservatism ledger for the match column.
    ("net/byte_roundtrip.lu", "exit(0)"),
    ("net/line_reader_bytes.lu", "exit(0)"),
    // The 83f83bb pin (lupin 0.1.19's second bump, the wolf-lang#186 merge): the full
    // struct-pattern and #184 witness set joins the census, and every
    // run-reacher answers its pin at first sight — implemented in this
    // tree one commit span earlier, off the [gram.pat.struct] text alone.
    // `struct_destructure_partial_move` traps use-after-move at the field
    // that DID move (E1001's counterpart, the census's 15th); the arm
    // witness and the two refusal pins are not here because they never
    // reach run on this machine (the symmetric c06 deferral and the
    // E0403/E0814 refusals-by-name — out-of-scope, deliberately).
    // `byte_view_slice_lent` is the #184 twin: lupin ran the lent-view
    // slice all along, and with fd42622's compiler fix in the pin the two
    // machines answer the same bytes.
    ("memory/struct_pattern_binder.lu", "exit(0)"),
    ("memory/struct_destructure_partial_live.lu", "exit(0)"),
    (
        "memory/struct_destructure_partial_move.lu",
        "trap(use-after-move)",
    ),
    ("memory/list_slice_owned_call.lu", "exit(0)"),
    ("memory/list_slice_inline_owned.lu", "exit(0)"),
    ("strings/byte_view_slice_lent.lu", "exit(0)"),
    ("faults/byte_view_slice_reversed.lu", "trap(bounds)"),
    // The b80d239 pin (lupin 0.1.20, the wolf-lang#194 merge): the whole match-ARM witness
    // set joins the census and every one of the eight answers its pin at
    // first sight — the work landed in this tree one commit span earlier,
    // off `[gram.pat.struct]` and `[mem.tier0.move.1]`'s letter alone.
    // (`grammar/struct_pattern_match_arm.lu` is up in the grammar block: it
    // was already pinned at the previous pin and started running there.)
    // `match_arm_whole_move` traps use-after-move at the field NO arm
    // touched — E1001's counterpart, the census's 16th.
    // `match_arm_deep_tree` and `match_arm_str_in_product` are the c06
    // RESIDUE pins, `phase: mem` because the counterparty's NATIVE pipe
    // refuses each by name; its checked lane runs them and so does this
    // machine, which is a recorded non-nesting rather than a divergence.
    // `match_arm_product_nonexhaustive` runs here because exhaustiveness is
    // the type checker's — E0801 has no dynamic half, so it joins
    // `match_missing` and `match_str_nonexhaustive` in the conservatism
    // column rather than refusing by name.
    ("grammar/tuple_pattern_match_arm.lu", "exit(0)"),
    ("grammar/match_arm_product_nested.lu", "exit(0)"),
    ("grammar/match_arm_at_binding.lu", "exit(0)"),
    ("grammar/match_arm_deep_tree.lu", "exit(0)"),
    ("grammar/match_arm_str_in_product.lu", "exit(0)"),
    ("memory/match_arm_whole_move.lu", "trap(use-after-move)"),
    ("typecheck/match_arm_product_unreachable.lu", "exit(0)"),
    ("typecheck/match_arm_product_nonexhaustive.lu", "exit(0)"),
    // The e6cf24e pin (lupin 0.1.21, the wolf-lang#202 merge + the 2026-09-01 ledger
    // ritual): seven new run-reachers. The two this sprint exists for are
    // `memory/region_bytes_query.lu` and `memory/region_bytes_value.lu` —
    // `[mem.region.account.1/.2]`, and they answer BOOLEANS, not byte
    // counts: the clause leaves units per tier measured, so what the three
    // lanes compare is "zero at creation / grew / stable / live_up /
    // reclaimed" and "created / attributed / birth". lupin's ledger is its
    // own honest arena model (`eval::region::ledger`) and the relations
    // hold in it by construction.
    // The other five answer at first sight against work already in this
    // tree: `lints/region_call_allocates.lu` (a callee allocating into its
    // caller's ambient region, never not implemented here),
    // `memory/region_unit_tail_call.lu` (a unit-returning tail call across
    // a region boundary, with the `else` row), `grammar/defer_loop_turn.lu`
    // (the scope-exit order per loop turn), and the two c06 or-pattern
    // RESIDUE pins `match_arm_or_over_product` + `match_arm_or_inside_product`
    // (`phase: mem` — EVERY wolfc lane refuses the first by name and its
    // checked lane runs the second; lupin runs both, which #196 filed
    // deliberately as a measured divergence rather than a hole).
    ("grammar/defer_loop_turn.lu", "exit(0)"),
    ("grammar/match_arm_or_over_product.lu", "exit(0)"),
    ("grammar/match_arm_or_inside_product.lu", "exit(0)"),
    ("lints/region_call_allocates.lu", "exit(0)"),
    ("memory/region_bytes_query.lu", "exit(0)"),
    ("memory/region_bytes_value.lu", "exit(0)"),
    ("memory/region_unit_tail_call.lu", "exit(0)"),
    // The 2bfbe5e pin (lupin 0.1.22, the wolf-lang#204 merge): three new run-reachers, and
    // all three are the sprint's own flip — each parse-REFUSED at 0.1.21
    // (`cap:` was unknown syntax), so this is the add set the #187 table
    // named, not work that answered at first sight.
    // `memory/region_cap_boundary.lu` pins the two non-breaching boundary
    // cases (at-cap-exactly is legal, `cap: 0` is legal) and both creation
    // forms; `faults/region_cap_breach.lu` derives its budget from a MEASURED
    // ledger reading and sets it one short, so the breach lands in whatever
    // units the tier counts in — lupin's 16-grain/32-byte-header arena model
    // reaches it at the growth realloc, the native arena at its own;
    // `conc/proc_cap_fault_join.lu` is the containment story whole, and it
    // answers BOOLEANS (`fault`, `alloc-contract`, `reclaimed`) rather than
    // byte counts for the same reason the account witnesses do.
    ("conc/proc_cap_fault_join.lu", "exit(0)"),
    ("faults/region_cap_breach.lu", "trap(alloc-contract)"),
    ("memory/region_cap_boundary.lu", "exit(0)"),
    // The 8cda3aa pin (lupin 0.1.23, wolf-lang v0.2.2): r05's letters bring two new
    // run-reachers, and they are opposite kinds of arrival.
    // `faults/trap_skips_root_defers.lu` is this sprint's flip: it landed a
    // MEASURED divergence — the verdict matched, the stdout did not, and the
    // record could not carry the difference (wolf-interp#55) — and it reaches
    // agreement only because `[conf.trap.exit]`'s new sentence is now
    // implemented (a trap runs no defer or errdefer, anywhere; wolf-lang#209).
    // `strings/str_uni_leading_zeros.lu` answered at first sight: `\u{41}`,
    // `\u{0041}` and `\u{000041}` all spell `A` in this lexer already, which
    // is the agreement #198's string half existed to measure. (Its refusal
    // twin `grammar/str_uni_seven_digits.lu` stops at the lexer, `phase:
    // none`, and is pinned in `tests/lex_corpus.rs` instead.)
    ("faults/trap_skips_root_defers.lu", "trap(assert)"),
    ("strings/str_uni_leading_zeros.lu", "exit(0)"),
    // The 3befc3e pin (lupin 0.1.24, wolf-lang v0.2.3 — the tag): two more, both
    // answered at first sight. `strings/multiline_escapes.lu` is #215's
    // running half — the escapes a `"""` literal DOES derive, which this
    // lexer has always decoded through the same routine a plain string uses,
    // so the file's point (that `MULTI_PART` reaches `STR_ESC`) was already
    // this implementation's structure. Its refusal twin
    // `grammar/multiline_bad_escape.lu` stops at the lexer, `phase: none`,
    // and is the witness wolf-lang#225 flips: same escape, same span, and
    // now the same CODE. `conc/proc_cross_module/main.lu` is wolf-lang#221's proc
    // leaving its module — a cross-module proc under a region cap, which
    // needed nothing here.
    ("conc/proc_cross_module/main.lu", "exit(0)"),
    ("strings/multiline_escapes.lu", "exit(0)"),
    // The v0.2.4 pin (982f857; lupin 0.1.25, wolf-lang trunk after the wolf-lang#236 merge): EIGHT
    // more reach `run`, and nothing left — the check the assertion below
    // actually cares about.
    //
    // Six are the `byte` scalar arriving (wolf-lang#229) and the producers that
    // speak it (wolf-lang#231). `typecheck/byte_shapes.lu` and
    // `byte_casts.lu` are the type's own shapes and its two casts;
    // `strings/bytes_roundtrip.lu` is the producer/consumer agreement —
    // `str_from_utf8(s.bytes())` with nothing between them;
    // `memory/byte_list_ledger.lu` is wolf-lang#203's evidence as RELATIONS
    // (a `List[byte]` strides by 1, so the 8×/16× width multiplier is gone);
    // `memory/consumed_walk_charges_nothing.lu` is #232's phantom 16×, the
    // view that allocates nothing until something binds it; and
    // `net/echo_bytes.lu` is the byte pair's read handed straight back to
    // its write, which converts nothing because the types agree.
    //
    // `grammar/bom_at_start.lu` runs because the string-layout rule says a leading byte order
    // mark is stripped rather than refused — and it is the first corpus file
    // whose first three bytes are one, which is how `directive::without_bom`
    // came to exist.
    //
    // `net/peer_close_after_serve.lu` (wolf-lang#224, from lobo) needed
    // nothing here: this machine's `net_deadline` is a per-socket budget the
    // parking loop honors, never a `setsockopt` pair, so the macOS EINVAL
    // that killed lobo's client on a reset socket has no site to happen at.
    ("grammar/bom_at_start.lu", "exit(0)"),
    ("memory/byte_list_ledger.lu", "exit(0)"),
    ("memory/consumed_walk_charges_nothing.lu", "exit(0)"),
    ("net/echo_bytes.lu", "exit(0)"),
    ("net/peer_close_after_serve.lu", "exit(0)"),
    ("strings/bytes_roundtrip.lu", "exit(0)"),
    ("typecheck/byte_casts.lu", "exit(0)"),
    ("typecheck/byte_shapes.lu", "exit(0)"),
    // The v0.2.5 pin (6ade878; `4d64d901`, wolf-lang's own tag): THREE more reach
    // `run` and nothing left, and the fourth of wolf-lang#240's witnesses is the one
    // that cannot.
    //
    // `os/cpus.lu` is `[os.cpus]`'s relations — answered, at least one, two
    // reads agree — over `available_parallelism`, which reads the sources the
    // clause names on every host, so the lanes agree on the NUMBER.
    // `net/wait_readiness.lu` is `[os.net.wait]`'s six, over a readiness
    // question this machine answers by asking each socket in turn: a listener
    // by accepting and holding what it found, a stream by peeking. And
    // `net/reuse_port.lu` is `[os.net.listen.opts]`'s five, over a group that
    // is one listening socket with a duplicated handle per member — the model
    // is in `eval::net`'s `listen_with`, and it satisfies exactly the two
    // guarantees the clause lets a caller build on.
    //
    // `net/inherit_listener.lu` is NOT here and cannot be: a non-empty
    // `os_spawn_with` inherit set is refused BY NAME with wolf-lang#240's own
    // construct string, for the reason the clause gives the checked machine —
    // this is a binary interpreting a program, so the child would be the
    // interpreter's. It stays `unsupported@resolve`, which is a verdict and
    // not an absence.
    ("net/reuse_port.lu", "exit(0)"),
    ("net/wait_readiness.lu", "exit(0)"),
    ("os/cpus.lu", "exit(0)"),
    // The v0.2.8 pin (5c729e8; #70), wolf-lang#262 half: THREE more reach `run`.
    //
    // `net/nodelay.lu` is `[os.net.nodelay]`'s four relations — the toggle
    // accepted both ways on an accepted and a dialed stream, `io` for a
    // listener and for a forged handle, and the two-write shape the default
    // exists for arriving whole. The default itself rides `adopt_tcp`, which
    // is the one place this machine mints a TCP stream.
    //
    // `net/writev_gather.lu` is `[os.net.writev]`'s four — the gather
    // arriving as the concatenation of its parts with the empty one
    // contributing nothing, an all-empty gather completing with no syscall,
    // and the two `io` rows. `poll_writev` drives `write_vectored` with a
    // `(part, byte)` cursor, so a kernel that stops mid-part resumes there.
    //
    // `net/syscall_first.lu` is `[os.net.io]`, and it is the one that cost
    // this machine source motion. The poll-first posture was already here
    // (the clause names it), but the witness arms a `net_deadline` on a
    // stream and asserts the LARGE write comes back at the budget with
    // `net_write`'s `io` — and this machine answered a bare `timeout`, a tag
    // outside the row `net_write` declares. `budget_row` is the coarsening
    // the clause states, and it is the whole of what `[os.net.io]` cost.
    ("net/nodelay.lu", "exit(0)"),
    ("net/syscall_first.lu", "exit(0)"),
    ("net/writev_gather.lu", "exit(0)"),
    // The v0.2.8 pin (5c729e8; #70, wolf-lang's own tag): TWO more reach
    // `run`, and the third file the tag adds cannot.
    //
    // `strings/to_int.lu` and `rows/to_int_not_an_int.lu` are wolf-lang#269's
    // (wolf-lang#263) — `str.to_int` joining the compiler's builtin set, and
    // twenty-two readings of it row for row against this machine. They run
    // here because wolf-interp#69 landed first: `to_int` parsed into an
    // `i128`, so `max`/`min` were right and one past either was a value no
    // `int` holds. Parsed as `i64` now, and one past either extreme is the
    // row both sides answer, which is what the `max`/`min` lines of the first
    // witness and the whole of the second assert. (wolf-lang#272 renamed the second
    // file to `rows/to_int_parse.lu` with the mark; see the e9a17cb block.)
    //
    // `fs/fstat.lu` was NOT here and "could not be": `[os.fs.fstat]` is a
    // stat on a handle from the wolf-lang `5be3dd2` fs surface, which this machine declined
    // by design. #109 overturned that on the ruling and the file
    // runs — its row is at the end of this ledger, with the rest of
    // `corpus/fs/`. The sentence is kept rather than deleted because the
    // reasoning it records is why the tier took until 0.1.36 to arrive.
    ("strings/to_int.lu", "exit(0)"),
    // The e9a17cb pin (wolf-lang#272, dev-stamped; #74). `rows/to_int_not_an_int.lu`
    // is GONE from the corpus — not lost from this ledger. wolf-lang#272 renamed the
    // file with the mark it pins: `[mem.str.parse]` rules `to_int`'s row the
    // lowercase payload-free `parse`, and `rows/to_int_parse.lu` is the same
    // witness spelling the new tag. It is the one file the two machines parted
    // on at 0.1.28, and the rename here is what closes the gap.
    ("rows/to_int_parse.lu", "exit(1)"),
    // The `[type.interp.*]` witnesses (wolf-lang#272, wolf-lang#268). All THREE reach
    // `run` and match on arrival, with zero source motion: §4c adopts this
    // machine's own `Display` byte for byte, so the clause describes code that
    // was already here rather than asking for any.
    //
    // `strings/interp_values.lu` is the whole rendering surface in one file —
    // a struct, a nested struct, a tuple, an empty and a populated and a
    // struct-holding `List`, a `!T` in both states, a caught row with and
    // without a payload, an enum variant qualified by its enum, and every one
    // of those again in VALUE position building a `str`. It is
    // `[type.interp.value]`'s "the same bytes whether the hole is printed or
    // built into a `str`", asserted by construction.
    //
    // `conc/reason_interp.lu` is `[type.interp.reason]`'s four classes —
    // `normal(1540)`, `error(Corrupt)`, `killed`, `fault(bounds)`. The
    // COMPILER moved for this one (the native entry shim had to stash a proc's
    // result so `normal(v)` could carry it); this machine already had the
    // reason as a value and rendered it.
    //
    // `conc/chan_param_for.lu` is wolf-lang#272's `channel[T]`-in-a-signature fix —
    // `for v in ch` where `ch` is a parameter or a struct field. Nothing to
    // mirror: this machine never had a signature-position `channel[T]` that
    // stayed opaque, so the loop drove the parameter and the field the same
    // way it drove a local.
    ("conc/chan_param_for.lu", "exit(0)"),
    ("conc/reason_interp.lu", "exit(0)"),
    ("strings/interp_values.lu", "exit(0)"),
    // The 2c03ed9 pin (wolf-lang#277, dev-stamped; #80). FOUR files join, none
    // leaves. Three are the witnesses wolf-lang#277 shipped with its clauses:
    // `grammar/else_default_newline.lu` reaches `run` for the first time
    // because `[gram.lex.newline]`'s `else` lookahead stopped rejecting it at
    // parse (wolf-lang#276); `conc/chan_closed_row.lu` and
    // `memory/list_pop_empty.lu` are new corpus files (#273, #274).
    //
    // The fourth is the one worth reading: `strings/byte_view_lend.lu` has
    // been in the corpus all along and was DECLINED here, because it calls
    // `bs.first()` and `bs.last()` and this machine had no arm for either.
    // `[mem.list.pop]` defines them (`get(0)` and `get(len - 1)`), so
    // implementing the clause unlocked a file the clause never mentions. A
    // ruling's blast radius is not the witness list.
    ("grammar/else_default_newline.lu", "exit(0)"),
    ("conc/chan_closed_row.lu", "exit(0)"),
    ("memory/list_pop_empty.lu", "exit(0)"),
    ("strings/byte_view_lend.lu", "exit(0)"),
    // The 4c60946 pin (wolf-lang v0.2.9 — the TAG; #82). TWO files join,
    // none leaves, and they are the two the pin itself moved.
    // `typecheck/closure_return.lu` is wolf-lang#279's new witness for
    // `[type.closure.return]` and matches at first sight — a `return` inside
    // a closure returning from the CLOSURE is what this machine already did.
    // `strings/concat_mix_char.lu` reaches `run` for the first time because
    // `[type.str.concat]` stopped refusing `str + char` (wolf-lang#278):
    // the file has been in the corpus since v0.2.0 and was DECLINED here at
    // its first `+` on every pin before this one.
    ("typecheck/closure_return.lu", "exit(0)"),
    ("strings/concat_mix_char.lu", "exit(0)"),
    // The e0ce018 pin (wolf-lang#294 and wolf-lang#295, dev-stamped; #87). SIX files join, none
    // leaves, and they split cleanly by what they cost.
    //
    // FOUR cost nothing. `grammar/match_switch.lu` (#286) is the
    // maintainer's switch-shaped program, and the arm it turns on — a
    // guarded binder before the `_` — is what this machine always did: sema
    // never counted a guarded arm toward coverage, so the `_` closes the
    // chain and the guard's failure falls through to it. It was NATIVE
    // lowering that refused it. The three wolf-lang#288 files
    // (`typecheck/unit_context_discard.lu`, `conc/chan_send_closed_row.lu`,
    // `conc/spawn_tail_send_raised_row.lu`) are `[type.unit]`'s, and
    // `[type.unit.discard]` is a TYPING rule — a `!()` tail in a unit
    // context is a warned discard rather than a mismatch — with no dynamic
    // half at all. A machine with no unit context to violate cannot violate
    // one, so all three matched at first sight with the 0.1.31 binary.
    //
    // TWO are the sprint's work: `grammar/match_range.lu` and
    // `grammar/match_range_char.lu` reach `run` because the parser grew
    // `[gram.pat.range]`'s production and the arm evaluator grew the two
    // comparisons. `rows/match_range_empty.lu` and
    // `grammar/match_range_open.lu` are `fail` pins and are NOT here — they
    // stop at the static rungs by design, at E0815 and E0201.
    ("grammar/match_switch.lu", "exit(0)"),
    ("typecheck/unit_context_discard.lu", "exit(0)"),
    ("conc/chan_send_closed_row.lu", "exit(0)"),
    ("conc/spawn_tail_send_raised_row.lu", "exit(0)"),
    ("grammar/match_range.lu", "exit(0)"),
    ("grammar/match_range_char.lu", "exit(0)"),
    // FOUR `fail` pins leave at c9237c1 (#101) the way the corpus asked: they
    // ran here as static conservatism and refuse at resolve now, matching
    // their codes at the compiler's bytes — `traits/golden_arith.lu`,
    // `traits/golden_eq.lu` (E0501, the operator bridge's bound rule),
    // `traits/golden_missing_bound.lu` (E0501, the golden rule's call
    // shape) and `traits/dyn_temp_refused.lu` (E0810, a temporary cast to
    // `dyn`, wolf-interp#98). A file leaves this list when the corpus drops
    // it OR when it stops reaching `run` by answering its own pin.
    // The c9237c1 pin (#101, wolf-lang v0.2.11): TWENTY-SEVEN of the
    // thirty-six new entries reach `run`. Predicted before the bump and
    // measured with the 0.1.33 binary: wolf-lang#317's nine bare-`if` witnesses
    // (mirrored at 0.1.33, byte-identical on arrival), wolf-lang#306's
    // `net/accept_posture.lu`, wolf-lang#315's two fn-value runs and the E1002
    // twin (`trap(exclusivity)`, the dynamic counterpart), the channel
    // payload pair (`chan_struct_payload` runs; `chan_payload_escape` is
    // E1010's `region-fault` at the read), wolf-lang#324's `map_std_keys` and
    // wolf-lang#322's `bytes_view_walk` — nineteen at first sight.
    //
    // EIGHT are the sprint's work. #91: `map_absent_else`,
    // `map_char_bool_keys` (both ran and printed `()` for every miss),
    // `map_count` and `map_int_keys` (refused at the index write). #92:
    // `op_eq_inverting` (ran, structurally), `op_money`, `op_ord_struct`
    // (`+`/`<` "not defined on" a struct), `op_total_num` (E0201 at
    // `trait Num =`). #88: `region_str_concat_return` and `_send` ran to
    // `regions` from freed bytes and are `trap(region-fault)` now — E1010's
    // counterpart, at the `}` and at the read. The refusals stay out by
    // design: `map_compound_absent` (E0417), `map_struct_key` (E0418),
    // `op_eq_no_trait` (E0301), `op_missing_impl` (E0502), `op_hetero_add`
    // (E0514), the three E0201 bare-`if` refusals. (`fs/open_nonblock.lu`
    // was the declined fs tier, #86; it runs since #109 and mode 5 with it.)
    ("conc/chan_payload_escape.lu", "trap(region-fault)"),
    ("conc/chan_struct_payload.lu", "exit(0)"),
    ("grammar/if_then_arm.lu", "exit(0)"),
    ("grammar/if_then_block.lu", "exit(0)"),
    ("grammar/if_then_chain.lu", "exit(0)"),
    ("grammar/if_then_ident.lu", "exit(0)"),
    ("grammar/if_then_let.lu", "exit(0)"),
    ("grammar/if_then_member.lu", "exit(0)"),
    ("grammar/if_then_paren_default.lu", "exit(0)"),
    ("grammar/if_then_stmt.lu", "exit(0)"),
    ("grammar/if_then_width.lu", "exit(0)"),
    ("memory/map_absent_else.lu", "exit(0)"),
    ("memory/map_char_bool_keys.lu", "exit(0)"),
    ("memory/map_count.lu", "exit(0)"),
    ("memory/map_int_keys.lu", "exit(0)"),
    ("memory/map_std_keys.lu", "exit(0)"),
    ("memory/region_str_concat_return.lu", "trap(region-fault)"),
    ("memory/region_str_concat_send.lu", "trap(region-fault)"),
    ("net/accept_posture.lu", "exit(0)"),
    ("strings/bytes_view_walk.lu", "exit(0)"),
    ("traits/op_eq_inverting.lu", "exit(0)"),
    ("traits/op_money.lu", "exit(0)"),
    ("traits/op_ord_struct.lu", "exit(0)"),
    ("traits/op_total_num.lu", "exit(0)"),
    ("typecheck/fn_value_captured_int.lu", "exit(0)"),
    (
        "typecheck/fn_value_captured_var_write.lu",
        "trap(exclusivity)",
    ),
    ("typecheck/fn_value_capturing.lu", "exit(0)"),
    // The a7f517e pin (#108, wolf-lang v0.2.12): EIGHT files reach `run`, and
    // only two of them are new arrivals of the ordinary kind. Predicted
    // before the bump and measured with the 0.1.34 binary — every one at
    // FIRST SIGHT, which is what a pin whose two sprints are papercuts looks
    // like from this side.
    //
    // SIX new entries run. `lints/else_arithmetic.lu` is W0318's witness and
    // the lint is the compiler's; the file is built so that both readings of
    // `else 0 + extra` compute the same value, which is exactly why nothing
    // refused it and nothing told the writer. `typecheck/unit_tail_value_discard.lu`
    // is W0601's widened tail, also a lint this machine does not have, and
    // it runs silently as wolf-lang#338's own header says it does here.
    // `memory/map_set_generic.lu` is wolf-lang#350's `[mem.region.edge.elem]` — a
    // `[K, V]`-generic `set` beside its `List` twin — and this machine has
    // no region SOLVER to have refused it, so the clause arrives already
    // satisfied. `typecheck/float_rem.lu` is `%` on a float as C's `fmod`,
    // sign of the dividend and NaN for a zero divisor, which is this
    // machine's `f64` remainder already. `traits/op_eq_imported/main.lu` is
    // `==` on a type its own module publishes, used from a file that imports
    // it — #101's #96 is the commit that made it answer, one pin early.
    // `typecheck/receiver_bare_mut_param.lu` is the mode error on a `mut`
    // PARAMETER's receiver: the corpus pins E0804 and this machine traps
    // `exclusivity`, which `[conf.trap.map]` makes a DYNAMIC COUNTERPART —
    // the census's 21st — exactly as its pre-existing twin
    // `typecheck/receiver_bare_mut.lu` already was.
    //
    // TWO RETURN. `wordcount.lu` and `grammar/structlit_paren.lu` left this
    // list at #101 as DIV-2026-022 and DIV-2026-023, filed upstream because
    // their headers pinned verdicts the clauses had retired. wolf-lang#341
    // re-pinned both (wolf-lang#350 `0bb7024`, `2600f34`) and both match at first
    // sight, so the waivers retire and the rows come back. A waiver
    // outliving its divergence is what wolf-lang#177 taught, and this is the
    // other end of that lesson: the waiver ending when the corpus moves.
    //
    // NOT here: `typecheck/let_field_assign.lu` (E0410, mirrored at 0.1.34),
    // `rows/negative/row_operand_rhs.lu` (E0409 on either side, answered
    // since #82) and `typecheck/interp_spec_on_union.lu` (E0413 on a format
    // spec over a `!T` hole, this lane's one behavioural mirror) are `fail`
    // pins that stop at resolve by design.
    ("grammar/structlit_paren.lu", "exit(0)"),
    ("lints/else_arithmetic.lu", "exit(0)"),
    ("memory/map_set_generic.lu", "exit(0)"),
    ("traits/op_eq_imported/main.lu", "exit(0)"),
    ("typecheck/float_rem.lu", "exit(0)"),
    ("typecheck/receiver_bare_mut_param.lu", "trap(exclusivity)"),
    ("typecheck/unit_tail_value_discard.lu", "exit(0)"),
    ("wordcount.lu", "exit(2)"),
    // -- #109, lupin 0.1.36: the fs tier ------------------------------------
    //
    // Nine rows, and every one of them was `unsupported` at 0.1.35 for the
    // same reason: this machine had no filesystem by design. A
    // ruling retired that posture and `eval::fs` implements
    // `[os.fs]` over real files, so the whole of `corpus/fs/` runs, and so do
    // the four files elsewhere that were declined only because they touch it.
    //
    // The set was PREDICTED by name before the first edit and measured after:
    // 423 match -> 432, 62 out of scope -> 53, 412 reaching `run` -> 421, the
    // one filed mismatch unmoved. `memory/byte_producers_ledger.lu` is the
    // row that was in doubt, because it pins a REGION-accounting relation and
    // not an fs one: `read_tight` holds only because `fs_read_bytes` and
    // `fs_read_chunk` mint their buffer at exact capacity through
    // `region::ledger::byte_buffer_bytes`, the way `s.bytes()` and the net
    // byte reader already did. A byte list built by pushing would pay the
    // doubling history and fail it.
    //
    // `net/unix_echo.lu` is here for a smaller reason: it never needed the
    // tier, only `fs_exists` and `fs_remove` to tidy its socket path, and it
    // was the one of the nine that reached `run` before failing rather than
    // stopping at `resolve`.
    ("fs/bytes_dirs.lu", "exit(0)"),
    ("fs/error_row.lu", "exit(1)"),
    ("fs/fstat.lu", "exit(0)"),
    ("fs/open_nonblock.lu", "exit(0)"),
    ("fs/roundtrip.lu", "exit(0)"),
    ("memory/byte_producers_ledger.lu", "exit(0)"),
    ("net/unix_echo.lu", "exit(0)"),
    ("projects/count.lu", "exit(0)"),
    ("projects/count_dir.lu", "exit(0)"),
    // -- #113, lupin 0.1.37: the three clauses, at the 30731a6 pin ----------
    //
    // The pin moves two releases (v0.2.12 -> v0.2.14) and brings thirty-five
    // files; twenty-eight reach `run`. FOURTEEN are this lane's mirror of
    // wolf-lang#357 (wolf-interp#106) and were `fail(E0201)`/`fail(E0301)` on the
    // 0.1.36 binary, measured at the new pin before a line was edited:
    // six `grammar/list_lit_*` (`[gram.expr.list]`, `[type.list.lit]`), five
    // `grammar/range_type_*` (`[type.range]` — `range_type_overflow.lu` is
    // the one TRAP, `0..=int.MAX` normalizing its exclusive `end` at
    // construction under checked arithmetic), and three
    // `rows/error_alias_*` (`[gram.item.error]`, `[type.err.alias]`).
    // `rows/error_alias_ident.lu` is the fourth alias witness and needed no
    // mirror: it declares no `error` ITEM, only a field, a function and a
    // binding named `error`, and ran unchanged on 0.1.36 — the contextual
    // keyword claim (`[gram.inv.ctx]`) demonstrated rather than argued.
    //
    // THIRTEEN are wolf-lang#358's and wolf-lang#373's and ran on 0.1.36 as they run now —
    // wolf-interp#107 and #111 are #116's and this lane only ledgers them.
    // Two trap `region-fault` where the corpus pins E1010 (a DYNAMIC
    // COUNTERPART each: `conc/chan_payload_escape_proc.lu` and
    // `memory/region_str_field_return.lu`); three run CLEAN where the
    // corpus pins a static refusal (`memory/region_str_repeat_return.lu`
    // and `memory/region_str_from_utf8_return.lu` against E1010 — #111's
    // `[mem.region.escape]` half, the region tag reaching some `str`
    // producers and not others — and `memory/read_param_take.lu` against
    // E1014), the conservatism class; the other eight match.
    //
    // NOT here: `grammar/match_nullary_variant.lu` (wolf-lang#358, `[gram.pat.nullary]`)
    // is `exit(0)` on both compiler tiers and `fail(E0201)` at parse on this
    // machine — filed as DIV-2026-024 against wolf-interp#107 and waived in
    // `differ::FILED_DIVERGENCES` until #116 lands the pattern; and
    // `net/writev_head_gather.lu`, `unsupported` at resolve by name
    // (`net_writev_head`, #111). The four wolf-lang#357 negatives are `fail` rows:
    // `list_lit_untyped_empty.lu` E0419, `list_lit_mixed.lu` E0401,
    // `rows/negative/error_alias_cycle.lu` E0610 (all three E0201 on 0.1.36)
    // and `rows/negative/error_alias_open.lu` E0201 at the `..` (E0201 on
    // 0.1.36 too, at the `error` — the same code for a different reason,
    // which this ledger cannot see and `parse::tests` pins).
    ("conc/chan_payload_escape_proc.lu", "trap(region-fault)"),
    ("conc/chan_payload_proc_param.lu", "exit(0)"),
    ("conc/proc_link_root.lu", "exit(0)"),
    ("grammar/list_lit_arg.lu", "exit(0)"),
    ("grammar/list_lit_empty.lu", "exit(0)"),
    ("grammar/list_lit_index.lu", "exit(0)"),
    ("grammar/list_lit_let.lu", "exit(0)"),
    ("grammar/list_lit_multiline.lu", "exit(0)"),
    ("grammar/list_lit_nested.lu", "exit(0)"),
    ("grammar/range_type_char.lu", "exit(0)"),
    ("grammar/range_type_inclusive.lu", "exit(0)"),
    ("grammar/range_type_overflow.lu", "trap(overflow)"),
    ("grammar/range_type_param.lu", "exit(0)"),
    ("grammar/range_type_return.lu", "exit(0)"),
    ("lints/shadow_prelude_call.lu", "exit(0)"),
    ("memory/list_elem_copy_loop.lu", "exit(0)"),
    ("memory/read_param_take.lu", "trap(exclusivity)"),
    ("memory/region_str_charged.lu", "exit(0)"),
    ("memory/region_str_field_return.lu", "trap(region-fault)"),
    (
        "memory/region_str_from_utf8_return.lu",
        "trap(region-fault)",
    ),
    ("memory/region_str_repeat_return.lu", "trap(region-fault)"),
    ("rows/error_alias_ident.lu", "exit(0)"),
    ("rows/error_alias_row.lu", "exit(0)"),
    ("rows/error_alias_transparent.lu", "exit(0)"),
    ("rows/error_alias_union.lu", "exit(0)"),
    ("strings/dollar_brace_escape.lu", "exit(0)"),
    ("strings/end_relative_get.lu", "exit(0)"),
    ("typecheck/closure_param_call.lu", "exit(0)"),
    // -- #116, lupin 0.1.37: the two mirrors, at the same pin ---------------
    //
    // No new files: the pin is #113's. What moves is which of #113's
    // ledgered wolf-lang#358 and wolf-lang#373 rows reach `run`, and what they answer there — each
    // one PREDICTED by name in `docs/divergence-log.md` before the first
    // edit. `grammar/match_nullary_variant.lu` is `[gram.pat.nullary]`
    // (wolf-interp#107): a bare dotted path is a pattern, and the witness
    // that was `fail(E0201)` at parse (DIV-2026-024, waived) runs.
    ("grammar/match_nullary_variant.lu", "exit(0)"),
    // `memory/read_param_take.lu` (above, in #113's block) now answers
    // `trap(exclusivity)` at the `take` rather than running clean: the
    // conservatism row becomes E1014's dynamic counterpart, the posture
    // `read_param_write.lu` has held since 0.1.8.
    // `memory/region_str_repeat_return.lu` and
    // `memory/region_str_from_utf8_return.lu` (also above) now answer
    // `trap(region-fault)`: `[mem.region.escape]`'s materializing producers
    // are sites (#111), so their answers carry the ambient region as a home
    // and die with it — two more conservatism rows become E1010's dynamic
    // counterpart.
    // `net/writev_head_gather.lu` is `[os.net.writev.head]` (#111): the name
    // resolves and the gather runs, out of scope -> match.
    ("net/writev_head_gather.lu", "exit(0)"),
    // -- #120, lupin 0.1.37: the combinators, at the 4c046f1 pin ------------
    //
    // The pin is wolf-lang#409's spec head (dev-stamped): trunk's wolf-lang#388 pair
    // below, both plain `List` programs that ran on the unchanged binary
    // and match; wolf-lang#409's `[type.method]`/`[type.comb]`/`[conc.task.par]`
    // commits carry no corpus files.
    ("memory/push_grow_guarded_index.lu", "exit(240)"),
    ("memory/push_grow_nested_guarded_index.lu", "exit(0)"),
    // -- #120, lupin 0.1.37: the combinators, at the 41695e7 pin ------------
    //
    // The pin takes wolf-lang#409's rebase onto trunk `4b56441`, so it carries two
    // lanes' rows. NINE are this lane's mirror of `[type.method]`,
    // `[type.comb]` and `[conc.task.par]`: `conc/par_order.lu` (100 000
    // elements across every chunk boundary) and `conc/par_fail_reraises.lu`
    // (the first chunk failure as the `par`'s row), and seven `methods/`
    // rows that resolve through the fixture std root beside them
    // (`[type.method.root]`) — the combinators, the home table's other three
    // types, `xs.any(p)` beside `list.any(xs, p)`, and the word counter with
    // its one-call `par` diff, byte-identical to its serial twin.
    //
    // FOURTEEN are wolf-lang#401's, ledgered here and NOT mirrored (wolf-interp#115
    // is that lane's): `memory/copy_independent.lu`, eight
    // `memory/read_param_*`, `traits/bound_literal_default.lu`,
    // `traits/op_eq_item_import/main.lu`, `typecheck/list_tuple_elem.lu` and
    // `typecheck/variant_bare_value.lu`. Every one runs clean here at first
    // sight — wolf-lang#401's native `copy` went deep and this machine's always was.
    //
    // NOT here: `conc/par_capture_write.lu` (E1101 at resolve, a static
    // refusal), the five `methods/method_*` refusals and
    // `typecheck/method_home_no_std.lu` (E0403/E0402/E0301, which this
    // machine refuses by name at run time rather than statically), and the
    // five `methods/std/` fixture members, which are never entries.
    ("conc/par_fail_reraises.lu", "exit(0)"),
    ("conc/par_order.lu", "exit(0)"),
    ("memory/copy_independent.lu", "exit(0)"),
    // `memory/read_param_escape_field.lu`, `read_param_escape_generic.lu`,
    // `read_param_escape_local.lu` and `read_param_return.lu` ran `exit(0)`
    // here from the bd41920 pin (2026-08-09) through 0.1.63 (conservatism:
    // the corpus pins E1002). wolf-interp#402 refuses a `read` parameter's
    // value returned (`[mem.tier0.mode.read]`'s static rule, `lend`), E1002
    // where the compiler reports it, so all four LEFT this ledger: static
    // refusals, not lost runs. `memory/read_param_escape_mut.lu` ran
    // `exit(0)` here over the same span; wolf-interp#404 refuses the value
    // stored into a `mut` parameter, E1002 at the place, so it LEFT too.
    // (`memory/read_param_escape_static.lu` stood here: its module `var
    // keep: List[int]` is not static data, which #199 refuses by name before
    // the module-`var` E1301 — `[mem.static.3]`, wolf-interp#190 — so the
    // row is out of scope, never a second code beside the pinned E1002.)
    ("memory/read_param_move_legal.lu", "exit(0)"),
    ("memory/read_param_rebind_take.lu", "exit(0)"),
    ("memory/read_param_rebind_write.lu", "exit(0)"),
    ("methods/comb_map_filter_fold.lu", "exit(0)"),
    ("methods/comb_sort_enumerate_zip.lu", "exit(0)"),
    ("methods/comb_sorted_ord.lu", "exit(0)"),
    ("methods/home_range_str_map.lu", "exit(0)"),
    ("methods/method_is_free_call.lu", "exit(0)"),
    ("methods/wordcount_par.lu", "exit(0)"),
    ("methods/wordcount_serial.lu", "exit(0)"),
    ("traits/bound_literal_default.lu", "exit(0)"),
    ("traits/op_eq_item_import/main.lu", "exit(0)"),
    ("typecheck/list_tuple_elem.lu", "exit(0)"),
    // #124, wolf-interp#118's three clauses at pin `41695e7`.
    //
    // ADDED: `memory/map_remove.lu`. `[type.map]` (wolf-lang#344) gave `Map`
    // an erase, and this machine had none — the file was `unsupported: Map
    // has no method remove in this machine's std subset`, out of scope, and
    // ledgered NOWHERE. It runs now, byte-identical to the pinned stdout.
    //
    // REMOVED: `typecheck/variant_bare_value.lu`, which used to run and print
    // `true` against a pinned `fail(E0301)`. Losing a RUN_LEDGER entry is a
    // regression by this list's own rule, and this one is the exception the
    // rule wants stated: the file leaves because `[gram.expr.variant]`
    // (wolf-lang#348) is now MIRRORED and the bare variant value is refused
    // at `resolve`, which is the pinned expectation. The row moves from the
    // conservatism class to `match`; it did not stop working.
    ("memory/map_remove.lu", "exit(0)"),
    // -- #133, lupin 0.1.38: the re-pin on the released line, `2e4ca769` ----
    //
    // NINE added, none lost. Twelve corpus files arrive with the pin and nine
    // of them reach `run` here; the other three are static refusals this
    // machine performs too (`grammar/type_position_keyword.lu` E0206 at
    // parse, `typecheck/generic_bind_once.lu` E0401 and
    // `memory/push_take_moves.lu` E1001 at resolve).
    //
    // `conc/proc_link_root_death.lu` is the first entry in this corpus whose
    // directive is `run(exit=nonzero)` (wolf-lang#371, `[conc.proc.root]`):
    // the linked shard kills the root and the STATUS is the tool's — wolf's
    // native tier exits 121, this machine exits 1 — so the file claims the
    // outcome class and never a number. #124 taught `ExitSpec::Nonzero` to the
    // directive parser and the ledger against synthesized witnesses because no
    // corpus file used it; this is the first real one, and it found the one
    // place #124 missed (the match below).
    //
    // `typecheck/generic_bind_scalar.lu` runs here and is pinned
    // `fail(E0401)`: a conservatism row, and the corpus header says so — #93
    // reads declarations back for a struct-typed argument only, so the scalar
    // half of `[type.generic.bind]` is owed. It is ledgered because it RUNS,
    // not because it agrees.
    ("conc/chan_default_rendezvous.lu", "exit(0)"),
    ("conc/chan_root_task.lu", "exit(0)"),
    ("conc/proc_link_root_death.lu", "exit(1)"),
    ("fs/remove_dir_refused.lu", "exit(0)"),
    ("grammar/range_header_inclusive_max.lu", "exit(0)"),
    ("grammar/range_value_wide_iter.lu", "exit(0)"),
    ("memory/push_copies_element.lu", "exit(0)"),
    ("rows/raised_call_arg_position.lu", "exit(0)"),
    ("typecheck/generic_bind_scalar.lu", "exit(0)"),
    // -- #135, lupin 0.1.39: the re-pin at wolf-lang v0.2.16, `93a5fe50` ----
    //
    // NINETEEN added, none lost. Twenty-one entries arrive with the pin;
    // sixteen reach `run` at 0.1.38's code and three more with this release's
    // own fixes:
    //
    // - `rows/error_alias_qualified/main.lu` (wolf-interp#134): 0.1.38 judged
    //   `use disk.IoErrors` unused because the reference walk never read an
    //   error row, and refused the file E0305 at `resolve`. A row is a use.
    // - `conc/proc_join_param.lu` and `conc/proc_join_value.lu`
    //   (wolf-interp#130): `Proc[int]` was E0301 ("nothing named `Proc`") and
    //   `p.join()` was out of scope. The handles have type names and a proc
    //   talks back.
    //
    // Two are dynamic counterparts (`memory/move_field_use_after.lu` traps
    // `use-after-move` where the compiler pins E1001; `memory/mut_elem_nested_call.lu`
    // traps `exclusivity` where it pins E1002) and five are CONSERVATISM rows —
    // ledgered because they RUN, not because they agree:
    // `memory/mut_elem_excl.lu` (E1002: this machine's places are
    // element-granular; a match since the c2401f05 pin, r25, where wolf-lang#473's
    // `check:` became `run "2"`), `memory/region_str_view_return.lu` (E1010,
    // wolf-interp#126), `strings/trim_cutset_refused.lu` (E0402,
    // wolf-interp#125), `typecheck/list_lit_elem_unfit.lu` (E0415, the
    // `List[i32]` default, wolf-interp#132), and
    // `rows/negative/error_alias_private/main.lu` (E0304: a private alias named
    // qualified from another module runs here — the half of
    // `[type.err.alias.qualified]` #134 did not ask for).
    ("conc/freeze_proc_snapshot.lu", "exit(0)"),
    ("conc/proc_join_param.lu", "exit(0)"),
    ("conc/proc_join_value.lu", "exit(0)"),
    ("memory/move_field_siblings_ok.lu", "exit(0)"),
    ("memory/move_field_use_after.lu", "trap(use-after-move)"),
    ("memory/mut_arg_element.lu", "exit(0)"),
    ("memory/mut_elem_excl.lu", "exit(0)"),
    ("memory/mut_elem_nested_call.lu", "trap(exclusivity)"),
    ("memory/mut_place_nested.lu", "exit(0)"),
    ("memory/region_str_producers_charged.lu", "exit(0)"),
    ("memory/region_str_view_inside.lu", "exit(0)"),
    // #172 (wolf-interp#126): a view carries its receiver's region, so the
    // view returned out of `scratch` is the clause's `region-fault` — a
    // dynamic counterpart of the pinned E1010, no longer a conservatism row
    // that printed from freed bytes.
    ("memory/region_str_view_return.lu", "trap(region-fault)"),
    ("rows/error_alias_qualified/main.lu", "exit(0)"),
    // `rows/negative/error_alias_private/main.lu` LEFT at #312
    // (wolf-interp#302): a foreign alias is expanded program-wide now, and a
    // private one named from another module is the resolver's E0304 at the
    // entry, as the corpus pins — a static refusal, no longer a run.
    // REMOVED by #172: `strings/trim_cutset_refused.lu`, which ran and
    // printed `[hi]` against its pinned `fail(E0402)`. `[mem.str.ws]`'s
    // "the family takes no argument" (wolf-lang#440, wolf-interp#125) is mirrored:
    // the cutset call is refused at `resolve` with the compiler's code and
    // span, which is the pinned expectation. A conservatism row became a
    // match; it did not stop working.
    ("typecheck/fn_param_shadows_import/main.lu", "exit(0)"),
    ("typecheck/fn_param_shadows_item.lu", "exit(0)"),
    ("typecheck/list_lit_elem_i32.lu", "exit(0)"),
    ("typecheck/list_lit_elem_unfit.lu", "exit(0)"),
    // The ec56a08f pin (r24, wolf-lang **v0.2.18** — the TAG, two releases
    // forward of 93a5fe50): FIFTY-TWO of the fifty-six new entries reach
    // `run`, and `memory/list_session_struct.lu` changes answer (below). The
    // four that did not at that point: the three `Pool` rows
    // (`memory/elem_pool_handle_revive.lu`, `memory/elem_pool_handles_one_place.lu`,
    // `memory/store_rhs_first_pool.lu`) and `resolve/sibling_diag/main.lu`
    // (`fail(E0302)` at resolve, a match). Pool place support adds those
    // previously declined Pool rows below.
    //
    // THIRTY-TWO are run expectations and every one matches its `check:`
    // (the `ctl_store_order*`, `index_store_copies_*`/`copy_elem`/`read_param`,
    // `mut_claim_*`, `mut_param_restore_*`, `store_rhs_first_{list,map}` and
    // the running `elem_*` rows). EIGHTEEN are dynamic counterparts — the
    // compiler pins E1001/E1002/E1014 and this machine traps
    // `use-after-move` (fourteen) or `exclusivity` (four) at run. TWO are
    // CONSERVATISM rows, ledgered because they RUN, not because they agree:
    // `memory/elem_dyn_move_const_read.lu` (E1001) and
    // `memory/elem_dyn_mut_pair.lu` (E1002), where the compiler cannot prove a
    // run-time index distinct from a literal and this machine, whose places
    // are element-granular at run time, sees the index's value.
    ("memory/ctl_store_order.lu", "exit(0)"),
    ("memory/ctl_store_order_captured.lu", "exit(0)"),
    ("memory/ctl_store_order_compound.lu", "exit(0)"),
    ("memory/ctl_store_order_map.lu", "exit(0)"),
    ("memory/ctl_store_order_nested.lu", "exit(0)"),
    ("memory/ctl_store_order_nested_index.lu", "exit(0)"),
    ("memory/ctl_store_order_raw.lu", "exit(0)"),
    ("memory/elem_char_bool_key_revive.lu", "exit(0)"),
    ("memory/elem_const_field_of_elem.lu", "exit(0)"),
    ("memory/elem_const_move_heap.lu", "exit(0)"),
    (
        "memory/elem_const_store_no_revive_heap.lu",
        "trap(use-after-move)",
    ),
    (
        "memory/elem_const_store_no_revive_int.lu",
        "trap(use-after-move)",
    ),
    ("memory/elem_const_store_revives.lu", "exit(0)"),
    ("memory/elem_dyn_move_const_read.lu", "exit(0)"),
    ("memory/elem_dyn_mut_pair.lu", "exit(0)"),
    (
        "memory/elem_dyn_store_no_revive_heap.lu",
        "trap(use-after-move)",
    ),
    (
        "memory/elem_dyn_store_no_revive_int.lu",
        "trap(use-after-move)",
    ),
    ("memory/elem_key_move_map.lu", "exit(0)"),
    (
        "memory/elem_key_reassigned_no_revive.lu",
        "trap(use-after-move)",
    ),
    ("memory/elem_len_after_move.lu", "exit(0)"),
    ("memory/elem_loop_covers_const.lu", "trap(exclusivity)"),
    ("memory/elem_move_one_place.lu", "exit(0)"),
    (
        "memory/elem_move_same_const_read.lu",
        "trap(use-after-move)",
    ),
    ("memory/elem_offset_other_local.lu", "trap(exclusivity)"),
    ("memory/elem_same_const_mut.lu", "trap(exclusivity)"),
    ("memory/elem_same_index_revive.lu", "exit(0)"),
    ("memory/elem_str_key_revive.lu", "exit(0)"),
    (
        "memory/elem_sym_reassigned_no_revive.lu",
        "trap(use-after-move)",
    ),
    ("memory/elem_tuple_pos_move.lu", "exit(0)"),
    ("memory/elem_tuple_pos_mut.lu", "exit(0)"),
    ("memory/index_store_copies_list.lu", "exit(0)"),
    ("memory/index_store_copies_map.lu", "exit(0)"),
    ("memory/index_store_copy_elem.lu", "exit(0)"),
    ("memory/index_store_read_param.lu", "exit(0)"),
    ("memory/index_store_take_list.lu", "trap(use-after-move)"),
    ("memory/index_store_take_map.lu", "trap(use-after-move)"),
    ("memory/index_store_take_read_param.lu", "trap(exclusivity)"),
    ("memory/mut_claim_cond_write.lu", "exit(0)"),
    ("memory/mut_claim_if_else.lu", "exit(0)"),
    ("memory/mut_claim_if_no_else.lu", "exit(0)"),
    ("memory/mut_claim_match_arms.lu", "exit(0)"),
    ("memory/mut_param_moveout_elem.lu", "trap(use-after-move)"),
    ("memory/mut_param_moveout_field.lu", "trap(use-after-move)"),
    ("memory/mut_param_moveout_map.lu", "trap(use-after-move)"),
    (
        "memory/mut_param_moveout_one_path.lu",
        "trap(use-after-move)",
    ),
    ("memory/mut_param_moveout_whole.lu", "trap(use-after-move)"),
    ("memory/mut_param_restore_elem.lu", "exit(0)"),
    ("memory/mut_param_restore_field.lu", "exit(0)"),
    ("memory/mut_param_restore_map.lu", "exit(0)"),
    ("memory/mut_param_restore_whole.lu", "exit(0)"),
    ("memory/store_rhs_first_list.lu", "exit(0)"),
    ("memory/store_rhs_first_map.lu", "exit(0)"),
    // The c2401f05 pin (r25, wolf-lang **v0.2.19** — the TAG, one release
    // forward of ec56a08f): THIRTY of the thirty-one new entries reach `run`.
    // The one that did not then, `memory/elem_header_methods_after_move_pool.lu`,
    // now runs with Pool place support and is recorded below.
    // `memory/mut_elem_excl.lu` (above) keeps its answer, `exit(0)` `2`, and
    // moves from conservatism to a match: wolf-lang#473 turned its `check:` from
    // `fail(E1002)` to `run "2"`.
    //
    // SEVENTEEN are run expectations and every one matches its `check:` (the
    // `elem_const_*` pairs, swaps, loans, iteration and take rows, the
    // `elem_header_methods_*` and `elem_member_read_*` rows, and
    // `mut_two_fields_one_region.lu`). EIGHT are dynamic counterparts — the
    // compiler pins E1001 or E1002 and this machine traps `use-after-move`
    // (the six `elem_whole_read_*_after_move` rows, wolf-interp#149) or
    // `exclusivity` (`elem_claim_whole_read.lu`, `elem_prefix_mut_pair.lu`).
    // FIVE are CONSERVATISM rows, ledgered because they RUN, not because they
    // agree: `memory/elem_dyn_{dyn_loan,nested_call,read_after_mut}.lu`
    // (E1002), `memory/elem_dyn_iter_mut.lu` (E1013) and
    // `memory/elem_dyn_take_while_mut.lu` (E1001), where the compiler cannot
    // prove a run-time index distinct from a literal and this machine sees
    // the index's value.
    ("memory/elem_claim_whole_read.lu", "trap(exclusivity)"),
    ("memory/elem_const_dyn_loan.lu", "exit(0)"),
    ("memory/elem_const_field_mut_pair.lu", "exit(0)"),
    ("memory/elem_const_iter_mut.lu", "exit(0)"),
    ("memory/elem_const_mut_pair.lu", "exit(0)"),
    ("memory/elem_const_nested_call.lu", "exit(0)"),
    ("memory/elem_const_nested_mut.lu", "exit(0)"),
    ("memory/elem_const_read_after_mut.lu", "exit(0)"),
    ("memory/elem_const_read_while_take.lu", "exit(0)"),
    ("memory/elem_const_swap.lu", "exit(0)"),
    ("memory/elem_const_swap_heap.lu", "exit(0)"),
    ("memory/elem_const_take_while_mut.lu", "exit(0)"),
    ("memory/elem_dyn_dyn_loan.lu", "exit(0)"),
    ("memory/elem_dyn_iter_mut.lu", "exit(0)"),
    ("memory/elem_dyn_nested_call.lu", "exit(0)"),
    ("memory/elem_dyn_read_after_mut.lu", "exit(0)"),
    ("memory/elem_dyn_take_while_mut.lu", "exit(0)"),
    ("memory/elem_header_methods_after_move.lu", "exit(0)"),
    ("memory/elem_header_methods_after_move_map.lu", "exit(0)"),
    ("memory/elem_header_methods_under_claim.lu", "exit(0)"),
    ("memory/elem_member_read_after_mut.lu", "exit(0)"),
    ("memory/elem_member_read_under_claims.lu", "exit(0)"),
    ("memory/elem_prefix_mut_pair.lu", "trap(exclusivity)"),
    (
        "memory/elem_whole_read_get_after_move.lu",
        "trap(use-after-move)",
    ),
    (
        "memory/elem_whole_read_named_count_after_move.lu",
        "trap(use-after-move)",
    ),
    (
        "memory/elem_whole_read_pop_after_move.lu",
        "trap(use-after-move)",
    ),
    (
        "memory/elem_whole_read_push_after_move.lu",
        "trap(use-after-move)",
    ),
    (
        "memory/elem_whole_read_self_after_move.lu",
        "trap(use-after-move)",
    ),
    (
        "memory/elem_whole_read_slice_after_move.lu",
        "trap(use-after-move)",
    ),
    ("memory/mut_two_fields_one_region.lu", "exit(0)"),
    //
    // The cdde128a pin (r26, wolf-lang **v0.2.20** — the TAG, one release
    // forward of c2401f05): EIGHTY of the eighty-three new entries reach
    // `run`. The three that do not are the nested fns that declare a
    // parameter mode — `memory/nested_fn_mut_{param,omitted,moveout}.lu` —
    // which this machine declines at resolve (`unsupported`, the scoped v1 of
    // #38: a closure-recipe parameter carries no mode). Two old rows change
    // their `check:` and keep their answers, moving from conservatism to a
    // match: `memory/elem_dyn_read_after_mut.lu` (`run "3 2"`, wolf-lang#491) and
    // `memory/mut_read_overlap.lu` (`run`, wolf-lang#485).
    //
    // FORTY-FIVE are run expectations and every one matches its `check:`
    // (wolf-lang#482 and wolf-lang#493's once-only operands `ctl_*`, wolf-lang#491's `elem_dyn_proofs_legs`,
    // `elem_loop_*` and `elem_offset_*` runs, wolf-lang#485's `mut_claim_*` reads,
    // wolf-lang#488's shorthand runs, wolf-lang#495's `recv_claim_arg_reads`, wolf-lang#502's
    // `recv_view_arg_*`, and wolf-lang#500's seven `rows/else_*`). TWENTY-EIGHT are
    // dynamic counterparts: the compiler pins E1002 and this machine traps
    // `exclusivity` (twenty-three: wolf-lang#491's refused offsets and loops, wolf-lang#485's
    // block write and move, wolf-lang#488's closure borrow, wolf-lang#495's fourteen refused
    // receiver shapes), or E1001 and `use-after-move` (wolf-lang#488's five
    // shorthand moves). SIX are CONSERVATISM rows, ledgered because they
    // RUN, not because they agree: `memory/elem_loop_nonliteral_range_mut.lu`,
    // `elem_offset_negative_mut.lu`, `elem_offset_nonliteral_mut.lu` (E1002:
    // the compiler cannot prove the run-time indices distinct, this machine
    // sees them), `field_shorthand_closure.lu`, `field_shorthand_task.lu`
    // (E1001) and `nested_fn_read_param_write.lu` (E1014). A seventh,
    // `nested_fn_read_param_return.lu` (E1002), ran `exit(0)` here from its
    // pin through 0.1.63; wolf-interp#402 refuses it at resolve, as the
    // corpus pins, so it LEFT this ledger.
    ("memory/ctl_index_else_once.lu", "exit(0)"),
    ("memory/ctl_index_return_break_once.lu", "exit(0)"),
    ("memory/ctl_index_try_once.lu", "exit(0)"),
    ("memory/ctl_index_try_once_receivers.lu", "exit(0)"),
    ("memory/ctl_nested_index_try_once.lu", "exit(0)"),
    ("memory/ctl_slice_endpoints.lu", "exit(0)"),
    ("memory/ctl_slice_endpoints_call.lu", "exit(0)"),
    ("memory/ctl_slice_endpoints_indexed_base.lu", "exit(0)"),
    ("memory/ctl_slice_endpoints_nested.lu", "exit(0)"),
    ("memory/ctl_slice_endpoints_str.lu", "exit(0)"),
    ("memory/ctl_slice_try_once.lu", "exit(0)"),
    ("memory/ctl_store_index_try_once.lu", "exit(0)"),
    ("memory/elem_dyn_proofs_legs.lu", "exit(0)"),
    (
        "memory/elem_loop_inclusive_covers_const.lu",
        "trap(exclusivity)",
    ),
    ("memory/elem_loop_induction_mut.lu", "exit(0)"),
    // `memory/elem_loop_induction_written_mut.lu` trapped `exclusivity` here
    // until #356: its body writes its `for` header's `i`, which binds as
    // `let` does since wolf-lang a57276f2 (`[gram.pat.let]`), so this machine
    // refused it E0410 at resolve (DIV-2026-029). The row at 44dc409d writes
    // `var i = i` first and traps `exclusivity` again; it is with that pin's
    // rows at the end.
    ("memory/elem_loop_nonliteral_range_mut.lu", "exit(0)"),
    ("memory/elem_offset_mut_pair.lu", "exit(0)"),
    ("memory/elem_offset_negative_mut.lu", "exit(0)"),
    ("memory/elem_offset_nonliteral_mut.lu", "exit(0)"),
    (
        "memory/elem_offset_rebound_call_mut.lu",
        "trap(exclusivity)",
    ),
    ("memory/elem_offset_rebound_mut.lu", "trap(exclusivity)"),
    ("memory/elem_offset_vs_literal_mut.lu", "trap(exclusivity)"),
    ("memory/elem_offset_zero_mut.lu", "trap(exclusivity)"),
    ("memory/field_shorthand_closure.lu", "exit(0)"),
    (
        "memory/field_shorthand_closure_borrow.lu",
        "trap(exclusivity)",
    ),
    ("memory/field_shorthand_copy.lu", "exit(0)"),
    ("memory/field_shorthand_mixed.lu", "trap(use-after-move)"),
    ("memory/field_shorthand_mixed_runs.lu", "exit(0)"),
    ("memory/field_shorthand_moves.lu", "trap(use-after-move)"),
    ("memory/field_shorthand_nested.lu", "trap(use-after-move)"),
    (
        "memory/field_shorthand_nested_bound.lu",
        "trap(use-after-move)",
    ),
    ("memory/field_shorthand_nested_runs.lu", "exit(0)"),
    (
        "memory/field_shorthand_return_mut.lu",
        "trap(use-after-move)",
    ),
    ("memory/field_shorthand_return_take.lu", "exit(0)"),
    ("memory/field_shorthand_task.lu", "exit(0)"),
    ("memory/mut_claim_arg_block_move.lu", "trap(exclusivity)"),
    ("memory/mut_claim_arg_block_write.lu", "trap(exclusivity)"),
    ("memory/mut_claim_nested_copy_read.lu", "exit(0)"),
    ("memory/mut_claim_nested_disjoint_reads.lu", "exit(0)"),
    ("memory/mut_claim_nested_get.lu", "exit(0)"),
    ("memory/mut_claim_nested_header.lu", "exit(0)"),
    ("memory/mut_claim_nested_map.lu", "exit(0)"),
    ("memory/mut_claim_nested_read_elem.lu", "exit(0)"),
    ("memory/mut_claim_nested_read_whole.lu", "exit(0)"),
    ("memory/mut_claim_operand_read.lu", "exit(0)"),
    ("memory/mut_claim_two_phase_reads.lu", "exit(0)"),
    // ADDED by #172 (wolf-interp#169): a nested fn that declares a parameter
    // mode is a module fn's call, so two of the three r26 left out reach
    // `run` now — `nested_fn_mut_param.lu` matches its `check:` byte for
    // byte, and `nested_fn_mut_moveout.lu` traps `use-after-move` at the
    // caller's read, the dynamic counterpart of its pinned E1001 (the
    // module fn's `mut_param_moveout_whole.lu` shape). The third,
    // `nested_fn_mut_omitted.lu`, is refused at `resolve` with its pinned
    // E1007 and never runs.
    ("memory/nested_fn_mut_moveout.lu", "trap(use-after-move)"),
    ("memory/nested_fn_mut_param.lu", "exit(0)"),
    ("memory/nested_fn_read_param_write.lu", "exit(0)"),
    ("memory/recv_claim_arg_closure.lu", "trap(exclusivity)"),
    ("memory/recv_claim_arg_elem_move.lu", "trap(exclusivity)"),
    (
        "memory/recv_claim_arg_elem_whole_write.lu",
        "trap(exclusivity)",
    ),
    ("memory/recv_claim_arg_elem_write.lu", "trap(exclusivity)"),
    ("memory/recv_claim_arg_field_move.lu", "trap(exclusivity)"),
    (
        "memory/recv_claim_arg_field_prefix_write.lu",
        "trap(exclusivity)",
    ),
    ("memory/recv_claim_arg_field_write.lu", "trap(exclusivity)"),
    ("memory/recv_claim_arg_lend.lu", "trap(exclusivity)"),
    ("memory/recv_claim_arg_move.lu", "trap(exclusivity)"),
    ("memory/recv_claim_arg_reads.lu", "exit(0)"),
    ("memory/recv_claim_arg_reclaim.lu", "trap(exclusivity)"),
    ("memory/recv_claim_arg_reclaim_call.lu", "trap(exclusivity)"),
    (
        "memory/recv_claim_arg_reclaim_nested.lu",
        "trap(exclusivity)",
    ),
    ("memory/recv_claim_arg_view_write.lu", "trap(exclusivity)"),
    ("memory/recv_claim_arg_write.lu", "trap(exclusivity)"),
    ("memory/recv_view_arg_callee_view_write.lu", "exit(0)"),
    ("memory/recv_view_arg_elem.lu", "exit(0)"),
    ("memory/recv_view_arg_field_recv.lu", "exit(0)"),
    ("memory/recv_view_arg_list_field.lu", "exit(0)"),
    ("memory/recv_view_arg_nested_field.lu", "exit(0)"),
    ("memory/recv_view_arg_outside_write.lu", "exit(0)"),
    ("memory/recv_view_arg_relend.lu", "exit(0)"),
    ("memory/recv_view_arg_two_fields.lu", "exit(0)"),
    ("memory/recv_view_arg_two_view_third.lu", "exit(0)"),
    ("rows/else_own_failure.lu", "exit(0)"),
    ("rows/else_return_tag.lu", "exit(0)"),
    ("rows/else_try_block.lu", "exit(0)"),
    ("rows/else_try_call_arg.lu", "exit(0)"),
    ("rows/else_try_handler.lu", "exit(0)"),
    ("rows/else_try_index.lu", "exit(0)"),
    ("rows/else_try_nested_else.lu", "exit(0)"),
    //
    // The dfcc2f13 pin (r27, wolf-lang **v0.2.21** — the TAG, one release
    // forward of cdde128a): TWENTY-FOUR of the thirty new entries reach
    // `run`. The six that do not are #168's refusals, matched at resolve:
    // `rows/negative/match_row_{missing_tag,missing_value}.lu` (E0801),
    // `match_row_tag_variant_collision.lu` (E0816) and
    // `rows/negative/try_in_{defer,errdefer,defer_block}.lu` (E0611).
    //
    // NINETEEN of the twenty-four match their `check:` byte for byte: wolf-lang#509's
    // defer and errdefer rows, wolf-lang#510's six `rows/match_row_*` runs, wolf-lang#539's
    // `assert_msg_name`, `assert_msg_try`, two versioned loops, the three
    // `eu_bind_empty_row*` rows (`eu_bind_empty_row_handled.lu` is r26's
    // parting, healed by #177, #176) and `numlit_binding_value_later_use.lu`.
    // THREE are CONSERVATISM rows, ledgered because they RUN: wolf-lang#539's
    // `typecheck/numlit_binding_literal{,_call,_term}.lu` pin E0415 at the
    // binding and this machine traps `overflow` at the literal at run time.
    // TWO are FILED (DIV-2026-027): `faults/assert_msg_effect_fails.lu` and
    // `faults/assert_msg_name_fails.lu` trap `assert` as pinned, but this
    // machine renders the message as one stdout line before the trap, which
    // `[conf.trap.assert]` permits and the rows' `stdout=` does not admit.
    ("faults/assert_msg_effect_fails.lu", "trap(assert)"),
    ("faults/assert_msg_name.lu", "exit(0)"),
    ("faults/assert_msg_name_fails.lu", "trap(assert)"),
    ("faults/assert_msg_try.lu", "exit(0)"),
    ("memory/versioned_loop_cross_module/main.lu", "exit(0)"),
    ("memory/versioned_loop_inlined_root.lu", "exit(0)"),
    ("rows/defer_else_handles.lu", "exit(0)"),
    ("rows/errdefer_block_loop_break.lu", "exit(0)"),
    ("rows/errdefer_block_nested.lu", "exit(0)"),
    ("rows/errdefer_block_row.lu", "exit(0)"),
    ("rows/errdefer_fn_tail_control.lu", "exit(0)"),
    ("rows/eu_bind_empty_row.lu", "exit(0)"),
    ("rows/eu_bind_empty_row_handled.lu", "exit(0)"),
    ("rows/eu_bind_empty_row_unit.lu", "exit(0)"),
    ("rows/match_row_bare_tag.lu", "exit(0)"),
    ("rows/match_row_else_control.lu", "exit(0)"),
    ("rows/match_row_nested.lu", "exit(0)"),
    ("rows/match_row_payload_tag.lu", "exit(0)"),
    ("rows/match_row_try_scrutinee.lu", "exit(0)"),
    ("rows/match_row_wild_each_half.lu", "exit(0)"),
    ("typecheck/numlit_binding_literal.lu", "trap(overflow)"),
    ("typecheck/numlit_binding_literal_call.lu", "trap(overflow)"),
    ("typecheck/numlit_binding_literal_term.lu", "trap(overflow)"),
    ("typecheck/numlit_binding_value_later_use.lu", "exit(0)"),
    //
    // The 8e36bc1a pin (r28, wolf-lang **v0.2.22** — the TAG, one release
    // forward of dfcc2f13): THIRTY-FOUR of the fifty-four new entries reach
    // `run`; `memory/unsafe_sig.lu` leaves (above).
    //
    // TWENTY-THREE match their `check:` byte for byte: wolf-lang#552's narrowing
    // casts (three `faults/cast_narrow_*` traps, two `typecheck/` runs),
    // #171's `fs/read_at.lu` and `fs/seek_tell.lu`, wolf-lang#543's
    // `grammar/cfg_target_{arch,freestanding}.lu` (#189, #174), wolf-lang#549's
    // `membrane/export_{called,child}.lu` and `memory/raw_*` rows (#189,
    // #181, #184), wolf-lang#547's `region_str_view_for_inside.lu`, wolf-lang#546's
    // `rows/first_list_literal_sum.lu` and wolf-lang#547's and #186's seven
    // `rows/unit_discard_*` rows (#172, #186's mirror of the else-less `if` ruling).
    // ELEVEN are DYNAMIC COUNTERPARTS: wolf-lang#547's `memory/region_str_*` rows
    // pin E1010 at typecheck, which this machine does not perform, and trap
    // `region-fault` at the escape at run time (#172, #126).
    ("faults/cast_narrow_sign_trap.lu", "trap(overflow)"),
    (
        "faults/cast_narrow_unsigned_to_signed_trap.lu",
        "trap(overflow)",
    ),
    ("faults/cast_narrow_width_trap.lu", "trap(overflow)"),
    ("fs/read_at.lu", "exit(0)"),
    ("fs/seek_tell.lu", "exit(0)"),
    ("grammar/cfg_target_arch.lu", "exit(0)"),
    ("grammar/cfg_target_freestanding.lu", "exit(0)"),
    ("membrane/export_called.lu", "exit(0)"),
    ("membrane/export_child.lu", "exit(0)"),
    ("memory/raw_compound_assign.lu", "exit(0)"),
    ("memory/raw_ptr_mut_param.lu", "exit(0)"),
    ("memory/raw_ptr_private_sig.lu", "exit(0)"),
    ("memory/region_str_copy_return.lu", "trap(region-fault)"),
    ("memory/region_str_list_for_held.lu", "trap(region-fault)"),
    ("memory/region_str_view_for_copy.lu", "trap(region-fault)"),
    ("memory/region_str_view_for_held.lu", "trap(region-fault)"),
    ("memory/region_str_view_for_inside.lu", "exit(0)"),
    ("memory/region_str_view_for_lines.lu", "trap(region-fault)"),
    ("memory/region_str_view_for_nested.lu", "trap(region-fault)"),
    ("memory/region_str_view_for_place.lu", "trap(region-fault)"),
    ("memory/region_str_view_for_return.lu", "trap(region-fault)"),
    ("memory/region_str_view_for_split.lu", "trap(region-fault)"),
    ("memory/region_str_view_for_value.lu", "trap(region-fault)"),
    ("memory/region_str_view_for_words.lu", "trap(region-fault)"),
    ("rows/first_list_literal_sum.lu", "exit(0)"),
    ("rows/unit_discard_fallible_body_stmt.lu", "exit(0)"),
    ("rows/unit_discard_if_value.lu", "exit(0)"),
    ("rows/unit_discard_raise_stmts.lu", "exit(0)"),
    ("rows/unit_discard_raise_unit_fn.lu", "exit(0)"),
    ("rows/unit_discard_return_operand.lu", "exit(0)"),
    ("rows/unit_discard_try_leaves.lu", "exit(0)"),
    ("rows/unit_discard_unit_main.lu", "exit(0)"),
    ("typecheck/cast_narrow_in_range.lu", "exit(0)"),
    ("typecheck/cast_narrow_wrapping_truncates.lu", "exit(0)"),
    //
    // The 294d626d pin (r30, wolf-lang **v0.2.24** — the TAG, two releases
    // forward of 8e36bc1a): TWENTY-SIX entries newly reach `run`, and
    // `grammar/attr_repr_unimplemented.lu` leaves (#199 ledgered it here
    // while the v0.2.22 row's `#[repr(c, packed)]` ran; v0.2.24 re-spells it
    // `#[repr(c, transparent)]`, refused E0817 at resolve).
    //
    // TWENTY-FIVE match their `check:` byte for byte: wolf-lang#573's
    // `comptime/layout_query_repr_c.lu` and
    // `memory/packed_fields_at_offset_of.lu` (#199, #188); wolf-lang#576's
    // `memory/static_{const_let,var,str_literals}.lu` (#199, #190); the
    // provenance rows `memory/prov_*` and `memory/raw_deref{,_signed}.lu`;
    // wolf-lang#588's five `rows/unit_discard_tail_if*` rows; #193's
    // `memory/raw_aligned_control.lu` and its six L4 rows, which this
    // machine answers `ub(mem.ub)` at row L4 since 0.1.47 (#193's mirror).
    // ONE is FILED (DIV-2026-028, wolf-lang#603): wolf-lang#593's
    // `conc/atomic_race_plain.lu` is `check: pass`, and this machine traps
    // `race` as `[conc.mm.race.3]` permits. wolf-lang#593's nine other rows decline
    // by name at resolve (wolf-interp#194) and do not reach `run`.
    ("comptime/layout_query_repr_c.lu", "exit(0)"),
    ("conc/atomic_race_plain.lu", "trap(race)"),
    ("memory/packed_fields_at_offset_of.lu", "exit(0)"),
    ("memory/prov_addr_with_addr.lu", "exit(0)"),
    ("memory/prov_cast_round_trip.lu", "exit(0)"),
    ("memory/prov_expose_round_trip.lu", "exit(0)"),
    ("memory/prov_is_null.lu", "exit(0)"),
    ("memory/prov_narrow_cast.lu", "exit(0)"),
    ("memory/prov_narrow_cast_trap.lu", "trap(overflow)"),
    ("memory/raw_aligned_control.lu", "exit(0)"),
    ("memory/raw_deref.lu", "exit(0)"),
    ("memory/raw_deref_signed.lu", "exit(0)"),
    ("memory/raw_ub_misaligned_u16_read.lu", "ub(mem.ub)"),
    ("memory/raw_ub_misaligned_u16_write.lu", "ub(mem.ub)"),
    ("memory/raw_ub_misaligned_u32_read.lu", "ub(mem.ub)"),
    ("memory/raw_ub_misaligned_u32_write.lu", "ub(mem.ub)"),
    ("memory/raw_ub_misaligned_u64_read.lu", "ub(mem.ub)"),
    ("memory/raw_ub_misaligned_u64_write.lu", "ub(mem.ub)"),
    ("memory/static_const_let.lu", "exit(0)"),
    ("memory/static_str_literals.lu", "exit(0)"),
    ("memory/static_var.lu", "exit(0)"),
    ("rows/unit_discard_tail_if.lu", "exit(0)"),
    ("rows/unit_discard_tail_if_chain.lu", "exit(0)"),
    ("rows/unit_discard_tail_if_closure.lu", "exit(0)"),
    ("rows/unit_discard_tail_if_leaves.lu", "exit(0)"),
    ("rows/unit_discard_tail_if_value_row.lu", "exit(0)"),
    //
    // #201 (wolf-interp#185, #194), at the same pin: NINE more reach `run`
    // and match their `check:` — wolf-lang#564's `memory/volatile_widths.lu` and its
    // two UB rows (P1 after `c.free`, L3 misaligned), and wolf-lang#593's
    // `conc/atomic_{widths,orders,fence,counter}.lu` and its two UB rows (P1,
    // L4). The counter prints the compiled tiers' `400000 100000`. wolf-lang#564's
    // and wolf-lang#593's static rows (E1301, E1307, E1308, E1309) fail at resolve
    // and do not reach `run`; the paragraph above predates #201.
    ("conc/atomic_counter.lu", "exit(0)"),
    ("conc/atomic_fence.lu", "exit(0)"),
    ("conc/atomic_orders.lu", "exit(0)"),
    ("conc/atomic_ub_misaligned.lu", "ub(mem.ub)"),
    ("conc/atomic_ub_uaf.lu", "ub(mem.ub)"),
    ("conc/atomic_widths.lu", "exit(0)"),
    ("memory/volatile_ub_misaligned.lu", "ub(mem.ub)"),
    ("memory/volatile_ub_uaf.lu", "ub(mem.ub)"),
    ("memory/volatile_widths.lu", "exit(0)"),
    //
    // #212 over #201 (r31's integration, wolf-interp#200, #205), at the same
    // pin: TWO more reach `run` and match their `check:`. A `*S` to a
    // `#[repr(c)]` struct now carries its layout, so
    // `memory/packed_field_raw_read.lu` reads its packed fields (it declined
    // the struct pointee, #205) and #193's
    // `memory/raw_ub_misaligned_repr_c_field.lu` reaches row L4. At trunk
    // `1f71d47` (#201 + #211) both declined by name at resolve.
    ("memory/packed_field_raw_read.lu", "exit(0)"),
    ("memory/raw_ub_misaligned_repr_c_field.lu", "ub(mem.ub)"),
    // #296 and #303 / a5378e3f: 175 new run-reaching rows, no old row lost.
    // The three wolf-lang#824 region stand-ins now carry their List/str bodies
    // (#280), and therefore trap region-fault instead of running scalars.
    ("conc/chan_sent_arg_bound.lu", "trap(region-fault)"),
    ("conc/chan_sent_arg_enum.lu", "trap(region-fault)"),
    ("conc/chan_sent_arg_for.lu", "trap(region-fault)"),
    ("conc/chan_sent_arg_legal.lu", "exit(0)"),
    ("conc/chan_sent_arg_legal_tasks.lu", "exit(0)"),
    ("conc/chan_sent_arg_nested.lu", "trap(region-fault)"),
    ("conc/chan_sent_arg_proc.lu", "trap(region-fault)"),
    ("conc/chan_sent_arg_proc_site.lu", "trap(region-fault)"),
    ("conc/chan_sent_arg_scope.lu", "trap(region-fault)"),
    ("conc/chan_sent_arg_select.lu", "trap(region-fault)"),
    ("conc/chan_sent_arg_spawn.lu", "trap(region-fault)"),
    ("conc/chan_sent_arg_struct.lu", "trap(region-fault)"),
    ("conc/chan_sent_arg_tuple.lu", "trap(region-fault)"),
    ("conc/proc_must_join_legal.lu", "exit(0)"),
    ("faults/int_shift_count_negative.lu", "trap(overflow)"),
    ("faults/int_shift_left_overflow.lu", "trap(overflow)"),
    ("faults/int_shift_left_past_width.lu", "trap(overflow)"),
    ("faults/int_shift_left_sign_bit.lu", "trap(overflow)"),
    ("faults/int_truth_neg_u64_trap.lu", "trap(overflow)"),
    ("faults/int_truth_neg_u8_trap.lu", "trap(overflow)"),
    ("faults/int_truth_u64_add_trap.lu", "trap(overflow)"),
    ("faults/int_truth_u64_cast_trap.lu", "trap(overflow)"),
    ("faults/int_truth_uint_sub_trap.lu", "trap(overflow)"),
    ("faults/int_truth_wrap_div_zero.lu", "trap(div-zero)"),
    ("faults/int_truth_wrap_rem_zero_signed.lu", "trap(div-zero)"),
    ("fs/change_rows.lu", "exit(0)"),
    ("fs/copy_chunk.lu", "exit(0)"),
    ("fs/copy_chunk_failed_write.lu", "exit(0)"),
    ("fs/hard_link.lu", "exit(0)"),
    ("fs/mode_symlink.lu", "exit(0)"),
    ("fs/os_error.lu", "exit(0)"),
    ("fs/set_times.lu", "exit(0)"),
    ("fs/std_write_bytes.lu", "exit(0)"),
    ("fs/truncate.lu", "exit(0)"),
    ("json/dup_count_distinct.lu", "exit(0)"),
    ("json/dup_kind.lu", "exit(0)"),
    ("json/dup_last_wins.lu", "exit(0)"),
    ("json/dup_nested.lu", "exit(0)"),
    ("json/dup_path.lu", "exit(0)"),
    ("json/dup_render.lu", "exit(0)"),
    ("json/dup_thrice.lu", "exit(0)"),
    ("kernels/lshr_top_bits.lu", "exit(0)"),
    ("kernels/wrap_lshr_fold.lu", "exit(0)"),
    ("link/module_c.lu", "exit(0)"),
    ("lints/shadow_prelude_local.lu", "exit(0)"),
    ("memory/bytes_scan.lu", "exit(0)"),
    ("memory/distinct_container_moves.lu", "trap(use-after-move)"),
    ("memory/distinct_copy_scalar.lu", "exit(0)"),
    ("memory/enum_union_copy.lu", "exit(0)"),
    ("memory/enum_union_str_escape.lu", "trap(region-fault)"),
    ("memory/enum_union_take.lu", "exit(0)"),
    ("memory/list_reserve.lu", "exit(0)"),
    ("memory/list_reset.lu", "exit(0)"),
    ("memory/raw_field_store.lu", "exit(0)"),
    ("memory/raw_field_store_compound.lu", "exit(0)"),
    ("memory/raw_field_store_nested.lu", "exit(0)"),
    ("memory/raw_field_store_packed.lu", "exit(0)"),
    ("memory/raw_lshr_top_bits.lu", "exit(0)"),
    ("memory/raw_store_call_writes.lu", "exit(0)"),
    (
        "memory/raw_ub_misaligned_repr_c_field_store.lu",
        "ub(mem.ub)",
    ),
    ("memory/read_lend_frame.lu", "exit(0)"),
    ("memory/read_lend_value_semantics.lu", "exit(0)"),
    ("memory/read_param_field_rebound.lu", "trap(use-after-move)"),
    ("memory/read_param_indexed_caller.lu", "exit(0)"),
    ("memory/region_copy_index_store.lu", "trap(region-fault)"),
    ("memory/region_copy_shares_str.lu", "exit(0)"),
    ("memory/region_copyout_binding.lu", "trap(region-fault)"),
    ("memory/region_copyout_closure.lu", "trap(region-fault)"),
    ("memory/region_copyout_exits.lu", "exit(0)"),
    ("memory/region_copyout_handle.lu", "trap(region-fault)"),
    ("memory/region_copyout_loop.lu", "exit(0)"),
    ("memory/region_copyout_map.lu", "exit(0)"),
    ("memory/region_copyout_return.lu", "trap(region-fault)"),
    ("memory/region_copyout_struct.lu", "exit(0)"),
    ("memory/region_kept_arg_closure.lu", "trap(region-fault)"),
    ("memory/region_kept_arg_field.lu", "trap(region-fault)"),
    ("memory/region_kept_arg_generic.lu", "trap(region-fault)"),
    ("memory/region_kept_arg_legal.lu", "exit(0)"),
    ("memory/region_kept_arg_map.lu", "trap(region-fault)"),
    ("memory/region_kept_arg_method.lu", "trap(region-fault)"),
    (
        "memory/region_kept_arg_module/main.lu",
        "trap(region-fault)",
    ),
    (
        "memory/region_kept_arg_read_struct.lu",
        "trap(region-fault)",
    ),
    ("memory/region_kept_arg_recv.lu", "trap(region-fault)"),
    ("memory/region_kept_arg_take.lu", "trap(region-fault)"),
    ("memory/region_kept_arg_two_mut.lu", "trap(region-fault)"),
    ("memory/region_kept_result_method.lu", "trap(region-fault)"),
    ("memory/region_kept_result_read.lu", "trap(region-fault)"),
    ("memory/region_net_read_charged.lu", "exit(0)"),
    ("memory/region_net_read_return.lu", "exit(0)"),
    ("memory/region_os_cwd_charged.lu", "exit(0)"),
    ("memory/region_os_cwd_return.lu", "trap(region-fault)"),
    ("memory/region_outer_write_call.lu", "exit(0)"),
    (
        "memory/region_outer_write_call_refused.lu",
        "trap(region-fault)",
    ),
    ("memory/region_outer_write_charged.lu", "exit(0)"),
    ("memory/region_outer_write_field.lu", "exit(0)"),
    ("memory/region_outer_write_index.lu", "exit(0)"),
    ("memory/region_outer_write_map.lu", "exit(0)"),
    ("memory/region_outer_write_refused.lu", "exit(0)"),
    (
        "memory/region_outer_write_refused_field.lu",
        "trap(region-fault)",
    ),
    ("memory/region_outer_write_reset.lu", "exit(0)"),
    ("memory/region_outer_write_scalar.lu", "exit(0)"),
    ("memory/region_outer_write_str_push.lu", "exit(0)"),
    ("memory/region_outer_write_struct.lu", "exit(0)"),
    ("memory/region_scalar_freeze.lu", "exit(0)"),
    ("memory/region_scalar_list_mut.lu", "exit(0)"),
    ("memory/region_scalar_list_store.lu", "exit(0)"),
    ("memory/region_scalar_mut.lu", "exit(0)"),
    ("memory/region_scalar_store.lu", "exit(0)"),
    ("memory/region_scalar_str_escape.lu", "trap(region-fault)"),
    ("memory/region_scalar_value.lu", "exit(0)"),
    (
        "memory/region_str_call_block_value.lu",
        "trap(region-fault)",
    ),
    ("memory/region_str_call_held.lu", "trap(region-fault)"),
    ("memory/region_str_call_index_store.lu", "exit(0)"),
    ("memory/region_str_call_inside.lu", "exit(0)"),
    ("memory/region_str_call_static.lu", "exit(0)"),
    ("memory/region_str_call_view.lu", "trap(region-fault)"),
    ("memory/region_str_elem_call_held.lu", "trap(region-fault)"),
    ("memory/static_qualified/main.lu", "exit(0)"),
    ("memory/static_qualified_let/main.lu", "exit(0)"),
    ("memory/static_qualified_var/main.lu", "exit(0)"),
    ("memory/static_var_call_deep.lu", "exit(0)"),
    ("memory/static_var_call_writes.lu", "exit(0)"),
    ("memory/static_wrapping.lu", "exit(0)"),
    ("os/chdir_relative.lu", "exit(0)"),
    // a5378e3f: these programs handle the Windows host's unsupported
    // error rows and finish normally. On Unix the interpreter declines
    // os_uid / os_signal_realtime by name instead; cwd_r41 pins both
    // postures, including the reason, rather than treating one as a skip.
    #[cfg(windows)]
    ("os/ids_read.lu", "exit(0)"),
    #[cfg(windows)]
    ("os/signal_reserved_rows.lu", "exit(0)"),
    ("os/env_unset.lu", "exit(0)"),
    ("os/exec_rows.lu", "exit(0)"),
    ("os/group_rows.lu", "exit(0)"),
    ("os/ids_rows.lu", "exit(0)"),
    ("os/job_poll_rows.lu", "exit(0)"),
    ("os/job_rows.lu", "exit(0)"),
    ("os/pipe_round_trip.lu", "exit(0)"),
    ("os/signal_one_rows.lu", "exit(0)"),
    ("os/signal_shell_rows.lu", "exit(0)"),
    ("os/spawn_fds_rows.lu", "exit(0)"),
    ("os/term_editor_rows.lu", "exit(0)"),
    ("rows/ctor_arg_qualified/main.lu", "exit(0)"),
    ("rows/row_member_handled.lu", "exit(0)"),
    ("rows/row_union_payloads.lu", "exit(0)"),
    ("typecheck/closure_captured_closure/main.lu", "exit(0)"),
    ("typecheck/closure_entry_to_module/main.lu", "exit(0)"),
    ("typecheck/closure_inlined_one_liner/main.lu", "exit(0)"),
    ("typecheck/enum_union_three.lu", "exit(0)"),
    ("typecheck/enum_union_tree.lu", "exit(0)"),
    ("typecheck/enum_union_two.lu", "exit(0)"),
    ("typecheck/fn_never_extern.lu", "exit(0)"),
    ("typecheck/fn_never_handler_arm.lu", "exit(0)"),
    ("typecheck/fn_never_trap.lu", "trap(assert)"),
    ("typecheck/fn_value_two_file_module/main.lu", "exit(0)"),
    ("typecheck/int_not_byte.lu", "exit(0)"),
    ("typecheck/int_not_mask.lu", "exit(0)"),
    ("typecheck/int_not_signed.lu", "exit(0)"),
    ("typecheck/int_shift_value.lu", "exit(0)"),
    ("typecheck/int_truth_signed_print.lu", "exit(0)"),
    ("typecheck/int_truth_u64_arith.lu", "exit(0)"),
    ("typecheck/int_truth_u64_cast.lu", "exit(0)"),
    ("typecheck/int_truth_u64_not.lu", "exit(0)"),
    ("typecheck/int_truth_unsigned_print.lu", "exit(0)"),
    ("typecheck/int_truth_wrap_div_signed.lu", "exit(0)"),
    ("typecheck/int_truth_wrap_div_unsigned.lu", "exit(0)"),
    ("typecheck/int_truth_wrap_mul_wide.lu", "exit(0)"),
    ("typecheck/int_truth_wrap_neg.lu", "exit(0)"),
    ("typecheck/int_truth_wrap_signed.lu", "exit(0)"),
    ("typecheck/int_truth_wrap_unsigned.lu", "exit(0)"),
    ("typecheck/numlit_radix.lu", "exit(0)"),
    ("typecheck/numlit_wrapping_countdown.lu", "exit(0)"),
    ("typecheck/straight_line_as_char.lu", "exit(0)"),
    ("typecheck/straight_line_as_narrow.lu", "exit(0)"),
    ("typecheck/straight_line_as_sign.lu", "exit(0)"),
    ("typecheck/straight_line_shl_assign.lu", "exit(0)"),
    ("typecheck/straight_line_shl_const.lu", "exit(0)"),
    ("typecheck/straight_line_shr_var.lu", "exit(0)"),
    ("typecheck/straight_line_str_eq.lu", "exit(0)"),
    ("typecheck/straight_line_str_order.lu", "exit(0)"),
    ("typecheck/straight_line_wrap_div.lu", "exit(0)"),
    ("typecheck/straight_line_wrap_rem.lu", "exit(0)"),
    // #312's b16353e8 re-vendor: thirteen of the fourteen new files reach
    // `run` (`rows/else_fallback_range_refused.lu` is `pass` at resolve).
    // wolf-lang#940's two `mut` relays and wolf-lang#998's (wolf-lang#948) four
    // `push(copy …)` repairs, its two refusals the block's free answers
    // (E1010's dynamic counterpart), and s266/s268's rows.
    ("memory/mut_param_replaced.lu", "exit(0)"),
    ("memory/mut_relay_push.lu", "exit(0)"),
    ("memory/region_outer_write_push_copy_control.lu", "exit(0)"),
    ("memory/region_outer_write_push_copy_over.lu", "exit(0)"),
    ("memory/region_outer_write_push_copy_under.lu", "exit(0)"),
    (
        "memory/region_outer_write_push_heap.lu",
        "trap(region-fault)",
    ),
    (
        "memory/region_outer_write_push_heap_call.lu",
        "trap(region-fault)",
    ),
    // wolf-interp#310, the corpus witnesses. A `copy` at a container store
    // through a `mut` parameter is made in the container's own region
    // (`[mem.region.outer-write]`'s clean store), so yew's allocator runs;
    // a plain push copies its element in the AMBIENT region
    // (`[mem.region.edge.elem]`), the block, so the outer list keeps a
    // header the block frees and the read after it faults (E1010's
    // dynamic counterpart). lupin 0.1.58 trapped the first and ran the
    // second to exit 0.
    ("memory/region_outer_write_push_copy_call.lu", "exit(0)"),
    (
        "memory/region_outer_write_push_plain_copy.lu",
        "trap(region-fault)",
    ),
    // wolf-interp#295 (wolf-lang#904): `env_arg0` and `env_args_bytes` resolve, and
    // with no `--argv-hex` argv is absent, the checked machine's default.
    ("os/arg0.lu", "exit(0)"),
    ("os/args_bytes.lu", "exit(0)"),
    // wolf-interp#277 (wolf-lang#847): the core-limit calls' shape rows, then the
    // reader and a set to the limit as it is.
    ("os/core_limit_rows.lu", "exit(0)"),
    ("rows/else_fallback_bound_slice.lu", "exit(0)"),
    ("rows/else_fallback_paren_slice.lu", "exit(0)"),
    ("rows/mixed_payload_display.lu", "exit(0)"),
    ("typecheck/enum_str_bare_choice.lu", "exit(0)"),
    // 5f1f1c94: new rows that reach run, including the explicit forward pin.
    ("memory/list_reset_reuse_ledger.lu", "exit(0)"),
    ("memory/map_pairs_walk_snapshot.lu", "exit(0)"),
    ("memory/map_pairs_walk_view.lu", "exit(0)"),
    ("fs/open_directory.lu", "exit(0)"),
    ("fs/mode_fd.lu", "exit(0)"),
    ("os/term_lf_rows.lu", "exit(0)"),
    #[cfg(windows)]
    ("fs/at_rows.lu", "exit(0)"),
    #[cfg(windows)]
    ("fs/mkdir_at.lu", "exit(0)"),
    #[cfg(windows)]
    ("fs/symlink_at.lu", "exit(0)"),
    #[cfg(windows)]
    ("fs/link_at.lu", "exit(0)"),
    #[cfg(windows)]
    ("os/chroot_rows.lu", "exit(0)"),
    #[cfg(windows)]
    ("os/priority_rows.lu", "exit(0)"),
    // Pool places and accessors: five accepted programs now execute, and
    // distinct runtime handles are distinguishable in this dynamic machine.
    // The latter remains conservatism against the corpus's static E1002.
    ("memory/elem_header_methods_after_move_pool.lu", "exit(0)"),
    ("memory/elem_pool_handle_revive.lu", "exit(0)"),
    ("memory/elem_pool_handles_one_place.lu", "exit(0)"),
    ("memory/pool_place_write.lu", "exit(0)"),
    ("memory/store_rhs_first_pool.lu", "exit(0)"),
    ("memory/pool_accessors.lu", "exit(0)"),
    #[cfg(windows)]
    ("os/signal_action_rows.lu", "exit(0)"),
    // -- 44dc409d: what of its 303 files reaches `run`, in path order, and
    // `elem_loop_induction_written_mut.lu`, back with DIV-2026-029 retired.
    // Eight are filed as DIV-2026-030 to -033; the rest match, trap where the
    // compiler refuses, or run where it refuses (conservatism).
    ("comptime/float_bits_const.lu", "exit(0)"),
    ("comptime/wrapping_fold_edges.lu", "exit(0)"),
    ("conc/chan_bytes_after_join.lu", "exit(0)"),
    ("conc/chan_region_after_join.lu", "exit(0)"),
    ("conc/float_bits_tasks.lu", "exit(0)"),
    ("conc/select_arm_lowercase_binds.lu", "exit(0)"),
    ("grammar/if_errors.lu", "exit(0)"),
    ("grammar/if_let_chain.lu", "exit(0)"),
    ("grammar/if_shadow_destructure.lu", "exit(0)"),
    ("grammar/if_var.lu", "exit(0)"),
    ("grammar/match_nested_bare_variant.lu", "exit(0)"),
    ("grammar/match_nested_bare_variant_deep.lu", "exit(0)"),
    ("grammar/match_nested_bare_variant_fields.lu", "exit(0)"),
    ("grammar/match_nested_bare_variant_guard.lu", "exit(0)"),
    ("grammar/match_nested_bare_variant_or.lu", "exit(0)"),
    ("grammar/match_nested_name_binds.lu", "exit(0)"),
    ("grammar/match_nested_qualified_variant.lu", "exit(0)"),
    ("grammar/match_nested_struct_field_variant.lu", "exit(0)"),
    ("grammar/while_header_jumps.lu", "exit(0)"),
    ("grammar/while_rebind.lu", "exit(0)"),
    ("lints/binder_variant_controls.lu", "exit(0)"),
    ("lints/binder_variant_else.lu", "exit(0)"),
    ("lints/binder_variant_for.lu", "exit(0)"),
    ("lints/binder_variant_imported/main.lu", "exit(0)"),
    ("lints/binder_variant_let.lu", "exit(0)"),
    ("lints/binder_variant_lowercase.lu", "exit(0)"),
    ("lints/shadow_float_bits.lu", "exit(0)"),
    ("lints/shadow_mul_wide.lu", "exit(0)"),
    ("lints/zip_own.lu", "exit(0)"),
    ("memory/c_block_outlives_region.lu", "exit(0)"),
    ("memory/c_block_read_after_free.lu", "ub(mem.ub)"),
    ("memory/closure_capture_fallible_answer.lu", "exit(0)"),
    ("memory/closure_capture_fallible_error.lu", "exit(0)"),
    ("memory/closure_capture_fallible_return.lu", "exit(0)"),
    ("memory/closure_capture_own_value.lu", "exit(0)"),
    ("memory/closure_capture_return.lu", "exit(0)"),
    ("memory/closure_param_escape.lu", "exit(0)"),
    ("memory/closure_param_escape_return.lu", "exit(0)"),
    ("memory/closure_param_read_legal.lu", "exit(0)"),
    ("memory/closure_param_write_holder.lu", "exit(0)"),
    ("memory/copy_enum_payload.lu", "exit(0)"),
    (
        "memory/elem_loop_induction_written_mut.lu",
        "trap(exclusivity)",
    ),
    ("memory/fmt_region_value.lu", "exit(0)"),
    ("memory/for_binding_elem_move.lu", "exit(0)"),
    ("memory/for_binding_lend.lu", "exit(0)"),
    ("memory/for_binding_let_move.lu", "exit(0)"),
    ("memory/for_binding_outer_assign.lu", "exit(0)"),
    ("memory/for_binding_return_mut.lu", "exit(0)"),
    ("memory/for_binding_store.lu", "exit(0)"),
    ("memory/for_binding_store_arm.lu", "exit(0)"),
    ("memory/for_binding_store_field.lu", "exit(0)"),
    ("memory/for_binding_store_map.lu", "exit(0)"),
    ("memory/for_binding_store_nested.lu", "exit(0)"),
    ("memory/for_binding_store_read.lu", "exit(0)"),
    ("memory/for_binding_store_tuple.lu", "exit(0)"),
    ("memory/for_binding_struct_init.lu", "exit(0)"),
    ("memory/for_binding_take_arg.lu", "exit(0)"),
    ("memory/for_binding_var_lend.lu", "exit(0)"),
    ("memory/list_copy_within.lu", "exit(0)"),
    ("memory/list_copy_within_bounds_end.lu", "trap(bounds)"),
    ("memory/list_copy_within_bounds_negative.lu", "trap(bounds)"),
    ("memory/list_copy_within_bounds_reversed.lu", "trap(bounds)"),
    ("memory/list_copy_within_bounds_to.lu", "trap(bounds)"),
    ("memory/list_copy_within_iter.lu", "trap(exclusivity)"),
    ("memory/list_copy_within_moved.lu", "trap(use-after-move)"),
    ("memory/list_copy_within_origin.lu", "exit(0)"),
    ("memory/list_copy_within_region.lu", "exit(0)"),
    ("memory/list_copy_within_struct.lu", "exit(0)"),
    ("memory/list_read_answers_own_value.lu", "exit(0)"),
    ("memory/list_slice_copies_elements.lu", "exit(0)"),
    ("memory/list_slice_endpoint_grows.lu", "trap(bounds)"),
    ("memory/list_slice_endpoint_open.lu", "exit(0)"),
    ("memory/list_slice_endpoint_shrinks.lu", "exit(0)"),
    ("memory/map_pairs_answer_own_value.lu", "exit(0)"),
    ("memory/map_trait_override_dyn.lu", "exit(0)"),
    ("memory/map_trait_override_method.lu", "exit(0)"),
    ("memory/map_trait_override_method_deferred.lu", "exit(0)"),
    ("memory/map_trait_override_operator.lu", "exit(0)"),
    ("memory/map_trait_override_operator_deferred.lu", "exit(0)"),
    ("memory/map_trait_override_qualified.lu", "exit(0)"),
    ("memory/map_trait_override_qualified_deferred.lu", "exit(0)"),
    (
        "memory/match_binding_still_moves.lu",
        "trap(use-after-move)",
    ),
    (
        "memory/match_nullary_arm_outer_move.lu",
        "trap(use-after-move)",
    ),
    ("memory/match_nullary_arm_reads_scrutinee.lu", "exit(0)"),
    ("memory/match_wildcard_reads_scrutinee.lu", "exit(0)"),
    ("memory/pool_init_copies_value.lu", "exit(0)"),
    ("memory/push_fresh_only.lu", "exit(0)"),
    ("memory/read_lend_later_arg_claim.lu", "trap(exclusivity)"),
    ("memory/read_lend_later_arg_defer_exit.lu", "exit(0)"),
    ("memory/read_lend_later_arg_legal.lu", "trap(exclusivity)"),
    (
        "memory/read_lend_later_arg_own_defer_claim.lu",
        "trap(exclusivity)",
    ),
    (
        "memory/read_lend_value_and_mut_same_place.lu",
        "trap(exclusivity)",
    ),
    ("memory/read_param_else_copy_answer.lu", "exit(0)"),
    ("memory/read_param_escape_else_handler.lu", "exit(0)"),
    ("memory/read_param_escape_else_ok.lu", "exit(0)"),
    ("memory/read_param_escape_match_temp.lu", "exit(0)"),
    ("memory/read_param_escape_pattern.lu", "exit(0)"),
    ("memory/read_param_match_binding_legal.lu", "exit(0)"),
    ("memory/read_param_match_binding_write.lu", "exit(0)"),
    ("memory/read_param_match_temp_legal.lu", "exit(0)"),
    ("memory/read_param_pattern_legal.lu", "exit(0)"),
    ("memory/read_param_pattern_write.lu", "exit(0)"),
    ("memory/region_else_handler_escape.lu", "trap(region-fault)"),
    ("memory/region_else_handler_legal.lu", "exit(0)"),
    ("memory/region_env_get_cap_trap.lu", "exit(3)"),
    ("memory/region_env_get_charged.lu", "exit(0)"),
    ("memory/region_env_get_return.lu", "exit(0)"),
    ("memory/region_env_get_store.lu", "exit(0)"),
    (
        "memory/region_fs_read_text_cap_trap.lu",
        "trap(alloc-contract)",
    ),
    ("memory/region_fs_read_text_charged.lu", "exit(0)"),
    ("memory/region_fs_read_text_return.lu", "exit(0)"),
    ("memory/region_fs_read_text_store.lu", "exit(0)"),
    ("memory/region_handler_nullary_arm.lu", "exit(0)"),
    ("memory/region_host_name_declared.lu", "exit(0)"),
    ("memory/region_host_name_view_env.lu", "trap(region-fault)"),
    ("memory/region_host_name_view_file.lu", "trap(region-fault)"),
    ("memory/region_host_name_view_utf8.lu", "trap(region-fault)"),
    ("memory/region_host_text_kept.lu", "exit(0)"),
    (
        "memory/region_host_text_lifetimes.lu",
        "trap(alloc-contract)",
    ),
    ("memory/region_match_temp_escape.lu", "trap(region-fault)"),
    ("memory/region_match_temp_legal.lu", "exit(0)"),
    ("memory/region_os_hostname_charged.lu", "exit(0)"),
    // Windows answers `os_hostname` with its `unsupported` row, so what leaves
    // the region there is the literal "?" (tests/hostname_mirror.rs).
    #[cfg(not(windows))]
    ("memory/region_os_hostname_return.lu", "trap(region-fault)"),
    #[cfg(windows)]
    ("memory/region_os_hostname_return.lu", "exit(0)"),
    ("memory/region_os_term_pty_name_return.lu", "exit(0)"),
    ("memory/region_try_payload_bound.lu", "trap(region-fault)"),
    ("memory/region_try_payload_escape.lu", "trap(region-fault)"),
    ("memory/region_try_payload_literal.lu", "exit(0)"),
    ("memory/region_try_payload_okheap.lu", "trap(region-fault)"),
    ("memory/region_try_payload_okheap_literal.lu", "exit(0)"),
    ("memory/region_try_payload_outside.lu", "exit(0)"),
    ("memory/release_range_join_literal.lu", "exit(0)"),
    ("memory/release_range_map_get.lu", "exit(0)"),
    ("memory/release_range_map_walk.lu", "exit(0)"),
    ("memory/release_range_read_far.lu", "trap(bounds)"),
    ("memory/release_range_read_past_end.lu", "trap(bounds)"),
    ("memory/release_range_slot_field.lu", "exit(0)"),
    ("methods/ord_bound_list_elems.lu", "exit(0)"),
    ("os/hostname_rows.lu", "exit(0)"),
    ("os/pty_rows.lu", "exit(0)"),
    // Each holds Windows to its `unsupported` rows; on Unix this machine
    // refuses the first wait and the forged-source spawn by name.
    #[cfg(windows)]
    ("os/ready_rows.lu", "exit(0)"),
    #[cfg(windows)]
    ("os/session_rows.lu", "exit(0)"),
    ("os/spawn_fds_socket_rows.lu", "trap(overflow)"),
    ("resolve/enum_variant_case_distinct.lu", "exit(2)"),
    ("rows/error_alias_union_own_after.lu", "exit(1)"),
    ("rows/field_plain_value.lu", "exit(0)"),
    ("rows/field_plain_value_assign.lu", "exit(0)"),
    ("rows/field_plain_value_init.lu", "exit(0)"),
    ("rows/field_plain_value_mismatch.lu", "exit(0)"),
    ("rows/field_raw_call.lu", "exit(0)"),
    ("rows/field_row_value_control.lu", "exit(0)"),
    ("rows/match_literal_pattern_edges.lu", "exit(0)"),
    ("rows/match_row_nested_bare_variant.lu", "exit(0)"),
    ("strings/float_nonfinite_text.lu", "exit(0)"),
    ("strings/interp_hole_fallible_call.lu", "exit(0)"),
    ("traits/dispatch_nested_call_arg.lu", "exit(0)"),
    ("typecheck/cast_f32_narrow_in_range.lu", "exit(0)"),
    ("typecheck/cast_float_i16_nan.lu", "trap(overflow)"),
    ("typecheck/cast_float_i8_under.lu", "trap(overflow)"),
    ("typecheck/cast_float_narrow_in_range.lu", "exit(0)"),
    ("typecheck/cast_float_u16_negative.lu", "trap(overflow)"),
    ("typecheck/cast_float_u8_over.lu", "trap(overflow)"),
    ("typecheck/closure_param_mut_assign.lu", "exit(0)"),
    ("typecheck/closure_param_read_assign.lu", "exit(2)"),
    ("typecheck/closure_returned_call.lu", "exit(0)"),
    ("typecheck/float_bits_f32.lu", "exit(0)"),
    ("typecheck/float_bits_literals.lu", "exit(0)"),
    ("typecheck/float_bits_minus.lu", "exit(0)"),
    ("typecheck/float_bits_moves.lu", "exit(0)"),
    ("typecheck/float_bits_pool.lu", "exit(0)"),
    ("typecheck/float_bits_round_trip.lu", "exit(0)"),
    ("typecheck/float_bits_values.lu", "exit(0)"),
    ("typecheck/float_from_bits_values.lu", "exit(0)"),
    ("typecheck/float_nan_arithmetic.lu", "exit(0)"),
    ("typecheck/let_group_shadow.lu", "exit(2)"),
    ("typecheck/let_lend_mut_legal.lu", "exit(0)"),
    ("typecheck/map_trait_default_dyn.lu", "exit(0)"),
    ("typecheck/map_trait_default_method.lu", "exit(0)"),
    ("typecheck/map_trait_default_method_deferred.lu", "exit(0)"),
    ("typecheck/map_trait_default_operator.lu", "exit(0)"),
    (
        "typecheck/map_trait_default_operator_deferred.lu",
        "exit(0)",
    ),
    ("typecheck/map_trait_default_qualified.lu", "exit(0)"),
    (
        "typecheck/map_trait_default_qualified_deferred.lu",
        "exit(0)",
    ),
    ("typecheck/match_binding_var_shadow.lu", "exit(4)"),
    ("typecheck/min_evaluates_once.lu", "exit(0)"),
    ("typecheck/min_literal_fit.lu", "exit(0)"),
    ("typecheck/min_mixed_types.lu", "exit(0)"),
    ("typecheck/min_one_argument.lu", "exit(0)"),
    ("typecheck/min_signed.lu", "exit(0)"),
    ("typecheck/min_three_arguments.lu", "exit(0)"),
    ("typecheck/min_unsigned.lu", "exit(0)"),
    ("typecheck/nullary_arm_var_assign.lu", "exit(9)"),
    (
        "typecheck/numlit_binding_literal_product.lu",
        "trap(overflow)",
    ),
    (
        "typecheck/numlit_binding_literal_product_compare.lu",
        "trap(overflow)",
    ),
    ("typecheck/numlit_binding_literal_term_fits.lu", "exit(0)"),
    (
        "typecheck/numlit_binding_literal_term_min.lu",
        "trap(overflow)",
    ),
    ("typecheck/numlit_pattern_default.lu", "trap(overflow)"),
    ("typecheck/numlit_pattern_edges.lu", "trap(overflow)"),
    ("typecheck/numlit_pattern_positions.lu", "trap(overflow)"),
    ("typecheck/numlit_pattern_range.lu", "trap(overflow)"),
    ("typecheck/numlit_pattern_wraps.lu", "trap(overflow)"),
    ("typecheck/or_pattern_binds.lu", "exit(3)"),
    ("typecheck/or_pattern_binds_at.lu", "exit(21)"),
    ("typecheck/or_pattern_binds_nested.lu", "exit(3)"),
    ("typecheck/pattern_variant_tests_twice.lu", "exit(4)"),
    ("typecheck/rec_growing_controls.lu", "exit(7)"),
    ("typecheck/rec_grows_its_argument.lu", "exit(0)"),
    ("typecheck/rec_grows_many_ways.lu", "exit(0)"),
    ("typecheck/rec_through_containers.lu", "exit(6)"),
    // wolf-lang#1666: both halves of a product, once this machine had them.
    ("comptime/mul_wide_const.lu", "exit(0)"),
    ("memory/region_mul_wide_free.lu", "exit(0)"),
    ("typecheck/mul_wide_halves.lu", "exit(0)"),
    ("typecheck/mul_wide_literals.lu", "exit(0)"),
    ("typecheck/mul_wide_values.lu", "exit(0)"),
];

// (#189's `RULED_AHEAD_OF_PIN` stood here: `comptime.lu`, whose `#[noalloc]`
// the closed attribute set refuses E0817, and, on an aarch64 host, `ffi.lu`,
// whose x86_64-gated asm was dropped so the row ran to `exit(1)`. The
// 8e36bc1a pin (r28) carries wolf-lang e951afbb, which drops the attribute
// and gives the asm its aarch64 twin: `comptime.lu` stops at resolve as
// out of scope (a `comptime fn`), and `ffi.lu` keeps one asm on every host
// and declines it by name. Both waivers retired by name, when
// `rows_ruled_ahead_of_the_pin_still_part` went red.)

#[test]
fn no_corpus_file_mismatches_its_expectation() {
    // A mismatch that has been triaged and filed in `docs/divergence-log.md`
    // (mirrored by `differ::FILED_DIVERGENCES`) is a *known* disagreement:
    // still visible in every differential report, no longer re-asserted here.
    // The waiver dies with the filing — resolve the entry and this test
    // resumes gating the file.
    let mismatches: Vec<String> = entries()
        .iter()
        .filter(|entry| entry.judgement.is_mismatch())
        .filter(|entry| wolf_interp::differ::filed(&entry.path).is_none())
        .map(|entry| format!("  {}: {}", entry.path, entry.judgement))
        .collect();
    assert!(
        mismatches.is_empty(),
        "the corpus and this implementation disagree. `[proto.cmp.triage]`: the spec document \
         is the defendant first — triage each of these, do NOT edit the corpus:\n{}",
        mismatches.join("\n")
    );
}

#[test]
fn w0316_stops_at_the_package_root_and_not_at_the_filesystem_s() {
    // The W0316 walk asks "does this module import one of its own ancestor
    // MODULES", and modules stop at the entry's directory. It used to stop
    // only when a candidate WAS the entry root, which never happens for a
    // scope file sitting directly in it — so the walk climbed the whole
    // filesystem path looking for a directory named like the `use` target.
    //
    // GitHub's runner found it before any test did:
    // `conc/proc_cross_module/main.lu` says `use work`, the runner checks
    // this repository out under `/home/runner/work/wolf-interp/…`, and the
    // corpus file warned W0316 on CI and on no developer's machine. A lint
    // whose answer depends on where the checkout lives is not an observation
    // of the program. Reproduced here by BUILDING that path shape.
    let base = std::env::temp_dir().join("lupin-is35-w0316").join("work");
    let pkg = base.join("pkg");
    std::fs::create_dir_all(pkg.join("work")).expect("scratch tree");
    std::fs::write(
        pkg.join("work/work.lu"),
        b"//! member: true

pub fn n() -> int { 7 }
",
    )
    .expect("writable");
    let entry = pkg.join("main.lu");
    let source: &[u8] = b"use work

fn main() -> !int { work.n() - 7 }
";
    std::fs::write(&entry, source).expect("writable");

    let (record, _) = wolf_interp::observe_record(&entry, source, None);
    assert_eq!(record.verdict, Verdict::Exit(0));
    let warnings = record.warnings.expect("the analyses ran");
    assert!(
        warnings.iter().all(|w| w.code != "W0316"),
        "an ancestor of the CHECKOUT is not an ancestor module: {warnings:?}"
    );

    // And the real shape still warns, so the fix narrowed the walk rather
    // than disabling it: `lints/ancestor_import/` has a leaf importing the
    // `outer` module it lives under, and that is W0316 at the `use` target's
    // own ident.
    let root = corpus_root();
    let full = root.join("lints/ancestor_import/main.lu");
    let source = std::fs::read(&full).expect("readable");
    let (record, _) = wolf_interp::observe_record(&full, &source, None);
    let warnings = record.warnings.expect("the analyses ran");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].code, "W0316");
    assert_eq!(warnings[0].span, [92, 97]);
}

/// Rows whose `warns:` ledger this machine's lint is KNOWN to disagree with,
/// by exactly one code, each with its filing. A waived row must still
/// disagree by that code and nothing else — a fixed lint
/// that leaves its waiver behind fails the test below, so the waiver retires
/// the round it stops being true (the wolf-lang#177 lesson in this shape).
///
/// Empty since #158. The ec56a08f pin (r24) brought wolf-lang#467's
/// `mut_param_moveout_{whole,elem,field,map}.lu`, waived here for W1002
/// (wolffe-lang/wolf-interp#155): the body moves the `mut` parameter out,
/// the compiler reports E1001 and stands W1002 down, and this machine's lint
/// said "never written". #158 taught the lint that a move reaching a return
/// unused is the write, and the four rows left this table in the same change.
const WARNS_FILED: &[(&str, &str, &str)] = &[];

#[test]
fn the_warns_ledger_is_enforced_for_the_analyses_this_machine_runs() {
    // `warns:` is the exact set of warning codes an entry is expected to
    // produce; its absence is the empty set (a file with no `warns:` must be
    // warning-clean). An implementation enforces the directive only for the
    // analyses it actually runs — `[proto.cmp.warn]`'s honest-absent rule
    // makes a missing analysis a scope gap, never a divergence — so both
    // sides of the comparison are filtered to `lint::IMPLEMENTED` here.
    let implemented: std::collections::BTreeSet<&str> =
        wolf_interp::lint::IMPLEMENTED.iter().copied().collect();
    // #339: a code this machine runs for one half only (`lint::PARTIAL`) is
    // enforced one way — never observed where the ledger lacks it.
    let partial: std::collections::BTreeSet<&str> =
        wolf_interp::lint::PARTIAL.iter().copied().collect();
    let mut problems = Vec::new();
    let entries = entries();
    for entry in &entries {
        let Some(warnings) = &entry.warnings else {
            // The analyses never ran (the program did not load) — nothing
            // to enforce, honestly.
            continue;
        };
        let expected: std::collections::BTreeSet<&str> = entry
            .directives
            .warns
            .iter()
            .map(String::as_str)
            .filter(|code| implemented.contains(code))
            .collect();
        let observed: std::collections::BTreeSet<&str> = warnings
            .iter()
            .map(|warning| warning.code.as_str())
            .filter(|code| implemented.contains(code))
            .collect();
        let unledgered: Vec<&str> = warnings
            .iter()
            .map(|warning| warning.code.as_str())
            .filter(|code| partial.contains(code))
            .filter(|code| !entry.directives.warns.iter().any(|w| w == code))
            .collect();
        if !unledgered.is_empty() {
            problems.push(format!(
                "  {}: observed {unledgered:?}, which the ledger {:?} does not declare",
                entry.path, entry.directives.warns
            ));
        }
        let differs: std::collections::BTreeSet<&str> =
            expected.symmetric_difference(&observed).copied().collect();
        match WARNS_FILED.iter().find(|(path, ..)| *path == entry.path) {
            None if !differs.is_empty() => problems.push(format!(
                "  {}: warns ledger {expected:?}, observed {observed:?}",
                entry.path
            )),
            Some((_, code, issue)) if differs != std::collections::BTreeSet::from([*code]) => {
                problems.push(format!(
                    "  {}: waived for {code} ({issue}), but the ledger {expected:?} and \
                     the lint {observed:?} no longer differ by exactly that — retire or \
                     re-file the waiver",
                    entry.path
                ))
            }
            _ => {}
        }
    }
    for (path, _, issue) in WARNS_FILED {
        assert!(
            entries.iter().any(|entry| entry.path == *path),
            "{path} is waived for {issue} and is not in the corpus"
        );
    }
    assert!(
        problems.is_empty(),
        "the corpus `warns:` ledgers and this machine's lint pass disagree over the \
         implemented codes:\n{}",
        problems.join("\n")
    );
}

#[test]
fn the_run_ledger_is_exactly_what_reaches_run() {
    let observed: BTreeMap<String, String> = entries()
        .into_iter()
        .filter(|entry| entry.phase == Phase::Run)
        .map(|entry| (entry.path, entry.verdict.to_string()))
        .collect();
    let expected: BTreeMap<String, String> = RUN_LEDGER
        .iter()
        .map(|(path, verdict)| ((*path).to_owned(), (*verdict).to_owned()))
        .collect();

    let gained: Vec<&String> = observed
        .keys()
        .filter(|k| !expected.contains_key(*k))
        .collect();
    let lost: Vec<&String> = expected
        .keys()
        .filter(|k| !observed.contains_key(*k))
        .collect();
    assert!(
        gained.is_empty() && lost.is_empty(),
        "the set of files reaching `run` moved.\n  newly running (progress — add them): {gained:?}\
         \n  no longer running (regression): {lost:?}"
    );
    assert_eq!(observed, expected, "a file's run outcome changed");
}

#[test]
fn the_four_seed_files_are_accounted_for() {
    // The sprint's corpus-coverage target names `hello.lu`, `errors.lu`,
    // `overflow.lu`, `strings.lu`. Two run; two do not, and the reason is
    // recorded here rather than left as an absence.
    let by_path: BTreeMap<String, Entry> = entries()
        .into_iter()
        .map(|entry| (entry.path.clone(), entry))
        .collect();

    let hello = &by_path["hello.lu"];
    assert_eq!(hello.verdict, Verdict::Exit(0));
    assert_eq!(hello.stdout, "hello, wolf\n");
    assert!(matches!(hello.judgement, Judgement::Match(_)));

    let overflow = &by_path["overflow.lu"];
    assert_eq!(overflow.verdict, Verdict::Trap(TrapKind::Overflow));

    // `errors.lu` and `strings.lu` need std surface that no pinned document
    // specifies (`acquire`/`release`/`Resource.text`; `re"…"` literals and
    // `^n` from-end indexing). Declining is the honest answer — see the
    // `builtin` module's two rules — and the reason travels on `x-unsupported`.
    for name in ["errors.lu", "strings.lu"] {
        let entry = &by_path[name];
        assert_eq!(entry.verdict, Verdict::Unsupported, "{name}");
        assert_eq!(entry.phase, Phase::Resolve, "{name}");
        assert!(
            matches!(entry.judgement, Judgement::OutOfScope(_)),
            "{name}"
        );
    }
}

#[test]
fn every_run_expectation_this_machine_reaches_is_met_exactly() {
    // The narrow claim, stated separately from the broad one: for every corpus
    // file whose `check:` is a *run* expectation and which this machine
    // evaluated, the termination and the output agree.
    let mut checked = 0usize;
    for entry in entries() {
        let Some(Check::Run { exit, stdout }) = &entry.directives.check else {
            continue;
        };
        if entry.phase != Phase::Run {
            continue;
        }
        // A filed divergence (docs/divergence-log.md) is a known disagreement:
        // visible in every differential report, waived here until resolved.
        if wolf_interp::differ::filed(&entry.path).is_some() {
            continue;
        }
        checked += 1;
        match (exit, &entry.verdict) {
            (ExitSpec::Code(want), Verdict::Exit(got)) => {
                assert_eq!(want, got, "{}", entry.path);
            }
            (ExitSpec::Trap(Some(want)), Verdict::Trap(got)) => {
                // `[conf.trap.exit]`: compare the kind, never a status number.
                assert_eq!(want, got, "{}", entry.path);
            }
            (ExitSpec::Trap(None), Verdict::Trap(_)) => {}
            // `run(exit=nonzero)` (#124's `ExitSpec::Nonzero`): the program
            // must FAIL and the corpus does not pin which status, because the
            // status is the tool's. A TRAP is not this — `exit=trap` is the
            // spelling that says trap and names its kind — so a trap against
            // `nonzero` falls through to the panic arm, exactly as
            // `ledger::judge` scores it. This arm was MISSING until #133:
            // #124 added the spelling with no corpus file using it, so the
            // first file that did (`conc/proc_link_root_death.lu`, at the
            // 2e4ca769 pin) met a match that could only panic. The census
            // called the file a match all along — `ledger` had the rule — and
            // this duplicate matcher did not, which is the whole argument for
            // the file-level assert existing beside the class-level one.
            (ExitSpec::Nonzero, Verdict::Exit(got)) => {
                assert_ne!(*got, 0, "{}", entry.path);
            }
            // `run(exit=trap(ub))` against `ub(anchor)`: one event, two lenses.
            // `[conf.trap.map]` routes the `ub` kind's comparison semantics to
            // `[proto.record.ub]` precisely so the two must agree.
            (ExitSpec::Trap(want), Verdict::Ub(anchor)) => {
                assert!(
                    ledger::ub_is_the_oracle_verdict(*want),
                    "{}: expected {}, observed ub({anchor})",
                    entry.path,
                    ExitSpec::Trap(*want)
                );
            }
            (want, got) => panic!("{}: expected {want}, observed {got}", entry.path),
        }
        if let Some(want) = stdout {
            assert!(
                ledger::stdout_matches(want, &entry.stdout),
                "{}: expected stdout {want:?}, observed {:?}",
                entry.path,
                entry.stdout
            );
        }
    }
    assert!(
        checked >= 20,
        "only {checked} run expectations were exercised"
    );
}

#[test]
fn phase_reached_is_never_inflated() {
    // `[proto.record.phase]`, the convention: `phase_reached` names the
    // deepest phase that COMPLETED. An `unsupported` verdict must therefore
    // never claim `run`, and a `fail` must name the rung that failed.
    for entry in entries() {
        match &entry.verdict {
            Verdict::Unsupported => assert!(
                entry.phase < Phase::Run,
                "{}: unsupported at {}",
                entry.path,
                entry.phase
            ),
            Verdict::Fail(_) => assert!(
                entry.phase <= Phase::Resolve,
                "{}: this implementation fails at lex/parse/resolve only, not {}",
                entry.path,
                entry.phase
            ),
            // A `ub` verdict reaches `run` exactly as a trap does: the
            // execution *completed*, at the defined stopping point "this has no
            // defined behavior". Inflating or deflating it would both be lies.
            Verdict::Exit(_) | Verdict::Trap(_) | Verdict::Ub(_) => {
                assert_eq!(entry.phase, Phase::Run, "{}", entry.path);
            }
            Verdict::Pass => {
                panic!("{}: unexpected verdict {}", entry.path, entry.verdict)
            }
        }
    }
}

#[test]
fn unsafe_free_corpus_programs_never_produce_a_ub_verdict() {
    // The sprint's headline claim as a CI assertion: **zero UB in safe code**.
    //
    // `[mem.ub]` states it — "Safe-tier programs cannot reach any row — every
    // row requires Tier 3 (or an FFI boundary) in the execution" — and this is
    // that sentence checked against every program in the pinned corpus rather
    // than argued. The filter is the source text: a file with no `unsafe`
    // block, no `asm`, and no `import c` is safe-tier by construction, and its
    // verdict must never be `ub(…)`.
    let mut safe = 0usize;
    for file in observations() {
        let text = String::from_utf8_lossy(&file.source);
        if text.contains("unsafe") || text.contains("import c ") || text.contains("asm ") {
            continue;
        }
        safe += 1;
        let (record, observed) = (&file.record, &file.observed);
        assert!(
            !matches!(record.verdict, Verdict::Ub(_)),
            "{}: a safe-tier program reached §7/{} — either the machine is wrong or `[mem.ub]`'s \
             \"safe-tier programs cannot reach any row\" is\n{}",
            file.path,
            observed
                .ub
                .as_ref()
                .map_or_else(|| "?".to_owned(), |finding| finding.row.to_string()),
            observed
                .ub
                .as_ref()
                .map_or_else(String::new, ToString::to_string),
        );
    }
    assert!(safe > 90, "only {safe} safe-tier programs were checked");
}

#[test]
fn every_unsupported_file_says_why() {
    // "the protocol verdict carries no payload — `[proto.record.verdict]`; the
    // reason rides an `x-` extension key". A reasonless `unsupported` is a hole
    // in the conservatism ledger.
    for file in observations() {
        let record = &file.record;
        if record.verdict != Verdict::Unsupported {
            continue;
        }
        let reason = record
            .extensions
            .get("x-unsupported")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        assert!(
            reason.len() > 10,
            "{}: `unsupported` with no useful reason ({reason:?})",
            file.path
        );
    }
}

#[test]
fn every_record_is_schema_valid_including_the_running_ones() {
    // A record with stdout has to carry both the digest and the inline text
    // (`[proto.record.fields]`), and this implementation must never emit one
    // its own validator would reject.
    for file in observations() {
        let record = &file.record;
        let value = serde_json::to_value(record).expect("serializes");
        assert_eq!(
            wolf_interp::schema::validate(&value),
            Ok(()),
            "{}",
            file.path
        );
        if record.stdout_inline.as_ref().is_some_and(|s| !s.is_empty()) {
            let digest = record.stdout_sha256.as_ref().expect("a digest");
            assert_eq!(digest.len(), 64, "{}", file.path);
        }
    }
}

#[test]
fn a_trapping_program_reports_the_stdout_it_produced_before_the_trap() {
    // wolf-interp#55. Through 0.1.22 the record read `stdout_inline: null` on
    // EVERY trapping program, on the argument that `[proto.cmp.phase]`
    // compares stdout only for `exit`. The cost was measured: wolf-lang#209's
    // root-defer divergence is a difference in trap-path output and nothing
    // else, so the two machines were verdict-identical whatever they printed
    // and the question survived from the scope-exit `defer` ruling to r05 with no file able to see it.
    // `[proto.record.fields]`'s "whenever the program wrote output" is a
    // floor, not a ceiling, and the counterparty carries these bytes.
    let root = corpus_root();
    for (path, want) in [
        (
            "faults/trap_skips_root_defers.lu",
            "inner inner-defer before-trap",
        ),
        ("rows/handler_diverge_trap.lu", "FAILED: neg\n"),
    ] {
        let full = root.join(path);
        let source = std::fs::read(&full).expect("readable");
        let (record, _) = wolf_interp::observe_record(&full, &source, None);
        assert!(
            matches!(record.verdict, Verdict::Trap(_)),
            "{path}: {}",
            record.verdict
        );
        assert_eq!(record.stdout_inline.as_deref(), Some(want), "{path}");
        assert_eq!(
            record.stdout_sha256.as_deref(),
            Some(wolf_interp::sha256::hex(want.as_bytes()).as_str()),
            "{path}"
        );
        let value = serde_json::to_value(&record).expect("serializes");
        assert_eq!(wolf_interp::schema::validate(&value), Ok(()), "{path}");
    }
}

#[test]
fn a_record_that_completed_no_run_reports_no_stdout() {
    // The other side of wolf-interp#55, and the line the change stops at. A
    // record whose `phase_reached` says the run did not complete makes no run
    // observation, so it carries no output — bytes there would be an artifact
    // of THIS machine's evaluation order rather than something the
    // counterparty also observes.
    //
    // The rule needs a program that PRODUCES bytes and then declines, or it
    // asserts nothing. `typecheck/main_returns_str.lu` used to be that
    // program; wolf-interp#57 was that it was, and lupin 0.1.24 moved the `main`
    // return-type decline to the admission ladder, so the corpus no longer
    // contains one. Through #168 the buffer below was `main` with no declared
    // return type reaching `finish` with a `str` after it had printed; #172
    // (wolf-interp#103) retired that shape — a unit body's `str` tail is
    // E0401 at resolve (`[type.unit.context]`), and its value is `()` in any
    // case. The shape that remains is a member this machine cannot read on
    // an `int`, met after a print: the run declines at that member.
    // Its own directory: the directory-module rule makes a directory a module, so a buffer written
    // beside other `.lu` files would load them as siblings.
    let dir = std::env::temp_dir().join("lupin-is68-declined-after-print");
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path = dir.join("m.lu");
    let source: &[u8] =
        b"fn main() -> !int {\n    print(\"hi\")\n    let n = 1\n    print(\"{n.len}\")\n    0\n}\n";
    std::fs::write(&path, source).expect("writable");
    let (record, observed) = wolf_interp::observe_record(&path, source, None);
    assert_eq!(record.verdict, Verdict::Unsupported);
    assert_eq!(record.phase_reached, Phase::Resolve);
    assert_eq!(observed.stdout, "hi\n", "the bytes were produced");
    assert_eq!(
        record.stdout_inline, None,
        "and the record does not claim them"
    );
    assert_eq!(record.stdout_sha256, None);
}

#[test]
fn a_declared_main_return_is_refused_before_the_program_runs() {
    // wolf-interp#57, flipped. What `main` may return is a declaration fact
    // (wolf-lang#106), and this machine used to discover it from the value
    // `finish` was handed: `typecheck/main_returns_str.lu` executed its whole
    // body and wrote `hi` to the process's stdout before declining. That is an
    // evidence-hygiene hazard — `conform-run` is an observation, and that one
    // had a side effect its own record did not report.
    //
    // The verdict and the rung are unmoved (`unsupported@resolve`, which is
    // what the record always said); what moved is that the claim is now true.
    let root = corpus_root();
    let full = root.join("typecheck/main_returns_str.lu");
    let source = std::fs::read(&full).expect("readable");
    let (record, observed) = wolf_interp::observe_record(&full, &source, None);
    assert_eq!(record.verdict, Verdict::Unsupported);
    assert_eq!(record.phase_reached, Phase::Resolve);
    assert_eq!(observed.stdout, "", "nothing ran, so nothing printed");
    assert_eq!(record.stdout_inline, None);
    assert_eq!(record.stdout_sha256, None);
    // The decline names the declaration, not a runtime value's kind.
    let reason = record
        .extensions
        .get("x-unsupported")
        .and_then(serde_json::Value::as_str)
        .expect("an `unsupported` record carries its reason");
    assert!(reason.contains("declared to return `str`"), "{reason}");
}

#[test]
fn the_stdout_digest_is_the_digest_of_the_stdout() {
    // The digest is a comparison surface: two implementations agree on output
    // by agreeing on this string, so it had better be computed from the bytes.
    let root = corpus_root();
    let path = root.join("hello.lu");
    let source = std::fs::read(&path).expect("readable");
    let (record, _) = wolf_interp::observe_record(&path, &source, None);
    assert_eq!(record.stdout_inline.as_deref(), Some("hello, wolf\n"));
    assert_eq!(
        record.stdout_sha256.as_deref(),
        Some(wolf_interp::sha256::hex(b"hello, wolf\n").as_str())
    );
}

#[test]
fn evaluation_is_deterministic_over_the_corpus() {
    // Two runs, same verdict, same bytes. Cheap, and it catches the whole class
    // of bugs where a result depends on hash iteration or allocation order —
    // which would make every differential comparison meaningless.
    //
    // #357 and #359: the first run is the shared walk's (`observations`); this test
    // takes the second itself, fresh, over the same entries in the same
    // (sorted) order. It starts its own before it reads the shared one, so
    // the two walks run at once and each fills the cores the other's last
    // heavy files leave idle.
    let root = corpus_root();
    let report = corpus::walk(&root, None).expect("walkable");
    let entries: Vec<&str> = report
        .files
        .iter()
        .filter(|file| matches!(file.outcome, Outcome::Entry(_)))
        .map(|file| file.path.as_str())
        .collect();
    let second = observe_each(&root, entries.iter().copied());
    for (file, second) in observations().iter().zip(second) {
        let (_, second, _) = second
            .unwrap_or_else(|panic| panic!("{}: the observation panicked: {panic}", file.path));
        assert_eq!(
            file.record, second,
            "{} observed differently twice",
            file.path
        );
    }
}
