//! Standard-stream fs calls report the host's write failure ([os.fs.std]),
//! while embedded observations keep their private capture. Every pipe here
//! loses its reader before the child starts: no port, timing or shell race.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(dir.join("home")).expect("create scratch home");
    dir
}

fn command(name: &str, source: &str) -> Command {
    let dir = scratch(name);
    std::fs::write(dir.join("main.lu"), source).expect("write source");
    let mut command = Command::new(env!("CARGO_BIN_EXE_lupin"));
    command
        .arg("run")
        .arg("main.lu")
        .current_dir(&dir)
        .env("HOME", dir.join("home"))
        .env("SHELL", "/bin/sh")
        .stdin(Stdio::null());
    command
}

fn check(row: &str, condition: bool, detail: impl std::fmt::Debug) {
    if !condition {
        println!("\nFAIL {row} {detail:?}");
        panic!("{row}: {detail:?}");
    }
}

fn closed_pipe(command: &mut Command, fd: u8) -> Output {
    let (read, write) = io::pipe().expect("create pipe");
    drop(read);
    if fd == 1 {
        command.stdout(write);
    } else {
        command.stderr(write);
    }
    command.output().expect("run lupin")
}

fn source(fd: u8, text: bool) -> String {
    let write = if text {
        format!("fs_write({fd}, \"A\")")
    } else {
        format!("fs_write_chunk({fd}, chunk)")
    };
    let report = if fd == 1 { "eprint" } else { "print" };
    format!(
        r#"fn main() -> int {{
    var chunk = List[byte]()
    (mut chunk).push(65 as byte)
    {write} else |e| {{
        let code = os_error()
        {report}("write answered {{e}} host_error={{code > 0}}")
        return 3
    }}
    {report}("no write failed")
    0
}}
"#
    )
}

fn refuses_closed_pipe(row: &str, fd: u8, text: bool) {
    let output = closed_pipe(&mut command(row, &source(fd, text)), fd);
    check(row, output.status.code() == Some(3), &output);
    let report = if fd == 1 {
        &output.stderr
    } else {
        &output.stdout
    };
    check(
        row,
        report == b"write answered io host_error=true\n",
        &output,
    );
}

#[test]
fn stdout_closed_pipe_answers_io() {
    let row = "stdout_closed_pipe_answers_io";
    let output = closed_pipe(
        &mut command(row, include_str!("fixtures/closed_stdout.lu")),
        1,
    );
    check(row, output.status.code() == Some(3), &output);
    check(row, output.stderr == b"write 0 answered io\n", &output);
}

#[test]
fn stdout_one_byte_closed_pipe_answers_io() {
    refuses_closed_pipe("stdout_one_byte_closed_pipe_answers_io", 1, false);
}

#[test]
fn stderr_closed_pipe_answers_io() {
    refuses_closed_pipe("stderr_closed_pipe_answers_io", 2, false);
}

#[test]
fn stdout_text_closed_pipe_answers_io() {
    refuses_closed_pipe("stdout_text_closed_pipe_answers_io", 1, true);
}

#[test]
fn stderr_text_closed_pipe_answers_io() {
    refuses_closed_pipe("stderr_text_closed_pipe_answers_io", 2, true);
}

#[test]
fn copy_to_closed_stdout_answers_io_and_rewinds() {
    let row = "copy_to_closed_stdout_answers_io_and_rewinds";
    let source = r#"fn main() -> int {
    fs_write_text("input", "abc") else { return 4 }
    let fd = fs_open("input") else { return 5 }
    fs_copy_chunk(fd, 1, 3) else |e| {
        let code = os_error()
        let at = fs_tell(fd) else -1
        eprint("copy answered {e} host_error={code > 0} offset={at}")
        return 3
    }
    eprint("no write failed")
    0
}
"#;
    let output = closed_pipe(&mut command(row, source), 1);
    check(row, output.status.code() == Some(3), &output);
    check(
        row,
        output.stderr == b"copy answered io host_error=true offset=0\n",
        &output,
    );
}

const ORDERED_BYTES: &str = r#"fn main() -> int {
    print("first")
    var bytes = List[byte]()
    (mut bytes).push(0 as byte)
    (mut bytes).push(65 as byte)
    (mut bytes).push(255 as byte)
    (mut bytes).push(10 as byte)
    fs_write_chunk(1, bytes) else { return 4 }
    fs_write(1, "last") else { return 5 }
    eprint("error before")
    fs_write_chunk(2, bytes) else { return 6 }
    fs_write(2, "error after") else { return 7 }
    0
}
"#;

#[test]
fn stdout_open_pipe_accepts_exact_bytes() {
    let row = "stdout_open_pipe_accepts_exact_bytes";
    let output = command(row, ORDERED_BYTES).output().expect("run lupin");
    check(row, output.status.code() == Some(0), &output);
    check(row, output.stdout == b"first\n\0A\xff\nlast", &output);
}

#[test]
fn stderr_open_pipe_accepts_exact_bytes() {
    let row = "stderr_open_pipe_accepts_exact_bytes";
    let output = command(row, ORDERED_BYTES).output().expect("run lupin");
    check(row, output.status.code() == Some(0), &output);
    check(
        row,
        output.stderr == b"error before\n\0A\xff\nerror after",
        &output,
    );
}

#[test]
fn standard_stream_capture_preserves_binary_order() {
    let row = "standard_stream_capture_preserves_binary_order";
    // A record's stdout is the PROGRAM's bytes, not the JSON written to the
    // command's own stdout. Non-live fs writes must never touch that pipe.
    let dir = scratch(row);
    std::fs::write(dir.join("main.lu"), ORDERED_BYTES).expect("write source");
    let output = Command::new(env!("CARGO_BIN_EXE_lupin"))
        .args(["conform-run", "--json", "main.lu"])
        .current_dir(&dir)
        .env("HOME", dir.join("home"))
        .env("SHELL", "/bin/sh")
        .stdin(Stdio::null())
        .output()
        .expect("observe lupin");
    check(row, output.status.success(), &output);
    let record: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("one JSON record");
    check(row, record["verdict"] == "exit(0)", &record);
    check(
        row,
        record["stdout_sha256"] == wolf_interp::sha256::hex(b"first\n\0A\xff\nlast"),
        &record,
    );
    check(row, output.stderr.is_empty(), &output);
}

#[test]
fn successful_standard_write_clears_os_error() {
    let row = "successful_standard_write_clears_os_error";
    let source = r#"fn main() -> int {
    fs_read(1, 1) else {}
    let before = os_error()
    fs_write(1, "ok") else { return 4 }
    let after = os_error()
    eprint("before {before > 0} after {after}")
    0
}
"#;
    let output = command(row, source).output().expect("run lupin");
    check(row, output.status.code() == Some(0), &output);
    check(row, output.stdout == b"ok", &output);
    check(row, output.stderr == b"before true after 0\n", &output);
}
