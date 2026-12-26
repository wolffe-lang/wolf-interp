//! What reading a list costs a function that was handed it.
//!
//! Handing a list over shares it. These rows count elements, not time: a read
//! duplicates none of them (wolf-interp#464), and a whole read searches none
//! of them for a moved-out part unless that very list lost one
//! (wolf-interp#465). The last rows hold what a search must still find.

use super::slot::cost::{COPIED, SEARCHED};
use super::*;

const TYPES: &str = r#"
struct C { buf: List[int], at: int }
struct P { x: int, y: int }
struct B { ys: List[int], k: int }
struct H { bs: List[B], k: int }
impl B {
    fn gut(mut self) -> int {
        let t = self.ys
        t.len
    }
}
fn same(i: int) -> int { i }
fn gut(mut b: B) -> int {
    let t = b.ys
    t.len
}
fn deep(mut bs: List[B]) -> int { gut(mut bs[0]) }
fn swap(mut b: B) -> int {
    let t = b.ys
    b.ys = [7]
    t.len
}
fn whole(bs: List[B]) -> int { bs.len }
fn mk() -> B { B { ys: [1, 2], k: 3 } }
"#;

/// A function's parameter, how it is called, and a body that reads an element.
const READS: [(&str, &str, &str); 19] = [
    ("xs: List[int]", "xs", "xs[i]"),
    ("xs: List[int]", "xs", "xs[i] as int"),
    ("xs: List[int]", "xs", "let b = xs[i]\n    b"),
    ("xs: List[int]", "xs", "var b = 0\n    b = xs[i]\n    b"),
    ("xs: List[int]", "xs", "same(xs[i])"),
    ("xs: List[int]", "xs", "if xs[i] == 1 { 1 } else { 0 }"),
    ("xs: List[int]", "xs", "xs[i] + xs[i + 1]"),
    (
        "xs: List[int]",
        "xs",
        "match xs[i] {\n        1 => 1,\n        _ => 0,\n    }",
    ),
    ("xs: List[int]", "xs", "\"{xs[i]}\".len"),
    ("xs: List[int]", "xs", "xs.get(i) else 0"),
    ("xs: List[int]", "xs", "let t = (xs[i], 1)\n    t.0"),
    (
        "xs: List[int]",
        "xs",
        "var n = 0\n    for x in xs[i..i + 2] { n += x }\n    n",
    ),
    ("mut xs: List[int]", "mut xs", "xs[i] as int"),
    ("c: C", "c", "c.buf[i] as int"),
    ("mut c: C", "mut c", "c.buf[i] as int"),
    ("ps: List[P]", "ps", "ps[i].x"),
    ("ps: List[P]", "ps", "ps[i].x as int"),
    ("ps: List[P]", "ps", "let b = ps[i].x\n    b"),
    ("g: List[List[int]]", "g", "g[0][i] as int"),
];

/// Calls that take a list whole, or something that holds one.
const WHOLE: [(&str, &str, &str); 4] = [
    ("xs: List[int]", "xs", "xs.len"),
    ("mut xs: List[int]", "mut xs", "(mut xs).push(i)\n    1"),
    ("mut c: C", "mut c", "c.at += 1\n    1"),
    ("ps: List[P]", "ps", "ps.len"),
];

/// Runs `source` on a stack of the machine's own size and answers what it
/// did, the elements it duplicated and the elements it searched.
fn run(source: &str) -> (Run, usize, usize) {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(Machine::RUN_STACK)
            .spawn_scoped(scope, || {
                let program = crate::sema::load_source("t.lu", source).expect("the row parses");
                COPIED.set(0);
                SEARCHED.set(0);
                let run = Machine::new(&program).run_on_this_stack();
                (run, COPIED.get(), SEARCHED.get())
            })
            .expect("a thread")
            .join()
            .expect("the run")
    })
}

/// Ten calls of a function with this body, on lists of 64 elements.
fn ten_calls((param, arg, body): (&str, &str, &str), first: &str) -> String {
    format!(
        "{TYPES}fn f({param}, i: int) -> int {{\n    {body}\n}}\nfn main() -> int {{\n    \
         var xs = List[int]()\n    var ps = List[P]()\n    for _ in 0..64 {{\n        \
         (mut xs).push(1)\n        (mut ps).push(P {{ x: 1, y: 2 }})\n    }}\n    \
         var c = C {{ buf: copy xs, at: 0 }}\n    var g = [copy xs]\n    {first}\n    \
         var t = 0\n    for i in 0..10 {{ t += f({arg}, i) }}\n    print(\"{{t > 0}}\")\n    \
         0\n}}\n"
    )
}

/// The bodies whose run costs anything by `measure`, with the cost.
fn costly<'a>(
    rows: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
    first: &str,
    measure: impl Fn(usize, usize) -> usize,
) -> Vec<(&'a str, &'a str, usize)> {
    rows.filter_map(|row| {
        let (run, copied, searched) = run(&ten_calls(row, first));
        assert_eq!(run.outcome, Outcome::Exit(0), "{row:?}");
        assert_eq!(run.stdout, b"true\n", "{row:?}");
        let cost = measure(copied, searched);
        (cost > 0).then_some((row.0, row.2, cost))
    })
    .collect()
}

#[test]
fn reading_an_element_of_a_shared_list_duplicates_nothing() {
    let found = costly(READS.into_iter(), "", |copied, _| copied);
    assert!(found.is_empty(), "{} bodies: {found:#?}", found.len());
}

#[test]
fn a_part_moved_elsewhere_makes_no_read_search_a_list() {
    let moved = "var b = mk()\n    let gone = b.ys\n    assert(gone.len == 2)";
    let rows = || READS.into_iter().chain(WHOLE);
    let found = costly(rows(), moved, |_, searched| searched);
    assert!(found.is_empty(), "{} bodies: {found:#?}", found.len());
    // Without the move there is nothing to search for.
    assert!(costly(rows(), "", |_, searched| searched).is_empty());
}

#[test]
fn a_moved_part_is_found_wherever_it_lies() {
    // Each moves a part out below a list, by its own road, and then reads
    // something above it whole.
    for (part, body) in [
        ("bs[0].ys", "let t = bs[0].ys\n    let q = bs"),
        ("bs[0].ys", "assert(gut(mut bs[0]) == 2)\n    let q = bs"),
        (
            "bs[0].ys",
            "assert(gut(mut bs[0]) == 2)\n    assert(whole(bs) == 2)",
        ),
        (
            "bs[0].ys",
            "assert((mut bs[0]).gut() == 2)\n    assert(whole(bs) == 2)",
        ),
        (
            "bs[0].ys",
            "assert(deep(mut bs) == 2)\n    assert(whole(bs) == 2)",
        ),
        (
            "bs[0].ys",
            "assert(gut(mut bs[0]) == 2)\n    let q = bs[1..2]",
        ),
        (
            "bs[0].ys",
            "assert(gut(mut bs[0]) == 2)\n    (mut bs).push(mk())",
        ),
        (
            "bs[0].ys",
            "let cs = copy bs\n    assert(gut(mut bs[0]) == 2)\n    \
             assert(whole(cs) == 2)\n    assert(whole(bs) == 2)",
        ),
        ("h.bs[1].ys", "assert(gut(mut h.bs[1]) == 2)\n    let q = h"),
        ("g[1][0].ys", "let t = g[1][0].ys\n    let q = g"),
        ("g[1][0].ys", "assert(gut(mut g[1][0]) == 2)\n    let q = g"),
        ("g[1]", "let t = g[1]\n    let q = g"),
        (
            "m[\"a\"][0].ys",
            "assert(gut(mut m[\"a\"][0]) == 2)\n    let q = m",
        ),
    ] {
        let source = lost(body);
        match run(&source).0.outcome {
            Outcome::Trap(trap) => {
                assert_eq!(trap.kind, TrapKind::UseAfterMove, "{body}");
                let want = format!("and `{part}` was moved out of it");
                assert!(trap.message.contains(&want), "{body}: {}", trap.message);
            }
            other => panic!("{body}: {other:?}"),
        }
    }
}

#[test]
fn a_part_put_back_is_no_longer_missing() {
    for body in [
        "assert(gut(mut bs[0]) == 2)\n    bs[0].ys = [9]\n    assert(whole(bs) == 2)",
        "assert(gut(mut bs[0]) == 2)\n    bs[0] = mk()\n    assert(whole(bs) == 2)",
        "assert(swap(mut bs[0]) == 2)\n    assert(whole(bs) == 2)",
        "assert(gut(mut bs[0]) == 2)\n    assert(whole(h.bs) == 2)",
    ] {
        assert_eq!(run(&lost(body)).0.outcome, Outcome::Exit(0), "{body}");
    }
}

/// A program with something to lose a part of at every depth.
fn lost(body: &str) -> String {
    format!(
        "{TYPES}fn main() -> int {{\n    var bs = [mk(), mk()]\n    \
         var h = H {{ bs: [mk(), mk()], k: 1 }}\n    var g = [[mk()], [mk()]]\n    \
         var m = Map[str, List[B]]()\n    m[\"a\"] = [mk()]\n    {body}\n    0\n}}\n"
    )
}
