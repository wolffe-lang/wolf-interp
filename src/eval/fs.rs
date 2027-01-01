//! The wolf-lang `5be3dd2` and wolf-lang `17ba766` file family over REAL files — `[os.fs]`, `spec/11-os.md` §6
//! (#109).
//!
//! # Why this module exists at all
//!
//! Every release before 0.1.36 declined this whole tier by name: "this
//! machine has no filesystem by design". That posture was not laziness — it
//! read `[proto.cmp.defined-divergence]` as ruling the host's filesystem out
//! of the comparison surface — but it meant file input and output were never
//! going to be possible in the reference implementation, and that reading
//! was overruled: **build the tier.** Real files, no mocks.
//!
//! What the old posture got right survives here as the *containment* rule
//! below: this machine writes under its own working directory and nowhere
//! else. What it got wrong was the conclusion that a filesystem tier cannot
//! be compared at all. It can, and the corpus proves it, because the corpus's
//! own fs witnesses are written to be idempotent and to print RELATIONS
//! ("same_size", "kind", "cleaned") rather than host values.
//!
//! # Independence, stated where it lives
//!
//! Written from `spec/11-os.md` §6 (`[os.fs.open]` and `[os.fs.fstat]` in
//! full), from the five witness headers under `corpus/fs/`, and from
//! empirical probes of `wolf 0.2.12` at this very pin (`a7f517e`) — the route
//! [`super::os`] took for the process trio. **Never `wolf_rt::fs`.** §6 says
//! outright that the rest of the family "is specified by its witnesses under
//! `corpus/fs/` and by `wolf_rt::fs`'s per-call rows"; the second of those is
//! a door this repository does not open, so the witnesses and the observable
//! behaviour of the compiled lane are the whole source.
//!
//! The rows probed rather than guessed, each one a call this file makes:
//!
//! - a read past end-of-file is **`eof`** — no corpus witness reads twice, so
//!   this row is invisible to the census and is pinned by unit tests instead.
//!   `[os.fs.open]`'s mode-5 prose names it ("whose read is `eof` where no
//!   writer exists"), which is the clause that makes it more than a probe.
//! - `fs_read_text` over bytes that are not UTF-8 is **`utf8`**, never a
//!   trap and never a lossy string (`corpus/fs/bytes_dirs.lu` witnesses the
//!   refusal but takes the tag with `_`).
//! - a **directory** read as text is `io`; a directory handed to
//!   `fs_remove` is whatever the host's `unlink` says, which is `denied` on
//!   macOS (EPERM) and `io` on linux (EISDIR). Both lanes are std-backed, so
//!   they take that host split together rather than diverging over it.
//! - a mode outside the set is `invalid` **before the filesystem is
//!   touched**: `fs_open_mode("target/no-such-dir/x", 6)` is `invalid`, not
//!   `not_found` (probed).
//! - an append handle (mode 2) is not readable — `io` (probed); a
//!   create-new handle (mode 4) is.
//!
//! # Containment
//!
//! A path that RESOLVES outside the working directory — `..` applied and
//! symlinks followed, the way the host walks it — is refused **BY NAME**
//! (`unsupported`), never by a row: a row would be a lie about the host.
//! This is [`super::net::socket_path`]'s posture too, and it costs nothing
//! the corpus asks for: every witness writes under `target/`. The compiled
//! lane does NOT contain paths this way (probed: `wolf` will happily write
//! `/tmp/x`), so this is a stated, named narrowing of the surface and not an
//! accident. It is deliberate: the corpus walk, the differ, the explorer and
//! the fuzzer all run corpus programs in-process, and a fuzzed absolute path
//! is the one bug in this repository that could damage the machine it runs
//! on.
//!
//! wolf-lang#365 asked the clause to rule on the domain, and it has:
//! `[os.fs.path.domain]` (wolf-lang#386, ruled 2026-09-24) makes the domain
//! every path the host allows and lets an implementation that serves less
//! decline the rest by name — "the boundary it declines at is resolved, not
//! lexical". Until #139 the check here was lexical (any `..`, any absolute
//! path), which refused `target/sub/../x` although it never leaves the tree
//! and served a link that does; [`resolves_inside`] is the resolved check.

use std::fs::{File, Metadata, OpenOptions};
use std::io::{Read, Seek as _, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::diag::Span;

use super::rules::Rule;
use super::value::{ElemTy, IntTy, Value};
use super::{Machine, Signal};

/// Whether this PROCESS observes its program in its own working directory —
/// `lupin conform-run`'s door (#139).
///
/// `[os.fs.path]`: "a relative path resolves against the process's working
/// directory, on every tier". An observation embedded in a walk (the corpus
/// harness, `diff-run`, the export, the explorer, the fuzzer, every test
/// that observes in-process) runs many programs in one process and keeps
/// #109's private root, which is what stops them interfering. The
/// `conform-run` CLI observes ONE program per process, like the compiler's
/// `conform-run`, and until #139 it took the private root too — so a program
/// reading a file its harness had put in the cwd, or writing through a link
/// its setup had made there, answered `not_found`: a row about a directory
/// the program was never run in. wolf-lang#453's `fs_path_symlink_in` witness is that
/// row, and it was never about symlinks (`lupin run` served it at 0.1.38).
static PROCESS_CWD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Make every machine this process builds observe in the process's cwd.
/// Called once, by `lupin conform-run`, before it observes.
pub(crate) fn serve_the_process_cwd() {
    PROCESS_CWD.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// See [`PROCESS_CWD`].
pub(crate) fn process_cwd() -> bool {
    PROCESS_CWD.load(std::sync::atomic::Ordering::Relaxed)
}

/// A row tag, ready for the builtin's `error(tag)`.
pub(crate) type Row = &'static str;

/// What an fs call answers when it does not answer a value.
#[derive(Debug)]
pub(crate) enum FsErr {
    /// A row tag (`not_found`, `denied`, `exists`, `invalid`, `eof`,
    /// `utf8`, `io`).
    Row(Row),
    /// Outside the surface this machine serves: refused by name, never
    /// guessed and never dressed up as a row.
    Outside(String),
}

impl From<Row> for FsErr {
    fn from(tag: Row) -> Self {
        FsErr::Row(tag)
    }
}

pub(crate) type FsResult<T> = Result<T, FsErr>;

/// The open files this run holds, by handle. A closed file leaves its slot
/// (`None`) so the handle stays spent — handles are never reused, and a
/// forged one is `io`. The same shape as [`super::os::ChildTable`] and
/// `net::NetTable`, for the same reason: `corpus/fs/fstat.lu` pins both
/// `closed_is_io` and `forged_is_io`.
#[derive(Default)]
pub(crate) struct FsTable {
    slots: Vec<Option<File>>,
    /// The private working directory an OBSERVED program's paths resolve
    /// against. See [`FsTable::observation_root`]. `None` until first use,
    /// and never used at all by a live `lupin run`.
    root: Option<PathBuf>,
    /// #213 (`[os.fs.chdir]`): the program's working directory once it has
    /// moved it, canonical and absolute — `None` until the first
    /// `os_chdir`. It is this machine's, never the process's: the process
    /// runs many programs at once (the root's own reason), and the served
    /// tree stays the root, so a directory change cannot carry a program
    /// out of it.
    cwd: Option<PathBuf>,
}

/// Removes the private root when the observation ends. Best effort: a
/// directory this machine could not clean is a stale temp directory, never a
/// failed run.
impl Drop for FsTable {
    fn drop(&mut self) {
        // The handles FIRST: a `Drop` body runs before the struct's fields
        // are dropped, so the open `File`s would still be open here — and
        // windows refuses to delete a file anything holds open, which would
        // leak the whole directory on one host and not the others.
        self.slots.clear();
        if let Some(root) = self.root.take() {
            let _ = std::fs::remove_dir_all(root);
        }
    }
}

impl FsTable {
    /// The working directory an OBSERVED program's relative paths resolve
    /// against: a private, empty project root, made once per observation.
    ///
    /// # Why an observed program does not share the process's cwd
    ///
    /// This machine runs many programs at once and by design: several test
    /// harnesses walk the whole corpus, `cargo test` runs test binaries in
    /// parallel, and `export::export` runs a full walk inside any of them.
    /// Once programs write REAL files, a shared cwd makes them interfere —
    /// measured, before this existed: `fs/fstat.lu` read `size=0` off a file
    /// another thread had just truncated, two concurrent exports appended to
    /// one `log.txt` twice (`log=one|one|twotwo size=14`), and a bundle's
    /// sha256 stopped being reproducible.
    ///
    /// Ordering the runs was tried first and is the wrong answer: one
    /// advisory lock per program serialises correctly, but
    /// `memory/byte_producers_ledger.lu` takes **74 seconds** in a debug
    /// build, and serialising it across every walker would have added
    /// something like twenty minutes to a CI run that is already three hours.
    /// A private directory removes the contention instead of scheduling it —
    /// no waiting, no lock files, and the oracle is reproducible BY
    /// CONSTRUCTION rather than by everyone remembering to take a lock.
    ///
    /// # Why it has a `target/`
    ///
    /// Every fs witness writes under `target/`, and most write there without
    /// creating it (`corpus/fs/roundtrip.lu`'s
    /// `fs_write_text("target/s38-fs-roundtrip.tmp", …)`), because both lanes
    /// run from a project root where `target/` is the build directory. So the
    /// private root is given the one directory that makes it a project root.
    /// The files are real, the syscalls are real and the rows are the host's;
    /// only the DIRECTORY they happen in is this embedding's choice, which is
    /// the same choice a shell makes by `cd`-ing somewhere before running a
    /// program.
    ///
    /// A live `lupin run` never comes here: a user's program writes in the
    /// user's own directory, exactly as `wolf run` does.
    fn observation_root(&mut self) -> Result<&Path, Row> {
        if self.root.is_none() {
            let parent = std::env::temp_dir();
            // One fixed-size leaf directly under temp_dir: canonicalizing
            // Darwin's /var adds /private, and the old nested pid/serial
            // name exhausted sockaddr_un's 103-byte pathname payload.
            // With a 56-byte canonical temp directory this 12-byte leaf
            // leaves room even for the 33-byte full-width-pid coherence probe.
            //
            // The 60-bit name is real OS entropy, never a clock or a
            // seeded program's stream. Lowercase base32 preserves all its
            // bits in twelve bytes, also on case-insensitive filesystems.
            // create_dir exclusively claims the leaf: a pre-planted file
            // or symlink is a collision, never a redirection. Record it
            // before canonicalization/target creation so Drop cleans up
            // even if either later operation fails.
            const DIGITS: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
            for _ in 0..32 {
                let mut random = [0; 8];
                getrandom::getrandom(&mut random).map_err(|_| "io")?;
                let mut bits = u64::from_le_bytes(random);
                let mut leaf = String::with_capacity(12);
                // Only the low 60 bits are used: twelve base32 digits.
                for _ in 0..12 {
                    leaf.push(char::from(DIGITS[(bits & 31) as usize]));
                    bits >>= 5;
                }
                let root = parent.join(leaf);
                match std::fs::create_dir(&root) {
                    Ok(()) => {
                        // Recorded BEFORE `target/` is made, so a failure
                        // there still leaves `Drop` something to remove
                        // rather than leaking a half-built directory.
                        self.root = Some(root.clone());
                        // `os_cwd` must use the same identity before and
                        // after `os_chdir`: Darwin's temp directory may
                        // contain symlinks, and Windows may return an 8.3
                        // alias (RUNNER~1) that a component walk cannot
                        // expand. Canonicalize once, before exposing it;
                        // keep the recorded leaf for cleanup on failure.
                        let root = plain_path(std::fs::canonicalize(root).map_err(|_| "io")?);
                        self.root = Some(root.clone());
                        std::fs::create_dir(root.join("target")).map_err(|_| "io")?;
                        return Ok(self.root.as_deref().expect("just set"));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(_) => return Err("io"),
                }
            }
            // Every candidate name was taken: the host, not this machine.
            return Err("io");
        }
        Ok(self.root.as_deref().expect("set on a previous call"))
    }

    /// The observation root itself, made if it does not exist yet — the
    /// directory, with no trailing separator.
    pub(crate) fn observation_root_path(&mut self) -> Result<PathBuf, Row> {
        self.observation_root().map(Path::to_path_buf)
    }

    /// Resolve one contained relative path against the observation root, or
    /// hand it back unchanged for a live run.
    pub(crate) fn resolve(&mut self, relative: &Path, live: bool) -> Result<PathBuf, Row> {
        if live {
            return Ok(relative.to_path_buf());
        }
        Ok(self.observation_root()?.join(relative))
    }

    /// Mint a handle. The first is [`FIRST_HANDLE`] (3): `0`, `1` and `2`
    /// are the process's standard streams (`[os.fs.std]`, wolf-lang#424),
    /// never a file's handle, and every negative is `io` for free. (Until
    /// #171 the first handle was 1 here and 0 on the compiled lane; the
    /// clause makes both 3.)
    fn mint(&mut self, file: File) -> i128 {
        self.slots.push(Some(file));
        (self.slots.len() - 1 + FIRST_HANDLE) as i128
    }

    fn slot(&mut self, handle: i128) -> Result<&mut Option<File>, Row> {
        let index = usize::try_from(handle)
            .ok()
            .and_then(|h| h.checked_sub(FIRST_HANDLE))
            .ok_or("io")?;
        self.slots.get_mut(index).ok_or("io")
    }

    /// The file a handle-only call (`fs_fstat`, `fs_seek`, `fs_tell`,
    /// `fs_read_at`) acts on: for `0`, `1` and `2` the process's standard
    /// stream, duplicated for this one call ([`std_stream`]); a table slot
    /// otherwise. A closed or forged handle is `io`.
    ///
    /// **windows declines the standard streams by name.** What a handle IS
    /// there is `GetFileType`'s answer, and this crate admits no `unsafe` to
    /// call it; the metadata std reads instead calls an anonymous pipe a
    /// regular file whose size is the bytes waiting in it (measured on the
    /// runner, wolf-lang CI run 37062798818), so answering from it would be a
    /// wrong `kind` and a seek that "succeeds" on a pipe. `[os.fs.std]` names
    /// the decline. A handle an open made is a disk file there (containment
    /// refuses every device and pipe name), so it is served.
    fn handle_file(&mut self, handle: i128) -> Result<HandleFile<'_>, FsErr> {
        if (0..FIRST_HANDLE as i128).contains(&handle) {
            if cfg!(windows) {
                return Err(FsErr::Outside(format!(
                    "descriptor {handle} is a standard stream; on windows what it IS is \
                     `GetFileType`'s answer, which this machine (no `unsafe`) cannot ask, \
                     so the call is declined rather than answered from metadata that calls \
                     a pipe a file ([os.fs.std])"
                )));
            }
            return std_stream(handle)
                .map(HandleFile::Std)
                .ok_or(FsErr::Row("io"));
        }
        self.file(handle).map(HandleFile::Table).map_err(FsErr::Row)
    }

    fn file(&mut self, handle: i128) -> Result<&mut File, Row> {
        self.slot(handle)?.as_mut().ok_or("io")
    }

    /// `fs_open`/`fs_create`/`fs_open_mode`: ONE call under three spellings
    /// (`[os.fs.open]`).
    pub(crate) fn open(&mut self, path: &Path, mode: i128) -> FsResult<i128> {
        // The mode is decided BEFORE the filesystem is touched, so a bad
        // mode is never a half-done open. The clause is explicit about it.
        let options = open_options(mode)?;
        let file = options.open(path).map_err(|e| open_row(e, mode))?;
        Ok(self.mint(file))
    }

    /// #236 (`[os.fs.create.mode]`): `fs_open_perm(path, open, mode)` — the
    /// open, with the permission bits a creation uses (less the umask, the
    /// host's doing). The open mode is judged by [`open_options`] and the
    /// bits by the caller, both before this is reached.
    #[cfg(unix)]
    pub(crate) fn open_perm(&mut self, path: &Path, open: i128, mode: u32) -> FsResult<i128> {
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut options = open_options(open)?;
        let file = options
            .mode(mode)
            .open(path)
            .map_err(|e| open_row(e, open))?;
        Ok(self.mint(file))
    }

    /// #321: chmod the held file, never a reconstructed name.
    #[cfg(unix)]
    fn set_mode_fd(&mut self, handle: i128, mode: u32) -> FsResult<()> {
        use std::os::unix::fs::PermissionsExt as _;
        let file = self.handle_file(handle)?;
        file.set_permissions(std::fs::Permissions::from_mode(mode))
            .map_err(|e| {
                note_host_error(&e);
                FsErr::Row(if e.kind() == std::io::ErrorKind::PermissionDenied {
                    "denied"
                } else {
                    "io"
                })
            })
    }

    #[cfg(not(unix))]
    fn set_mode_fd(&mut self, _handle: i128, _mode: u32) -> FsResult<()> {
        Err(FsErr::Row("unsupported"))
    }

    /// #236 (`[os.fs.truncate]`): `fs_truncate(fd, len)` — the file behind
    /// the handle becomes exactly `len` bytes; the offset does not move.
    /// A negative length is `invalid` before the handle is looked at; every
    /// host refusal is `io` ([`io_row`], which notes the host's number).
    pub(crate) fn truncate(&mut self, handle: i128, len: i128) -> FsResult<()> {
        let Ok(len) = u64::try_from(len) else {
            return Err(FsErr::Row("invalid"));
        };
        let file = self.handle_file(handle)?;
        file.set_len(len).map_err(io_row)
    }

    /// #244 (`[os.fs.owner]`): `fs_set_owner_fd(fd, uid, gid)` — `fchown`
    /// on the file behind the handle, 0, 1 and 2 the standard streams. The
    /// host comes before the handle (windows: `unsupported`, by name).
    #[cfg(unix)]
    pub(crate) fn set_owner(
        &mut self,
        handle: i128,
        uid: Option<u32>,
        gid: Option<u32>,
    ) -> FsResult<()> {
        let file = self.handle_file(handle)?;
        std::os::unix::fs::fchown(&*file, uid, gid).map_err(|e| owner_row(&e))
    }

    #[cfg(not(unix))]
    pub(crate) fn set_owner(
        &mut self,
        _handle: i128,
        _uid: Option<u32>,
        _gid: Option<u32>,
    ) -> FsResult<()> {
        Err(FsErr::Row("unsupported"))
    }

    /// `fs_read(fd, n) -> str`: up to `n` bytes, decoded. `eof` at the end,
    /// `utf8` for bytes that are not text.
    pub(crate) fn read_text(&mut self, handle: i128, want: i128) -> FsResult<String> {
        let bytes = self.read_bytes(handle, want)?;
        String::from_utf8(bytes).map_err(|_| FsErr::Row("utf8"))
    }

    /// `fs_read_chunk(fd, n) -> List[byte]`: the byte twin of [`Self::read_text`].
    /// `0`, `1` and `2` read the standard stream itself (`[os.fs.std]`, #211,
    /// wolf-lang#405) through a duplicate, so the offset is the one the
    /// process shares with whoever started it.
    pub(crate) fn read_bytes(&mut self, handle: i128, want: i128) -> FsResult<Vec<u8>> {
        let mut std_file;
        let file: &mut File = if (0..FIRST_HANDLE as i128).contains(&handle) {
            std_file = std_stream(handle).ok_or(FsErr::Row("io"))?;
            &mut std_file
        } else {
            self.file(handle)?
        };
        // A zero-length read is the empty answer and never touches the file:
        // asking the host for zero bytes would forge `eof` (probed — the
        // compiled lane answers `""` here, at end of file or not).
        if want <= 0 {
            return Ok(Vec::new());
        }
        let want = usize::try_from(want).unwrap_or(usize::MAX).min(READ_CAP);
        let mut buf = vec![0u8; want];
        // A signal that lands mid-read is `Interrupted`, and it is not a
        // failure of the read: `write_all` retries it internally and a bare
        // `read` does not, so without this loop an EINTR became a spurious
        // `io` row (wolf-interp#110 item 3).
        let got = read_retrying(file, &mut buf).map_err(io_row)?;
        if got == 0 {
            // Wanted bytes, got none: the `eof` row.
            return Err(FsErr::Row("eof"));
        }
        buf.truncate(got);
        Ok(buf)
    }

    /// `fs_write(fd, text)`: the handle's own write, at the handle's cursor.
    pub(crate) fn write(&mut self, handle: i128, text: &str) -> FsResult<()> {
        self.write_bytes(handle, text.as_bytes())
    }

    /// `fs_write_chunk(fd, bytes)`: [`Self::write`]'s byte twin, at the
    /// handle's cursor (wolf-interp#112). A read-only, closed or forged handle
    /// is `io` (probed on wolf 0.2.14, both tiers).
    ///
    /// A standard stream (#211, `[os.fs.std]`) is written through a duplicate
    /// here; `Machine::fs_call` routes `1` and `2` to the machine's capture
    /// before they reach this table, so only `0` arrives.
    pub(crate) fn write_bytes(&mut self, handle: i128, bytes: &[u8]) -> FsResult<()> {
        if (0..FIRST_HANDLE as i128).contains(&handle) {
            let mut file = std_stream(handle).ok_or(FsErr::Row("io"))?;
            return file.write_all(bytes).map_err(io_row);
        }
        let file = self.file(handle)?;
        file.write_all(bytes).map_err(io_row)
    }

    /// `[os.fs.copy]`: retain the exact accepted prefix on failure. The
    /// caller rewinds only the unread-by-the-sink suffix, not a short write
    /// the sink already took. Ordinary writes keep their write-all contract.
    fn copy_write(&mut self, handle: i128, bytes: &[u8]) -> (usize, FsResult<()>) {
        if (0..FIRST_HANDLE as i128).contains(&handle) {
            return match std_stream(handle) {
                Some(mut file) => counted_write(&mut file, bytes),
                None => (0, Err(FsErr::Row("io"))),
            };
        }
        match self.file(handle) {
            Ok(file) => counted_write(file, bytes),
            Err(row) => (0, Err(FsErr::Row(row))),
        }
    }

    /// Is `handle` a live handle, or one of the three standard streams? The
    /// copy checks both sides before it moves a byte (`[os.fs.copy]`).
    pub(crate) fn names_a_stream(&mut self, handle: i128) -> bool {
        (0..FIRST_HANDLE as i128).contains(&handle) || self.file(handle).is_ok()
    }

    /// wolf-lang#804 (`[os.fs.sync]`, wolf-lang#796; wolf-interp#268): `fs_sync(fd)` —
    /// the bytes and the metadata behind a handle on the disk, through
    /// `File::sync_all` (`fsync(2)` on linux, `F_FULLFSYNC` on macOS,
    /// `FlushFileBuffers` on windows: the calls the clause names). 0..2 are
    /// the standard streams, synced through a duplicate ([`std_stream`]);
    /// windows declines them by name, as every handle-only call does there.
    /// A closed or forged handle is `io` with no host number, and a host
    /// refusal (a pipe) `io` with its.
    pub(crate) fn sync(&mut self, handle: i128) -> FsResult<()> {
        let file = self.handle_file(handle)?;
        file.sync_all().map_err(io_row)
    }

    /// `fs_fstat(fd) -> [kind, size, modified_ms]` (`[os.fs.fstat]`): ONE
    /// metadata read on the handle the open returned — or, for `0`, `1` and
    /// `2`, on the standard stream (`[os.fs.std]`, wolf-lang#424).
    pub(crate) fn fstat(&mut self, handle: i128) -> FsResult<[i128; 3]> {
        let file = self.handle_file(handle)?;
        let meta = file.metadata().map_err(io_row)?;
        Ok([kind_of(&meta), size_of(&meta)?, modified_ms(&meta)?])
    }

    /// Full metadata from the held file, never its current pathname.
    pub(crate) fn fstat_record(&mut self, handle: i128) -> FsResult<Vec<i128>> {
        let file = self.handle_file(handle)?;
        let meta = file.metadata().map_err(io_row)?;
        Ok(stat_record(&meta)?)
    }

    /// `fs_seek(fd, off, whence) -> int` (`[os.fs.seek]`): move the offset,
    /// answer the new one from the start. The handle first (`io`), then the
    /// whence (outside {0, 1, 2} is `invalid`, before the host), then the
    /// host: `ESPIPE` is `unseekable`, a result below zero `invalid`.
    pub(crate) fn seek(&mut self, handle: i128, off: i128, whence: i128) -> FsResult<i128> {
        let file = self.handle_file(handle)?;
        let off = i64::try_from(off).map_err(|_| "invalid")?;
        let to = match whence {
            0 => SeekFrom::Start(u64::try_from(off).map_err(|_| "invalid")?),
            1 => SeekFrom::Current(off),
            2 => SeekFrom::End(off),
            _ => return Err(FsErr::Row("invalid")),
        };
        windows_unseekable(&file)?;
        #[cfg(windows)]
        {
            // `ERROR_NEGATIVE_SEEK`'s mapping is not pinned by std, so the
            // one refusal the clause names is decided here.
            let base = match to {
                SeekFrom::Start(_) => 0,
                SeekFrom::Current(_) => i128::from((&*file).stream_position().map_err(io_row)?),
                SeekFrom::End(_) => i128::from(file.metadata().map_err(io_row)?.len()),
            };
            if let SeekFrom::Current(o) | SeekFrom::End(o) = to
                && base + i128::from(o) < 0
            {
                return Err(FsErr::Row("invalid"));
            }
        }
        let at = (&*file).seek(to).map_err(seek_row)?;
        Ok(in_int_domain(i128::from(at))?)
    }

    /// `fs_tell(fd) -> int` (`[os.fs.tell]`): the offset, unmoved. The rows
    /// are the seek's less `invalid`.
    pub(crate) fn tell(&mut self, handle: i128) -> FsResult<i128> {
        let file = self.handle_file(handle)?;
        windows_unseekable(&file)?;
        let at = (&*file).stream_position().map_err(|e| {
            note_host_error(&e);
            if e.kind() == std::io::ErrorKind::NotSeekable {
                FsErr::Row("unseekable")
            } else {
                FsErr::Row("io")
            }
        })?;
        Ok(in_int_domain(i128::from(at))?)
    }

    /// `fs_read_at(fd, off, max) -> List[byte]` (`[os.fs.read_at]`): the
    /// chunk read at an offset, the cursor untouched. The order is the
    /// family's: the handle, the offset (below zero `invalid`), `max` (at or
    /// below zero the empty list, before the host), the cap, and zero bytes
    /// at a positive `max` is `eof`.
    pub(crate) fn read_at(&mut self, handle: i128, off: i128, want: i128) -> FsResult<Vec<u8>> {
        let file = self.handle_file(handle)?;
        let off = u64::try_from(off).map_err(|_| "invalid")?;
        if want <= 0 {
            return Ok(Vec::new());
        }
        windows_unseekable(&file)?;
        let want = usize::try_from(want).unwrap_or(usize::MAX).min(READ_CAP);
        let mut buf = vec![0u8; want];
        let got = positional_read(&file, &mut buf, off).map_err(|e| {
            note_host_error(&e);
            if e.kind() == std::io::ErrorKind::NotSeekable {
                FsErr::Row("unseekable")
            } else {
                FsErr::Row("io")
            }
        })?;
        if got == 0 {
            return Err(FsErr::Row("eof"));
        }
        buf.truncate(got);
        Ok(buf)
    }

    /// `fs_close(fd)`: the slot is spent, never reused. A second close is
    /// `io`, the family's rule for a handle nobody holds.
    pub(crate) fn close(&mut self, handle: i128) -> FsResult<()> {
        let slot = self.slot(handle)?;
        if slot.take().is_none() {
            return Err(FsErr::Row("io"));
        }
        Ok(())
    }

    /// #213 (`[os.proc.pipe]`): a new pipe's read and write ends, as two
    /// handles of this table (both close-on-exec — std makes them so).
    pub(crate) fn pipe(&mut self) -> FsResult<(i128, i128)> {
        let (reader, writer) = std::io::pipe().map_err(|_| FsErr::Row("io"))?;
        #[cfg(unix)]
        let (r, w) = (
            File::from(std::os::fd::OwnedFd::from(reader)),
            File::from(std::os::fd::OwnedFd::from(writer)),
        );
        #[cfg(windows)]
        let (r, w) = (
            File::from(std::os::windows::io::OwnedHandle::from(reader)),
            File::from(std::os::windows::io::OwnedHandle::from(writer)),
        );
        Ok((self.mint(r), self.mint(w)))
    }

    /// #213 (`[os.proc.fds]`): an owned duplicate of the file a handle
    /// names — for 0, 1 and 2 the process's standard stream — for a child
    /// to receive. `None` is a closed or forged handle (`io`).
    pub(crate) fn duplicate(&mut self, handle: i128) -> Option<File> {
        if (0..FIRST_HANDLE as i128).contains(&handle) {
            return std_stream(handle);
        }
        self.file(handle).ok()?.try_clone().ok()
    }

    /// #213 (`[os.fs.isatty]`): whether a handle names a terminal. 0..2 ask
    /// the process's own streams (std answers that on every host, windows
    /// included); 3 and up the table. `None` is a closed or forged handle.
    pub(crate) fn is_terminal(&mut self, handle: i128) -> Option<bool> {
        use std::io::IsTerminal as _;
        match handle {
            0 => Some(std::io::stdin().is_terminal()),
            1 => Some(std::io::stdout().is_terminal()),
            2 => Some(std::io::stderr().is_terminal()),
            _ => self.file(handle).ok().map(|f| f.is_terminal()),
        }
    }

    /// #213 (`[os.fs.chdir]`): the moved working directory, if any.
    pub(crate) fn moved_cwd(&self) -> Option<PathBuf> {
        self.cwd.clone()
    }

    /// #213: move the working directory to `dir`, already resolved,
    /// contained and canonical.
    pub(crate) fn set_cwd(&mut self, dir: PathBuf) {
        self.cwd = Some(dir);
    }
}

/// One `read`, retried while the host reports `Interrupted` and never
/// otherwise — the loop `write_all` already carries for the other direction.
fn read_retrying(reader: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    loop {
        match reader.read(buf) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

/// A counted write-all: EINTR is retried, a zero write is `io`, and an
/// error carries the prefix already accepted by the sink.
fn counted_write(writer: &mut impl Write, bytes: &[u8]) -> (usize, FsResult<()>) {
    let mut written = 0;
    while written < bytes.len() {
        match writer.write(&bytes[written..]) {
            Ok(0) => return (written, Err(io_row(std::io::ErrorKind::WriteZero.into()))),
            Ok(n) => written += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return (written, Err(io_row(e))),
        }
    }
    (written, Ok(()))
}

/// The first handle an open answers (`[os.fs.std]`): `0`, `1` and `2` are the
/// standard streams.
const FIRST_HANDLE: usize = 3;

thread_local! {
    /// #211 (wolf-lang#407, `[os.fs.error]`): the host's number for the fs
    /// call in flight. `Machine::fs_call` clears it on entry and copies it
    /// into the task's word on the way out; the row mappers
    /// ([`open_row`], [`io_row`], [`path_row`], [`seek_row`]) set it when the
    /// host refuses. One call runs start to finish on one thread, so the
    /// transport cannot carry one task's number into another's word.
    static HOST_ERROR: std::cell::Cell<i128> = const { std::cell::Cell::new(0) };
}

/// `[os.fs.access]`'s host call: `access(2)` through nix's safe wrapper.
/// `denied` is the host's refusal (`EACCES`, `EPERM`, `EROFS`, `ETXTBSY`),
/// `not_found` a missing name (a dangling link included), anything else
/// `io`, each with the host's number noted for `os_error()`.
#[cfg(unix)]
fn access_call(path: &Path, mode: i128) -> FsResult<()> {
    use nix::unistd::AccessFlags;
    let bits = u8::try_from(mode).unwrap_or(0);
    let mut flags = AccessFlags::F_OK;
    if bits & 4 != 0 {
        flags |= AccessFlags::R_OK;
    }
    if bits & 2 != 0 {
        flags |= AccessFlags::W_OK;
    }
    if bits & 1 != 0 {
        flags |= AccessFlags::X_OK;
    }
    match nix::unistd::access(path, flags) {
        Ok(()) => Ok(()),
        Err(errno) => {
            let error = std::io::Error::from_raw_os_error(errno as i32);
            note_host_error(&error);
            Err(FsErr::Row(match errno {
                nix::errno::Errno::EACCES
                | nix::errno::Errno::EPERM
                | nix::errno::Errno::EROFS
                | nix::errno::Errno::ETXTBSY => "denied",
                nix::errno::Errno::ENOENT => "not_found",
                _ => "io",
            }))
        }
    }
}

/// Windows has no `access(2)`: its permission is an access-control list the
/// three bits do not describe, so the call is `unsupported` by name.
#[cfg(not(unix))]
fn access_call(_path: &Path, _mode: i128) -> FsResult<()> {
    Err(FsErr::Row("unsupported"))
}

/// Note the host's number for `error` (0 when std built the error itself).
fn note_host_error(error: &std::io::Error) {
    HOST_ERROR.with(|c| c.set(error.raw_os_error().map_or(0, i128::from)));
}

/// `os_error_text(code)` (`[os.fs.error]`): the host's words for a number as
/// the Rust standard library renders them, without its ` (os error N)`
/// suffix — the compiler's runtime's answer, word for word — and `""` for a
/// code at or below zero or outside the host's `i32`.
pub(crate) fn host_error_text(code: i128) -> String {
    let Some(n) = i32::try_from(code).ok().filter(|n| *n > 0) else {
        return String::new();
    };
    let full = std::io::Error::from_raw_os_error(n).to_string();
    let suffix = format!(" (os error {n})");
    full.strip_suffix(&suffix)
        .unwrap_or(&full)
        .trim_end()
        .to_string()
}

/// The file a handle-only call reads through: a standard stream duplicated
/// for the call, or a slot of the table.
enum HandleFile<'a> {
    Std(File),
    Table(&'a mut File),
}

impl std::ops::Deref for HandleFile<'_> {
    type Target = File;
    fn deref(&self) -> &File {
        match self {
            HandleFile::Std(f) => f,
            HandleFile::Table(f) => f,
        }
    }
}

/// Descriptor `0`, `1` or `2` — the process's standard stream — duplicated
/// (`dup`; `DuplicateHandle`) with no `unsafe`: the duplicate shares the
/// stream's offset, so a seek through it is a seek of the stream, and
/// dropping it closes only the duplicate. `None` is a stream the process
/// does not have, or one that is closed (`io`).
fn std_stream(handle: i128) -> Option<File> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd as _;
        let owned = match handle {
            0 => std::io::stdin().as_fd().try_clone_to_owned(),
            1 => std::io::stdout().as_fd().try_clone_to_owned(),
            2 => std::io::stderr().as_fd().try_clone_to_owned(),
            _ => return None,
        };
        owned.ok().map(File::from)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle as _;
        let owned = match handle {
            0 => std::io::stdin().as_handle().try_clone_to_owned(),
            1 => std::io::stdout().as_handle().try_clone_to_owned(),
            2 => std::io::stderr().as_handle().try_clone_to_owned(),
            _ => return None,
        };
        owned.ok().map(File::from)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = handle;
        None
    }
}

/// A failed seek's row: `ESPIPE` is `unseekable`, an offset the host refuses
/// as out of range (`EINVAL`, a result below zero) is `invalid`, the rest
/// `io` — the handle calls' posture ([`io_row`]).
fn seek_row(error: std::io::Error) -> FsErr {
    note_host_error(&error);
    FsErr::Row(match error.kind() {
        std::io::ErrorKind::NotSeekable => "unseekable",
        std::io::ErrorKind::InvalidInput => "invalid",
        _ => "io",
    })
}

/// windows has no `ESPIPE` on this path — a pipe or console handle's file
/// pointer is undefined rather than refused — so the offset calls ask first:
/// anything whose metadata is not a regular file is `unseekable`, by name
/// (`[os.fs.seek]`). unix asks the host and maps its `ESPIPE`.
fn windows_unseekable(file: &File) -> Result<(), FsErr> {
    #[cfg(windows)]
    {
        if !file.metadata().is_ok_and(|m| m.is_file()) {
            return Err(FsErr::Row("unseekable"));
        }
    }
    let _ = file;
    Ok(())
}

/// One positional read at `off`, the cursor untouched: `pread` on unix; on
/// windows `seek_read` moves the file pointer, so it is put back. An
/// interrupted read is retried, never an `io`.
fn positional_read(file: &File, buf: &mut [u8], off: u64) -> std::io::Result<usize> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt as _;
        loop {
            match file.read_at(buf, off) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                other => return other,
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt as _;
        let mut cursor = file;
        let at = cursor.stream_position()?;
        let got = file.seek_read(buf, off);
        cursor.seek(SeekFrom::Start(at))?;
        got
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (file, buf, off);
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
}

/// The largest single read this machine serves, mirroring the net tier's cap.
/// A read is short by contract (`fs_read` answers what is there), so a cap
/// costs a caller nothing but a second call.
const READ_CAP: usize = 1 << 20;

/// `[os.fs.open]`'s mode SET, and nothing outside it.
///
/// | mode | meaning |
/// |---|---|
/// | 0 | read |
/// | 1 | write (create, truncate) |
/// | 2 | append (create) |
/// | 3 | read-write (create, no truncate) |
/// | 4 | create-new (exclusive) |
/// | 5 | read, non-blocking |
///
/// Mode 2 is deliberately NOT readable and mode 4 is: probed on the compiled
/// lane at this pin, and the reason a shared helper spells each mode out
/// rather than folding them together.
/// The open word's language shape, independent of the exporting machine.
fn open_word_shape(mode: i128, flags_supported: bool) -> Result<i128, Row> {
    let base = mode & 15;
    if mode < 0
        || mode & !63 != 0
        || base > 5
        || (mode & 32 != 0 && base != 0 && base != 5)
        || (!flags_supported && mode & 48 != 0)
    {
        return Err("invalid");
    }
    Ok(base)
}

fn open_options(mode: i128) -> Result<OpenOptions, Row> {
    let mut options = OpenOptions::new();
    let base = open_word_shape(mode, cfg!(unix))?;
    let mut flags = 0;
    #[cfg(unix)]
    {
        use nix::fcntl::OFlag;
        if mode & 16 != 0 {
            flags |= OFlag::O_NOFOLLOW.bits();
        }
        if mode & 32 != 0 {
            flags |= OFlag::O_DIRECTORY.bits();
        }
    }
    match base {
        0 => {
            options.read(true);
        }
        1 => {
            options.write(true).create(true).truncate(true);
        }
        2 => {
            options.append(true).create(true);
        }
        3 => {
            options.read(true).write(true).create(true);
        }
        4 => {
            options.read(true).write(true).create_new(true);
        }
        5 => {
            options.read(true);
            if let Some(flag) = nonblock_flag() {
                flags |= flag;
            }
        }
        _ => return Err("invalid"),
    }
    set_custom_flags(&mut options, flags);
    Ok(options)
}

/// `O_NONBLOCK` for mode 5, by host.
///
/// There is no `libc` dependency here and `unsafe_code` is `forbid`, so the
/// constant is written down rather than imported — and then PINNED BY
/// BEHAVIOUR: `a_fifo_with_no_writer_answers_at_once` opens a real fifo and
/// fails if the flag is wrong, on whichever unix runs it. A wrong number
/// cannot pass that test, which is the only guarantee worth having about a
/// hand-copied constant.
///
/// `None` is the windows posture the clause states by name — mode 5 served as
/// mode 0 — and it is also the honest answer for any unix this table does not
/// name, rather than a guessed flag.
const fn nonblock_flag() -> Option<i32> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        Some(0o4000)
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly"
    ))]
    {
        Some(0o0004)
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly"
    )))]
    {
        None
    }
}

#[cfg(unix)]
fn set_custom_flags(options: &mut OpenOptions, flags: i32) {
    use std::os::unix::fs::OpenOptionsExt;
    options.custom_flags(flags);
}

#[cfg(not(unix))]
fn set_custom_flags(_options: &mut OpenOptions, _flags: i32) {}

/// `[os.fs.fstat]`'s `kind`: 0 regular file, 1 directory, 2 anything else.
fn kind_of(meta: &Metadata) -> i128 {
    if meta.is_file() {
        0
    } else if meta.is_dir() {
        1
    } else {
        2
    }
}

/// `fs_size`'s answer, and `fs_fstat`'s middle word. A size outside `int` is
/// `io` — `fs_size`'s own rule, quoted by `[os.fs.fstat]`.
fn size_of(meta: &Metadata) -> Result<i128, Row> {
    in_int_domain(i128::from(meta.len()))
}

/// `fs_modified_ms`'s answer, and `fs_fstat`'s last word: milliseconds from
/// the Unix epoch, **negative before it** (the clause says so, so the
/// pre-epoch branch is written rather than clamped).
fn modified_ms(meta: &Metadata) -> Result<i128, Row> {
    let stamp = meta.modified().map_err(|_| "io")?;
    let millis = match stamp.duration_since(UNIX_EPOCH) {
        Ok(since) => i128::try_from(since.as_millis()).map_err(|_| "io")?,
        Err(before) => -i128::try_from(before.duration().as_millis()).map_err(|_| "io")?,
    };
    in_int_domain(millis)
}

/// A word that does not fit `int` is `io`, never a wrapped number.
fn in_int_domain(value: i128) -> Result<i128, Row> {
    let (low, high) = super::value::IntTy::INT.range();
    if value < low || value > high {
        return Err("io");
    }
    Ok(value)
}

/// The open family's rows (`[os.fs.open]`): `not_found`, `denied`, `exists`,
/// `io`. `invalid` never reaches here — it is decided before the open.
fn open_row(error: std::io::Error, open: i128) -> FsErr {
    note_host_error(&error);
    FsErr::Row(match error.kind() {
        std::io::ErrorKind::NotFound => "not_found",
        std::io::ErrorKind::PermissionDenied => "denied",
        std::io::ErrorKind::AlreadyExists => "exists",
        std::io::ErrorKind::NotADirectory if open & 32 != 0 => "invalid",
        #[cfg(unix)]
        _ if error.raw_os_error() == Some(nix::errno::Errno::ELOOP as i32) => "invalid",
        #[cfg(target_os = "freebsd")]
        _ if error.raw_os_error() == Some(nix::errno::Errno::EMLINK as i32) => "invalid",
        _ => "io",
    })
}

/// The rows of a call on a handle: **`io`, whatever the host said**.
///
/// `[os.fs.fstat]` states the posture — "on a handle the hosts answer `io`
/// for nearly everything, the entry being already resolved" — and this arm
/// takes it literally rather than forwarding the host's error kind, for a
/// reason CI measured. Reading an APPEND handle is `EBADF` on macOS and
/// `ERROR_ACCESS_DENIED` on windows; forwarding the kind made one program
/// answer `io` on one host and `denied` on another, which is a portability
/// hole in a row set programs branch on. The compiled lane answers `io` here
/// too (probed at this pin: a write to a read handle, a read from a write
/// handle and a closed handle are all `io`), so the uniform row is the
/// compatible reading as well as the clause's.
///
/// The path calls keep their kinds — see [`path_row`]. There the entry is
/// what is being resolved, so `not_found` and `denied` are the ANSWER.
fn io_row(error: std::io::Error) -> FsErr {
    note_host_error(&error);
    FsErr::Row("io")
}

/// The path calls' rows. Shared by every `fs_*` spelling that takes a path,
/// because `[os.fs.fstat]` says "the row set is the path stat's, so one
/// handler serves both spellings".
/// **No `exists` here.** `exists` is `[os.fs.open]`'s row for mode 4, and no
/// path call declares it (`builtin::declared_row`), so producing one would
/// hand a program a tag its own handler cannot match — the arm stops reading
/// as a tag and the whole `match` falls through. `fs_create_dir_all` over an
/// existing FILE is the reachable case: std's `create_dir_all` forwards
/// `AlreadyExists` verbatim there. The compiled lane answers `io` for it
/// (probed at this pin), so `io` is the compatible row as well as the only
/// declared one.
pub(crate) fn path_row(error: &std::io::Error) -> FsErr {
    note_host_error(error);
    FsErr::Row(match error.kind() {
        std::io::ErrorKind::NotFound => "not_found",
        std::io::ErrorKind::PermissionDenied => "denied",
        _ => "io",
    })
}

/// [`path_row`] with the two kinds a caller answers differently:
/// `exists` (`EEXIST`) and `cross_device` (`EXDEV`). For the calls whose row
/// declares one of them — `fs_rename`, `fs_create_dir`, and #236's links and
/// moded creations; `fs_answer` coarsens a tag the call does not declare.
///
/// The host's number is noted HERE, for every kind (wolf-interp#235): until
/// #236 the two arms were matched by `fs_rename` and `fs_create_dir`
/// themselves, ahead of `path_row`, so `os_error()` read 0 after exactly
/// those two rows where every compiler machine answers `EEXIST` and `EXDEV`.
pub(crate) fn named_row(error: &std::io::Error) -> FsErr {
    match error.kind() {
        std::io::ErrorKind::AlreadyExists => {
            note_host_error(error);
            FsErr::Row("exists")
        }
        std::io::ErrorKind::CrossesDevices => {
            note_host_error(error);
            FsErr::Row("cross_device")
        }
        _ => path_row(error),
    }
}

/// The lexical half of containment: the windows device names, refused BY
/// NAME wherever they appear. Everything else about where a path lands is
/// decided by [`resolves_inside`], against the tree, after resolution.
///
/// Until #139 this was the whole check, and it was lexical: any `..`
/// component, any absolute path. `[os.fs.path.domain]` (wolf-lang#386, ruled
/// 2026-09-24) says the boundary a confining implementation declines at "is
/// resolved, not lexical: a path that stays inside the served tree after
/// `..` is applied is inside it, and a relative path with no `..` that a
/// symlink carries outside is not" — so `target/sub/../x` is served now and
/// a link out of the tree is declined, both of which the lexical rule had
/// backwards.
pub(crate) fn contained(path: &str, name: &str) -> FsResult<PathBuf> {
    let candidate = Path::new(path);
    // Windows resolves a handful of names to DEVICES wherever they appear,
    // whatever the directory: `NUL`, `CON`, `AUX`, `PRN`, and the numbered
    // `COM`/`LPT` ports. They are ordinary `Component::Normal` to a path
    // parser, so the containment check above admits them, and the open then
    // lands on a device outside the working directory — `fs_write_text("NUL",
    // …)` writing nowhere, `fs_read_text("CON")` reading (and parking on) the
    // console. The check is lexical and so is the hazard, so it is refused on
    // every host rather than only on windows: a corpus that admitted the name
    // on unix would be pinning a program that cannot run on the matrix.
    let device = candidate.components().any(|component| {
        let Component::Normal(segment) = component else {
            return false;
        };
        let Some(text) = segment.to_str() else {
            return false;
        };
        // A device name keeps its meaning before an extension (`NUL.txt`) and
        // ignores case and trailing spaces.
        let stem = text
            .split('.')
            .next()
            .unwrap_or(text)
            .trim_end_matches([' ', '\t']);
        let stem = stem.to_ascii_uppercase();
        const RESERVED: [&str; 4] = ["NUL", "CON", "AUX", "PRN"];
        RESERVED.contains(&stem.as_str())
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.len() == 4
                && stem.as_bytes()[3].is_ascii_digit()
                && stem.as_bytes()[3] != b'0')
    });
    if device {
        return Err(FsErr::Outside(format!(
            "`{name}(\"{path}\")` names a windows device (`NUL`, `CON`, `AUX`, `PRN`, \
             `COM1`-`COM9`, `LPT1`-`LPT9`), which resolves outside the working directory on \
             one host of the matrix whatever the directory says, so the shape is refused by \
             name on every host rather than served on some"
        )));
    }
    Ok(candidate.to_path_buf())
}

/// The by-name decline for a path that resolves outside the served tree.
/// One sentence for the fs and the unix-socket families, which
/// `[os.fs.path.domain]` makes one object.
pub(crate) fn outside_reason(name: &str, path: &str) -> String {
    format!(
        "`{name}(\"{path}\")` resolves outside the working directory — `..` applied and \
         symlinks followed, as the host would (`[os.fs.path.domain]`); this machine serves \
         the fs tier over REAL files inside its own tree and declines the rest by name \
         rather than observing it"
    )
}

/// Whether `path`, taken against the directory `root`, RESOLVES inside it:
/// `..` applied and every symlink on the way followed, exactly as the host
/// would walk it (`[os.fs.path.domain]`: "the boundary it declines at is
/// resolved, not lexical").
///
/// The walk keeps a canonical prefix. Each component is joined onto it; a
/// component that is a symlink is replaced by its target's components (an
/// absolute target restarts from its root, a relative one resolves beside
/// the link), and `..` pops the prefix — correct because the prefix is
/// already resolved, which is the whole difference from the lexical rule.
/// A component that does not exist yet (the file a write creates) ends the
/// host's knowledge and the rest is taken as written: past it the host
/// answers `not_found` itself, which is its row to give.
///
/// Anything the walk cannot decide — a root that will not canonicalize, a
/// link that cannot be read, a chain longer than the host's own `ELOOP`
/// bound — answers `false`, so the caller declines by name rather than
/// guessing a path is safe.
pub(crate) fn resolves_inside(root: &Path, path: &Path) -> bool {
    walk_from(root, path) == Walk::Inside
}

/// Where [`walk_from`]'s resolution of a path ends.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Walk {
    /// Inside the served tree.
    Inside,
    /// Outside it.
    Outside,
    /// The walk could not decide (a root that will not canonicalize, a link
    /// that cannot be read, a chain past the `ELOOP` bound). `stayed_inside`
    /// is whether every step it took was inside the tree — a loop of links
    /// within it, which the host answers `ELOOP` for (#276: `fs_realpath`
    /// answers that row, `[os.fs.realpath]`'s `loop=io`).
    Undecided { stayed_inside: bool },
}

/// [`resolves_inside`]'s walk, with the undecided end told apart.
pub(crate) fn walk_from(root: &Path, path: &Path) -> Walk {
    // Linux's `MAXSYMLINKS`; past it the host would answer `ELOOP`.
    const HOPS: usize = 40;
    let Ok(root) = std::fs::canonicalize(root) else {
        return Walk::Undecided {
            stayed_inside: false,
        };
    };
    let within = |p: &Path| plain_path(p.to_path_buf()).starts_with(plain_path(root.clone()));
    let mut stayed_inside = true;
    // One owned component per entry, so a link's target can be spliced in
    // at the front of what is still to walk.
    let mut queue: std::collections::VecDeque<PathBuf> = path
        .components()
        .map(|c| PathBuf::from(c.as_os_str()))
        .collect();
    let mut cursor = root.clone();
    let mut hops = 0usize;
    while let Some(piece) = queue.pop_front() {
        stayed_inside &= within(&cursor);
        let Some(component) = piece.components().next() else {
            continue;
        };
        match component {
            // An absolute path (or target) restarts the walk at its root. A
            // windows prefix (`C:`) arrives first and its root separator
            // right after, so the separator extends a bare prefix rather than
            // replacing it.
            Component::Prefix(_) => cursor = piece,
            Component::RootDir => {
                let bare_prefix = matches!(
                    cursor.components().collect::<Vec<_>>().as_slice(),
                    [Component::Prefix(_)]
                );
                if bare_prefix {
                    cursor.push(piece);
                } else {
                    cursor = piece;
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                cursor.pop();
            }
            Component::Normal(segment) => {
                let next = cursor.join(segment);
                match std::fs::symlink_metadata(&next) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        hops += 1;
                        if hops > HOPS {
                            return Walk::Undecided { stayed_inside };
                        }
                        let Ok(target) = std::fs::read_link(&next) else {
                            return Walk::Undecided { stayed_inside };
                        };
                        for part in target.components().rev() {
                            queue.push_front(PathBuf::from(part.as_os_str()));
                        }
                    }
                    _ => cursor = next,
                }
            }
        }
    }
    // #213: compared in the host's plain spelling. On windows `root`
    // canonicalizes to a verbatim path (`\\?\C:\…`) while an absolute
    // candidate — `os_cwd`'s own answer handed back to `os_chdir` — walks
    // from a plain `C:` prefix, and `Path::starts_with` tells the two
    // prefixes apart; elsewhere `plain_path` is the identity.
    if within(&cursor) {
        Walk::Inside
    } else {
        Walk::Outside
    }
}

// -- the path calls -------------------------------------------------------
//
// These take no handle and hold no state, so they are free functions rather
// than [`FsTable`] methods. Each one names the row set it can answer.

/// wolf-lang#804 (`[os.fs.sync]`, wolf-lang#796; wolf-interp#268): `fs_sync_dir` past
/// windows — the directory's entries on the disk. It is opened by
/// `read_dir` first (`opendir`, which is `O_DIRECTORY`), so a name that is
/// no directory is the host's `ENOTDIR` — `invalid` — a missing name
/// `not_found` and a refused search `denied`, each with the host's number;
/// then opened for reading and `sync_all`ed, as a file is (`fsync(2)`;
/// `F_FULLFSYNC` on macOS). Any other refusal is `io`.
pub(crate) fn sync_dir(path: &Path) -> FsResult<()> {
    let dir_row = |error: &std::io::Error| {
        if error.kind() == std::io::ErrorKind::NotADirectory {
            note_host_error(error);
            FsErr::Row("invalid")
        } else {
            path_row(error)
        }
    };
    drop(std::fs::read_dir(path).map_err(|e| dir_row(&e))?);
    let dir = File::open(path).map_err(|e| dir_row(&e))?;
    dir.sync_all().map_err(io_row)
}

/// wolf-lang#804 (`[os.fs.realpath]`): the rows of a canonical name the host refused —
/// `not_found` for a missing name (a dangling link and the empty path
/// included), `io` for everything else (a loop, a component that is not a
/// directory, a refused search), with the host's number.
fn realpath_row(error: &std::io::Error) -> FsErr {
    note_host_error(error);
    FsErr::Row(if error.kind() == std::io::ErrorKind::NotFound {
        "not_found"
    } else {
        "io"
    })
}

/// `fs_read_text(path) -> str`: the whole file, decoded. `utf8` for bytes
/// that are not text — never lossy, never a trap.
pub(crate) fn read_text(path: &Path) -> FsResult<String> {
    let bytes = std::fs::read(path).map_err(|e| path_row(&e))?;
    String::from_utf8(bytes).map_err(|_| FsErr::Row("utf8"))
}

/// `fs_read_bytes(path) -> List[byte]`: the whole file, undecoded.
pub(crate) fn read_bytes(path: &Path) -> FsResult<Vec<u8>> {
    std::fs::read(path).map_err(|e| path_row(&e))
}

/// `fs_write_text(path, text)`: create or truncate, then write.
pub(crate) fn write_text(path: &Path, text: &str) -> FsResult<()> {
    std::fs::write(path, text.as_bytes()).map_err(|e| path_row(&e))
}

/// `fs_write_bytes(path, bytes)`: the byte twin of [`write_text`].
pub(crate) fn write_bytes(path: &Path, bytes: &[u8]) -> FsResult<()> {
    std::fs::write(path, bytes).map_err(|e| path_row(&e))
}

/// `fs_remove(path)`: one entry, which must not be a directory.
pub(crate) fn remove(path: &Path) -> FsResult<()> {
    std::fs::remove_file(path).map_err(|e| path_row(&e))
}

/// `fs_rename(from, to)`: moves an entry WITHOUT reading it
/// (`corpus/fs/bytes_dirs.lu` moves bytes no text reader can hold).
///
/// Two host refusals keep their own rows because a caller answers them with a
/// copy rather than a failure: `cross_device` (`EXDEV`,
/// `ERROR_NOT_SAME_DEVICE`) and `exists` (a destination this host's rename
/// will not replace — windows' `ERROR_ALREADY_EXISTS`; unix replaces). A
/// non-empty directory, a file over a directory and a directory over a file
/// are `io` (probed on wolf 0.2.14, both tiers, macOS).
pub(crate) fn rename(from: &Path, to: &Path) -> FsResult<()> {
    std::fs::rename(from, to).map_err(|e| named_row(&e))
}

/// `fs_create_dir_all(path)`: the whole chain, and an existing directory is
/// not an error.
pub(crate) fn create_dir_all(path: &Path) -> FsResult<()> {
    std::fs::create_dir_all(path).map_err(|e| path_row(&e))
}

/// `fs_create_dir(path)`: exactly ONE level (wolf-interp#112). `exists` for
/// anything already at the path — a directory or a file — because the call's
/// contract is that it created the directory; `not_found` for a missing
/// parent. Both probed on wolf 0.2.14, both tiers.
pub(crate) fn create_dir(path: &Path) -> FsResult<()> {
    std::fs::create_dir(path).map_err(|e| named_row(&e))
}

/// `fs_remove_dir(path)`: one EMPTY directory (wolf-interp#112). A non-empty
/// directory and a regular file are `io` — the hosts spell those errnos
/// differently and a caller acts on neither differently — and a missing path
/// is `not_found` (probed on wolf 0.2.14, both tiers).
pub(crate) fn remove_dir(path: &Path) -> FsResult<()> {
    std::fs::remove_dir(path).map_err(|e| path_row(&e))
}

/// `fs_remove_dir_all(path)`: the directory and everything under it.
pub(crate) fn remove_dir_all(path: &Path) -> FsResult<()> {
    std::fs::remove_dir_all(path).map_err(|e| path_row(&e))
}

/// `fs_read_dir(path) -> List[str]`: the entry NAMES, **sorted**.
///
/// The sort is a PROMISE, not luck — `corpus/fs/bytes_dirs.lu` says so in as
/// many words, and its expected stdout is the same on ext4, APFS and NTFS
/// only because of it. The order is bytewise over the name, which is what
/// puts `Alpha.txt` before `bin.dat` (probed against the compiled lane:
/// `.hidden` < `A.txt` < `_u.txt` < `b.txt` < `zsub`). Hidden entries are
/// included; `.` and `..` are not, `read_dir` never yielding them.
///
/// This is also the repository's own standing rule — "sort `read_dir` output
/// before it can influence any generated artifact" (CONTRIBUTING.md) — here
/// as an observable of the language rather than a harness discipline.
pub(crate) fn read_dir(path: &Path) -> FsResult<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(path).map_err(|e| path_row(&e))? {
        let entry = entry.map_err(|e| path_row(&e))?;
        // wolf-interp#110 item 2, decided: a name that is not UTF-8 (legal
        // on unix) refuses the WHOLE listing with `utf8`, the row
        // `fs_read_dir` declares for exactly this (read off the compiled
        // lane's E0602 at wolf 0.2.14). Skipping the entry would answer a
        // listing that is not the directory's; `io` was a tag chosen by
        // accident of `into_string()`, and not the one the call declares.
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| FsErr::Row("utf8"))?;
        names.push(name);
    }
    names.sort();
    Ok(names)
}

/// `fs_size(path) -> int`.
pub(crate) fn size(path: &Path) -> FsResult<i128> {
    let meta = std::fs::metadata(path).map_err(|e| path_row(&e))?;
    Ok(size_of(&meta)?)
}

/// `fs_modified_ms(path) -> int`, in `fs_fstat`'s unit so the two compare
/// without a conversion (`corpus/fs/fstat.lu` pins `same_mtime`).
pub(crate) fn modified_ms_of(path: &Path) -> FsResult<i128> {
    let meta = std::fs::metadata(path).map_err(|e| path_row(&e))?;
    Ok(modified_ms(&meta)?)
}

// -- #218: the full stat record, the link's target, the typed listing ------
//
// Written from `[os.fs.stat]`, `[os.fs.readlink]` and `[os.fs.readdir]`
// (wolf-lang#625, #626; spec/11-os.md §6 at the #218 head), never from
// `wolf_rt::fs`.

/// `[os.fs.stat]`'s kind word: 0 file, 1 directory, 2 anything else, 3 link,
/// 4 fifo, 5 socket, 6 character device, 7 block device.
fn record_kind(ft: std::fs::FileType) -> i128 {
    if ft.is_symlink() {
        return 3;
    }
    if ft.is_dir() {
        return 1;
    }
    if ft.is_file() {
        return 0;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt as _;
        if ft.is_fifo() {
            return 4;
        }
        if ft.is_socket() {
            return 5;
        }
        if ft.is_char_device() {
            return 6;
        }
        if ft.is_block_device() {
            return 7;
        }
    }
    2
}

/// A time as the clause's `timespec`: whole seconds floored, nanoseconds in
/// `0..1e9`, before the epoch too. `None` outside `int`.
fn timespec(t: std::time::SystemTime) -> Option<(i128, i128)> {
    let (s, ns) = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (i128::from(d.as_secs()), i128::from(d.subsec_nanos())),
        Err(before) => {
            let d = before.duration();
            let (s, ns) = (i128::from(d.as_secs()), i128::from(d.subsec_nanos()));
            if ns == 0 {
                (-s, 0)
            } else {
                (-s - 1, 1_000_000_000 - ns)
            }
        }
    };
    in_int_domain(s).ok().map(|s| (s, ns))
}

/// The host's unsigned 64-bit word carried in `int`'s 64 bits (`[os.fs.stat]`:
/// "an identity to compare for equality, never to order").
#[cfg(unix)]
fn word_bits(v: u64) -> i128 {
    i128::from(v.cast_signed())
}

/// `[os.fs.stat]`'s twenty words for one metadata answer; `io` for a size or
/// modification time outside `int`. A word the host does not answer stays 0
/// with its `have` bit (word 3) clear.
pub(crate) fn stat_record(meta: &Metadata) -> Result<Vec<i128>, Row> {
    let mut words = vec![0i128; 20];
    let mut have: i128 = 0;
    let mut put = |words: &mut Vec<i128>, at: usize, v: i128| {
        words[at] = v;
        have |= 1 << at;
    };
    put(&mut words, 0, record_kind(meta.file_type()));
    put(&mut words, 1, size_of(meta)?);
    put(&mut words, 2, modified_ms(meta)?);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        put(&mut words, 4, i128::from(meta.mode() & 0o7777));
        put(&mut words, 5, word_bits(meta.nlink()));
        put(&mut words, 6, i128::from(meta.uid()));
        put(&mut words, 7, i128::from(meta.gid()));
        put(&mut words, 8, word_bits(meta.blocks()));
        put(&mut words, 9, word_bits(meta.dev()));
        put(&mut words, 10, word_bits(meta.ino()));
        put(&mut words, 11, word_bits(meta.rdev()));
        put(&mut words, 12, i128::from(meta.atime()));
        put(&mut words, 13, i128::from(meta.atime_nsec()));
        put(&mut words, 14, i128::from(meta.mtime()));
        put(&mut words, 15, i128::from(meta.mtime_nsec()));
        put(&mut words, 16, i128::from(meta.ctime()));
        put(&mut words, 17, i128::from(meta.ctime_nsec()));
    }
    #[cfg(not(unix))]
    {
        if let Some((s, ns)) = meta.accessed().ok().and_then(timespec) {
            put(&mut words, 12, s);
            put(&mut words, 13, ns);
        }
        if let Some((s, ns)) = meta.modified().ok().and_then(timespec) {
            put(&mut words, 14, s);
            put(&mut words, 15, ns);
        }
    }
    if let Some((s, ns)) = meta.created().ok().and_then(timespec) {
        put(&mut words, 18, s);
        put(&mut words, 19, ns);
    }
    words[3] = have | (1 << 3);
    Ok(words)
}

/// `fs_stat` (follow) and `fs_lstat`: one host call, then the record.
pub(crate) fn stat_path(path: &Path, follow: bool) -> FsResult<Vec<i128>> {
    let meta = if follow {
        std::fs::metadata(path)
    } else {
        std::fs::symlink_metadata(path)
    }
    .map_err(|e| path_row(&e))?;
    Ok(stat_record(&meta)?)
}

/// `fs_read_link`: the target's bytes as the host stored them; a path that
/// is not a link is `invalid` (`EINVAL`; windows' 4390).
pub(crate) fn read_link(path: &Path) -> FsResult<Vec<u8>> {
    match std::fs::read_link(path) {
        Ok(target) => Ok(target.as_os_str().as_encoded_bytes().to_vec()),
        Err(e)
            if e.kind() == std::io::ErrorKind::InvalidInput
                || (cfg!(windows) && e.raw_os_error() == Some(4390)) =>
        {
            note_host_error(&e);
            Err(FsErr::Row("invalid"))
        }
        Err(e) => Err(path_row(&e)),
    }
}

/// `fs_read_dir_entries`: the host's order, no sort, each entry its own kind
/// (2 when the host gives none) followed by the name's bytes.
pub(crate) fn read_dir_entries(path: &Path) -> FsResult<Vec<Vec<u8>>> {
    let mut rows = Vec::new();
    for entry in std::fs::read_dir(path).map_err(|e| path_row(&e))? {
        let entry = entry.map_err(|e| path_row(&e))?;
        let kind = entry.file_type().map_or(2, record_kind);
        let name = entry.file_name();
        let mut row = vec![u8::try_from(kind).unwrap_or(2)];
        row.extend_from_slice(name.as_encoded_bytes());
        rows.push(row);
    }
    Ok(rows)
}

// -- #236: the calls that change a file -----------------------------------
//
// `[os.fs.mode]`, `[os.fs.create.mode]`, `[os.fs.symlink]`, `[os.fs.link]`,
// `[os.fs.times]`. Each is the ONE call the Rust standard library makes for
// it, with no `unsafe`: `chmod`, `mkdir` with a mode, `symlink`, `linkat`
// (no flag), and — for the times — `futimens` on a handle, which is where
// this machine parts from the compiler's `utimensat` and says so by name.
// The SHAPE rows (`invalid`) are decided by the caller before any of these
// runs; the host posture (windows: `unsupported`) is decided here.

/// The widest mode `fs_set_mode` takes: permission, set-id and sticky bits.
pub(crate) const MODE_MAX: i128 = 0o7777;

/// The widest mode a creation takes: the nine permission bits.
pub(crate) const PERM_MAX: i128 = 0o777;

/// `fs_set_mode(path, mode)`: the bits become exactly `mode`; a final link
/// is followed.
#[cfg(unix)]
pub(crate) fn set_mode(path: &Path, mode: u32) -> FsResult<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).map_err(|e| path_row(&e))
}

/// #244 (`[os.fs.owner]`): an owner word decoded — `Some(None)` leaves
/// the id as it is (-1), `Some(Some(id))` sets it, `None` is the `invalid`
/// row.
pub(crate) fn owner_arg(v: i128) -> Option<Option<u32>> {
    match v {
        -1 => Some(None),
        0..=super::builtin::ID_MAX => u32::try_from(v).ok().map(Some),
        _ => None,
    }
}

/// #244 (`[os.fs.owner]`): the rows of a refused owner change — the path
/// calls' kinds, and the host's `EINVAL` (an id with no mapping in this
/// user namespace, a handle with no owner to change) as `invalid`.
/// `ErrorKind::InvalidInput` is how the standard library spells that
/// number on every unix.
#[cfg(unix)]
fn owner_row(error: &std::io::Error) -> FsErr {
    if error.kind() == std::io::ErrorKind::InvalidInput {
        note_host_error(error);
        return FsErr::Row("invalid");
    }
    path_row(error)
}

/// `fs_create_dir_mode(path, mode)`: one directory, `mode` less the umask.
#[cfg(unix)]
pub(crate) fn create_dir_mode(path: &Path, mode: u32) -> FsResult<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .mode(mode)
        .create(path)
        .map_err(|e| named_row(&e))
}

/// `fs_symlink(target, path)`: the target stored verbatim.
#[cfg(unix)]
pub(crate) fn symlink(target: &str, path: &Path) -> FsResult<()> {
    std::os::unix::fs::symlink(target, path).map_err(|e| named_row(&e))
}

/// `fs_link(existing, path)`: a second name; `linkat` with no flag, so a
/// final link in `existing` is not followed. Every host.
pub(crate) fn hard_link(existing: &Path, path: &Path) -> FsResult<()> {
    std::fs::hard_link(existing, path).map_err(|e| named_row(&e))
}

/// One of `fs_set_times`'s two times (`[os.fs.times]`'s table).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TimeArg {
    /// Seconds from the epoch (negative before it) and nanoseconds.
    At(i128, i128),
    /// The clock, at the call.
    Now,
    /// Unchanged.
    Leave,
}

/// A `(seconds, nanoseconds)` pair decoded: nanoseconds `0..=999999999` with
/// the seconds, `-1` "now", `-2` "leave"; `None` is the `invalid` row.
pub(crate) fn time_arg(s: i128, ns: i128) -> Option<TimeArg> {
    match ns {
        -1 => Some(TimeArg::Now),
        -2 => Some(TimeArg::Leave),
        0..=999_999_999 => Some(TimeArg::At(s, ns)),
        _ => None,
    }
}

/// A `timespec` as the standard library's clock value, or `None` where it
/// cannot hold one.
fn system_time(s: i128, ns: i128) -> Option<std::time::SystemTime> {
    let ns = u32::try_from(ns).ok()?;
    if s >= 0 {
        UNIX_EPOCH.checked_add(std::time::Duration::new(u64::try_from(s).ok()?, ns))
    } else {
        UNIX_EPOCH
            .checked_sub(std::time::Duration::from_secs(u64::try_from(-s).ok()?))?
            .checked_add(std::time::Duration::new(0, ns))
    }
}

/// The two times as the library's `FileTimes`, and whether "now" was read
/// from this machine's clock for either. An unset time is left alone
/// (`UTIME_OMIT` on unix). `None` is a time the library cannot hold.
fn file_times(a: TimeArg, m: TimeArg) -> Option<(std::fs::FileTimes, bool)> {
    let now = std::time::SystemTime::now();
    let mut times = std::fs::FileTimes::new();
    let mut clock = false;
    match a {
        TimeArg::At(s, ns) => times = times.set_accessed(system_time(s, ns)?),
        TimeArg::Now => {
            clock = true;
            times = times.set_accessed(now);
        }
        TimeArg::Leave => {}
    }
    match m {
        TimeArg::At(s, ns) => times = times.set_modified(system_time(s, ns)?),
        TimeArg::Now => {
            clock = true;
            times = times.set_modified(now);
        }
        TimeArg::Leave => {}
    }
    Some((times, clock))
}

/// `fs_set_times(path, …, follow)` on unix, WITHOUT `utimensat`: the
/// standard library sets times only on an open handle (`futimens`), so this
/// machine opens the path and sets them there. What that reaches is served;
/// what it cannot reach is refused BY NAME, never answered with a row the
/// host itself would not give:
///
/// - `follow` false on a path that IS a link — a link cannot be opened as
///   itself, and its own times need `AT_SYMLINK_NOFOLLOW`. On a path that is
///   not a link the flag changes nothing, and the call is served.
/// - a path this process may neither read nor write (the host's call needs
///   neither, only ownership) — unless the path cannot be SEARCHED, which is
///   the host's own `denied`.
/// - a "now" the host refuses for want of ownership: this machine handed it
///   a clock reading, and the host's own "now" asks only write permission.
///
/// "Now" is this machine's clock read once per call — the same instant for
/// both times, within the call of the host's own.
///
/// `shown` is the path as the program wrote it, for the refusal.
#[cfg(unix)]
pub(crate) fn set_times(
    path: &Path,
    shown: &str,
    a: TimeArg,
    m: TimeArg,
    follow: bool,
) -> FsResult<()> {
    if !follow {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(FsErr::Outside(format!(
                    "`fs_set_times(\"{shown}\", …, false)` sets a symbolic link's OWN times, \
                     which is `utimensat` with `AT_SYMLINK_NOFOLLOW`; the standard library \
                     sets times only on an open handle, a link cannot be opened as itself, \
                     and this machine has no `unsafe` for the host call — refused by name \
                     ([os.fs.times], [os.fs.change.note] R10)"
                )));
            }
            Ok(_) => {}
            Err(e) => return Err(path_row(&e)),
        }
    }
    let Some((times, clock)) = file_times(a, m) else {
        return Err(FsErr::Row("io"));
    };
    let file = open_for_times(path, shown)?;
    match file.set_times(times) {
        Ok(()) => Ok(()),
        Err(e) if clock && e.kind() == std::io::ErrorKind::PermissionDenied => {
            Err(FsErr::Outside(format!(
                "`fs_set_times(\"{shown}\", …)` asked for \"now\" on a file this process does \
                 not own; the host's own \"now\" (`UTIME_NOW`) needs only write permission, \
                 and this machine, which has no `unsafe` for `utimensat`, could only hand the \
                 host a clock reading — refused by name rather than answered `denied` \
                 ([os.fs.times])"
            )))
        }
        Err(e) => Err(path_row(&e)),
    }
}

/// A handle to set times on: read-only first (a directory opens no other
/// way), then write-only; neither parks on a fifo (`O_NONBLOCK`).
#[cfg(unix)]
fn open_for_times(path: &Path, shown: &str) -> FsResult<File> {
    let open = |write: bool| {
        let mut options = OpenOptions::new();
        options.read(!write).write(write);
        if let Some(flag) = nonblock_flag() {
            set_custom_flags(&mut options, flag);
        }
        options.open(path)
    };
    let denied = |e: &std::io::Error| e.kind() == std::io::ErrorKind::PermissionDenied;
    match open(false) {
        Ok(file) => Ok(file),
        Err(e) if denied(&e) => match open(true) {
            Ok(file) => Ok(file),
            Err(_) => match std::fs::metadata(path) {
                // The entry is there and this process may open it neither
                // way: the host's `utimensat` would not have asked.
                Ok(_) => Err(FsErr::Outside(format!(
                    "`fs_set_times(\"{shown}\", …)` names a file this process may neither \
                     read nor write; the host's call needs neither, and this machine, which \
                     sets times on an open handle (no `unsafe` for `utimensat`), cannot open \
                     it — refused by name ([os.fs.times])"
                ))),
                // The path cannot be searched: the host's own answer.
                Err(e) => Err(path_row(&e)),
            },
        },
        Err(e) => Err(path_row(&e)),
    }
}

/// `fs_set_times` on windows: the compiler's own shape — the path opened for
/// `FILE_WRITE_ATTRIBUTES` alone (a directory too, the link itself when
/// `follow` is off) and the times set on the handle. Every case is served.
#[cfg(windows)]
pub(crate) fn set_times(
    path: &Path,
    _shown: &str,
    a: TimeArg,
    m: TimeArg,
    follow: bool,
) -> FsResult<()> {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let Some((times, _)) = file_times(a, m) else {
        return Err(FsErr::Row("io"));
    };
    let mut flags = FILE_FLAG_BACKUP_SEMANTICS;
    if !follow {
        flags |= FILE_FLAG_OPEN_REPARSE_POINT;
    }
    let file = OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(flags)
        .open(path)
        .map_err(|e| path_row(&e))?;
    file.set_times(times).map_err(|e| path_row(&e))
}

/// `fs_exists(path) -> bool`. INFALLIBLE: the witnesses call it with no `?`
/// (`corpus/fs/roundtrip.lu`'s `gone: {!fs_exists(path)}`), so an
/// unreadable parent answers `false` rather than raising.
pub(crate) fn exists(path: &Path) -> bool {
    path.exists()
}

/// `fs_is_dir(path) -> bool`. Infallible, as [`exists`].
pub(crate) fn is_dir(path: &Path) -> bool {
    path.is_dir()
}

/// `fs_is_file(path) -> bool`. Infallible, as [`exists`].
pub(crate) fn is_file(path: &Path) -> bool {
    path.is_file()
}

/// What a builtin arm hands back to `eval_call`.
type EvalOut = Result<Value, Signal>;

impl Machine {
    /// One fs builtin call, by name — the `builtin::call` arm delegates here
    /// so the family reads as one unit, the way the net tier does.
    ///
    /// # Errors
    ///
    /// `Signal::Unsupported` for shapes outside the declared surface
    /// (arguments no typed program produces, and paths that climb out of the
    /// working directory); everything else is a row VALUE, never a trap. The
    /// sema boundary is why: a wrong-typed operand is the static tier's
    /// property, and turning one into a row would hand a program's handler an
    /// arm the call never declared.
    pub(crate) fn fs_call(&mut self, name: &str, args: &[Value], span: Span) -> EvalOut {
        // `[os.fs.error]` (#211, wolf-lang#407): every fallible call leaves
        // the task its host number — 0 for a success or a failure decided
        // before the host; the three total predicates leave it alone.
        if matches!(name, "fs_exists" | "fs_is_dir" | "fs_is_file") {
            return self.fs_call_served(name, args, span);
        }
        HOST_ERROR.with(|c| c.set(0));
        let answer = self.fs_call_served(name, args, span);
        let code = HOST_ERROR.with(std::cell::Cell::get);
        self.set_last_os_error(code);
        answer
    }

    /// Shapes only: no handle lookup, path join, or host call.
    fn fs_at_shape(&self, name: &str, args: &[Value]) -> Result<FsResult<()>, Signal> {
        let mut names = Vec::new();
        match name {
            "fs_open_at" => {
                int_arg(args, 0, name)?;
                let open = int_arg(args, 2, name)?;
                let perm = int_arg(args, 3, name)?;
                if open_word_shape(open, !crate::attrs::build_target().contains("-windows-"))
                    .is_err()
                    || !(0..=PERM_MAX).contains(&perm)
                {
                    return Ok(Err(FsErr::Row("invalid")));
                }
                names.push(self.fs_str_arg(args, 1, name)?);
            }
            "fs_create_dir_at" => {
                int_arg(args, 0, name)?;
                if !(0..=PERM_MAX).contains(&int_arg(args, 2, name)?) {
                    return Ok(Err(FsErr::Row("invalid")));
                }
                names.push(self.fs_str_arg(args, 1, name)?);
            }
            "fs_symlink_at" => {
                let target = self.fs_str_arg(args, 0, name)?;
                int_arg(args, 1, name)?;
                if target.is_empty() {
                    return Ok(Err(FsErr::Row("invalid")));
                }
                names.push(self.fs_str_arg(args, 2, name)?);
            }
            "fs_link_at" => {
                int_arg(args, 0, name)?;
                int_arg(args, 2, name)?;
                if !matches!(args.get(4), Some(Value::Bool(_))) {
                    return Err(Signal::Unsupported(format!(
                        "`{name}` takes a bool follow flag"
                    )));
                }
                names.push(self.fs_str_arg(args, 1, name)?);
                names.push(self.fs_str_arg(args, 3, name)?);
            }
            "fs_rename_noreplace_at" => {
                int_arg(args, 0, name)?;
                int_arg(args, 2, name)?;
                names.push(self.fs_str_arg(args, 1, name)?);
                names.push(self.fs_str_arg(args, 3, name)?);
            }
            "fs_read_dir_entries_at" => {
                int_arg(args, 0, name)?;
            }
            _ => {
                int_arg(args, 0, name)?;
                names.push(self.fs_str_arg(args, 1, name)?);
            }
        }
        if names.iter().any(|n| n.is_empty() || n.starts_with('/')) {
            return Ok(Err(FsErr::Row("invalid")));
        }
        Ok(Ok(()))
    }

    fn fs_call_served(&mut self, name: &str, args: &[Value], span: Span) -> EvalOut {
        match name {
            "fs_statfs" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let answer = self.fs_contained(&path, name).and_then(|path| {
                    std::fs::metadata(path).map_err(|e| path_row(&e))?;
                    Err(FsErr::Outside(format!(
                        "`{name}` reads a file-system record; std has no statfs ([os.fs.statfs])"
                    )))
                });
                self.fs_answer(name, answer, span)
            }
            "fs_set_mode_fd" => {
                let fd = int_arg(args, 0, name)?;
                let mode = int_arg(args, 1, name)?;
                let answer = if !(0..=MODE_MAX).contains(&mode) {
                    Err(FsErr::Row("invalid"))
                } else {
                    self.shared_fs().set_mode_fd(fd, mode as u32)
                };
                self.fs_answer(name, answer.map(|()| Value::Unit), span)
            }
            "fs_open_at"
            | "fs_stat_at"
            | "fs_lstat_at"
            | "fs_remove_at"
            | "fs_remove_dir_at"
            | "fs_create_dir_at"
            | "fs_symlink_at"
            | "fs_link_at"
            | "fs_read_dir_entries_at" => {
                let answer = self.fs_at_shape(name, args)?.and_then(|()| {
                    if crate::attrs::build_target().contains("-windows-") {
                        Err(FsErr::Row("unsupported"))
                    } else {
                        Err(FsErr::Outside(format!("`{name}` resolves relative to a held directory; std has no descriptor-relative call ([os.fs.at])")))
                    }
                });
                self.fs_answer(name, answer, span)
            }
            // wolf-lang#1678: the shapes, then windows' row, then a refusal
            // by name, the freestanding target's too (`[os.fs.at]`: it
            // "refuses each by name"). Nothing here is a rename: std has
            // none relative to a held folder and none that refuses a taken
            // name, and a look followed by `rename` could replace.
            "fs_rename_noreplace_at" => {
                let answer = self.fs_at_shape(name, args)?.and_then(|()| {
                    if crate::attrs::build_target().contains("-windows-") {
                        Err(FsErr::Row("unsupported"))
                    } else {
                        Err(FsErr::Outside(format!(
                            "`{name}` renames between two held directories and never replaces \
                             a taken name: std has no descriptor-relative rename and no \
                             no-replace rename, and this machine admits no `unsafe` \
                             ([os.fs.at]; no clause of its own yet, wolf-lang#1678)"
                        )))
                    }
                });
                self.fs_answer(name, answer, span)
            }
            // -- the open family: one call, three spellings ----------------
            "fs_open" | "fs_create" | "fs_open_mode" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let mode = match name {
                    "fs_open" => 0,
                    "fs_create" => 1,
                    _ => int_arg(args, 1, name)?,
                };
                let answer = open_options(mode).map_err(FsErr::Row).and_then(|_| {
                    let path = self.fs_contained_open(&path, name, mode)?;
                    self.shared_fs()
                        .open(&path, mode)
                        .map(|fd| Value::Int(fd, IntTy::INT))
                });
                self.fs_answer(name, answer, span)
            }
            "fs_close" => {
                let fd = int_arg(args, 0, name)?;
                let answer = self.shared_fs().close(fd).map(|()| Value::Unit);
                self.fs_answer(name, answer, span)
            }
            // -- reads and writes on a handle ------------------------------
            "fs_read" => {
                let fd = int_arg(args, 0, name)?;
                let want = int_arg(args, 1, name)?;
                let answer = self.shared_fs().read_text(fd, want);
                let answer = self.fs_str(answer, "fs_read", span)?;
                self.fs_answer(name, answer, span)
            }
            "fs_read_chunk" => {
                let fd = int_arg(args, 0, name)?;
                let want = int_arg(args, 1, name)?;
                let answer = self.shared_fs().read_bytes(fd, want);
                let answer = self.fs_byte_list(answer, "fs_read_chunk", span)?;
                self.fs_answer(name, answer, span)
            }
            "fs_write_chunk" => {
                // The handle is resolved before the payload is read, the order
                // wolf-interp#110 item 1 fixes for `fs_write_bytes`: the call's
                // target decides first. `invalid` is unreachable from typed
                // source (`List[int]` is E0401 there), so the order is this
                // machine's consistency and not an observable of a program.
                let fd = int_arg(args, 0, name)?;
                let answer = match fs_bytes_arg(args, 1, name)? {
                    // `[os.fs.std]`: live streams report the host's row;
                    // embedded observations keep their private capture.
                    Ok(bytes) if fd == 1 || fd == 2 => {
                        self.std_capture(fd, &bytes).1.map(|()| Value::Unit)
                    }
                    Ok(bytes) => self
                        .shared_fs()
                        .write_bytes(fd, &bytes)
                        .map(|()| Value::Unit),
                    Err(tag) => match self.shared_fs().file(fd) {
                        Ok(_) => Err(FsErr::Row(tag)),
                        Err(row) => Err(FsErr::Row(row)),
                    },
                };
                self.fs_answer(name, answer, span)
            }
            "fs_write" => {
                let text = self.fs_str_arg(args, 1, name)?;
                let fd = int_arg(args, 0, name)?;
                let answer = if fd == 1 || fd == 2 {
                    self.std_capture(fd, text.as_bytes()).1
                } else {
                    self.shared_fs().write(fd, &text)
                };
                self.fs_answer(name, answer.map(|()| Value::Unit), span)
            }
            // `[os.fs.fstat]`: `[kind, size, modified_ms]` from ONE metadata
            // read on the handle the open returned.
            "fs_fstat" => {
                let fd = int_arg(args, 0, name)?;
                let answer = self.shared_fs().fstat(fd);
                let answer = match answer {
                    Ok(words) => {
                        let home = self.allocate(
                            span,
                            "fs_fstat",
                            super::region::ledger::container_bytes(words.len() as u64),
                        )?;
                        Ok(Value::list(
                            words
                                .into_iter()
                                .map(|word| super::value::Slot::live(Value::Int(word, IntTy::INT)))
                                .collect(),
                            Some(ElemTy::Int(IntTy::INT)),
                            Some(home),
                        ))
                    }
                    Err(err) => Err(err),
                };
                self.fs_answer(name, answer, span)
            }
            // `[os.fs.copy]` (#211, wolf-lang#417): one read and one write
            // through this machine's buffer — the bytes and offsets of the
            // compiled rungs, with the capture standing in for 1 and 2. Both
            // handles first, then `max`; zero bytes at a positive `max` is
            // `eof`.
            "fs_copy_chunk" => {
                let src = int_arg(args, 0, name)?;
                let dst = int_arg(args, 1, name)?;
                let max = int_arg(args, 2, name)?;
                let both = {
                    let mut fs = self.shared_fs();
                    fs.names_a_stream(src) && fs.names_a_stream(dst)
                };
                if !both {
                    return self.fs_answer(name, Err(FsErr::Row("io")), span);
                }
                if max <= 0 {
                    return Ok(Value::Int(0, IntTy::INT));
                }
                let read = self.shared_fs().read_bytes(src, max);
                let answer = match read {
                    Err(err) => Err(err),
                    Ok(bytes) => {
                        let moved = bytes.len() as i128;
                        let (written, wrote) = if dst == 1 || dst == 2 {
                            self.std_capture(dst, &bytes)
                        } else {
                            self.shared_fs().copy_write(dst, &bytes)
                        };
                        if wrote.is_err() {
                            // Best effort for a nonseekable source; a failed
                            // rewind must never replace the WRITE's errno.
                            let code = HOST_ERROR.with(std::cell::Cell::get);
                            let shortfall = (bytes.len() - written) as i128;
                            let _ = self.shared_fs().seek(src, -shortfall, 1);
                            HOST_ERROR.with(|c| c.set(code));
                        }
                        wrote.map(|()| Value::Int(moved, IntTy::INT))
                    }
                };
                self.fs_answer(name, answer, span)
            }
            // `[os.fs.seek]`, `[os.fs.tell]`, `[os.fs.read_at]` (#171,
            // wolf-lang#426): the handle's offset; `0`..`2` are the standard
            // streams (`[os.fs.std]`, #424).
            "fs_seek" => {
                let fd = int_arg(args, 0, name)?;
                let off = int_arg(args, 1, name)?;
                let whence = int_arg(args, 2, name)?;
                let answer = self
                    .shared_fs()
                    .seek(fd, off, whence)
                    .map(|at| Value::Int(at, IntTy::INT));
                self.fs_answer(name, answer, span)
            }
            "fs_tell" => {
                let fd = int_arg(args, 0, name)?;
                let answer = self
                    .shared_fs()
                    .tell(fd)
                    .map(|at| Value::Int(at, IntTy::INT));
                self.fs_answer(name, answer, span)
            }
            "fs_read_at" => {
                let fd = int_arg(args, 0, name)?;
                let off = int_arg(args, 1, name)?;
                let want = int_arg(args, 2, name)?;
                let answer = self.shared_fs().read_at(fd, off, want);
                let answer = self.fs_byte_list(answer, "fs_read_at", span)?;
                self.fs_answer(name, answer, span)
            }
            // -- the path calls --------------------------------------------
            "fs_read_text" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let answer = self
                    .fs_contained(&path, name)
                    .and_then(|path| read_text(&path));
                let answer = self.fs_str(answer, "fs_read_text", span)?;
                self.fs_answer(name, answer, span)
            }
            "fs_read_bytes" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let answer = self
                    .fs_contained(&path, name)
                    .and_then(|path| read_bytes(&path));
                let answer = self.fs_byte_list(answer, "fs_read_bytes", span)?;
                self.fs_answer(name, answer, span)
            }
            "fs_write_text" => {
                let text = self.fs_str_arg(args, 1, name)?;
                let path = self.fs_path_arg(args, 0, name)?;
                let answer = self
                    .fs_contained(&path, name)
                    .and_then(|path| write_text(&path, &text))
                    .map(|()| Value::Unit);
                self.fs_answer(name, answer, span)
            }
            "fs_write_bytes" => {
                // The PATH is resolved before the payload is read
                // (wolf-interp#110 item 1): "a path this machine will not
                // look at is still refused by name", and a payload error
                // answered first let `invalid` win over that refusal.
                let path = self.fs_path_arg(args, 0, name)?;
                let target = self.fs_contained(&path, name);
                let bytes = fs_bytes_arg(args, 1, name)?;
                let answer = match (target, bytes) {
                    (Err(refusal), _) => Err(refusal),
                    (Ok(path), Ok(bytes)) => write_bytes(&path, &bytes).map(|()| Value::Unit),
                    // An int outside the octet is the declared `invalid`
                    // row, the net byte writer's discipline.
                    (Ok(_), Err(tag)) => Err(FsErr::Row(tag)),
                };
                self.fs_answer(name, answer, span)
            }
            "fs_remove" | "fs_remove_dir_all" | "fs_create_dir_all" | "fs_create_dir"
            | "fs_remove_dir" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let answer = self
                    .fs_contained(&path, name)
                    .and_then(|path| match name {
                        "fs_remove" => remove(&path),
                        "fs_remove_dir_all" => remove_dir_all(&path),
                        "fs_create_dir" => create_dir(&path),
                        "fs_remove_dir" => remove_dir(&path),
                        _ => create_dir_all(&path),
                    })
                    .map(|()| Value::Unit);
                self.fs_answer(name, answer, span)
            }
            "fs_rename" => {
                let from = self.fs_path_arg(args, 0, name)?;
                let to = self.fs_path_arg(args, 1, name)?;
                let answer = self.fs_contained(&from, name).and_then(|from| {
                    self.fs_contained(&to, name)
                        .and_then(|to| rename(&from, &to))
                        .map(|()| Value::Unit)
                });
                self.fs_answer(name, answer, span)
            }
            // #218 (`[os.fs.stat]`): the twenty-word record. `fs_stat`
            // follows, so its containment is the family's resolved check;
            // `fs_lstat` follows no final link, so only the parent must
            // resolve inside the tree (`fs_contained_link`).
            "fs_stat" | "fs_lstat" | "fs_fstat_record" => {
                let answer = if name == "fs_fstat_record" {
                    let fd = int_arg(args, 0, name)?;
                    self.shared_fs().fstat_record(fd)
                } else {
                    let path = self.fs_path_arg(args, 0, name)?;
                    let follow = name == "fs_stat";
                    if follow {
                        self.fs_contained(&path, name)
                    } else {
                        self.fs_contained_link(&path, name)
                    }
                    .and_then(|path| stat_path(&path, follow))
                };
                let answer = match answer {
                    Ok(words) => {
                        let home = self.allocate(
                            span,
                            name,
                            super::region::ledger::container_bytes(words.len() as u64),
                        )?;
                        Ok(Value::list(
                            words
                                .into_iter()
                                .map(|w| super::value::Slot::live(Value::Int(w, IntTy::INT)))
                                .collect(),
                            Some(ElemTy::Int(IntTy::INT)),
                            Some(home),
                        ))
                    }
                    Err(err) => Err(err),
                };
                self.fs_answer(name, answer, span)
            }
            // #218 (`[os.fs.readlink]`): reading a link follows nothing.
            "fs_read_link" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let answer = self
                    .fs_contained_link(&path, name)
                    .and_then(|path| read_link(&path));
                let answer = self.fs_byte_list(answer, name, span)?;
                self.fs_answer(name, answer, span)
            }
            // #218 (`[os.fs.readdir]`): one byte list per entry, kind first.
            "fs_read_dir_entries" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let answer = self
                    .fs_contained(&path, name)
                    .and_then(|path| read_dir_entries(&path));
                let answer = match answer {
                    Ok(rows) => {
                        let home = self.allocate(
                            span,
                            name,
                            super::region::ledger::container_bytes(rows.len() as u64),
                        )?;
                        let mut slots = Vec::with_capacity(rows.len());
                        for row in rows {
                            let inner = self.fs_byte_list(Ok(row), name, span)?;
                            match inner {
                                Ok(v) => slots.push(super::value::Slot::live(v)),
                                Err(_) => unreachable!("an Ok row mints"),
                            }
                        }
                        Ok(Value::list(slots, None, Some(home)))
                    }
                    Err(err) => Err(err),
                };
                self.fs_answer(name, answer, span)
            }
            "fs_size" | "fs_modified_ms" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let answer = self
                    .fs_contained(&path, name)
                    .and_then(|path| {
                        if name == "fs_size" {
                            size(&path)
                        } else {
                            modified_ms_of(&path)
                        }
                    })
                    .map(|word| Value::Int(word, IntTy::INT));
                self.fs_answer(name, answer, span)
            }
            "fs_read_dir" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let answer = self
                    .fs_contained(&path, name)
                    .and_then(|path| read_dir(&path));
                let answer = match answer {
                    Ok(names) => {
                        // The listing is a fresh container the machine mints
                        // with its length already known.
                        let home = self.allocate(
                            span,
                            "fs_read_dir",
                            super::region::ledger::container_bytes(names.len() as u64),
                        )?;
                        let mut slots = Vec::with_capacity(names.len());
                        for entry in names {
                            // Each name carries the home it was minted in,
                            // not `None`: a name that escapes its region
                            // faults like any other built `str`
                            // (`memory/region_str_concat_return.lu`).
                            let name_home = self.allocate(
                                span,
                                "fs_read_dir",
                                super::region::ledger::str_bytes(entry.len() as u64),
                            )?;
                            slots.push(super::value::Slot::live(Value::Str(
                                super::value::Str::built(entry, Some(name_home)),
                            )));
                        }
                        // No `ElemTy`: that context exists to decide what
                        // width a pushed literal adopts, and a `str` element
                        // adopts none (`value::ElemTy` is `Int` or `Byte`).
                        Ok(Value::list(slots, None, Some(home)))
                    }
                    Err(err) => Err(err),
                };
                self.fs_answer(name, answer, span)
            }
            // #236 (`[os.fs.mode]`, `[os.fs.create.mode]`): a mode set and
            // a mode at creation. The clause's order: SHAPE (`invalid`, the
            // bits — and for the open, its open mode first), then the HOST
            // (windows has no permission bits: the `unsupported` row), then
            // containment, then the host's one call.
            "fs_set_mode" | "fs_create_dir_mode" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let mode = int_arg(args, 1, name)?;
                let top = if name == "fs_set_mode" {
                    MODE_MAX
                } else {
                    PERM_MAX
                };
                let answer = if (0..=top).contains(&mode) {
                    self.fs_mode_call(name, &path, mode)
                } else {
                    Err(FsErr::Row("invalid"))
                };
                self.fs_answer(name, answer.map(|()| Value::Unit), span)
            }
            "fs_open_perm" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let open = int_arg(args, 1, name)?;
                let mode = int_arg(args, 2, name)?;
                let answer = match open_options(open) {
                    Err(row) => Err(FsErr::Row(row)),
                    Ok(_) if !(0..=PERM_MAX).contains(&mode) => Err(FsErr::Row("invalid")),
                    Ok(_) => self.fs_open_perm_call(name, &path, open, mode),
                };
                self.fs_answer(name, answer, span)
            }
            // #236 (`[os.fs.symlink]`): the target is stored verbatim and
            // is no path of this machine's — only `path` is contained, and
            // as a call that follows no final link (the link is made AT the
            // name, whatever is there). An empty target is `invalid`.
            "fs_symlink" => {
                let target = self.fs_str_arg(args, 0, name)?;
                let path = self.fs_path_arg(args, 1, name)?;
                let answer = if target.is_empty() {
                    Err(FsErr::Row("invalid"))
                } else {
                    self.fs_symlink_call(name, &target, &path)
                };
                self.fs_answer(name, answer.map(|()| Value::Unit), span)
            }
            // #236 (`[os.fs.link]`): a second name. Neither path's final
            // component is followed (`linkat`, no flag), so each is
            // contained by its parent.
            "fs_link" => {
                let existing = self.fs_path_arg(args, 0, name)?;
                let path = self.fs_path_arg(args, 1, name)?;
                let answer = self
                    .fs_contained_link(&existing, name)
                    .and_then(|existing| {
                        self.fs_contained_link(&path, name)
                            .and_then(|path| hard_link(&existing, &path))
                    });
                self.fs_answer(name, answer.map(|()| Value::Unit), span)
            }
            // #236 (`[os.fs.times]`): the two times, each one of three by
            // its nanosecond word; any other word is `invalid` before
            // anything else is looked at.
            "fs_set_times" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let a_s = int_arg(args, 1, name)?;
                let a_ns = int_arg(args, 2, name)?;
                let m_s = int_arg(args, 3, name)?;
                let m_ns = int_arg(args, 4, name)?;
                let Some(Value::Bool(follow)) = args.get(5) else {
                    return Err(Signal::Unsupported(format!(
                        "`{name}`'s argument 5 (`follow`) must be a `bool`"
                    )));
                };
                let follow = *follow;
                let answer = match (time_arg(a_s, a_ns), time_arg(m_s, m_ns)) {
                    (Some(a), Some(m)) => if follow {
                        self.fs_contained(&path, name)
                    } else {
                        self.fs_contained_link(&path, name)
                    }
                    .and_then(|resolved| set_times(&resolved, &path, a, m, follow)),
                    _ => Err(FsErr::Row("invalid")),
                };
                self.fs_answer(name, answer.map(|()| Value::Unit), span)
            }
            // #244 (`[os.fs.owner]`): a file's owner and group. The clause's
            // order: SHAPE (`invalid`: an id that is neither -1 nor in
            // 0..=4294967294), then the HOST (windows has no owners: the
            // `unsupported` row), then containment, then the host's one
            // call — the standard library's `chown`, or `lchown` for the
            // link itself.
            "fs_set_owner" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let uid = int_arg(args, 1, name)?;
                let gid = int_arg(args, 2, name)?;
                let Some(Value::Bool(follow)) = args.get(3) else {
                    return Err(Signal::Unsupported(format!(
                        "`{name}`'s argument 3 (`follow`) must be a `bool`"
                    )));
                };
                let follow = *follow;
                let answer = match (owner_arg(uid), owner_arg(gid)) {
                    (Some(u), Some(g)) => self.fs_owner_call(name, &path, u, g, follow),
                    _ => Err(FsErr::Row("invalid")),
                };
                self.fs_answer(name, answer.map(|()| Value::Unit), span)
            }
            // #244 (`[os.fs.owner]`): the same change on a handle
            // (`fchown`); a closed or forged handle is `io`.
            "fs_set_owner_fd" => {
                let fd = int_arg(args, 0, name)?;
                let uid = int_arg(args, 1, name)?;
                let gid = int_arg(args, 2, name)?;
                let answer = match (owner_arg(uid), owner_arg(gid)) {
                    (Some(u), Some(g)) => self.shared_fs().set_owner(fd, u, g),
                    _ => Err(FsErr::Row("invalid")),
                };
                self.fs_answer(name, answer.map(|()| Value::Unit), span)
            }
            // #236 (`[os.fs.truncate]`): the length, on a handle.
            "fs_truncate" => {
                let fd = int_arg(args, 0, name)?;
                let len = int_arg(args, 1, name)?;
                let answer = self.shared_fs().truncate(fd, len).map(|()| Value::Unit);
                self.fs_answer(name, answer, span)
            }
            // wolf-lang#848 (`[os.fs.access]`; wolf-interp#278): `access(2)` by the
            // real ids, a final link followed. The mode's shape is decided
            // before the host (0, or a sum of 4, 2 and 1); windows answers
            // `unsupported` by name after it ([`access_call`]).
            "fs_access" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let mode = int_arg(args, 1, name)?;
                let answer = if (0..=7).contains(&mode) {
                    self.fs_contained(&path, name)
                        .and_then(|path| access_call(&path, mode))
                } else {
                    Err(FsErr::Row("invalid"))
                };
                self.fs_answer(name, answer.map(|()| Value::Unit), span)
            }
            // wolf-lang#804 (`[os.fs.sync]`, wolf-lang#796; wolf-interp#268):
            // the atomic save's two syncs. `fs_sync` on a handle
            // ([`FsTable::sync`]); `fs_sync_dir` answers windows
            // `unsupported` before the path is read (its directories are not
            // opened as files, ruling asked R4 A), then takes the path as every
            // path call does, and the host decides the rest ([`sync_dir`]).
            // The empty path is the host's to answer (`ENOENT`), never the
            // tree's root, which `""` joined onto it would name.
            "fs_sync" => {
                let fd = int_arg(args, 0, name)?;
                let answer = self.shared_fs().sync(fd).map(|()| Value::Unit);
                self.fs_answer(name, answer, span)
            }
            "fs_sync_dir" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let answer = if cfg!(windows) {
                    Err(FsErr::Row("unsupported"))
                } else if path.is_empty() {
                    sync_dir(Path::new(""))
                } else {
                    self.fs_contained(&path, name).and_then(|p| sync_dir(&p))
                };
                self.fs_answer(name, answer.map(|()| Value::Unit), span)
            }
            // wolf-lang#804 (`[os.fs.realpath]`, wolf-lang#797; wolf-interp#268): the
            // canonical name, `fs::canonicalize` — `realpath(3)` on unix,
            // `GetFinalPathNameByHandleW` on windows (the `\\?\` form), the
            // calls the clause names ([`Machine::fs_realpath`]).
            "fs_realpath" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let answer = self.fs_realpath(&path, name);
                let answer = self.fs_str(answer, name, span)?;
                self.fs_answer(name, answer, span)
            }
            // The three infallible predicates: the witnesses call them with
            // no `?` (`corpus/fs/roundtrip.lu`'s `gone: {!fs_exists(path)}`),
            // so they answer a bool and never a row. A path this machine
            // will not look at is still refused by name — a `false` there
            // would be a claim about the filesystem rather than about the
            // surface.
            "fs_exists" | "fs_is_dir" | "fs_is_file" => {
                let path = self.fs_path_arg(args, 0, name)?;
                let path = match self.fs_contained(&path, name) {
                    Ok(path) => path,
                    Err(FsErr::Outside(reason)) => return Err(Signal::Unsupported(reason)),
                    // NOT unreachable, and asserting it away was a panic this
                    // machine could be made to take: `fs_contained` is
                    // containment AND resolution, and resolution fails when
                    // the observation root cannot be made (a file planted at
                    // the parent's name, a read-only `TMPDIR`, a full disk).
                    // A predicate answers a bool and has no row to carry the
                    // failure in, and `false` would be a claim about the
                    // filesystem that this machine cannot make — so the
                    // honest answer is the by-name refusal.
                    Err(FsErr::Row(tag)) => {
                        return Err(Signal::Unsupported(format!(
                            "`{name}` cannot be served: this machine could not make the \
                             working directory an observed program's paths resolve against \
                             (`{tag}`)"
                        )));
                    }
                };
                Ok(Value::Bool(match name {
                    "fs_exists" => exists(&path),
                    "fs_is_dir" => is_dir(&path),
                    _ => is_file(&path),
                }))
            }
            other => Err(Signal::Unsupported(format!(
                "`{other}` is not an fs builtin this machine knows"
            ))),
        }
    }

    /// The fs handle table, behind its lock.
    fn shared_fs(&self) -> std::sync::MutexGuard<'_, FsTable> {
        self.files()
    }

    /// The private root an OBSERVED program's paths resolve against, or
    /// `None` for a live `lupin run`.
    ///
    /// The net tier reads it so a UNIX SOCKET path lands in the same
    /// directory as everything else the program writes.
    /// `corpus/net/unix_echo.lu` is why it has to: the witness removes a
    /// stale socket with `fs_remove`, binds it with `net_listen_unix`, and
    /// ends with `cleaned = !fs_exists(path)`. If the two families disagreed
    /// about the directory, the pre-clean would sweep a path nothing binds
    /// and `cleaned` would be vacuously true — the witness would pass while
    /// checking nothing, and a stale socket in the real cwd would fail the
    /// bind at random.
    ///
    /// Carries the unix-socket family's `cfg`: the net tier is its only
    /// reader, and `[os.net.unix]` is served on unix alone, so on windows
    /// this would be dead code and `-D warnings` red.
    #[cfg(unix)]
    pub(crate) fn fs_observation_base(&self) -> Result<Option<PathBuf>, Row> {
        // #213: a unix-socket path resolves against the moved directory too.
        if let Some(dir) = self.files().moved_cwd() {
            return Ok(Some(dir));
        }
        if self.is_live() {
            return Ok(None);
        }
        // `Ok(None)` is the LIVE sentinel and means "the user's own cwd", so
        // a failure here must never be collapsed into it: doing that bound a
        // socket in the user's real directory precisely when the sandbox
        // could not be built, which is the opposite of what the failure
        // should cause.
        self.files().resolve(Path::new(""), false).map(Some)
    }

    /// The directory this machine's relative paths resolve against — the
    /// answer `os_cwd` gives, so the two never disagree.
    ///
    /// # Errors
    ///
    /// `Err(())` when neither a private root nor the process cwd can be had;
    /// the caller turns that into `os_cwd`'s `io` row.
    pub(crate) fn fs_working_dir(&self) -> Result<PathBuf, ()> {
        // #213 (`[os.fs.chdir]`): once the program has moved it, the moved
        // directory is the answer.
        if let Some(dir) = self.files().moved_cwd() {
            return Ok(dir);
        }
        if self.is_live() {
            return std::env::current_dir().map_err(|_| ());
        }
        // `resolve` joins, and joining an EMPTY relative path appends a
        // separator — `os_cwd` would answer ".../012345abcdef/" where no
        // host's cwd ever carries a trailing one. Ask for the root itself.
        self.files().observation_root_path().map_err(|_| ())
    }

    /// #213 (`[os.fs.chdir]`): `os_chdir(path)`. The path is resolved and
    /// contained exactly as an fs call's (`[os.fs.path.domain]`: a directory
    /// outside the served tree is declined by name, as an open there is),
    /// canonicalized — the path `getcwd` would report — and must be a
    /// directory (`io` otherwise, the host's `ENOTDIR`). Search permission is
    /// not asked separately: this machine has no `unsafe` for `access(2)`,
    /// so a directory it may not enter answers `denied` only where the
    /// canonicalization itself is refused.
    pub(crate) fn os_chdir(&mut self, path: &str, span: Span) -> EvalOut {
        let name = "os_chdir";
        let answer = self.fs_contained(path, name).and_then(|candidate| {
            let canon = std::fs::canonicalize(&candidate).map_err(|e| {
                FsErr::Row(match e.kind() {
                    std::io::ErrorKind::NotFound => "not_found",
                    std::io::ErrorKind::PermissionDenied => "denied",
                    _ => "io",
                })
            })?;
            if !canon.is_dir() {
                return Err(FsErr::Row("io"));
            }
            self.files().set_cwd(plain_path(canon));
            Ok(Value::Unit)
        });
        self.fs_answer(name, answer, span)
    }

    /// #213 (`[os.proc.pipe]`): `os_pipe()` — the pair as a tuple.
    pub(crate) fn os_pipe(&mut self, span: Span) -> EvalOut {
        let answer = self.shared_fs().pipe().map(|(r, w)| {
            Value::Tuple(vec![
                super::value::Slot::live(Value::Int(r, IntTy::INT)),
                super::value::Slot::live(Value::Int(w, IntTy::INT)),
            ])
        });
        self.fs_answer("os_pipe", answer, span)
    }

    /// #213 (`[os.fs.isatty]`): `os_isatty(fd)`.
    pub(crate) fn os_isatty(&mut self, fd: i128, span: Span) -> EvalOut {
        let answer = self
            .shared_fs()
            .is_terminal(fd)
            .map(Value::Bool)
            .ok_or(FsErr::Row("io"));
        self.fs_answer("os_isatty", answer, span)
    }

    /// #236: `fs_set_mode` / `fs_create_dir_mode` past their shape — the
    /// host posture, then containment, then the call.
    #[cfg(unix)]
    fn fs_mode_call(&self, name: &str, path: &str, mode: i128) -> FsResult<()> {
        let bits = u32::try_from(mode).map_err(|_| FsErr::Row("invalid"))?;
        let resolved = self.fs_contained(path, name)?;
        if name == "fs_set_mode" {
            set_mode(&resolved, bits)
        } else {
            create_dir_mode(&resolved, bits)
        }
    }

    /// windows has no permission bits: `unsupported`, by name, whatever the
    /// path (`[os.fs.mode]`, `[os.fs.create.mode]`).
    #[cfg(not(unix))]
    fn fs_mode_call(&self, _name: &str, _path: &str, _mode: i128) -> FsResult<()> {
        Err(FsErr::Row("unsupported"))
    }

    /// #244: `fs_set_owner` past its shape — containment (the path's
    /// final link followed or not, as the call will), then the call.
    #[cfg(unix)]
    fn fs_owner_call(
        &self,
        name: &str,
        path: &str,
        uid: Option<u32>,
        gid: Option<u32>,
        follow: bool,
    ) -> FsResult<()> {
        let resolved = if follow {
            self.fs_contained(path, name)?
        } else {
            self.fs_contained_link(path, name)?
        };
        if follow {
            std::os::unix::fs::chown(&resolved, uid, gid)
        } else {
            std::os::unix::fs::lchown(&resolved, uid, gid)
        }
        .map_err(|e| owner_row(&e))
    }

    /// windows has no owner or group of this kind: `unsupported`, by
    /// name, whatever the path (`[os.fs.owner]`).
    #[cfg(not(unix))]
    fn fs_owner_call(
        &self,
        _name: &str,
        _path: &str,
        _uid: Option<u32>,
        _gid: Option<u32>,
        _follow: bool,
    ) -> FsResult<()> {
        Err(FsErr::Row("unsupported"))
    }

    /// #236: `fs_open_perm` past its shape.
    #[cfg(unix)]
    fn fs_open_perm_call(&self, name: &str, path: &str, open: i128, mode: i128) -> FsResult<Value> {
        let bits = u32::try_from(mode).map_err(|_| FsErr::Row("invalid"))?;
        let resolved = self.fs_contained_open(path, name, open)?;
        self.shared_fs()
            .open_perm(&resolved, open, bits)
            .map(|fd| Value::Int(fd, IntTy::INT))
    }

    #[cfg(not(unix))]
    fn fs_open_perm_call(
        &self,
        _name: &str,
        _path: &str,
        _open: i128,
        _mode: i128,
    ) -> FsResult<Value> {
        Err(FsErr::Row("unsupported"))
    }

    /// #236: `fs_symlink` past its shape.
    #[cfg(unix)]
    fn fs_symlink_call(&self, name: &str, target: &str, path: &str) -> FsResult<()> {
        let resolved = self.fs_contained_link(path, name)?;
        symlink(target, &resolved)
    }

    /// windows: `unsupported`, by name (`[os.fs.symlink]`).
    #[cfg(not(unix))]
    fn fs_symlink_call(&self, _name: &str, _target: &str, _path: &str) -> FsResult<()> {
        Err(FsErr::Row("unsupported"))
    }

    /// Containment AND resolution, as one method so every arm reads the same:
    /// the path is taken against this machine's working directory — the
    /// observation's private root ([`FsTable::observation_root`]), or the
    /// user's own cwd for a live run and for `lupin conform-run` — and served
    /// only where it RESOLVES inside that tree ([`resolves_inside`],
    /// `[os.fs.path.domain]`); anything else is declined by name.
    ///
    /// The two halves belong together: containment is what makes the root a
    /// real jail rather than a prefix, and it has to be decided on the
    /// resolved path — a lexical rule both refused `target/sub/../x`, which
    /// never leaves the tree, and served a symlink that does.
    fn fs_contained(&self, path: &str, name: &str) -> FsResult<PathBuf> {
        let candidate = contained(path, name)?;
        // #213 (`[os.fs.chdir]`): a relative path resolves against the moved
        // directory once there is one; containment is still decided against
        // the served tree, which a directory change does not move.
        let candidate = match self.files().moved_cwd() {
            Some(dir) if candidate.is_relative() && !path.is_empty() => dir.join(candidate),
            _ => candidate,
        };
        let live = self.is_live();
        let root = if live {
            std::env::current_dir().map_err(|_| {
                FsErr::Outside(format!(
                    "`{name}(\"{path}\")` cannot be served: this machine could not read the \
                     working directory it would resolve the path against"
                ))
            })?
        } else {
            self.files().observation_root_path().map_err(FsErr::Row)?
        };
        if !resolves_inside(&root, &candidate) {
            return Err(FsErr::Outside(outside_reason(name, path)));
        }
        self.files().resolve(&candidate, live).map_err(FsErr::Row)
    }

    /// No-follow resolves the parent, not a plain final link's target.
    /// Inspect the raw final component: Path::components normalizes trailing
    /// slashes and dots, but those force the host to resolve a directory.
    fn fs_contained_open(&self, path: &str, name: &str, open: i128) -> FsResult<PathBuf> {
        let plain_final = path
            .rsplit('/')
            .next()
            .is_some_and(|last| !matches!(last, "" | "." | ".."));
        if open & 16 != 0 && plain_final {
            self.fs_contained_link(path, name)
        } else {
            self.fs_contained(path, name)
        }
    }

    /// #218: containment for a call that does NOT follow the path's final
    /// component (`fs_lstat`, `fs_read_link`): the parent must resolve
    /// inside the served tree, and the last name is taken as written — a
    /// link inside the tree is served wherever it points, since reading it
    /// leaves nothing. A path whose last component is not a plain name
    /// (`..`, `.`, a root) takes the family's check.
    fn fs_contained_link(&self, path: &str, name: &str) -> FsResult<PathBuf> {
        let p = Path::new(path);
        match (p.parent(), p.file_name()) {
            (Some(parent), Some(last))
                if matches!(p.components().next_back(), Some(Component::Normal(_))) =>
            {
                let parent = parent.to_str().unwrap_or("");
                let parent = if parent.is_empty() { "." } else { parent };
                Ok(self.fs_contained(parent, name)?.join(last))
            }
            _ => self.fs_contained(path, name),
        }
    }

    /// wolf-lang#804 (`[os.fs.realpath]`): `fs_realpath(path)`. A query of names that
    /// reads no file's bytes and writes nothing — and still answered only
    /// inside the tree this machine serves (`[os.fs.path.domain]`): a path
    /// whose resolution leaves it, or whose canonical name lies outside it,
    /// is declined by name, as `fs_exists("/tmp")` is. Inside, the host
    /// decides every row ([`realpath_row`]), a loop of links within the tree
    /// included ([`Walk::Undecided`]); an answer that is not UTF-8 is `io`
    /// with no host number (a `str` holds UTF-8; `fs_read_link` is the
    /// byte-exact call). The empty path is the host's (`ENOENT`).
    fn fs_realpath(&self, path: &str, name: &str) -> FsResult<String> {
        if path.is_empty() {
            let error = std::fs::canonicalize("")
                .err()
                .unwrap_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound));
            return Err(realpath_row(&error));
        }
        let candidate = contained(path, name)?;
        let candidate = match self.files().moved_cwd() {
            Some(dir) if candidate.is_relative() => dir.join(candidate),
            _ => candidate,
        };
        let live = self.is_live();
        let root = if live {
            std::env::current_dir().map_err(|_| {
                FsErr::Outside(format!(
                    "`{name}(\"{path}\")` cannot be served: this machine could not read the \
                     working directory it would resolve the path against"
                ))
            })?
        } else {
            self.files().observation_root_path().map_err(FsErr::Row)?
        };
        let outside = || FsErr::Outside(outside_reason(name, path));
        match walk_from(&root, &candidate) {
            Walk::Inside
            | Walk::Undecided {
                stayed_inside: true,
            } => {}
            Walk::Outside
            | Walk::Undecided {
                stayed_inside: false,
            } => return Err(outside()),
        }
        let target = self.files().resolve(&candidate, live).map_err(FsErr::Row)?;
        let real = std::fs::canonicalize(&target).map_err(|e| realpath_row(&e))?;
        let tree = std::fs::canonicalize(&root).map_err(|e| realpath_row(&e))?;
        if !plain_path(real.clone()).starts_with(plain_path(tree)) {
            return Err(outside());
        }
        real.into_os_string()
            .into_string()
            .map_err(|_| FsErr::Row("io"))
    }

    /// A row becomes an error VALUE with a note; a by-name refusal becomes
    /// the honest `unsupported`. [`super::net`]'s `net_answer`, for the same
    /// reason it exists there: one funnel, so no arm can forget the note.
    /// Bytes a program writes to descriptor 1 or 2 (`[os.fs.std]`). An
    /// embedded observation uses the private capture. A live run holds the
    /// same stream lock as `print`/`eprint`, flushes their preceding bytes,
    /// and writes through a descriptor duplicate, so a host failure reaches
    /// the builtin's row rather than disappearing in the capture.
    ///
    /// The accepted prefix matters to `fs_copy_chunk`: only unwritten bytes
    /// can be put back at its source (`[os.fs.copy]`).
    fn std_capture(&mut self, fd: i128, bytes: &[u8]) -> (usize, FsResult<()>) {
        if self.shared.live_stdout {
            let (written, answer) = if fd == 1 {
                let mut out = std::io::stdout().lock();
                match out.flush() {
                    Ok(()) => self.shared_fs().copy_write(fd, bytes),
                    Err(error) => (0, Err(io_row(error))),
                }
            } else {
                let mut err = std::io::stderr().lock();
                match err.flush() {
                    Ok(()) => self.shared_fs().copy_write(fd, bytes),
                    Err(error) => (0, Err(io_row(error))),
                }
            };
            if fd == 1 {
                // Do not use write_out_bytes here: it would write the bytes
                // to the host twice and discard the second write's failure.
                let accepted = &bytes[..written];
                self.shared
                    .stdout
                    .lock()
                    .expect("stdout lock")
                    .extend_from_slice(accepted);
                self.shared.sched.stdout_mark(accepted);
            }
            return (written, answer);
        }
        if fd == 1 {
            self.write_out_bytes(bytes);
        } else {
            self.err_out_bytes(bytes);
        }
        (bytes.len(), Ok(()))
    }

    fn fs_answer(&mut self, name: &str, answer: FsResult<Value>, span: Span) -> EvalOut {
        match answer {
            Ok(value) => Ok(value),
            Err(FsErr::Row(tag)) => {
                // A row the call does not DECLARE is coarsened to `io`, which
                // every fs call declares. The host can say more than a
                // signature does — std maps `EEXIST`, `EXDEV`, `ENOENT`
                // wherever they occur — and a tag outside the declared row is
                // a tag no handler can name: its arm stops reading as a tag,
                // binds, and swallows every other row (wolf-interp#112's
                // measurement, where `fs_rename`'s `cross_device =>` arm
                // caught a plain `io`). The compiled lane coarsens the same
                // way (probed: `fs_create` under a missing parent is `io`).
                let declared = super::builtin::declared_row(name);
                let tag = if declared.contains(&tag) { tag } else { "io" };
                self.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`{name}` yields the `{tag}` row"),
                );
                // The tag rides with the raising builtin's whole declared
                // row so a downstream handler's arms discriminate
                // (wolf-interp#47).
                Ok(super::builtin::error_value(name, tag))
            }
            Err(FsErr::Outside(reason)) => Err(Signal::Unsupported(reason)),
        }
    }

    /// A `str` answer, charged to the current region.
    fn fs_str(&mut self, answer: FsResult<String>, what: &str, span: Span) -> EvalResult {
        Ok(match answer {
            Ok(text) => {
                let home = self.allocate(
                    span,
                    what,
                    super::region::ledger::str_bytes(text.len() as u64),
                )?;
                Ok(Value::Str(super::value::Str::built(text, Some(home))))
            }
            Err(err) => Err(err),
        })
    }

    /// A `List[byte]` answer, minted at EXACT capacity.
    ///
    /// A reader knows its length before it mints, so it pays no growth
    /// history — `[type.byte]`'s 1-byte stride and nothing else. This is what
    /// makes `memory/byte_producers_ledger.lu`'s `read_tight` relation hold
    /// ("at most the payload plus a header"); a byte list built by pushing
    /// would charge the doubling history and blow it.
    fn fs_byte_list(&mut self, answer: FsResult<Vec<u8>>, what: &str, span: Span) -> EvalResult {
        Ok(match answer {
            Ok(bytes) => {
                let home = self.allocate(
                    span,
                    what,
                    super::region::ledger::byte_buffer_bytes(bytes.len() as u64),
                )?;
                Ok(Value::list(
                    bytes
                        .into_iter()
                        .map(|b| super::value::Slot::live(Value::Byte(b)))
                        .collect(),
                    Some(ElemTy::Byte),
                    Some(home),
                ))
            }
            Err(err) => Err(err),
        })
    }

    /// The `str` argument at `at`, cloned off the value.
    fn fs_path_arg(&self, args: &[Value], at: usize, name: &str) -> Result<String, Signal> {
        self.fs_str_arg(args, at, name)
    }

    fn fs_str_arg(&self, args: &[Value], at: usize, name: &str) -> Result<String, Signal> {
        match args.get(at) {
            Some(Value::Str(s)) => Ok(s.text.clone()),
            other => Err(Signal::Unsupported(format!(
                "`{name}`'s argument {at} must be a `str`, got {}",
                other.map_or_else(|| "nothing".to_owned(), super::value::Value::kind)
            ))),
        }
    }
}

/// What [`Machine::fs_str`] and [`Machine::fs_byte_list`] hand back: a region
/// charge can trap, and that trap is not a row.
type EvalResult = Result<FsResult<Value>, Signal>;

/// The `int` argument at `at`, or the honest refusal.
fn int_arg(args: &[Value], at: usize, name: &str) -> Result<i128, Signal> {
    match args.get(at) {
        Some(Value::Int(v, _)) => Ok(*v),
        other => Err(Signal::Unsupported(format!(
            "`{name}`'s argument {at} must be an integer, got {}",
            other.map_or_else(|| "nothing".to_owned(), super::value::Value::kind)
        ))),
    }
}

/// The `List[byte]` payload at `at`.
///
/// The discipline is the net byte writer's, deliberately: an int outside the
/// octet is the declared `invalid` ROW (a program can handle it), while a
/// wrong TYPE is `unsupported` (the static tier owns it, and a row the call
/// never declared would give a handler an unresolvable arm).
#[allow(clippy::type_complexity)]
fn fs_bytes_arg(args: &[Value], at: usize, name: &str) -> Result<Result<Vec<u8>, Row>, Signal> {
    let Some(slots) = args.get(at).and_then(Value::seq_slots) else {
        return Err(Signal::Unsupported(format!(
            "`{name}` takes a path and a `List[byte]` payload"
        )));
    };
    let mut bytes = Vec::with_capacity(slots.len());
    for slot in slots {
        match &slot.value {
            Value::Byte(b) => bytes.push(*b),
            Value::Int(v, _) if (0..=255).contains(v) => {
                bytes.push(u8::try_from(*v).expect("checked 0..=255"));
            }
            Value::Int(..) => return Ok(Err("invalid")),
            other => {
                return Err(Signal::Unsupported(format!(
                    "`{name}`'s payload elements must be bytes, got {}",
                    other.kind()
                )));
            }
        }
    }
    Ok(Ok(bytes))
}

/// #213: `canonicalize`'s answer as the host's `getcwd` spells it. On
/// windows the call answers a verbatim path (`\\?\C:\…`, `\\?\UNC\…`)
/// the host's current-directory call never reports, so `os_cwd` after a
/// change back to the first directory would compare unequal (the compiler's
/// checked machine met exactly that: wolf-lang run 37555223637, windows job
/// 112579792864); the prefix is dropped. Elsewhere the path is the host's.
fn plain_path(p: PathBuf) -> PathBuf {
    if cfg!(windows) {
        let s = p.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\")
            && rest.as_bytes().get(1) == Some(&b':')
        {
            return PathBuf::from(rest);
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interrupted_read_is_retried_and_is_never_a_row() {
        // wolf-interp#110 item 3: a signal mid-read is not a failure of the
        // read. A reader that is interrupted twice and then answers must
        // hand back its bytes; any other error still surfaces on the first
        // attempt.
        struct Flaky {
            interruptions: usize,
            calls: usize,
        }
        impl Read for Flaky {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.calls += 1;
                if self.interruptions > 0 {
                    self.interruptions -= 1;
                    return Err(std::io::Error::from(std::io::ErrorKind::Interrupted));
                }
                buf[..3].copy_from_slice(b"abc");
                Ok(3)
            }
        }
        let mut flaky = Flaky {
            interruptions: 2,
            calls: 0,
        };
        let mut buf = [0u8; 8];
        assert_eq!(read_retrying(&mut flaky, &mut buf).expect("retried"), 3);
        assert_eq!(&buf[..3], b"abc");
        assert_eq!(flaky.calls, 3);

        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
            }
        }
        let err = read_retrying(&mut Broken, &mut buf).expect_err("not retried");
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
    }

    /// A scratch directory of this test's own, under the crate's `target/`.
    ///
    /// `CARGO_TARGET_TMPDIR` is an integration-test variable and does not
    /// exist for a lib unit test, so the manifest dir is the anchor. One
    /// directory per test, rebuilt each run, because these tests write real
    /// files and `cargo test` runs them in parallel.
    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("is48-fs-unit")
            .join(name);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).expect("stale scratch removed");
        }
        std::fs::create_dir_all(&dir).expect("scratch created");
        dir
    }

    #[test]
    fn the_mode_set_is_a_set_and_a_bad_mode_never_touches_the_filesystem() {
        // `[os.fs.open]`: "A mode outside the set is `invalid`, decided
        // BEFORE the filesystem is touched, so a bad mode is never a
        // half-done open."
        for mode in [0, 1, 2, 3, 4, 5] {
            assert!(open_options(mode).is_ok(), "mode {mode} is in the set");
        }
        for mode in [-1, 6, 99, i128::MAX, i128::MIN] {
            assert_eq!(open_options(mode).err(), Some("invalid"), "mode {mode}");
        }
    }

    #[test]
    fn a_bad_mode_beats_a_missing_path_to_the_answer() {
        // The ordering the clause fixes, as a test: the path below does not
        // exist, and the answer is still `invalid`, not `not_found`.
        let dir = scratch("fs-mode-order");
        let mut table = FsTable::default();
        let missing = dir.join("no-such-dir").join("x.txt");
        let answer = table.open(&missing, 99);
        assert!(matches!(answer, Err(FsErr::Row("invalid"))), "{answer:?}");
        let answer = table.open(&missing, 0);
        assert!(matches!(answer, Err(FsErr::Row("not_found"))), "{answer:?}");
    }

    #[test]
    fn a_forged_or_closed_handle_is_the_io_row() {
        // `corpus/fs/fstat.lu` pins both halves: `closed_is_io` and
        // `forged_is_io`.
        let dir = scratch("fs-handles");
        let path = dir.join("a.txt");
        write_text(&path, "12345").expect("written");
        let mut table = FsTable::default();

        for forged in [999_999, -1, i128::MIN] {
            assert!(matches!(table.fstat(forged), Err(FsErr::Row("io"))));
            assert!(matches!(table.close(forged), Err(FsErr::Row("io"))));
            assert!(matches!(table.read_text(forged, 4), Err(FsErr::Row("io"))));
        }
        // #171 (`[os.fs.std]`, wolf-lang#424): 0, 1 and 2 are the standard
        // streams — no open answers them, so `close` stays `io` there.
        // Since #211 (wolf-lang#405) the reads SERVE them: a read of zero
        // bytes answers the empty text without touching the stream, whatever
        // the test runner wired; `fstat` and the bytes themselves are not
        // asserted here, because what is on the descriptors is the runner's
        // (`tests/byte_surface.rs` wires them).
        for stream in 0..3 {
            assert!(matches!(table.close(stream), Err(FsErr::Row("io"))));
            assert!(matches!(table.read_text(stream, 0), Ok(text) if text.is_empty()));
        }

        let fd = table.open(&path, 0).expect("opens");
        assert!(table.fstat(fd).is_ok());
        table.close(fd).expect("closes");
        assert!(matches!(table.fstat(fd), Err(FsErr::Row("io"))));
        assert!(matches!(table.close(fd), Err(FsErr::Row("io"))));
    }

    #[test]
    fn a_handle_is_never_reused() {
        // The spent slot is what makes `closed_is_io` stable: if handles
        // were reused, a stale handle would silently address a live file.
        let dir = scratch("fs-no-reuse");
        let path = dir.join("a.txt");
        write_text(&path, "x").expect("written");
        let mut table = FsTable::default();
        let first = table.open(&path, 0).expect("opens");
        table.close(first).expect("closes");
        let second = table.open(&path, 0).expect("opens");
        assert_ne!(first, second, "a closed handle's number came back");
    }

    #[test]
    fn the_first_handle_is_three() {
        // #171 (`[os.fs.std]`, wolf-lang#424): 0, 1 and 2 are the standard
        // streams on every machine, so the first open answers 3 here and on
        // the compiled lanes alike (it was 1 here and 0 there).
        let dir = scratch("fs-first-handle");
        let path = dir.join("a.txt");
        write_text(&path, "x").expect("written");
        let mut table = FsTable::default();
        assert_eq!(table.open(&path, 0).expect("opens"), 3);
        assert_eq!(table.open(&path, 0).expect("opens"), 4);
    }

    #[test]
    fn a_read_past_the_end_is_the_eof_row_and_a_short_read_is_not() {
        // The row no corpus witness exercises (none of them reads twice).
        let dir = scratch("fs-eof");
        let path = dir.join("a.txt");
        write_text(&path, "12345").expect("written");
        let mut table = FsTable::default();
        let fd = table.open(&path, 0).expect("opens");
        // Short: wanted 16, got 5, and that is an ANSWER.
        assert_eq!(table.read_text(fd, 16).expect("reads"), "12345");
        // Now there is nothing left.
        assert!(matches!(table.read_text(fd, 16), Err(FsErr::Row("eof"))));
        assert!(matches!(table.read_bytes(fd, 16), Err(FsErr::Row("eof"))));
        // A zero-length read never asks the file, so it is never `eof`.
        assert_eq!(table.read_text(fd, 0).expect("zero reads"), "");
        table.close(fd).expect("closes");
    }

    #[test]
    fn bytes_that_are_not_text_are_the_utf8_row_on_both_readers() {
        // `corpus/fs/bytes_dirs.lu`'s "text refused" — with the tag named,
        // which the witness itself does not pin (it takes `_`).
        let dir = scratch("fs-utf8");
        let path = dir.join("b.bin");
        write_bytes(&path, &[128, 0, 255, 65]).expect("written");
        assert!(matches!(read_text(&path), Err(FsErr::Row("utf8"))));
        assert_eq!(read_bytes(&path).expect("reads"), vec![128, 0, 255, 65]);

        let mut table = FsTable::default();
        let fd = table.open(&path, 0).expect("opens");
        assert!(matches!(table.read_text(fd, 8), Err(FsErr::Row("utf8"))));
        table.close(fd).expect("closes");
    }

    #[test]
    fn the_six_modes_do_what_the_clause_says() {
        let dir = scratch("fs-modes");
        let mut table = FsTable::default();

        // 1: write, create, TRUNCATE.
        let truncated = dir.join("m1.txt");
        write_text(&truncated, "abcdef").expect("written");
        let fd = table.open(&truncated, 1).expect("opens");
        table.close(fd).expect("closes");
        assert_eq!(size(&truncated).expect("sized"), 0);

        // 2: append, create — two opens, neither reading what was there.
        let log = dir.join("m2.txt");
        for word in ["one|", "two"] {
            let fd = table.open(&log, 2).expect("opens");
            table.write(fd, word).expect("writes");
            table.close(fd).expect("closes");
        }
        assert_eq!(read_text(&log).expect("reads"), "one|two");

        // 3: read-write, create, NO truncate — and one shared cursor.
        let both = dir.join("m3.txt");
        write_text(&both, "abcdef").expect("written");
        let fd = table.open(&both, 3).expect("opens");
        assert_eq!(table.read_text(fd, 3).expect("reads"), "abc");
        table.write(fd, "XYZ").expect("writes");
        table.close(fd).expect("closes");
        assert_eq!(read_text(&both).expect("reads"), "abcXYZ");

        // 4: create-new, exclusive — the one atomicity every tier-1 target
        // promises, so a second one is `exists`.
        let fresh = dir.join("m4.txt");
        let fd = table.open(&fresh, 4).expect("opens");
        table.close(fd).expect("closes");
        assert!(matches!(table.open(&fresh, 4), Err(FsErr::Row("exists"))));

        // 5 on a REGULAR file is mode 0 in every respect — the parity
        // `corpus/fs/open_nonblock.lu` exists to pin.
        let plain = dir.join("m5.txt");
        write_text(&plain, "12345").expect("written");
        let zero = table.open(&plain, 0).expect("opens");
        let five = table.open(&plain, 5).expect("opens");
        assert_eq!(
            table.read_text(zero, 16).expect("reads"),
            table.read_text(five, 16).expect("reads")
        );
        assert_eq!(
            table.fstat(zero).expect("stats"),
            table.fstat(five).expect("stats")
        );
        table.close(zero).expect("closes");
        table.close(five).expect("closes");
    }

    #[test]
    fn an_append_handle_does_not_read_and_a_create_new_handle_does() {
        // Probed on the compiled lane at this pin; written down because it
        // is the one place the mode table is not symmetric.
        //
        // The ROW here was a host split until CI found it: the read fails
        // with `EBADF` on macOS and `ERROR_ACCESS_DENIED` on windows, and
        // forwarding the host's kind made this same program answer `io` on
        // one and `denied` on the other. [`io_row`] now answers `io` for
        // every handle-level failure, which is `[os.fs.fstat]`'s stated
        // posture and what the compiled lane answers.
        let dir = scratch("fs-mode-reads");
        let mut table = FsTable::default();
        let path = dir.join("a.txt");
        write_text(&path, "abc").expect("written");
        let appender = table.open(&path, 2).expect("opens");
        assert!(matches!(
            table.read_text(appender, 4),
            Err(FsErr::Row("io"))
        ));
        table.close(appender).expect("closes");

        let fresh = dir.join("new.txt");
        let fd = table.open(&fresh, 4).expect("opens");
        // Empty, so the read is `eof` — an ANSWER, not the `io` of a
        // handle that cannot read at all.
        assert!(matches!(table.read_text(fd, 4), Err(FsErr::Row("eof"))));
        table.close(fd).expect("closes");
    }

    #[test]
    fn fstat_reads_the_handle_and_agrees_with_the_path() {
        // `corpus/fs/fstat.lu`'s relations, as a unit test: the handle's
        // words are the path's words, in the path's units.
        let dir = scratch("fs-fstat");
        let path = dir.join("a.txt");
        write_text(&path, "12345").expect("written");
        let mut table = FsTable::default();
        let fd = table.open(&path, 0).expect("opens");
        let [kind, bytes, stamp] = table.fstat(fd).expect("stats");
        assert_eq!(kind, 0, "a regular file");
        assert_eq!(bytes, size(&path).expect("sized"));
        assert_eq!(stamp, modified_ms_of(&path).expect("stamped"));
        // Unit sanity, not clock precision — the witness's own relation.
        assert!(stamp > 1_577_836_800_000, "after 2020 in ms: {stamp}");
        table.close(fd).expect("closes");
    }

    #[cfg(unix)]
    #[test]
    fn fstat_calls_a_directory_handle_kind_one() {
        // Reachable on the unix hosts and not on windows, where `fs_open`
        // refuses a directory — `[os.fs.fstat]` states that split by name,
        // so the test carries the same `cfg` the clause does.
        let dir = scratch("fs-fstat-dir");
        let mut table = FsTable::default();
        let fd = table.open(&dir, 0).expect("a unix host opens a directory");
        assert_eq!(table.fstat(fd).expect("stats")[0], 1);
        table.close(fd).expect("closes");
    }

    #[test]
    fn a_listing_is_sorted_bytewise_and_keeps_hidden_entries() {
        // The promise `corpus/fs/bytes_dirs.lu` depends on, with the order
        // probed against the compiled lane spelled out.
        let dir = scratch("fs-listing");
        for name in ["b.txt", "A.txt", "_u.txt", ".hidden"] {
            write_text(&dir.join(name), "x").expect("written");
        }
        create_dir_all(&dir.join("zsub")).expect("made");
        assert_eq!(
            read_dir(&dir).expect("lists"),
            vec![".hidden", "A.txt", "_u.txt", "b.txt", "zsub"]
        );
    }

    #[test]
    fn the_path_calls_answer_the_rows_the_witnesses_pin() {
        let dir = scratch("fs-path-rows");
        let missing = dir.join("nope.txt");
        assert!(matches!(read_text(&missing), Err(FsErr::Row("not_found"))));
        assert!(matches!(read_bytes(&missing), Err(FsErr::Row("not_found"))));
        assert!(matches!(size(&missing), Err(FsErr::Row("not_found"))));
        assert!(matches!(
            modified_ms_of(&missing),
            Err(FsErr::Row("not_found"))
        ));
        assert!(matches!(remove(&missing), Err(FsErr::Row("not_found"))));
        assert!(matches!(read_dir(&missing), Err(FsErr::Row("not_found"))));
        assert!(matches!(
            remove_dir_all(&missing),
            Err(FsErr::Row("not_found"))
        ));
        assert!(matches!(
            rename(&missing, &dir.join("x.txt")),
            Err(FsErr::Row("not_found"))
        ));
        // A write into a directory chain that does not exist is the same row.
        assert!(matches!(
            write_text(&dir.join("no-such").join("x.txt"), "y"),
            Err(FsErr::Row("not_found"))
        ));
        // The predicates never raise.
        assert!(!exists(&missing));
        assert!(!is_dir(&missing));
        assert!(!is_file(&missing));
    }

    #[test]
    fn a_directory_read_as_text_is_a_row_and_never_a_panic() {
        let dir = scratch("fs-dir-as-text");
        // The tag is the host's (`io` everywhere this repository runs), and
        // what is pinned here is that it is a ROW: a directory handed to a
        // text reader never traps and never decodes to something.
        assert!(matches!(read_text(&dir), Err(FsErr::Row(_))));
        assert!(matches!(read_dir(&dir.join("a.txt")), Err(FsErr::Row(_))));
    }

    #[test]
    fn containment_is_resolved_not_lexical() {
        // `[os.fs.path.domain]` (wolf-lang#386): "a path that stays inside
        // the served tree after `..` is applied is inside it". The lexical
        // rule refused every `..`; the resolved one refuses only the paths
        // that land outside.
        let root = scratch("fs-resolved-containment");
        std::fs::create_dir_all(root.join("target").join("sub")).expect("a tree");
        let absolute = std::env::temp_dir().join("x");
        for bad in [
            absolute.to_str().expect("utf-8 temp dir"),
            "../x",
            "target/../../x",
            "target/sub/../../../x",
            "nothere/../../x",
        ] {
            assert!(!resolves_inside(&root, Path::new(bad)), "{bad}");
        }
        for good in [
            "target/x",
            "target/sub/x.txt",
            "x.txt",
            "./x.txt",
            "target/sub/../x",
            "target/../x",
            "a/b/../../c",
        ] {
            assert!(resolves_inside(&root, Path::new(good)), "{good}");
        }
        // The lexical half that is left admits every one of them — it names
        // devices, nothing else.
        for any in ["../x", "/tmp/x", "target/sub/../x"] {
            assert!(contained(any, "fs_open").is_ok(), "{any}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn containment_follows_symlinks_both_ways() {
        // "a relative path with no `..` that a symlink carries outside is
        // not [inside]" — and one that a symlink keeps inside is.
        let root = scratch("fs-resolved-symlinks");
        let outside = scratch("fs-resolved-symlinks-outside");
        std::fs::create_dir_all(root.join("target").join("in")).expect("a tree");
        std::os::unix::fs::symlink("in", root.join("target").join("in_link")).expect("in link");
        std::os::unix::fs::symlink(&outside, root.join("target").join("out_link"))
            .expect("out link");
        std::os::unix::fs::symlink("../..", root.join("target").join("up_link")).expect("up link");
        std::os::unix::fs::symlink("loop_b", root.join("loop_a")).expect("loop a");
        std::os::unix::fs::symlink("loop_a", root.join("loop_b")).expect("loop b");
        assert!(resolves_inside(&root, Path::new("target/in_link/x")));
        assert!(resolves_inside(&root, Path::new("target/in_link/../x")));
        assert!(!resolves_inside(&root, Path::new("target/out_link/x")));
        assert!(!resolves_inside(&root, Path::new("target/up_link/x")));
        // `..` after a link applies to where the link LED, as the host does:
        // `out_link/..` is the outside directory's parent, not `target/`.
        assert!(!resolves_inside(&root, Path::new("target/out_link/../x")));
        // A cycle the host would answer `ELOOP` for is undecidable here, and
        // undecidable is declined.
        assert!(!resolves_inside(&root, Path::new("loop_a/x")));
        // The root itself may be reached through a link: it is canonicalized.
        let via = scratch("fs-resolved-root-link");
        std::os::unix::fs::symlink(&root, via.join("root")).expect("root link");
        assert!(resolves_inside(
            &via.join("root"),
            Path::new("target/in_link/x")
        ));
    }

    #[test]
    fn containment_refuses_the_windows_device_names_on_every_host() {
        // They are `Component::Normal` to a path parser but resolve to
        // DEVICES on windows wherever they appear, so the lexical check has
        // to name them. Refused on every host, not only windows: a corpus
        // that admitted one on unix would pin a program the matrix cannot
        // run.
        for bad in [
            "NUL", "nul", "CON", "con.txt", "AUX", "PRN", "COM1", "com9", "LPT1", "LPT9",
            "sub/NUL", "NUL.txt", "CON .txt",
        ] {
            let answer = contained(bad, "fs_write_text");
            assert!(
                matches!(answer, Err(FsErr::Outside(_))),
                "{bad}: {answer:?}"
            );
        }
        // And the near misses stay admitted — the guard is a device list,
        // not a prefix ban.
        for good in [
            "console.txt",
            "communication.log",
            "com.txt",
            "COM0",
            "COM10",
            "nullable.rs",
            "prnt.txt",
            "auxiliary",
        ] {
            assert!(contained(good, "fs_open").is_ok(), "{good}");
        }
    }

    #[test]
    fn a_path_call_never_answers_a_row_it_does_not_declare() {
        // `exists` is `[os.fs.open]`'s mode-4 row and no PATH call declares
        // it, so a path call producing one would hand a program a tag its own
        // handler cannot match. `fs_create_dir_all` over an existing FILE is
        // the reachable case (std forwards `AlreadyExists` verbatim), and the
        // compiled lane answers `io` for it.
        let dir = scratch("fs-declared-rows");
        let file = dir.join("a.txt");
        write_text(&file, "x").expect("written");
        let answer = create_dir_all(&file);
        assert!(matches!(answer, Err(FsErr::Row("io"))), "{answer:?}");

        // The mapper itself, so the guarantee does not rest on one call.
        let already = std::io::Error::from(std::io::ErrorKind::AlreadyExists);
        assert!(matches!(path_row(&already), FsErr::Row("io")));
        // The kinds a path call DOES own are still forwarded.
        let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert!(matches!(path_row(&missing), FsErr::Row("not_found")));
        let refused = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(matches!(path_row(&refused), FsErr::Row("denied")));
    }

    #[test]
    fn a_root_that_cannot_be_made_is_a_row_and_never_a_panic() {
        // The observation root is built lazily, and everything that resolves
        // a path has to survive its failure: a file planted at the parent's
        // name, a read-only `TMPDIR`, a full disk. Asserting the failure away
        // was a panic this machine could be made to take.
        let mut table = FsTable::default();
        // A live run never builds a root at all, so it cannot fail.
        assert_eq!(
            table
                .resolve(Path::new("a.txt"), true)
                .expect("live resolves"),
            PathBuf::from("a.txt")
        );
        // And an observed one resolves under a root it really made.
        let resolved = table
            .resolve(Path::new("a.txt"), false)
            .expect("an observed run builds its root");
        assert!(resolved.is_absolute(), "{resolved:?}");
        assert!(resolved.ends_with("a.txt"));
        // The root itself carries no trailing separator, which is what
        // `os_cwd` answers.
        let root = table.observation_root_path().expect("a root");
        assert!(
            !root.to_string_lossy().ends_with(std::path::MAIN_SEPARATOR),
            "os_cwd would gain a trailing separator: {root:?}"
        );
        assert!(root.join("target").is_dir(), "the root is a project root");
        assert_eq!(
            root,
            plain_path(std::fs::canonicalize(&root).expect("canonical root")),
            "os_cwd must not expose a temp-directory alias"
        );
        let temp = plain_path(std::fs::canonicalize(std::env::temp_dir()).unwrap());
        assert_eq!(
            root.parent(),
            Some(temp.as_path()),
            "no socket-budget subdirectory"
        );
        let leaf = root.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            leaf.len(),
            12,
            "the observation leaf has a fixed byte budget"
        );
        assert!(
            leaf.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'v').contains(&b))
        );
        assert!(
            56 + 1 + leaf.len() + 1 + "target/is55-probe-4294967295.sock".len() <= 103,
            "a canonical Darwin temp directory must leave room for a full-width pid probe"
        );
        assert!(resolves_inside(&root, &root), "the cwd must admit itself");
        assert!(
            !resolves_inside(&root, &root.join("..")),
            "normalizing the root must not broaden containment"
        );
    }

    #[test]
    fn a_size_outside_int_is_the_io_row() {
        // `fs_size`'s rule, quoted by `[os.fs.fstat]`. Exercised through the
        // domain check itself, there being no way to mint a 2^63-byte file.
        let (low, high) = super::super::value::IntTy::INT.range();
        assert_eq!(in_int_domain(high), Ok(high));
        assert_eq!(in_int_domain(low), Ok(low));
        assert_eq!(in_int_domain(high + 1), Err("io"));
        assert_eq!(in_int_domain(low - 1), Err("io"));
    }

    /// Mode 5's whole reason for existing, on a REAL fifo.
    ///
    /// `[os.fs.open]`: a read open "PARKS on a fifo with no writer — the
    /// whole hand, until some writer appears", and mode 5 "answers AT ONCE:
    /// a handle, which `[os.fs.fstat]` then classifies as `kind` 2".
    ///
    /// This is the test that pins [`nonblock_flag`]'s hand-written constant:
    /// a wrong number leaves the open blocking and the test fails on the
    /// timeout instead of hanging CI. The language has no `mkfifo`, so the
    /// fifo is made with the host's tool — which is exactly why the clause
    /// says this case is the crate tests' and not a corpus witness's.
    #[cfg(unix)]
    #[test]
    fn a_fifo_with_no_writer_answers_at_once_under_mode_five() {
        use std::sync::mpsc;
        use std::time::Duration;

        let Some(_flag) = nonblock_flag() else {
            // A unix this table does not name: mode 5 is served as mode 0
            // by name, and there is nothing here to prove.
            return;
        };

        let dir = scratch("fs-fifo");
        let fifo = dir.join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(made, "the host's mkfifo built a fifo at {}", fifo.display());

        let (tx, rx) = mpsc::channel();
        let probe = fifo.clone();
        std::thread::spawn(move || {
            let mut table = FsTable::default();
            let answer = table.open(&probe, 5).map(|fd| table.fstat(fd));
            // A send failure means the receiver timed out and gave up; the
            // thread simply ends.
            let _ = tx.send(answer.map(|stat| stat.expect("the fifo stats")));
        });

        let answered = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("mode 5 answers at once on a fifo with no writer; it PARKED");
        let stat = answered.expect("a handle, not a row");
        // `[os.fs.fstat]`: a fifo is `kind` 2, "anything else".
        assert_eq!(stat[0], 2, "a fifo classifies as kind 2");
    }

    /// #218 (`[os.fs.stat]`, `[os.fs.readlink]`): a link against its target
    /// — lstat answers the link (kind 3, its size the target's length),
    /// stat the target; a dangling link is `not_found` to stat only; the
    /// record's unix words agree with the host's metadata.
    #[cfg(unix)]
    #[test]
    fn stat_and_lstat_and_readlink() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = scratch("fs-s218-stat");
        write_text(&dir.join("a"), "12345").expect("written");
        let _ = std::fs::remove_file(dir.join("ln"));
        let _ = std::fs::remove_file(dir.join("dangling"));
        std::os::unix::fs::symlink("a", dir.join("ln")).expect("linked");
        std::os::unix::fs::symlink("nope", dir.join("dangling")).expect("linked");
        let l = stat_path(&dir.join("ln"), false).expect("lstat");
        let t = stat_path(&dir.join("ln"), true).expect("stat");
        assert_eq!((l[0], l[1], t[0], t[1]), (3, 1, 0, 5));
        assert_eq!(l.len(), 20);
        assert_eq!(l[3] & 0x3ffff, 0x3ffff, "unix answers words 0..17");
        let md = std::fs::metadata(dir.join("a")).expect("meta");
        assert_eq!(t[10], i128::from(md.ino().cast_signed()));
        assert_eq!(t[4], i128::from(md.mode() & 0o7777));
        assert_eq!(
            (t[14], t[15]),
            (i128::from(md.mtime()), i128::from(md.mtime_nsec()))
        );
        assert!(matches!(
            stat_path(&dir.join("dangling"), true),
            Err(FsErr::Row("not_found"))
        ));
        assert_eq!(
            stat_path(&dir.join("dangling"), false).expect("lstat")[1],
            4
        );
        assert_eq!(read_link(&dir.join("ln")).expect("target"), b"a");
        assert!(matches!(
            read_link(&dir.join("a")),
            Err(FsErr::Row("invalid"))
        ));
        assert!(matches!(
            read_link(&dir.join("gone")),
            Err(FsErr::Row("not_found"))
        ));
    }

    /// wolf-interp#235: `exists` and `cross_device` leave the host's number
    /// behind like every other host refusal. Until #236 `fs_create_dir` and
    /// `fs_rename` matched those two kinds ahead of `path_row`, the only
    /// place the number was noted, so `os_error()` read 0 after them.
    #[test]
    fn exists_and_cross_device_note_the_hosts_number() {
        let dir = scratch("fs-235-os-error");
        HOST_ERROR.with(|c| c.set(0));
        assert!(matches!(create_dir(&dir), Err(FsErr::Row("exists"))));
        assert_ne!(HOST_ERROR.with(std::cell::Cell::get), 0, "EEXIST is noted");
        #[cfg(unix)]
        {
            // `EXDEV` is 18 on linux, macOS and freebsd; a second file
            // system is not a thing a unit test can make, so the mapping is
            // asked directly.
            HOST_ERROR.with(|c| c.set(0));
            let exdev = std::io::Error::from_raw_os_error(18);
            assert!(matches!(named_row(&exdev), FsErr::Row("cross_device")));
            assert_eq!(HOST_ERROR.with(std::cell::Cell::get), 18);
        }
    }

    /// #236 (`[os.fs.times]`): the nanosecond word chooses among three.
    #[test]
    fn the_time_words_decode() {
        assert_eq!(time_arg(5, 0), Some(TimeArg::At(5, 0)));
        assert_eq!(
            time_arg(-5, 999_999_999),
            Some(TimeArg::At(-5, 999_999_999))
        );
        assert_eq!(time_arg(77, -1), Some(TimeArg::Now));
        assert_eq!(time_arg(77, -2), Some(TimeArg::Leave));
        assert_eq!(time_arg(0, 1_000_000_000), None);
        assert_eq!(time_arg(0, -3), None);
        // One nanosecond before the epoch is a time the library holds
        // (in 100 ns steps on windows, so the witness there is 100).
        let before = system_time(-1, 999_999_900).expect("held");
        assert_eq!(
            UNIX_EPOCH
                .duration_since(before)
                .expect("before")
                .as_nanos(),
            100
        );
    }

    /// #236 (`[os.fs.link]`, `[os.fs.truncate]`), every host: a second name
    /// is the same file and never replaces; a length is set on a handle and
    /// a negative one is `invalid` before the handle is looked at.
    #[test]
    fn a_hard_link_and_a_length() {
        let dir = scratch("fs-s230-link-truncate");
        let (a, b) = (dir.join("a"), dir.join("b"));
        write_text(&a, "wolves").expect("written");
        hard_link(&a, &b).expect("linked");
        assert!(matches!(hard_link(&a, &b), Err(FsErr::Row("exists"))));
        assert!(matches!(
            hard_link(&dir.join("gone"), &dir.join("c")),
            Err(FsErr::Row("not_found"))
        ));
        write_text(&a, "more wolves").expect("rewritten");
        assert_eq!(read_text(&b).expect("read"), "more wolves");

        let mut table = FsTable::default();
        let fd = table.open(&dir.join("f"), 3).expect("opened");
        table.write(fd, "0123456789").expect("written");
        table.truncate(fd, 4).expect("shorter");
        assert_eq!(read_bytes(&dir.join("f")).expect("read"), b"0123");
        assert_eq!(table.tell(fd).expect("told"), 10, "the offset stays");
        table.truncate(fd, 6).expect("longer");
        assert_eq!(read_bytes(&dir.join("f")).expect("read"), b"0123\0\0");
        assert!(matches!(table.truncate(fd, -1), Err(FsErr::Row("invalid"))));
        assert!(matches!(
            table.truncate(999, -1),
            Err(FsErr::Row("invalid"))
        ));
        assert!(matches!(table.truncate(999, 0), Err(FsErr::Row("io"))));
        table.close(fd).expect("closed");
        assert!(matches!(table.truncate(fd, 0), Err(FsErr::Row("io"))));
    }

    /// #236 (`[os.fs.mode]`, `[os.fs.symlink]`, `[os.fs.times]`), unix: the
    /// bits become exactly the mode and a link is followed; a link stores
    /// its target verbatim and is never made over an entry; times are set
    /// to the nanosecond, one left alone; and a link's OWN times are
    /// refused by name, never answered with a row.
    #[cfg(unix)]
    #[test]
    fn a_mode_a_symlink_and_the_times() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = scratch("fs-s230-mode-link-times");
        let a = dir.join("a");
        write_text(&a, "12345").expect("written");
        symlink("a", &dir.join("ln")).expect("linked");
        symlink("../no/such/place", &dir.join("dangling")).expect("linked");
        assert_eq!(
            read_link(&dir.join("dangling")).expect("target"),
            b"../no/such/place"
        );
        assert!(matches!(
            symlink("b", &dir.join("dangling")),
            Err(FsErr::Row("exists"))
        ));
        assert!(matches!(
            symlink("a", &dir.join("no-dir").join("ln")),
            Err(FsErr::Row("not_found"))
        ));
        let mode = |p: &Path| std::fs::metadata(p).expect("meta").mode() & 0o7777;
        for bits in [0o600, 0o755, 0o4711, 0o644] {
            set_mode(&a, bits).expect("set");
            assert_eq!(mode(&a), bits);
        }
        set_mode(&dir.join("ln"), 0o640).expect("through the link");
        assert_eq!(mode(&a), 0o640);
        assert!(matches!(
            set_mode(&dir.join("dangling"), 0o600),
            Err(FsErr::Row("not_found"))
        ));

        let at = TimeArg::At(1_000_000_000, 123_456_789);
        set_times(&a, "a", at, TimeArg::At(1_500_000_000, 7), true).expect("both");
        set_times(
            &a,
            "a",
            TimeArg::Leave,
            TimeArg::At(1_600_000_000, 0),
            false,
        )
        .expect("one");
        let md = std::fs::metadata(&a).expect("meta");
        assert_eq!((md.atime(), md.atime_nsec()), (1_000_000_000, 123_456_789));
        assert_eq!((md.mtime(), md.mtime_nsec()), (1_600_000_000, 0));
        set_times(&a, "a", TimeArg::Leave, TimeArg::Now, true).expect("now");
        assert!(std::fs::metadata(&a).expect("meta").mtime() > 1_577_836_800);
        set_times(
            &dir,
            "d",
            TimeArg::Leave,
            TimeArg::At(1_400_000_000, 0),
            true,
        )
        .expect("a directory");
        assert_eq!(
            std::fs::metadata(&dir).expect("meta").mtime(),
            1_400_000_000
        );
        assert!(matches!(
            set_times(&dir.join("gone"), "gone", at, at, true),
            Err(FsErr::Row("not_found"))
        ));
        // The link itself: refused by name.
        match set_times(&dir.join("ln"), "ln", at, at, false) {
            Err(FsErr::Outside(reason)) => {
                assert!(reason.contains("AT_SYMLINK_NOFOLLOW"), "{reason}");
            }
            other => panic!(
                "a link's own times are refused by name: {:?}",
                other.is_ok()
            ),
        }
        // Followed, the same path sets the target.
        set_times(
            &dir.join("ln"),
            "ln",
            TimeArg::Leave,
            TimeArg::At(900_000_000, 3),
            true,
        )
        .expect("followed");
        let md = std::fs::metadata(&a).expect("meta");
        assert_eq!((md.mtime(), md.mtime_nsec()), (900_000_000, 3));
    }

    /// #218 (`[os.fs.readdir]`): the listing carries each entry's own kind
    /// and its name's bytes; the set is pinned, the order is the host's.
    #[cfg(unix)]
    #[test]
    fn entries_carry_kinds_and_names() {
        let dir = scratch("fs-s218-entries");
        create_dir_all(&dir.join("d")).expect("made");
        write_text(&dir.join("f"), "x").expect("written");
        let _ = std::fs::remove_file(dir.join("ln"));
        std::os::unix::fs::symlink("f", dir.join("ln")).expect("linked");
        let mut got = read_dir_entries(&dir).expect("lists");
        got.sort();
        assert_eq!(
            got,
            vec![b"\x00f".to_vec(), b"\x01d".to_vec(), b"\x03ln".to_vec()]
        );
    }

    #[test]
    fn timespec_floors_before_the_epoch() {
        use std::time::Duration;
        // Steps of 100 ns: windows' `SystemTime` counts 100 ns ticks, so a
        // 1 ns step is not representable there (plant run 37964240513,
        // windows smoke job 113936042378).
        assert_eq!(timespec(UNIX_EPOCH + Duration::new(5, 700)), Some((5, 700)));
        assert_eq!(
            timespec(UNIX_EPOCH - Duration::new(0, 100)),
            Some((-1, 999_999_900))
        );
    }
}

#[cfg(test)]
mod copy_write_is81 {
    use super::*;
    use std::io::{Error, ErrorKind};

    struct Sink {
        accepted: Vec<u8>,
        step: usize,
    }
    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.step += 1;
            match self.step {
                1 => Err(ErrorKind::Interrupted.into()),
                2 | 3 => {
                    self.accepted.extend_from_slice(&bytes[..2]);
                    Ok(2)
                }
                _ => Err(Error::from_raw_os_error(28)),
            }
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_partial_write_retains_its_prefix_and_retries_eintr() {
        let mut sink = Sink {
            accepted: Vec::new(),
            step: 0,
        };
        let (written, answer) = counted_write(&mut sink, b"abcdefgh");
        assert_eq!(written, 4);
        assert!(matches!(answer, Err(FsErr::Row("io"))));
        assert_eq!(sink.accepted, b"abcd");
        assert_eq!(HOST_ERROR.with(std::cell::Cell::get), 28);
    }

    #[test]
    fn zero_write_is_io_and_success_counts_every_byte() {
        let mut zero = std::io::Cursor::new([0u8; 0]);
        let (written, answer) = counted_write(&mut zero, b"a");
        assert_eq!(written, 0);
        assert!(matches!(answer, Err(FsErr::Row("io"))));
        let mut sink = Vec::new();
        let (written, answer) = counted_write(&mut sink, b"all");
        assert_eq!(written, 3);
        assert!(answer.is_ok());
        assert_eq!(sink, b"all");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dev_full_accepts_nothing_and_reports_enospc() {
        let mut full = OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("linux /dev/full");
        let (written, answer) = counted_write(&mut full, b"alpha\nbeta\ngamma\n");
        assert_eq!(written, 0);
        assert!(matches!(answer, Err(FsErr::Row("io"))));
        assert_eq!(HOST_ERROR.with(std::cell::Cell::get), 28);
    }
}
