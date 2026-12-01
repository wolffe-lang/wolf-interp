//! wolf-interp#400 — `?` into a declared row that does not hold the
//! operand's tags is E0602 at the `?` expression.
//!
//! `[type.err.alias.transparent]`: rows are structural "and `?` propagates by
//! width subtyping"; `[conc.select]` names E0602 as the code `?` reports when
//! a declared row lacks a tag; `[gram.item.error]`'s bare spelling makes a
//! path that names no alias one tag, so `-> int ! disk.Nope` is a row of one
//! tag. lupin 0.1.63 ran all three of the issue's programs and the pinned
//! corpus's own `rows/negative/missing_tag.lu`: it had no row-inclusion check
//! at `?` anywhere.
//!
//! One directory per row under `tests/try_row_inclusion/`: `main.lu` (and its
//! module), and `compiler.json`, wolf 0.2.42's record of it (`wolf conform-run
//! main.lu --json`, with `--checked` for a row that runs). A refusal row holds
//! this machine's verdict and first error (code, span and file) to the
//! compiler's; a run row its verdict and stdout digest. Warnings are not
//! compared here. The two corpus rows are the vendored files, judged by their
//! own headers as the run ledger judges them (`ledger::judge`).

use std::path::{Path, PathBuf};

use wolf_interp::directive::parse_header;
use wolf_interp::ledger::{self, Judgement};

fn row(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("try_row_inclusion")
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

/// A vendored corpus file, judged by its own header.
fn corpus_judgement(path: &str) -> (Judgement, String) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(wolf_interp::upstream_root())
        .join("corpus")
        .join(path);
    let source = std::fs::read(&file).expect("the corpus file is readable");
    let text = std::str::from_utf8(&source).expect("the corpus file is UTF-8");
    let check = parse_header(text)
        .expect("the header parses")
        .check
        .expect("an entry pins a check");
    let (record, observed) = wolf_interp::observe_record(&file, &source, None);
    let judgement = ledger::judge(&check, &record, &observed.stdout);
    let shown = serde_json::to_string(&record).expect("the record serializes");
    (judgement, shown)
}

#[test]
fn try_into_missing_alias_row() {
    refused_as_the_compiler("try_into_missing_alias_row", "E0602");
}

#[test]
fn try_into_narrower_braced_row() {
    refused_as_the_compiler("try_into_narrower_braced_row", "E0602");
}

/// The issue's third program, in one file: `-> int ! Nope` names no alias,
/// so it is a row of one tag, and `size`'s local alias `IoErrors` expands
/// to the two it lacks.
#[test]
fn try_into_local_missing_alias() {
    refused_as_the_compiler("try_into_local_missing_alias", "E0602");
}

/// The control: the same call under `else` handles its own row, and runs on
/// both machines.
#[test]
fn else_under_missing_alias() {
    runs_as_the_compiler("else_under_missing_alias");
}

#[test]
fn missing_tag_corpus_row() {
    let (judgement, record) = corpus_judgement("rows/negative/missing_tag.lu");
    assert!(
        matches!(judgement, Judgement::Match(_)),
        "{judgement:?} {record}"
    );
}

#[test]
fn open_into_closed_corpus_row() {
    let (judgement, record) = corpus_judgement("rows/negative/open_into_closed.lu");
    assert!(
        matches!(judgement, Judgement::Match(_)),
        "{judgement:?} {record}"
    );
}

/// A row entry that names a generic parameter is a polymorphic tail, not a
/// tag: `wrap[E](n) -> int ! {TooBig(int), E}` propagates into `pinned`'s
/// `{TooBig(int)}` with `E` the empty row, and the file runs on every machine.
/// The first take of the width check read `E` as a tag and refused it E0602
/// (the conformance walk, `generics/two_level_raise.lu`); this row holds it.
#[test]
fn generic_tail_corpus_row_runs() {
    let (judgement, record) = corpus_judgement("generics/two_level_raise.lu");
    assert!(
        matches!(judgement, Judgement::Match(_)),
        "{judgement:?} {record}"
    );
}

/// A qualified row entry whose module is not loaded cannot be read as a tag.
/// `rows/error_alias_qualified/main.lu` read alone, as the conformance walk
/// reads every file (`frontend::observe` of its bytes, to `resolve`), names
/// `disk.IoErrors`, an alias of a module that is not there to expand it; the
/// width check must not call it a tag and refuse the file E0602. The take at
/// the final heads (`8b87e90`) did, through the conformance walk; this row
/// holds it.
#[test]
fn qualified_alias_read_alone_is_not_judged() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(wolf_interp::upstream_root())
        .join("corpus/rows/error_alias_qualified/main.lu");
    let source = std::fs::read(&file).expect("the corpus file is readable");
    let observation =
        wolf_interp::frontend::observe(&source, Some(wolf_interp::phase::Phase::Resolve));
    assert_ne!(
        observation.verdict,
        wolf_interp::protocol::Verdict::Fail("E0602".to_owned()),
        "read alone"
    );
}
