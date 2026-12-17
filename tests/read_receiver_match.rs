//! A match can move a payload in a read frame, not out of its caller
//! (`[mem.tier0.mode.read]`). Exercise both a local and a projected receiver.

use wolf_interp::{frontend, protocol::Verdict, trap::TrapKind};

fn run(body: &str) -> frontend::Observation {
    let source = r#"
enum E { A(List[int]), B }
struct H { e: E }
struct Outer { inner: H }
impl H {
    fn size(self) -> int {
        match self.e { A(xs) => xs.len, B => 0 }
    }
    fn clear(mut self) { self.e = E.B }
    fn finish(take self) -> int { 1 }
}
fn size_of(h: H) -> int {
    match h.e { A(xs) => xs.len, B => 0 }
}
fn main() -> int {
    BODY
    0
}
"#
    .replace("BODY", body);
    frontend::observe(source.as_bytes(), None)
}

fn check(body: &str, expected: &[u8]) {
    let result = run(body);
    assert_eq!(result.verdict, Verdict::Exit(0), "{:?}", result.reason);
    assert_eq!(result.stdout, expected);
}

#[test]
fn repeated_method_calls_retain_the_payload() {
    check(
        r#"let h = H { e: E.A([1, 2]) }
    let r = h.size()
    let s = h.size()
    print("{r} {s}")"#,
        b"2 2\n",
    );
}

#[test]
fn a_projected_receiver_is_still_readable_by_another_function() {
    check(
        r#"let box1 = Outer { inner: H { e: E.A([1, 2, 3]) } }
    let r = box1.inner.size()
    let s = size_of(box1.inner)
    print("{r} {s}")"#,
        b"3 3\n",
    );
}

#[test]
fn ordinary_parameter_keeps_the_callers_payload() {
    check(
        r#"let h = H { e: E.A([1, 2]) }
    let r = size_of(h)
    let s = size_of(h)
    print("{r} {s}")"#,
        b"2 2\n",
    );
}

#[test]
fn mutable_receiver_still_writes_back() {
    check(
        r#"var h = H { e: E.A([1, 2]) }
    (mut h).clear()
    print("{h.size()}")"#,
        b"0\n",
    );
}

#[test]
fn take_still_consumes_the_receiver() {
    let result = run(r#"let h = H { e: E.A([1, 2]) }
    let n = (take h).finish()
    print("{n} {h.size()}")"#);
    assert_eq!(result.verdict, Verdict::Trap(TrapKind::UseAfterMove));
    assert!(result.stdout.is_empty());
}
