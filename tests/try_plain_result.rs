//! Error propagation is checked against the function that would return
//! the error, even if the input takes the success path (#409).

use wolf_interp::{frontend, phase::Phase, protocol::Verdict};

const NO_ROW: &str = "E0604";
const DISK: &str = r#"fn read(path: str) -> int ! {io, not_found} {
    if path == "x" { return not_found }
    path.len
}

"#;

fn refused(source: &str, target: &str, site: &str) {
    let start = source.find(site).expect("try expression in the fixture");
    for phase in [Some(Phase::Resolve), None] {
        let result = frontend::observe(source.as_bytes(), phase);
        assert_eq!(result.verdict, Verdict::Fail(NO_ROW.into()), "{source}");
        assert_eq!(result.phase_reached, Phase::Resolve);
        assert_eq!(
            result.diagnostics[0].span,
            [start as u64, (start + site.len()) as u64]
        );
        let diag = result.detail.expect("a refusal carries a human diagnostic");
        assert!(diag.message.contains(target), "{}", diag.message);
        let help = diag.help.expect("the signature or handler fix");
        if target == "inner" {
            assert!(help.note.contains("else"), "{}", help.note);
            assert!(!diag.message.contains("main"));
        } else {
            assert!(help.note.contains("fallible"), "{}", help.note);
        }
        if target == "render" {
            assert!(help.note.contains("! {io, not_found}"), "{}", help.note);
        }
        assert!(result.stdout.is_empty());
    }
}

fn render(path: &str) {
    let source = format!(
        r#"{DISK}fn render(path: str) -> int {{
    read(path)?
}}

fn main() {{
    print("{{render("{path}")}}")
}}
"#
    );
    assert_eq!(source.find("read(path)?"), Some(136));
    refused(&source, "render", "read(path)?");
}

#[test]
fn success_cannot_hide_a_missing_row() {
    render("cfg");
}

#[test]
fn a_failure_never_prints_as_an_int() {
    render("x");
}

#[test]
fn an_omitted_result_has_no_row() {
    refused(
        &format!("{DISK}fn main() {{ let n = read(\"cfg\")?; print(\"{{n}}\") }}"),
        "main",
        "read(\"cfg\")?",
    );
}

const NESTED_RESULT: &str = r#"fn main() -> !int {
    fn inner() -> int { read("cfg")? }
    inner()
}"#;
const NESTED_UNIT: &str = r#"fn main() {
    fn inner() { let n = read("x")? }
    inner()
}"#;

#[test]
fn both_nested_functions_reach_the_resolver() {
    for body in [NESTED_RESULT, NESTED_UNIT] {
        let source = format!("{DISK}{body}");
        let result = frontend::observe(source.as_bytes(), Some(Phase::Parse));
        assert_eq!(result.verdict, Verdict::Pass, "{source}");
        assert_eq!(result.phase_reached, Phase::Parse);
    }
}

#[test]
fn a_nested_plain_function_can_handle_the_error_locally() {
    checked(
        r#"fn main() -> int {
    fn inner() -> int { read("cfg") else 0 }
    inner()
}"#,
        Verdict::Exit(3),
    );
}

#[test]
fn a_nested_plain_function_does_not_borrow_the_outer_row() {
    refused(&format!("{DISK}{NESTED_RESULT}"), "inner", "read(\"cfg\")?");
}

#[test]
fn an_else_handles_only_its_own_operand() {
    refused(
        &format!(
            "{DISK}fn look(i: int) -> int ! {{none}} {{ i }}\nfn main() -> int {{ look(read(\"cfg\")?) else 0 }}"
        ),
        "main",
        "read(\"cfg\")?",
    );
}

#[test]
fn a_try_in_a_handler_still_belongs_to_its_function() {
    refused(
        r#"fn expect[T](v: T ! {none}, msg: str) -> T {
    v else |_| {
        assert(false, msg)
        v?
    }
}
fn main() {}"#,
        "expect",
        "v?",
    );
}

#[test]
fn a_map_lookup_cannot_propagate_from_a_plain_function() {
    refused(
        "fn get(m: Map[str, int]) -> int { m[\"k\"]? }\nfn main() {}",
        "get",
        "m[\"k\"]?",
    );
}

fn checked(body: &str, want: Verdict) {
    let source = format!("{DISK}{body}");
    let result = frontend::observe(source.as_bytes(), None);
    assert_eq!(result.verdict, want, "{source}");
}

#[test]
fn a_declared_row_can_receive_the_error() {
    checked(
        r#"fn render(p: str) -> int ! {io, not_found} { read(p)? }
fn main() -> int { let n = render("cfg") else 0; render("x") else n }"#,
        Verdict::Exit(3),
    );
}

#[test]
fn a_private_inferred_row_can_receive_the_error() {
    checked(
        r#"fn render(p: str) -> !int { read(p)? }
fn main() -> int { render("cfg") else 0 }"#,
        Verdict::Exit(3),
    );
}

#[test]
fn a_plain_function_may_handle_the_error_locally() {
    checked(r#"fn main() -> int { read("x") else 4 }"#, Verdict::Exit(4));
}

#[test]
fn a_closure_has_its_own_target() {
    checked(
        r#"fn main() -> int { let f = fn() { read("cfg")? }; f() else 0 }"#,
        Verdict::Exit(3),
    );
}

#[test]
fn a_narrow_row_is_still_a_width_error() {
    checked(
        r#"fn main() -> int ! {io} { read("cfg")? }"#,
        Verdict::Fail("E0602".into()),
    );
}

#[test]
fn the_defer_diagnostic_still_wins() {
    checked(
        r#"fn main() { defer { let v = read("cfg")? } }"#,
        Verdict::Fail("E0611".into()),
    );
}

#[test]
fn nested_omitted_result_owns_its_try() {
    refused(&format!("{DISK}{NESTED_UNIT}"), "inner", "read(\"x\")?");
}

#[test]
fn an_explicit_empty_row_is_checked_for_width() {
    checked(
        r#"fn render() -> int ! {} { read("cfg")? }
fn main() -> int { render() else 0 }"#,
        Verdict::Fail("E0602".into()),
    );
}

#[test]
fn a_plain_operand_is_not_a_missing_receiver() {
    checked("fn main() -> int { 7? }", Verdict::Fail("E0603".into()));
}

#[test]
fn a_known_plain_call_is_not_fallible() {
    checked(
        "fn answer() -> int { 7 }\nfn main() -> !int { answer()? }",
        Verdict::Fail("E0603".into()),
    );
}

#[test]
fn a_local_closure_hides_a_fallible_item() {
    checked(
        "fn main() -> int { let read = fn() { 9 }; read() }",
        Verdict::Exit(9),
    );
}
