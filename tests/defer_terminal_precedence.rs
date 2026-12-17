//! A pending control transfer is not a verdict. Cleanup may still end the run.

use wolf_interp::{eval::SchedRequest, observe_record_stdin};

const BREAK: &str = r#"loop { CLEANUP; break }; print("after")"#;
const CONTINUE: &str = r#"var n=0; while n<1 { CLEANUP; n+=1; continue }; print("after")"#;
const RETURN: &str = "CLEANUP; return 7";
const NORMAL: &str = r#"{ CLEANUP }; print("after")"#;

const EXIT: &str = "os_exit(3)";
const REFUSAL: &str = r#"unsafe { asm { "nop" } }"#;
const UB: &str = "unsafe { let p=c.malloc(8) as *u8; let q=p; assume noalias p,q; c.free(p) }";

fn check(body: &str, cleanup: &str, expected: &str) {
    let import = if cleanup == UB || body.contains(UB) {
        "import c \"stdlib.h\"\n"
    } else {
        ""
    };
    let action = format!(r#"defer {{ print("late") }}; defer {{ print("cleanup"); {cleanup} }}"#);
    let inner = body.replace("CLEANUP", &action);
    let source = if body == RETURN {
        format!("{import}fn f() -> int {{ {inner} }}\nfn main() {{ print(\"{{f()}}\") }}\n")
    } else {
        format!("{import}fn main() {{ {inner} }}\n")
    };
    let (record, observed) = observe_record_stdin(source.as_bytes(), &SchedRequest::Default);
    let record = serde_json::to_value(record).unwrap();
    assert_eq!(record["verdict"], expected, "{source}\n{record}");
    assert_eq!(observed.stdout, "cleanup\n", "{source}\n{record}");
    match expected {
        "ub(mem.ub)" => assert_eq!(record["x-ub-row"], "P5", "{record}"),
        "unsupported" => {
            assert_eq!(record["x-unsupported-at"], "run", "{record}");
            assert!(record["x-unsupported"].as_str().unwrap().contains("`asm`"));
        }
        "exit(3)" => {}
        _ => panic!("unrecognised outcome {expected}"),
    }
}

#[test]
fn exit_overrides_break() {
    check(BREAK, EXIT, "exit(3)");
}

#[test]
fn exit_overrides_continue() {
    check(CONTINUE, EXIT, "exit(3)");
}

#[test]
fn exit_overrides_return() {
    check(RETURN, EXIT, "exit(3)");
}

#[test]
fn exit_on_normal_exit() {
    check(NORMAL, EXIT, "exit(3)");
}

#[test]
fn ub_overrides_break() {
    check(BREAK, UB, "ub(mem.ub)");
}

#[test]
fn ub_overrides_continue() {
    check(CONTINUE, UB, "ub(mem.ub)");
}

#[test]
fn ub_overrides_return() {
    check(RETURN, UB, "ub(mem.ub)");
}

#[test]
fn ub_on_normal_exit() {
    check(NORMAL, UB, "ub(mem.ub)");
}

#[test]
fn refusal_overrides_break() {
    check(BREAK, REFUSAL, "unsupported");
}

#[test]
fn refusal_overrides_continue() {
    check(CONTINUE, REFUSAL, "unsupported");
}

#[test]
fn refusal_overrides_return() {
    check(RETURN, REFUSAL, "unsupported");
}

#[test]
fn refusal_on_normal_exit() {
    check(NORMAL, REFUSAL, "unsupported");
}

#[test]
fn earlier_ub_survives_cleanup_exit() {
    check(&format!("CLEANUP; {UB}"), EXIT, "ub(mem.ub)");
}

#[test]
fn earlier_refusal_survives_cleanup_exit() {
    check(&format!("CLEANUP; {REFUSAL}"), EXIT, "unsupported");
}
