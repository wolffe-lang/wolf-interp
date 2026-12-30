//! #485: module identity and the spelling a file imports are separate.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/file_scoped_modules")
        .join(name)
}

fn invoke(name: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lupin"))
        .args(args)
        .current_dir(fixture(name))
        .env_remove("LUPIN_STD")
        .output()
        .expect("lupin starts")
}

fn runs(name: &str, expected: &str, trace: bool) -> String {
    let mut args = vec!["conform-run", "main.lu", "--json"];
    if trace {
        args.push("--trace");
    }
    let output = invoke(name, &args);
    let record: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|err| panic!("{name}: {err}: {output:?}"));
    println!(
        "485 witness {name}: verdict={} stdout={}",
        record["verdict"], record["stdout_inline"]
    );
    assert_eq!(record["verdict"], "exit(0)", "{name}: {record}");
    assert_eq!(record["stdout_inline"], expected, "{name}: {record}");
    assert!(output.status.success(), "{name}: {output:?}");
    String::from_utf8(output.stderr).expect("the trace is UTF-8")
}

#[test]
fn issue_485_calls_the_two_views() {
    runs("issue", "1 2\n", false);
}

#[test]
fn sibling_files_bind_the_two_views_independently() {
    runs("sibling_files", "1 2\n", false);
}

#[test]
fn types_and_variant_constructors_follow_the_file() {
    runs("types_and_variants", "11 22\n", false);
}

#[test]
fn trait_defaults_and_impls_follow_the_file() {
    runs("traits", "3 14\n", false);
}

#[test]
fn three_directories_can_end_in_view() {
    runs("three_twins", "1 2 3\n", false);
}

#[test]
fn trace_names_the_three_defining_directories() {
    let trace = runs("three_twins", "1 2 3\n", true);
    for name in ["view.number", "west.view.number", "east.view.number"] {
        assert!(trace.contains(&format!("call `{name}`")), "{trace}");
    }
}

#[test]
fn a_modules_own_name_is_in_scope_only_by_an_import() {
    // Another file's `view` must not answer for it either.
    let out = invoke("self_name", &["conform-run", "main.lu", "--json"]);
    let record: Value = serde_json::from_slice(&out.stdout).expect("a conformance record");
    println!(
        "485 witness self_name: verdict={} stdout={}",
        record["verdict"], record["stdout_inline"]
    );
    assert_eq!(record["verdict"], "fail(E0301)", "{record}");
}

#[test]
fn aliases_can_name_either_module_and_share_a_target() {
    runs("aliases", "1 2 2\n", false);
}

#[test]
fn the_std_view_does_not_claim_the_packages_view() {
    runs("std_twin", "1 2\n", false);
}

/// Both views at once, in one file, under two names.
#[test]
fn a_default_body_comes_from_the_trait_that_was_implemented() {
    runs("twin_traits", "3 7\n", false);
}

/// Two modules of different names, each with a `Shape` and a `Mark`.
#[test]
fn a_method_comes_from_the_type_that_was_built() {
    runs("twin_types", "31 32 41 42\n", false);
}

/// The importing file also calls a parameter, a field, a pattern and a local
/// `view`.
#[test]
fn a_local_with_the_imports_name_stays_a_local() {
    runs("locals", "1 239\n", false);
}

/// What tells two `Crate`s apart is the machine's own, not the reader's.
#[test]
fn a_message_names_a_type_as_the_program_does() {
    let out = invoke("twin_shown", &["run", "main.lu"]);
    let said = String::from_utf8(out.stderr).expect("diagnostic text");
    println!("485 witness twin_shown: {said}");
    assert!(said.contains("a copied-out `Crate` would charge"), "{said}");
}

#[test]
fn a_variant_is_built_through_its_module() {
    runs("module_enum", "0 7\n", false);
}

#[test]
fn two_names_in_one_file_still_report_the_same_e0306() {
    let out = invoke("same_file", &["conform-run", "main.lu", "--json"]);
    let record: Value = serde_json::from_slice(&out.stdout).expect("a conformance record");
    assert_eq!(record["verdict"], "fail(E0306)", "{record}");
    let out = invoke("same_file", &["run", "main.lu"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = String::from_utf8(out.stderr).expect("diagnostic text");
    assert!(
        stderr.replace('\\', "/").contains(concat!(
            "E0306: `view` is already bound to the module at `./lib/view`; ",
            "this import names `./view` — module identity is the full path ",
            "(#39), so give one side its own name with `use … as` ",
            "[gram.item.use] at 2:5"
        )),
        "{stderr}"
    );
}
