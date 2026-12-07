//! A terminal failure inside cleanup cannot become a successful control exit.
//! The sources deliberately contain no borrow expressions.

fn row(name: &str) {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("defer_trap_precedence.json")).unwrap();
    let case = cases
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["name"] == name)
        .unwrap();
    let source = case["source"].as_str().unwrap();
    assert_eq!(
        wolf_interp::sha256::hex(source.as_bytes()),
        case["sha256"].as_str().unwrap()
    );
    let (record, observation) = wolf_interp::observe_record_stdin(
        source.as_bytes(),
        &wolf_interp::eval::SchedRequest::Default,
    );
    let record = serde_json::to_value(record).unwrap();
    assert_eq!(record["verdict"], case["verdict"], "{record}");
    if let Some(row) = case.get("x-ub-row") {
        assert_eq!(&record["x-ub-row"], row, "{record}");
    }
    assert_eq!(observation.stdout, case["stdout"].as_str().unwrap());
}

#[test]
fn trap_overrides_break() {
    row("break");
}
#[test]
fn trap_overrides_return() {
    row("return");
}
#[test]
fn trap_overrides_continue() {
    row("continue");
}
#[test]
fn ordinary_cleanup_trap_control() {
    row("normal-control");
}

#[test]
fn unsupported_result_is_not_replaced_by_cleanup_trap() {
    row("unsupported-control");
}

#[test]
fn ub_result_is_not_replaced_by_cleanup_trap() {
    row("ub-control");
}
