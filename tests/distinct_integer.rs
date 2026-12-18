//! `[type.numlit.adopt]`: a numeric literal needs a spelled adapter cast.
//! The cast checks the base width, not the width of an unrelated integer.

use std::{fs, path::Path};
use wolf_interp::{frontend, phase::Phase, protocol::Verdict};

fn local(body: &str) -> String {
    format!("type Col = distinct u8\n{body}\n")
}

fn refused(body: &str, expected: &str, site: &str) {
    let source = local(body);
    let start = source.find(site).unwrap();
    let result = frontend::observe(source.as_bytes(), None);
    assert_eq!(result.verdict, Verdict::Fail(expected.into()), "{source}");
    assert_eq!(result.phase_reached, Phase::Resolve);
    assert_eq!(
        result.diagnostics[0].span,
        [start as u64, (start + site.len()) as u64]
    );
    assert!(result.stdout.is_empty());
}

#[test]
fn a_fitting_number_cannot_adopt_the_adapter() {
    refused(
        "fn main() -> int {\n    let c: Col = 7\n    (c as u8) as int\n}",
        "E0401",
        "7",
    );
}

#[test]
fn implicit_out_of_range_is_a_type_error_first() {
    refused(
        "fn main() -> int { let c: Col = 300; c as int }",
        "E0401",
        "300",
    );
}

#[test]
fn an_argument_needs_the_cast() {
    refused(
        "fn f(x: Col) -> int { (x as u8) as int }\nfn main() -> int { f(7) }",
        "E0401",
        "7",
    );
}

#[test]
fn an_assignment_needs_the_cast() {
    refused("fn main() { var c: Col = 1 as Col; c = 7 }", "E0401", "7");
}

#[test]
fn a_declared_result_needs_the_cast() {
    refused("fn make() -> Col { 7 }\nfn main() {}", "E0401", "7");
}

#[test]
fn a_declared_field_needs_the_cast() {
    refused(
        "struct Point { x: Col }\nfn main() { let p = Point { x: 7 } }",
        "E0401",
        "7",
    );
}

#[test]
fn a_literal_pattern_is_not_an_adapter_cast() {
    refused(
        "fn f(v: Col) -> int {\n    match v { 300 => 0, _ => 2 }\n}\nfn main() -> int { f(44 as Col) }",
        "E0401",
        "300",
    );
}

#[test]
fn an_explicit_literal_must_fit_the_base() {
    refused("fn main() { let c = 300 as Col }", "E0415", "300");
}

#[test]
fn a_cast_cannot_skip_the_base() {
    refused(
        "fn main() -> int { let c = 7 as Col; c as int }",
        "E0805",
        "c as int",
    );
}

#[test]
fn a_qualified_type_has_its_own_base() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("typed-col");
    fs::create_dir_all(dir.join("small")).unwrap();
    fs::write(dir.join("small/small.lu"), "pub type Col = distinct u8\n").unwrap();
    let file = dir.join("main.lu");
    let source = "use small as s\ntype Col = distinct int\nfn main() { let valid = 300 as Col; let invalid = 300 as s.Col }\n";
    fs::write(&file, source).unwrap();
    let (record, _) = wolf_interp::observe_record(&file, source.as_bytes(), None);
    assert_eq!(record.verdict, Verdict::Fail("E0415".into()), "{record:?}");
    let start = source.rfind("300").unwrap() as u64;
    assert_eq!(record.diagnostics[0].span, [start, start + 3]);
}

#[test]
fn an_explicit_cast_preserves_the_whole_unsigned_base() {
    let source = b"type Wide = distinct u32\nfn main() { let x = 4294967295 as Wide; print(\"{x as u32}\") }";
    let result = frontend::observe(source, None);
    assert_eq!(result.verdict, Verdict::Exit(0));
    assert_eq!(result.stdout, b"4294967295\n");
}

#[test]
fn an_explicit_cast_and_a_base_pattern_are_legal() {
    let source =
        local("fn main() -> int { let x = 255 as Col; match x as u8 { 255 => 7, _ => 2 } }");
    assert_eq!(
        frontend::observe(source.as_bytes(), None).verdict,
        Verdict::Exit(7)
    );
}

#[test]
fn a_shadowed_binding_is_not_an_adapter() {
    let source = local("fn main() -> int { let x = 7 as Col; { let x: int = 3; x as int } }");
    assert_eq!(
        frontend::observe(source.as_bytes(), None).verdict,
        Verdict::Exit(3)
    );
}

#[test]
fn an_ordinary_wrapping_field_still_wraps() {
    let source = local(
        "struct S { n: wrapping[u8] }\nfn main() -> int { let s = S { n: 255 }; (s.n + 1) as int }",
    );
    assert_eq!(
        frontend::observe(source.as_bytes(), None).verdict,
        Verdict::Exit(0)
    );
}

#[test]
fn a_fitting_pattern_still_needs_a_base_scrutinee() {
    refused(
        "fn main() -> int { let x = 1 as Col; match x { 7 => 2, _ => 0 } }",
        "E0401",
        "7",
    );
}

#[test]
fn an_explicit_return_needs_the_cast() {
    refused("fn make() -> Col { return 7 }\nfn main() {}", "E0401", "7");
}

#[test]
fn out_of_range_precedes_the_next_conversion() {
    refused("fn main() -> int { (300 as Col) as int }", "E0415", "300");
}

#[test]
fn a_grouped_hex_literal_is_checked_at_its_digits() {
    refused("fn main() { let x = (0x1_00) as Col }", "E0415", "0x1_00");
}

#[test]
fn a_signed_minimum_fits() {
    let source =
        b"type Small = distinct i8\nfn main() { let x = -128 as Small; print(\"{x as i8}\") }";
    let result = frontend::observe(source, None);
    assert_eq!(result.verdict, Verdict::Exit(0));
    assert_eq!(result.stdout, b"-128\n");
}
