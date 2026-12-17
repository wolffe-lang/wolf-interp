//! Each code and phase is pinned by the source's own conformance header.
//! Assert the first error span as well as the verdict, with a positive
//! neighbour for each refusal. No dynamic trap stands for a bad signature.

use std::path::Path;
use wolf_interp::{frontend, phase::Phase, protocol::Verdict};

fn corpus(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(wolf_interp::upstream_root())
        .join("corpus/rows")
        .join(format!("{name}.lu"));
    std::fs::read(path).expect("the pinned case exists")
}

fn refusal(name: &str, code: &str, span: [u64; 2], text: &[u8]) {
    let source = corpus(&format!("negative/{name}"));
    assert!(
        source.starts_with(format!("//! check: fail({code})\n//! phase: resolve\n").as_bytes())
    );
    assert_eq!(&source[span[0] as usize..span[1] as usize], text);
    for phase in [None, Some(Phase::Resolve)] {
        let result = frontend::observe(&source, phase);
        assert_eq!(result.verdict, Verdict::Fail(code.into()), "{name}");
        assert_eq!(result.phase_reached, Phase::Resolve);
        let first = &result.diagnostics[0];
        assert_eq!(first.code, code);
        assert_eq!(first.span, span);
        assert!(result.stdout.is_empty());
    }
}

#[test]
fn public_inference_is_e0605_at_the_function_name() {
    refusal("pub_inferred", "E0605", [286, 291], b"parse");
}

#[test]
fn private_inference_still_runs() {
    let result = frontend::observe(&corpus("inferred_private"), None);
    assert_eq!(result.verdict, Verdict::Exit(0));
}

#[test]
fn a_public_declared_row_is_allowed() {
    let text = b"pub fn parse() -> int ! {Bad} { 4 }\nfn main() -> int { parse() else 0 }";
    assert_eq!(frontend::observe(text, None).verdict, Verdict::Exit(4));
}

#[test]
fn incompatible_propagated_payloads_are_e0606_at_the_try() {
    refusal("payload_mismatch", "E0606", [285, 292], b"read()?");
}

#[test]
fn equal_payloads_allow_propagation() {
    let text = b"fn read() -> int ! {Bad(int)} { Bad(4) }\nfn show() -> int ! {Bad(int)} { read()? }\nfn main() -> int { show() else 3 }";
    assert_eq!(frontend::observe(text, None).verdict, Verdict::Exit(3));
}

#[test]
fn a_missing_tag_still_reports_width_before_payload() {
    let text = b"fn read() -> int ! {Bad(int), none} { 4 }\nfn show() -> int ! {Bad(str)} { read()? }\nfn main() {}";
    assert_eq!(
        frontend::observe(text, None).verdict,
        Verdict::Fail("E0602".into())
    );
}

#[test]
fn handled_payloads_do_not_propagate() {
    let text = b"fn read() -> int ! {Bad(int)} { Bad(4) }\nfn show() -> int ! {Bad(str)} { read() else 2 }\nfn main() -> int { show() else 0 }";
    assert_eq!(frontend::observe(text, None).verdict, Verdict::Exit(2));
}

#[test]
fn conflicting_layers_are_e0609_at_the_outer_entry() {
    refusal("nested_row_conflict", "E0609", [524, 532], b"Bad(str)");
}

#[test]
fn matching_nested_payloads_merge() {
    let result = frontend::observe(&corpus("nested_row_merge_payload"), None);
    assert_eq!(result.verdict, Verdict::Exit(0));
}

/// The exported `open` delegates to `secret`, whose row is empty. As a
/// member file it must resolve on its own, and cannot complete typecheck
/// on this machine. Neither observation is a public-row diagnostic.
#[test]
fn a_public_forwarder_with_no_inferred_tags_still_resolves() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(wolf_interp::upstream_root())
        .join("corpus/resolve/private/vault/keys.lu");
    let source = std::fs::read(path).unwrap();
    for (phase, verdict) in [
        (Phase::Resolve, Verdict::Pass),
        (Phase::Typecheck, Verdict::Unsupported),
        (Phase::Mem, Verdict::Unsupported),
        (Phase::Wir, Verdict::Unsupported),
    ] {
        let result = frontend::observe(&source, Some(phase));
        assert_eq!(result.verdict, verdict);
        assert_eq!(result.phase_reached, Phase::Resolve);
    }
}

#[test]
fn a_public_forwarder_with_a_known_failure_is_e0605() {
    let source = b"fn secret(flag: bool) -> !int { if flag { return Bad }; 41 }\npub fn open(flag: bool) -> !int { secret(flag) }\n";
    let result = frontend::observe(source, Some(Phase::Resolve));
    assert_eq!(result.verdict, Verdict::Fail("E0605".into()));
    let [start, end] = result.diagnostics[0].span;
    assert_eq!(&source[start as usize..end as usize], b"open");
}

#[test]
fn a_public_forwarder_with_an_unknown_row_is_not_guessed() {
    let source = b"pub fn apply(f: fn() -> !int) -> !int { f() }\n";
    let result = frontend::observe(source, Some(Phase::Resolve));
    assert_eq!(result.verdict, Verdict::Pass);
}
