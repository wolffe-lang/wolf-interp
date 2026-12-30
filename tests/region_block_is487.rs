//! #487, the first half: `r as *T` is a pointer into region `r` itself.
//!
//! Each region has one zeroed block, made at the first cast. The region's end
//! ends it and a freeze freezes it. The answers are the checked machine's of
//! wolf 0.2.49, asked with each of these programs.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// The verdict, the row of a finding, and what was printed before it.
fn answer(name: &str) -> (String, String, String) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/region_block")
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
fn two_casts_give_one_zeroed_block() {
    prints("shared", "0 true\n77 77 1\n");
}

/// The specification names no size. This one is the checked machine's.
#[test]
fn the_block_ends_where_the_compilers_does() {
    finds("edge", "P3", "0: 5\n4095: 5\n");
}

#[test]
fn the_block_ends_with_its_region() {
    finds("ended", "P4", "");
    finds("nested", "P4", "5\n");
}

#[test]
fn the_block_freezes_with_its_region() {
    finds("frozen", "P2", "5\n");
    finds("cast_frozen", "P2", "0\n");
}

#[test]
fn a_door_opens_on_its_own_region_alone() {
    prints("door", "5\n");
    finds("other_region", "P6", "");
}

#[test]
fn an_address_in_the_block_finds_it() {
    prints("by_number", "6 true\n");
}

#[test]
fn the_block_is_not_cs_to_free() {
    finds("freed", "L2", "");
}

#[test]
fn the_cast_is_unsafe() {
    assert_eq!(answer("unsafe_only").0, "fail(E1301)");
}

/// The pinned corpus's own program for row P4.
#[test]
fn the_corpus_program_for_a_freed_region_reaches_its_row() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(wolf_interp::upstream_root())
        .join("corpus/memory/region_copyout_raw_ub.lu");
    let source = std::fs::read(path).expect("the pinned corpus is readable");
    let seen = wolf_interp::frontend::observe(&source, None);
    let row = seen.ub.map(|finding| finding.row);
    assert_eq!(
        row,
        Some(wolf_interp::eval::prov::UbRow::P4),
        "{:?}",
        seen.reason
    );
}
