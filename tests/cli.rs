//! CLI-level contract tests: exit codes and stdout shape.
//!
//! `[proto.invoke.exit]` is a *process* contract — it cannot be tested from
//! inside the library, so it is tested from outside the binary.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use wolf_interp::schema;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn lupin(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lupin"))
        .current_dir(manifest_dir())
        .args(args)
        .output()
        .expect("lupin runs")
}

fn stdout_of(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).expect("stdout is utf-8")
}

#[test]
fn conform_run_emits_a_valid_record_and_exits_zero() {
    let hello = format!("{}/corpus/hello.lu", wolf_interp::upstream_root());
    let output = lupin(&["conform-run", &hello, "--json"]);
    assert_eq!(output.status.code(), Some(0));

    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&output).trim()).expect("stdout is one JSON object");
    assert_eq!(schema::validate(&value), Ok(()));
    assert_eq!(value["protocol"], 1);
    assert_eq!(value["impl"], "lupin");
    // `2db56b73`: `hello.lu` runs. `[proto.record.fields]` then requires the digest
    // and the inline text, because the program wrote output.
    assert_eq!(value["phase_reached"], "run");
    assert_eq!(value["verdict"], "exit(0)");
    assert_eq!(value["seeded"], false);
    assert_eq!(value["file"], serde_json::json!(hello));
    assert_eq!(value["stdout_inline"], "hello, wolf\n");
    assert_eq!(
        value["stdout_sha256"],
        serde_json::json!(wolf_interp::sha256::hex(b"hello, wolf\n"))
    );
}

#[test]
fn conform_run_honors_seed_and_declares_it() {
    // `859df403`: `--seed=N` requests the spec/03 §5 deterministic schedule and the
    // record declares `"seeded": true` (`[proto.seed.flag]`); the program runs
    // under the sim scheduler now, so the concurrency file reaches `run`.
    let output = lupin(&[
        "conform-run",
        &format!(
            "{}/corpus/conc/select_seeded.lu",
            wolf_interp::upstream_root()
        ),
        "--phase=run",
        "--seed=7",
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(0));

    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&output).trim()).expect("stdout is one JSON object");
    assert_eq!(value["phase_reached"], "run");
    assert_eq!(value["verdict"], "exit(0)");
    assert_eq!(value["seeded"], true);

    // The same seed replays the identical record ([conc.det.seed]).
    let again = lupin(&[
        "conform-run",
        &format!(
            "{}/corpus/conc/select_seeded.lu",
            wolf_interp::upstream_root()
        ),
        "--phase=run",
        "--seed=7",
        "--json",
    ]);
    assert_eq!(stdout_of(&output), stdout_of(&again));

    // Unseeded, the record says so ([proto.seed.flag]).
    let unseeded = lupin(&[
        "conform-run",
        &format!(
            "{}/corpus/conc/select_seeded.lu",
            wolf_interp::upstream_root()
        ),
        "--json",
    ]);
    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&unseeded).trim()).expect("one JSON object");
    assert_eq!(value["seeded"], false);
}

#[test]
fn a_missing_program_is_a_tool_error_with_no_record() {
    let missing = format!("{}/corpus/not-a-file.lu", wolf_interp::upstream_root());
    let output = lupin(&["conform-run", &missing, "--json"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stdout_of(&output).is_empty(),
        "a tool error emits no record"
    );
}

#[test]
fn a_bad_phase_is_a_tool_error() {
    let output = lupin(&[
        "conform-run",
        &format!("{}/corpus/hello.lu", wolf_interp::upstream_root()),
        "--phase=codegen",
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stdout_of(&output).is_empty());
}

#[test]
fn the_corpus_walk_is_green_over_the_pinned_corpus() {
    let output = lupin(&["corpus"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        stdout_of(&output),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = stdout_of(&output);
    // 345 -> 351 at the 21b129e pin: wolf-lang `21b129e`'s wrapping-family wave lands
    // (sha256_block, the K-table witness, the narrowing wrapping cast)
    // plus wolf-lang `d27b5c9`'s header-promotion pair and the #133 field-lend witness.
    // 351 -> 361 at the da8582d pin (`17c5318f`): wolf-lang `da8582d`'s constant-time tier lands
    // eight `ct/` taint witnesses plus the two `kernels/ct_*` flagships.
    // 361 -> 374 at the 77466a3 pin (`b682bcf3`): wolf-lang `77466a3`'s numeric-literal tier lands nine
    // `typecheck/numlit_*` witnesses, `typecheck/cast_int_to_float`, and three
    // `faults/cast_float_*` cast witnesses (#138).
    // 374 -> 385 at the 90c90df pin (`7b136385`): the wolf-lang `d99d81a` to `90c90df` wave lands the cast-overflow
    // wrap-cast trio, wolf-lang `90c90df`'s imported-element pair (entry + member), the
    // diverging-else witness, and the out-of-scope signal/byte std pairs.
    // 385 -> 403 at the a900b8c pin (lupin 0.1.15): the wolf-lang `dde12aa` to `a900b8c` wave — the seven
    // char witnesses this sprint exists for (char_battery/order/interp,
    // chars_walk, the three faults/char_cast_* twins), the boundary battery,
    // the memory/conc cluster witnesses and the carried-quotient pair, and
    // the out-of-scope os.random trio + comptime sandbox witness.
    // 403 -> 422 at the e561c6f pin (lupin 0.1.16): the wolf-lang `e7abf03` to `e561c6f` wave — the `[conf.directive.standalone]`
    // resolve/ membership witnesses (including the corpus's first four BARE
    // members, legible once [conf.directive.standalone]'s plain-member
    // default landed), the wolf-lang `e561c6f` overflow-on-pop twins, the wolf-lang `30824b7` match/str
    // cluster, and the four numlit witnesses.
    // 422 -> 430 at the addcd7f pin (lupin 0.1.17): the wolf-lang `c1ca543` wave — the eight index-origin
    // index_origin_* witnesses (six run-reaching, the E0813/E0211 fail
    // pins), the executable contract this sprint's origin-marker half is
    // implemented against.
    // 430 -> 445 at the c88ab64 pin (lupin 0.1.19): the wave to
    // v0.2.0 — the comma-group let_group quartet, the s128 destructure trio, the
    // #171 slice quartet, and the string-append concat quartet.
    // 445 -> 455 at the 83f83bb pin (lupin 0.1.19's second bump, the wolf-lang#186 merge):
    // the six [gram.pat.struct] witnesses and #184's slice quartet.
    // 455 -> 463 at the b80d239 pin (lupin 0.1.20, the wolf-lang#194 merge): the eight match
    // ARM witnesses — the struct/tuple twins, product nesting, `@`-bindings,
    // the arm-boundary move, the E0801/E0802 product pins, and the two c06
    // residue files (deep trees, str at product depth).
    // 463 -> 474 at the e6cf24e pin (lupin 0.1.21, the wolf-lang#202 merge + the 2026-09-01
    // ledger ritual): the two [mem.region.account] witnesses this sprint
    // exists for, the three pattern-family comma refusals, #196's two or-pattern residue
    // pins, r04's seven-digit escape witness, and the region/lint trio
    // (region_call_allocates, region_unit_tail_call, defer_loop_turn).
    // 474 -> 479 at the 2bfbe5e pin (lupin 0.1.22, the wolf-lang#204 merge): the three
    // [mem.region.cap] witnesses this sprint exists for (the breach, the
    // boundary cases, the proc-join fault) and the two comma separator refusals.
    // 479 -> 482 at the 8cda3aa pin (lupin 0.1.23, wolf-lang v0.2.2): r05's three
    // letters land — `faults/trap_skips_root_defers.lu` (#209's witness, the
    // one this sprint exists for: it arrived a MEASURED divergence and flips
    // in the same commit that takes the ruling) and #198's string half,
    // `grammar/str_uni_seven_digits.lu` + `strings/str_uni_leading_zeros.lu`,
    // which this lexer answered at first sight, at E0101 and at the same
    // column its `char` twin uses.
    // 482 -> 486 at the 3befc3e pin (lupin 0.1.24, wolf-lang v0.2.3): #215's
    // multiline pair (`grammar/multiline_bad_escape.lu`, the witness
    // wolf-lang#225 flips, and `strings/multiline_escapes.lu`) and wolf-lang#221's
    // two-file `conc/proc_cross_module/` module — one entry, one member, so
    // the members count moves for the first time in four pins.
    // Moved with the pin, per the export.rs rule.
    // 486 -> 503 at the v0.2.4 pin (982f857) (lupin 0.1.25, wolf-lang trunk after the wolf-lang#236
    // merge): the twelve wolf-lang#236 adds — the five layout witnesses plus
    // `grammar/bom_at_start.lu`, `typecheck/byte_{shapes,casts,narrow_fail,
    // elem_arith_fail}.lu`, `strings/bytes_roundtrip.lu`,
    // `memory/byte_{list,producers}_ledger.lu`,
    // `memory/consumed_walk_charges_nothing.lu`, and
    // `net/{echo_bytes,peer_close_after_serve,unix_echo}.lu`. Moved with the
    // pin, per the export.rs rule.
    // 503 -> 507 at the v0.2.5 pin (6ade878) (`4d64d901`, wolf-lang's own tag — the
    // spec and corpus trees of trunk's head `6263ffa` are byte-identical to
    // it, so the lupin 0.1.20 check-the-tag pattern lands on the tag): wolf-lang#240's four
    // witnesses, `net/{reuse_port,inherit_listener,wait_readiness}.lu` and
    // `os/cpus.lu`. All four are ENTRIES; `members` holds at 34. Moved with
    // the pin, per the export.rs rule.
    // 507 -> 508 at the v0.2.6 pin (398e5f5) (#65, wolf-lang's own tag):
    // wolf-lang#244's one witness, `net/accept_race.lu`. An ENTRY; `members` holds at
    // 34. Moved with the pin, per the export.rs rule.
    // 508 -> 514 at the v0.2.8 pin (5c729e8) (#70, wolf-lang's own tag):
    // SIX witnesses over two merges — wolf-lang#262's
    // `net/{writev_gather,nodelay,syscall_first}.lu` and wolf-lang#269's
    // `strings/to_int.lu`, `rows/to_int_not_an_int.lu`, `fs/fstat.lu`. All
    // six are ENTRIES; `members` holds at 34. Moved with the pin, per the
    // export.rs rule.
    // 514 -> 517 at the e9a17cb pin (#74, wolf-lang#272 dev-stamped): a NET THREE over
    // one merge. FOUR arrive — wolf-lang#272's `strings/interp_values.lu`,
    // `conc/reason_interp.lu` and `conc/chan_param_for.lu`, plus
    // `rows/to_int_parse.lu`; ONE leaves, `rows/to_int_not_an_int.lu`, which
    // is that same witness renamed with the mark `[mem.str.parse]` rules. All
    // entries; `members` holds at 34. Moved with the pin, per the export.rs
    // rule.
    // 517 -> 520 at the 2c03ed9 pin (#80, wolf-lang#277 dev-stamped): THREE arrive
    // over one merge, none leaves — wolf-lang#277's `grammar/else_default_newline.lu`
    // (wolf-lang#276's leading-`else` default), `conc/chan_closed_row.lu`
    // (#273's spelling) and `memory/list_pop_empty.lu` (#274's `none` row).
    // `grammar/else_chain.lu` is edited, not added. All entries; `members`
    // holds at 34. Moved with the pin, per the export.rs rule.
    // 520 -> 521 at 4c60946 (#82, wolf-lang **v0.2.9**, the tag): ONE
    // arrives, none leaves — wolf-lang#279's `typecheck/closure_return.lu`
    // (wolf-lang#268's `[type.closure.return]`).
    // `strings/concat_mix_char.lu` is EDITED, not added — #278 flips its
    // check from `fail(E0409)` to `run` — and moves no count. An entry;
    // `members` holds at 34. Moved with the pin, per the export.rs rule.
    // 521 -> 529 at e0ce018 (#87, wolf-lang#294 and wolf-lang#295, dev-stamped): EIGHT
    // arrive over two sprints, none leaves. wolf-lang#294 and wolf-lang#295's five —
    // `grammar/match_range.lu`, `grammar/match_range_char.lu`,
    // `grammar/match_range_open.lu`, `rows/match_range_empty.lu`
    // ([gram.pat.range], #287) and `grammar/match_switch.lu` (#286) — and
    // wolf-lang#288's three — `conc/chan_send_closed_row.lu`,
    // `conc/spawn_tail_send_raised_row.lu`,
    // `typecheck/unit_context_discard.lu` ([type.unit], #275). All entries;
    // `members` holds at 34. Moved with the pin, per the export.rs rule.
    // 529 -> 534 at 662b14c (#93, wolf-lang v0.2.10 — the TAG): FIVE, all
    // wolf-lang#296's — `rows/negative/row_operand_add.lu`,
    // `rows/negative/row_operand_compare.lu` ([type.row.operand], #284),
    // `typecheck/tail_declared_str.lu`, `typecheck/tail_declared_union.lu`
    // ([type.fn.ret], #284) and `typecheck/str_slice_assign.lu`
    // ([mem.str.imm], #293). All entries; `members` holds at 34. wolf-lang#306, wolf-lang#315
    // and wolf-lang#317 are past the tag and wait for the next pin.
    // 534 -> 570 at c9237c1 (#101, wolf-lang v0.2.11 — the TAG): THIRTY-SIX
    // over five sprints, none leaves, all entries; `members` holds at 34.
    // The registry gains thirteen anchors and a namespace (`exec`), and
    // without the namespace the walk counted ONE failure here — the
    // pre-bump prediction's one miss, `strings/bytes_view_walk.lu`.
    // 570 -> 580 at a7f517e (#108, wolf-lang v0.2.12 — the TAG): TEN over
    // two sprints, none leaves. NINE are entries and ONE is a MEMBER —
    // `traits/op_eq_imported/cmp/c.lu`, the first member to arrive since the
    // `3befc3e` pin (lupin 0.1.24), so `members` moves at last: 34 -> 35.
    // The registry gains four anchors and no namespace (all four sit under
    // `gram`/`mem`/`type`, and spec/05 is untouched in the range).
    // 615 -> 654 at 41695e7 (#120, wolf-lang#409 rebased on trunk 4b56441,
    // dev-stamped): THIRTY-NINE. wolf-lang#388's two #146 witnesses; wolf-lang#409's twenty-one
    // (three `conc/par_*`, twelve `methods/` entries, five `methods/std/`
    // FIXTURE members and `typecheck/method_home_no_std.lu`); and wolf-lang#401's
    // sixteen, which this lane ledgers and does not mirror.
    // 654 -> 666 at 2e4ca769 (#133, wolf-lang **v0.2.15** — the TAG, and the
    // first pin an ancestry oracle answers yes for): TWELVE new files, every
    // one an entry, none leaves. wolf-lang#399's five (`conc/chan_default_rendezvous.lu`,
    // `conc/proc_link_root_death.lu`, `grammar/type_position_keyword.lu`,
    // `typecheck/generic_bind_once.lu`, `typecheck/generic_bind_scalar.lu`),
    // wolf-lang#410's two `memory/push_*` witnesses for wolf-lang#385, #342's
    // `conc/chan_root_task.lu`, #201's `rows/raised_call_arg_position.lu`,
    // the two `grammar/range_*` lazy-walk files and `fs/remove_dir_refused.lu`.
    // `members` holds at 41. The registry gains TEN anchors, 514 -> 524.
    // 666 -> 690 at 93a5fe50 (#135, wolf-lang **v0.2.16** — the TAG):
    // TWENTY-FOUR new files, none leaves, no `check:` line edited — twenty-one
    // entries and three members (`rows/error_alias_qualified/disk/d.lu`,
    // `rows/negative/error_alias_private/disk/d.lu`,
    // `typecheck/fn_param_shadows_import/cmp/c.lu`), so `members` moves
    // 41 -> 44. The registry gains FIFTEEN anchors, 524 -> 539.
    // 690 -> 747 at ec56a08f (r24, wolf-lang **v0.2.18** — the TAG, two
    // releases forward): FIFTY-SEVEN new files, none leaves — fifty-six
    // entries (fifty-five `memory/` witnesses of 0.2.17 and 0.2.18 —
    // `elem_*`, `ctl_store_order*`, `index_store_*`, `mut_claim_*`,
    // `mut_param_*`, `store_rhs_first_*` — and `resolve/sibling_diag/main.lu`)
    // and one member (`resolve/sibling_diag/geometry/shapes.lu`), so
    // `members` moves 44 -> 45. The registry gains THREE anchors, 539 -> 542.
    // 747 -> 778 at c2401f05 (r25, wolf-lang **v0.2.19** — the TAG):
    // THIRTY-ONE new files, none leaves, all entries (the `memory/elem_*`
    // witnesses of wolf-lang#473, wolf-lang#475 and wolf-lang#478, and `mut_two_fields_one_region.lu`);
    // `memory/mut_elem_excl.lu` edits its `check:` (E1002 -> run). `members`
    // holds at 45; the registry holds at 542, the same key set.
    // 778 -> 861 at cdde128a (r26, wolf-lang **v0.2.20** — the TAG):
    // EIGHTY-THREE new files, none leaves, all entries (76 under `memory/`:
    // wolf-lang#485's two-phase rows, wolf-lang#482 and wolf-lang#493's once-only operands, wolf-lang#488's
    // shorthand, wolf-lang#495's receiver claims, wolf-lang#502's view sets, wolf-lang#491's proofs;
    // 7 under `rows/`: wolf-lang#500's `else` rows); two `check:` lines move
    // (`memory/elem_dyn_read_after_mut.lu`, `memory/mut_read_overlap.lu`:
    // E1002 -> run). `members` holds at 45; the registry 542 -> 544.
    // 861 -> 892 at dfcc2f13 (r27, wolf-lang **v0.2.21** — the TAG):
    // THIRTY-ONE new files, none leaves, thirty of them entries (wolf-lang#509's
    // defer rows, wolf-lang#510's `match_row_*`, wolf-lang#539's `assert_msg_*`,
    // `eu_bind_empty_row*`, `numlit_binding_*` and versioned loops); the
    // thirty-first is `memory/versioned_loop_cross_module/ring/ring.lu`, a
    // member. `members` 45 -> 46; the registry 544 -> 546.
    // 892 -> 947 at 8e36bc1a (r28, wolf-lang **v0.2.22** — the TAG):
    // FIFTY-FIVE new files, none leaves, fifty-four of them entries (wolf-lang#543's
    // attribute and `cfg` rows, wolf-lang#549's membrane rows, wolf-lang#552's narrowing
    // casts, #171's `fs/` rows, wolf-lang#546's `first_*` rows, wolf-lang#547's
    // `region_str_*` and `unit_discard_*` rows); the fifty-fifth is wolf-lang#549's
    // `membrane/geo/geo.lu`, a member. `members` 46 -> 47; the registry
    // 546 -> 569.
    // 947 -> 1002 at 294d626d (r30, wolf-lang **v0.2.24** — the TAG, two
    // releases forward): FIFTY-FIVE new files, none leaves, every one an
    // entry (wolf-lang#564's volatile, wolf-lang#573's layout, wolf-lang#576's static and link rows,
    // #193's L4 rows, wolf-lang#593's `conc/atomic_*`). `members` holds at 47; the
    // registry 569 -> 595.
    // #296 and #303's a5378e3f re-vendor: 223 added files, none removed;
    // 1163 entries / 62 members, measured by the unchanged CLI walk.
    // #312's b16353e8 re-vendor: fourteen added files (wolf-lang#998's seven
    // `memory/region_outer_write_push_*` rows, #940's two `mut_*` rows,
    // wolf-lang#949 and wolf-lang#954's three `rows/else_fallback_*`, `rows/mixed_payload_display.lu`,
    // `typecheck/enum_str_bare_choice.lu`), every one an entry, none removed.
    // 44dc409d (wolf-lang trunk, 376 commits on): 303 new files, 299 entries
    // and four members, none removed.
    assert!(stdout.contains("1556 file(s)"), "{stdout}");
    assert!(stdout.contains("0 failure(s)"), "{stdout}");
}

#[test]
fn the_corpus_walk_has_a_machine_mode() {
    let output = lupin(&["corpus", "--json"]);
    assert_eq!(output.status.code(), Some(0));
    let value: serde_json::Value = serde_json::from_str(stdout_of(&output)).expect("json");
    assert_eq!(value["total"], 1556);
    assert_eq!(value["failures"], 0);
    assert_eq!(value["green"], true);
    // The first entry in slash-path order is still `comptime.lu` (`.` precedes
    // `/`): it parses and resolves, and comptime evaluation is the compiler's
    // s16 engine, so it stops at the deepest *completed* rung. (Between #189
    // and r28 its `#[noalloc]` was refused by name at resolve,
    // `[gram.item.attr.set]`, ruled ahead of the 0.2.21 pin; the 0.2.22
    // re-pin carries e951afbb, which drops the attribute from the row.)
    assert_eq!(value["files"][0]["file"], "comptime.lu");
    assert_eq!(
        value["files"][0]["interpreter_status"],
        "unsupported@resolve"
    );
    assert_eq!(value["files"][0]["judgement"]["class"], "out-of-scope");
}

#[test]
fn conform_run_explore_reports_and_gates_on_stability() {
    // `7a0de96a`: `--explore=N` runs the DPOR explorer instead of one observation.
    // A schedule-independent litmus is green (exit 0) and the report carries
    // the counts; the JSON form is machine-readable.
    let file = format!(
        "{}/corpus/conc/cancel_sibling.lu",
        wolf_interp::upstream_root()
    );
    let output = lupin(&["conform-run", &file, "--explore=100"]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout_of(&output));
    let text = stdout_of(&output);
    assert!(text.contains("explored 2 schedule(s)"), "{text}");
    assert!(text.contains("observably deterministic"), "{text}");

    let output = lupin(&["conform-run", &file, "--explore=100", "--json"]);
    assert_eq!(output.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&output).trim()).expect("one JSON object");
    assert_eq!(value["schedules"], 2);
    assert_eq!(value["stable"], true);
    assert_eq!(value["green"], true);
    assert_eq!(value["frontier_open"], false);
    assert_eq!(value["mode"], "dpor");
}

/// A planted schedule-dependent program: the exit code is whichever send
/// committed first. Two distinct outcomes, each with its own decision stream.
const ORDER_DEPENDENT: &str = "//! member: false\n\
     fn main() -> !int {\n\
     \x20   let ch = channel[int](2)\n\
     \x20   scope s {\n\
     \x20       s.spawn(fn() { ch.send(1) })\n\
     \x20       s.spawn(fn() { ch.send(2) })\n\
     \x20   }\n\
     \x20   let first = ch.recv() else |_| { return 9 }\n\
     \x20   first\n\
     }\n";

#[test]
fn a_replay_artifact_is_built_from_one_explore_and_one_self_contained_record() {
    // wolf-interp#53, both gaps, as the consumer that filed them: lobo's
    // `tools/lobo-replay` writes a `.loborace` artifact {case, seed,
    // schedule, verdict, stdout_sha256} and replays it. Before this the tool
    // had to run the exploration TWICE — once for `--json`'s seeds, once for
    // the human report's "decision stream:" lines — and pair the two by
    // adjacency in the text, then carry the seed out of band because the
    // record it saved as the artifact body did not name its own schedule.
    //
    // Below: ONE explore, no text scraping, and a record that is a complete
    // artifact on its own.
    let dir = std::env::temp_dir().join("lupin-replay-artifact-test");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let case = dir.join("race.lu");
    std::fs::write(&case, ORDER_DEPENDENT).expect("the case writes");
    let case = case.to_string_lossy().into_owned();

    let output = lupin(&["conform-run", &case, "--explore=200", "--json"]);
    // A schedule-dependent finding exits 1 — that is the gate, not an error.
    assert_eq!(output.status.code(), Some(1), "{}", stdout_of(&output));
    let report: serde_json::Value =
        serde_json::from_str(stdout_of(&output).trim()).expect("one JSON object");
    assert_eq!(report["stable"], false);
    let outcomes = report["outcomes"].as_array().expect("outcomes");
    assert_eq!(outcomes.len(), 2);

    for outcome in outcomes {
        // Gap 1: the decision stream rides the record, per outcome, in the
        // spelling `--schedule=` takes. `seed` is the packed handle beside it.
        let stream = outcome["schedule"].as_str().expect("a schedule member");
        assert!(stream.starts_with("ev:"), "{stream}");
        let seed = outcome["seed"].as_u64().expect("these streams pack");
        assert_eq!(outcome["replay"], format!("--seed={seed}"));

        // Replay by SEED: the record is the artifact body, and gap 2 makes it
        // self-contained — the schedule it replays is IN it.
        let by_seed = lupin(&["conform-run", &case, "--json", &format!("--seed={seed}")]);
        let record: serde_json::Value =
            serde_json::from_str(stdout_of(&by_seed).trim()).expect("one JSON object");
        assert_eq!(schema::validate(&record), Ok(()));
        assert_eq!(record["seeded"], true);
        assert_eq!(record["x-seed"], serde_json::json!(seed));
        assert_eq!(record["verdict"], outcome["verdict"]);

        // Replay by STREAM: the same observation, and the record names the
        // stream instead of a seed — whichever spelling the artifact used.
        let by_stream = lupin(&[
            "conform-run",
            &case,
            "--json",
            &format!("--schedule={stream}"),
        ]);
        let replayed: serde_json::Value =
            serde_json::from_str(stdout_of(&by_stream).trim()).expect("one JSON object");
        assert_eq!(replayed["x-schedule"], serde_json::json!(stream));
        assert_eq!(replayed["verdict"], outcome["verdict"]);
        assert_eq!(replayed["stdout_sha256"], record["stdout_sha256"]);
    }

    // An unseeded record stands behind neither key — honest-absent, and
    // `[proto.cmp.defined-divergence]` never counts an absent `x-` key.
    let plain = lupin(&["conform-run", &case, "--json"]);
    let record: serde_json::Value =
        serde_json::from_str(stdout_of(&plain).trim()).expect("one JSON object");
    assert_eq!(record["seeded"], false);
    assert!(record.get("x-seed").is_none());
    assert!(record.get("x-schedule").is_none());
}

#[test]
fn conform_run_explore_refuses_a_statically_rejected_program() {
    // Issue #22: `--explore` runs the SAME admission ladder as `run`. A
    // program the run door rejects with E1101 gets no exploration and no
    // certificate — before 0.1.7 this exact invocation printed "observably
    // deterministic" for a program the same binary refused to run.
    let file = format!(
        "{}/corpus/conc/store_buffer.lu",
        wolf_interp::upstream_root()
    );
    let output = lupin(&["conform-run", &file, "--explore=100"]);
    assert_eq!(output.status.code(), Some(2), "{}", stdout_of(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E1101"), "{stderr}");
    assert!(stderr.contains("same admission ladder"), "{stderr}");
    assert!(
        !stdout_of(&output).contains("observably deterministic"),
        "a refused program must not be certified"
    );
}

#[test]
fn conform_run_replays_an_explicit_decision_stream() {
    // The explorer's counterexample spelling: `--schedule=ev:…` replays one
    // exact schedule and the record declares `seeded: true` — deterministic
    // replay is what the flag means ([proto.seed.equal]).
    let file = format!(
        "{}/corpus/conc/select_seeded.lu",
        wolf_interp::upstream_root()
    );
    let one = lupin(&["conform-run", &file, "--schedule=ev:0", "--json"]);
    assert_eq!(one.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&one).trim()).expect("one JSON object");
    assert_eq!(value["seeded"], true);
    assert_eq!(value["verdict"], "exit(0)");
    // Byte-identical on replay.
    let two = lupin(&["conform-run", &file, "--schedule=ev:0", "--json"]);
    assert_eq!(stdout_of(&one), stdout_of(&two));

    // A malformed stream is a tool error with no record.
    let bad = lupin(&["conform-run", &file, "--schedule=ev:1,x"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(stdout_of(&bad).is_empty());
}

#[test]
fn a_missing_corpus_root_is_a_tool_error_that_names_the_submodule() {
    let output = lupin(&["corpus", "--root", "does/not/exist"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("git submodule update --init upstream"),
        "{stderr}"
    );
}

#[test]
fn protocol_validate_accepts_and_rejects_the_fixtures_as_named() {
    let dir = Path::new(wolf_interp::upstream_root()).join("corpus/protocol");
    let dir = dir.as_path();
    for accepted in ["valid.json", "with-extensions.json"] {
        let path = dir.join(accepted);
        let output = lupin(&["protocol", "validate", &path.to_string_lossy()]);
        assert_eq!(output.status.code(), Some(0), "{accepted}");
        assert!(stdout_of(&output).starts_with("accept"), "{accepted}");
    }
    for rejected in ["wrong-version.json", "missing-field.json"] {
        let path = dir.join(rejected);
        let output = lupin(&["protocol", "validate", &path.to_string_lossy()]);
        assert_eq!(output.status.code(), Some(1), "{rejected}");
        assert!(stdout_of(&output).starts_with("reject"), "{rejected}");
    }
}

#[test]
fn the_lex_and_parse_rungs_are_real_and_pass_the_canonical_program() {
    let wordcount = format!("{}/corpus/wordcount.lu", wolf_interp::upstream_root());
    for phase in ["lex", "parse"] {
        let output = lupin(&[
            "conform-run",
            &wordcount,
            &format!("--phase={phase}"),
            "--json",
        ]);
        assert_eq!(output.status.code(), Some(0));
        let value: serde_json::Value =
            serde_json::from_str(stdout_of(&output).trim()).expect("one JSON object");
        assert_eq!(schema::validate(&value), Ok(()));
        assert_eq!(value["verdict"], "pass", "{phase}");
        assert_eq!(value["phase_reached"], phase);
    }
}

#[test]
fn a_rejected_program_is_a_record_and_the_tool_still_exits_zero() {
    // `[proto.invoke.exit]`: the *record* carries the program's outcome.
    let file = format!(
        "{}/corpus/grammar/newline_leading.lu",
        wolf_interp::upstream_root()
    );
    let output = lupin(&["conform-run", &file, "--phase=parse", "--json"]);
    assert_eq!(output.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&output).trim()).expect("one JSON object");
    assert_eq!(value["verdict"], "fail(E0001)");
    assert_eq!(value["phase_reached"], "parse");
    assert_eq!(value["diagnostics"][0]["code"], "E0001");
    assert_eq!(value["diagnostics"][0]["severity"], "error");
    assert!(
        value["diagnostics"][1].is_null(),
        "no recovery, no second diagnostic"
    );
}

/// `[conf.exit.static]` (wolf-lang#427; wolf-interp#129 item 5): a rejection
/// is **2** at every front door, and `lex`/`parse` are front doors by the
/// clause's own definition — they take a program and report on it for a
/// person. They used to exit 65 (`EX_DATAERR`), a rejection wearing a second
/// number that `[conf.exit.class]` names nowhere; `run`, `check` and `eval`
/// already answered 2 for the same program.
#[test]
fn the_human_frontend_doors_exit_2_on_a_rejection() {
    let file = format!(
        "{}/corpus/grammar/when_reserved.lu",
        wolf_interp::upstream_root()
    );
    // Lexically fine, syntactically not: `when` is reserved.
    assert_eq!(lupin(&["lex", &file]).status.code(), Some(0));
    let parsed = lupin(&["parse", &file]);
    assert_eq!(parsed.status.code(), Some(2));
    // The same program at the other front doors: one class, one number.
    assert_eq!(lupin(&["check", &file]).status.code(), Some(2));
    assert_eq!(lupin(&["run", &file]).status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&parsed.stderr);
    assert!(stderr.contains("E0008"), "{stderr}");
    assert!(
        stderr.contains("gram."),
        "the clause anchor rides along: {stderr}"
    );
}

#[test]
fn the_dumps_are_ours_and_cite_clauses() {
    let hello = format!("{}/corpus/hello.lu", wolf_interp::upstream_root());
    let tokens = lupin(&["lex", &hello, "--dump"]);
    assert_eq!(tokens.status.code(), Some(0));
    let tokens = stdout_of(&tokens);
    assert!(tokens.contains("str-open plain"), "{tokens}");
    assert!(tokens.contains("interp-open"), "{tokens}");
    assert!(tokens.contains("term nl"), "{tokens}");

    let trace = lupin(&["parse", &hello, "--dump"]);
    assert_eq!(trace.status.code(), Some(0));
    let trace = stdout_of(&trace);
    assert!(trace.contains("[gram.item.unit] unit"), "{trace}");
    assert!(trace.contains("[gram.expr.block]"), "{trace}");
}

// ---------------------------------------------------------------------------
// the lupin front door: dispatch and the documented exit codes
// ---------------------------------------------------------------------------

/// As [`lupin`], with stdin piped and a working directory of the caller's
/// choice — the stdin door (`lupin -`) and the collision rule need both.
fn lupin_with_stdin(args: &[&str], dir: &Path, input: &[u8]) -> Output {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_lupin"))
        .current_dir(dir)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("lupin runs");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(input)
        .expect("stdin written");
    child.wait_with_output().expect("lupin exits")
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn the_front_door_runs_a_file_and_the_exit_code_is_the_programs() {
    // `lupin FILE.lu` — no subcommand — runs the file; stdout passes through.
    let output = lupin(&["examples/squares.lu"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stdout_of(&output), "sum of squares: 30\n");
    assert!(stderr_of(&output).is_empty(), "{}", stderr_of(&output));

    // A program's own exit(N) is the process exit code — a usage path that
    // exits 2 by its own choice, not as a diagnostic. (This was
    // `corpus/wordcount.lu`'s usage path until the c9237c1 pin, where its
    // `tally[w] += 1` became E0417 under `[mem.map.absent]`, DIV-2026-022.
    // wolf-lang#350 re-pinned that line and the seed program runs again at `a7f517e`,
    // but the probe keeps its own two-line program: a CLI contract about
    // exit codes should not be re-measured every time the corpus moves.)
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("cli-usage-exit");
    std::fs::create_dir_all(&dir).expect("scratch");
    let usage = dir.join("main.lu");
    std::fs::write(
        &usage,
        "fn main(args: List[str]) -> !int {\n    if args.is_empty() { print(\"usage: wc FILE\"); \
         return 2 }\n    0\n}\n",
    )
    .expect("written");
    let output = lupin(&["run", usage.to_str().expect("utf-8 path")]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    assert!(
        stdout_of(&output).contains("usage: wc"),
        "{}",
        stdout_of(&output)
    );
    assert!(stderr_of(&output).is_empty(), "{}", stderr_of(&output));
}

#[test]
fn the_front_door_trap_prints_its_diagnostic_and_exits_3() {
    let output = lupin(&["examples/overflow.lu"]);
    assert_eq!(output.status.code(), Some(3));
    let stderr = stderr_of(&output);
    assert!(stderr.contains("trap(overflow)"), "{stderr}");
    assert!(stderr.contains("[arith.checked]"), "{stderr}");
}

#[test]
fn the_trap_names_its_site_line_col_and_json_keeps_the_byte_span() {
    // `[conf.trap.render]`: the human line spells the location `line:col`
    // (1-based, character columns — the fault snapshots' own spelling) and
    // the raw byte span stays on `--json`'s `x-trap-span`. The program is
    // the cross-machine site witness: its trap expression sits at 6:5, the
    // wolf-lang `e561c6f` witness shape, so the compiled tier's report line for the same
    // program reads `  at <file>:6:5` (`[conf.trap.report]`) and both
    // machines name the same place.
    let output = lupin(&["tests/faults/trap_site.lu"]);
    assert_eq!(output.status.code(), Some(3));
    let stderr = stderr_of(&output);
    assert!(stderr.contains("trap(bounds)"), "{stderr}");
    assert!(stderr.contains("[mem.ub.defined] at 6:5"), "{stderr}");
    assert!(
        !stderr.contains(".."),
        "byte offsets left the human line at is27: {stderr}"
    );

    let output = lupin(&["run", "--json", "tests/faults/trap_site.lu"]);
    assert_eq!(output.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&output).trim()).expect("one JSON record");
    assert_eq!(value["verdict"], "trap(bounds)");
    assert_eq!(value["x-trap-span"][0], 145, "{value}");
    assert_eq!(value["x-trap-span"][1], 150, "{value}");
}

#[test]
fn the_front_door_static_rejection_exits_2() {
    let file = format!(
        "{}/corpus/grammar/structlit_cond.lu",
        wolf_interp::upstream_root()
    );
    let output = lupin(&["run", &file]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr_of(&output).contains("E0006"),
        "{}",
        stderr_of(&output)
    );
}

#[test]
fn the_front_door_unsupported_explains_itself_and_exits_4() {
    // `errors.lu` needs std surface no pinned document specifies (the seed
    // file's `acquire`/`release`). Until #189 this was `comptime.lu`, which
    // the closed attribute set now refuses E0817 at resolve.
    let file = format!("{}/corpus/errors.lu", wolf_interp::upstream_root());
    let output = lupin(&["run", &file]);
    assert_eq!(output.status.code(), Some(4));
    assert!(
        stderr_of(&output).contains("unsupported:"),
        "{}",
        stderr_of(&output)
    );
}

#[test]
fn the_stdin_door_reads_a_program_with_file_semantics() {
    let squares =
        std::fs::read(manifest_dir().join("examples/squares.lu")).expect("the example exists");
    let output = lupin_with_stdin(&["-"], &manifest_dir(), &squares);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stdout_of(&output), "sum of squares: 30\n");

    // Same semantics as a file: a bare expression is not a compilation unit,
    // so the diagnostic prints and the static-rejection code reports it —
    // E0203, a top-level token that starts no declaration (wolf-interp#175;
    // E0201 before #189).
    let output = lupin_with_stdin(&["-"], &manifest_dir(), b"1 + 1\n");
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr_of(&output).contains("E0203"),
        "{}",
        stderr_of(&output)
    );

    // The explicit spelling routes identically, and a trap exits 3 here too.
    let overflow =
        std::fs::read(manifest_dir().join("examples/overflow.lu")).expect("the example exists");
    let output = lupin_with_stdin(&["run", "-"], &manifest_dir(), &overflow);
    assert_eq!(output.status.code(), Some(3));
    assert!(
        stderr_of(&output).contains("trap(overflow)"),
        "{}",
        stderr_of(&output)
    );
}

#[test]
fn run_json_is_the_record_surface_and_the_tool_exits_zero() {
    // `run --json` = what conform-run does at the front door: the record
    // carries the outcome, the tool exits 0 ([proto.invoke.exit]).
    let output = lupin(&["run", "--json", "examples/overflow.lu"]);
    assert_eq!(output.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&output).trim()).expect("one JSON object");
    assert_eq!(schema::validate(&value), Ok(()));
    assert_eq!(value["impl"], "lupin");
    // The package is the authority; a literal here rots every release
    // (wolf-lang#87 is the same complaint about the binary's own line).
    assert_eq!(value["impl_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(value["verdict"], "trap(overflow)");

    // The stdin record reports `-` as the file — the only spelling it had.
    let squares =
        std::fs::read(manifest_dir().join("examples/squares.lu")).expect("the example exists");
    let output = lupin_with_stdin(&["run", "--json", "-"], &manifest_dir(), &squares);
    assert_eq!(output.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&output).trim()).expect("one JSON object");
    assert_eq!(schema::validate(&value), Ok(()));
    assert_eq!(value["file"], "-");
    assert_eq!(value["verdict"], "exit(0)");
}

#[test]
fn run_surfaces_the_scheduler_controls() {
    let file = format!(
        "{}/corpus/conc/select_seeded.lu",
        wolf_interp::upstream_root()
    );
    let seeded = lupin(&["run", "--seed", "7", "--json", &file]);
    assert_eq!(seeded.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&seeded).trim()).expect("one JSON object");
    assert_eq!(value["seeded"], true);

    let replayed = lupin(&["run", "--schedule", "ev:0", "--json", &file]);
    assert_eq!(replayed.status.code(), Some(0));
    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&replayed).trim()).expect("one JSON object");
    assert_eq!(value["seeded"], true);
}

#[test]
fn eval_prints_the_value_like_the_repl_and_reports_on_the_front_door_scale() {
    let output = lupin(&["eval", "1 + 1"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stdout_of(&output), "2 : i32\n");

    // `-e` is the short spelling of the same door.
    let output = lupin(&["-e", "1 + 1"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stdout_of(&output), "2 : i32\n");

    // A trap renders exactly as the REPL renders it, and exits 3.
    let output = lupin(&["eval", "1 / 0"]);
    assert_eq!(output.status.code(), Some(3));
    assert!(
        stdout_of(&output).contains("trap(div-zero)"),
        "{}",
        stdout_of(&output)
    );

    // A snippet the frontend rejects exits 2.
    let output = lupin(&["eval", "let x ="]);
    assert_eq!(output.status.code(), Some(2));

    // Outside scope exits 4 with the reason printed.
    let output = lupin(&["eval", "acquire()"]);
    assert_eq!(output.status.code(), Some(4));
    assert!(
        stdout_of(&output).contains("unsupported:"),
        "{}",
        stdout_of(&output)
    );
}

#[test]
fn check_is_the_frontend_only_fast_path() {
    let hello = format!("{}/corpus/hello.lu", wolf_interp::upstream_root());
    let output = lupin(&["check", &hello]);
    assert_eq!(output.status.code(), Some(0));
    assert!(
        stdout_of(&output).ends_with("hello.lu: ok\n"),
        "{}",
        stdout_of(&output)
    );

    let bad = format!(
        "{}/corpus/grammar/structlit_cond.lu",
        wolf_interp::upstream_root()
    );
    // One rejection turns the whole invocation red (exit 2), diagnostics on
    // stderr, and the clean file still reports ok.
    let output = lupin(&["check", &hello, &bad]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stdout_of(&output).contains("hello.lu: ok"),
        "{}",
        stdout_of(&output)
    );
    assert!(
        stderr_of(&output).contains("E0006"),
        "{}",
        stderr_of(&output)
    );
}

#[test]
fn bare_lupin_opens_the_repl() {
    let output = lupin_with_stdin(&[], &manifest_dir(), b"1 + 1\n");
    assert_eq!(output.status.code(), Some(0));
    let stdout = stdout_of(&output);
    assert!(stdout.contains("wolf> "), "{stdout}");
    assert!(stdout.contains("2 : i32"), "{stdout}");
}

#[test]
fn a_subcommand_name_wins_over_a_file_of_the_same_name() {
    // The documented collision rule: `lupin repl` opens the REPL even in a
    // directory holding a file named `repl`; that file runs as
    // `lupin run repl`.
    let dir = std::env::temp_dir().join("lupin-collision-test");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let squares =
        std::fs::read(manifest_dir().join("examples/squares.lu")).expect("the example exists");
    std::fs::write(dir.join("repl"), &squares).expect("the collision file writes");

    let output = lupin_with_stdin(&["repl"], &dir, b"");
    assert_eq!(output.status.code(), Some(0));
    assert!(
        stdout_of(&output).starts_with("wolf> "),
        "{}",
        stdout_of(&output)
    );

    let output = lupin_with_stdin(&["run", "repl"], &dir, b"");
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stdout_of(&output), "sum of squares: 30\n");
}

#[test]
fn a_scratch_directory_of_member_false_programs_runs_each_alone() {
    // The wolf-interp#49 live reproducer: three programs share one
    // directory, each carrying exactly one `//! member: false` line, and
    // each builds and runs alone — no E0302 collision on `main`.
    let dir = std::env::temp_dir().join("lupin-d59-scratch-test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    for (name, word) in [
        ("hello.lu", "one"),
        ("world.lu", "two"),
        ("third.lu", "three"),
    ] {
        std::fs::write(
            dir.join(name),
            format!("//! member: false\nfn main() -> !int {{\n    print(\"{word}\")\n    0\n}}\n"),
        )
        .expect("fixture writes");
    }
    for (name, word) in [
        ("hello.lu", "one"),
        ("world.lu", "two"),
        ("third.lu", "three"),
    ] {
        let output = lupin_with_stdin(&["run", name], &dir, b"");
        assert_eq!(
            output.status.code(),
            Some(0),
            "{name}: {}",
            stderr_of(&output)
        );
        assert_eq!(stdout_of(&output), format!("{word}\n"), "{name}");
    }
}

#[test]
fn a_standalone_mark_never_shrinks_the_module_a_build_forms_around_it() {
    // the module-membership asymmetry: plain siblings are shared members of EVERY build, so
    // a plain `main` beside a standalone `main` still collides (E0302), and
    // the note names the escape.
    let dir = std::env::temp_dir().join("lupin-d59-asymmetry-test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(
        dir.join("prog.lu"),
        "//! member: false\nfn main() -> !int {\n    print(\"s\")\n    0\n}\n",
    )
    .expect("fixture writes");
    std::fs::write(
        dir.join("plain.lu"),
        "fn main() -> !int {\n    print(\"plain\")\n    0\n}\n",
    )
    .expect("fixture writes");
    let output = lupin_with_stdin(&["run", "prog.lu"], &dir, b"");
    assert_eq!(output.status.code(), Some(2), "{}", stderr_of(&output));
    let stderr = stderr_of(&output);
    assert!(stderr.contains("E0302"), "{stderr}");
    assert!(
        stderr.contains("`//! member: false`"),
        "escape named: {stderr}"
    );
}

#[test]
fn a_name_defined_in_a_standalone_sibling_is_taught_not_just_missed() {
    // The compiler's E0301 situation (a), this machine's voice: the missing
    // name IS defined next door, in a file that opted out — the note names
    // the file, the marker, and the fix.
    let dir = std::env::temp_dir().join("lupin-d59-teachnote-test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(
        dir.join("main.lu"),
        "fn main() -> !int {\n    print(\"{helper()}\")\n    0\n}\n",
    )
    .expect("fixture writes");
    std::fs::write(
        dir.join("util_test.lu"),
        "fn helper() -> int { 7 }\nfn main() -> !int { 0 }\n",
    )
    .expect("fixture writes");
    let output = lupin_with_stdin(&["run", "main.lu"], &dir, b"");
    assert_eq!(output.status.code(), Some(4), "{}", stderr_of(&output));
    let stderr = stderr_of(&output);
    assert!(stderr.contains("`util_test.lu`"), "{stderr}");
    assert!(stderr.contains("`_test.lu` file name"), "{stderr}");
    assert!(stderr.contains("conf.directive.standalone"), "{stderr}");
}

#[test]
fn version_names_the_binary_the_package_and_the_pairing() {
    // r01 row 7: the version line names the pairing posture — the binary,
    // the package, and "reference interpreter at pin <sha>". The release-stamp rule (r02)
    // adds the build's honesty: a build made exactly at its release tag
    // prints the bare version; any other build carries `+dev.<commit>`,
    // so an off-tag build never claims to be the release.
    let output = lupin(&["--version"]);
    assert_eq!(output.status.code(), Some(0));
    let text = stdout_of(&output).trim_end();
    let base = concat!("lupin ", env!("CARGO_PKG_VERSION"));
    let rest = text
        .strip_prefix(base)
        .unwrap_or_else(|| panic!("the version line opens with the crate version: {text}"));
    let (suffix, tail) = rest
        .split_once(" (wolf-interp, reference interpreter at pin ")
        .unwrap_or_else(|| panic!("the version line names the pairing posture: {text}"));
    if !suffix.is_empty() {
        let build = suffix.strip_prefix("+dev.").unwrap_or_else(|| {
            panic!("an off-tag build spells its suffix `+dev.<commit>`: {text}")
        });
        assert!(
            build == "unknown"
                || (build.len() == 7 && build.chars().all(|c| c.is_ascii_hexdigit())),
            "{text}"
        );
    }
    let pin = tail
        .strip_suffix(')')
        .expect("the version line closes its parenthesis");
    assert_eq!(pin.len(), 7, "{text}");
    assert!(pin.chars().all(|c| c.is_ascii_hexdigit()), "{text}");

    // `-V` is the short spelling.
    let short = lupin(&["-V"]);
    assert_eq!(stdout_of(&short), stdout_of(&output));
}

/// `[proto.record.trap]` (wolf-lang#427; wolf-interp#129 item 2): the record
/// carries `trap_message` — the program's own words for its fault, the second
/// argument of a failing `assert(cond, msg)` — and carries it ONLY there.
/// A trap with no program-supplied text (an `assert` without a message, a
/// division by zero) leaves the key out (honest-absent), and every record
/// lupin writes still passes lupin's own validator. The field is never
/// compared (`[proto.cmp.defined-divergence]`), so this pins the emission,
/// not an agreement.
#[test]
fn a_failing_assert_s_message_rides_the_record_and_nothing_else_carries_one() {
    // One directory per program: a directory is a module, and two
    // `main`s in one directory are E0302, not two programs.
    let program = |name: &str, source: &str| -> std::path::PathBuf {
        let dir = std::env::temp_dir()
            .join("lupin-is54-trap-message")
            .join(name.trim_end_matches(".lu"));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let path = dir.join("main.lu");
        std::fs::write(&path, source).expect("writable");
        path
    };
    let cases: [(&str, &str, Option<&str>); 4] = [
        (
            "with_message.lu",
            "fn main() -> !int {\n    assert(1 == 2, \"one is not two\")\n    0\n}\n",
            Some("one is not two"),
        ),
        (
            "interpolated.lu",
            "fn main() -> !int {\n    let n = 3\n    assert(n < 0, \"n was {n}\")\n    0\n}\n",
            Some("n was 3"),
        ),
        (
            "bare_assert.lu",
            "fn main() -> !int {\n    assert(1 == 2)\n    0\n}\n",
            None,
        ),
        (
            "div_zero.lu",
            "fn main() -> !int {\n    let z = 0\n    print(\"{7 / z}\")\n    0\n}\n",
            None,
        ),
    ];
    for (name, source, want) in cases {
        let path = program(name, source);
        let output = lupin(&["conform-run", path.to_str().expect("utf-8"), "--json"]);
        assert_eq!(output.status.code(), Some(0), "{name}");
        let text = stdout_of(&output).trim().to_owned();
        let value: serde_json::Value = serde_json::from_str(&text).expect("one JSON object");
        assert!(
            value["verdict"]
                .as_str()
                .is_some_and(|v| v.starts_with("trap(")),
            "{name}: {value}"
        );
        match want {
            Some(message) => assert_eq!(value["trap_message"], message, "{name}: {value}"),
            None => assert!(
                value.get("trap_message").is_none(),
                "{name}: no program text, no key: {value}"
            ),
        }
        wolf_interp::schema::validate(&value)
            .unwrap_or_else(|e| panic!("{name}: lupin's own record must validate: {e:?}"));
    }

    // A passing assert traps nothing and carries nothing.
    let path = program(
        "holds.lu",
        "fn main() -> !int {\n    assert(1 == 1, \"never read\")\n    0\n}\n",
    );
    let output = lupin(&["conform-run", path.to_str().expect("utf-8"), "--json"]);
    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&output).trim()).expect("one JSON object");
    assert_eq!(value["verdict"], "exit(0)", "{value}");
    assert!(value.get("trap_message").is_none(), "{value}");
}

/// `[proto.record.pass]` (wolf-lang#427; wolf-interp#129 item 3): a stop at
/// an explicit `--phase` answers `pass` — the ladder's clean stop — and never
/// `unsupported` for a program this machine has no complaint about THROUGH
/// the stop rung, even when a construct it cannot follow sits deeper.
/// `comptime/assert_static.lu` is `unsupported@resolve` on the full ladder;
/// stopped at `parse` it is a clean program and says so.
#[test]
fn an_explicit_phase_stop_is_pass_and_never_unsupported_before_the_refusal() {
    let comptime = format!(
        "{}/corpus/comptime/assert_static.lu",
        wolf_interp::upstream_root()
    );
    let full = lupin(&["conform-run", &comptime, "--json"]);
    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&full).trim()).expect("one JSON object");
    assert_eq!(value["verdict"], "unsupported", "{value}");
    assert_eq!(value["phase_reached"], "resolve", "{value}");

    for phase in ["lex", "parse"] {
        let stopped = lupin(&[
            "conform-run",
            &comptime,
            &format!("--phase={phase}"),
            "--json",
        ]);
        let value: serde_json::Value =
            serde_json::from_str(stdout_of(&stopped).trim()).expect("one JSON object");
        assert_eq!(value["verdict"], "pass", "{phase}: {value}");
        assert_eq!(value["phase_reached"], phase, "{phase}: {value}");
    }

    let hello = format!("{}/corpus/hello.lu", wolf_interp::upstream_root());
    let stopped = lupin(&["conform-run", &hello, "--phase=resolve", "--json"]);
    let value: serde_json::Value =
        serde_json::from_str(stdout_of(&stopped).trim()).expect("one JSON object");
    assert_eq!(value["verdict"], "pass", "{value}");
    assert_eq!(value["phase_reached"], "resolve", "{value}");
    assert!(
        value["stdout_sha256"].is_null(),
        "pass carries no stdout: {value}"
    );
}

/// wolf-lang#437, the lupin half (the shape wolf-lang#454 fixed on the issue): when a
/// diagnostic's span lies OUTSIDE the entry file, the record carries a
/// top-level `files` array — package-relative, `/`-separated, the entry at
/// index 0, then each other file a diagnostic lies in, once, in order of
/// first appearance — and EVERY diagnostic carries an integer `file`
/// indexing it. Otherwise both keys are absent: always for a single-file
/// package, and for a multi-module package whose diagnostics all sit in the
/// entry. Until 0.1.39 a sibling's span read as an entry-file offset
/// pointing at the wrong bytes.
#[test]
fn a_diagnostic_in_a_sibling_module_names_its_file_and_an_entry_one_does_not() {
    let package = |name: &str, main: &str, shapes: &str| -> String {
        let dir = std::env::temp_dir().join(format!("lupin-is54-files-{name}"));
        std::fs::create_dir_all(dir.join("geometry")).expect("scratch dir");
        std::fs::write(dir.join("main.lu"), main).expect("writable");
        std::fs::write(dir.join("geometry/shapes.lu"), shapes).expect("writable");
        dir.join("main.lu").to_str().expect("utf-8").to_owned()
    };
    let observe = |entry: &str| -> serde_json::Value {
        let output = lupin(&["conform-run", entry, "--json"]);
        assert_eq!(output.status.code(), Some(0));
        let value: serde_json::Value =
            serde_json::from_str(stdout_of(&output).trim()).expect("one JSON object");
        wolf_interp::schema::validate(&value)
            .unwrap_or_else(|e| panic!("lupin's own record must validate: {e:?}\n{value}"));
        value
    };
    let main = "use geometry\n\nfn main() -> !int {\n    print(\"{geometry.area(3)}\")\n    0\n}\n";

    // The duplicate is in the SIBLING: E0302 at the second `area`, in
    // `geometry/shapes.lu`, and the record says so.
    let shapes_dup = "//! member: true\n\n/// The square's area.\npub fn area(n: int) -> int { n * n }\n\n/// Again.\npub fn area(n: int) -> int { n + n }\n";
    let value = observe(&package("sibling", main, shapes_dup));
    assert_eq!(value["verdict"], "fail(E0302)", "{value}");
    assert_eq!(
        value["files"],
        serde_json::json!(["main.lu", "geometry/shapes.lu"]),
        "{value}"
    );
    let diagnostics = value["diagnostics"].as_array().expect("an array");
    assert!(!diagnostics.is_empty(), "{value}");
    assert_eq!(diagnostics[0]["code"], "E0302", "{value}");
    assert_eq!(diagnostics[0]["file"], 1, "{value}");
    let second = shapes_dup.rfind("area").expect("the second definition");
    assert_eq!(
        diagnostics[0]["span"],
        serde_json::json!([second, second + 4]),
        "the span is an offset into the SIBLING's bytes: {value}"
    );
    for diagnostic in diagnostics {
        assert!(
            diagnostic["file"].is_u64(),
            "every diagnostic carries file once files exists: {value}"
        );
    }

    // The same package with the fault in the ENTRY: every span is in the
    // entry, so neither key appears.
    let shapes_ok = "//! member: true\n\n/// The square's area.\npub fn area(n: int) -> int { n * n }\n\n/// The square's perimeter.\npub fn perimeter(n: int) -> int { 4 * n }\n";
    let main_dup = "use geometry\n\nfn twice() -> int { 2 }\nfn twice() -> int { 3 }\n\nfn main() -> !int {\n    print(\"{geometry.area(3)}\")\n    0\n}\n";
    let value = observe(&package("entry", main_dup, shapes_ok));
    assert_eq!(value["verdict"], "fail(E0302)", "{value}");
    assert!(value.get("files").is_none(), "{value}");
    assert!(value["diagnostics"][0].get("file").is_none(), "{value}");

    // A single-file program never carries either key.
    let hello = format!("{}/corpus/hello.lu", wolf_interp::upstream_root());
    let value = observe(&hello);
    assert!(value.get("files").is_none(), "{value}");
}
