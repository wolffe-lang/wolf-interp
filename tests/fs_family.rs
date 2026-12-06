//! The wolf-lang `5be3dd2` and wolf-lang `17ba766` fs family through the wolf surface, against REAL files
//! (#109, `[os.fs]` / `spec/11-os.md` §6).
//!
//! `src/eval/fs.rs`'s unit tests exercise the table directly; these are the
//! halves only the language surface can assert — that a row reaches a
//! program's `else` arms by TAG, that `?` carries it out of `main` as
//! `error: <tag>` and exit 1, that the infallible predicates really are
//! infallible, and that a path this machine will not look at is refused by
//! name rather than answered.
//!
//! Every test runs with the scratch directory as the process working
//! directory, because the tier is rooted at the interpreter's cwd and the
//! containment rule admits only a path that RESOLVES inside it
//! (`[os.fs.path.domain]`, #139). That is also what the corpus witnesses
//! assume.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("stale scratch removed");
    }
    std::fs::create_dir_all(&dir).expect("scratch created");
    dir
}

/// Run a program with `dir` as the working directory, so the relative paths
/// it writes land in the scratch and nowhere else.
fn run_program(dir: &Path, source: &str) -> Output {
    let entry = dir.join("main.lu");
    std::fs::write(&entry, source).expect("written");
    Command::new(env!("CARGO_BIN_EXE_lupin"))
        .arg("run")
        .arg("main.lu")
        .current_dir(dir)
        .output()
        .expect("lupin runs")
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn a_write_read_remove_round_trip_over_rows() {
    // `corpus/fs/roundtrip.lu`'s shape, with the file under the test's own
    // directory instead of the repository's `target/`.
    let dir = scratch("fs-roundtrip");
    let source = "fn main() -> !int {\n\
        \x20   let path = \"out.txt\"\n\
        \x20   fs_write_text(path, \"three wolves\\n\")?\n\
        \x20   let text = fs_read_text(path)?\n\
        \x20   print(\"read: {text.trim()}\")\n\
        \x20   fs_remove(path)?\n\
        \x20   print(\"gone: {!fs_exists(path)}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout_of(&output), "read: three wolves\ngone: true\n");
    // The file really was there and really is gone.
    assert!(!dir.join("out.txt").exists());
}

#[test]
fn the_file_a_program_writes_is_a_real_file_on_the_host() {
    // The claim the whole lane rests on: no mock. A separate process wrote
    // these bytes and this test reads them with `std::fs`.
    let dir = scratch("fs-really-real");
    let source = "fn main() -> !int {\n\
        \x20   fs_create_dir_all(\"sub\")?\n\
        \x20   fs_write_text(\"sub/hello.txt\", \"three wolves\")?\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(dir.join("sub").join("hello.txt")).expect("a real file"),
        "three wolves"
    );
}

#[test]
fn a_missing_file_is_the_not_found_row_on_both_the_else_and_the_try_paths() {
    // `corpus/fs/error_row.lu`: io errors are ROWS, not traps (D30) —
    // handleable with `else`, or propagated with `?` to the documented
    // process outcome (the tag on stdout, exit 1).
    let dir = scratch("fs-not-found");
    let source = "fn main() -> !int {\n\
        \x20   let path = \"absent.txt\"\n\
        \x20   let text = fs_read_text(path) else |_| \"fallback\"\n\
        \x20   print(\"handled: {text}\")\n\
        \x20   let strict = fs_read_text(path)?\n\
        \x20   print(\"unreachable: {strict}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(stdout_of(&output), "handled: fallback\nerror: not_found\n");
}

#[test]
fn the_row_tags_discriminate_in_a_handler_s_arms() {
    // This is the test that proves `builtin::declared_row` is wired: a bare
    // lowercase arm resolves as a TAG only when the scrutinee's row names
    // it, so a wrong row table shows up here as an unresolved arm and not as
    // a wrong answer.
    let dir = scratch("fs-tag-arms");
    // Each arm answers a DISTINCT number, so the printed triple names which
    // arm fired: 1 not_found, 2 denied, 3 exists, 4 invalid, 5 io, 9 none of
    // them. An arm that did not resolve would be a parse error, which is the
    // other half of what this test is for.
    let source = "fn main() -> !int {\n\
        \x20   fs_write_text(\"there.txt\", \"x\")?\n\
        \x20   let missing = fs_open_mode(\"absent.txt\", 0) else |e| match e {\n\
        \x20       not_found => 1,\n\
        \x20       denied => 2,\n\
        \x20       exists => 3,\n\
        \x20       invalid => 4,\n\
        \x20       io => 5,\n\
        \x20   }\n\
        \x20   let bad = fs_open_mode(\"there.txt\", 99) else |e| match e {\n\
        \x20       invalid => 4,\n\
        \x20       _ => 9,\n\
        \x20   }\n\
        \x20   let twice = fs_open_mode(\"there.txt\", 4) else |e| match e {\n\
        \x20       exists => 3,\n\
        \x20       _ => 9,\n\
        \x20   }\n\
        \x20   print(\"{missing} {bad} {twice}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    // not_found, invalid, exists.
    assert_eq!(stdout_of(&output), "1 4 3\n");
}

#[test]
fn a_read_past_the_end_reaches_a_program_as_the_eof_row() {
    // The row no corpus witness exercises, asserted where a program would
    // meet it. `[os.fs.open]`'s mode-5 prose is the clause that names it.
    let dir = scratch("fs-eof-surface");
    let source = "fn main() -> !int {\n\
        \x20   fs_write_text(\"a.txt\", \"12345\")?\n\
        \x20   let fd = fs_open(\"a.txt\")?\n\
        \x20   let first = fs_read(fd, 16)?\n\
        \x20   let ended = fs_read(fd, 16) else |e| match e {\n\
        \x20       eof => \"eof\",\n\
        \x20       utf8 => \"utf8\",\n\
        \x20       io => \"io\",\n\
        \x20   }\n\
        \x20   fs_close(fd)?\n\
        \x20   print(\"first={first} then={ended}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout_of(&output), "first=12345 then=eof\n");
}

#[test]
fn bytes_that_are_not_text_refuse_as_a_row_and_survive_a_byte_round_trip() {
    // `corpus/fs/bytes_dirs.lu`'s "a file no text reader can hold", with the
    // tag the witness takes as `_` spelled out.
    let dir = scratch("fs-bytes");
    let source = "fn main() -> !int {\n\
        \x20   var b = List[byte]()\n\
        \x20   (mut b).push(128 as byte)\n\
        \x20   (mut b).push(0 as byte)\n\
        \x20   (mut b).push(255 as byte)\n\
        \x20   (mut b).push(65 as byte)\n\
        \x20   fs_write_bytes(\"b.bin\", b)?\n\
        \x20   let tag = fs_read_text(\"b.bin\") else |e| match e {\n\
        \x20       utf8 => \"utf8\",\n\
        \x20       not_found => \"not_found\",\n\
        \x20       denied => \"denied\",\n\
        \x20       io => \"io\",\n\
        \x20   }\n\
        \x20   let back = fs_read_bytes(\"b.bin\")?\n\
        \x20   print(\"{tag} | {back.len} bytes | first={back[0]} last={back[3]}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout_of(&output), "utf8 | 4 bytes | first=128 last=65\n");
}

#[test]
fn a_listing_is_sorted_and_a_program_can_depend_on_the_order() {
    // The sort is a PROMISE (`corpus/fs/bytes_dirs.lu` says so), which is
    // what makes a listing program's stdout the same on ext4, APFS and NTFS.
    let dir = scratch("fs-listing-surface");
    let source = "fn main() -> !int {\n\
        \x20   fs_create_dir_all(\"d/zsub\")?\n\
        \x20   fs_write_text(\"d/b.txt\", \"x\")?\n\
        \x20   fs_write_text(\"d/A.txt\", \"x\")?\n\
        \x20   fs_write_text(\"d/_u.txt\", \"x\")?\n\
        \x20   var line = \"\"\n\
        \x20   for n in fs_read_dir(\"d\")? {\n\
        \x20       line = \"{line}[{n}]\"\n\
        \x20   }\n\
        \x20   print(line)\n\
        \x20   fs_remove_dir_all(\"d\")?\n\
        \x20   print(\"cleaned={!fs_exists(\"d\")}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        stdout_of(&output),
        "[A.txt][_u.txt][b.txt][zsub]\ncleaned=true\n"
    );
}

#[test]
fn mode_five_is_mode_zero_on_a_regular_file_and_fstat_classifies_the_handle() {
    // `corpus/fs/open_nonblock.lu`'s claim, which is the one a program
    // depends on: the parity. The fifo half is `eval::fs`'s unit test,
    // because the language has no `mkfifo`.
    let dir = scratch("fs-mode-five");
    let source = "fn main() -> !int {\n\
        \x20   fs_write_text(\"a.txt\", \"12345\")?\n\
        \x20   let plain = fs_open(\"a.txt\")?\n\
        \x20   let a = fs_read(plain, 16)?\n\
        \x20   fs_close(plain)?\n\
        \x20   let nb = fs_open_mode(\"a.txt\", 5)?\n\
        \x20   let b = fs_read(nb, 16)?\n\
        \x20   let st = fs_fstat(nb)?\n\
        \x20   fs_close(nb)?\n\
        \x20   print(\"same_bytes={a == b} kind={st[0]} same_size={st[1] == fs_size(\"a.txt\")?}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        stdout_of(&output),
        "same_bytes=true kind=0 same_size=true\n"
    );
}

#[test]
fn the_predicates_never_raise_and_need_no_question_mark() {
    // `corpus/fs/roundtrip.lu` calls `fs_exists` with no `?`, so the three
    // predicates answer a bool and never a row — including on a path whose
    // parent does not exist.
    let dir = scratch("fs-predicates");
    let source = "fn main() -> !int {\n\
        \x20   fs_create_dir_all(\"d\")?\n\
        \x20   fs_write_text(\"f.txt\", \"x\")?\n\
        \x20   print(\"missing: {fs_exists(\"no/such\")} {fs_is_dir(\"no/such\")} {fs_is_file(\"no/such\")}\")\n\
        \x20   print(\"dir: {fs_exists(\"d\")} {fs_is_dir(\"d\")} {fs_is_file(\"d\")}\")\n\
        \x20   print(\"file: {fs_exists(\"f.txt\")} {fs_is_dir(\"f.txt\")} {fs_is_file(\"f.txt\")}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        stdout_of(&output),
        "missing: false false false\ndir: true true false\nfile: true false true\n"
    );
}

#[test]
fn a_path_outside_the_working_directory_is_refused_by_name() {
    // The containment rule, at the surface. `unsupported` exits 4 through
    // the front door and names the construct on stderr; it is deliberately
    // NOT a row, because a row would be a claim about the host rather than
    // about this implementation's surface.
    let dir = scratch("fs-containment");
    for path in ["/tmp/is48-escape.txt", "../is48-escape.txt"] {
        let source = format!(
            "fn main() -> !int {{\n\
             \x20   fs_write_text(\"{path}\", \"x\")?\n\
             \x20   0\n\
             }}\n"
        );
        let output = run_program(dir.as_path(), &source);
        assert_eq!(output.status.code(), Some(4), "{path}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("outside the working directory"),
            "{path}: {stderr}"
        );
    }
    // And nothing was written on the way to the refusal.
    assert!(!Path::new("/tmp/is48-escape.txt").exists());
}

#[test]
fn read_line_is_still_declined_and_says_so() {
    // The one name in the old fs block that did NOT land at #109: stdin is
    // not a file, no clause names an injectable one, and nothing in the
    // pinned corpus calls it. The name still resolves, so the refusal reads
    // "unsupported feature" and never "unknown name".
    let dir = scratch("fs-read-line");
    let source = "fn main() -> !int {\n\
        \x20   let s = read_line()\n\
        \x20   print(\"{s}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("injectable stdin"), "{stderr}");
}

#[test]
fn an_append_open_never_reads_what_was_already_there() {
    // `corpus/fs/bytes_dirs.lu`'s append arm: two opens, neither of them a
    // read of the existing contents.
    let dir = scratch("fs-append");
    let source = "fn main() -> !int {\n\
        \x20   fs_write_text(\"log.txt\", \"\")?\n\
        \x20   let a = fs_open_mode(\"log.txt\", 2)?\n\
        \x20   fs_write(a, \"one|\")?\n\
        \x20   fs_close(a)?\n\
        \x20   let b = fs_open_mode(\"log.txt\", 2)?\n\
        \x20   fs_write(b, \"two\")?\n\
        \x20   fs_close(b)?\n\
        \x20   print(\"log={fs_read_text(\"log.txt\")?} size={fs_size(\"log.txt\")?}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout_of(&output), "log=one|two size=7\n");
}

#[test]
fn a_closed_or_forged_handle_is_the_io_row_at_the_surface() {
    // `corpus/fs/fstat.lu`'s `closed_is_io` and `forged_is_io`, through the
    // language rather than the table.
    let dir = scratch("fs-handle-rows");
    let source = "fn main() -> !int {\n\
        \x20   fs_write_text(\"a.txt\", \"12345\")?\n\
        \x20   let fd = fs_open(\"a.txt\")?\n\
        \x20   fs_close(fd)?\n\
        \x20   var closed = false\n\
        \x20   fs_fstat(fd) else |e| match e {\n\
        \x20       io => {\n\
        \x20           closed = true\n\
        \x20           List[int]()\n\
        \x20       },\n\
        \x20       _ => List[int](),\n\
        \x20   }\n\
        \x20   var forged = false\n\
        \x20   fs_fstat(999999) else |e| match e {\n\
        \x20       io => {\n\
        \x20           forged = true\n\
        \x20           List[int]()\n\
        \x20       },\n\
        \x20       _ => List[int](),\n\
        \x20   }\n\
        \x20   print(\"closed_is_io={closed} forged_is_io={forged}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout_of(&output), "closed_is_io=true forged_is_io=true\n");
}

#[test]
fn a_rename_moves_bytes_no_text_reader_could_hold() {
    // `corpus/fs/bytes_dirs.lu`'s last claim: the move carries the
    // un-decodable bytes without reading them.
    let dir = scratch("fs-rename");
    let source = "fn main() -> !int {\n\
        \x20   var b = List[byte]()\n\
        \x20   (mut b).push(128 as byte)\n\
        \x20   (mut b).push(255 as byte)\n\
        \x20   fs_write_bytes(\"from.bin\", b)?\n\
        \x20   fs_rename(\"from.bin\", \"to.bin\")?\n\
        \x20   let back = fs_read_bytes(\"to.bin\")?\n\
        \x20   print(\"moved={fs_is_file(\"to.bin\")} gone={!fs_exists(\"from.bin\")} first={back[0]}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout_of(&output), "moved=true gone=true first=128\n");
}

#[test]
fn both_front_doors_write_in_the_users_directory_and_an_embedded_observation_does_not() {
    // The working-directory rule, as the halves a user can see (#109, and
    // #139 for the `conform-run` half).
    //
    // `lupin run` is the front door (is12) and `lupin conform-run` is the
    // protocol's (`[proto.invoke]`): each runs ONE program in its own
    // process, so the program writes where the user is standing, exactly as
    // `wolf run` and `wolf conform-run` do — `[os.fs.path]`: "a relative path
    // resolves against the process's working directory, on every tier".
    // Until #139 `conform-run` took #109's private root instead, and a
    // program that read a file its harness had put there answered
    // `not_found` (wolf-lang#453's `fs_path_symlink_in`).
    //
    // An observation EMBEDDED in this crate — the corpus walk, `diff-run`,
    // the export, every in-process test — keeps the private root, because
    // many programs share one process there and a shared directory makes
    // them interfere (measured before the root existed: two concurrent
    // exports of one corpus appended to one `log.txt` twice).
    let dir = scratch("fs-doors");
    let source = "fn main() -> !int {\n\
        \x20   fs_write_text(\"is55-door.txt\", \"here\")?\n\
        \x20   print(\"wrote={fs_exists(\"is55-door.txt\")}\")\n\
        \x20   0\n\
        }\n";
    let entry = dir.join("main.lu");
    std::fs::write(&entry, source).expect("written");

    // Embedded: the program sees its own file, and neither the user's
    // directory nor this process's cwd gains one.
    let (record, observed) = wolf_interp::observe_record(&entry, source.as_bytes(), None);
    assert_eq!(record.verdict.to_string(), "exit(0)", "{record:?}");
    assert_eq!(observed.stdout, "wrote=true\n");
    assert!(
        !dir.join("is55-door.txt").exists(),
        "an embedded observation wrote into the user's directory"
    );
    assert!(
        !Path::new("is55-door.txt").exists(),
        "or into the test process's cwd"
    );

    // `conform-run`: the same program, the same directory, and the file is
    // the user's.
    let observed = Command::new(env!("CARGO_BIN_EXE_lupin"))
        .arg("conform-run")
        .arg("main.lu")
        .current_dir(&dir)
        .output()
        .expect("lupin observes");
    assert_eq!(observed.status.code(), Some(0), "{observed:?}");
    assert!(
        String::from_utf8_lossy(&observed.stdout).contains("wrote=true"),
        "{}",
        String::from_utf8_lossy(&observed.stdout)
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("is55-door.txt")).expect("the conform-run file"),
        "here"
    );
    std::fs::remove_file(dir.join("is55-door.txt")).expect("reset");

    // Live: likewise.
    let live = run_program(dir.as_path(), source);
    assert_eq!(live.status.code(), Some(0), "{live:?}");
    assert_eq!(stdout_of(&live), "wrote=true\n");
    assert_eq!(
        std::fs::read_to_string(dir.join("is55-door.txt")).expect("a real file"),
        "here"
    );
}

#[test]
fn a_conform_run_reads_what_its_harness_put_in_the_cwd() {
    // The discriminating observation behind wolf-lang#453's symlink row, as a test: no
    // symlink anywhere, a REGULAR file the harness wrote before the run.
    // lupin 0.1.38 answered `exit(1)` `error: not_found` here under
    // `conform-run` and `t=here` under `lupin run`.
    let dir = scratch("fs-harness-file");
    std::fs::create_dir_all(dir.join("target")).expect("target/");
    std::fs::write(dir.join("target").join("plain.txt"), "here").expect("planted");
    std::fs::write(
        dir.join("main.lu"),
        "fn main() -> !int {\n    let t = fs_read_text(\"target/plain.txt\")?\n    print(\"t={t}\")\n    0\n}\n",
    )
    .expect("written");
    let observed = Command::new(env!("CARGO_BIN_EXE_lupin"))
        .args(["conform-run", "main.lu", "--json"])
        .current_dir(&dir)
        .output()
        .expect("lupin observes");
    let record: serde_json::Value = serde_json::from_slice(&observed.stdout).expect("a record");
    assert_eq!(record["verdict"], "exit(0)", "{record}");
    assert_eq!(record["stdout_inline"], "t=here\n", "{record}");
}

#[test]
fn two_concurrent_embedded_observations_of_one_program_do_not_interfere() {
    // The defect the private root exists to remove, as a regression test: the
    // same program observed from several threads of ONE process at once,
    // which is what the corpus walk, the export and `cargo test` itself do.
    // Before #109's root this raced — one run removed the file another was
    // about to read (`error: not_found`), or two appends landed in one file
    // (`log=one|one|twotwo`). (Several `conform-run` PROCESSES in one
    // directory share it by design since #139, as several `wolf
    // conform-run`s do: the protocol's door runs where it is invoked.)
    let dir = scratch("fs-concurrent-observations");
    // Write, append twice, read back: the shape that showed the interference.
    let source = "fn main() -> !int {\n\
        \x20   fs_write_text(\"log.txt\", \"\")?\n\
        \x20   let a = fs_open_mode(\"log.txt\", 2)?\n\
        \x20   fs_write(a, \"one|\")?\n\
        \x20   fs_close(a)?\n\
        \x20   let b = fs_open_mode(\"log.txt\", 2)?\n\
        \x20   fs_write(b, \"two\")?\n\
        \x20   fs_close(b)?\n\
        \x20   print(\"log={fs_read_text(\"log.txt\")?}\")\n\
        \x20   fs_remove(\"log.txt\")?\n\
        \x20   0\n\
        }\n";
    let entry = dir.join("main.lu");
    std::fs::write(&entry, source).expect("written");

    let threads: Vec<_> = (0..6)
        .map(|_| {
            let entry = entry.clone();
            std::thread::spawn(move || wolf_interp::observe_record(&entry, source.as_bytes(), None))
        })
        .collect();
    for thread in threads {
        let (record, observed) = thread.join().expect("an observation finishes");
        assert_eq!(record.verdict.to_string(), "exit(0)", "{record:?}");
        assert_eq!(
            observed.stdout, "log=one|two\n",
            "concurrent observations interfered"
        );
    }
}

#[cfg(unix)]
#[test]
fn an_embedded_observations_socket_lands_beside_its_files_and_not_in_the_process_cwd() {
    // The coherence bug the private root introduced and this pins shut: a
    // unix socket is a filesystem object, so `net_listen_unix` has to resolve
    // it exactly where `fs_exists` looks. `corpus/net/unix_echo.lu` is the
    // witness that depends on it — it sweeps a stale socket with `fs_remove`,
    // binds it, and ends with `cleaned = !fs_exists(path)`. When the two
    // families disagreed, that sweep swept a path nothing bound, `cleaned`
    // was vacuously true, and a stale socket left in the real directory made
    // the bind fail at random. The property belongs to the EMBEDDED door —
    // the one with a private root — so it is asserted there; a stale file is
    // planted in this test process's own cwd (cargo's: the package root) under
    // a name no other test uses.
    let name = format!("target/is55-probe-{}.sock", std::process::id());
    std::fs::create_dir_all("target").expect("the package's target/");
    std::fs::write(&name, b"stale").expect("stale planted in the process cwd");
    let source = format!(
        "fn main() -> !int {{\n\
         \x20   let path = \"{name}\"\n\
         \x20   let before = fs_exists(path)\n\
         \x20   let srv = net_listen_unix(path)?\n\
         \x20   let during = fs_exists(path)\n\
         \x20   net_close(srv)?\n\
         \x20   print(\"before={{before}} during={{during}} after={{fs_exists(path)}}\")\n\
         \x20   0\n\
         }}\n"
    );
    let dir = scratch("fs-socket-coherence");
    let entry = dir.join("main.lu");
    std::fs::write(&entry, &source).expect("written");
    let (record, observed) = wolf_interp::observe_record(&entry, source.as_bytes(), None);
    let stale = std::fs::read_to_string(&name);
    std::fs::remove_file(&name).expect("the planted file removed");
    assert_eq!(record.verdict.to_string(), "exit(0)", "{record:?}");
    // `before=false` is the whole point: the observation never saw the stale
    // file, because it is not in the observation's directory. `during=true`
    // is the other half — the bind really made a file, and `fs_exists` really
    // found it, so the two families agree.
    assert_eq!(
        observed.stdout, "before=false during=true after=false\n",
        "the fs and net families disagree about where a socket path is"
    );
    // And the process's own stale file was untouched.
    assert_eq!(stale.expect("still there"), "stale");
}

#[test]
fn the_repl_front_door_writes_in_the_users_directory_and_keeps_the_file() {
    // `lupin eval` and the REPL are one door (`repl::Session`), and a person
    // is standing in a directory of their own when they use it. Before #109
    // gave that door its own flag, a session's `fs_write_text` landed in a
    // private observation root and was DELETED when the session ended —
    // data loss dressed as isolation. The flag is deliberately not
    // `live_stdout`: stdout pass-through and "this is somebody's real
    // directory" are different properties.
    let dir = scratch("fs-repl-door");
    let output = Command::new(env!("CARGO_BIN_EXE_lupin"))
        .arg("eval")
        .arg("fs_write_text(\"notes.txt\", \"kept\")?\nprint(\"here={fs_exists(\"notes.txt\")}\")")
        .current_dir(&dir)
        .output()
        .expect("lupin evaluates");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(
        stdout_of(&output).contains("here=true"),
        "{}",
        stdout_of(&output)
    );
    // The point: it is still there afterwards, in the user's own directory.
    assert_eq!(
        std::fs::read_to_string(dir.join("notes.txt")).expect("the file survives the session"),
        "kept"
    );
}

#[test]
fn a_windows_device_name_is_refused_by_name_at_the_surface() {
    // Refused on every host, because the corpus and the manual are shared
    // across the matrix: a program admitted here on unix would be a program
    // that cannot run on windows.
    let dir = scratch("fs-device-names");
    for name in ["NUL", "con.txt", "COM1"] {
        let source = format!(
            "fn main() -> !int {{\n\
             \x20   fs_write_text(\"{name}\", \"x\")?\n\
             \x20   0\n\
             }}\n"
        );
        let output = run_program(dir.as_path(), &source);
        assert_eq!(output.status.code(), Some(4), "{name}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("windows device"), "{name}: {stderr}");
    }
    // A name that merely starts the same way is untouched.
    let source = "fn main() -> !int {\n\
        \x20   fs_write_text(\"console.txt\", \"x\")?\n\
        \x20   print(\"ok={fs_exists(\"console.txt\")}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout_of(&output), "ok=true\n");
}

// -- wolf-interp#112: the three names std.fs calls, and the rows they carry --

#[test]
fn the_one_level_directory_pair_answers_the_compiled_lanes_rows() {
    // `fs_create_dir` and `fs_remove_dir`, every row a program can reach on
    // one host: a fresh create, `exists` over a directory AND over a file,
    // `not_found` under a missing parent; `io` for a non-empty directory and
    // for a regular file, `not_found` for nothing there, and the empty
    // directory removed. The stdout is wolf 0.2.14's, `--checked` and
    // `--native` (pin 30731a6), byte for byte.
    let dir = scratch("fs-one-level-dirs");
    let source = "fn main() -> !int {\n\
        \x20   fs_remove_dir_all(\"probe-d\") else |_| {}\n\
        \x20   var a = \"ok\"\n\
        \x20   fs_create_dir(\"probe-d\") else |e| match e { exists => { a = \"exists\" }, not_found => { a = \"not_found\" }, denied => { a = \"denied\" }, io => { a = \"io\" } }\n\
        \x20   var b = \"ok\"\n\
        \x20   fs_create_dir(\"probe-d\") else |e| match e { exists => { b = \"exists\" }, not_found => { b = \"not_found\" }, denied => { b = \"denied\" }, io => { b = \"io\" } }\n\
        \x20   fs_write_text(\"probe-d/f.txt\", \"x\")?\n\
        \x20   var c = \"ok\"\n\
        \x20   fs_create_dir(\"probe-d/f.txt\") else |e| match e { exists => { c = \"exists\" }, not_found => { c = \"not_found\" }, denied => { c = \"denied\" }, io => { c = \"io\" } }\n\
        \x20   var d = \"ok\"\n\
        \x20   fs_create_dir(\"probe-d/missing/child\") else |e| match e { exists => { d = \"exists\" }, not_found => { d = \"not_found\" }, denied => { d = \"denied\" }, io => { d = \"io\" } }\n\
        \x20   var e1 = \"ok\"\n\
        \x20   fs_remove_dir(\"probe-d\") else |e| match e { not_found => { e1 = \"not_found\" }, denied => { e1 = \"denied\" }, io => { e1 = \"io\" } }\n\
        \x20   var f = \"ok\"\n\
        \x20   fs_remove_dir(\"probe-d/f.txt\") else |e| match e { not_found => { f = \"not_found\" }, denied => { f = \"denied\" }, io => { f = \"io\" } }\n\
        \x20   var g = \"ok\"\n\
        \x20   fs_remove_dir(\"probe-d/nope\") else |e| match e { not_found => { g = \"not_found\" }, denied => { g = \"denied\" }, io => { g = \"io\" } }\n\
        \x20   fs_remove(\"probe-d/f.txt\")?\n\
        \x20   var h = \"ok\"\n\
        \x20   fs_remove_dir(\"probe-d\") else |e| match e { not_found => { h = \"not_found\" }, denied => { h = \"denied\" }, io => { h = \"io\" } }\n\
        \x20   print(\"{a} {b} {c} {d} | {e1} {f} {g} {h} {fs_is_dir(\"probe-d\")}\")\n\
        \x20   0\n\
        }\n\
        ";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        stdout_of(&output),
        "ok exists exists not_found | io io not_found ok false\n"
    );
}

#[test]
fn the_handles_byte_write_lands_at_the_cursor_and_refuses_a_read_handle() {
    // `fs_write_chunk`: two bytes no text writer could hold (0x80, 0xFF),
    // an empty chunk that writes nothing, and `io` from a read-only handle
    // and from a closed one. wolf 0.2.14, both tiers: `size 2 ro io closed io`.
    let dir = scratch("fs-write-chunk");
    let source = "fn main() -> !int {\n\
        \x20   var raw = List[byte]()\n\
        \x20   (mut raw).push(128 as byte)\n\
        \x20   (mut raw).push(255 as byte)\n\
        \x20   var f = fs_create(\"probe-chunk.bin\")?\n\
        \x20   fs_write_chunk(f, raw)?\n\
        \x20   fs_write_chunk(f, List[byte]())?\n\
        \x20   fs_close(f)?\n\
        \x20   let n = fs_size(\"probe-chunk.bin\")?\n\
        \x20   var r = fs_open(\"probe-chunk.bin\")?\n\
        \x20   var ro = \"ok\"\n\
        \x20   fs_write_chunk(r, raw) else |e| match e {\n\
        \x20       invalid => { ro = \"invalid\" },\n\
        \x20       io => { ro = \"io\" },\n\
        \x20   }\n\
        \x20   fs_close(r)?\n\
        \x20   var closed = \"ok\"\n\
        \x20   fs_write_chunk(r, raw) else |e| match e {\n\
        \x20       invalid => { closed = \"invalid\" },\n\
        \x20       io => { closed = \"io\" },\n\
        \x20   }\n\
        \x20   fs_remove(\"probe-chunk.bin\")?\n\
        \x20   print(\"size {n} ro {ro} closed {closed}\")\n\
        \x20   0\n\
        }\n\
        ";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout_of(&output), "size 2 ro io closed io\n");
}

// unix only: the three rename refusals are `io` on linux and macOS
// (`ENOTEMPTY`, `EISDIR`, `ENOTDIR`); windows' `MoveFileEx` spells them its
// own way, and both lanes take that host's answer together rather than this
// test's string.
#[cfg(unix)]
#[test]
fn a_row_the_call_does_not_declare_never_reaches_a_handler() {
    // The measurement that re-read every fs row: with `fs_rename` declared
    // `{not_found, denied, io}` here, a handler's `cross_device =>` arm was
    // a BINDING and caught a plain `io` — `rename dir>full cross_device`
    // where the compiled lane printed `io`. Likewise `fs_create` under a
    // missing parent raised the undeclared `not_found` into a `_` arm, and
    // `fs_read_dir`'s `utf8 =>` arm bound. The stdout is wolf 0.2.14's on
    // both tiers (the compiler also warns E0802 on the `_` arm, a warning
    // this machine does not emit).
    let dir = scratch("fs-declared-rows");
    let source = "fn main() -> !int {\n\
        \x20   fs_remove_dir_all(\"pr\") else |_| {}\n\
        \x20   fs_create_dir_all(\"pr/full\")?\n\
        \x20   fs_write_text(\"pr/full/x.txt\", \"x\")?\n\
        \x20   fs_create_dir_all(\"pr/empty\")?\n\
        \x20   fs_create_dir_all(\"pr/src\")?\n\
        \x20   fs_write_text(\"pr/file.txt\", \"f\")?\n\
        \x20   var c = \"ok\"\n\
        \x20   let h = fs_create(\"pr/missing/x.txt\") else |e| match e { denied => { c = \"denied\"; 0 }, io => { c = \"io\"; 0 }, _ => { c = \"OTHER\"; 0 } }\n\
        \x20   var r1 = \"ok\"\n\
        \x20   fs_rename(\"pr/src\", \"pr/full\") else |e| match e { not_found => { r1 = \"not_found\" }, denied => { r1 = \"denied\" }, cross_device => { r1 = \"cross_device\" }, exists => { r1 = \"exists\" }, io => { r1 = \"io\" } }\n\
        \x20   var r2 = \"ok\"\n\
        \x20   fs_rename(\"pr/file.txt\", \"pr/empty\") else |e| match e { not_found => { r2 = \"not_found\" }, denied => { r2 = \"denied\" }, cross_device => { r2 = \"cross_device\" }, exists => { r2 = \"exists\" }, io => { r2 = \"io\" } }\n\
        \x20   var r3 = \"ok\"\n\
        \x20   fs_rename(\"pr/empty\", \"pr/file.txt\") else |e| match e { not_found => { r3 = \"not_found\" }, denied => { r3 = \"denied\" }, cross_device => { r3 = \"cross_device\" }, exists => { r3 = \"exists\" }, io => { r3 = \"io\" } }\n\
        \x20   var r4 = \"ok\"\n\
        \x20   fs_rename(\"pr/nope\", \"pr/x\") else |e| match e { not_found => { r4 = \"not_found\" }, denied => { r4 = \"denied\" }, cross_device => { r4 = \"cross_device\" }, exists => { r4 = \"exists\" }, io => { r4 = \"io\" } }\n\
        \x20   var a1 = \"ok\"\n\
        \x20   fs_create_dir_all(\"pr/file.txt/sub\") else |e| match e { denied => { a1 = \"denied\" }, io => { a1 = \"io\" } }\n\
        \x20   var d1 = \"ok\"\n\
        \x20   let ls = fs_read_dir(\"pr/file.txt\") else |e| match e { not_found => { d1 = \"not_found\"; List[str]() }, denied => { d1 = \"denied\"; List[str]() }, utf8 => { d1 = \"utf8\"; List[str]() }, io => { d1 = \"io\"; List[str]() } }\n\
        \x20   fs_remove_dir_all(\"pr\")?\n\
        \x20   print(\"create {c} | rename dir>full {r1} file>dir {r2} dir>file {r3} missing {r4} | all {a1} | readdir-file {d1}\")\n\
        \x20   0\n\
        }\n\
        ";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        stdout_of(&output),
        "create io | rename dir>full io file>dir io dir>file io missing not_found | all io \
         | readdir-file io\n"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_listing_holding_a_non_utf8_name_is_the_utf8_row() {
    // wolf-interp#110 item 2, decided by the row `fs_read_dir` declares on
    // the compiled lane (`{not_found, denied, utf8, io}`): a name no `str`
    // can carry refuses the whole listing with `utf8`, never a silent skip
    // and never `io`. linux only — APFS and NTFS refuse to create the name.
    use std::os::unix::ffi::OsStrExt;
    let dir = scratch("fs-non-utf8-listing");
    std::fs::create_dir_all(dir.join("listing")).expect("listing dir");
    std::fs::write(dir.join("listing").join("fine.txt"), "x").expect("a fine name");
    std::fs::write(
        dir.join("listing")
            .join(std::ffi::OsStr::from_bytes(b"bad-\xff.txt")),
        "x",
    )
    .expect("a non-UTF-8 name");
    let source = "fn main() -> !int {\n\
        \x20   var row = \"ok\"\n\
        \x20   let names = fs_read_dir(\"listing\") else |e| match e {\n\
        \x20       utf8 => { row = \"utf8\"; List[str]() },\n\
        \x20       _ => { row = \"other\"; List[str]() },\n\
        \x20   }\n\
        \x20   print(\"{row} {names.len}\")\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), source);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout_of(&output), "utf8 0\n");
}

#[test]
fn a_refused_path_wins_over_a_payload_the_writer_would_also_refuse() {
    // wolf-interp#110 item 1, the issue's own program: `fs_write_bytes`
    // parsed its payload before it resolved its path, so an element outside
    // the octet answered `invalid` (exit 1) for a path this machine refuses
    // by name. The path decides first now — `unsupported`, exit 4, nothing
    // written — and the same payload under a path it DOES look at is still
    // the declared `invalid` row.
    let dir = scratch("fs-path-before-payload");
    let refused = "fn main() -> !int {\n\
        \x20   var b = List[int]()\n\
        \x20   (mut b).push(999)\n\
        \x20   fs_write_bytes(\"../is50-should-refuse.bin\", b)?\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), refused);
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    assert!(!dir.join("../is50-should-refuse.bin").exists());
    let looked_at = "fn main() -> !int {\n\
        \x20   var b = List[int]()\n\
        \x20   (mut b).push(999)\n\
        \x20   fs_write_bytes(\"ok.bin\", b) else |e| match e {\n\
        \x20       invalid => print(\"invalid\"),\n\
        \x20       _ => print(\"other\"),\n\
        \x20   }\n\
        \x20   0\n\
        }\n";
    let output = run_program(dir.as_path(), looked_at);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(stdout_of(&output), "invalid\n");
    assert!(!dir.join("ok.bin").exists());
}
