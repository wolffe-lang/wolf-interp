//! wolf-lang#1697 — `os_sid_of(pid: int) -> int ! {denied, not_found,
//! unsupported}`, the session of a process (POSIX `getsid`).
//!
//! This machine answers what it can decide without a host call, in order: a
//! number that names no process (`not_found`: `pid <= 0`, or past the host's
//! 32 bits), then windows (`unsupported`), each with `os_error()` 0. Every
//! other call is refused by name: on the freestanding target as
//! `[os.term.session.of]` says, and on every other because Rust's standard
//! library has no `getsid` and this crate admits no `unsafe`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use wolf_interp::attrs::with_build_target;
use wolf_interp::eval::SchedRequest;
use wolf_interp::protocol::Verdict;

const CALL: &str = "os_sid_of";
const WINDOWS: &str = "x86_64-pc-windows-msvc";
const UNIX_TARGETS: &[&str] = &["x86_64-unknown-linux-gnu", "aarch64-apple-darwin"];
const ARMS: &str =
    "denied => \"denied\", not_found => \"not_found\", unsupported => \"unsupported\",";

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("session_of_{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("stale scratch removed");
    }
    std::fs::create_dir_all(dir.join("target")).expect("scratch created");
    dir
}

/// One program, observed by the binary on this host.
fn observe(name: &str, source: &str) -> serde_json::Value {
    let dir = scratch(name);
    let entry = dir.join("main.lu");
    std::fs::write(&entry, source).expect("program written");
    let out = Command::new(env!("CARGO_BIN_EXE_lupin"))
        .args(["conform-run", "--json"])
        .arg(&entry)
        .current_dir(&dir)
        .stdin(Stdio::null())
        .output()
        .expect("lupin runs");
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .rev()
        .find_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .unwrap_or_else(|| panic!("no record: {out:?}"))
}

/// One program, observed in this process as `target`.
fn observe_as(target: &'static str, source: &str) -> (Verdict, String, Option<String>) {
    with_build_target(target, || {
        let (r, out) = wolf_interp::observe_record_stdin(source.as_bytes(), &SchedRequest::Default);
        let why = r
            .extensions
            .get("x-unsupported")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        (r.verdict, out.stdout, why)
    })
}

/// A program that leaves a host number behind, makes the call, and prints the
/// row's tag and `os_error()` after it.
fn row_and_number(pid: &str) -> String {
    format!(
        "fn row() -> str {{\n    {CALL}({pid}) else |e| {{\n        return match e {{ {ARMS} }}\n    }}\n    \"answered\"\n}}\n\n\
         fn main() -> int {{\n    fs_read_text(\"target/no-such-file\") else |_| {{ \"\" }}\n    \
         print(\"{{os_error() > 0}}\")\n    print(row())\n    print(\"{{os_error()}}\")\n    0\n}}\n"
    )
}

/// `not_found` with no host number, by the binary and as every target.
fn names_no_process(row: &str, pid: &str) {
    let source = row_and_number(pid);
    let r = observe(row, &source);
    assert_eq!(r["verdict"], "exit(0)", "{pid}: {r}");
    assert_eq!(r["stdout_inline"], "true\nnot_found\n0\n", "{pid}: {r}");
    for target in UNIX_TARGETS
        .iter()
        .copied()
        .chain([WINDOWS, wolf_interp::FREESTANDING_TRIPLE])
    {
        let (verdict, stdout, why) = observe_as(target, &source);
        assert_eq!(verdict, Verdict::Exit(0), "{pid} as {target}: {why:?}");
        assert_eq!(stdout, "true\nnot_found\n0\n", "{pid} as {target}");
    }
}

#[test]
fn zero_is_not_the_caller() {
    names_no_process("zero", "0");
}

#[test]
fn a_negative_number_is_not_found() {
    names_no_process("minus_one", "-1");
    names_no_process("smallest", "-9223372036854775807 - 1");
}

#[test]
fn a_number_past_32_bits_is_not_found() {
    names_no_process("two_to_31", "2147483648");
    names_no_process("largest", "9223372036854775807");
}

#[test]
fn a_number_that_32_bits_would_cut_to_the_caller_is_not_found() {
    names_no_process("cut", "4294967296 + os_pid()");
}

/// Process ids a host can be asked about, the edges included.
const ASKABLE: &[(&str, &str)] = &[("own", "os_pid()"), ("first", "1"), ("last", "2147483647")];

#[test]
fn windows_answers_unsupported() {
    for (row, pid) in ASKABLE {
        let (verdict, stdout, why) = observe_as(WINDOWS, &row_and_number(pid));
        assert_eq!(verdict, Verdict::Exit(0), "{row}: {why:?}");
        assert_eq!(stdout, "true\nunsupported\n0\n", "{row}");
    }
}

#[test]
fn the_freestanding_target_refuses_by_name() {
    for (row, pid) in ASKABLE {
        let (verdict, stdout, why) =
            observe_as(wolf_interp::FREESTANDING_TRIPLE, &row_and_number(pid));
        assert_eq!(verdict, Verdict::Unsupported, "{row}: {why:?}");
        assert_eq!(stdout, "true\n", "{row}");
        assert_by_name(why.as_deref().unwrap_or_default(), row);
    }
}

fn assert_by_name(why: &str, context: &str) {
    assert!(
        why.contains(&format!("`{CALL}`")),
        "{context}: the reason must name `{CALL}`: {why}"
    );
    assert!(
        !why.contains("does not resolve"),
        "{context}: `{CALL}` must resolve: {why}"
    );
}

#[test]
fn a_process_id_is_refused_by_name_on_this_host() {
    for (row, pid) in ASKABLE {
        let r = observe(
            &format!("refused_{row}"),
            &format!("fn main() -> !int {{\n    let _s = {CALL}({pid})?\n    0\n}}\n"),
        );
        if cfg!(windows) {
            assert_eq!(r["verdict"], "exit(1)", "{row}: {r}");
            continue;
        }
        assert_eq!(r["verdict"], "unsupported", "{row}: {r}");
        assert_eq!(r["x-unsupported-at"], "run", "{row}: {r}");
        assert_by_name(r["x-unsupported"].as_str().unwrap_or_default(), row);
    }
}

#[test]
fn every_unix_target_and_the_bundle_refuse_by_name() {
    for (row, pid) in ASKABLE {
        let source = row_and_number(pid);
        for target in UNIX_TARGETS
            .iter()
            .copied()
            .chain([wolf_interp::export::BUNDLE_TARGET])
        {
            let (verdict, stdout, why) = observe_as(target, &source);
            assert_eq!(verdict, Verdict::Unsupported, "{row} as {target}: {why:?}");
            assert_eq!(stdout, "true\n", "{row} as {target}");
            assert_by_name(why.as_deref().unwrap_or_default(), row);
        }
    }
}

#[test]
fn an_argument_that_is_no_number_is_refused_by_name() {
    for (row, args) in [("text", "\"1\""), ("none", ""), ("two", "1, 2")] {
        let r = observe(
            &format!("kind_{row}"),
            &format!("fn main() -> !int {{\n    let _s = {CALL}({args})?\n    0\n}}\n"),
        );
        assert_eq!(r["verdict"], "unsupported", "{row}: {r}");
        assert_by_name(r["x-unsupported"].as_str().unwrap_or_default(), row);
    }
}

/// `[os.term.session.of]`: a host's 0 (a session leader outside the caller's
/// process id namespace) is `unsupported`, never passed on. This machine asks
/// no host, so it cannot know that case: it answers no number and no row.
#[test]
fn no_process_id_is_ever_answered_with_a_0() {
    for (row, pid) in ASKABLE {
        let source = format!(
            "fn main() -> int {{\n    let s = {CALL}({pid}) else |_| {{ -1 }}\n    print(\"{{s}}\")\n    0\n}}\n"
        );
        for target in UNIX_TARGETS
            .iter()
            .copied()
            .chain([wolf_interp::export::BUNDLE_TARGET])
        {
            let (verdict, stdout, why) = observe_as(target, &source);
            assert_eq!(verdict, Verdict::Unsupported, "{row} as {target}: {stdout}");
            assert_eq!(stdout, "", "{row} as {target}");
            assert_by_name(why.as_deref().unwrap_or_default(), row);
        }
    }
}
