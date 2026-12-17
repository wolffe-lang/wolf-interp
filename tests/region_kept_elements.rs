//! wolf-interp#232: a `str` built in a region block and kept past the block
//! in a `List`, or sent past it on a channel, names bytes that died with the
//! region. `push` lends (`[mem.region.edge.elem]`) and a `str` shares its
//! bytes (`[mem.tier0.move.3]`), so the element is the block's own bytes; a
//! `str` payload crosses as its view and the bytes stay where they were built
//! (`[conc.chan.payload]`). The compiler refuses every red program below with
//! E1010 (the ones whose store is a struct field or a `Map` value, with
//! E1004), and the dynamic meaning is `region-fault` (`[mem.region.escape]`,
//! `[conf.trap.map]`), at the read that reaches the dead bytes
//! (`[mem.region.intra.2]`).
//!
//! Binding, passing, sending and receiving a `str` copy its two-word view and
//! touch none of its bytes (`[mem.region.escape]`, `[conc.chan.payload]`), so
//! none of them faults: a payload received and never read runs. The reads are
//! a place read (`got`, `l.last`, `xs[i]`, `m[k]`), the element `get`,
//! `first`, `last` and `pop` answer (`[mem.list.pop]` names them reads, the
//! subscript's twins), and an interpolation, which copies its operands' bytes
//! (`[mem.region.escape]`). The controls keep every legal shape running, and
//! every shape that already faulted faulting where it did.

use wolf_interp::frontend::observe;
use wolf_interp::protocol::Verdict;
use wolf_interp::trap::TrapKind;

/// The 1-based line of byte `offset` in `source`.
fn line_of(source: &str, offset: usize) -> usize {
    source[..offset].matches('\n').count() + 1
}

/// The 1-based line of `marker`, which must occur exactly once.
fn line_of_marker(source: &str, marker: &str) -> usize {
    assert_eq!(
        source.matches(marker).count(),
        1,
        "the marker {marker:?} must be unique"
    );
    line_of(source, source.find(marker).expect("counted above"))
}

/// `region-fault` under `[mem.region.intra.2]`, naming the freed region
/// `pass`, raised on the line that holds `marker`, with nothing printed.
fn faults_at(source: &str, marker: &str) {
    let obs = observe(source.as_bytes(), None);
    assert_eq!(
        obs.verdict,
        Verdict::Trap(TrapKind::RegionFault),
        "stdout {:?}, reason {:?}",
        String::from_utf8_lossy(&obs.stdout),
        obs.reason
    );
    let trap = obs.trap.expect("a trap verdict carries its trap");
    assert_eq!(trap.rule.anchor(), "mem.region.intra.2", "{}", trap.message);
    assert!(trap.message.contains("`pass`"), "{}", trap.message);
    assert_eq!(
        line_of(source, trap.span.start),
        line_of_marker(source, marker),
        "{}",
        trap.message
    );
    assert_eq!(String::from_utf8_lossy(&obs.stdout), "");
}

fn runs(source: &str, want: &str) {
    let obs = observe(source.as_bytes(), None);
    assert_eq!(
        obs.verdict,
        Verdict::Exit(0),
        "{:?} {:?}",
        obs.trap,
        obs.reason
    );
    assert_eq!(String::from_utf8_lossy(&obs.stdout), want);
}

/// The issue's program: the builtin push under `in st { }`.
const LIST_PUSH: &str = r#"fn main() -> int {
    let st = region()
    in st {
        let seq0 = 0
        var xs = List[str]()
        region pass {
            let s = "built in pass, {seq0} uses"
            (mut xs).push(s)
        }
        print("{xs[0]}")
    }
    0
}
"#;

/// The same list, then `READ` in place of the index read.
const LIST_THEN: &str = r#"fn main() -> int {
    let st = region()
    in st {
        let seq0 = 0
        var xs = List[str]()
        region pass {
            let s = "built in pass, {seq0} uses"
            (mut xs).push(s)
        }
        READ
    }
    0
}
"#;

/// A `Map` value stored from the block, then `READ`.
const MAP_THEN: &str = r#"fn main() -> int {
    let st = region()
    in st {
        let seq0 = 0
        var m = Map[str, str]()
        region pass {
            let s = "built in pass, {seq0} uses"
            m["k"] = s
        }
        READ
    }
    0
}
"#;

/// A payload sent from the block, then `READ`.
const CHAN_THEN: &str = r#"fn main() -> int {
    let seq0 = 0
    let ch = channel[str](1)
    region pass {
        let s = "built in pass, {seq0} uses"
        ch.send(s) else {}
    }
    READ
    0
}
"#;

/// A struct field stored from the block, then `READ`.
const FIELD_THEN: &str = r#"struct Log {
    last: str,
    seq: int,
}

fn main() -> int {
    let st = region()
    in st {
        let seq0 = 0
        var l = Log { last: "", seq: 0 }
        region pass {
            let s = "built in pass, {seq0} uses"
            l.last = s
        }
        READ
    }
    0
}
"#;

// -- a List keeps the bytes: the element read faults -----------------------

#[test]
fn a_str_pushed_in_a_region_faults_at_the_index_read() {
    faults_at(LIST_PUSH, "print(");
}

#[test]
fn a_callee_push_keeps_the_dead_bytes_too() {
    let source = r#"fn keep(mut xs: List[str], s: str) {
    (mut xs).push(s)
}

fn main() -> int {
    let st = region()
    in st {
        let seq0 = 0
        var xs = List[str]()
        region pass {
            let s = "built in pass, {seq0} uses"
            in st {
                keep(mut xs, s)
            }
        }
        print("{xs[0]}")
    }
    0
}
"#;
    faults_at(source, "print(");
}

#[test]
fn a_generic_callee_push_keeps_the_dead_bytes_too() {
    let source = r#"fn push_g[T](mut xs: List[T], v: T) {
    (mut xs).push(v)
}

fn main() -> int {
    let st = region()
    in st {
        let seq0 = 0
        var xs = List[str]()
        region pass {
            let s = "built in pass, {seq0} uses"
            in st {
                push_g(mut xs, s)
            }
        }
        print("{xs[0]}")
    }
    0
}
"#;
    faults_at(source, "print(");
}

#[test]
fn a_list_returned_holding_the_str_faults_at_the_index_read() {
    let source = r#"fn mk(s: str) -> List[str] {
    var o = List[str]()
    (mut o).push(s)
    o
}

fn main() -> int {
    let st = region()
    in st {
        let seq0 = 0
        var o = List[str]()
        region pass {
            let s = "built in pass, {seq0} uses"
            in st {
                o = mk(s)
            }
        }
        print("{o[0]}")
    }
    0
}
"#;
    faults_at(source, "print(");
}

#[test]
fn get_reads_the_dead_element() {
    faults_at(
        &LIST_THEN.replace("READ", r#"print("{xs.get(0) else "?"}")"#),
        "print(",
    );
}

#[test]
fn first_reads_the_dead_element() {
    faults_at(
        &LIST_THEN.replace("READ", r#"print("{xs.first() else "?"}")"#),
        "print(",
    );
}

#[test]
fn last_reads_the_dead_element() {
    faults_at(
        &LIST_THEN.replace("READ", r#"print("{xs.last() else "?"}")"#),
        "print(",
    );
}

#[test]
fn pop_reads_the_dead_element() {
    faults_at(
        &LIST_THEN.replace("READ", r#"print("{(mut xs).pop() else "?"}")"#),
        "print(",
    );
}

#[test]
fn pop_reads_the_element_even_when_the_answer_is_dropped() {
    // `[mem.list.pop]`: `pop` "removes and answers the last element", one of
    // the recoverable `List` reads; what the caller does with the answer
    // does not make it less of a read.
    let source = LIST_THEN.replace(
        "READ",
        "let _ = (mut xs).pop() else \"?\"\n        print(\"{xs.len}\")",
    );
    faults_at(&source, "let _ = (mut xs).pop()");
}

#[test]
fn a_list_field_of_an_outer_struct_faults_at_the_index_read() {
    let source = r#"struct Log {
    lines: List[str],
}

fn main() -> int {
    let st = region()
    in st {
        let seq0 = 0
        var log = Log { lines: List[str]() }
        region pass {
            let s = "built in pass, {seq0} uses"
            (mut log.lines).push(s)
        }
        print("{log.lines[0]}")
    }
    0
}
"#;
    faults_at(source, "print(");
}

#[test]
fn a_list_inside_a_list_faults_at_the_inner_read() {
    let source = r#"fn main() -> int {
    let st = region()
    in st {
        let seq0 = 0
        var rows = List[List[str]]()
        (mut rows).push(List[str]())
        region pass {
            let s = "built in pass, {seq0} uses"
            (mut rows[0]).push(s)
        }
        print("{rows[0][0]}")
    }
    0
}
"#;
    faults_at(source, "print(");
}

// -- a value that sits in no place: the interpolation reads its bytes ------

#[test]
fn a_removed_value_faults_when_it_is_rendered() {
    faults_at(
        &MAP_THEN.replace("READ", r#"print("{(mut m).remove("k") else "?"}")"#),
        "print(",
    );
}

#[test]
fn a_received_payload_faults_when_it_is_rendered() {
    faults_at(
        &CHAN_THEN.replace("READ", r#"print("{ch.recv() else "?"}")"#),
        "print(",
    );
}

#[test]
fn a_payload_a_callee_sent_faults_when_it_is_rendered() {
    let source = r#"fn fwd(ch: channel[str], s: str) {
    ch.send(s) else {}
}

fn main() -> int {
    let seq0 = 0
    let ch = channel[str](1)
    region pass {
        let s = "built in pass, {seq0} uses"
        fwd(ch, s)
    }
    print("{ch.recv() else "?"}")
    0
}
"#;
    faults_at(source, "print(");
}

#[test]
fn a_whole_list_rendered_reads_its_dead_element() {
    faults_at(&LIST_THEN.replace("READ", r#"print("{xs}")"#), "print(");
}

#[test]
fn a_whole_struct_rendered_reads_its_dead_field() {
    faults_at(&FIELD_THEN.replace("READ", r#"print("{l}")"#), "print(");
}

// -- controls: unchanged at every head -------------------------------------

#[test]
fn a_str_built_before_the_region_reads_clean() {
    let source = r#"fn main() -> int {
    let st = region()
    in st {
        let seq0 = 0
        var xs = List[str]()
        let t = "built outside, {seq0} uses"
        region pass {
            (mut xs).push(t)
        }
        print("{xs[0]}")
    }
    0
}
"#;
    runs(source, "built outside, 0 uses\n");
}

#[test]
fn a_copy_written_at_the_push_reads_clean() {
    // `[mem.region.outer-write]`: `copy` at a store into an outer value is
    // the materializing copy, made in the list's own region.
    runs(
        &LIST_PUSH.replace("(mut xs).push(s)", "(mut xs).push(copy s)"),
        "built in pass, 0 uses\n",
    );
}

#[test]
fn an_element_read_while_its_region_lives_reads_clean() {
    let source = r#"fn main() -> int {
    let seq0 = 0
    region pass {
        let s = "built in pass, {seq0} uses"
        var ys = List[str]()
        (mut ys).push(s)
        print("{ys[0]}")
    }
    0
}
"#;
    runs(source, "built in pass, 0 uses\n");
}

#[test]
fn a_value_that_outlives_its_list_reads_clean() {
    // The list dies with `pass`; the element's bytes were built before it
    // and live on. The compiler refuses this conservatively (E1010 at
    // `keep`); the bytes read here are alive, so it runs.
    let source = r#"fn main() -> int {
    let seq0 = 0
    let t = "built outside, {seq0} uses"
    var keep = ""
    region pass {
        var ys = List[str]()
        (mut ys).push(t)
        keep = ys[0]
    }
    print("{keep}")
    0
}
"#;
    runs(source, "built outside, 0 uses\n");
}

#[test]
fn a_frozen_element_reads_clean() {
    // `[mem.region.edge.imm]`: frozen data is readable forever; only a
    // freed home faults.
    let source = r#"fn main() -> int {
    let seq0 = 0
    var xs = List[str]()
    let fr = freeze region {
        "built frozen, {seq0} uses"
    }
    (mut xs).push(fr)
    print("{xs[0]}")
    0
}
"#;
    runs(source, "built frozen, 0 uses\n");
}

#[test]
fn a_payload_built_before_the_region_reads_clean() {
    let source = r#"fn main() -> int {
    let seq0 = 0
    let ch = channel[str](1)
    let t = "built outside, {seq0} uses"
    region pass {
        ch.send(t) else {}
    }
    print("{ch.recv() else "?"}")
    0
}
"#;
    runs(source, "built outside, 0 uses\n");
}

#[test]
fn a_struct_field_still_faults_at_its_read() {
    faults_at(
        &FIELD_THEN.replace("READ", r#"print("{l.last}")"#),
        "print(",
    );
}

#[test]
fn a_map_value_still_faults_at_its_read() {
    faults_at(
        &MAP_THEN.replace("READ", r#"print("{m["k"] else "?"}")"#),
        "print(",
    );
}

#[test]
fn a_bound_payload_faults_at_its_read_not_at_its_receive() {
    let source = CHAN_THEN.replace(
        "READ",
        "let got = ch.recv() else \"?\"\n    print(\"{got}\")",
    );
    faults_at(&source, "print(");
}

#[test]
fn a_received_payload_never_read_runs() {
    // `[conc.chan.payload]`: the receive hands the view over; the bytes are
    // not read until something reads them.
    let source = CHAN_THEN.replace(
        "READ",
        "let got = ch.recv() else \"?\"\n    print(\"received\")",
    );
    runs(&source, "received\n");
}

#[test]
fn a_for_loop_that_never_reads_its_payload_runs() {
    let source = CHAN_THEN.replace(
        "READ",
        "ch.close()\n    var n = 0\n    for got in ch {\n        n += 1\n    }\n    print(\"{n}\")",
    );
    runs(&source, "1\n");
}

#[test]
fn a_select_arm_that_never_reads_its_payload_runs() {
    let source = CHAN_THEN.replace(
        "READ",
        "var n = 0\n    select {\n        got from ch => { n = 1 },\n    }\n    print(\"{n}\")",
    );
    runs(&source, "1\n");
}

#[test]
fn a_removed_value_never_read_runs() {
    // `[type.map]`: `remove` answers the erased value; nothing here reads
    // it.
    let source = MAP_THEN.replace(
        "READ",
        "let _ = (mut m).remove(\"k\") else \"?\"\n        print(\"{m.len}\")",
    );
    runs(&source, "0\n");
}
