//! What a call costs in copies of the function it calls: nothing
//! (wolf-interp#466).
//!
//! Each row runs a program that makes a call once and one that makes it
//! eleven times, and compares how many function bodies were copied.

use super::*;
use crate::ast::copies;

/// What the call is, the items and the statements it needs, and the call.
const CALLS: [(&str, &str, &str, &str); 9] = [
    ("a named function", "fn f(a: int) -> int { a }", "", "f(1)"),
    (
        "one held in a variable",
        "fn f(a: int) -> int { a }",
        "let g = f",
        "g(1)",
    ),
    ("a nested function", "", "fn g(a: int) -> int { a }", "g(1)"),
    (
        "a nested function with a mode",
        "",
        "fn g(mut a: int) -> int {\n        a += 1\n        1\n    }\n    var n: int = 1",
        "g(mut n)",
    ),
    ("a closure", "", "let g = fn(a: int) { a }", "g(1)"),
    (
        "a method",
        "struct S { k: int }\nimpl S {\n    fn m(self, a: int) -> int { a }\n}",
        "let s = S { k: 1 }",
        "s.m(1)",
    ),
    (
        "a method that writes its receiver",
        "struct S { k: int }\nimpl S {\n    fn m(mut self, a: int) -> int {\n        \
         self.k += a\n        1\n    }\n}",
        "var s = S { k: 1 }",
        "(mut s).m(1)",
    ),
    (
        "a trait's default body",
        "struct S { k: int }\ntrait T {\n    fn m(self, a: int) -> int { a }\n}\nimpl T for S {}",
        "let s = S { k: 1 }",
        "s.m(1)",
    ),
    (
        "a method through its trait's name",
        "struct S { k: int }\ntrait T {\n    fn m(self, a: int) -> int\n}\nimpl T for S {\n    \
         fn m(self, a: int) -> int { a }\n}",
        "let s = S { k: 1 }",
        "T.m(s, 1)",
    ),
];

/// The program that makes `call` `times` times.
fn calling((_, items, before, call): (&str, &str, &str, &str), times: usize) -> String {
    format!(
        "{items}\nfn main() -> int {{\n    {before}\n    var sum: int = 0\n    \
         for _ in 0..{times} {{ sum += {call} }}\n    assert(sum == {times})\n    0\n}}\n"
    )
}

/// Runs a program, and answers how many function bodies that copied.
fn copied(program: &Program) -> usize {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(Machine::RUN_STACK)
            .spawn_scoped(scope, || {
                copies::take();
                let run = Machine::new(program).run_on_this_stack();
                assert_eq!(run.outcome, Outcome::Exit(0));
                copies::take()
            })
            .expect("a thread")
            .join()
            .expect("the run")
    })
}

/// The bodies one more call copies, from a program run with one and with
/// eleven.
fn for_each_call(load: impl Fn(usize) -> Program) -> usize {
    let counts = [1, 11].map(|times| copied(&load(times)));
    (counts[1] - counts[0]) / 10
}

#[test]
fn a_call_copies_no_function() {
    let found: Vec<(&str, usize)> = CALLS
        .into_iter()
        .map(|call| {
            let load = |times| {
                crate::sema::load_source("t.lu", &calling(call, times)).expect("the row parses")
            };
            (call.0, for_each_call(load))
        })
        .filter(|(_, copies)| *copies > 0)
        .collect();
    assert!(found.is_empty(), "copies for each call: {found:?}");
}

#[test]
fn a_call_into_another_module_copies_no_function() {
    let dir = std::env::temp_dir().join(format!("lupin-shared-definitions-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("geo")).expect("a directory");
    std::fs::write(dir.join("geo/geo.lu"), "pub fn f(a: int) -> int { a }\n").expect("the module");
    let each = for_each_call(|times| {
        let source = calling(("", "use geo", "", "geo.f(1)"), times);
        std::fs::write(dir.join("main.lu"), source).expect("the program");
        crate::sema::load(&dir.join("main.lu")).expect("the row loads")
    });
    std::fs::remove_dir_all(&dir).expect("the directory goes");
    assert_eq!(each, 0, "copies for each call");
}

#[test]
fn a_selected_function_call_copies_no_body() {
    let dir =
        std::env::temp_dir().join(format!("lupin-selected-definitions-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("geo")).expect("a directory");
    std::fs::write(
        dir.join("geo/geo.lu"),
        "fn private(a: int) -> int { a + 1 }\npub fn f(a: int) -> int { private(a) }\n",
    )
    .expect("the module");
    let counts = [1, 11].map(|times| {
        let source = calling(
            ("", "use geo.f as selected", "let g = selected", "g(0)"),
            times,
        );
        std::fs::write(dir.join("main.lu"), source).expect("the program");
        copied(&crate::sema::load(&dir.join("main.lu")).expect("the row loads"))
    });
    std::fs::remove_dir_all(&dir).expect("the directory goes");
    assert_eq!(counts[0], counts[1], "copy counts at one and eleven calls");
}

/// A closure is marked with what the call it is written in has claimed, and
/// the mark must reach the closure the call receives.
#[test]
fn a_closure_lent_beside_a_claim_still_meets_it() {
    let source = "fn add(mut a: int, f: fn() -> int) -> int {\n    a += 1\n    f()\n}\n\
         fn main() -> int {\n    var x: int = 1\n    let g = fn() { x }\n    assert(g() == 1)\n    \
         add(mut x, fn() { x })\n}\n";
    let program = crate::sema::load_source("t.lu", source).expect("the row parses");
    let run = Machine::new(&program).run();
    assert!(
        matches!(&run.outcome, Outcome::Trap(trap) if trap.kind == TrapKind::Exclusivity),
        "{:?}",
        run.outcome
    );
}
