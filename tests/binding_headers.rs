//! Scoped declarations use the ordinary binding, scope and loop machinery.
//! Test-owned copies of staged spec witnesses omit staging prose; they are not corpus promotions.
use std::path::Path;

use wolf_interp::Observed;
use wolf_interp::phase::Phase;
use wolf_interp::protocol::ObservationRecord;

fn observe(name: &str, phase: Option<Phase>) -> (ObservationRecord, Observed) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/binding_headers")
        .join(name)
        .join("main.lu");
    let source = std::fs::read(&file).expect("the named fixture exists");
    wolf_interp::observe_record(&file, &source, phase)
}

fn runs(name: &str, stdout: &str) {
    let (record, seen) = observe(name, None);
    let json = serde_json::to_value(record).unwrap();
    assert_eq!(json["verdict"], "exit(0)", "FAIL {name}: {json}");
    assert_eq!(seen.stdout, stdout, "FAIL {name}: stdout");
    assert!(seen.leaks.is_empty(), "FAIL {name}: leaked regions");
    assert!(seen.forest.is_ok(), "FAIL {name}: region forest");
}

fn refuses(name: &str, code: &str, token: &str, message: &str) {
    let (record, seen) = observe(name, None);
    let json = serde_json::to_value(record).unwrap();
    assert_eq!(
        json["verdict"],
        format!("fail({code})"),
        "FAIL {name}: {json}"
    );
    let diag = seen.diagnostic.expect("a refusal has a diagnostic");
    let source = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/binding_headers")
            .join(name)
            .join("main.lu"),
    )
    .unwrap();
    assert_eq!(
        &source[diag.span.start..diag.span.end],
        token,
        "FAIL {name}: site"
    );
    let site = match name {
        "refuse_two_binders" => Some(source.find(", y").unwrap() + 2),
        "refuse_missing_semicolon" => Some(source.find("= 1\n").unwrap() + 3),
        "refuse_bare_then" => Some(source.find("then x").unwrap() + 5),
        "refuse_after_chain" => Some(source.rfind("scoped").unwrap()),
        "header_after_while" => Some(source.rfind("{n}").unwrap() + 1),
        "header_duplicate_pattern" => Some(source.find("(n, n)").unwrap() + 4),
        _ => None,
    };
    if let Some(site) = site {
        assert_eq!(diag.span.start, site, "FAIL {name}: exact source site");
    }
    assert!(
        diag.message.contains(message),
        "FAIL {name}: {}",
        diag.message
    );
    assert_eq!(
        json["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["severity"] == "error")
            .count(),
        1,
        "FAIL {name}: one primary diagnostic"
    );
}

#[test]
fn if_let_chain() {
    runs("if_let_chain", "3\n10\n22\n");
}

#[test]
fn if_var() {
    runs("if_var", "8\n3\n");
}

#[test]
fn if_shadow_destructure() {
    runs("if_shadow_destructure", "10:7\n7\n");
}

#[test]
fn if_errors() {
    runs("if_errors", "6\n90\n6\n70\n");
}

#[test]
fn while_rebind() {
    runs("while_rebind", "4:4\n3:3\n");
}

#[test]
fn while_header_jumps() {
    runs("while_header_jumps", "3:2\n77\n");
}

#[test]
fn refuse_two_binders() {
    refuses("refuse_two_binders", "E0201", "y", "one binder");
}

#[test]
fn refuse_missing_semicolon() {
    refuses("refuse_missing_semicolon", "E0201", "", "literal `;`");
}

#[test]
fn refuse_bare_then() {
    refuses("refuse_bare_then", "E0201", "x", "braced");
}

#[test]
fn refuse_after_chain() {
    refuses("refuse_after_chain", "E0301", "scoped", "scoped");
}

#[test]
fn header_after_while() {
    refuses("header_after_while", "E0301", "n", "n");
}

#[test]
fn header_nested_shadow() {
    runs("header_nested_shadow", "3\n1\n");
}

#[test]
fn header_let_field_write() {
    refuses(
        "header_let_field_write",
        "E0410",
        "p.x",
        "fields cannot be assigned",
    );
    let (_, seen) = observe("header_let_field_write", None);
    let diag = seen.diagnostic.unwrap();
    let help = diag
        .help
        .expect("FAIL header_let_field_write: declaration site");
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/binding_headers/header_let_field_write/main.lu");
    let source = std::fs::read_to_string(file).unwrap();
    assert_eq!(help.span.start, source.find("let p").unwrap());
    assert!(help.note.contains("var"));
}

#[test]
fn header_var_field_write() {
    runs("header_var_field_write", "2\n");
}

#[test]
fn header_refutable_pattern() {
    refuses("header_refutable_pattern", "E0806", "1", "irrefutable");
    for (pattern, value) in [
        ("E.A", "E.A"),
        ("E.B(n)", "E.B(1)"),
        ("1 | 2", "1"),
        ("1..=2", "1"),
    ] {
        let source = format!(
            "enum E {{ A, B(int) }}\nfn main() -> !int {{ if let {pattern} = {value}; true {{}}; 0 }}"
        );
        let seen = wolf_interp::frontend::observe(source.as_bytes(), None);
        assert_eq!(
            seen.verdict.to_string(),
            "fail(E0806)",
            "FAIL header_refutable_pattern: {pattern}: {seen:?}"
        );
        assert_eq!(seen.phase_reached, Phase::Resolve);
        let diag = seen.detail.unwrap();
        assert_eq!(&source[diag.span.start..diag.span.end], pattern);
    }
}

#[test]
fn header_duplicate_pattern() {
    refuses("header_duplicate_pattern", "E0827", "n", "n");
}

#[test]
fn header_cleanup_paths() {
    runs(
        "header_cleanup_paths",
        "then\nouter\n7\nelse\nouter\n7\nelse\nouter\n9\nturn1\nturn2\n",
    );
}

#[test]
fn header_move_and_lend() {
    runs("header_move_and_lend", "abc\n3:3\n");
}

#[test]
fn header_struct_and_handler_init() {
    runs("header_struct_and_handler_init", "3\n7\n");
}

#[test]
fn header_no_extra_work() {
    runs("header_no_extra_work", "4:6\n4:6\n");
}

#[test]
fn logic_short_circuit_order() {
    runs("logic_short_circuit_order", "L\nL\nR\nL\nL\nR\nL\n");
}

#[test]
fn guard_then_effects() {
    runs("guard_then_effects", "action\naction\n2\n");
}

#[test]
fn logic_unit_operand() {
    for expr in [
        "true && action()",
        "false && action()",
        "false || action()",
        "true || action()",
        "action() && true",
        "action() || false",
        "false && (action)()",
        "true || ((action))()",
    ] {
        let source = format!(
            "fn action() {{ print(\"effect\") }}\nfn main() -> !int {{ let _ = {expr}; 0 }}"
        );
        let seen = wolf_interp::frontend::observe(source.as_bytes(), None);
        assert_eq!(
            seen.verdict.to_string(),
            "fail(E0409)",
            "FAIL logic_unit_operand: {expr}: {seen:?}"
        );
        assert!(
            seen.stdout.is_empty(),
            "FAIL logic_unit_operand: side effect"
        );
        assert_eq!(seen.phase_reached, Phase::Resolve);
        let parsed = wolf_interp::frontend::observe(source.as_bytes(), Some(Phase::Parse));
        assert_eq!(parsed.verdict.to_string(), "pass");
    }
}

#[test]
fn logic_row_operand() {
    for expr in [
        "false && fallible()",
        "true && fallible()",
        "true || fallible()",
        "false || fallible()",
        "fallible() && true",
        "fallible() || false",
        "false && (fallible)()",
        "true || ((fallible))()",
    ] {
        let source = format!(
            "fn fallible() -> bool ! {{bad}} {{ print(\"effect\"); true }}\nfn main() -> !int {{ let _ = {expr}; 0 }}"
        );
        let seen = wolf_interp::frontend::observe(source.as_bytes(), None);
        assert_eq!(
            seen.verdict.to_string(),
            "fail(E0409)",
            "FAIL logic_row_operand: {expr}: {seen:?}"
        );
        assert!(
            seen.stdout.is_empty(),
            "FAIL logic_row_operand: side effect"
        );
        assert_eq!(seen.phase_reached, Phase::Resolve);
    }
}

#[test]
fn logic_tail_and_discard() {
    // This interpreter's documented bool-tail conservatism is not a checker.
    for source in [
        "fn main() { true && false }",
        "fn main() { true && false; }",
        "fn main() { let _ = true && false }",
        "fn main() { true && false; {} }",
    ] {
        let seen = wolf_interp::frontend::observe(source.as_bytes(), None);
        assert_eq!(
            seen.verdict.to_string(),
            "exit(0)",
            "FAIL logic_tail_and_discard: {seen:?}"
        );
        let checked = wolf_interp::frontend::observe(source.as_bytes(), Some(Phase::Typecheck));
        assert_eq!(checked.verdict.to_string(), "unsupported");
        assert_eq!(checked.phase_reached, Phase::Resolve);
    }
}

#[test]
fn header_ledger_phases() {
    for name in [
        "if_let_chain",
        "if_var",
        "if_shadow_destructure",
        "if_errors",
        "while_rebind",
        "while_header_jumps",
    ] {
        for phase in [Phase::Lex, Phase::Parse, Phase::Resolve] {
            let (record, _) = observe(name, Some(phase));
            assert_eq!(
                record.verdict.to_string(),
                "pass",
                "FAIL header_ledger_phases: {name}@{phase}: {record:?}"
            );
            assert_eq!(record.phase_reached, phase);
        }
        for phase in [Phase::Typecheck, Phase::Mem, Phase::Wir] {
            let (record, seen) = observe(name, Some(phase));
            assert_eq!(
                record.verdict.to_string(),
                "unsupported",
                "FAIL header_ledger_phases: {name}@{phase}: {record:?}"
            );
            assert_eq!(record.phase_reached, Phase::Resolve);
            assert!(seen.stdout.is_empty());
        }
    }
}

#[test]
fn header_move_trap() {
    let (r, _) = observe("header_move_trap", None);
    assert_eq!(
        r.verdict.to_string(),
        "trap(use-after-move)",
        "FAIL header_move_trap: {r:?}"
    );
}

#[test]
fn header_lend_refusal() {
    refuses("header_lend_refusal", "E1002", "ys", "read");
}

#[test]
fn header_region_escape() {
    let (r, _) = observe("header_region_escape", None);
    assert_eq!(
        r.verdict.to_string(),
        "trap(region-fault)",
        "FAIL header_region_escape: {r:?}"
    );
}

#[test]
fn header_cleanup_shared() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/binding_headers/header_cleanup_shared/main.lu");
    let source = std::fs::read(&file).unwrap();
    let (r, seen) =
        wolf_interp::observe_record_traced(&file, &source, None, wolf_interp::eval::Trace::Memory);
    assert_eq!(
        r.verdict.to_string(),
        "exit(0)",
        "FAIL header_cleanup_shared: {r:?}"
    );
    assert_eq!(seen.stdout, "1:2\n4\n7\n9\n");
    let drops: Vec<_> = seen
        .trace
        .iter()
        .filter(|line| line.contains("[mem.shared.drop.3]"))
        .collect();
    assert_eq!(drops.len(), 9, "FAIL header_cleanup_shared: {drops:#?}");
    assert!(
        drops[0].contains("`b` dies"),
        "FAIL header_cleanup_shared: LIFO: {drops:#?}"
    );
    assert!(
        drops[1].contains("`a` dies"),
        "FAIL header_cleanup_shared: LIFO: {drops:#?}"
    );
    assert!(seen.leaks.is_empty());
}

#[test]
fn refuse_repeated_binder() {
    for keyword in ["let", "var"] {
        let source =
            format!("fn main() -> !int {{ if let x = 1; {keyword} y = 2; x < y {{}}; 0 }}");
        let seen = wolf_interp::frontend::observe(source.as_bytes(), None);
        assert_eq!(
            seen.verdict.to_string(),
            "fail(E0201)",
            "FAIL refuse_repeated_binder: {seen:?}"
        );
        let diag = seen.detail.unwrap();
        assert_eq!(
            &source[diag.span.start..diag.span.end],
            keyword,
            "FAIL refuse_repeated_binder: site"
        );
        assert!(
            diag.message.contains("one binder"),
            "FAIL refuse_repeated_binder: {}",
            diag.message
        );
    }
}

#[test]
fn header_ast_spans() {
    use wolf_interp::ast::{ExprKind, ItemKind, StmtKind};
    let source = "fn main() { while let n = 1; n > 0 { break } }";
    let parsed =
        wolf_interp::parse::parse_source(source).expect("FAIL header_ast_spans: header parses");
    let ItemKind::Fn(decl) = &parsed.unit.items[0].kind else {
        panic!("a function")
    };
    let outer = decl.body.as_ref().unwrap().tail.as_ref().unwrap();
    assert_eq!(outer.anchor, "gram.expr.if.head");
    let ExprKind::Loop { body } = &*outer.kind else {
        panic!("FAIL header_ast_spans: semantic loop")
    };
    let StmtKind::Binding(binding) = &body.stmts[0].kind else {
        panic!("a binding")
    };
    assert_eq!(body.stmts[0].anchor, "gram.expr.if.head");
    assert_eq!(&source[binding.span.start..binding.span.end], "let n = 1;");
    assert_eq!(
        &source[binding.pattern.span.start..binding.pattern.span.end],
        "n"
    );
    assert_eq!(
        &source[binding.value.span.start..binding.value.span.end],
        "1"
    );
    let StmtKind::Expr(test) = &body.stmts[1].kind else {
        panic!("a test")
    };
    let ExprKind::If { cond, .. } = &*test.kind else {
        panic!("false-test break")
    };
    let ExprKind::Unary { operand, .. } = &*cond.kind else {
        panic!("negated test")
    };
    assert_eq!(&source[operand.span.start..operand.span.end], "n > 0");
    let StmtKind::Expr(original) = &body.stmts[2].kind else {
        panic!("nested body")
    };
    assert_eq!(&source[original.span.start..original.span.end], "{ break }");
}

#[test]
fn header_else_chain_unit() {
    runs("header_else_chain_unit", "()\n");
}

#[test]
fn header_while_typed_tail() {
    refuses("header_while_typed_tail", "E0401", "5", "unit context");
}

#[test]
fn header_initializer_jumps() {
    runs("header_initializer_jumps", "2\n3\n5\n");
}

#[test]
fn header_numeric_annotation() {
    runs("header_numeric_annotation", "4\n2:3\n");
}

#[test]
fn header_lend_access() {
    let (r, _) = observe("header_lend_access", None);
    assert_eq!(
        r.verdict.to_string(),
        "trap(exclusivity)",
        "FAIL header_lend_access: {r:?}"
    );
}

#[test]
fn header_lend_release() {
    runs("header_lend_release", "3\n");
}

#[test]
fn header_lend_independent() {
    runs("header_lend_independent", "1:2\n");
}

#[test]
fn header_borrow_escape_conservatism() {
    let (r, seen) = observe("header_borrow_escape_conservatism", None);
    assert_eq!(
        r.verdict.to_string(),
        "exit(0)",
        "FAIL header_borrow_escape_conservatism: {r:?}"
    );
    assert_eq!(seen.stdout, "7\n");
    assert_eq!(wolf_interp::ledger::dynamic_meaning("E1003"), None);
    let (r, _) = observe("header_borrow_escape_conservatism", Some(Phase::Mem));
    assert_eq!(r.verdict.to_string(), "unsupported");
    assert_eq!(r.phase_reached, Phase::Resolve);
}

#[test]
fn header_if_unit_tail() {
    refuses(
        "header_if_unit_tail",
        "E0401",
        "if let n = 3; n > 0 { n } else { n }",
        "unit context",
    );
}

#[test]
fn header_while_unit_tail() {
    refuses(
        "header_while_unit_tail",
        "E0401",
        "while let n = 0; n > 0 {}",
        "must return",
    );
}

#[test]
fn header_allocation_counts() {
    let mut counts = Vec::new();
    for variant in ["header", "desugared"] {
        let file = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/binding_headers/header_allocation_counts")
            .join(variant)
            .join("main.lu");
        let source = std::fs::read(&file).unwrap();
        let (r, seen) = wolf_interp::observe_record_traced(
            &file,
            &source,
            None,
            wolf_interp::eval::Trace::Memory,
        );
        assert_eq!(
            r.verdict.to_string(),
            "exit(0)",
            "FAIL header_allocation_counts: {variant}: {r:?}"
        );
        assert_eq!(seen.stdout, "4:6\n");
        let allocations = seen
            .trace
            .iter()
            .filter(|line| line.contains("Alloc [mem.model.alloc]"))
            .count();
        assert_eq!(
            allocations, 4,
            "FAIL header_allocation_counts: {variant}: {:#?}",
            seen.trace
        );
        let regions = seen
            .trace
            .iter()
            .filter(|line| line.contains("RegionCreate "))
            .count();
        counts.push((allocations, regions));
    }
    assert_eq!(
        counts[0], counts[1],
        "FAIL header_allocation_counts: no hidden region or allocation"
    );
}

#[test]
fn logic_generic_operands() {
    for name in ["logic_generic_unit", "logic_generic_row"] {
        let (record, seen) = observe(name, None);
        assert_eq!(
            record.verdict.to_string(),
            "fail(E0409)",
            "FAIL logic_generic_operands: {name}: {record:?}"
        );
        assert_eq!(record.phase_reached, Phase::Resolve);
        assert!(seen.stdout.is_empty());
    }
}

#[test]
fn header_type_names_restore() {
    for (kind, want) in [
        ("primitive", "7\n9\n0\n"),
        ("function", "1\n0\n"),
        ("impl", ""),
    ] {
        let mut warning_codes = Vec::new();
        for form in ["header", "plain"] {
            let name = format!("header_type_names_restore/{kind}/{form}");
            let (record, seen) = observe(&name, None);
            assert_eq!(
                record.verdict.to_string(),
                "exit(0)",
                "FAIL header_type_names_restore: {name}: {record:?}"
            );
            assert_eq!(seen.stdout, want, "FAIL header_type_names_restore: {name}");
            let mut codes: Vec<_> = record
                .warnings
                .unwrap()
                .into_iter()
                .map(|warning| warning.code)
                .collect();
            codes.sort();
            warning_codes.push(codes);
        }
        assert_eq!(
            warning_codes[0], warning_codes[1],
            "FAIL header_type_names_restore: ordinary shadow warnings"
        );
    }
}

#[test]
fn header_item_names_restore() {
    runs("header_item_names_restore/header", "1\n4\n");
    runs("header_item_names_restore/plain", "1\n4\n");
}

#[test]
fn logic_callable_scopes() {
    runs("logic_callable_scopes/shadow", "local\n");
    for kind in [
        "nested_body",
        "local_unit",
        "parameter_unit",
        "parameter_row",
        "annotated_local",
    ] {
        let name = format!("logic_callable_scopes/{kind}");
        let (record, seen) = observe(&name, None);
        assert_eq!(
            record.verdict.to_string(),
            "fail(E0409)",
            "FAIL logic_callable_scopes: {kind}: {record:?}"
        );
        assert_eq!(record.phase_reached, Phase::Resolve);
        assert!(
            seen.stdout.is_empty(),
            "FAIL logic_callable_scopes: {kind}: effects"
        );
    }
}
