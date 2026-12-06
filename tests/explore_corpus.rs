//! The explorer over the pinned corpus — `7a0de96a`'s determinism-taxonomy proof.
//!
//! spec/03 §5 (`sched-ev/0`) and spec/06 `[proto.seed]` promise that a
//! conforming program's observable behavior is a function of its schedule
//! *seed alone* — and a safe-tier program with no deliberate order dependence
//! must be observably identical on **every** schedule (the DRF-SC claim, D14).
//! This suite runs the explorer over the whole `conc/` litmus tier as proof:
//! any file that is not schedule-independent would fail here as a
//! top-severity finding, named rather than absorbed.
//!
//! Everything below is bounded exhaustive: the budgets close the frontier on
//! every file (asserted), so "no divergent schedule was found" means "none
//! exists", not "we stopped looking".

use std::path::{Path, PathBuf};

use wolf_interp::explore::{self, Options};

fn corpus_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(wolf_interp::upstream_root())
        .join("corpus")
}

fn explore_file(relative: &str, options: &Options) -> explore::Report {
    let path = corpus_root().join(relative);
    wolf_interp::explore_file(&path, options, None)
        .unwrap_or_else(|e| panic!("{relative}: cannot explore: {e}"))
}

fn dpor() -> Options {
    Options {
        max_schedules: 20_000,
        ..Options::default()
    }
}

/// Every file of the `conc/` tier, with the schedule-space size the explorer
/// establishes for it (DPOR classes / naive DFS schedules) and the one
/// verdict all of them produce. This ledger is the sprint's exploration
/// record: a count moving is a machine or corpus change worth a commit
/// message; a file leaving green is a finding.
const CONC_LEDGER: &[(&str, u64, u64, &str)] = &[
    ("conc/cancel_sibling.lu", 2, 2, "exit(0)"),
    ("conc/freeze_publish.lu", 2, 2, "exit(0)"),
    ("conc/message_passing.lu", 1, 1, "exit(0)"),
    // Self-contained since the s20 S-batch (S-5 resolved): it RUNS, and the
    // kill-skips-defers outcome is schedule-independent — only the owner's
    // `released` prints, on every schedule.
    ("conc/proc_kill_defers.lu", 1, 1, "exit(0)"),
    ("conc/select_seeded.lu", 2, 2, "exit(0)"),
    ("conc/when_multi.lu", 2, 2, "exit(0)"),
];

/// The `conc/` files the corpus pins as STATIC rejections (`fail(E11xx)`).
/// Issue #22: the explorer runs the same admission ladder as `run`, so these
/// refuse exploration with the run door's own diagnostic — the same binary
/// must never certify a program it refuses to run. (`store_buffer` and
/// `chan_unsendable` sat in the ledger above until 0.1.7, explored through
/// the bypass this test now pins shut.)
const CONC_REFUSED: &[(&str, &str)] = &[
    ("conc/chan_unsendable.lu", "E1102"),
    ("conc/store_buffer.lu", "E1101"),
    ("conc/when_nested.lu", "E1103"),
];

#[test]
fn statically_rejected_conc_files_refuse_exploration() {
    for (relative, code) in CONC_REFUSED {
        let path = corpus_root().join(relative);
        let err = wolf_interp::explore_file(&path, &dpor(), None).expect_err(relative);
        assert!(
            err.contains(code),
            "{relative}: the refusal must carry the run door's {code}, got: {err}"
        );
        assert!(
            err.contains("same admission ladder"),
            "{relative}: the refusal names the unified ladder, got: {err}"
        );
    }
}

#[test]
fn every_conc_litmus_is_schedule_independent_within_a_closed_frontier() {
    let mut findings = Vec::new();
    for (relative, dpor_schedules, naive_schedules, verdict) in CONC_LEDGER {
        let report = explore_file(relative, &dpor());
        assert!(
            !report.frontier_open,
            "{relative}: the budget must close the frontier for the proof to be one"
        );
        assert_eq!(
            report.schedules, *dpor_schedules,
            "{relative}: the explored class count moved"
        );
        if !report.green() {
            findings.push(format!(
                "  {relative}: {} distinct outcome(s), divergence={:?}, oracle failures={:?}",
                report.outcomes.len(),
                report.divergence,
                report.oracle_failures
            ));
            continue;
        }
        assert_eq!(&report.outcomes[0].verdict, verdict, "{relative}");
        assert_eq!(
            report.outcomes[0].leaks, 0,
            "{relative}: leaked on some schedule"
        );
        assert!(report.outcomes[0].forest_ok, "{relative}");

        // The naive DFS baseline agrees on every conclusion — identical
        // bug-finding, only the schedule count may differ.
        let baseline = explore_file(
            relative,
            &Options {
                naive: true,
                ..dpor()
            },
        );
        assert!(!baseline.frontier_open, "{relative} (naive)");
        assert_eq!(baseline.schedules, *naive_schedules, "{relative} (naive)");
        assert!(baseline.schedules >= report.schedules, "{relative}");
        let a: Vec<u128> = report.outcomes.iter().map(|o| o.digest).collect();
        let b: Vec<u128> = baseline.outcomes.iter().map(|o| o.digest).collect();
        assert_eq!(
            a, b,
            "{relative}: DPOR and naive DFS must find the same outcomes"
        );
    }
    assert!(
        findings.is_empty(),
        "SCHEDULE-DEPENDENT corpus files — a top-severity finding, triage per \
         [proto.cmp.triage] (the spec document is the defendant first):\n{}",
        findings.join("\n")
    );
}

#[test]
fn the_flagged_multiopen_litmuses_hold_their_invariant_over_their_whole_space() {
    // `memory/region_multiopen_ok.lu` is FLAGGED FOR `7a0de96a` MODEL CHECKING in
    // its own header. Single-task files have exactly one schedule — the
    // model check is trivial and the answer definitive: the forest invariant
    // holds over the entire (unit) space. The concurrent multiopen spaces
    // live in `tests/explore_machine.rs::no_schedule_breaks_the_multiopen_forest_invariant`.
    for relative in [
        "memory/region_multiopen_ok.lu",
        "memory/region_multiopen_swap.lu",
    ] {
        let report = explore_file(relative, &dpor());
        assert!(report.green(), "{relative}: {report:?}");
        assert_eq!(report.schedules, 1, "{relative}: single-task, unit space");
        assert!(!report.frontier_open, "{relative}");
        assert_eq!(report.outcomes[0].verdict, "exit(0)", "{relative}");
        assert!(report.outcomes[0].forest_ok, "{relative}");
        assert_eq!(report.outcomes[0].leaks, 0, "{relative}");
    }
}

#[test]
fn the_wide_seed_corpus_stays_deterministic_under_exploration() {
    // Three flagship programs outside the conc tier (hello is the control;
    // the count exercise on a map alone is wolf-lang#324's chapter-5 program;
    // `wordcount.lu` is THE canonical program, the syntax bake-off sample
    // from reports/05): exploring them is cheap and pins "sequential
    // programs have exactly one schedule".
    //
    // `wordcount.lu` stood out of this list for exactly one release. Its
    // `tally[w] += 1` became E0417 under wolf-lang#324's `[mem.map.absent]`
    // (DIV-2026-022, wolf-lang#341) and it stopped reaching the scheduler at
    // all; wolf-lang#350 re-pinned the line to the clause's own spelling,
    // `tally[w] = (tally[w] else 0) + 1`, and the seed program is back with
    // its `exit(2)` usage path.
    for (relative, verdict) in [
        ("hello.lu", "exit(0)"),
        ("memory/map_count.lu", "exit(0)"),
        ("wordcount.lu", "exit(2)"),
    ] {
        let report = explore_file(relative, &dpor());
        assert!(report.green(), "{relative}: {report:?}");
        assert_eq!(report.schedules, 1, "{relative}");
        assert_eq!(&report.outcomes[0].verdict, verdict, "{relative}");
    }
}
