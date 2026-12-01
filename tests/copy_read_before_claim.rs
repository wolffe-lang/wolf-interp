//! wolf-interp#403 — a `Copy` place passed `read` before its own `mut` claim
//! in the same call lends nothing.
//!
//! `[mem.tier0.excl.4]`: "a `mut` argument's claim takes effect when the call
//! is entered, not when its argument is evaluated", and the lend an argument
//! may not make into the same call is "a non-`Copy` place passed `read`".
//! `[mem.region.escape]`: "A `str` is `Copy`". So `f(n, mut n)` over an `int`
//! and `f(name, mut name)` over a `str` run, the `read` parameter seeing the
//! value from before the call. lupin 0.1.63 trapped `exclusivity` on both:
//! the `Copy` read, evaluated before the claim was pending, was held as a lend
//! for the call, and the claim met it.
//!
//! One directory per row under `tests/copy_read_before_claim/`: `main.lu`, and
//! `compiler.json`, the compiler's record of it (wolf 0.2.42,
//! `wolf conform-run main.lu --json --checked`). The rows hold this machine's
//! verdict to the compiler's, and a run's stdout digest to the compiler's; a
//! refusal row holds this machine's trap to the dynamic meaning of the
//! compiler's code (`[conf.trap.map]`). Warnings are not compared here.

use std::path::{Path, PathBuf};

fn row(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("copy_read_before_claim")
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

/// This machine runs `name` as the compiler's checked machine does: the same
/// verdict and the same stdout bytes.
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

/// The compiler refuses `name` with `code`, and this machine runs it to the
/// trap `[conf.trap.map]` gives that code.
fn traps_where_the_compiler_refuses(name: &str, code: &str, kind: &str) {
    let want = compiler(name);
    assert_eq!(
        want["verdict"],
        format!("fail({code})").as_str(),
        "{name}: the stored record"
    );
    let got = observe(name);
    assert_eq!(
        got["verdict"],
        format!("trap({kind})").as_str(),
        "{name}: {got}"
    );
}

#[test]
fn copy_str_read_before_claim() {
    runs_as_the_compiler("copy_str_read_before_claim");
}

#[test]
fn copy_int_read_before_claim() {
    runs_as_the_compiler("copy_int_read_before_claim");
}

/// The control: a non-`Copy` place passed `read` before its claim is the lend
/// the clause forbids, before and after the change.
#[test]
fn non_copy_read_before_claim() {
    traps_where_the_compiler_refuses("non_copy_read_before_claim", "E1002", "exclusivity");
}
