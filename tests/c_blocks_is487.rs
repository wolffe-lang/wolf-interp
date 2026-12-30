//! #487, the second half: a block from C's allocator is C's until it is freed.
//!
//! No region owns it: not the one that was current at the call, whose end does
//! not end it, whose freeze does not freeze it, and which is not charged for
//! it. The answers are the checked machine's of wolf 0.2.49, asked with each
//! of these programs.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// The verdict, the row of a finding, and what was printed before it.
fn answer(name: &str) -> (String, String, String) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/c_blocks")
        .join(name);
    let out = Command::new(env!("CARGO_BIN_EXE_lupin"))
        .args(["conform-run", "main.lu", "--json"])
        .current_dir(dir)
        .env_remove("LUPIN_STD")
        .output()
        .expect("lupin starts");
    let record: Value = serde_json::from_slice(&out.stdout).expect("a conformance record");
    println!("487 witness {name}: {record}");
    let text = |key: &str| record[key].as_str().unwrap_or_default().to_owned();
    (text("verdict"), text("x-ub-row"), text("stdout_inline"))
}

fn prints(name: &str, expected: &str) {
    let expected = ("exit(0)".to_owned(), String::new(), expected.to_owned());
    assert_eq!(answer(name), expected, "{name}");
}

fn finds(name: &str, row: &str, before: &str) {
    let expected = ("ub(mem.ub)".to_owned(), row.to_owned(), before.to_owned());
    assert_eq!(answer(name), expected, "{name}");
}

#[test]
fn a_block_from_calloc_outlives_the_region_it_was_asked_for_in() {
    prints("calloc_kept", "0\n");
}

#[test]
fn a_block_from_malloc_outlives_the_region_it_was_asked_for_in() {
    prints("malloc_kept", "5 6\n");
}

#[test]
fn a_freeze_leaves_cs_blocks_writable() {
    prints("frozen", "4\n");
}

#[test]
fn no_region_lends_a_block_of_cs() {
    finds("door", "P6", "");
}

/// A control: the end of the region is not the end, and `c.free` is.
#[test]
fn a_freed_block_is_still_a_finding() {
    finds("freed", "P1", "0\n");
}

/// A control: C's bytes were never in a region's ledger here.
#[test]
fn no_region_is_charged_for_a_block_of_cs() {
    prints("unbilled", "1\n");
}
