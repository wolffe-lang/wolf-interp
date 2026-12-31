//! `f64_bits(x: f64) -> u64` and `f64_from_bits(b: u64) -> f64`, the bits of
//! a float (`[type.float.bits]`), with what the clauses beside it promise: a
//! move keeps every bit (`[type.float.move]`), unary minus flips the sign bit
//! alone (`[type.float.neg]`), arithmetic promises only that a NaN is one
//! (`[type.float.nan]`), and a NaN prints `nan` (`[type.interp.nonfinite]`).
//!
//! One directory per row under `tests/fixtures/float_bits/`, each the
//! compiler's corpus row byte for byte. They were judged here before the pinned
//! corpus had them, against their own headers, as the corpus run judges a row
//! (`ledger::judge`); the pin has carried the same rows since 44dc409d. Of the five rows the compiler refuses (E0401, E0402)
//! four are declined here by name, since this machine has no typecheck rung;
//! the fifth hands `f64_bits` an `f32`, and every float here is an `f64`
//! (`docs/approximation-contract.md` §6.9), so it runs.

use std::fmt::Write as _;
use std::path::Path;

use wolf_interp::Observed;
use wolf_interp::directive::{Check, parse_header};
use wolf_interp::ledger::{Judgement, judge};
use wolf_interp::protocol::ObservationRecord;

struct Row {
    record: ObservationRecord,
    seen: Observed,
    judgement: Judgement,
}

fn observe_at(file: &Path, source: &str) -> Row {
    let directives = parse_header(source).expect("the row's header parses");
    let check: Check = directives.check.expect("the row states a check");
    let (record, seen) = wolf_interp::observe_record(file, source.as_bytes(), None);
    let judgement = judge(&check, &record, &seen.stdout);
    Row {
        record,
        seen,
        judgement,
    }
}

fn observe(name: &str) -> Row {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/float_bits")
        .join(name)
        .join("main.lu");
    let source = std::fs::read_to_string(&file).expect("the row carries its main.lu");
    observe_at(&file, &source)
}

/// A program of this file's own, under the target's scratch space.
fn observe_text(name: &str, body: &str) -> Row {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("float_bits")
        .join(name);
    std::fs::create_dir_all(&dir).expect("the scratch directory");
    let file = dir.join("main.lu");
    let source = format!("//! check: run(exit=0)\n//! phase: run\n\n{body}");
    std::fs::write(&file, &source).expect("the program");
    observe_at(&file, &source)
}

/// `exit(0)` with the header's stdout.
fn runs(name: &str) {
    let row = observe(name);
    assert_eq!(
        row.record.verdict.to_string(),
        "exit(0)",
        "{name}: {:?}",
        row.record
    );
    assert!(
        matches!(row.judgement, Judgement::Match(_)),
        "{name}: {}\n{}",
        row.judgement,
        row.seen.stdout
    );
}

/// The compiler's static refusal, declined here with a reason naming the
/// function and never run to an answer.
fn declines(name: &str, says: &str) {
    let row = observe(name);
    assert_eq!(
        row.record.verdict.to_string(),
        "unsupported",
        "{name}: {:?}",
        row.record
    );
    let record = serde_json::to_string(&row.record).expect("the record renders");
    assert!(record.contains(says), "{name}: {says:?} in {record}");
    assert_eq!(row.seen.stdout, "", "{name}: nothing printed");
}

#[test]
fn written_values_have_their_encodings() {
    runs("float_bits_values");
}

#[test]
fn encodings_build_their_values() {
    runs("float_from_bits_values");
}

#[test]
fn every_pattern_round_trips() {
    runs("float_bits_round_trip");
}

#[test]
fn every_move_keeps_the_bits() {
    runs("float_bits_moves");
}

#[test]
fn a_pool_keeps_the_bits() {
    runs("float_bits_pool");
}

#[test]
fn a_move_between_tasks_keeps_the_bits() {
    runs("float_bits_tasks");
}

#[test]
fn minus_flips_the_sign_bit_alone() {
    runs("float_bits_minus");
}

#[test]
fn a_nan_prints_nan_and_infinities_print_inf() {
    runs("float_nonfinite_text");
}

#[test]
fn module_constants_keep_the_bits() {
    runs("float_bits_const");
}

#[test]
fn a_modules_own_name_wins() {
    runs("shadow_float_bits");
}

#[test]
fn literals_and_literal_terms_adopt_the_parameter_type() {
    runs("float_bits_literals");
}

#[test]
fn arithmetic_answers_a_nan_and_no_more_is_asked() {
    runs("float_nan_arithmetic");
}

#[test]
fn an_int_value_is_declined() {
    declines("float_bits_int_value", "`f64_bits` takes an `f64`");
}

#[test]
fn a_wrapping_value_is_declined() {
    declines("float_from_bits_wrapping", "`f64_from_bits` takes a `u64`");
}

/// Not a disagreement about the program: the width is the checker's.
#[test]
fn an_f32_value_runs_as_the_one_float_shape() {
    let row = observe("float_bits_f32");
    assert_eq!(
        row.record.verdict.to_string(),
        "exit(0)",
        "{:?}",
        row.record
    );
    assert!(!row.judgement.is_mismatch(), "{}", row.judgement);
}

#[test]
fn a_wrong_count_is_declined() {
    declines("float_bits_no_argument", "`f64_bits` takes 1 argument");
    declines(
        "float_from_bits_two_arguments",
        "`f64_from_bits` takes 1 argument",
    );
}

/// A literal no `u64` holds is the compiler's E0415; the run's reading of a
/// literal that does not fit is the overflow trap.
#[test]
fn a_literal_outside_u64_traps_overflow() {
    for (name, literal) in [("under", "-1"), ("over", "18446744073709551616")] {
        let row = observe_text(
            name,
            &format!("fn main() {{\n    print(\"{{f64_from_bits({literal})}}\")\n}}\n"),
        );
        assert_eq!(
            row.record.verdict.to_string(),
            "trap(overflow)",
            "{literal}: {:?}",
            row.record
        );
    }
}

/// 4096 seeded patterns: the round trip and the sign flip of each, against
/// this file's own arithmetic on the integers.
#[test]
fn seeded_patterns_round_trip_and_negate() {
    let row = observe_text(
        "sweep",
        "fn main() {\n    var s: wrapping[u64] = 0x9e3779b97f4a7c15\n    var i = 0\n    while i < 4096 {\n        s = s ^ (s << 13)\n        s = s ^ (s >> 7)\n        s = s ^ (s << 17)\n        let p = s as u64\n        let v = f64_from_bits(p)\n        print(\"{f64_bits(v):016x} {f64_bits(-v):016x}\")\n        i += 1\n    }\n}\n",
    );
    let mut s: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut want = String::new();
    for _ in 0..4096 {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        writeln!(want, "{s:016x} {:016x}", s ^ (1 << 63)).expect("a string takes it");
    }
    assert_eq!(
        row.record.verdict.to_string(),
        "exit(0)",
        "{:?}",
        row.record
    );
    assert_eq!(row.seen.stdout.lines().count(), 4096);
    assert_eq!(row.seen.stdout, want);
}
