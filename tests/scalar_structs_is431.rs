//! #431: a struct whose fields are all scalars is charged to no region,
//! however it comes to be: a literal, a copy or a value copied out.
//! `[mem.region.scalar]` says such a value names no region.
//!
//! The programs are `tests/scalar_structs/`, and the compiler's two machines
//! print the same for each, with two exceptions. What a wrapper around storage
//! is charged (`owned_field`) is this machine's own model, and only the native
//! build charges a pool.

use std::path::Path;
use std::process::{Command, Output};

fn lupin(name: &str) -> Output {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/scalar_structs")
        .join(name);
    Command::new(env!("CARGO_BIN_EXE_lupin"))
        .args(["run", "main.lu"])
        .current_dir(dir)
        .env_remove("LUPIN_STD")
        .output()
        .expect("lupin starts")
}

fn prints(name: &str, expected: &str) {
    let out = lupin(name);
    let said = String::from_utf8_lossy(&out.stdout);
    let complaint = String::from_utf8_lossy(&out.stderr);
    println!(
        "431 witness {name}: exit={:?} {said:?} {complaint:?}",
        out.status.code()
    );
    assert_eq!(said, expected, "{name}: {complaint}");
    assert_eq!(out.status.code(), Some(0), "{name}: {complaint}");
}

#[test]
fn a_struct_that_is_returned_charges_its_caller_nothing() {
    let line = |turns| format!("{turns} calls: returning a struct 0, reading one 0\n");
    prints("held", &[0, 1, 3, 1000].map(line).concat());
}

#[test]
fn a_literal_charges_nothing() {
    prints("literal", "1920 cells, no list: 0\n");
}

#[test]
fn a_cap_is_not_spent_on_literals() {
    prints("cap", "moved to 1000\n");
}

/// The list's storage is its own region's; the turn that fills it pays nothing.
#[test]
fn the_region_of_a_list_pays_for_what_is_pushed() {
    prints(
        "outer_list",
        "owner charged true; turn 0; same bill true; last 86\n",
    );
}

#[test]
fn a_copy_into_a_list_charges_nothing() {
    prints("copy_into_list", "copied 11; outer 0; turn 0\n");
}

#[test]
fn a_value_copied_out_charges_nothing() {
    prints("copy_out", "copied 11; charged 0\n");
}

/// The control: a struct that holds a list is charged as before.
#[test]
fn a_struct_that_reaches_storage_is_still_charged() {
    prints("owned_field", "owned wrapper 48; last 9\n");
}

/// What a struct no longer pays, the pool that holds it does, once for each
/// slot. The compiler's native build answers the same; its checked machine
/// charges no pool.
#[test]
fn a_pool_pays_for_its_slots_once() {
    prints(
        "pool_slots",
        "nodes paid true; ints paid true; used again 0\n",
    );
}

/// The same for a map, on both of the compiler's machines.
#[test]
fn a_map_pays_for_its_entries_once() {
    prints(
        "map_slots",
        "nodes paid true; ints paid true; same key 0; key back 0\n",
    );
}

#[test]
fn a_cap_holds_for_a_pool_and_a_map() {
    for name in ["pool_cap", "map_cap"] {
        let out = lupin(name);
        let said = String::from_utf8_lossy(&out.stdout);
        let complaint = String::from_utf8_lossy(&out.stderr);
        println!("431 witness {name}: {said:?} {complaint:?}");
        assert_eq!(said, "", "{name}");
        assert!(
            complaint.contains("trap(alloc-contract)"),
            "{name}: {complaint}"
        );
    }
}
