//! #435 — `(mut xs).copy_within(src: range[int], to: int)`, a range copy
//! inside one list (`[mem.list.copy-within]`, wolf-lang#1377).
//!
//! After the call `xs[to + k]` holds what `xs[src.start + k]` held before it,
//! for every `0 <= k < n` with `n = src.end - src.start`; nothing else
//! changes, and the two ranges may overlap either way (a copy through a
//! temporary list). Outside the domain `0 <= src.start <= src.end <= xs.len`,
//! `0 <= to <= xs.len - n` the call traps `bounds` before any element changes.
//! An element type that reaches storage (`[mem.region.scalar]`), a type
//! parameter included, is E1017 at the call. The call reads the whole list,
//! is a mutating use under a `for` over it, and allocates nothing.
//!
//! One directory per row under `tests/fixtures/list_copy_within_is435/`, each
//! the compiler's corpus row byte for byte (wolf-lang trunk `837d0de37`,
//! `corpus/memory/list_copy_within*.lu`). Each row is judged against its own
//! header as the corpus run judges a row (`ledger::judge`): the run rows and
//! the E1017 rows match, and the E1001 and E1013 rows answer with their
//! `[conf.trap.map]` counterparts. One run row, `_struct`, also meets the open
//! #173 in its checksum loop, which is not this method's; it is run as written
//! and with that one binding declared. The rows reach the corpus run itself at
//! the next pin bump.

use std::path::Path;

use wolf_interp::Observed;
use wolf_interp::directive::{Check, parse_header};
use wolf_interp::ledger::{Judgement, judge};
use wolf_interp::protocol::ObservationRecord;

struct Row {
    source: String,
    record: ObservationRecord,
    seen: Observed,
    judgement: Judgement,
}

fn observe(name: &str) -> Row {
    observe_edited(name, None)
}

/// The row, with `edit`'s one replacement made in its source first. An
/// edited row is written to its own directory under the target's scratch
/// space and run from there, since a program's directory is its module and
/// is loaded from disk.
fn observe_edited(name: &str, edit: Option<(&str, &str)>) -> Row {
    let mut file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("list_copy_within_is435")
        .join(name)
        .join("main.lu");
    let mut source = std::fs::read_to_string(&file).expect("the row carries its main.lu");
    if let Some((from, to)) = edit {
        assert_eq!(
            source.matches(from).count(),
            1,
            "{name}: one {from:?} to edit"
        );
        source = source.replacen(from, to, 1);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("list_copy_within_is435")
            .join(format!("{name}-edited"));
        std::fs::create_dir_all(&dir).expect("the scratch directory");
        file = dir.join("main.lu");
        std::fs::write(&file, &source).expect("the edited row");
    }
    let directives = parse_header(&source).expect("the row's header parses");
    let check: Check = directives.check.expect("the row states a check");
    let (record, seen) = wolf_interp::observe_record(&file, source.as_bytes(), None);
    let judgement = judge(&check, &record, &seen.stdout);
    Row {
        source,
        record,
        seen,
        judgement,
    }
}

/// The byte span of the only occurrence of `text` in the row.
fn span_of(source: &str, text: &str) -> [u64; 2] {
    let start = source.find(text).expect("the row spells the call");
    assert_eq!(
        source.matches(text).count(),
        1,
        "the call is spelled once: {text}"
    );
    [start as u64, (start + text.len()) as u64]
}

/// A run row: `exit(0)` with the header's stdout, byte for byte.
fn runs(name: &str, stdout: &str) {
    let row = observe(name);
    assert_eq!(
        row.record.verdict.to_string(),
        "exit(0)",
        "{name}: {:?}",
        row.record
    );
    assert_eq!(row.seen.stdout, stdout, "{name}: the header's stdout");
    assert!(
        matches!(row.judgement, Judgement::Match(_)),
        "{name}: {}",
        row.judgement
    );
}

/// A domain row: `trap(bounds)` at the call, having printed only its
/// `before` line, so no element changed and nothing after ran.
fn traps_bounds(name: &str, call: &str) {
    let row = observe(name);
    assert_eq!(
        row.record.verdict.to_string(),
        "trap(bounds)",
        "{name}: {:?}",
        row.record
    );
    assert_eq!(
        row.seen.stdout, "before 0 9\n",
        "{name}: only the before line"
    );
    assert_eq!(
        row.record.extensions.get("x-trap-span"),
        Some(&serde_json::json!(span_of(&row.source, call))),
        "{name}: the trap sits at the call: {:?}",
        row.record
    );
    let message = row.seen.trap.map(|t| t.message).unwrap_or_default();
    assert!(
        message.contains("[mem.list.copy-within]"),
        "{name}: the trap names the clause: {message}"
    );
    assert!(
        matches!(row.judgement, Judgement::Match(_)),
        "{name}: {}",
        row.judgement
    );
}

/// A row the compiler refuses with E1017: this machine refuses it too, at the
/// resolve rung, with the code and the call's span.
fn refuses_e1017(name: &str, call: &str) {
    let row = observe(name);
    assert_eq!(
        row.record.verdict.to_string(),
        "fail(E1017)",
        "{name}: {:?}",
        row.record
    );
    let first = row
        .record
        .diagnostics
        .iter()
        .find(|d| d.severity != "warning")
        .map(|d| (d.code.clone(), d.span));
    assert_eq!(
        first,
        Some(("E1017".to_owned(), span_of(&row.source, call))),
        "{name}: E1017 at the call: {:?}",
        row.record
    );
    let words = row.seen.diagnostic.map(|d| d.message).unwrap_or_default();
    assert!(
        words.contains("reaches storage") || words.contains("may reach storage"),
        "{name}: the diagnostic says why: {words}"
    );
    assert!(
        matches!(row.judgement, Judgement::Match(_)),
        "{name}: {}",
        row.judgement
    );
}

/// A row whose static code has a `[conf.trap.map]` counterpart: the run traps
/// with exactly that kind at the call, having printed `stdout`.
fn traps_counterpart(name: &str, kind: &str, call: &str, stdout: &str) {
    let row = observe(name);
    assert_eq!(
        row.record.verdict.to_string(),
        format!("trap({kind})"),
        "{name}: {:?}",
        row.record
    );
    assert_eq!(row.seen.stdout, stdout, "{name}: stdout before the trap");
    assert_eq!(
        row.record.extensions.get("x-trap-span"),
        Some(&serde_json::json!(span_of(&row.source, call))),
        "{name}: the trap sits at the call: {:?}",
        row.record
    );
    assert!(
        matches!(row.judgement, Judgement::DynamicCounterpart(_)),
        "{name}: {}",
        row.judgement
    );
}

#[test]
fn every_overlap_and_edge_copies_as_through_a_temporary() {
    runs(
        "list_copy_within",
        "down 0 30 40 50 60 70 80 70 80 90 same=true\n\
         up 0 10 20 10 20 30 40 50 60 90 same=true\n\
         disjoint-down 60 70 80 30 40 50 60 70 80 90 same=true\n\
         disjoint-up 0 10 20 30 40 50 60 0 10 20 same=true\n\
         empty-at-end 0 10 20 30 40 50 60 70 80 90 same=true\n\
         onto-itself 0 10 20 30 40 50 60 70 80 90 same=true\n\
         whole 0 10 20 30 40 50 60 70 80 90 same=true\n\
         inclusive 0 10 20 30 40 0 10 20 80 90\n\
         bound 70 80 90 30 40 50 60 70 80 90\n\
         header-arg 10 20 30 40 50 60 70 80 90 90\n\
         empty-list 0\n\
         read-around 0 20 30 30\n",
    );
}

/// The struct row's checksum, `print_of`, starts `var h = 0` and then
/// assigns `h` an `int` expression. The compiler types `h` `int` from that
/// later use (`[type.numlit.value]`); this machine keeps the literal's `i32`
/// (the open #173), so `h * 131` overflows before the first line prints. That
/// is the row as written, below. Here the row runs with that one binding
/// declared `int`, which is the type the compiler gives it, so every element
/// type's copy is still checked against the header's answer.
#[test]
fn every_storage_free_element_type_is_copied() {
    let row = observe_edited(
        "list_copy_within_struct",
        Some(("var h = 0\n", "var h: int = 0\n")),
    );
    assert_eq!(
        row.record.verdict.to_string(),
        "exit(0)",
        "{:?}",
        row.record
    );
    assert_eq!(
        row.seen.stdout,
        "up print=178575818 first=112 last=51 same=true\n\
         down print=64180574 first=32 last=66 same=true\n\
         enum p 123 p 123 p 456\n\
         tuple 1t 3t 4f 4f\n\
         byte 97 98 99 97 98 99\n\
         distinct 6 7 7\n"
    );
    assert!(
        matches!(row.judgement, Judgement::Match(_)),
        "{}",
        row.judgement
    );
}

/// The struct row as written: the open #173 traps `overflow` in its
/// checksum, at `h * 131`, before anything prints. A mismatch by the ledger,
/// and not this method's: when #173 lands this test turns red and the row
/// answers its header.
#[test]
fn the_struct_row_as_written_meets_the_open_literal_default_divergence() {
    let row = observe("list_copy_within_struct");
    assert_eq!(
        row.record.verdict.to_string(),
        "trap(overflow)",
        "{:?}",
        row.record
    );
    assert_eq!(row.seen.stdout, "");
    assert_eq!(
        row.record.extensions.get("x-trap-span"),
        Some(&serde_json::json!(span_of(&row.source, "h * 131"))),
        "{:?}",
        row.record
    );
    assert!(row.judgement.is_mismatch(), "{}", row.judgement);
}

#[test]
fn the_arguments_are_values_so_an_origin_scope_does_not_shift_them() {
    runs("list_copy_within_origin", "10 50\n10 20 20 50\n");
}

#[test]
fn the_copy_charges_no_region_inner_or_outer() {
    runs("list_copy_within_region", "32 63 inner=0 outer=0\n");
}

#[test]
fn a_source_range_past_the_end_traps_bounds_before_any_change() {
    traps_bounds(
        "list_copy_within_bounds_end",
        "(mut xs).copy_within(8..11, 0)",
    );
}

#[test]
fn the_most_negative_destination_traps_bounds_never_overflow() {
    traps_bounds(
        "list_copy_within_bounds_negative",
        "(mut xs).copy_within(0..2, far)",
    );
}

#[test]
fn a_reversed_source_range_traps_bounds() {
    traps_bounds(
        "list_copy_within_bounds_reversed",
        "(mut xs).copy_within(r, 0)",
    );
}

#[test]
fn a_destination_one_past_the_room_traps_bounds() {
    traps_bounds(
        "list_copy_within_bounds_to",
        "(mut xs).copy_within(0..3, 8)",
    );
}

#[test]
fn a_list_of_str_is_e1017_at_the_call() {
    refuses_e1017("list_copy_within_str", "(mut xs).copy_within(1..2, 0)");
}

#[test]
fn a_list_of_lists_is_e1017_at_the_call() {
    refuses_e1017("list_copy_within_owned", "(mut xs).copy_within(1..2, 0)");
}

#[test]
fn a_list_of_a_type_parameter_is_e1017_in_the_generic_body() {
    refuses_e1017(
        "list_copy_within_generic",
        "(mut xs).copy_within(1..xs.len, 0)",
    );
}

#[test]
fn a_moved_element_anywhere_is_use_after_move_at_the_call() {
    traps_counterpart(
        "list_copy_within_moved",
        "use-after-move",
        "(mut ps).copy_within(1..2, 0)",
        "",
    );
}

#[test]
fn the_copy_under_a_for_over_the_list_is_exclusivity_at_the_call() {
    traps_counterpart(
        "list_copy_within_iter",
        "exclusivity",
        "(mut xs).copy_within(0..1, 1)",
        "",
    );
}
