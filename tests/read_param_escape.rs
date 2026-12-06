//! wolf-interp#402 and #404 — a `read` parameter's value may not outlive the
//! call: returned (#402) or stored into a `mut` parameter (#404), it is E1002.
//!
//! `[mem.tier0.mode.read]`: a value reached by a move out of a `read`
//! parameter is lent, and a lent value whose type can reach shared storage
//! "may not outlive the activation: returned, sent, stored into module state
//! or into a `mut` parameter, or carried inside a temporary into a `take`
//! argument is E1002". "**Cost:** none at runtime — the rule is static."
//! lupin 0.1.63 copied at the crossing and ran every program here; the
//! compiler refuses each, and this machine now refuses the shapes its
//! resolve rung can see with certainty (`lend::read_param_escape_check`).
//!
//! One directory per row under `tests/read_param_escape/`: `main.lu` and
//! `compiler.json`, wolf 0.2.42's record of it (`wolf conform-run main.lu
//! --json`, with `--checked` for a row that runs). A refusal row holds this
//! machine's verdict and first error (code, span and file) to the
//! compiler's; a run row its verdict and stdout digest. The corpus files of
//! the rule are judged by their own headers. Warnings are not compared here.

use std::path::{Path, PathBuf};

use wolf_interp::directive::parse_header;
use wolf_interp::ledger::{self, Judgement};

fn row(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("read_param_escape")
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

/// This machine refuses `name` with E1002 at the compiler's first error.
fn refused_as_the_compiler(name: &str) {
    let want = compiler(name);
    assert_eq!(want["verdict"], "fail(E1002)", "{name}: the stored record");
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

fn corpus_matches(path: &str) {
    let (judgement, record) = corpus_judgement(path);
    assert!(
        matches!(judgement, Judgement::Match(_)),
        "{path}: {judgement:?} {record}"
    );
}

// -- #402: returned ----------------------------------------------------------

/// The issue's program: `fn pass(xs: List[str]) -> List[str] { xs }`.
#[test]
fn read_param_returned() {
    refused_as_the_compiler("read_param_returned");
}

#[test]
fn returned_from_a_branch() {
    refused_as_the_compiler("returned_from_a_branch");
}

#[test]
fn returned_early() {
    refused_as_the_compiler("returned_early");
}

#[test]
fn returned_in_a_tuple() {
    refused_as_the_compiler("returned_in_a_tuple");
}

#[test]
fn returned_in_a_list() {
    refused_as_the_compiler("returned_in_a_list");
}

/// The control: a `take` parameter is the function's own, and returning it
/// runs on both machines.
#[test]
fn take_param_returned() {
    runs_as_the_compiler("take_param_returned");
}

/// The control: `copy b` hands back an independent value.
#[test]
fn copy_returned() {
    runs_as_the_compiler("copy_returned");
}

#[test]
fn read_param_return_corpus_row() {
    corpus_matches("memory/read_param_return.lu");
}

#[test]
fn read_param_escape_local_corpus_row() {
    corpus_matches("memory/read_param_escape_local.lu");
}

#[test]
fn read_param_escape_field_corpus_row() {
    corpus_matches("memory/read_param_escape_field.lu");
}

#[test]
fn read_param_escape_generic_corpus_row() {
    corpus_matches("memory/read_param_escape_generic.lu");
}

#[test]
fn nested_fn_read_param_return_corpus_row() {
    corpus_matches("memory/nested_fn_read_param_return.lu");
}

/// What the rule leaves alone, on every machine: a struct of scalars, a
/// `str`, an `int` out of a row, a match moving a piece out, a rebinding
/// replaced whole, a `take` parameter and a `copy`.
#[test]
fn read_param_move_legal_corpus_row_runs() {
    corpus_matches("memory/read_param_move_legal.lu");
}

/// A plain index store copies, so nothing is lent past the call.
#[test]
fn index_store_read_param_corpus_row_runs() {
    corpus_matches("memory/index_store_read_param.lu");
}

/// The rule's sixth corpus file, tagged for the string view and not for the
/// read mode: `keep(bs: List[byte]) -> List[byte] { bs }` returns its `read`
/// parameter (wolf-lang#401's turn of `memory/byte_view_escape.lu`). The first take of
/// the change found it through the conformance walk; the prediction named
/// five.
#[test]
fn byte_view_escape_corpus_row() {
    corpus_matches("memory/byte_view_escape.lu");
}

/// `pick[T](a: T, b: T) -> T { a }` called as `pick(1, "x")`: the compiler's
/// first error is `[type.generic.bind]`'s E0401 at the `"x"`, a check this
/// machine does not make, so the file stays conservatism here. The first
/// take of the change refused it E1002 instead, a code the compiler does not
/// report first; a bare type parameter is no longer judged.
#[test]
fn generic_bind_scalar_stays_conservatism() {
    let (judgement, record) = corpus_judgement("typecheck/generic_bind_scalar.lu");
    assert!(
        matches!(judgement, Judgement::Conservatism(_)),
        "{judgement:?} {record}"
    );
}

// -- #404: stored into a `mut` parameter --------------------------------------

/// The issue's program: `fn replace(mut out: List[int], b: List[int]) { out = b }`.
#[test]
fn stored_into_mut() {
    refused_as_the_compiler("stored_into_mut");
}

/// Through a binding moved straight from the parameter: `let c = b` then
/// `out = c`.
#[test]
fn stored_through_a_local() {
    refused_as_the_compiler("stored_through_a_local");
}

/// Into a field of the `mut` parameter: `out.items = b`, at the place.
#[test]
fn stored_into_a_field() {
    refused_as_the_compiler("stored_into_a_field");
}

#[test]
fn read_param_escape_mut_corpus_row() {
    corpus_matches("memory/read_param_escape_mut.lu");
}
