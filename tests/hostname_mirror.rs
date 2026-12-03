//! wolf-interp#401 — `os_hostname() -> str ! {io, unsupported, utf8}`
//! (`[os.hostname]`, wolf 0.2.42), mirrored.
//!
//! The kernel's node name as the kernel holds it: `uname`'s `nodename`, every
//! byte before its first NUL, read on every call; `utf8` for a name that is
//! not UTF-8, `io` with `os_error()` set when the kernel refuses; windows
//! `unsupported`. The bytes are built in the ambient region, so the call is a
//! `[mem.region.escape]` site, as `os_cwd` is. lupin 0.1.63 did not resolve
//! the name.
//!
//! `fixtures/hostname/` holds wolf-lang's three rows of the clause at the
//! v0.2.42 tag (`95e4053f`), byte for byte: `corpus/os/hostname_rows.lu`
//! (blob `87feddb9`), `corpus/memory/region_os_hostname_charged.lu`
//! (`fd3d2d13`) and `corpus/memory/region_os_hostname_return.lu`
//! (`67861d41`). Each is judged by its own header, as the run ledger judges a
//! vendored corpus file (`ledger::judge`).

use std::path::{Path, PathBuf};

use wolf_interp::directive::parse_header;
use wolf_interp::ledger::{self, Judgement};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("hostname")
        .join(name)
}

/// The row's own header, judged against this machine's observation of it.
fn judged(name: &str) -> (Judgement, String) {
    let file = fixture(name);
    let source = std::fs::read(&file).expect("the fixture is readable");
    let text = std::str::from_utf8(&source).expect("the fixture is UTF-8");
    let directives = parse_header(text).expect("the fixture's header parses");
    let check = directives
        .check
        .expect("the fixture is an entry with a check");
    let (record, observed) = wolf_interp::observe_record(&file, &source, None);
    let judgement = ledger::judge(&check, &record, &observed.stdout);
    let shown = serde_json::to_string(&record).expect("the record serializes");
    (judgement, shown)
}

#[test]
fn hostname_rows() {
    let (judgement, record) = judged("hostname_rows.lu");
    assert!(
        matches!(judgement, Judgement::Match(_)),
        "{judgement:?} {record}"
    );
}

#[test]
fn region_os_hostname_charged() {
    let (judgement, record) = judged("region_os_hostname_charged.lu");
    assert!(
        matches!(judgement, Judgement::Match(_)),
        "{judgement:?} {record}"
    );
}

/// `fail(E1010)` statically. Where the host answers its node name (a unix
/// host), the name returned out of the region it was asked in is the read
/// of a freed region, `trap(region-fault)`, as `region_os_cwd_return.lu`
/// answers. Where it answers `unsupported` (windows), what leaves the region
/// is the `else` arm's literal `"?"`, which no region holds: the run prints
/// it and exits 0, and the static rule is conservative there.
#[test]
fn region_os_hostname_return() {
    let (judgement, record) = judged("region_os_hostname_return.lu");
    if cfg!(unix) {
        assert!(
            matches!(judgement, Judgement::DynamicCounterpart(_)),
            "{judgement:?} {record}"
        );
    } else {
        assert!(
            matches!(judgement, Judgement::Conservatism(_)),
            "{judgement:?} {record}"
        );
        assert!(
            record.contains(r#""verdict":"exit(0)""#)
                && record.contains(r#""stdout_inline":"?\n\n""#),
            "{record}"
        );
    }
}

/// The name this machine answers is the node name `uname` answers this test
/// process, and two calls agree.
#[cfg(unix)]
#[test]
fn the_name_is_the_kernels_node_name() {
    use std::os::unix::ffi::OsStrExt;
    let uts = nix::sys::utsname::uname().expect("uname answers on a unix host");
    let Ok(name) = std::str::from_utf8(uts.nodename().as_bytes()) else {
        return;
    };
    let source = "fn main() {\n\
                  \x20   let a = os_hostname() else \"<failed>\"\n\
                  \x20   let b = os_hostname() else \"<failed>\"\n\
                  \x20   print(\"{a == b}\")\n\
                  \x20   print_raw(a)\n\
                  }\n";
    let dir = std::env::temp_dir().join(format!("hostname-mirror-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    let file = dir.join("main.lu");
    std::fs::write(&file, source).expect("the program is written");
    let (record, observed) = wolf_interp::observe_record(&file, source.as_bytes(), None);
    let _ = std::fs::remove_dir_all(&dir);
    let shown = serde_json::to_string(&record).expect("the record serializes");
    assert_eq!(observed.stdout, format!("true\n{name}"), "{shown}");
}
