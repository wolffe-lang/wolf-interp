//! A program that keeps nothing stays the size it was, and as fast.
//!
//! The deterministic rows are beside the code (`eval::prov`, `eval::region`).
//! These run whole programs, long enough to see, so they are for a release
//! build and asked for by name:
//! `cargo test --release --test long_run -- --ignored --test-threads=1`.
#![cfg(unix)]

use std::process::Command;
use std::time::{Duration, Instant};

/// Runs `source` and answers its peak size in KiB and its time.
fn run(name: &str, source: &str) -> (u64, Duration) {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).expect("the row's directory");
    std::fs::write(dir.join("main.lu"), source).expect("the program");
    let began = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_lupin"))
        .args(["script-host", "--start-steps=0", "--start-ms=0", "main.lu"])
        .current_dir(&dir)
        .output()
        .expect("lupin runs");
    let took = began.elapsed();
    let said = String::from_utf8(out.stderr).expect("text");
    let end: serde_json::Value =
        serde_json::from_str(said.lines().last().expect("a record")).expect("JSON");
    assert_eq!(end["reason"], "exit", "{said}");
    (end["peak_kib"].as_u64().expect("a peak"), took)
}

/// `turns` calls of a function that returns eight windows, each dropped.
fn layouts(turns: u32) -> String {
    format!(
        r#"
struct Win {{ id: int, w: int, h: int }}
fn layout(n: int, w: int, h: int) -> List[Win] {{
    var out = List[Win]()
    for i in 0..n {{ (mut out).push(Win {{ id: i, w: w / n, h: h }}) }}
    out
}}
fn main() -> !int {{
    var sum = 0
    var t = 0
    while t < {turns} {{
        for x in layout(8, 2560, 1440) {{ sum = sum + x.w }}
        t = t + 1
    }}
    print("{{sum}}")
    0
}}
"#
    )
}

fn regions(turns: u32) -> String {
    format!(
        "fn main() -> !int {{\n    var sum = 0\n    var t = 0\n    while t < {turns} {{\n        \
         region ev {{ sum = sum + 1 }}\n        t = t + 1\n    }}\n    print(\"{{sum}}\")\n    \
         0\n}}\n"
    )
}

/// wolf-interp#458: a hundred thousand layouts weigh what a thousand do.
#[test]
#[ignore = "a release build's row"]
fn dropped_values_leave_nothing_behind() {
    let (short, _) = run("layouts-short", &layouts(1_000));
    let (long, _) = run("layouts-long", &layouts(100_000));
    assert!(long <= short + 1024, "{short} KiB, then {long} KiB");
}

/// wolf-interp#459: four times the regions take about four times as long.
#[test]
#[ignore = "a release build's row"]
fn regions_cost_the_same_late_as_early() {
    let (small, first) = run("regions-short", &regions(10_000));
    let (large, second) = run("regions-long", &regions(40_000));
    assert!(second < first * 6, "{first:?}, then {second:?}");
    // What stays of a dead region is its number and its name.
    assert!(large <= small + 1024, "{small} KiB, then {large} KiB");
}

/// Twenty thousand reads by a function handed a list of `len` windows.
/// `first` runs before them.
fn reads(len: u32, first: &str) -> String {
    format!(
        r#"
struct Win {{ x: int, w: int }}
struct Pair {{ ys: List[int], k: int }}
fn left(ws: List[Win], i: int) -> int {{ ws[i].x }}
fn main() -> !int {{
    var ws = List[Win]()
    for i in 0..{len} {{ (mut ws).push(Win {{ x: 1, w: i }}) }}
    {first}
    var sum = 0
    for i in 0..20000 {{ sum += left(ws, i % 8) }}
    print("{{sum}}")
    0
}}
"#
    )
}

/// wolf-interp#464, #465: what a function reads costs the same out of a list
/// of eight thousand as out of one of five hundred, and still does once the
/// program has moved a field out of something else.
#[test]
#[ignore = "a release build's row"]
fn a_read_costs_the_same_out_of_a_long_list() {
    let moved = "let p = Pair { ys: [1], k: 2 }\n    let ys = p.ys";
    for (name, first) in [("plain", ""), ("moved", moved)] {
        let (_, short) = run(&format!("reads-{name}-short"), &reads(500, first));
        let (_, long) = run(&format!("reads-{name}-long"), &reads(8_000, first));
        assert!(long < short * 3, "{name}: {short:?}, then {long:?}");
    }
}

/// Twenty thousand calls of a function and of a method that each hold
/// `lines` lines no call reaches.
fn calls(lines: u32) -> String {
    let never: String = (1..=lines)
        .map(|k| format!("        x = x + a * {k} - (a + {k})\n"))
        .collect();
    let body = format!(
        "    if a < 0 {{\n        var x: int = 0\n{never}        return x\n    }}\n    1\n"
    );
    format!(
        "struct S {{ k: int }}\nimpl S {{\nfn m(self, a: int) -> int {{\n{body}}}\n}}\n\
         fn f(a: int) -> int {{\n{body}}}\nfn main() -> !int {{\n    let s = S {{ k: 1 }}\n    \
         var sum: int = 0\n    for _ in 0..20000 {{ sum += f(1) + s.m(1) }}\n    \
         print(\"{{sum}}\")\n    0\n}}\n"
    )
}

/// wolf-interp#466: a call costs by what it runs, not by how long the
/// function is that it calls.
#[test]
#[ignore = "a release build's row"]
fn a_call_costs_the_same_whatever_its_function_holds() {
    let (_, short) = run("calls-short", &calls(0));
    let (_, long) = run("calls-long", &calls(400));
    assert!(long < short * 2, "{short:?}, then {long:?}");
}

/// wolf-interp#462: a borrow keeps its history, and four times the borrows of
/// one allocation still take about four times as long.
#[test]
#[ignore = "a release build's row"]
fn borrows_cost_the_same_late_as_early() {
    let borrows = |turns: u32| {
        format!(
            "import c \"stdlib.h\"\nfn main() -> !int {{\n    var sum = 0\n    region r {{\n        \
             unsafe {{\n            let p = c.malloc(8) as *u8\n            p[0] = 1\n            \
             for _ in 0..{turns} {{\n                let q = borrow r from p\n                \
             sum += q[0] as int\n            }}\n            c.free(p)\n        }}\n    }}\n    \
             print(\"{{sum}}\")\n    0\n}}\n"
        )
    };
    let (_, short) = run("borrows-short", &borrows(20_000));
    let (_, long) = run("borrows-long", &borrows(80_000));
    assert!(long < short * 6, "{short:?}, then {long:?}");
}

/// wolf-interp#480: a use looks at a few of the borrows above it, not at all.
/// Four times the chain takes about four times as long.
#[test]
#[ignore = "a release build's row"]
fn a_chain_costs_by_its_length() {
    let chain = |turns: u32| {
        format!(
            "import c \"stdlib.h\"\nfn main() -> !int {{\n    var sum = 0\n    region r {{\n        \
             unsafe {{\n            let p = c.malloc(8) as *u8\n            p[0] = 1\n            \
             var q = p\n            for _ in 0..{turns} {{\n                q = borrow r from q\n                \
             sum += q[0] as int\n            }}\n            c.free(p)\n        }}\n    }}\n    \
             print(\"{{sum}}\")\n    0\n}}\n"
        )
    };
    let (_, short) = run("chain-short", &chain(3_000));
    let (_, long) = run("chain-long", &chain(12_000));
    assert!(long < short * 6, "{short:?}, then {long:?}");
}

/// wolf-interp#480: a borrow holds nothing for each byte of what it borrows.
#[test]
#[ignore = "a release build's row"]
fn borrowing_a_large_buffer_often_holds_little() {
    let borrows = |turns: u32| {
        format!(
            "import c \"stdlib.h\"\nfn main() -> !int {{\n    region r {{\n        unsafe {{\n            \
             let p = c.malloc(1048576) as *u8\n            p[0] = 1\n            \
             for _ in 0..{turns} {{\n                let q = borrow r from p\n                \
             q[0] = 2\n            }}\n            c.free(p)\n        }}\n    }}\n    0\n}}\n"
        )
    };
    let (once, _) = run("buffer-once", &borrows(1));
    let (often, _) = run("buffer-often", &borrows(100));
    assert!(often <= once + 4096, "{once} KiB, then {often} KiB");
}
