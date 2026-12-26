//! `lupin script-host`: a long-lived script on a Unix socket.
//!
//! Each row starts the built binary as a supervisor would, in a directory
//! of its own, with the test playing the server at the other end of the
//! socket. What is held: a wait has no upper limit and costs nothing while
//! nothing happens; work is bounded per turn, not per lifetime; and every
//! end is told apart by one JSON record.
#![cfg(unix)]

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::Value;

/// Answers every message until the other end closes.
const ECHO: &str = r#"
fn main() -> !int {
    let s = net_connect_unix("s")?
    while true {
        let _ready = net_wait([s], -1)?
        let text = net_read(s, 64) else |_e| { return 0 }
        net_write(s, "ok {text}")?
    }
    0
}
"#;

struct Rig {
    dir: PathBuf,
    listener: UnixListener,
    child: Option<Child>,
}

struct End {
    status: ExitStatus,
    stdout: String,
    stderr: String,
    /// The report file's lines.
    report: Vec<Value>,
}

impl End {
    fn last(&self) -> &Value {
        self.report
            .last()
            .unwrap_or_else(|| panic!("no report; stderr: {}", self.stderr))
    }

    fn reason(&self) -> &str {
        self.last()["reason"].as_str().expect("a reason")
    }
}

impl Rig {
    /// The script in a short-named directory (a socket path has about a
    /// hundred bytes), with the server's socket `s` beside it.
    fn new(source: &str) -> Rig {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "sh{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).expect("the row's directory");
        std::fs::write(dir.join("main.lu"), source).expect("the script");
        let listener = UnixListener::bind(dir.join("s")).expect("the server's socket");
        Rig {
            dir,
            listener,
            child: None,
        }
    }

    fn start(&mut self, flags: &[&str]) {
        self.start_as("main.lu", flags);
    }

    /// Starts the script under the name `entry`.
    fn start_as(&mut self, entry: &str, flags: &[&str]) {
        let child = Command::new(env!("CARGO_BIN_EXE_lupin"))
            .arg("script-host")
            .args(flags)
            .arg(entry)
            .current_dir(&self.dir)
            .env_remove("LUPIN_STD")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("lupin starts");
        self.child = Some(child);
    }

    /// Starts the script with its report in a file and takes its connection.
    fn connect(&mut self, flags: &[&str]) -> UnixStream {
        let mut all = vec!["--report=r"];
        all.extend_from_slice(flags);
        self.start(&all);
        self.listener.set_nonblocking(true).expect("nonblocking");
        let started = Instant::now();
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).expect("blocking");
                    stream
                        .set_read_timeout(Some(Duration::from_secs(60)))
                        .expect("a read timeout");
                    return stream;
                }
                Err(_) => {
                    let ended = self.child().try_wait().expect("try_wait");
                    if ended.is_some() || started.elapsed() > Duration::from_secs(30) {
                        let end = self.end();
                        panic!("the script never connected: {}", end.stderr);
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }

    fn child(&mut self) -> &mut Child {
        self.child.as_mut().expect("started")
    }

    fn pid(&mut self) -> Pid {
        Pid::from_raw(i32::try_from(self.child().id()).expect("a pid"))
    }

    /// Waits for the end, at most a minute and a half.
    fn end(&mut self) -> End {
        let started = Instant::now();
        while self.child().try_wait().expect("try_wait").is_none() {
            if started.elapsed() > Duration::from_secs(90) {
                self.child().kill().expect("kill");
                self.child().wait().expect("wait");
                panic!("the script did not end");
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let out = self
            .child
            .take()
            .expect("started")
            .wait_with_output()
            .expect("output");
        let report = std::fs::read_to_string(self.dir.join("r")).unwrap_or_default();
        End {
            status: out.status,
            stdout: String::from_utf8(out.stdout).expect("text"),
            stderr: String::from_utf8(out.stderr).expect("text"),
            report: report
                .lines()
                .map(|line| serde_json::from_str(line).expect("each record is JSON"))
                .collect(),
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn ask(stream: &mut UnixStream, text: &str) -> String {
    stream.write_all(text.as_bytes()).expect("send");
    let mut buffer = [0u8; 256];
    let n = stream.read(&mut buffer).expect("an answer");
    String::from_utf8(buffer[..n].to_vec()).expect("text")
}

/// H2: twelve silent seconds, past the ten that end a wait under `run`.
#[test]
fn a_wait_has_no_upper_limit() {
    let mut rig = Rig::new(ECHO);
    let mut stream = rig.connect(&[]);
    std::thread::sleep(Duration::from_secs(12));
    assert_eq!(ask(&mut stream, "late"), "ok late");
    drop(stream);
    let end = rig.end();
    assert_eq!(end.status.code(), Some(0), "{}", end.stderr);
    assert_eq!(end.reason(), "exit");
}

/// H3: nothing happens, so nothing wakes. The report counts the returns
/// from the kernel's wait; Linux also says what every thread did.
#[test]
fn an_idle_script_never_wakes() {
    #[cfg(target_os = "linux")]
    fn switches(pid: Pid) -> u64 {
        std::fs::read_dir(format!("/proc/{pid}/task"))
            .expect("threads")
            .map(|entry| {
                let status = entry.expect("a thread").path().join("status");
                std::fs::read_to_string(status)
                    .expect("status")
                    .lines()
                    .filter_map(|line| line.split_once("ctxt_switches:"))
                    .map(|(_, count)| count.trim().parse::<u64>().expect("a count"))
                    .sum::<u64>()
            })
            .sum()
    }
    let mut rig = Rig::new(ECHO);
    let mut stream = rig.connect(&[]);
    assert_eq!(ask(&mut stream, "a"), "ok a");
    std::thread::sleep(Duration::from_millis(500));
    #[cfg(target_os = "linux")]
    let before = switches(rig.pid());
    std::thread::sleep(Duration::from_secs(10));
    #[cfg(target_os = "linux")]
    assert_eq!(switches(rig.pid()), before, "a thread ran while idle");
    drop(stream);
    let end = rig.end();
    let wakes = end.last()["wakes"].as_u64().expect("wakes");
    assert!(wakes <= 2, "one message and one close, but {wakes} wakes");
}

/// H4: a deadline is never early, and not late.
#[test]
fn a_deadline_is_kept() {
    let mut rig = Rig::new(
        r#"
fn main() -> !int {
    let s = net_connect_unix("s")?
    for _i in 0..10 {
        let before = os_clock_ns()
        let ready = net_wait([s], 200)?
        print("{ready.len} {(os_clock_ns() - before) / 1000}")
    }
    0
}
"#,
    );
    let _stream = rig.connect(&[]);
    let end = rig.end();
    let lines: Vec<&str> = end.stdout.lines().collect();
    assert_eq!(lines.len(), 10, "{}", end.stderr);
    for line in lines {
        let (ready, took) = line.split_once(' ').expect("two numbers");
        let took: u64 = took.parse().expect("microseconds");
        assert_eq!(ready, "0");
        assert!((200_000..=250_000).contains(&took), "{took} us");
    }
}

/// H5: the other end going away ends the wait and the script.
#[test]
fn a_closed_socket_ends_the_wait() {
    let mut rig = Rig::new(ECHO);
    let mut stream = rig.connect(&[]);
    assert_eq!(ask(&mut stream, "a"), "ok a");
    std::thread::sleep(Duration::from_millis(200));
    let closed = Instant::now();
    drop(stream);
    let end = rig.end();
    assert!(closed.elapsed() < Duration::from_millis(500));
    assert_eq!(end.status.code(), Some(0));
    assert_eq!(end.reason(), "exit");
}

/// H6: SIGTERM ends a parked script; a stop and a continue do not.
#[test]
fn signals_end_or_resume_a_wait() {
    let mut rig = Rig::new(ECHO);
    let mut stream = rig.connect(&[]);
    assert_eq!(ask(&mut stream, "a"), "ok a");
    std::thread::sleep(Duration::from_millis(100));
    let pid = rig.pid();
    kill(pid, Signal::SIGSTOP).expect("stop");
    std::thread::sleep(Duration::from_millis(200));
    kill(pid, Signal::SIGCONT).expect("continue");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(ask(&mut stream, "b"), "ok b");
    kill(pid, Signal::SIGTERM).expect("terminate");
    assert_eq!(rig.end().status.signal(), Some(15));
}

/// A script that works `n` loop turns for each message.
fn worker(n: u32) -> String {
    format!(
        r#"
fn main() -> !int {{
    let s = net_connect_unix("s")?
    while true {{
        let _ready = net_wait([s], -1)?
        let _text = net_read(s, 64) else |_e| {{ return 0 }}
        var i = 0
        while i < {n} {{ i = i + 1 }}
        net_write(s, "{{i}}")?
    }}
    0
}}
"#
    )
}

/// H7: the budget belongs to a turn. A hundred turns take together many
/// times what one may.
#[test]
fn the_step_budget_starts_again_with_each_input() {
    let mut rig = Rig::new(&worker(1000));
    let mut stream = rig.connect(&["--turn-steps=20000"]);
    for _ in 0..100 {
        assert_eq!(ask(&mut stream, "x"), "1000");
    }
    drop(stream);
    let end = rig.end();
    assert_eq!(end.reason(), "exit", "{}", end.stderr);
    assert!(end.last()["turns"].as_u64().expect("turns") >= 100);
}

/// H7 at full size: past the 50,000,000 steps that end a whole run under
/// `lupin run`. Minutes in a debug build, so it is asked for by name.
#[test]
#[ignore = "minutes in a debug build"]
fn a_script_outlives_the_run_limit() {
    let mut rig = Rig::new(&worker(150_000));
    let mut stream = rig.connect(&["--turn-ms=0"]);
    for _ in 0..200 {
        assert_eq!(ask(&mut stream, "x"), "150000");
    }
    drop(stream);
    assert_eq!(rig.end().reason(), "exit");
}

/// H8: a loop that never ends is stopped, and the record says where.
#[test]
fn an_endless_loop_breaks_the_step_budget() {
    let source = "fn main() -> !int {\n    let s = net_connect_unix(\"s\")?\n    \
                  let _text = net_read(s, 64)?\n    while true {\n        let _x = 1\n    }\n    0\n}\n";
    let mut rig = Rig::new(source);
    let mut stream = rig.connect(&["--turn-steps=50000"]);
    stream.write_all(b"go").expect("send");
    let end = rig.end();
    assert_eq!(end.status.code(), Some(4));
    let last = end.last();
    assert_eq!(last["reason"], "turn-steps");
    assert_eq!(last["status"], 4);
    assert_eq!(last["file"], "main.lu");
    let line = last["line"].as_u64().expect("a line");
    assert!((4..=5).contains(&line), "line {line}");

    // Before the first input it is the start's budget.
    let mut rig =
        Rig::new("fn main() -> !int {\n    while true {\n        let _x = 1\n    }\n    0\n}\n");
    rig.start(&["--report=r", "--start-steps=50000"]);
    let end = rig.end();
    assert_eq!(end.reason(), "start-steps");
    assert_eq!(end.status.code(), Some(4));
}

/// H9: the clock stops a turn that works too long, and not one that is
/// parked as long: here a write nobody reads yet.
#[test]
fn the_clock_counts_work_and_not_parking() {
    let mut rig = Rig::new(&worker(1_000_000_000));
    let mut stream = rig.connect(&["--turn-steps=0", "--turn-ms=200"]);
    stream.write_all(b"go").expect("send");
    let sent = Instant::now();
    let end = rig.end();
    assert_eq!(end.reason(), "turn-ms");
    assert_eq!(end.status.code(), Some(4));
    assert!(sent.elapsed() >= Duration::from_millis(200));
    assert!(sent.elapsed() < Duration::from_secs(5));

    let mut rig = Rig::new(
        r#"
fn main() -> !int {
    let s = net_connect_unix("s")?
    let _text = net_read(s, 64)?
    var big = "0123456789abcdef"
    for _i in 0..18 { big = "{big}{big}" }
    net_write(s, big)?
    0
}
"#,
    );
    let mut stream = rig.connect(&["--turn-ms=1000"]);
    stream.write_all(b"go").expect("send");
    std::thread::sleep(Duration::from_millis(2500));
    let mut all = Vec::new();
    stream.read_to_end(&mut all).expect("the whole write");
    assert_eq!(all.len(), 16 << 18);
    let end = rig.end();
    assert_eq!(end.reason(), "exit", "{}", end.stderr);
}

/// H10: waiting again and again on something already ready, without ever
/// taking it, is a busy loop in small turns. Real traffic is not.
#[test]
fn a_wait_that_makes_no_progress_is_stopped() {
    let mut rig = Rig::new(
        r#"
fn main() -> !int {
    let s = net_connect_unix("s")?
    while true { let _ready = net_wait([s], -1)? }
    0
}
"#,
    );
    let stream = rig.connect(&[]);
    drop(stream);
    let end = rig.end();
    assert_eq!(end.reason(), "spin");
    assert_eq!(end.status.code(), Some(4));

    let mut rig = Rig::new(ECHO);
    let mut stream = rig.connect(&[]);
    for _ in 0..5000 {
        assert_eq!(ask(&mut stream, "m"), "ok m");
    }
    drop(stream);
    assert_eq!(rig.end().reason(), "exit");
}

/// H17: one end record for each way to end, the last line of the report.
#[test]
fn every_end_has_its_own_record() {
    let rows: [(&str, &str, i32); 7] = [
        ("fn main() -> !int { 0 }\n", "exit", 0),
        // The program's own 4, which a refusal's status cannot be told from.
        ("fn main() -> !int { 4 }\n", "exit", 4),
        ("fn main() -> !int { let = 3 }\n", "rejected", 2),
        (
            "fn main() -> !int {\n    let l = List[int]()\n    let n = 3\n    l[n]\n}\n",
            "trap",
            3,
        ),
        (
            "fn main() -> !int {\n    let _c = os_spawn([\"/bin/echo\"])?\n    0\n}\n",
            "refused",
            4,
        ),
        (
            "fn main() -> !int {\n    let _l = net_listen(\"127.0.0.1:0\")?\n    0\n}\n",
            "refused",
            4,
        ),
        (
            "fn main() -> !int {\n    let ch = channel[int](1)\n    select {\n        \
             v from ch => { print(\"{v}\") },\n        timeout(5.s) => { print(\"timer\") },\n    \
             }\n    0\n}\n",
            "unsupported",
            4,
        ),
    ];
    for (source, reason, status) in rows {
        let mut rig = Rig::new(source);
        rig.start(&["--report=r"]);
        let end = rig.end();
        assert_eq!(end.status.code(), Some(status), "{source}\n{}", end.stderr);
        let last = end.last();
        assert_eq!(last["lupin-script"], 1);
        assert_eq!(last["record"], "end");
        assert_eq!(last["reason"], reason, "{source}");
        assert_eq!(last["status"], status);
        assert!(last["peak_kib"].as_u64().expect("a peak") > 1000);
        let ends = end.report.iter().filter(|r| r["record"] == "end").count();
        assert_eq!(ends, 1, "{source}");
        assert!(!end.stdout.contains("timer"), "a timer fired at once");
        match reason {
            "rejected" => assert_eq!(last["code"], "E0207"),
            "trap" => {
                assert_eq!(last["kind"], "bounds");
                assert_eq!(
                    (&last["file"], &last["line"]),
                    (&"main.lu".into(), &4.into())
                );
            }
            "refused" => assert_eq!(last["line"], 2),
            _ => {}
        }
    }
}

/// H17: a script that loaded says which files it is made of, before it
/// runs; without `--report` the records are standard error's last lines.
#[test]
fn the_loaded_record_names_the_files() {
    let source = "fn main() -> !int {\n    eprint(\"mine\")\n    0\n}\n";
    let mut rig = Rig::new(source);
    rig.start(&[]);
    let end = rig.end();
    let lines: Vec<&str> = end.stderr.lines().collect();
    let loaded: Value = serde_json::from_str(lines[0]).expect("the first line");
    assert_eq!(loaded["record"], "loaded");
    assert_eq!(loaded["files"][0]["path"], "main.lu");
    assert_eq!(
        loaded["files"][0]["sha256"],
        wolf_interp::sha256::hex(source.as_bytes())
    );
    let last: Value = serde_json::from_str(lines[lines.len() - 1]).expect("the last line");
    assert_eq!(last["reason"], "exit");
}

/// Files are named the way the script itself was named on the command line,
/// in the records and in the line for a person.
#[test]
fn files_are_named_as_the_script_was() {
    for form in ["", "./", "/"] {
        let mut rig = Rig::new("fn main() -> !int { part() }\n");
        let part = rig.dir.join("part.lu");
        let prefix = if form == "/" {
            format!("{}/", rig.dir.display())
        } else {
            form.to_owned()
        };
        let (main, second) = (format!("{prefix}main.lu"), format!("{prefix}part.lu"));

        std::fs::write(&part, "fn part() -> int { 0 }\n").expect("a second file");
        rig.start_as(&main, &["--report=r"]);
        let end = rig.end();
        assert_eq!(end.reason(), "exit", "{}", end.stderr);
        let files = end.report[0]["files"].as_array().expect("files");
        let paths: Vec<&str> = files.iter().filter_map(|f| f["path"].as_str()).collect();
        assert_eq!(paths, [&main, &second]);

        std::fs::write(&part, "fn part( -> int { 0 }\n").expect("a second file");
        rig.start_as(&main, &["--report=r"]);
        let end = rig.end();
        assert_eq!(end.reason(), "rejected", "{}", end.stderr);
        assert_eq!(end.last()["file"], second.as_str());
        assert!(
            end.stderr.starts_with(&format!("{second}:1:")),
            "{}",
            end.stderr
        );
    }
}

/// Standard input is never the script's: a supervisor may put the script's
/// own connection there, and each byte read from it would be stolen. The
/// bytes sent first are still in the socket after every way of asking.
#[test]
fn standard_input_is_left_alone() {
    let body = |call: &str| format!("fn main() -> !int {{\n    let _x = {call}?\n    0\n}}\n");
    let rows = [
        ("main.lu", body("fs_read(0, 4)"), "refused", 4),
        ("main.lu", body("fs_read_chunk(0, 4)"), "refused", 4),
        ("main.lu", body("read_line()"), "refused", 4),
        // The program itself comes from a path.
        ("-", "fn main() -> !int { 0 }\n".to_owned(), "rejected", 2),
        ("main.lu", "fn main() -> !int { 0 }\n".to_owned(), "exit", 0),
    ];
    for (entry, source, reason, status) in rows {
        let mut rig = Rig::new(&source);
        let (mut near, far) = UnixStream::pair().expect("a pair");
        near.write_all(b"fn main() -> !int { 7 }\n").expect("send");
        let mut kept = far.try_clone().expect("a second hold");
        let child = Command::new(env!("CARGO_BIN_EXE_lupin"))
            .args(["script-host", "--report=r", entry])
            .current_dir(&rig.dir)
            .env_remove("LUPIN_STD")
            .stdin(Stdio::from(std::os::fd::OwnedFd::from(far)))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("lupin starts");
        rig.child = Some(child);
        let end = rig.end();
        assert_eq!(end.reason(), reason, "{source}\n{}", end.stderr);
        assert_eq!(end.status.code(), Some(status), "{source}");
        drop(near);
        let mut left = String::new();
        kept.read_to_string(&mut left).expect("what is left");
        assert_eq!(left, "fn main() -> !int { 7 }\n", "{source}");
    }
}

/// Output passes through and is not kept: sixty megabytes printed, and the
/// process never holds them.
#[test]
fn printed_output_is_not_retained() {
    let mut rig = Rig::new(
        r#"
fn main() -> !int {
    var line = "0123456789abcdef"
    for _i in 0..12 { line = "{line}{line}" }
    for _i in 0..1000 { print(line) }
    0
}
"#,
    );
    rig.start(&["--report=r"]);
    let mut out = rig.child().stdout.take().expect("stdout");
    let copied = std::io::copy(&mut out, &mut std::io::sink()).expect("drain");
    assert_eq!(copied, 1000 * ((16 << 12) + 1));
    let end = rig.end();
    assert_eq!(end.reason(), "exit", "{}", end.stderr);
    let peak = end.last()["peak_kib"].as_u64().expect("a peak");
    assert!(peak < 40_000, "{peak} KiB");
}
