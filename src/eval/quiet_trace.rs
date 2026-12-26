//! A run nobody traces writes no trace (wolf-interp#476).
//!
//! `--trace` leaves a sentence for each rule that fires. These rows hold that
//! a sentence is written only once something wants it.

use std::cell::Cell;

use super::repl::{Fed, Session};
use super::*;

thread_local! {
    static WRITTEN: Cell<usize> = const { Cell::new(0) };
}

/// A sentence was finished on this thread.
pub(super) fn wrote() {
    WRITTEN.set(WRITTEN.get() + 1);
}

/// Calls, borrows, moves, opens a region and uses a channel.
const PROGRAM: &str = r#"
struct P { x: int }
impl P {
    fn m(mut self) -> int {
        self.x += 1
        self.x
    }
}
fn bump(mut a: int) -> int {
    a += 1
    a
}
fn main() -> !int {
    var p = P { x: 1 }
    var n: int = 0
    bump(mut n)
    n += (mut p).m()
    let q = p
    region r {
        let ys = [1, 2]
        n += ys.len
    }
    let ch = channel[int](1)
    ch.send(n)?
    let got = ch.recv()?
    if got + q.x == 7 { 0 } else { 1 }
}
"#;

/// The sentences the program's run finished, and the trace it left. The
/// scheduler's opening is not counted: it is written before a trace can be
/// asked for.
fn written(trace: Trace) -> (usize, Vec<String>) {
    std::thread::Builder::new()
        .stack_size(Machine::RUN_STACK)
        .spawn(move || {
            let program = crate::sema::load_source("t.lu", PROGRAM).expect("the row parses");
            let machine = Machine::new(&program).tracing(trace);
            WRITTEN.set(0);
            let run = machine.run_on_this_stack();
            assert_eq!(run.outcome, Outcome::Exit(0));
            (WRITTEN.get(), run.trace)
        })
        .expect("a thread")
        .join()
        .expect("the run")
}

#[test]
fn a_run_without_a_trace_writes_no_sentence() {
    let (all, lines) = written(Trace::All);
    assert!(
        lines.len() > 60 && all >= lines.len() - 1,
        "{all}, {lines:?}"
    );
    assert_eq!(written(Trace::Off), (0, Vec::new()));
}

/// The text of the call that opens at `from`, which is its `(`.
fn call(source: &str, from: usize) -> &str {
    let bytes = source.as_bytes();
    let (mut at, mut depth, mut quoted) = (from, 0, false);
    loop {
        match bytes[at] {
            b'\\' if quoted => at += 1,
            b'"' => quoted = !quoted,
            b'(' if !quoted => depth += 1,
            b')' if !quoted => depth -= 1,
            _ => {}
        }
        at += 1;
        if depth == 0 {
            return &source[from..at];
        }
    }
}

/// A `format!` in the call would run whether or not the rule is kept.
#[test]
fn no_sentence_is_built_before_it_is_wanted() {
    let sources = [
        ("builtin.rs", include_str!("builtin.rs")),
        ("conc.rs", include_str!("conc.rs")),
        ("fs.rs", include_str!("fs.rs")),
        ("mod.rs", include_str!("mod.rs")),
        ("net.rs", include_str!("net.rs")),
        ("os.rs", include_str!("os.rs")),
        ("prov.rs", include_str!("prov.rs")),
        ("rawop.rs", include_str!("rawop.rs")),
        ("sched.rs", include_str!("sched.rs")),
    ];
    let (mut calls, mut early) = (0, Vec::new());
    for (file, source) in sources {
        for name in [".fire(", ".note("] {
            for (at, _) in source.match_indices(name) {
                calls += 1;
                if call(source, at + name.len() - 1).contains("format!(") {
                    early.push(format!("{file}:{}", source[..at].lines().count()));
                }
            }
        }
    }
    assert!(calls > 150, "{calls} calls found");
    assert!(early.is_empty(), "{} calls: {early:?}", early.len());
}

/// The prompt turns the trace on in mid-session. From there on it shows the
/// borrow records' rules and the scheduler's, whose events were counted all
/// along.
#[test]
fn a_trace_turned_on_late_shows_every_rule_from_there_on() {
    let mut session = Session::new(None);
    let mut said = Vec::new();
    for line in [
        "let ch = channel[int](1)",
        "ch.send(1)",
        "fn bump(mut a: int) -> int { a += 1; a }",
        "var n: int = 1",
        ":trace on",
        "ch.recv()",
        "bump(mut n)",
        ":trace off",
        "bump(mut n)",
        ":trace show 100",
    ] {
        let Fed::Output(lines) = session.feed_line(line) else {
            panic!("{line} is one input");
        };
        said = lines;
    }
    let count = |what: &str| said.iter().filter(|line| line.contains(what)).count();
    assert_eq!(count("ev#3 channel#0 recv k=1 pairs"), 1, "{said:#?}");
    assert_eq!(count(" ev#"), 1, "{said:#?}");
    assert_eq!(count("retag `t0:0:n`"), 1, "{said:#?}");
    assert_eq!(count("call `bump`"), 1, "{said:#?}");
}
