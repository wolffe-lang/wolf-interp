//! wolf-interp#399, its first program — a private type named from another
//! module is E0304, at the member, in every position a type is spelled.
//!
//! `geometry` declares `struct Hidden`, `enum Shade` and `type Meters`
//! without `pub`, and another module names them: as a generic argument (the
//! issue's `List[geometry.Hidden]()`), a parameter, a return type, an
//! annotation, a field, a value type in brackets, and a struct literal's
//! path. The compiler refuses every position with E0304 at the member, the
//! resolver's refusal for a private member that `[mem.static.4]` states for
//! a static and `[type.err.alias.qualified]` for an alias. lupin 0.1.63 ran
//! each: it defined every type item as visible ("a type is usable wherever
//! its module is") and recorded only a type path's head.
//!
//! One directory per row under `tests/private_types/`: `main.lu`, its module
//! `geometry/`, and `compiler.json`, wolf 0.2.42's record of it (`wolf
//! conform-run main.lu --json`, with `--checked` for the row that runs). A
//! refusal row holds this machine's verdict and first error (code, span and
//! file) to the compiler's; the run row its verdict and stdout digest.
//! Warnings are not compared here.

use std::path::{Path, PathBuf};

fn row(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("private_types")
        .join(name)
}

/// This machine's record of the row, as JSON.
fn observe(name: &str) -> serde_json::Value {
    let file = row(name).join("main.lu");
    let source = std::fs::read(&file).expect("the row carries its main.lu");
    let (record, _) = wolf_interp::observe_record(&file, &source, None);
    serde_json::to_value(&record).expect("the record serializes")
}

/// The compiler's record of the row.
fn compiler(name: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(row(name).join("compiler.json"))
        .expect("the row carries the compiler's record");
    serde_json::from_str(&text).expect("the compiler's record is JSON")
}

/// The first error of a record (`[proto.record.first]`: the entry file
/// first, then the earliest offset), with the file its span lies in by
/// path — the record's `files` index resolved (`[proto.record.diag]`).
fn first_error(record: &serde_json::Value) -> Option<(String, u64, u64, String)> {
    let files = record["files"].as_array();
    let path = |index: Option<u64>| -> String {
        let index = usize::try_from(index.unwrap_or(0)).unwrap_or(usize::MAX);
        files
            .and_then(|files| files.get(index))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("main.lu")
            .to_owned()
    };
    record["diagnostics"]
        .as_array()?
        .iter()
        .filter(|d| d["severity"] == "error")
        .map(|d| {
            let file = d["file"].as_u64();
            (
                file.unwrap_or(0),
                d["span"][0].as_u64().unwrap_or(u64::MAX),
                d["span"][1].as_u64().unwrap_or(u64::MAX),
                d["code"].as_str().unwrap_or("?").to_owned(),
                path(file),
            )
        })
        .min_by_key(|(file, start, ..)| (*file, *start))
        .map(|(_, start, end, code, file)| (code, start, end, file))
}

/// This machine refuses `name` with E0304 at the compiler's first error.
fn refused_as_the_compiler(name: &str) {
    let want = compiler(name);
    assert_eq!(want["verdict"], "fail(E0304)", "{name}: the stored record");
    let got = observe(name);
    assert_eq!(got["verdict"], want["verdict"], "{name}: {got}");
    assert_eq!(
        first_error(&got),
        first_error(&want),
        "{name}: the first error ({got})"
    );
}

/// This machine runs `name` as the compiler's checked machine does.
fn runs_as_the_compiler(name: &str) {
    let want = compiler(name);
    assert_eq!(want["verdict"], "exit(0)", "{name}: the stored record");
    let got = observe(name);
    assert_eq!(got["verdict"], want["verdict"], "{name}: {got}");
    assert_eq!(
        got["stdout_sha256"], want["stdout_sha256"],
        "{name}: the stdout digest ({got})"
    );
}

/// The issue's program: `List[geometry.Hidden]()`.
#[test]
fn generic_arg_private_type() {
    refused_as_the_compiler("generic_arg_private_type");
}

#[test]
fn param_private_type() {
    refused_as_the_compiler("param_private_type");
}

#[test]
fn list_param_private_type() {
    refused_as_the_compiler("list_param_private_type");
}

#[test]
fn private_struct_literal() {
    refused_as_the_compiler("private_struct_literal");
}

#[test]
fn return_type_private() {
    refused_as_the_compiler("return_type_private");
}

#[test]
fn annotation_private() {
    refused_as_the_compiler("annotation_private");
}

#[test]
fn field_private() {
    refused_as_the_compiler("field_private");
}

#[test]
fn map_value_private() {
    refused_as_the_compiler("map_value_private");
}

#[test]
fn private_enum_param() {
    refused_as_the_compiler("private_enum_param");
}

#[test]
fn private_alias_param() {
    refused_as_the_compiler("private_alias_param");
}

/// The control: a `pub struct` as a parameter, a generic argument and a
/// literal runs before and after.
#[test]
fn pub_types_in_every_position() {
    runs_as_the_compiler("pub_types_in_every_position");
}
