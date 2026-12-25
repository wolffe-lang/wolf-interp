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
