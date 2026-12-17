//! A module tuple is not scalar static data, even if its pattern binds
//! scalar names. A local tuple has no such restriction.

use wolf_interp::{frontend, phase::Phase, protocol::Verdict};

fn refused(source: &str, pattern: &str) {
    let observed = frontend::observe(source.as_bytes(), None);
    assert_eq!(observed.verdict, Verdict::Unsupported, "{source}");
    assert_eq!(observed.phase_reached, Phase::Resolve);
    assert!(observed.stdout.is_empty());
    let reason = observed.reason.unwrap();
    assert!(reason.contains(pattern), "{reason}");
    assert!(reason.contains("[mem.static.3]"), "{reason}");
    assert!(reason.contains("only be scalars"), "{reason}");
}

#[test]
fn a_capitalized_binding_does_not_turn_into_a_tag() {
    refused(
        r#"enum Kind { Drink, Food, Gratuity }
fn name(k: Kind) -> str { match k { Drink => "drink", Food => "food", Gratuity => "tip" } }
let (Drink, N): (Kind, int) = (Kind.Food, 3)
fn main() -> !int { print("{name(Drink)} {N}"); 0 }"#,
        "(Drink, N)",
    );
}

#[test]
fn lowercase_names_are_refused_before_running() {
    refused(
        "let (a, b): (int, int) = (1, 2)\nfn main() -> int { a + b }",
        "(a, b)",
    );
}

#[test]
fn an_unused_module_tuple_is_checked_too() {
    refused("var (X, Y): (int, int) = (1, 2)\nfn main() {}", "(X, Y)");
}

#[test]
fn a_group_is_checked_one_binder_at_a_time() {
    refused(
        "let x: int = 1, (A, B): (int, int) = (2, 3)\nfn main() -> int { x }",
        "(A, B)",
    );
}

#[test]
fn an_existing_named_tuple_refusal_keeps_its_message() {
    let source = "let pair: (int, int) = (1, 2)\nfn main() {}";
    let observed = frontend::observe(source.as_bytes(), None);
    assert_eq!(observed.verdict, Verdict::Unsupported);
    assert_eq!(observed.phase_reached, Phase::Resolve);
    assert!(
        observed
            .reason
            .unwrap()
            .contains("not static data ([mem.static.3]): `pair`")
    );
}

#[test]
fn a_local_tuple_still_binds_its_elements() {
    let source = r#"fn main() { let (A, B) = (1, 2); print("{A} {B}") }"#;
    let observed = frontend::observe(source.as_bytes(), None);
    assert_eq!(observed.verdict, Verdict::Exit(0));
    assert_eq!(observed.stdout, b"1 2\n");
}

#[test]
fn a_group_of_module_scalars_still_runs() {
    let source = "let A: int = 1, B: int = 2\nfn main() -> int { A + B }";
    let observed = frontend::observe(source.as_bytes(), None);
    assert_eq!(observed.verdict, Verdict::Exit(3));
}
