//! The test-only corpus worker bound never changes the default, and refuses
//! invalid limits before starting a walk. These parser rows spawn no walkers.

use std::ffi::OsStr;

mod common;

#[test]
fn corpus_worker_limit_keeps_default() {
    assert_eq!(common::configured_walkers(None), Ok(4));
}

#[test]
fn corpus_worker_limit_accepts_one_to_four() {
    for limit in 1..=4 {
        let text = limit.to_string();
        let got = common::configured_walkers(Some(OsStr::new(&text)));
        if got != Ok(limit) {
            println!("\nFAIL corpus_worker_limit_accepts_one_to_four limit={limit} got={got:?}");
        }
        assert_eq!(got, Ok(limit));
    }
}

#[test]
fn corpus_worker_limit_refuses_invalid_values() {
    for text in [
        "",
        "0",
        "5",
        "-1",
        "two",
        "2.0",
        " 2",
        "2 ",
        "999999999999999999999",
    ] {
        let got = common::configured_walkers(Some(OsStr::new(text)));
        if got.is_ok() {
            println!(
                "\nFAIL corpus_worker_limit_refuses_invalid_values value={text:?} got={got:?}"
            );
        }
        assert_eq!(
            got,
            Err("refused LUPIN_CORPUS_WORKERS: expected an integer from 1 to 4")
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        assert_eq!(
            common::configured_walkers(Some(OsStr::from_bytes(&[0xff]))),
            Err("refused LUPIN_CORPUS_WORKERS: expected an integer from 1 to 4")
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt as _;
        let text = std::ffi::OsString::from_wide(&[0xd800]);
        assert_eq!(
            common::configured_walkers(Some(&text)),
            Err("refused LUPIN_CORPUS_WORKERS: expected an integer from 1 to 4")
        );
    }
    let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "corpus_empty_walk_remains_empty",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("LUPIN_CORPUS_WORKERS", "0")
        .env("SHELL", "/bin/sh")
        .output()
        .expect("run invalid-setting probe");
    assert!(!output.status.success(), "invalid limit was accepted");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("refused LUPIN_CORPUS_WORKERS: expected an integer from 1 to 4"),
        "{output:?}"
    );
}

#[test]
fn corpus_empty_walk_remains_empty() {
    let got: Vec<Result<(), String>> =
        common::each(0, |_| panic!("an empty walk invokes no callback"));
    assert!(got.is_empty());
}
