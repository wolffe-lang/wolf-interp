//! The declared integer field, not a later unannotated local, gives a
//! literal its type (`[type.numlit]`, `[type.numlit.default]`).

use std::{fs, path::Path};
use wolf_interp::{frontend, protocol::Verdict, trap::TrapKind};

const STATE: &str = "struct State { h1: wrapping[u64] }\n";

fn prints(source: &str, expected: &str) {
    let observed = frontend::observe(source.as_bytes(), None);
    assert_eq!(
        observed.verdict,
        Verdict::Exit(0),
        "{source}: {:?}",
        observed.reason
    );
    assert_eq!(observed.stdout, expected.as_bytes());
}

fn read_field(body: &str) {
    let source = format!(
        r#"{STATE}fn main() {{
    let s = State {{ h1: 0xefcdab89 }}
    {body}
}}"#
    );
    prints(&source, "4023233417\n");
}

#[test]
fn let_reads_the_declared_field_type() {
    read_field(r#"let b = s.h1; print("{b}")"#);
}

#[test]
fn var_reads_the_declared_field_type() {
    read_field(r#"var b = s.h1; print("{b}")"#);
}

#[test]
fn the_field_type_survives_a_mut_parameter() {
    let source = format!(
        r#"{STATE}fn show(mut s: State) {{ let b = s.h1; print("{{b}}") }}
fn main() {{ var s = State {{ h1: 0xefcdab89 }}; show(mut s) }}"#
    );
    prints(&source, "4023233417\n");
}

#[test]
fn fields_match_by_name_and_keep_their_arithmetic_mode() {
    prints(
        r#"struct Pair { wide: int, narrow: wrapping[u8] }
fn main() {
    let p = Pair { narrow: 255, wide: 255 }
    let n = p.narrow
    let w = p.wide
    print("{n + 1} {w + 1}")
}"#,
        "0 256\n",
    );
}

#[test]
fn a_shift_uses_the_field_width_before_it_runs() {
    prints(
        r#"struct S { n: wrapping[u8] }
fn main() { let s = S { n: 1 << 9 }; print("{s.n}") }"#,
        "2\n",
    );
}

#[test]
fn a_qualified_field_uses_its_own_declaration() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("field-int-context");
    fs::create_dir_all(dir.join("other")).unwrap();
    fs::write(
        dir.join("other/other.lu"),
        "pub struct State { h1: wrapping[u8] }\n",
    )
    .unwrap();
    let source = r#"use other as m
struct State { h1: int }
fn main() {
    let local = State { h1: 255 }
    let remote = m.State { h1: 255 }
    let n = remote.h1
    print("{n + 1} {local.h1 + 1}")
}"#;
    let file = dir.join("main.lu");
    fs::write(&file, source).unwrap();
    let (record, seen) = wolf_interp::observe_record(&file, source.as_bytes(), None);
    assert_eq!(record.verdict, Verdict::Exit(0), "{record:?}");
    assert_eq!(seen.stdout, "0 256\n");
}

#[test]
fn inline_read_keeps_the_numeric_value() {
    read_field(r#"print("{s.h1}")"#);
}

#[test]
fn an_annotated_read_still_works() {
    read_field(r#"var b: wrapping[u64] = s.h1; print("{b}")"#);
}

#[test]
fn an_unconstrained_binding_still_overflows() {
    let result = frontend::observe(b"fn main() { let b = 0xefcdab89 }", None);
    assert_eq!(result.verdict, Verdict::Trap(TrapKind::Overflow));
}

#[test]
fn a_string_shorthand_is_unchanged() {
    prints(
        r#"struct S { text: str }
fn main() { let text = "word"; let s = S { text }; print("{s.text}") }"#,
        "word\n",
    );
}

#[test]
fn a_field_literal_must_fit_its_width_before_wrapping_arithmetic() {
    let result = frontend::observe(
        b"struct S { n: wrapping[u8] }\nfn main() { let s = S { n: 256 } }",
        None,
    );
    assert_eq!(result.verdict, Verdict::Trap(TrapKind::Overflow));
}
