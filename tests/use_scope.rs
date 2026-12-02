//! wolf-interp#398 — a `use` binds its name for the file that wrote it, not
//! for the module.
//!
//! Two files of one module: `main.lu` imports `geometry`, `helper.lu` does
//! not and calls `geometry.area(1)` anyway. The compiler refuses it, E0301 at
//! the head in `helper.lu` ("this file does not import it"), and lupin 0.1.63
//! ran it, because a call resolved through the module's merged imports. The
//! specification's own sentences read per file (`[type.err.alias.qualified]`:
//! "one this file bound with `use m.Alias`"; `[type.method.home]`: "in a file
//! that never wrote `use std.list` … `list` is still not in scope there"), and
//! this machine's module doc always said "file-scoped".
//!
//! One directory per row under `tests/use_scope/`: the program's files and
//! `compiler.json`, wolf 0.2.42's record of it (`wolf conform-run main.lu
//! --json`, with `--checked` for a row that runs). A refusal row holds this
//! machine's verdict and first error (code, span and file) to the compiler's;
//! a run row its verdict and stdout digest. Warnings are not compared here.

use std::path::{Path, PathBuf};

fn row(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("use_scope")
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

/// This machine refuses `name` with the compiler's code at the compiler's
/// first error.
fn refused_as_the_compiler(name: &str, code: &str) {
    let want = compiler(name);
    assert_eq!(
        want["verdict"],
        format!("fail({code})").as_str(),
        "{name}: the stored record"
    );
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

#[test]
fn use_binds_for_its_file() {
    refused_as_the_compiler("use_binds_for_its_file", "E0301");
}

/// The same rule in a type position: `fn helper(s: geometry.Sq)` in the
/// file that did not import `geometry` is E0301 at the head.
#[test]
fn type_in_a_file_that_did_not_import() {
    refused_as_the_compiler("type_in_a_file_that_did_not_import", "E0301");
}

/// The control: both files import `geometry`, and the program runs.
#[test]
fn use_in_each_file() {
    runs_as_the_compiler("use_in_each_file");
}
