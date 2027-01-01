//! A close the host refuses is an answer (`[os.fs.error]`, "A close answers
//! the host's close"): some write errors arrive only at `close(2)`, so a
//! discarded close reads a lost write as a success. `fs_close` makes the
//! host's close once, never retried, and a refusal is `io` with the host's
//! number; `fs_write_text` and `fs_write_bytes` answer their own close the
//! same way, and an earlier refusal at the open or a write keeps its answer.
//!
//! The refusal is made by `tests/fixtures/fs_close_refused/shim.c`, compiled
//! here with the host's `cc` and preloaded into the real `lupin`. It shows
//! what lupin does with a `close` that refuses; no file system's own refusal
//! is produced. Linux with glibc only: windows keeps the drop, and macOS has
//! no row here.

#![cfg(all(target_os = "linux", target_env = "gnu"))]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const EIO: i32 = 5;
const EACCES: i32 = 13;
const EINTR: i32 = 4;
const EDQUOT: i32 = 122;

/// The shim, built once for this test binary.
fn shim() -> &'static Path {
    static SHIM: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    SHIM.get_or_init(|| {
        let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("fs-close-refused-shim.so");
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fs_close_refused/shim.c");
        let built = Command::new("cc")
            .args(["-shared", "-fPIC", "-o"])
            .arg(&out)
            .arg(&source)
            .output()
            .expect("the host's cc runs (it is the linker of this very build)");
        assert!(built.status.success(), "the shim compiles: {built:?}");
        out
    })
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("fs-close-{name}"));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("stale scratch removed");
    }
    std::fs::create_dir_all(&dir).expect("scratch created");
    dir
}

/// What one run printed, and what the shim saw of it.
struct Run {
    stdout: String,
    log: Vec<String>,
}

impl Run {
    fn count(&self, prefix: &str) -> usize {
        self.log.iter().filter(|l| l.starts_with(prefix)).count()
    }
}

/// `lupin run` of `source` in `dir`, under the shim: every file whose name
/// ends in `victim.bin` is refused at close with `errno` (if any) and written
/// at most `cap` bytes (if any).
fn run(dir: &Path, source: &str, errno: Option<i32>, cap: Option<usize>) -> Run {
    std::fs::write(dir.join("main.lu"), source).expect("written");
    let log = dir.join("shim.log");
    if log.exists() {
        std::fs::remove_file(&log).expect("stale log removed");
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_lupin"));
    command
        .args(["run", "main.lu"])
        .current_dir(dir)
        .env("LD_PRELOAD", shim())
        .env("SHIM_SUFFIX", "victim.bin")
        .env("SHIM_LOG", &log)
        .env_remove("SHIM_ERRNO")
        .env_remove("SHIM_CAP");
    if let Some(errno) = errno {
        command.env("SHIM_ERRNO", errno.to_string());
    }
    if let Some(cap) = cap {
        command.env("SHIM_CAP", cap.to_string());
    }
    let output = command.output().expect("lupin runs");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let log: Vec<String> = std::fs::read_to_string(&log)
        .expect("the shim was loaded and logged")
        .lines()
        .map(str::to_owned)
        .collect();
    assert!(
        log.iter().any(|l| l.starts_with("exit ")),
        "the shim reports at exit: {log:?}"
    );
    Run {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        log,
    }
}

/// A program line that calls `fs_write_bytes` and prints the answer and
/// `os_error()`, as the function `put_bytes(path)`.
const BYTES: &str = r#"fn put_bytes(path: str) {
    var answer = "ok"
    fs_write_bytes(path, "payload".bytes()) else |e| match e {
        not_found => { answer = "not_found" },
        denied => { answer = "denied" },
        invalid => { answer = "invalid" },
        io => { answer = "io" },
    }
    let number = os_error()
    print("{answer} {number}")
}
"#;

/// The same for `fs_write_text`, as `put_text(path)`.
const TEXT: &str = r#"fn put_text(path: str) {
    var answer = "ok"
    fs_write_text(path, "payload") else |e| match e {
        not_found => { answer = "not_found" },
        denied => { answer = "denied" },
        io => { answer = "io" },
    }
    let number = os_error()
    print("{answer} {number}")
}
"#;

/// A handle written and closed: `write_close(path)` prints the close's answer, and
/// `close_twice(path)` also a second close's.
const HANDLE: &str = r#"fn close_one(fd: int) {
    var answer = "ok"
    fs_close(fd) else |e| match e {
        io => { answer = "io" },
    }
    let number = os_error()
    print("{answer} {number}")
}

fn write_close(path: str) -> !int {
    let fd = fs_create(path)?
    fs_write(fd, "payload")?
    close_one(fd)
    fd
}

fn close_twice(path: str) -> !int {
    let fd = write_close(path)?
    close_one(fd)
    0
}
"#;

fn program(body: &str) -> String {
    format!("{BYTES}\n{TEXT}\n{HANDLE}\nfn main() -> !int {{\n{body}    0\n}}\n")
}

#[test]
fn r1_a_refused_close_is_io_from_fs_write_bytes() {
    let dir = scratch("r1");
    let source = program("    put_bytes(\"victim.bin\")\n");
    for errno in [EIO, EDQUOT, EACCES] {
        let run = run(&dir, &source, Some(errno), None);
        assert_eq!(run.count("close refused"), 1, "{:?}", run.log);
        assert_eq!(run.stdout, format!("io {errno}\n"));
    }
}

#[test]
fn r2_a_refused_close_is_io_from_fs_write_text() {
    let dir = scratch("r2");
    let source = program("    put_text(\"victim.bin\")\n");
    for errno in [EIO, EDQUOT] {
        let run = run(&dir, &source, Some(errno), None);
        assert_eq!(run.count("close refused"), 1, "{:?}", run.log);
        assert_eq!(run.stdout, format!("io {errno}\n"));
    }
}

#[test]
fn r3_a_refused_close_is_io_from_fs_close_and_the_handle_is_spent() {
    let dir = scratch("r3");
    let source = program("    close_twice(\"victim.bin\")?\n");
    for errno in [EIO, EACCES, EINTR] {
        let run = run(&dir, &source, Some(errno), None);
        assert_eq!(run.count("close refused"), 1, "{:?}", run.log);
        assert_eq!(run.stdout, format!("io {errno}\nio 0\n"));
    }
}

#[test]
fn r4_a_short_write_keeps_its_answer_over_a_refused_close() {
    let dir = scratch("r4");
    let source = program("    put_bytes(\"a-victim.bin\")\n    put_text(\"b-victim.bin\")\n");
    let run = run(&dir, &source, Some(EIO), Some(3));
    assert_eq!(run.count("close refused"), 2, "{:?}", run.log);
    // 28 is ENOSPC, the second write's refusal.
    assert_eq!(run.stdout, "io 28\nio 28\n");
    for name in ["a-victim.bin", "b-victim.bin"] {
        assert_eq!(std::fs::read(dir.join(name)).expect("made"), b"pay");
    }
}

#[test]
fn r5_a_refused_open_keeps_its_answer() {
    let dir = scratch("r5");
    let missing = program("    put_bytes(\"no/victim.bin\")\n    put_text(\"no/victim.bin\")\n");
    let out = run(&dir, &missing, Some(EIO), None);
    assert_eq!(out.stdout, "not_found 2\nnot_found 2\n");
    assert_eq!(out.count("close "), 0, "{:?}", out.log);

    let locked = dir.join("locked");
    std::fs::create_dir(&locked).expect("made");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).expect("locked");
    if std::fs::write(locked.join("probe"), "x").is_ok() {
        eprintln!("SKIPPED the `denied` half: this user writes a 0500 directory");
    } else {
        let source =
            program("    put_bytes(\"locked/victim.bin\")\n    put_text(\"locked/victim.bin\")\n");
        let out = run(&dir, &source, Some(EIO), None);
        assert_eq!(out.stdout, "denied 13\ndenied 13\n");
        assert_eq!(out.count("close "), 0, "{:?}", out.log);
    }
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).expect("unlocked");
}

#[test]
fn r6_a_refused_close_is_made_once() {
    let dir = scratch("r6");
    let source = program(
        "    put_bytes(\"a-victim.bin\")\n    put_text(\"b-victim.bin\")\n    write_close(\"c-victim.bin\")?\n",
    );
    let run = run(&dir, &source, Some(EINTR), None);
    assert_eq!(run.count("close "), 3, "{:?}", run.log);
    assert_eq!(run.count("again"), 0, "{:?}", run.log);
}

#[test]
fn r7_a_refused_close_leaves_no_descriptor_open() {
    let dir = scratch("r7");
    let round = "    put_bytes(\"a-victim.bin\")\n    put_text(\"b-victim.bin\")\n    write_close(\"c-victim.bin\")?\n";
    let source = program(&round.repeat(3));
    let run = run(&dir, &source, Some(EIO), None);
    let held: Vec<&str> = run
        .log
        .iter()
        .filter_map(|l| l.strip_prefix("close refused "))
        .collect();
    assert_eq!(held.len(), 9, "{:?}", run.log);
    assert!(held.iter().all(|n| *n == held[0]), "{:?}", run.log);
    assert_eq!(run.log.last().map(String::as_str), Some("exit open=0"));
}

#[test]
fn r8_a_clean_close_answers_as_before() {
    let dir = scratch("r8");
    let source = program(
        "    put_bytes(\"a-victim.bin\")\n    put_text(\"b-victim.bin\")\n    write_close(\"c-victim.bin\")?\n",
    );
    let run = run(&dir, &source, None, None);
    assert_eq!(run.stdout, "ok 0\nok 0\nok 0\n");
    assert_eq!(run.count("close ok"), 3, "{:?}", run.log);
    for name in ["a-victim.bin", "b-victim.bin", "c-victim.bin"] {
        assert_eq!(std::fs::read(dir.join(name)).expect("written"), b"payload");
    }
}
