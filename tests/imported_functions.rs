//! A selected function keeps its declaring module when called (#314).
use std::{fs, path::Path, process::Command};
use wolf_interp::protocol::Verdict;

fn fixture(case: &str, source: &str, files: &[(&str, &str)], want: Verdict) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(case);
    for (path, contents) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
    let entry = dir.join("main.lu");
    fs::write(&entry, source).unwrap();
    let (rec, _) = wolf_interp::observe_record(&entry, source.as_bytes(), None);
    assert_eq!(rec.verdict, want, "{case}: {rec:?}");
    if want == Verdict::Fail("E0403".into()) {
        let output = Command::new(env!("CARGO_BIN_EXE_lupin"))
            .current_dir(&dir)
            .args(["run", "main.lu"])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{text}");
        assert!(text.contains("not a module"), "{text}");
        assert!(text.contains("read(…)"), "{text}");
        assert!(text.contains("source.lu"), "{text}");
    }
}

const BODY: &str = "fn seed() -> int { 42 }\npub fn twice() -> int { seed() * 2 }\n";

#[test]
fn selected_calls_keep_their_own_module() {
    for (case, import, name) in [
        ("plain", "math.twice", "twice"),
        ("braces", "math.{twice}", "twice"),
        ("rename", "math.twice as double", "double"),
        ("deep", "outer.math.twice", "twice"),
        ("library", "std.math.twice", "twice"),
    ] {
        fixture(
            case,
            &format!("use {import}\nfn seed() -> int {{ 1 }}\nfn main() -> int {{ {name}() }}\n"),
            &[
                ("math/a.lu", BODY),
                ("outer/math/b.lu", BODY),
                ("std/math/c.lu", BODY),
            ],
            Verdict::Exit(84),
        );
    }
}

#[test]
fn a_directory_wins_over_a_same_named_item() {
    fixture(
        "longest",
        "use math.twice\nfn main() -> int { twice.answer() }\n",
        &[
            ("math/a.lu", BODY),
            ("math/twice/from.lu", "pub fn answer() -> int { 7 }\n"),
        ],
        Verdict::Exit(7),
    );
}

#[test]
fn a_use_is_private_to_its_file() {
    fixture(
        "files",
        "use a.twice\nfn main() -> int { twice() + extra() }\n",
        &[
            ("a/math.lu", BODY),
            ("b/math.lu", "pub fn twice() -> int { 3 }\n"),
            ("other.lu", "use b.twice\nfn extra() -> int { twice() }\n"),
        ],
        Verdict::Exit(87),
    );
}

#[test]
fn a_local_binding_still_wins() {
    fixture(
        "local-wins",
        "use math.twice\nfn main() -> int { let n = twice()\nlet twice = 1\nn + twice }\n",
        &[("math/a.lu", BODY)],
        Verdict::Exit(85),
    );
}

#[test]
fn an_imported_function_is_not_a_namespace() {
    for (case, import, head) in [
        ("plain-error", "meter.read", "read"),
        ("brace-error", "meter.{read}", "read"),
        ("alias-error", "meter.read as sample", "sample"),
    ] {
        fixture(
            case,
            &format!("use {import}\nfn main() -> int {{ {head}.read() }}\n"),
            &[("meter/source.lu", "pub fn read() -> int { 1 }\n")],
            Verdict::Fail("E0403".into()),
        );
    }
}
