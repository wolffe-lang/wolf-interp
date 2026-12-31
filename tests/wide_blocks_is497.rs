//! #497: a C block that fills 65,536 addresses or more has as many as it needs
//! to itself. Every address in it, and the one past its end, is the block's,
//! and the one after that is nobody's.

use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn record(name: &str) -> Value {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/wide_blocks")
        .join(name);
    let out = Command::new(env!("CARGO_BIN_EXE_lupin"))
        .args(["conform-run", "main.lu", "--json"])
        .current_dir(dir)
        .env_remove("LUPIN_STD")
        .output()
        .expect("lupin starts");
    let record: Value = serde_json::from_slice(&out.stdout).expect("a conformance record");
    println!(
        "497 witness {name}: {} {} {}",
        record["verdict"], record["x-ub-row"], record["stdout_inline"]
    );
    record
}

fn prints(name: &str, expected: &str) {
    let record = record(name);
    assert_eq!(record["verdict"], "exit(0)", "{record}");
    assert_eq!(record["stdout_inline"], expected, "{record}");
}

#[test]
fn every_address_inside_a_wide_block_is_the_blocks() {
    prints("inside", "0: 7\n65535: 7\n65536: 7\n131072: 7\n199999: 7\n");
}

#[test]
fn a_write_to_one_wide_block_leaves_the_next_alone() {
    prints(
        "apart",
        "0: 0\n65536: 0\n131072: 0\n199999: 0\n0: 1\n65536: 1\n131072: 1\n199999: 1\n",
    );
}

#[test]
fn the_end_of_a_block_is_not_the_start_of_the_next() {
    prints("end", "true false\n");
}

/// The control: what lies between two blocks belongs to neither.
#[test]
fn an_address_between_two_blocks_is_nobodys() {
    let record = record("gap");
    assert_eq!(record["verdict"], "ub(mem.ub)", "{record}");
    assert_eq!(record["x-ub-row"], "L2", "{record}");
}

/// The address after a block's end is nobody's either, however full the block
/// leaves its last 65,536 addresses.
#[test]
fn an_address_past_the_end_is_not_the_next_blocks() {
    for name in ["past_65535", "past_131071"] {
        let record = record(name);
        assert_eq!(record["verdict"], "ub(mem.ub)", "{record}");
        assert_eq!(record["x-ub-row"], "L2", "{record}");
        assert_eq!(record["stdout_inline"], "0\n", "{record}");
    }
}
