//! Materializing copies preserve byte stride in this interpreter's shadow ledger.
//! These exact charges are implementation regression expectations, not portable
//! allocation totals. Payload values and copy independence are unchanged (#391).

use std::path::Path;
use std::process::{Command, Stdio};
use wolf_interp::frontend::observe;
use wolf_interp::protocol::Verdict;

#[derive(Clone, Copy)]
enum Boundary {
    OuterStore,
    RegionResult,
}

const BOUNDARIES: [Boundary; 2] = [Boundary::OuterStore, Boundary::RegionResult];

fn charged_copy(boundary: Boundary, element: &str, len: usize, inferred: bool) -> String {
    let constructor = if inferred {
        "List()".to_owned()
    } else {
        format!("List[{element}]()")
    };
    let payload = if element == "byte" {
        "(i % 256) as byte"
    } else {
        "i % 256"
    };
    let build = format!("var xs = {constructor}\nfor i in 0..{len} {{ (mut xs).push({payload}) }}");
    let body = match boundary {
        Boundary::OuterStore => format!(
            "var keep = List[{element}]()\n\
             let before = region_bytes(dest)\n\
             region source {{ {build}\nkeep = copy xs }}"
        ),
        Boundary::RegionResult => format!(
            "let before = region_bytes(dest)\n\
             var keep = copy region source {{ {build}\nxs }}"
        ),
    };
    format!(
        "fn main() {{ region dest {{ {body}\n\
         let after = region_bytes(dest)\n\
         print(\"{{after - before}} {{keep.len}}\") }} }}"
    )
}

fn runs(source: &str, expected: &str) {
    let observation = observe(source.as_bytes(), None);
    assert_eq!(
        observation.verdict,
        Verdict::Exit(0),
        "{observation:?}\n{source}"
    );
    assert_eq!(observation.stdout, expected.as_bytes(), "stdout\n{source}");
    assert!(observation.leaks.is_empty(), "{observation:?}");
}

#[test]
fn outer_store_copy_uses_byte_stride() {
    runs(
        &charged_copy(Boundary::OuterStore, "byte", 1024, false),
        "1056 1024\n",
    );
}

#[test]
fn region_copyout_uses_byte_stride() {
    runs(
        &charged_copy(Boundary::RegionResult, "byte", 1024, false),
        "1056 1024\n",
    );
}

#[test]
fn materialized_integer_copies_keep_their_slot_stride() {
    for boundary in BOUNDARIES {
        runs(&charged_copy(boundary, "int", 1024, false), "16416 1024\n");
    }
}

#[test]
fn materialized_empty_lists_charge_only_the_header() {
    for boundary in BOUNDARIES {
        for element in ["byte", "int"] {
            runs(&charged_copy(boundary, element, 0, false), "32 0\n");
        }
    }
}

#[test]
fn materialized_lists_preserve_rounded_capacity() {
    for boundary in BOUNDARIES {
        for (len, bytes, ints) in [(33, 96, 1056), (1025, 2080, 32800)] {
            for (element, charge) in [("byte", bytes), ("int", ints)] {
                runs(
                    &charged_copy(boundary, element, len, false),
                    &format!("{charge} {len}\n"),
                );
            }
        }
    }
}

#[test]
fn materialized_inferred_byte_lists_use_byte_stride() {
    for boundary in BOUNDARIES {
        runs(&charged_copy(boundary, "byte", 1024, true), "1056 1024\n");
    }
}

#[test]
fn materialized_copies_preserve_byte_type_values_and_independence() {
    runs(
        r#"
fn octet(b: byte) -> int { b as int }
fn main() {
    region dest {
        var keep = List[byte]()
        region source {
            var xs = List[byte]()
            for i in 0..256 { (mut xs).push(i as byte) }
            keep = copy xs
            xs[0] = 99 as byte
            keep[1] = 77 as byte
            assert(octet(keep[0]) == 0)
            assert(octet(xs[1]) == 1)
            assert(octet(xs[0]) == 99)
            assert(octet(keep[1]) == 77)
        }
        var result = copy region source {
            var xs = List[byte]()
            for i in 0..256 { (mut xs).push(i as byte) }
            var independent = copy xs
            xs[0] = 99 as byte
            independent[1] = 77 as byte
            assert(octet(independent[0]) == 0)
            assert(octet(xs[1]) == 1)
            independent
        }
        result[2] = 88 as byte
        assert(octet(keep[2]) == 2)
        print("{octet(keep[0])} {octet(keep[1])} {octet(keep[128])} {octet(keep[255])}")
        print("{octet(result[0])} {octet(result[1])} {octet(result[2])} {octet(result[128])} {octet(result[255])}")
    }
}
"#,
        "0 77 128 255\n0 77 88 128 255\n",
    );
}

#[test]
fn recursively_materialized_byte_lists_keep_their_stride() {
    runs(
        r#"
struct Buffer { bytes: List[byte] }
fn main() {
    region dest {
        let before = region_bytes(dest)
        let keep = copy region source {
            var xs = List[byte]()
            for i in 0..1024 { (mut xs).push((i % 256) as byte) }
            Buffer { bytes: xs }
        }
        let after = region_bytes(dest)
        print("{after - before} {keep.bytes[255] as int}")
    }
}
"#,
        "1104 255\n",
    );
}

#[test]
fn conform_run_reports_the_corrected_byte_copy_charge() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("byte-copy-cli");
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let file = root.join("main.lu");
    std::fs::write(
        &file,
        charged_copy(Boundary::OuterStore, "byte", 1024, false),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lupin"))
        .args(["conform-run", "--json"])
        .arg(file)
        .env("HOME", home)
        .env("SHELL", "/bin/sh")
        .stdin(Stdio::null())
        .output()
        .expect("conform-run executes");
    assert!(output.status.success(), "{output:?}");
    let record: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(record["phase_reached"], "run", "{record}");
    assert_eq!(record["verdict"], "exit(0)", "{record}");
    assert_eq!(record["seeded"], false, "{record}");
    assert_eq!(record["diagnostics"], serde_json::json!([]), "{record}");
    assert!(record.get("x-unsupported").is_none(), "{record}");
    assert_eq!(record["stdout_inline"], "1056 1024\n", "{record}");
    assert_eq!(
        record["stdout_sha256"],
        wolf_interp::sha256::hex(b"1056 1024\n"),
        "{record}"
    );
}
