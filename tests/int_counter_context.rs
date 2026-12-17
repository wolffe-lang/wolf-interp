//! An integer binding may be decided by later uses in its function. The
//! literal itself must still fit i32 (`[type.numlit.value]`).

use wolf_interp::{frontend, protocol::Verdict, trap::TrapKind};

fn prints(source: &str, expected: &str) {
    let result = frontend::observe(source.as_bytes(), None);
    assert_eq!(result.verdict, Verdict::Exit(0), "{source}");
    assert_eq!(result.stdout, expected.as_bytes(), "{source}");
}

#[test]
fn a_result_types_the_counter_before_the_loop() {
    prints(
        r#"fn digits(k: int) -> int {
    var n = 0
    var i = 0
    while i < k {
        n = n * 10 + 9
        i += 1
    }
    n
}
fn main() { print("{digits(10)}") }"#,
        "9999999999\n",
    );
}

#[test]
fn an_explicit_return_types_the_counter() {
    prints(
        r#"fn big() -> int { let n = 2147483647; return n + 1 }
fn main() { print("{big()}") }"#,
        "2147483648\n",
    );
}

#[test]
fn an_argument_types_the_counter_before_the_operation() {
    prints(
        r#"fn take_int(n: int) { print("{n}") }
fn main() { let n = 2147483647; take_int(n + 1) }"#,
        "2147483648\n",
    );
}

#[test]
fn a_later_assignment_observes_the_int_type() {
    prints(
        r#"fn main() {
    var n = 0
    let k: int = 10
    n = n + k
    n = 3000000000
    print("{n}")
}"#,
        "3000000000\n",
    );
}

#[test]
fn a_declared_factor_pins_the_product() {
    prints(
        r#"fn main() {
    var n = 100000
    let k: int = 100000
    n = n * k
    print("{n}")
}"#,
        "10000000000\n",
    );
}

#[test]
fn an_iterated_int_pins_the_sum() {
    prints(
        r#"fn main() {
    let xs: List[int] = [3000000000, 3000000000]
    var t = 0
    for x in xs { t += x }
    print("{t}")
}"#,
        "6000000000\n",
    );
}

#[test]
fn an_argument_types_the_source_of_a_derived_binding() {
    prints(
        r#"fn take_int(n: int) { print("{n}") }
fn main() { let n = 100000; let m = n * 100000; take_int(m) }"#,
        "10000000000\n",
    );
}

fn overflows(source: &str) {
    let result = frontend::observe(source.as_bytes(), None);
    assert_eq!(
        result.verdict,
        Verdict::Trap(TrapKind::Overflow),
        "{source}"
    );
}

#[test]
fn no_context_keeps_i32() {
    overflows("fn main() { var n = 2147483647; n += 1 }");
}

#[test]
fn a_cast_does_not_type_its_operand() {
    overflows("fn main() { let n = 2147483647; let x = (n + 1) as int }");
}

#[test]
fn a_later_int_does_not_admit_an_unfit_initial_literal() {
    overflows("fn take_int(n: int) {}\nfn main() { let n = 3000000000; take_int(n) }");
}

#[test]
fn an_explicit_i32_counter_keeps_its_type() {
    overflows("fn main() { var n: i32 = 2147483647; n += 1 }");
}
