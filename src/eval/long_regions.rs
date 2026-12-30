//! What a region costs a program that has made many (wolf-interp#459).
//!
//! These rows count the regions and the allocations the machine looks at, not
//! time: a region made late looks at no more of them than an early one did.

use super::numbered::WALKED;
use super::*;

/// What a turn does inside its region. A C allocation is not among them: its
/// borrow history is kept for the whole run.
const TURNS: [(&str, &str); 3] = [
    ("nothing of its own", "sum += 1"),
    ("a list", "let xs = [1, 2]\n            sum += xs.len - 1"),
    // The callee's own list has a record of its borrows until it returns.
    ("a call that writes a list", "sum += filled()"),
];

/// Runs `turns` regions, one after another, and answers how many table
/// entries that looked at.
fn walked(body: &str, turns: usize) -> usize {
    let source = format!(
        "fn filled() -> int {{\n    var xs = List[int]()\n    (mut xs).push(1)\n    xs.len\n}}\n\
         fn main() -> !int {{\n    var sum = 0\n    \
         for _ in 0..{turns} {{\n        region ev {{\n            {body}\n        }}\n    }}\n    \
         assert(sum == {turns})\n    0\n}}\n"
    );
    std::thread::Builder::new()
        .stack_size(Machine::RUN_STACK)
        .spawn(move || {
            let program = crate::sema::load_source("t.lu", &source).expect("the row parses");
            let machine = Machine::new(&program);
            WALKED.set(0);
            let run = machine.run_on_this_stack();
            assert_eq!(run.outcome, Outcome::Exit(0), "{source}");
            WALKED.get()
        })
        .expect("a thread")
        .join()
        .expect("the run")
}

#[test]
fn a_late_region_looks_at_no_more_than_an_early_one() {
    for (name, body) in TURNS {
        let [one, two, three] = [500, 1_000, 1_500].map(|turns| walked(body, turns));
        assert!(one >= 500, "{name}: {one} entries for 500 regions");
        assert_eq!(three - two, two - one, "{name}: {one}, {two}, {three}");
    }
}
