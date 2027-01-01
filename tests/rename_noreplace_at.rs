//! wolf-lang#1678 — `fs_rename_noreplace_at(from_dir, from, to_dir, to) ->
//! () ! {cross_device, denied, exists, invalid, io, not_found, unsupported}`,
//! a rename between two held folders that never replaces a taken name.
//!
//! This machine answers what it can decide without a host call, in order:
//! the names' SHAPE (`invalid`: an empty or absolute name, on either side,
//! `[os.fs.at]`), then windows (`unsupported`), each with `os_error()` 0.
//! Every other call is refused by name and touches nothing, on the
//! freestanding target as `[os.fs.at]` says and on every other because Rust's
//! standard library has no rename relative to a held folder and none that
//! refuses a taken name, and this crate admits no `unsafe`. The call has no
//! clause of its own yet; `[os.fs.at]` is the one cited.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use wolf_interp::attrs::with_build_target;
use wolf_interp::eval::SchedRequest;
use wolf_interp::protocol::Verdict;

const CALL: &str = "fs_rename_noreplace_at";
const WINDOWS: &str = "x86_64-pc-windows-msvc";
const UNIX_TARGETS: &[&str] = &["x86_64-unknown-linux-gnu", "aarch64-apple-darwin"];
const ARMS: &str = "cross_device => \"cross_device\", denied => \"denied\", \
                    exists => \"exists\", invalid => \"invalid\", io => \"io\", \
                    not_found => \"not_found\", unsupported => \"unsupported\",";

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("rename_at_{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("stale scratch removed");
    }
    std::fs::create_dir_all(dir.join("target")).expect("scratch created");
    dir
}

fn lupin(args: &[&str], entry: &Path, dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lupin"))
        .args(args)
        .arg(entry)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("lupin runs")
}

/// One program, observed by the binary on this host.
fn observe(name: &str, source: &str) -> serde_json::Value {
    let dir = scratch(name);
    let entry = dir.join("main.lu");
    std::fs::write(&entry, source).expect("program written");
    let out = lupin(&["conform-run", "--json"], &entry, &dir);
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

/// A program that leaves a host number behind, makes `call`, and prints the
/// row's tag and `os_error()` after it.
fn row_and_number(call: &str) -> String {
    format!(
        "fn row() -> str {{\n    {call} else |e| {{\n        return match e {{ {ARMS} }}\n    }}\n    \"done\"\n}}\n\n\
         fn main() -> int {{\n    fs_read_text(\"target/no-such-file\") else |_| {{ \"\" }}\n    \
         print(\"{{os_error() > 0}}\")\n    print(row())\n    print(\"{{os_error()}}\")\n    0\n}}\n"
    )
}

/// The four places a name can be wrong in: each side, empty and absolute.
fn shapes() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("from_empty", "", "b"),
        ("from_absolute", "/a", "b"),
        ("to_empty", "a", ""),
        ("to_absolute", "a", "/b"),
    ]
}

/// Calls whose names pass the shape: forged handles, the standard streams, a
/// NUL in a name, one name on both sides, and names with several components.
fn well_formed() -> Vec<(&'static str, String)> {
    [
        ("forged", "100000, \"a\", 100001, \"b\""),
        ("negative_handle", "-1, \"a\", -1, \"b\""),
        ("standard_streams", "0, \"a\", 1, \"b\""),
        ("same_name", "100000, \"a\", 100000, \"a\""),
        ("same_name_slash", "100000, \"d\", 100000, \"d/\""),
        ("nul_from", "100000, \"a\\0b\", 100000, \"b\""),
        ("nul_to", "100000, \"a\", 100000, \"b\\0c\""),
        ("dotted", "100000, \"../a\", 100000, \"x/y\""),
    ]
    .into_iter()
    .map(|(row, args)| (row, format!("{CALL}({args})")))
    .collect()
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
fn an_empty_or_absolute_name_is_invalid_with_no_host_number() {
    for (row, from, to) in shapes() {
        let r = observe(
            &format!("shape_{row}"),
            &row_and_number(&format!("{CALL}(100000, \"{from}\", 100001, \"{to}\")")),
        );
        assert_eq!(r["verdict"], "exit(0)", "{row}: {r}");
        assert_eq!(r["stdout_inline"], "true\ninvalid\n0\n", "{row}: {r}");
    }
}

#[test]
fn the_shape_is_decided_before_the_target() {
    for (row, from, to) in shapes() {
        let source = row_and_number(&format!("{CALL}(100000, \"{from}\", 100001, \"{to}\")"));
        for target in UNIX_TARGETS
            .iter()
            .copied()
            .chain([WINDOWS, wolf_interp::FREESTANDING_TRIPLE])
        {
            let (verdict, stdout, why) = observe_as(target, &source);
            assert_eq!(verdict, Verdict::Exit(0), "{row} as {target}: {why:?}");
            assert_eq!(stdout, "true\ninvalid\n0\n", "{row} as {target}");
        }
    }
}

#[test]
fn windows_answers_unsupported_with_no_host_number() {
    for (row, call) in well_formed() {
        let (verdict, stdout, why) = observe_as(WINDOWS, &row_and_number(&call));
        assert_eq!(verdict, Verdict::Exit(0), "{row}: {why:?}");
        assert_eq!(stdout, "true\nunsupported\n0\n", "{row}");
    }
}

#[test]
fn the_freestanding_target_refuses_by_name() {
    for (row, call) in well_formed() {
        let (verdict, stdout, why) =
            observe_as(wolf_interp::FREESTANDING_TRIPLE, &row_and_number(&call));
        assert_eq!(verdict, Verdict::Unsupported, "{row}: {why:?}");
        assert_eq!(stdout, "true\n", "{row}");
        assert_by_name(why.as_deref().unwrap_or_default(), row);
    }
}

#[test]
fn a_well_formed_call_is_refused_by_name_on_this_host() {
    for (row, call) in well_formed() {
        let r = observe(
            &format!("refused_{row}"),
            &format!("fn main() -> !int {{\n    {call}?\n    0\n}}\n"),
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
    for (row, call) in well_formed() {
        let source = row_and_number(&call);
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
fn an_argument_of_the_wrong_kind_is_refused_by_name() {
    for (row, args) in [
        ("from_dir", "\"3\", \"a\", 3, \"b\""),
        ("from", "3, 4, 3, \"b\""),
        ("to_dir", "3, \"a\", true, \"b\""),
        ("to", "3, \"a\", 3, 4"),
    ] {
        let r = observe(
            &format!("kind_{row}"),
            &format!("fn main() -> !int {{\n    {CALL}({args})?\n    0\n}}\n"),
        );
        assert_eq!(r["verdict"], "unsupported", "{row}: {r}");
        assert_by_name(r["x-unsupported"].as_str().unwrap_or_default(), row);
    }
}

/// Runs the program with `lupin run`, which works in the real directory, over
/// `files`, and asserts that the call was refused by name and that every file
/// and folder under the directory is as it was.
fn refused_and_untouched(name: &str, files: &[(&str, &str)], source: &str) {
    let dir = scratch(name);
    for (path, contents) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("parent made");
        std::fs::write(path, contents).expect("file written");
    }
    let entry = dir.join("main.lu");
    std::fs::write(&entry, source).expect("program written");
    let before = listing(&dir);
    let out = lupin(&["run"], &entry, &dir);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(listing(&dir), before, "the tree changed: {stderr}");
    if !cfg!(windows) {
        assert_eq!(out.status.code(), Some(4), "{stderr}");
        assert_by_name(&stderr, name);
    }
}

/// Every entry under `dir`, sorted, with a file's contents.
fn listing(dir: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut out = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).expect("listed") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                folders.push(path.clone());
                out.push((path, None));
            } else {
                let contents = std::fs::read(&path).expect("read");
                out.push((path, Some(contents)));
            }
        }
    }
    out.sort();
    out
}

/// Holds `target/one` and `target/two` and asks for `a` in the first to be
/// named `b` in the second.
const HELD: &str = "fn hold(path: str) -> int {\n    fs_open_mode(path, 32) else |_| { -1 }\n}\n\n\
                    fn main() -> !int {\n    let one = hold(\"target/one\")\n    let two = hold(\"target/two\")\n    \
                    fs_rename_noreplace_at(one, \"a\", two, \"b\")?\n    0\n}\n";

#[test]
fn a_taken_name_is_left_as_it_was() {
    refused_and_untouched(
        "taken",
        &[
            ("target/one/a", "held source"),
            ("target/two/b", "held taken"),
            ("a", "outer source"),
            ("b", "outer taken"),
        ],
        HELD,
    );
}

#[test]
fn a_free_name_is_not_taken_by_a_path_outside_the_held_folders() {
    refused_and_untouched(
        "free",
        &[
            ("target/one/a", "held source"),
            ("target/two/other", "kept"),
            ("a", "outer source"),
        ],
        HELD,
    );
}
