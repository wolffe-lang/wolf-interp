//! Both directions of `[conc.mm.hb.chan]`. With FIFO the first child reaches
//! its channel operation before the second starts. Neither child joins the
//! other, so the ordering of the word accesses comes solely from the channel.

use wolf_interp::eval::{self, Outcome, Trace};
use wolf_interp::trap::TrapKind;

const RECV: &str = "let value = meet.recv() else |_| 0";
const SELECT: &str = "select { _ from meet => {} }";
const SEND: &str = "meet.send(1) else {}";
const WRITE: &str = "unsafe { word = 7 }";
const READ: &str = r#"unsafe { let n = word; print("{n}") }"#;

fn pair(first: &str, second: &str, capacity: u8) -> eval::Run {
    let source = format!(
        r#"var word: int = 0
fn main() -> !int {{
    let meet = channel[int]({capacity})
    scope s {{
        s.spawn(fn() {{ {first} }})
        s.spawn(fn() {{ {second} }})
    }}
    0
}}
"#
    );
    eval::run_source_seeded("main.lu", &source, Some(0), Trace::All).expect("valid fixture")
}

fn ordered(first: &str, second: &str, trace: &str) {
    let run = pair(first, second, 0);
    assert!(
        run.trace.iter().any(|line| line.contains(trace)),
        "missing {trace}: {:?}",
        run.trace
    );
    assert!(matches!(run.outcome, Outcome::Exit(0)), "{:?}", run.outcome);
    assert_eq!(run.stdout, b"7\n");
}

fn race(first: &str, second: &str, capacity: u8) {
    let run = pair(first, second, capacity);
    let Outcome::Trap(trap) = run.outcome else {
        panic!("missing race: {:?}", run.outcome)
    };
    assert_eq!(trap.kind, TrapKind::Race);
    assert_eq!(trap.rule.anchor(), "conc.mm.race.3");
}

#[test]
fn sender_arrives_before_receive() {
    ordered(
        &format!("{SEND}; {READ}"),
        &format!("{WRITE}; {RECV}"),
        "blocks sending",
    );
}

#[test]
fn receiver_arrives_before_send() {
    ordered(
        &format!("{WRITE}; {RECV}"),
        &format!("{SEND}; {READ}"),
        "blocks receiving",
    );
}

#[test]
fn select_commits_an_already_waiting_sender() {
    ordered(
        &format!("{SEND}; {READ}"),
        &format!("{WRITE}; {SELECT}"),
        "pairs inside the committed arm",
    );
}

#[test]
fn select_waits_for_a_sender() {
    ordered(
        &format!("{WRITE}; {SELECT}"),
        &format!("{SEND}; {READ}"),
        "commits select arm 0",
    );
}

#[test]
fn forward_publication_is_preserved() {
    ordered(
        &format!("{WRITE}; {SEND}"),
        &format!("{RECV}; {READ}"),
        "blocks sending",
    );
}

#[test]
fn buffering_does_not_publish_the_receiver_clock() {
    race(&format!("{WRITE}; {RECV}"), &format!("{SEND}; {READ}"), 1);
}

#[test]
fn operations_after_the_two_returns_are_unordered() {
    race(&format!("{SEND}; {READ}"), &format!("{RECV}; {WRITE}"), 0);
}
