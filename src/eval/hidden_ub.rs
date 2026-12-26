//! A call or a block that ends hides no undefined behaviour
//! (wolf-interp#462).
//!
//! Each program borrows a C allocation again, uses the first pointer, and
//! then uses the borrow in a way that use has ruled out. What stands between
//! has nothing to do with either pointer.

use super::*;

/// The borrow, and what follows the thing in between.
const FAULTS: [(&str, &str, &str); 5] = [
    (
        "read after a foreign write",
        "",
        "p[0] = 2\n            out = q[0] as int",
    ),
    (
        "write after a foreign write",
        "",
        "p[0] = 2\n            q[0] = 3",
    ),
    (
        "write after a foreign read",
        "q[0] = 5",
        "out = p[0] as int\n            q[0] = 3",
    ),
    (
        "read through a borrow of the borrow",
        "",
        "p[0] = 2\n            let s = borrow r from q\n            out = s[0] as int",
    ),
    (
        "read after the borrow was exposed",
        "",
        "p[0] = 2\n            let _a = q.expose()\n            out = q[0] as int",
    ),
];

const BETWEEN: [(&str, &str); 3] = [
    ("a call", "let _n = nop(1)"),
    ("a block", "if true { let _m = 1 }"),
    ("a loop", "for _ in 0..1 { let _m = 1 }"),
];

/// The finding's row, sentence and borrow tree, or how the run ended.
fn found(before: &str, between: &str, after: &str) -> Result<(UbRow, String, Vec<String>), String> {
    let source = format!(
        "import c \"stdlib.h\"\nfn nop(n: int) -> int {{ n }}\nfn main() -> !int {{\n    \
         var out = 0\n    region r {{\n        unsafe {{\n            \
         let p = c.malloc(8) as *u8\n            p[0] = 1\n            \
         let q = borrow r from p\n            {before}\n            {between}\n            \
         {after}\n            c.free(p)\n        }}\n    }}\n    out\n}}\n"
    );
    let program = crate::sema::load_source("t.lu", &source).expect("the row parses");
    match Machine::new(&program).run().outcome {
        Outcome::Ub(finding) => Ok((finding.row, finding.message, finding.tree)),
        other => Err(format!("{other:?}")),
    }
}

#[test]
fn a_finished_call_or_block_hides_nothing() {
    let mut hidden = Vec::new();
    for (fault, before, after) in FAULTS {
        let plain = found(before, "", after);
        assert!(plain.is_ok(), "{fault}: {plain:?}");
        for (what, between) in BETWEEN {
            let found = found(before, between, after);
            if found != plain {
                hidden.push(format!("{fault}, past {what}: {found:?}"));
            }
        }
    }
    assert!(hidden.is_empty(), "{} hidden: {hidden:#?}", hidden.len());
}
