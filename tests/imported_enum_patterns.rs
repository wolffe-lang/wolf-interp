//! A module-qualified variant pattern must refer to the enum that built
//! the value, not merely to an enum with the same final two names.

use std::{fs, path::Path};
use wolf_interp::protocol::Verdict;

fn check(case: &str, source: &str, exit: u8) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(case);
    for module in ["shape", "other"] {
        let dir = root.join(module);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("shape.lu"),
            "pub enum Kind { A }\npub fn pick() -> Kind { Kind.A }\n\
             pub enum Item { Full(int) }\npub fn make() -> Item { Item.Full(7) }\n",
        )
        .unwrap();
    }
    let entry = root.join("main.lu");
    fs::write(&entry, source).unwrap();
    let (record, observed) = wolf_interp::observe_record(&entry, source.as_bytes(), None);
    assert_eq!(record.verdict, Verdict::Exit(exit), "{case}: {record:?}");
    assert!(observed.stdout.is_empty());
}

#[test]
fn module_qualified_arm_matches() {
    check(
        "qualified",
        "use shape\nfn main() -> int { match shape.pick() { shape.Kind.A => 1 } }",
        1,
    );
}

#[test]
fn aliased_arm_matches() {
    check(
        "aliased",
        "use shape as s\nfn main() -> int { match s.pick() { s.Kind.A => 1 } }",
        1,
    );
}

#[test]
fn aliases_of_one_declaration_match() {
    check(
        "two-aliases",
        "use shape as s\nuse shape as t\nfn main() -> int { match s.pick() { t.Kind.A => 1 } }",
        1,
    );
}

#[test]
fn a_different_module_with_the_same_names_does_not_win() {
    check(
        "same-spelling",
        "use shape\nuse other\nfn main() -> int { match shape.pick() { other.Kind.A => 8, shape.Kind.A => 1, _ => 2 } }",
        1,
    );
}

#[test]
fn payload_application_retains_the_declaration() {
    check(
        "qualified-payload",
        "use shape\nfn main() -> int { match shape.make() { shape.Item.Full(x) => x } }",
        7,
    );
}

#[test]
fn wrong_module_alone_falls_through() {
    check(
        "other-declaration",
        "use shape\nuse other\nfn main() -> int { match shape.pick() { other.Kind.A => 8, _ => 2 } }",
        2,
    );
}

#[test]
fn an_enum_qualified_arm_still_matches() {
    check(
        "enum-qualified",
        "use shape\nfn main() -> int { match shape.pick() { Kind.A => 1 } }",
        1,
    );
}
