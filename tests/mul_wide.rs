//! `u64_mul_wide(a, b) -> (low, high)`, the whole product of two 64-bit
//! numbers (`[type.wrap.wide]`).
//!
//! The corpus has programs for it, and each is judged here against its own
//! header as the corpus run judges it. The rows after them are this file's.
//! Each expected product comes from four 32-bit products added here, and the
//! 100,000 random ones also have to be the ones Python's integers give.
//!
//! This machine has no typecheck rung. What the compiler refuses as E0401 or
//! E0402 is declined here by name and never answered.

use std::fmt::Write as _;
use std::path::Path;

use wolf_interp::Observed;
use wolf_interp::directive::parse_header;
use wolf_interp::ledger::{Judgement, judge};
use wolf_interp::protocol::ObservationRecord;

const MAX: u64 = u64::MAX;

fn observe(file: &Path, source: &str) -> (ObservationRecord, Observed) {
    let seen = wolf_interp::observe_record(file, source.as_bytes(), None);
    println!("1666 witness {}: {}", file.display(), seen.0.verdict);
    seen
}

fn corpus(name: &str) -> (ObservationRecord, Observed, Judgement) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(wolf_interp::upstream_root())
        .join("corpus")
        .join(name);
    let source = std::fs::read_to_string(&file).expect("the pinned corpus has it");
    let check = parse_header(&source)
        .expect("a header")
        .check
        .expect("a check");
    let (record, seen) = observe(&file, &source);
    let judgement = judge(&check, &record, &seen.stdout);
    (record, seen, judgement)
}

/// The corpus program's own verdict and output.
fn holds(name: &str) {
    let (record, seen, judgement) = corpus(name);
    assert_eq!(record.verdict.to_string(), "exit(0)", "{name}: {record:?}");
    assert!(
        matches!(judgement, Judgement::Match(_)),
        "{name}: {judgement}\n{}",
        seen.stdout
    );
}

/// Declined with a reason that says this, and nothing printed.
fn declined(name: &str, record: &ObservationRecord, seen: &Observed, says: &str) {
    assert_eq!(
        record.verdict.to_string(),
        "unsupported",
        "{name}: {record:?}"
    );
    let text = serde_json::to_string(record).expect("the record renders");
    assert!(text.contains(says), "{name}: {says:?} in {text}");
    assert_eq!(seen.stdout, "", "{name}");
}

fn run(name: &str, body: &str) -> (ObservationRecord, Observed) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("mul_wide")
        .join(name);
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    let file = dir.join("main.lu");
    let source = format!("fn main() {{\n{body}\n}}\n");
    std::fs::write(&file, &source).expect("the program");
    observe(&file, &source)
}

/// What a program prints that shows both halves of one call.
fn halves(name: &str, before: &str, a: &str, b: &str) -> String {
    let (record, seen) = run(
        name,
        &format!(
            "    {before}\n    let (low, high) = u64_mul_wide({a}, {b})\n    print(\"{{low}} {{high}}\")"
        ),
    );
    assert_eq!(record.verdict.to_string(), "exit(0)", "{name}: {record:?}");
    seen.stdout
}

/// The product from 32-bit parts: no step is wider than 64 bits.
fn by_parts(a: u64, b: u64) -> (u64, u64) {
    let (a_low, a_high) = (a & 0xffff_ffff, a >> 32);
    let (b_low, b_high) = (b & 0xffff_ffff, b >> 32);
    let bottom = a_low * b_low;
    let one = a_high * b_low + (bottom >> 32);
    let two = a_low * b_high + (one & 0xffff_ffff);
    (
        (two << 32) | (bottom & 0xffff_ffff),
        a_high * b_high + (one >> 32) + (two >> 32),
    )
}

fn line((low, high): (u64, u64)) -> String {
    format!("{low} {high}\n")
}

#[test]
fn the_corpus_values_hold() {
    holds("typecheck/mul_wide_values.lu");
}

#[test]
fn operands_run_once_and_either_half_stands_alone() {
    holds("typecheck/mul_wide_halves.lu");
}

#[test]
fn literals_take_the_parameters_type() {
    holds("typecheck/mul_wide_literals.lu");
}

#[test]
fn module_constants_have_both_halves() {
    holds("comptime/mul_wide_const.lu");
}

#[test]
fn a_modules_own_function_wins() {
    holds("lints/shadow_mul_wide.lu");
    let (record, ..) = corpus("lints/shadow_mul_wide.lu");
    let codes: Vec<String> = record
        .warnings
        .iter()
        .flatten()
        .map(|w| w.code.clone())
        .collect();
    assert_eq!(codes, ["W0304"]);
}

#[test]
fn a_product_allocates_nothing() {
    holds("memory/region_mul_wide_free.lu");
}

#[test]
fn the_corpus_refusals_are_declined() {
    for (name, says) in [
        ("mul_wide_u64_value", "takes two `wrapping[u64]`"),
        ("mul_wide_signed_value", "takes two `wrapping[u64]`"),
        (
            "mul_wide_one_argument",
            "takes 2 arguments, but this call passes 1",
        ),
        (
            "mul_wide_three_arguments",
            "takes 2 arguments, but this call passes 3",
        ),
    ] {
        let (record, seen, _) = corpus(&format!("typecheck/{name}.lu"));
        declined(name, &record, &seen, says);
    }
}

/// The squares at the edges, each written as a program would write it.
#[test]
fn the_edges_squared() {
    for (name, text, value) in [
        ("zero", "0", 0),
        ("one", "1", 1),
        ("two32", "4294967296", 1 << 32),
        ("two63", "9223372036854775808", 1 << 63),
        ("max", "18446744073709551615", MAX),
    ] {
        let expected = line(by_parts(value, value));
        assert_eq!(
            halves(name, "", text, text),
            expected,
            "{text} written twice"
        );
        let bound = format!("let x: wrapping[u64] = {text}");
        assert_eq!(halves(name, &bound, "x", "x"), expected, "{text} bound");
    }
    assert_eq!(line(by_parts(MAX, MAX)), "1 18446744073709551614\n");
}

#[test]
fn a_hundred_thousand_random_products() {
    let (record, seen) = run(
        "random",
        "    var s: wrapping[u64] = 0x9e3779b97f4a7c15
    for _ in 0..100000 {
        s = s ^ (s << 13)
        s = s ^ (s >> 7)
        s = s ^ (s << 17)
        let a = s
        s = s ^ (s << 13)
        s = s ^ (s >> 7)
        s = s ^ (s << 17)
        let (low, high) = u64_mul_wide(a, s)
        print(\"{low} {high}\")
    }",
    );
    assert_eq!(
        record.verdict.to_string(),
        "exit(0)",
        "{:?}",
        record.verdict
    );
    let mut s: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut step = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut expected = String::new();
    for _ in 0..100_000 {
        let (a, b) = (step(), step());
        let (low, high) = by_parts(a, b);
        writeln!(expected, "{low} {high}").expect("a String");
    }
    let differ = seen
        .stdout
        .lines()
        .zip(expected.lines())
        .position(|(seen, want)| seen != want);
    assert_eq!(differ, None, "the first product that differs");
    assert_eq!(seen.stdout.len(), expected.len());
    // The same lines written with Python\'s integers have this digest.
    assert_eq!(
        record.stdout_sha256.as_deref(),
        Some("b17fb86edd48e0d6548afdded426779f4866846091830a4f135ce609feb45b5e")
    );
}

/// A term of literals is computed in `wrapping[u64]` before the call.
#[test]
fn a_term_wraps_before_the_call() {
    for (name, term, value) in [
        ("sum", "18446744073709551615 + 2", 1),
        ("shift", "1 << 65", 2),
        ("group", "(18446744073709551615 + 2) * 3", 3),
        ("below", "0 - 1", MAX),
        ("half", "(18446744073709551615 + 3) / 2", 1),
        ("not", "!0", MAX),
        ("not_term", "!0 - 1", MAX - 1),
    ] {
        assert_eq!(
            halves(name, "", term, "5"),
            line(by_parts(value, 5)),
            "{term} first"
        );
        assert_eq!(
            halves(name, "", "5", term),
            line(by_parts(5, value)),
            "{term} second"
        );
    }
}

/// The answers are `wrapping[u64]` too: `1 - 2` wraps and does not trap.
#[test]
fn the_halves_wrap() {
    let (record, seen) = run(
        "wrap",
        "    let (low, high) = u64_mul_wide(18446744073709551615, 18446744073709551615)
    print(\"{low - 2} {high + 3}\")",
    );
    assert_eq!(record.verdict.to_string(), "exit(0)", "{record:?}");
    assert_eq!(seen.stdout, "18446744073709551615 1\n");
}

/// The compiler's E0415. Read at run time, a literal that does not fit is the
/// overflow trap, as it is at an annotated binding.
#[test]
fn a_literal_outside_the_type_traps() {
    for (name, text) in [
        ("over", "18446744073709551616"),
        ("under", "-1"),
        ("over_in_a_term", "18446744073709551616 + 1"),
    ] {
        let (record, seen) = run(
            name,
            &format!("    print(\"{{u64_mul_wide({text}, 5).0}}\")"),
        );
        assert_eq!(
            record.verdict.to_string(),
            "trap(overflow)",
            "{text}: {record:?}"
        );
        assert_eq!(seen.stdout, "");
    }
}

/// E0401: no value of another type is read as `wrapping[u64]`, on either side.
#[test]
fn a_value_of_another_type_is_declined() {
    for (name, ty, value) in [
        ("u64", "u64", "3"),
        ("int", "int", "3"),
        ("i64", "wrapping[i64]", "3"),
        ("u32", "wrapping[u32]", "3"),
        ("saturating", "saturating[u64]", "3"),
        ("float", "f64", "3.0"),
        ("str", "str", "\"3\""),
    ] {
        for call in ["x, 5", "5, x", "x + x, 5"] {
            if call.contains('+') && ty == "str" {
                continue;
            }
            let body =
                format!("    let x: {ty} = {value}\n    print(\"{{u64_mul_wide({call}).0}}\")");
            let (record, seen) = run(name, &body);
            declined(
                &format!("{ty}: {call}"),
                &record,
                &seen,
                "takes two `wrapping[u64]`",
            );
        }
    }
}

#[test]
fn no_argument_is_declined() {
    let (record, seen) = run("none", "    print(\"{u64_mul_wide().0}\")");
    declined(
        "none",
        &record,
        &seen,
        "takes 2 arguments, but this call passes 0",
    );
}

/// The clause: "it used as a value is the builtin-as-value refusal".
#[test]
fn the_function_is_no_value() {
    let (record, seen) = run(
        "value",
        "    let f = u64_mul_wide\n    let x: wrapping[u64] = 3\n    print(\"{f(x, x).0}\")",
    );
    declined(
        "value",
        &record,
        &seen,
        "`u64_mul_wide` is a builtin and no value",
    );
}

/// `uint` has no type of its own on this machine
/// (`docs/approximation-contract.md` §6.9), so this runs. Whether the clause
/// admits it is the type checker's question.
#[test]
fn a_wrapping_uint_is_a_wrapping_u64_here() {
    let before = "let x: wrapping[uint] = 18446744073709551615";
    assert_eq!(halves("uint", before, "x", "x"), line(by_parts(MAX, MAX)));
}

/// A literal that comes out of a block has met no type. It is declined, not
/// computed at another width.
#[test]
fn a_literal_from_a_block_is_declined() {
    let (record, seen) = run(
        "block",
        "    print(\"{u64_mul_wide(if true { 1 << 65 } else { 0 }, 5).0}\")",
    );
    declined("block", &record, &seen, "takes two `wrapping[u64]`");
}
