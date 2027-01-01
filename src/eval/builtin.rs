//! The ambient prelude, with behavior attached.
//!
//! The compiler track resolves the corpus against a **names-only std/prelude
//! stub** (the compiler's finding: "print, print_raw, List, Map, Pool, Mutex, channel,
//! min, the region APIs, std.fs.read_text, plus provisional stand-ins like
//! worker/acquire"). The interpreter needs the same ambient name set in order
//! to run the same corpus — so this module mirrors that stub and gives the
//! subset a Tier-0 machine can honour real semantics.
//!
//! **The real std surface is pending spec/lock, so this moves.** Two rules keep
//! that from turning into invented language:
//!
//! 1. A name in the stub that this module cannot implement *faithfully* is left
//!    unimplemented, and using it is `unsupported` with the reason attached.
//!    Inventing semantics for `acquire()`/`release()` would put wolf-interp's
//!    guesses into a differential comparison against wolfc's guesses, and the
//!    resulting "divergence" would be about nothing.
//! 2. Anything defined here that the spec *does* pin — bounds-checked slicing
//!    and indexing (`[mem.ub.defined]`), `print`'s trailing newline
//!    (`corpus/hello.lu`'s directive) — cites the clause.

use crate::diag::Span;
use crate::trap::TrapKind;

use super::prov::UbRow;
use super::region::{SlotLife, ledger};
use super::rules::Rule;
use super::value::{ArithMode, ElemTy, HandleValue, IntTy, Slot, SlotState, Value};
use super::{Machine, Signal};

type BResult = Result<Value, Signal>;

fn unsupported(reason: impl Into<String>) -> BResult {
    Err(Signal::Unsupported(reason.into()))
}

/// wolf-lang `73ea338` env v0: a name the platform can hold — nonempty, no `=`, no NUL.
fn env_name_valid(name: &str) -> bool {
    !name.is_empty() && !name.contains('=') && !name.contains('\0')
}

/// The type of an `f64`'s encoding, `u64` (`[type.float.bits]`).
pub const F64_BITS_TY: IntTy = IntTy {
    bits: 64,
    signed: false,
    mode: ArithMode::Checked,
    literal: false,
};

/// Ambient single-segment names — the std stub this machine resolves against.
/// Public because sema's eager raise check must know what resolves.
pub const AMBIENT_NAMES: &[&str] = &[
    // [abi.c.variadic.builtins]: resolve, but never execute a C cursor.
    "va_start",
    "va_arg",
    "va_copy",
    "va_end",
    // Implemented here.
    "print",
    "print_raw",
    // The wolf-lang `5be3dd2` stderr writers: same fmt machinery, the OTHER stream —
    // stdout stays clean (`corpus/io/eprint.lu` is the pin; the record
    // hashes stdout only, stderr is the rich human channel, spec/06).
    "eprint",
    "eprint_raw",
    "List",
    "Map",
    "min",
    "max",
    "assert",
    // `Pool[T]()` is pinned: `[mem.shared.handle.1]` fixes the two-phase
    // shape ("`reserve()` yields a handle; `init(h, v)` fills it") and the
    // corpus locks the spelling, so `ad995d98` implements it.
    "Pool",
    // `fence(o)` (`[conc.mm.fence]`, wolf-lang#593; #201): the one prelude name wolf-lang#593
    // adds. Its call is the evaluator's (`eval::rawop`), read before the
    // operand, which is a mark; naming it here is what makes a user `fn
    // fence` shadow it (W0304).
    "fence",
    // In the stub, and deliberately not implemented: their semantics are
    // not in any pinned document, so this machine declines rather than
    // guesses. Naming them still resolves the *name*, which keeps the
    // failure "unsupported feature" instead of "unknown name".
    "Mutex",
    "channel",
    "worker",
    "acquire",
    "release",
    "zip",
    "region",
    // wolf-lang#202's accounting surface (`[mem.region.account.1/.2]`,
    // wolf-lang#187): the region's own byte ledger and the process-wide
    // live total. Pure — they read the memory model's own state, not an
    // ambient OS surface, so no capability and no sandbox category.
    "region_bytes",
    "live_region_bytes",
    // The wolf-lang `5be3dd2` and `17ba766` io/fs surface (`[os.fs]`, spec/11 §6 — #109). Until
    // 0.1.36 these five names resolved only so the refusal would read
    // "unsupported feature" instead of "unknown name": this machine had no
    // filesystem by design. A ruling retired
    // that posture — the tier is BUILT, over real files under the working
    // directory, from the clauses and the witnesses (see `eval::fs`).
    "fs_read_text",
    "fs_write_text",
    "fs_read_bytes",
    "fs_write_bytes",
    "fs_open",
    "fs_create",
    "fs_open_mode",
    "fs_read",
    "fs_read_chunk",
    "fs_write",
    "fs_fstat",
    "fs_fstat_record",
    "fs_close",
    "fs_remove",
    "fs_rename",
    "fs_exists",
    "fs_is_dir",
    "fs_is_file",
    "fs_size",
    "fs_modified_ms",
    "fs_read_dir",
    "fs_create_dir_all",
    "fs_remove_dir_all",
    // wolf-interp#112: the three std.fs calls 0.1.36 left unresolved — the
    // non-recursive halves of the two directory calls above, and the write
    // half of `fs_read_chunk`. (`fs_rename_atomic`, the issue's fourth name,
    // is no builtin on either machine: E0301 on wolf 0.2.14, and std.fs
    // names it only to say it does not exist.)
    "fs_create_dir",
    "fs_remove_dir",
    "fs_write_chunk",
    // #171 (wolf-lang#426): the handle's offset — `[os.fs.seek]`,
    // `[os.fs.tell]`, `[os.fs.read_at]`.
    "fs_seek",
    "fs_tell",
    "fs_read_at",
    // #211 (wolf-lang#417): the fused chunk copy, `[os.fs.copy]`.
    "fs_copy_chunk",
    // #218 (wolf-lang#625, #626): the full stat record by path, the link's
    // target and the unsorted typed listing — `[os.fs.stat]`,
    // `[os.fs.readlink]`, `[os.fs.readdir]`.
    "fs_stat",
    "fs_lstat",
    "fs_read_link",
    "fs_read_dir_entries",
    // #236 (wolf-lang#346, #698, #699, #700, #702): the calls that change a
    // file without writing its bytes — `[os.fs.mode]`, `[os.fs.create.mode]`,
    // `[os.fs.symlink]`, `[os.fs.link]`, `[os.fs.times]`, `[os.fs.truncate]`
    // — each through the standard library's own call, no `unsafe`.
    "fs_statfs",
    "fs_open_at",
    "fs_stat_at",
    "fs_lstat_at",
    "fs_remove_at",
    "fs_remove_dir_at",
    "fs_create_dir_at",
    "fs_symlink_at",
    "fs_link_at",
    "fs_read_dir_entries_at",
    // wolf-lang#1678: a rename between two held folders that never
    // replaces. Shapes and the targets with no such call are answered;
    // every other call is refused by name.
    "fs_rename_noreplace_at",
    "fs_set_mode_fd",
    "fs_set_mode",
    "fs_open_perm",
    "fs_create_dir_mode",
    "fs_symlink",
    "fs_link",
    "fs_set_times",
    "fs_truncate",
    // #244 (wolf-lang#701, `[os.fs.owner]`): a file's owner, by path and
    // on a handle — the standard library's `chown`, `lchown` and
    // `fchown`, no `unsafe`.
    "fs_set_owner",
    "fs_set_owner_fd",
    // wolf-lang#804 (wolf-lang#796, #797; wolf-interp#268): the atomic
    // save's two syncs and the canonical path — `[os.fs.sync]`,
    // `[os.fs.realpath]` — through the standard library's `sync_all` and
    // `canonicalize`, no `unsafe`.
    "fs_sync",
    "fs_sync_dir",
    "fs_realpath",
    // wolf-lang#848 (wolf-lang#848, `[os.fs.access]`; wolf-interp#278): may this
    // process do it, by its real ids — nix's safe `access(2)`.
    "fs_access",
    // `read_line` is NOT part of that landing and stays declined: stdin is
    // not a file, no clause names an injectable one, and nothing in the
    // pinned corpus calls it. Named here so the refusal still reads
    // "unsupported feature" rather than "unknown name".
    "read_line",
    // The wolf-lang `73ea338` os/env/time tier (0.1.7): env and time are implemented (the
    // checked-lane posture — overlay env, empty argv, X12 monotonic
    // anchor); the process trio is exec surface this machine declines by
    // design; the json kernels are wolf_mem's reference and are declined
    // rather than reimplemented-and-guessed.
    "env_args",
    // wolf-lang#904 (wolf-lang#904, `[os.env.argv]`; wolf-interp#295): the
    // invocation name and every argument as bytes, read from the argv
    // `conform-run --argv-hex` supplies.
    "env_arg0",
    "env_args_bytes",
    "env_get",
    // The wolf-lang `dae8ea0` net builtin tier (`e2dbd40d`): blocking TCP v0 over std::net,
    // loopback + port 0, rows never traps — see `eval::net` for the
    // semantics and their witnesses.
    "net_listen",
    // `[os.net.listen.opts]` / `[os.proc.inherit]` / `[os.net.wait]` (wolf-lang#240,
    // wolf-lang#234/#235/#127): the listener options, the child's half of
    // the descriptor handoff, and readiness over a SET. The handle
    // `net_listen_with` and `net_adopt_listener` answer is the ordinary
    // listener, so the rest of the tier serves it call for call and only
    // these three are new names.
    "net_listen_with",
    "net_adopt_listener",
    "net_wait",
    // `[os.net.unix]` (wolf-lang#236, wolf-lang#227): the second address family. The
    // rest of the tier serves a unix fd call for call, so only the two
    // binders are new names.
    "net_listen_unix",
    "net_connect_unix",
    "net_port",
    "net_accept",
    "net_connect",
    "net_read",
    "net_write",
    "net_read_bytes",
    "net_write_bytes",
    // `[os.net.writev]` / `[os.net.nodelay]` (wolf-lang#262, wolf-lang#254): the
    // gathered write, and the one stream option — with `TCP_NODELAY` ON by
    // default on every TCP stream this machine hands a program.
    "net_writev",
    // `[os.net.writev.head]` (wolf-lang#373, wolf-lang#299): the gather with a `str`
    // head.
    "net_writev_head",
    "net_nodelay",
    "net_close",
    "net_deadline",
    "env_set",
    // #224 (wolf-lang#534, `[os.env.unset]`): the removal `env_set` lacked.
    "env_unset",
    "os_cwd",
    // `[os.cpus]` (wolf-lang#240, wolf-lang#233): the machine's size. Named beside
    // `os_cwd` because it is the same capability — host state a running
    // process reads, never a constant a build folds in — and wolf-lang `17ba766`'s
    // `os_exe`, which the corpus first calls at this pin.
    "os_cpus",
    // wolf-lang#847 (wolf-lang#847, `[os.uname]`, `[os.proc.core]`; wolf-interp#277):
    // the host's name and architecture, and the core a process's end may
    // leave — through nix's safe `uname`, `getrlimit`/`setrlimit` and
    // `prctl(PR_SET_DUMPABLE)`, no `unsafe`.
    "os_name",
    "os_arch",
    // `[os.hostname]` (wolf 0.2.42; wolf-interp#401): the kernel's node name,
    // through the same safe `uname`.
    "os_hostname",
    "os_core_limit",
    "os_set_core_limit",
    "os_core_off",
    "os_exe",
    "os_exit",
    "os_spawn",
    // `[os.proc.inherit]` (wolf-lang#240, wolf-lang#235): the program named apart
    // from its arguments, and the descriptors it hands down.
    "os_spawn_with",
    // #213 (pelt's H2): the spawn with a descriptor map, the pipe, the
    // working directory's write half and the terminal question
    // (`[os.proc.fds]`, `[os.proc.pipe]`, `[os.fs.chdir]`, `[os.fs.isatty]`).
    "os_spawn_fds",
    "os_pipe",
    "os_chroot",
    "os_getpriority",
    "os_setpriority",
    "os_signal_action_one",
    "os_chdir",
    "os_isatty",
    // #224 (wolf-lang#534, `[os.proc.exec]`): replace the running program —
    // a direct `execve` with SIGPIPE back at its default in the
    // new image (#307), for descriptors 0..2.
    "os_exec",
    // #236 (wolf-lang#704, `[os.fs.umask]`): the file mode creation mask.
    // The name resolves and its SHAPE row is answered; a well-formed call
    // is refused by name — the standard library has no `umask`.
    "os_umask",
    // #217 (wolf-lang#622, pelt's H3): Ctrl-C and jobs. This machine
    // serves what std reaches without `unsafe` — a spawn into a process
    // group, a child's pid and its status by signal number, the poll and
    // the dispositions' SHAPE rows — and refuses the rest by name
    // (`[os.term.note]` R8): no `sigaction`, `tcsetpgrp` or `tcsetattr`.
    "os_signal_ignore",
    "os_signal_default",
    "os_signal_poll",
    // #264 (wolf-interp#259; `[os.signal.listen]`, `[os.signal.wait]`,
    // `[os.signal.raise]`): the first three of the family, which this
    // machine left unresolved. Their SHAPE rows are answered (#238's one
    // shape rule: `io`), and a well-formed call is refused by name — this
    // machine never listens (`[os.term.note]` R8).
    "os_signal_listen",
    "os_signal_wait",
    "os_signal_raise",
    "os_spawn_job",
    "os_proc_pid",
    "os_wait_status",
    "os_pgid",
    "os_term_foreground",
    "os_term_set_foreground",
    "os_term_mode",
    "os_term_set_mode",
    // wolf-lang#804 (wolf-lang#794, `[os.term.restore]`; wolf-interp#268): the
    // terminal restored at every exit the runtime owns. The name resolves
    // and its SHAPE rows are answered (and `io` for a handle that is no
    // terminal); a registration on a terminal is refused by name — the
    // restore is a `tcsetattr`, which std does not have.
    "os_term_restore_at_exit",
    // #238 (wolf-lang#679, #681, #691, #141; pelt's trap, kill, $$ and
    // $PPID): this machine serves this process's id and its parent's
    // (std's `process::id` and unix `parent_id`) and a meaning's number
    // (a per-OS table), reads every set's SHAPE, and refuses the send and
    // the disposition read by name — std has no `kill(pid, sig)` and no
    // `sigaction`.
    "os_signal_ignored",
    "os_signal_send",
    "os_signal_number",
    "os_pid",
    "os_ppid",
    // #252 (wolf-lang#739, #740, #741, #762): a signal to a
    // group and to every process, this process into a group, the host's
    // last signal number and real-time range, and a signal's words. The
    // names resolve and their SHAPE and HOST rows are answered; a
    // well-formed call is refused by name — std has no `kill(-pgid)`, no
    // `setpgid` on itself, no `SIGRTMIN` and no `strsignal`, and this
    // machine has no `unsafe`.
    "os_signal_send_group",
    "os_signal_send_all",
    "os_set_pgid",
    "os_signal_last",
    "os_signal_realtime",
    "os_signal_text",
    // #254 (wolf-lang#680; `[os.proc.poll]`, `[os.proc.wait.note]` R9): the
    // poll of the children. With no child left it answers `(-1, 0)` —
    // decided without the host; with one it is refused by name: std's
    // `try_wait` sees an end but never a stop, and this machine has no
    // `unsafe` for a `waitpid` with `WUNTRACED`.
    "os_wait_poll",
    // wolf-lang#789 (wolf-lang#783, #784; wolf-interp#261):
    // one meaning's disposition in the sending shape, and the end by a
    // signal. The names resolve and their SHAPE and HOST rows are
    // answered; a well-formed call is refused by name — std has no
    // `sigaction` and no `raise`, and this machine has no `unsafe`.
    "os_signal_ignore_one",
    "os_signal_default_one",
    "os_exit_signal",
    // wolf-lang#789 (wolf-lang#785; wolf-interp#263): the wait and
    // the poll that carry a core. The wait is std's, reading the end's
    // `core_dumped()`; the poll answers `(-1, 0)` with no child left and is
    // refused by name with one, as `os_wait_poll` is.
    "os_wait_status_core",
    "os_wait_poll_core",
    // wolf-lang#803 (`[os.proc.fork]`; wolf-interp#269): a child
    // that keeps running wolf code. The name resolves; a fork is refused
    // by name on a host that has one (std has no fork, and this machine
    // admits no `unsafe`) and windows answers the `unsupported` row.
    "os_fork",
    // wolf-lang#1089 (wolf-lang#1089; `[os.proc.session]`, `[os.term.session]`): a
    // child in a new session, this process into one, and its session id.
    // The names resolve; the spawn's SHAPE rows and windows' `unsupported`
    // row are answered, and every other call is refused by name — std has
    // no stable new-session spawn, no `setsid` on the calling process and no
    // `getsid`, and this machine admits no `unsafe`.
    "os_spawn_session",
    "os_setsid",
    "os_sid",
    // wolf-lang#1697: the session of another process. The numbers that
    // name none and the targets with no sessions are answered; every
    // other call is refused by name — std has no `getsid`.
    "os_sid_of",
    // wolf-lang#1091 (wolf-lang#1091; `[os.term.pty]`, `[os.term.size.set]`,
    // `[os.term.attr]`): a pseudo-terminal, its slave's name, the window's
    // size set, and one setting of a terminal by RFC 4254's opcode. The
    // names resolve; every row decided before a terminal is reached is
    // answered (the shapes, windows, the target's lacking ops, a set speed
    // outside the table, a closed, forged or non-terminal handle), and every
    // other call is refused by name — std has no `posix_openpt`, `ptsname`,
    // `tcgetattr`, `tcsetattr` or window-size `ioctl`, and this machine
    // admits no `unsafe`.
    "os_term_open_pty",
    "os_term_pty_name",
    "os_term_set_size",
    "os_term_attr",
    "os_term_set_attr",
    // wolf-lang#1102's second lane (wolf-lang#1102; `[os.ready.wait]`,
    // `[os.ready.set]`, `[os.net.write.some]`, `[os.net.peer.cred]`): one
    // wait over files, sockets and signals, the readiness set the kernel
    // holds, a send that says what it took, and a Unix-domain peer's
    // credentials. The names resolve; every row decided without a host call
    // this machine lacks is answered (the shapes, windows, a wait nothing
    // could end, a forged or closed element or handle, and every set number,
    // since no set can be made here), the send is served on the stream this
    // machine already holds non-blocking, and every other call is refused by
    // name — std has no `poll`, `epoll` or `kqueue`, its `peer_cred` is
    // unstable, and this machine admits no `unsafe`.
    "os_wait_ready",
    "os_ready_open",
    "os_ready_set",
    "os_ready_wait",
    "os_ready_close",
    "net_write_some",
    "net_peer_cred",
    // #244 (wolf-lang#633, #742; `[os.proc.ids]`, `[os.proc.ids.set]`): who
    // the process runs as, and the drop. The names resolve and their
    // SHAPE and HOST rows are answered; a well-formed call on a host that
    // has ids is refused by name — the standard library reads no user or
    // group id and sets none, and this machine has no `unsafe`.
    "os_uid",
    "os_euid",
    "os_gid",
    "os_egid",
    "os_groups",
    "os_set_ids",
    // #242 (wolf-lang#719, W05; pelt's line editor): the window's size,
    // the special characters and the wait on a descriptor and a signal
    // set need `ioctl`, `tcgetattr` and `poll` — none in std — so each is
    // refused by name after its shape (a refused set is `io`).
    "os_term_size",
    "os_term_chars",
    "os_signal_wait_fd",
    // wolf-lang#804 (wolf-lang#795, `[os.signal.wait.fds]`; wolf-interp#268): one
    // wait over several descriptors, a set and a deadline — its SHAPE rows,
    // then `io` for a closed or forged handle, then refused by name as the
    // one-descriptor wait is.
    "os_signal_wait_fds",
    "os_wait",
    "os_kill",
    "time_now_ms",
    "time_sleep_ms",
    "time_unix_ms",
    // wolf-lang#804 (wolf-lang#798, `[os.clock.ns]`; wolf-interp#268): the monotonic
    // clock at nanoseconds, from `time_now_ms`'s own anchor.
    "os_clock_ns",
    // [os.random]: this is real OS entropy even under --seed. A missing
    // table entry used to send it down the unresolved-name path (#284).
    "os_random",
    "json_valid",
    "json_get",
    "json_type",
    "json_len",
    // wolf-lang `e794ea7` (wolf-lang#58): the byte SOURCE. wolf-lang gave the language a byte
    // VIEW (`s.bytes()`) and deliberately no way back, because an unchecked
    // bytes-to-str path is the forging hole — "every `str` is valid UTF-8"
    // has to survive CONSTRUCTION, not only narrowing. This is the only
    // entry in the language that builds a `str` out of arbitrary numbers,
    // and it validates; its refusal is the `utf8` row, never a trap and
    // never a cast. Pure — no capability, no sandbox category.
    "str_from_utf8",
    // #211 (wolf-lang#411, `[mem.list.bytes]`): the bulk byte scan — `str`'s
    // `find` and `count` over a `List[byte]`. Pure.
    "bytes_find",
    "bytes_count",
    // `[type.float.bits]`: an `f64`'s encoding and the `f64` an encoding
    // names. Pure and total.
    "f64_bits",
    "f64_from_bits",
    // `[type.wrap.wide]` (wolf-lang#1666): both halves of a 64 by 64 bit
    // product. Pure and total, and never a value ([`never_a_value`]).
    MUL_WIDE,
    // #211 (wolf-lang#407, `[os.fs.error]`): the host's number for the
    // task's most recent fallible fs call, and its words. Beside the row,
    // never on it.
    "os_error",
    "os_error_text",
];

/// `[type.wrap.wide]`'s function, and the type of its operands and halves.
pub const MUL_WIDE: &str = "u64_mul_wide";
pub const MUL_WIDE_TY: IntTy = IntTy {
    bits: 64,
    signed: false,
    mode: ArithMode::Wrapping,
    literal: false,
};

/// Whether a builtin's clause refuses its name anywhere but as the callee of a
/// call. Others are refused so too (`[type.float.bits]`), and this machine
/// still runs those as values.
#[must_use]
pub fn never_a_value(name: &str) -> bool {
    name == MUL_WIDE
}

/// Ambient single-segment names. `None` means "not in the stub", which the
/// caller reports as an unresolved name.
#[must_use]
pub fn ambient(name: &str) -> Option<Value> {
    AMBIENT_NAMES
        .iter()
        .find(|candidate| **candidate == name)
        .map(|candidate| Value::Builtin(candidate))
}

/// The C functions this machine models as **host intrinsics**.
///
/// # The approximation, stated where it lives
///
/// `corpus/memory/unsafe_noalias.lu`, `corpus/memory/unsafe_ub_uaf.lu` and
/// `corpus/ffi.lu` open with `import c "stdlib.h"` and then call `c.malloc`,
/// `c.memset` and `c.free`. There is no FFI here and there will not be one: an
/// interpreter that dlopen'd libc would be comparing the *host's* allocator
/// against the compiler's, and `[proto.cmp.defined-divergence]` already says
/// layout observations are not a comparison surface. So these are modelled —
/// `malloc` mints an allocation inside the provenance machine, `free` kills
/// one, `memset` writes bytes — and the model is the *only* thing the oracle
/// claims. `docs/approximation-contract.md` §8 is the contract; the set is
/// deliberately small, and a C name outside it is `unsupported`, never guessed.
///
/// A block from the C allocator is C's until `c.free`: no region owns it,
/// whichever was current at the call (wolf-interp#487). The region that
/// `[mem.boundary.ffi]` lends a C call lasts for the call.
/// `[mem.prov.expose]`'s "wildcard pointers from FFI behave as exposed" is why
/// the root tag is exposed the moment it exists.
#[must_use]
pub fn c_intrinsic(name: &str) -> Option<&'static str> {
    const MODELLED: &[&str] = &["c.malloc", "c.calloc", "c.free", "c.memset", "c.memcpy"];
    MODELLED
        .iter()
        .copied()
        .find(|candidate| candidate.strip_prefix("c.") == Some(name))
}

/// Ambient dotted names: `std.fs.read_text`, and the `fs` binding `use std.fs`
/// leaves behind.
#[must_use]
pub fn ambient_dotted(head: &str, tail: &str) -> Option<Value> {
    match (head, tail) {
        ("std", "fs") | ("fs", "read_text") => Some(Value::Builtin("fs.read_text")),
        _ => None,
    }
}

/// Calls an ambient function.
///
/// # Errors
///
/// A trap, or `unsupported` for a stub name with no pinned semantics.
pub fn call(machine: &mut Machine, name: &str, args: Vec<Value>, span: Span) -> BResult {
    if matches!(name, "va_start" | "va_arg" | "va_copy" | "va_end") {
        return unsupported(crate::variadic::builtin_refusal(name));
    }
    // `[conc.cancel.c]` / `[conc.ffi.external]`: a C frame is never unwound
    // or interrupted. This machine's C surface is host intrinsics that
    // complete synchronously, so "the next safe point after return" is simply
    // the task's next blocking point — noted where a concurrent program can
    // observe it.
    if name.starts_with("c.") && machine.concurrent() {
        machine.note(
            Rule::CancelFfi,
            span,
            "entering a C intrinsic: running-external, never interrupted; cancellation waits \
             for the next runtime-owned blocking point",
        );
    }
    match name {
        // `corpus/hello.lu`: "`print` appends a newline; stdout matching ignores
        // the trailing one."
        "print" => {
            let text = args
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            machine.out(&format!("{text}\n"));
            Ok(Value::Unit)
        }
        "print_raw" => {
            let text = args
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("");
            machine.out(&text);
            Ok(Value::Unit)
        }
        // The wolf-lang `5be3dd2` stderr writers (`corpus/io/eprint.lu`): `eprint` mirrors
        // `print` (trailing newline; `eprint_raw` appends nothing) onto the
        // OTHER stream. One fmt machinery, two fds — the argument was
        // rendered by the same interpolation path `print`'s was. stderr is
        // the rich human channel and is never hashed or compared (spec/06),
        // so it follows stdout's pass-through discipline: the host stream is
        // written under `lupin run`'s live mode and stays quiet inside
        // embedded observers (the corpus walk, the differ, the explorer) —
        // a harness's own stderr is not the program's channel.
        "eprint" => {
            let text = args
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            machine.err_out(&format!("{text}\n"));
            Ok(Value::Unit)
        }
        "eprint_raw" => {
            let text = args
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("");
            machine.err_out(&text);
            Ok(Value::Unit)
        }
        // `read_line` alone keeps the old posture: stdin is not a file and
        // no clause names an injectable one, so the honest verdict is
        // `unsupported` with the construct named, never a mock.
        "read_line" => unsupported(format!(
            "`{name}` reads stdin; no pinned clause names an injectable stdin for this \
             machine, so it is declined rather than mocked (the fs tier itself landed at \
             is48 — see `eval::fs`)"
        )),
        // The wolf-lang `5be3dd2` and `17ba766` fs family (#109): one dispatch arm, the semantics in
        // `eval::fs`. No filesystem on wasm — the tier declines there, as
        // the net tier does.
        #[cfg(target_family = "wasm")]
        "fs_read_text"
        | "fs_write_text"
        | "fs_read_bytes"
        | "fs_write_bytes"
        | "fs_open"
        | "fs_create"
        | "fs_open_mode"
        | "fs_read"
        | "fs_read_chunk"
        | "fs_write"
        | "fs_fstat"
        | "fs_fstat_record"
        | "fs_close"
        | "fs_remove"
        | "fs_rename"
        | "fs_exists"
        | "fs_is_dir"
        | "fs_is_file"
        | "fs_size"
        | "fs_modified_ms"
        | "fs_read_dir"
        | "fs_create_dir_all"
        | "fs_remove_dir_all"
        | "fs_create_dir"
        | "fs_remove_dir"
        | "fs_write_chunk"
        | "fs_seek"
        | "fs_tell"
        | "fs_read_at"
        | "fs_copy_chunk"
        | "fs_stat"
        | "fs_lstat"
        | "fs_read_link"
        | "fs_read_dir_entries"
        | "fs_statfs"
        | "fs_open_at"
        | "fs_stat_at"
        | "fs_lstat_at"
        | "fs_remove_at"
        | "fs_remove_dir_at"
        | "fs_create_dir_at"
        | "fs_symlink_at"
        | "fs_link_at"
        | "fs_rename_noreplace_at"
        | "fs_read_dir_entries_at"
        | "fs_set_mode_fd"
        | "fs_set_mode"
        | "fs_open_perm"
        | "fs_create_dir_mode"
        | "fs_symlink"
        | "fs_link"
        | "fs_set_times"
        | "fs_truncate"
        | "fs_set_owner"
        | "fs_set_owner_fd"
        | "fs_sync"
        | "fs_sync_dir"
        | "fs_realpath" => unsupported(format!(
            "`{name}` is the s38/s90 fs tier; this wasm build has no filesystem to open, so \
             the tier is declined rather than mocked"
        )),
        #[cfg(not(target_family = "wasm"))]
        "fs_read_text"
        | "fs_write_text"
        | "fs_read_bytes"
        | "fs_write_bytes"
        | "fs_open"
        | "fs_create"
        | "fs_open_mode"
        | "fs_read"
        | "fs_read_chunk"
        | "fs_write"
        | "fs_fstat"
        | "fs_fstat_record"
        | "fs_close"
        | "fs_remove"
        | "fs_rename"
        | "fs_exists"
        | "fs_is_dir"
        | "fs_is_file"
        | "fs_size"
        | "fs_modified_ms"
        | "fs_read_dir"
        | "fs_create_dir_all"
        | "fs_remove_dir_all"
        | "fs_create_dir"
        | "fs_remove_dir"
        | "fs_write_chunk"
        | "fs_seek"
        | "fs_tell"
        | "fs_read_at"
        | "fs_copy_chunk"
        | "fs_stat"
        | "fs_lstat"
        | "fs_read_link"
        | "fs_read_dir_entries"
        | "fs_statfs"
        | "fs_open_at"
        | "fs_stat_at"
        | "fs_lstat_at"
        | "fs_remove_at"
        | "fs_remove_dir_at"
        | "fs_create_dir_at"
        | "fs_symlink_at"
        | "fs_link_at"
        | "fs_rename_noreplace_at"
        | "fs_read_dir_entries_at"
        | "fs_set_mode_fd"
        | "fs_set_mode"
        | "fs_open_perm"
        | "fs_create_dir_mode"
        | "fs_symlink"
        | "fs_link"
        | "fs_set_times"
        | "fs_truncate"
        | "fs_set_owner"
        | "fs_set_owner_fd"
        | "fs_sync"
        | "fs_sync_dir"
        | "fs_realpath"
        | "fs_access" => machine.fs_call(name, &args, span),
        // `[os.fs.error]` (#211, wolf-lang#407): the number the task's last
        // fallible fs call left (`Machine::fs_call` keeps it), and the
        // host's words for a number — std's rendering without its
        // ` (os error N)` suffix, the compiler's runtime word for word.
        "os_error" => Ok(Value::Int(machine.last_os_error(), IntTy::INT)),
        // wolf-web#59: `eval::fs` is not compiled for wasm (`mod fs` is
        // gated in eval/mod.rs), so the host's words for a number have no
        // host to come from; the arm declines there, as the fs tier does.
        #[cfg(target_family = "wasm")]
        "os_error_text" => unsupported(format!(
            "`{name}` asks the host for an error number's words; this wasm build has no \
             host to ask, so it is declined rather than mocked"
        )),
        #[cfg(not(target_family = "wasm"))]
        "os_error_text" => {
            let Some(Value::Int(code, _)) = args.first() else {
                return unsupported("`os_error_text` takes an `int`".to_owned());
            };
            produced_str(
                machine,
                super::fs::host_error_text(*code),
                "os_error_text",
                span,
            )
        }
        // `[mem.list.bytes]` (#211, wolf-lang#411): the scalar definition,
        // element for element — the compiled tiers vectorise the same
        // answer.
        "bytes_find" | "bytes_count" => {
            let Some(Value::List(items, _, _)) = args.first() else {
                return unsupported(format!("`{name}` takes a `List[byte]`"));
            };
            let Some(Value::Byte(needle)) = args.get(1) else {
                return unsupported(format!("`{name}`'s second argument is a `byte`"));
            };
            let needle = *needle;
            let is_needle = |slot: &Slot| matches!(slot.value, Value::Byte(b) if b == needle);
            if name == "bytes_count" {
                let n = items.iter().filter(|&slot| is_needle(slot)).count();
                return Ok(Value::Int(n as i128, IntTy::INT));
            }
            let Some(Value::Int(from, _)) = args.get(2) else {
                return unsupported("`bytes_find`'s third argument is an `int`".to_owned());
            };
            let hit = usize::try_from(*from)
                .ok()
                .filter(|&f| f < items.len())
                .and_then(|f| items.iter().skip(f).position(is_needle).map(|i| f + i));
            match hit {
                Some(i) => Ok(Value::Int(i as i128, IntTy::INT)),
                None => {
                    machine.note(Rule::ErrUnion, span, "`bytes_find` yields the `none` row");
                    Ok(error_value("bytes_find", "none"))
                }
            }
        }
        // `[type.float.bits]`: total over every bit pattern. `to_bits` and
        // `from_bits` are the host's moves, so a NaN keeps its sign, quiet
        // bit and payload. A literal argument adopts the parameter's type.
        "f64_bits" | "f64_from_bits" => {
            let [arg] = args.as_slice() else {
                return unsupported(format!(
                    "`{name}` takes 1 argument, but this call passes {} (the compiler's E0402)",
                    args.len()
                ));
            };
            match (name, arg) {
                ("f64_bits", Value::Float(x)) => {
                    Ok(Value::Int(i128::from(x.to_bits()), F64_BITS_TY))
                }
                ("f64_bits", Value::Int(v, t)) if t.literal => {
                    #[allow(clippy::cast_precision_loss)]
                    let x = *v as f64;
                    Ok(Value::Int(i128::from(x.to_bits()), F64_BITS_TY))
                }
                ("f64_from_bits", Value::Int(v, t)) if t.literal || *t == F64_BITS_TY => {
                    match u64::try_from(*v) {
                        Ok(bits) => Ok(Value::Float(f64::from_bits(bits))),
                        Err(_) => machine.fault(
                            TrapKind::Overflow,
                            Rule::ArithChecked,
                            span,
                            format!(
                                "the literal {v} is outside `u64`, `f64_from_bits`'s parameter"
                            ),
                        ),
                    }
                }
                ("f64_bits", other) => unsupported(format!(
                    "`f64_bits` takes an `f64`, got {} (the compiler's E0401)",
                    other.kind()
                )),
                (_, other) => unsupported(format!(
                    "`f64_from_bits` takes a `u64`, got {} (the compiler's E0401)",
                    other.kind()
                )),
            }
        }
        // `[type.wrap.wide]`: `low + high * 2^64` is the exact product of the
        // two values, each read as a number from 0 to 2^64 - 1. That product
        // is below 2^128, so the host's `u128` holds it.
        MUL_WIDE => {
            let [a, b] = args.as_slice() else {
                return unsupported(format!(
                    "`{name}` takes 2 arguments, but this call passes {} (the compiler's E0402)",
                    args.len()
                ));
            };
            let mut factors = [0_u128; 2];
            for (factor, arg) in factors.iter_mut().zip([a, b]) {
                *factor = match arg {
                    Value::Int(v, ty) if *ty == MUL_WIDE_TY && ty.holds(*v) => v.unsigned_abs(),
                    other => {
                        return unsupported(format!(
                            "`{name}` takes two `wrapping[u64]`, got {} (the compiler's E0401)",
                            other.kind()
                        ));
                    }
                };
            }
            let product = factors[0] * factors[1];
            let half = |bits: u128| {
                let bits = i128::from(bits as u64);
                Slot::live(Value::Int(bits, MUL_WIDE_TY))
            };
            Ok(Value::Tuple(vec![half(product), half(product >> 64)]))
        }
        // -- the wolf-lang `73ea338` os/env/time tier (0.1.7) ------------------------------
        //
        // env v0: the machine-local OVERLAY — `env_set` writes here and
        // `env_get` reads here, never the host's real environment, so the
        // same program observes the same answers on any machine (the
        // checked-lane posture; wolfgang's checked machine does the same).
        //
        // argv (`[os.env.argv]`, wolf-lang#904; wolf-interp#295) is the machine's
        // input, as the checked machine's is: `conform-run --argv-hex=HEX`,
        // argv[0] first, and ABSENT without it (never this process's own
        // arguments). `env_args()` is argv[1..] as text, machinery-minted
        // with no home as before; a non-UTF-8 argument it reads traps
        // `argument-utf8` naming the OS argv index. It never decodes
        // argv[0].
        "env_args" => {
            let argv = super::program_argv();
            let mut items = Vec::with_capacity(argv.len().saturating_sub(1));
            for (index, arg) in argv.iter().enumerate().skip(1) {
                match std::str::from_utf8(arg) {
                    Ok(text) => items.push(Slot::live(Value::Str(text.to_owned().into()))),
                    Err(_) => return argument_utf8(machine, index, span),
                }
            }
            Ok(Value::list(items, None, None))
        }
        // argv[0] as invoked, decoded alone; empty text when argv is absent.
        // Materialized in the ambient region, a `[mem.region.escape]` site
        // as `os_cwd` is.
        "env_arg0" => match super::program_argv().first() {
            None => produced_str(machine, String::new(), "env_arg0", span),
            Some(arg) => match std::str::from_utf8(arg) {
                Ok(text) => produced_str(machine, text.to_owned(), "env_arg0", span),
                Err(_) => argument_utf8(machine, 0, span),
            },
        },
        // Every argument, argv[0] first, as bytes: no decoding, no omitted
        // entry, no terminating NUL. Each byte list and the outer list are
        // made in the ambient region.
        "env_args_bytes" => {
            let argv = super::program_argv();
            let mut items = Vec::with_capacity(argv.len());
            for arg in argv {
                let home = machine.allocate(
                    span,
                    "env_args_bytes",
                    ledger::byte_buffer_bytes(arg.len() as u64),
                )?;
                items.push(Slot::live(Value::list(
                    arg.iter().map(|b| Slot::live(Value::Byte(*b))).collect(),
                    Some(ElemTy::Byte),
                    Some(home),
                )));
            }
            let home = machine.allocate(
                span,
                "env_args_bytes",
                ledger::container_bytes(items.len() as u64),
            )?;
            Ok(Value::list(items, None, Some(home)))
        }
        "env_get" => {
            let Some(Value::Str(name)) = args.first() else {
                return unsupported("`env_get` takes a variable name".to_owned());
            };
            if !env_name_valid(name) {
                machine.note(Rule::ErrUnion, span, "`env_get` yields the `invalid` row");
                return Ok(error_value("env_get", "invalid"));
            }
            match machine.env_read(name) {
                Some(value) => Ok(Value::Str(value.into())),
                None => {
                    machine.note(Rule::ErrUnion, span, "`env_get` yields the `missing` row");
                    Ok(error_value("env_get", "missing"))
                }
            }
        }
        "env_set" => {
            let (Some(Value::Str(name)), Some(Value::Str(value))) = (args.first(), args.get(1))
            else {
                return unsupported("`env_set` takes a name and a value".to_owned());
            };
            if !env_name_valid(name) {
                machine.note(Rule::ErrUnion, span, "`env_set` yields the `invalid` row");
                return Ok(error_value("env_set", "invalid"));
            }
            machine.env_write(name, value);
            Ok(Value::Unit)
        }
        // #224 (`[os.env.unset]`): a tombstone in the overlay; absent is
        // not an error (POSIX `unsetenv`), and `env_set`'s names are
        // `invalid` here too.
        "env_unset" => {
            let Some(Value::Str(name)) = args.first() else {
                return unsupported("`env_unset` takes a variable name".to_owned());
            };
            if !env_name_valid(name) {
                machine.note(Rule::ErrUnion, span, "`env_unset` yields the `invalid` row");
                return Ok(error_value("env_unset", "invalid"));
            }
            machine.env_remove(name);
            Ok(Value::Unit)
        }
        // The current directory is process state like env, no file being
        // opened or observed. The corpus asserts predicates over it, never
        // paths (host independence, `corpus/os/args_cwd.lu`).
        //
        // #109: it answers the SAME directory the fs tier resolves against,
        // so a program's world is coherent — an observed run sees its private
        // project root, a live `lupin run` sees the user's own cwd. Reporting
        // the process cwd while `fs_write_text("a.txt")` wrote somewhere else
        // would be a split no program should have to know about.
        #[cfg(not(target_family = "wasm"))]
        "os_cwd" => match machine.fs_working_dir() {
            Ok(dir) => produced_str(machine, dir.to_string_lossy().into_owned(), "os_cwd", span),
            Err(()) => {
                machine.note(Rule::ErrUnion, span, "`os_cwd` yields the `io` row");
                Ok(error_value("os_cwd", "io"))
            }
        },
        #[cfg(target_family = "wasm")]
        "os_cwd" => match std::env::current_dir() {
            Ok(dir) => produced_str(machine, dir.to_string_lossy().into_owned(), "os_cwd", span),
            Err(_) => {
                machine.note(Rule::ErrUnion, span, "`os_cwd` yields the `io` row");
                Ok(error_value("os_cwd", "io"))
            }
        },
        // `[os.cpus]` (wolf-lang#240, wolf-lang#233): the count of cores this process
        // may actually be SCHEDULED on, which on linux honours a cgroup
        // quota and an affinity mask — the clause's whole content, and the
        // reason it is not a `/proc/cpuinfo` row count. `available_parallelism`
        // reads the same sources the clause names (the quota and mask on
        // linux, `hw.ncpu` on macOS, `GetSystemInfo` on windows), so the
        // lanes agree on the NUMBER on one host rather than on a relation.
        // A host that cannot answer is the `io` row and never a silent 1.
        "os_cpus" => match std::thread::available_parallelism() {
            Ok(n) => Ok(Value::Int(n.get() as i128, IntTy::INT)),
            Err(_) => {
                machine.note(Rule::ErrUnion, span, "`os_cpus` yields the `io` row");
                Ok(error_value("os_cpus", "io"))
            }
        },
        // `[os.uname]` (wolf-lang#847; wolf-interp#277): what the KERNEL answers,
        // lowercased, Darwin as `macos`, `arm64`/`amd64` as linux spells
        // them; windows has no `uname` and answers `windows` and the build's
        // architecture. Read once a process. No row; the words are static.
        "os_name" => match super::host::host_words() {
            Some((name, _)) => Ok(Value::Str(name.to_owned().into())),
            None => unsupported("`os_name`: this host has no `uname` to read".to_owned()),
        },
        "os_arch" => match super::host::host_words() {
            Some((_, arch)) => Ok(Value::Str(arch.to_owned().into())),
            None => unsupported("`os_arch`: this host has no `uname` to read".to_owned()),
        },
        // `[os.hostname]` (wolf 0.2.42; wolf-interp#401): the kernel's node
        // name as the kernel holds it — `uname`'s `nodename`, every byte
        // before its first NUL, nothing added, removed or looked up — read on
        // every call and never kept. A name that is not UTF-8 is `utf8`,
        // never decoded lossily; a kernel that refuses the read is `io`, its
        // number in `os_error()` (`[os.fs.error]` names the call in its
        // family), which is 0 otherwise. Windows, and a host with no `uname`,
        // answer `unsupported`, as `os_name` reads the host it runs on. The
        // bytes are built in the ambient region, so the call is a
        // `[mem.region.escape]` site exactly as `os_cwd` is.
        "os_hostname" => {
            machine.set_last_os_error(0);
            match super::host::hostname() {
                super::host::Hostname::Name(bytes) => match String::from_utf8(bytes) {
                    Ok(name) => produced_str(machine, name, "os_hostname", span),
                    Err(_) => {
                        machine.note(Rule::ErrUnion, span, "`os_hostname` yields the `utf8` row");
                        Ok(error_value("os_hostname", "utf8"))
                    }
                },
                super::host::Hostname::Refused(code) => {
                    machine.set_last_os_error(code);
                    machine.note(Rule::ErrUnion, span, "`os_hostname` yields the `io` row");
                    Ok(error_value("os_hostname", "io"))
                }
                super::host::Hostname::Unsupported => {
                    machine.note(
                        Rule::ErrUnion,
                        span,
                        "`os_hostname` yields the `unsupported` row",
                    );
                    Ok(error_value("os_hostname", "unsupported"))
                }
            }
        }
        // `[os.proc.core]` (wolf-lang#847): the soft and hard core limit, bytes, -1
        // for unlimited; `unsupported` on windows.
        "os_core_limit" => match super::host::core_limit() {
            Some((soft, hard)) => Ok(Value::Tuple(vec![
                Slot::live(Value::Int(i128::from(soft), IntTy::INT)),
                Slot::live(Value::Int(i128::from(hard), IntTy::INT)),
            ])),
            None => {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    "`os_core_limit` yields the `unsupported` row",
                );
                Ok(error_value("os_core_limit", "unsupported"))
            }
        },
        // The order of refusal is the clause's: the SHAPE (`invalid` unless
        // each is -1 or 0 and up and the soft is at most the hard — an
        // unlimited soft under a finite hard included), then the host
        // (`unsupported` on windows), then the host's own answer (`denied`
        // for a raise of the hard limit it refuses).
        "os_set_core_limit" => {
            let (Some(Value::Int(soft, _)), Some(Value::Int(hard, _))) =
                (args.first(), args.get(1))
            else {
                return unsupported("`os_set_core_limit` takes two `int`s".to_owned());
            };
            let (soft, hard) = (*soft, *hard);
            let shaped = soft >= -1 && hard >= -1 && (hard == -1 || (0..=hard).contains(&soft));
            let tag = if !shaped {
                Some("invalid")
            } else {
                match (i64::try_from(soft), i64::try_from(hard)) {
                    (Ok(soft), Ok(hard)) => super::host::set_core_limit(soft, hard).err(),
                    _ => Some("invalid"),
                }
            };
            match tag {
                None => Ok(Value::Unit),
                Some(tag) => {
                    machine.note(
                        Rule::ErrUnion,
                        span,
                        format_args!("`os_set_core_limit` yields the `{tag}` row"),
                    );
                    Ok(error_value("os_set_core_limit", tag))
                }
            }
        }
        // No core whatever ends this process: on linux the dumpable
        // attribute to 0, elsewhere the soft limit to 0, keeping the hard.
        "os_core_off" => match super::host::core_off() {
            Ok(()) => Ok(Value::Unit),
            Err(tag) => {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`os_core_off` yields the `{tag}` row"),
                );
                Ok(error_value("os_core_off", tag))
            }
        },
        // wolf-lang `17ba766`'s `os_exe` (wolf-lang#69): the running executable's path. The
        // corpus calls it for the first time at the v0.2.5 pin
        // (`net/inherit_listener.lu` re-executes itself), and the honest
        // answer HERE is this binary — `lupin` is the process that is
        // running, and a wolf program interpreted by it has no separate
        // image. Witnesses assert predicates over the answer, never a path.
        "os_exe" => match std::env::current_exe() {
            Ok(path) => Ok(Value::Str(path.to_string_lossy().into_owned().into())),
            Err(_) => {
                machine.note(Rule::ErrUnion, span, "`os_exe` yields the `io` row");
                Ok(error_value("os_exe", "io"))
            }
        },
        // `os_exit` (wolf-lang `73ea338`): immediate termination with the code — defers do
        // NOT run (the documented contract), and the code masks to the
        // process range identically on both lanes. Inside a task tier the
        // builtin refuses: supervised teardown is the proc tier's job.
        "os_exit" => {
            let Some(Value::Int(code, _)) = args.first() else {
                return unsupported("`os_exit` takes an integer status".to_owned());
            };
            if machine.concurrent() {
                return unsupported(
                    "`os_exit` inside the task tier: supervised teardown is the proc                      tier's job ([conc.proc.kill])"
                        .to_owned(),
                );
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Err(Signal::Exit(code.rem_euclid(256) as u8))
        }
        // The wolf-lang `73ea338` process trio, over `std::process` (`e2dbd40d` — see `eval::os`
        // for the semantics and their witnesses). argv-array ONLY, stdin
        // the null device and stdout and stderr inherited (`[os.proc.spawn]`),
        // rows never traps: {not_found, denied, io} on spawn,
        // {signal, io} on wait (which REAPS), {io} on kill (which never
        // tombstones). No `std::process` on wasm: the tier declines there.
        #[cfg(target_family = "wasm")]
        "os_spawn"
        | "os_spawn_with"
        | "os_spawn_fds"
        | "os_pipe"
        | "os_chroot"
        | "os_getpriority"
        | "os_setpriority"
        | "os_signal_action_one"
        | "os_chdir"
        | "os_isatty"
        | "os_exec"
        | "os_umask"
        | "os_wait"
        | "os_kill"
        | "os_signal_ignore"
        | "os_signal_default"
        | "os_signal_poll"
        | "os_signal_listen"
        | "os_signal_wait"
        | "os_signal_raise"
        | "os_spawn_job"
        | "os_proc_pid"
        | "os_wait_status"
        | "os_pgid"
        | "os_term_foreground"
        | "os_term_set_foreground"
        | "os_term_mode"
        | "os_term_set_mode"
        | "os_signal_ignored"
        | "os_signal_send"
        | "os_signal_number"
        | "os_pid"
        | "os_ppid"
        | "os_term_size"
        | "os_term_chars"
        | "os_signal_wait_fd"
        | "os_uid"
        | "os_euid"
        | "os_gid"
        | "os_egid"
        | "os_groups"
        | "os_set_ids"
        | "os_signal_send_group"
        | "os_signal_send_all"
        | "os_set_pgid"
        | "os_signal_last"
        | "os_signal_realtime"
        | "os_signal_text"
        | "os_wait_poll"
        | "os_signal_ignore_one"
        | "os_signal_default_one"
        | "os_exit_signal"
        | "os_wait_status_core"
        | "os_wait_poll_core"
        | "os_term_restore_at_exit"
        | "os_signal_wait_fds"
        | "os_fork"
        | "os_spawn_session"
        | "os_setsid"
        | "os_sid"
        | "os_sid_of"
        | "os_term_open_pty"
        | "os_term_pty_name"
        | "os_term_set_size"
        | "os_term_attr"
        | "os_term_set_attr"
        | "os_wait_ready"
        | "os_ready_open"
        | "os_ready_set"
        | "os_ready_wait"
        | "os_ready_close" => unsupported(hosted_tier_decline(name)),
        // `[os.proc.inherit]` (wolf-lang#240, wolf-lang#235): the program named apart
        // from its arguments, and the descriptors it hands down.
        //
        // The EMPTY inherit set is served — the clause says it "is
        // `os_spawn` with the program named apart", and that is exactly what
        // it lowers to here. A NON-EMPTY set is refused BY NAME with the
        // construct wolf-lang#240 published, for the reason the clause gives the
        // checked machine: this is a binary INTERPRETING a program, so a
        // descriptor handed to "the program's child" would be handed to the
        // interpreter's child. (The mechanism seals it independently: the
        // handoff is a `pre_exec` hook running `dup2`, and this crate
        // forbids `unsafe`.) Never the `unsupported` ROW — that would be a
        // claim about the HOST, and both hosts this machine runs on serve
        // the handoff.
        #[cfg(not(target_family = "wasm"))]
        "os_spawn_with" => {
            machine.set_last_os_error(0);
            let (Some(Value::Str(exe)), Some(Value::List(args_list, _, _))) =
                (args.first(), args.get(1))
            else {
                return unsupported(
                    "`os_spawn_with` takes an executable `str`, a `List[str]` of arguments \
                     and a `List[int]` inherit set"
                        .to_owned(),
                );
            };
            let Some(Value::List(inherit, _, _)) = args.get(2) else {
                return unsupported(
                    "`os_spawn_with`'s third argument is the `List[int]` inherit set".to_owned(),
                );
            };
            if !inherit.is_empty() {
                return unsupported(
                    "fd inheritance across os_spawn_with in checked execution".to_owned(),
                );
            }
            let mut argv = Vec::with_capacity(args_list.len() + 1);
            argv.push(exe.text.clone());
            for slot in args_list.iter() {
                let Value::Str(part) = &slot.value else {
                    return unsupported(format!(
                        "`os_spawn_with`'s arguments hold {}, not `str`",
                        slot.value.kind()
                    ));
                };
                argv.push(part.text.clone());
            }
            let cwd = machine.files().moved_cwd();
            let (spawned, code) = {
                let mut children = machine.children();
                let answer = children.spawn_in(&argv, cwd.as_deref());
                (answer, children.spawn_error())
            };
            machine.set_last_os_error(code);
            match spawned {
                Ok(handle) => Ok(Value::Int(handle, IntTy::INT)),
                Err(tag) => {
                    machine.note(
                        Rule::ErrUnion,
                        span,
                        format_args!("`os_spawn_with` yields the `{tag}` row"),
                    );
                    Ok(error_value("os_spawn_with", tag))
                }
            }
        }
        // #213 (`[os.proc.pipe]`, `[os.fs.chdir]`, `[os.fs.isatty]`): the fs
        // tier's own table and working directory (`eval::fs`).
        #[cfg(not(target_family = "wasm"))]
        "os_pipe" => machine.os_pipe(span),
        // #315: recognize the host surface without changing this process's
        // root, priority, or signal dispositions. Shape precedes the refusal.
        #[cfg(not(target_family = "wasm"))]
        "os_chroot" | "os_getpriority" | "os_setpriority" | "os_signal_action_one" => {
            machine.set_last_os_error(0);
            if name == "os_signal_action_one" {
                let Some(Value::Int(m, _)) = args.first() else {
                    return unsupported(format!("`{name}` takes a meaning"));
                };
                if !sig_send_shape(*m, false) {
                    return Ok(error_value(name, "invalid"));
                }
            } else if name == "os_setpriority" {
                if !matches!(args.first(), Some(Value::Int(..))) {
                    return unsupported(format!("`{name}` takes an integer delta"));
                }
            } else if name == "os_chroot" && !matches!(args.first(), Some(Value::Str(..))) {
                return unsupported(format!("`{name}` takes a path"));
            }
            if crate::attrs::build_target().contains("-windows-") {
                return Ok(error_value(name, "unsupported"));
            }
            unsupported(format!(
                "`{name}` is declined by name: changing the interpreter's root or priority \
                 or querying signal actions is outside this machine's served host surface \
                 ([os.proc.chroot], [os.proc.priority], [os.signal.action.one])"
            ))
        }
        #[cfg(not(target_family = "wasm"))]
        "os_chdir" => {
            let Some(Value::Str(path)) = args.first() else {
                return unsupported("`os_chdir` takes a `str` path".to_owned());
            };
            let path = path.text.clone();
            machine.os_chdir(&path, span)
        }
        #[cfg(not(target_family = "wasm"))]
        "os_isatty" => {
            let Some(Value::Int(fd, _)) = args.first() else {
                return unsupported("`os_isatty` takes an integer handle".to_owned());
            };
            let fd = *fd;
            machine.os_isatty(fd, span)
        }
        // #236 (`[os.fs.umask]`): the process's file mode creation mask. The
        // SHAPE row first, as the clause orders it (`invalid`, a mask
        // outside 0o777); then this machine's own limit, by name and on
        // every host alike — the mask is set by the host's `umask` call,
        // the standard library has none, and this machine has no `unsafe`
        // to make one. (On windows the clause's answer is the `unsupported`
        // ROW; this machine refuses there too rather than serve the call on
        // the one host that has no mask.) It leaves `os_error()` alone, as
        // the clause says of an os call.
        #[cfg(not(target_family = "wasm"))]
        "os_umask" => {
            let Some(Value::Int(mask, _)) = args.first() else {
                return unsupported("`os_umask` takes an integer mask".to_owned());
            };
            if !(0..=0o777).contains(mask) {
                machine.note(Rule::ErrUnion, span, "`os_umask` yields the `invalid` row");
                return Ok(error_value("os_umask", "invalid"));
            }
            unsupported(
                "`os_umask` sets the process's file mode creation mask, which is the host's \
                 `umask` call; the standard library has none and this machine has no `unsafe` \
                 to make one, so the call is refused by name ([os.fs.umask], \
                 [os.fs.change.note] R10)"
                    .to_owned(),
            )
        }
        // #224 (`[os.proc.exec]`): replace the running program — here, this
        // interpreter. The clause's order: SHAPE (`invalid`), HOST
        // (`unsupported` on windows), then this machine's own limit, by
        // name — a target above 2 or a `-1` needs a descriptor placed or
        // closed with no safe call in std, as in `os_spawn_fds` — then the
        // SOURCES (`io`), then the program (`not_found`, `denied`, asked
        // before anything moves). Then the buffered stdout goes out and a
        // direct `execve` replaces the process (`exec_replace`); it returns
        // only on a failure, with the row the errno names.
        #[cfg(not(target_family = "wasm"))]
        "os_exec" => {
            let (
                Some(Value::Str(exe)),
                Some(Value::List(argv_list, _, _)),
                Some(Value::List(env_list, _, _)),
                Some(Value::List(map, _, _)),
            ) = (args.first(), args.get(1), args.get(2), args.get(3))
            else {
                return unsupported(
                    "`os_exec` takes an executable `str`, a `List[str]` argv, a `List[str]` \
                     environment and a `List[int]` descriptor map"
                        .to_owned(),
                );
            };
            let mut words = Vec::with_capacity(argv_list.len());
            for slot in argv_list.iter() {
                let Value::Str(part) = &slot.value else {
                    return unsupported(format!(
                        "`os_exec`'s argv holds {}, not `str`",
                        slot.value.kind()
                    ));
                };
                words.push(part.text.clone());
            }
            let mut entries = Vec::with_capacity(env_list.len());
            for slot in env_list.iter() {
                let Value::Str(part) = &slot.value else {
                    return unsupported(format!(
                        "`os_exec`'s environment holds {}, not `str`",
                        slot.value.kind()
                    ));
                };
                entries.push(part.text.clone());
            }
            let mut flat = Vec::with_capacity(map.len());
            for slot in map.iter() {
                let Value::Int(n, _) = &slot.value else {
                    return unsupported(format!(
                        "`os_exec`'s map holds {}, not `int`",
                        slot.value.kind()
                    ));
                };
                flat.push(*n);
            }
            let exe = exe.text.clone();
            match exec_answer(machine, &exe, &words, &entries, &flat) {
                Ok(tag) => {
                    machine.note(
                        Rule::ErrUnion,
                        span,
                        format_args!("`os_exec` yields the `{tag}` row"),
                    );
                    Ok(error_value("os_exec", tag))
                }
                Err(reason) => unsupported(reason),
            }
        }
        // #217 (`[os.signal.disp]`, `[os.signal.poll]`): a set's SHAPE is
        // every machine's — an empty set, or a bit outside the nine
        // meanings, is the `io` row. A well-formed disposition needs
        // `sigaction`, which this machine has no safe call for: refused by
        // name. A poll of a well-formed set answers 0 — this machine never
        // listens (`os_signal_listen` is declined), so nothing is ever
        // queued, which is the clause's own answer for a program that has
        // not listened.
        #[cfg(not(target_family = "wasm"))]
        "os_signal_ignore" | "os_signal_default" | "os_signal_poll" => {
            let Some(Value::Int(set, _)) = args.first() else {
                return unsupported(format!("`{name}` takes an integer meaning set"));
            };
            let set = *set;
            // #238 (wolf-lang#679, `[os.signal.set]`): one shape rule for
            // every set — non-empty, and every bit one of the twenty
            // listenable meanings (a poll refused only an ALL-unmapped set
            // before).
            let bad = set == 0 || set & !SIG_LISTENABLE != 0;
            if bad {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`{name}` yields the `io` row"),
                );
                return Ok(error_value(name, "io"));
            }
            if name == "os_signal_poll" {
                return Ok(Value::Int(0, IntTy::INT));
            }
            if cfg!(windows) {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`{name}` yields the `unsupported` row"),
                );
                return Ok(error_value(name, "unsupported"));
            }
            unsupported(format!(
                "`{name}` sets a signal's disposition: this machine admits no `unsafe` and \
                 std has no `sigaction` ([os.signal.disp], [os.term.note] R8)"
            ))
        }
        // #264 (wolf-interp#259): `[os.signal.listen]`, `[os.signal.wait]`
        // and `[os.signal.raise]`, at last resolved. The SHAPE is every
        // machine's (#238's one rule, `[os.signal.set]`): a listen or a wait
        // of an empty set, or of one holding a bit that is not a listenable
        // meaning, is `io`, and a raise of anything but ONE listenable
        // meaning is `io`, before any host is asked. A well-formed call is
        // refused by name, on every host: a listen arms a trampoline
        // (`sigaction`), a raise is `raise(3)`, std has neither and this
        // machine admits no `unsafe`, so it never listens — and a wait for
        // what nothing could deliver is refused rather than parked forever.
        #[cfg(not(target_family = "wasm"))]
        "os_signal_listen" | "os_signal_wait" | "os_signal_raise" => {
            let Some(Value::Int(m, _)) = args.first() else {
                return unsupported(format!("`{name}` takes an integer meaning set"));
            };
            let m = *m;
            let shaped = if name == "os_signal_raise" {
                m > 0 && m & (m - 1) == 0 && m & !SIG_LISTENABLE == 0
            } else {
                m != 0 && m & !SIG_LISTENABLE == 0
            };
            if !shaped {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`{name}` yields the `io` row"),
                );
                return Ok(error_value(name, "io"));
            }
            let (why, clause) = match name {
                "os_signal_listen" => (
                    "arms a signal's trampoline, which is `sigaction`: std has none",
                    "[os.signal.listen]",
                ),
                "os_signal_wait" => (
                    "waits for a delivered meaning, and this machine never listens (std has no \
                     `sigaction`), so nothing could arrive: refused rather than parked",
                    "[os.signal.wait]",
                ),
                _ => (
                    "delivers a meaning to this process, which is `raise(3)`: std has none",
                    "[os.signal.raise]",
                ),
            };
            unsupported(format!(
                "`{name}` {why}, and this machine admits no `unsafe` ({clause}, [os.term.note] R8)"
            ))
        }
        // #244 (wolf-lang#633, `[os.proc.ids]`): who the process runs as.
        // The clause's order: the HOST first (windows has no such ids: the
        // `unsupported` row), and then this machine's own limit, by name —
        // an id is the host's `getuid` family and the group list its
        // `getgroups`, the standard library has neither, and this machine
        // has no `unsafe` to make one.
        #[cfg(not(target_family = "wasm"))]
        "os_uid" | "os_euid" | "os_gid" | "os_egid" | "os_groups" => {
            // The bundle observes a fixed target, not the exporter's OS.
            // Neither branch calls the host: select the target's error
            // row or this machine's refusal before building the record.
            if crate::attrs::build_target().contains("-windows-") {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`{name}` yields the `unsupported` row"),
                );
                return Ok(error_value(name, "unsupported"));
            }
            unsupported(format!(
                "`{name}` reads who the process runs as, which is the host's `getuid`, \
                 `geteuid`, `getgid`, `getegid` or `getgroups` call; the standard library \
                 has none of them and this machine has no `unsafe` to make one, so the call \
                 is refused by name ([os.proc.ids], [os.proc.ids.note] R10)"
            ))
        }
        // #244 (wolf-lang#742, `[os.proc.ids.set]`): the drop. The clause's
        // order: SHAPE (`invalid`: an id outside 0..=4294967294, more than
        // 65536 groups), HOST (`unsupported`, by name, everywhere but linux
        // — which is the compiler's own answer on those hosts, so this
        // machine agrees with it there), and then this machine's own limit:
        // the three host calls and their read-back are not in the standard
        // library. It leaves `os_error()` alone.
        #[cfg(not(target_family = "wasm"))]
        "os_set_ids" => {
            let (
                Some(Value::Int(uid, _)),
                Some(Value::Int(gid, _)),
                Some(Value::List(groups, _, _)),
            ) = (args.first(), args.get(1), args.get(2))
            else {
                return unsupported(
                    "`os_set_ids` takes a user id, a group id and a `List[int]` of groups"
                        .to_owned(),
                );
            };
            let id = |v: &i128| (0..=ID_MAX).contains(v);
            let mut shaped = id(uid) && id(gid) && groups.len() <= GROUPS_MAX;
            for slot in groups.iter() {
                let Value::Int(g, _) = &slot.value else {
                    return unsupported(format!(
                        "`os_set_ids`'s groups hold {}, not `int`",
                        slot.value.kind()
                    ));
                };
                shaped = shaped && id(g);
            }
            if !shaped {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    "`os_set_ids` yields the `invalid` row",
                );
                return Ok(error_value("os_set_ids", "invalid"));
            }
            if cfg!(not(target_os = "linux")) {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    "`os_set_ids` yields the `unsupported` row",
                );
                return Ok(error_value("os_set_ids", "unsupported"));
            }
            unsupported(
                "`os_set_ids` changes who the process runs as, which is the host's `setgroups`, \
                 `setresgid` and `setresuid` calls and their read-back; the standard library \
                 has none of them and this machine has no `unsafe` to make one, so the call is \
                 refused by name ([os.proc.ids.set], [os.proc.ids.note] R10)"
                    .to_owned(),
            )
        }
        // #238 (wolf-lang#141, `[os.proc.self]`): this process's id —
        // the interpreter's, which is the program's here — and its
        // parent's, through std alone.
        #[cfg(not(target_family = "wasm"))]
        "os_pid" => Ok(Value::Int(i128::from(std::process::id()), IntTy::INT)),
        #[cfg(not(target_family = "wasm"))]
        "os_ppid" => {
            #[cfg(unix)]
            {
                Ok(Value::Int(
                    i128::from(std::os::unix::process::parent_id()),
                    IntTy::INT,
                ))
            }
            #[cfg(not(unix))]
            {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    "`os_ppid` yields the `unsupported` row",
                );
                Ok(error_value(name, "unsupported"))
            }
        }
        // #238 (wolf-lang#681, `[os.signal.ignored]`): reading a
        // disposition is `sigaction` with no new action — std has no such
        // call, so a unix host refuses by name; windows answers its row.
        #[cfg(not(target_family = "wasm"))]
        "os_signal_ignored" => {
            if crate::attrs::build_target().contains("-windows-") {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    "`os_signal_ignored` yields the `unsupported` row",
                );
                return Ok(error_value(name, "unsupported"));
            }
            unsupported(
                "`os_signal_ignored` reads a signal's disposition: this machine admits no \
                 `unsafe` and std has no `sigaction` ([os.signal.ignored], [os.term.note] R8)"
                    .to_owned(),
            )
        }
        // #238 (wolf-lang#141, `[os.signal.send]`): the SHAPE is every
        // machine's (`invalid`: a pid not above 0 or past a pid's width, a
        // meaning that is neither 0 nor one of the 28); then the HOST
        // (windows `unsupported`); then this machine's limit by name — std
        // sends no signal but SIGKILL, and only to a child it holds.
        #[cfg(not(target_family = "wasm"))]
        "os_signal_send" => {
            let (Some(Value::Int(pid, _)), Some(Value::Int(m, _))) = (args.first(), args.get(1))
            else {
                return unsupported("`os_signal_send` takes a pid and a meaning".to_owned());
            };
            let (pid, m) = (*pid, *m);
            if pid <= 0 || pid > i128::from(i32::MAX) || !sig_send_shape(m, true) {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    "`os_signal_send` yields the `invalid` row",
                );
                return Ok(error_value(name, "invalid"));
            }
            if cfg!(windows) {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    "`os_signal_send` yields the `unsupported` row",
                );
                return Ok(error_value(name, "unsupported"));
            }
            unsupported(
                "`os_signal_send` signals a process by id: this machine admits no `unsafe` and \
                 std has no `kill(pid, sig)` ([os.signal.send], [os.term.note] R8)"
                    .to_owned(),
            )
        }
        // #252 (wolf-lang#739, #740, #741, #762; `[os.signal.send.group]`,
        // `[os.signal.send.all]`, `[os.term.group]`, `[os.signal.host]`,
        // `[os.signal.text]`): the SHAPE is every machine's (`invalid`: a
        // group not above 1 or past a pid's width, a group to move into
        // below 0 or past it, a meaning `[os.signal.send]` refuses); then
        // the HOST (windows `unsupported`); then this machine's limit by
        // name. wolf-lang#789 (wolf-lang#787, wolf-interp#262): a
        // text's meaning may be 0 — signal 0, whose words are
        // `strsignal(0)`'s, glibc's `Unknown signal 0` — so 0 passes the
        // shape and is refused by name with the rest: the words are the C
        // library's, which this machine cannot ask, and a table of its own
        // would be a guess at the host (docs/approximation-contract.md
        // §6.20).
        #[cfg(not(target_family = "wasm"))]
        "os_signal_send_group"
        | "os_signal_send_all"
        | "os_set_pgid"
        | "os_signal_last"
        | "os_signal_realtime"
        | "os_signal_text" => {
            let int = |i: usize| match args.get(i) {
                Some(Value::Int(v, _)) => Some(*v),
                _ => None,
            };
            let width = |v: i128| v <= i128::from(i32::MAX);
            let shape_ok = match name {
                "os_signal_send_group" => {
                    let (Some(g), Some(m)) = (int(0), int(1)) else {
                        return unsupported(
                            "`os_signal_send_group` takes a group and a meaning".to_owned(),
                        );
                    };
                    g > 1 && width(g) && sig_send_shape(m, true)
                }
                "os_signal_send_all" => {
                    let Some(m) = int(0) else {
                        return unsupported("`os_signal_send_all` takes a meaning".to_owned());
                    };
                    sig_send_shape(m, true)
                }
                "os_set_pgid" => {
                    let Some(g) = int(0) else {
                        return unsupported("`os_set_pgid` takes a group id".to_owned());
                    };
                    g >= 0 && width(g)
                }
                "os_signal_text" => {
                    let Some(m) = int(0) else {
                        return unsupported("`os_signal_text` takes a meaning".to_owned());
                    };
                    sig_send_shape(m, true)
                }
                _ => true,
            };
            if !shape_ok {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`{name}` yields the `invalid` row"),
                );
                return Ok(error_value(name, "invalid"));
            }
            // As for process ids, both answers are host-call-free. Honor
            // the bundle's fixed observation target rather than leaking
            // the exporter's Windows error-row behavior into its records.
            if crate::attrs::build_target().contains("-windows-") {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`{name}` yields the `unsupported` row"),
                );
                return Ok(error_value(name, "unsupported"));
            }
            let why = match name {
                "os_signal_send_group" => "signals a process group: std has no `kill(-pgid, sig)`",
                "os_signal_send_all" => "signals every process: std has no `kill(-1, sig)`",
                "os_set_pgid" => "moves this process into a group: std has no `setpgid` on itself",
                "os_signal_last" | "os_signal_realtime" => {
                    "reads the C library's signal range: std has no `SIGRTMIN` or `SIGRTMAX`"
                }
                _ => "reads the C library's words for a signal: std has no `strsignal`",
            };
            let clause = match name {
                "os_signal_send_group" => "[os.signal.send.group]",
                "os_signal_send_all" => "[os.signal.send.all]",
                "os_set_pgid" => "[os.term.group]",
                "os_signal_text" => "[os.signal.text]",
                _ => "[os.signal.host]",
            };
            unsupported(format!(
                "`{name}` {why}, and this machine admits no `unsafe` ({clause}, \
                 [os.signal.group.note] R8)"
            ))
        }
        // wolf-lang#789 (wolf-lang#783, #784; `[os.signal.disp.one]`,
        // `[os.signal.exit]`; wolf-interp#261): the
        // SHAPE is every machine's — the sending shape (`[os.signal.send]`:
        // one bit of the table's 28, or a host number `-N`), never 0, and
        // for the two dispositions never `KILL` or `STOP`, by bit or by
        // number, which no process can catch or ignore: `invalid`. Then the
        // HOST (windows `unsupported`); then this machine's limit, by name
        //: a disposition is `sigaction`, and an end by a
        // signal is a `sigaction` back to the default and a `raise(3)`;
        // std has neither, and this machine admits no `unsafe`. (The
        // checked machine refuses the two fault meanings' dispositions and
        // every well-formed end by name too — measured, #264.)
        #[cfg(not(target_family = "wasm"))]
        "os_signal_ignore_one" | "os_signal_default_one" | "os_exit_signal" => {
            let Some(Value::Int(m, _)) = args.first() else {
                return unsupported(format!("`{name}` takes a meaning"));
            };
            let m = *m;
            let disposition = name != "os_exit_signal";
            if !sig_send_shape(m, false) || (disposition && sig_uncatchable(m)) {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`{name}` yields the `invalid` row"),
                );
                return Ok(error_value(name, "invalid"));
            }
            if cfg!(windows) {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`{name}` yields the `unsupported` row"),
                );
                return Ok(error_value(name, "unsupported"));
            }
            let (why, clause) = if disposition {
                (
                    "sets one signal's disposition: std has no `sigaction`",
                    "[os.signal.disp.one], [os.signal.gaps.note] R1",
                )
            } else {
                (
                    "ends this process by a signal, a `sigaction` back to the default and a \
                     `raise(3)`: std has neither",
                    "[os.signal.exit], [os.signal.gaps.note] R2",
                )
            };
            unsupported(format!(
                "`{name}` {why}, and this machine admits no `unsafe` ({clause}, \
                 [os.signal.group.note] R8)"
            ))
        }
        // #238 (`[os.signal.number]`): a meaning's number on this host,
        // from the table the host's ABI fixes (linux, macOS); `invalid`
        // for anything but one meaning; windows `unsupported`; any other
        // host refuses by name rather than guess.
        #[cfg(not(target_family = "wasm"))]
        "os_signal_number" => {
            let Some(Value::Int(m, _)) = args.first() else {
                return unsupported("`os_signal_number` takes a meaning".to_owned());
            };
            let m = *m;
            if !sig_one_sendable(m) {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    "`os_signal_number` yields the `invalid` row",
                );
                return Ok(error_value(name, "invalid"));
            }
            if cfg!(windows) {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    "`os_signal_number` yields the `unsupported` row",
                );
                return Ok(error_value(name, "unsupported"));
            }
            match host_signal_number(m) {
                Some(n) => Ok(Value::Int(n, IntTy::INT)),
                None => unsupported(
                    "`os_signal_number` on this host: lupin carries the linux and macOS \
                     numberings only ([os.signal.number])"
                        .to_owned(),
                ),
            }
        }
        // #254 (wolf-lang#680; `[os.proc.poll]`, `[os.proc.wait.note]` R9):
        // with no child left the poll's answer is decided without the
        // host, `(-1, 0)`, on every machine; with one, the answer needs
        // `waitpid(pid, WNOHANG | WUNTRACED)` — std's `try_wait` cannot see
        // a stop, and an answer that missed one would be wrong — so it is
        // refused by name.
        //
        // wolf-lang#789 (wolf-lang#785; wolf-interp#263):
        // `os_wait_poll_core` is the same poll with a core in the end, so it
        // answers and refuses exactly as `os_wait_poll` does.
        #[cfg(not(target_family = "wasm"))]
        "os_wait_poll" | "os_wait_poll_core" => {
            if !args.is_empty() {
                return unsupported(format!("`{name}` takes no argument"));
            }
            if machine.children().live() == 0 {
                return Ok(Value::Tuple(vec![
                    Slot::live(Value::Int(-1, IntTy::INT)),
                    Slot::live(Value::Int(0, IntTy::INT)),
                ]));
            }
            unsupported(format!(
                "`{name}` with a live child asks the host for a stop: std's `try_wait` \
                 sees an end but never a stop (no `waitpid` with `WUNTRACED`), and this machine \
                 admits no `unsafe` ([os.proc.poll], [os.proc.wait.note] R9)"
            ))
        }
        // #217 (`[os.proc.status]`): the child's pid, and how it ended.
        // wolf-lang#789 (wolf-lang#785; wolf-interp#263):
        // `os_wait_status_core` is the same wait with an end that dumped
        // core answered `-(256 + N)`; `os_wait_status` keeps `-N`.
        #[cfg(not(target_family = "wasm"))]
        "os_proc_pid" | "os_wait_status" | "os_wait_status_core" => {
            let Some(Value::Int(handle, _)) = args.first() else {
                return unsupported(format!("`{name}` takes an integer child handle"));
            };
            let handle = *handle;
            let answer = match name {
                "os_proc_pid" => machine.children().pid(handle),
                "os_wait_status" => machine.children().wait_status(handle),
                _ => machine.children().wait_status_core(handle),
            };
            match answer {
                Ok(v) => Ok(Value::Int(v, IntTy::INT)),
                Err(tag) => {
                    machine.note(
                        Rule::ErrUnion,
                        span,
                        format_args!("`{name}` yields the `{tag}` row"),
                    );
                    Ok(error_value(name, tag))
                }
            }
        }
        // #242 (wolf-lang#719, `[os.signal.wait.fd]`): the wait on a
        // descriptor and a signal set — its SHAPE as every machine reads
        // it (a set the shape rule refuses is `io`, then windows
        // `unsupported`); a wait itself needs `poll(2)` and this machine
        // never listens (`[os.term.note]` R8), so it is refused by name.
        #[cfg(not(target_family = "wasm"))]
        "os_signal_wait_fd" => {
            let Some(Value::Int(set, _)) = args.get(1) else {
                return unsupported(
                    "`os_signal_wait_fd` takes a handle and an integer meaning set".to_owned(),
                );
            };
            let set = *set;
            if set == 0 || set & !SIG_LISTENABLE != 0 {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    "`os_signal_wait_fd` yields the `io` row",
                );
                return Ok(error_value(name, "io"));
            }
            if cfg!(windows) {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    "`os_signal_wait_fd` yields the `unsupported` row",
                );
                return Ok(error_value(name, "unsupported"));
            }
            unsupported(
                "`os_signal_wait_fd` waits on a descriptor and a signal set: this machine \
                 admits no `unsafe`, std has no `poll`, and it never listens \
                 ([os.signal.wait.fd], [os.term.editor.note] R6)"
                    .to_owned(),
            )
        }
        // #217 (`[os.term]`): the terminal needs `tcgetpgrp`, `tcsetpgrp`,
        // `tcgetattr` and `tcsetattr`, and the group `getpgrp` — none in
        // std, so each is refused by name (R8). A mode's SHAPE is read
        // first, as on every machine: `invalid` (#242: FLOW 8 and EXTENDED
        // 16 are fields; wolf-lang#804, so are RAW_CR 32, RAW_OUTPUT 64
        // and STRIP8 128, each 0 in the usual setting — [`term_mode_shape`]).
        // #242's window size (`ioctl`) and special characters (`tcgetattr`)
        // likewise.
        #[cfg(not(target_family = "wasm"))]
        "os_pgid"
        | "os_term_foreground"
        | "os_term_set_foreground"
        | "os_term_mode"
        | "os_term_set_mode"
        | "os_term_size"
        | "os_term_chars" => {
            if name == "os_term_set_mode"
                && let Some(Value::Int(m, _)) = args.get(1)
                && !term_mode_shape(*m)
            {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    "`os_term_set_mode` yields the `invalid` row",
                );
                return Ok(error_value(name, "invalid"));
            }
            if crate::attrs::build_target().contains("-windows-") {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`{name}` yields the `unsupported` row"),
                );
                return Ok(error_value(name, "unsupported"));
            }
            if name == "os_term_set_mode" {
                let Some(Value::Int(fd, _)) = args.first() else {
                    return unsupported(format!("`{name}` takes a handle and a mode"));
                };
                if machine.files().is_terminal(*fd) != Some(true) {
                    return Ok(error_value(name, "io"));
                }
            }
            if name == "os_term_size" || name == "os_term_chars" {
                return unsupported(format!(
                    "`{name}` reads the terminal's settings (`ioctl`, `tcgetattr`): this \
                     machine admits no `unsafe` and std has no call for it ([os.term.size], \
                     [os.term.chars], [os.term.editor.note] R6)"
                ));
            }
            unsupported(format!(
                "`{name}` asks the terminal or the process group: this machine admits no \
                 `unsafe` and std has no call for it ([os.term], [os.term.note] R8)"
            ))
        }
        // wolf-lang#804 (wolf-lang#794, `[os.term.restore]`, R1 A
        // of `[os.editor.calls.note]`; wolf-interp#268): the restore
        // registered for every exit the runtime owns. Its order of refusal
        // is the clause's, and every step but the last needs no host call
        // this machine lacks: the mode's SHAPE (`invalid`, before the
        // handle), then windows (`unsupported`, as for every `[os.term]`
        // call), then a handle that is closed, forged or not a terminal
        // (`io` — std's `isatty` answers the last). A registration on a
        // terminal is refused by name: the restore is a `tcsetattr` at the
        // process's exit, std has no `tcsetattr`, and this machine admits no
        // `unsafe` (`[os.term.note]` R8).
        #[cfg(not(target_family = "wasm"))]
        "os_term_restore_at_exit" => {
            let (Some(Value::Int(fd, _)), Some(Value::Int(mode, _)), Some(Value::List(..))) =
                (args.first(), args.get(1), args.get(2))
            else {
                return unsupported(
                    "`os_term_restore_at_exit` takes a handle, a mode and a `List[byte]`"
                        .to_owned(),
                );
            };
            let row = if !term_mode_shape(*mode) {
                Some("invalid")
            } else if crate::attrs::build_target().contains("-windows-") {
                Some("unsupported")
            } else if machine.files().is_terminal(*fd) == Some(true) {
                None
            } else {
                Some("io")
            };
            if let Some(tag) = row {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`os_term_restore_at_exit` yields the `{tag}` row"),
                );
                return Ok(error_value(name, tag));
            }
            unsupported(
                "`os_term_restore_at_exit` registers a restore of a terminal's mode at the \
                 process's exit, which is `tcsetattr`: std has none, and this machine admits \
                 no `unsafe` ([os.term.restore], [os.editor.calls.note], [os.term.note] R8)"
                    .to_owned(),
            )
        }
        // wolf-lang#1091 (wolf-lang#1091; `[os.term.pty]`, `[os.term.pty.note]`): a
        // pseudo-terminal's pair, and its slave's name. The open has no shape:
        // a windows observation target answers the `unsupported` row, and
        // every other host refuses it by name. The name answers windows' row,
        // then `io` for a closed or forged handle; any other handle is refused
        // by name, since telling a master from a slave, a file or another
        // terminal is the host's `ptsname_r` to answer. std has no
        // `posix_openpt`, `grantpt`, `unlockpt` or `ptsname`, and this machine
        // admits no `unsafe`.
        #[cfg(not(target_family = "wasm"))]
        "os_term_open_pty" | "os_term_pty_name" => {
            let handle = if name == "os_term_pty_name" {
                let Some(Value::Int(fd, _)) = args.first() else {
                    return unsupported("`os_term_pty_name` takes an integer handle".to_owned());
                };
                Some(*fd)
            } else {
                if !args.is_empty() {
                    return unsupported("`os_term_open_pty` takes no argument".to_owned());
                }
                None
            };
            let row = if crate::attrs::build_target().contains("-windows-") {
                Some("unsupported")
            } else if let Some(fd) = handle
                && machine.files().is_terminal(fd).is_none()
            {
                Some("io")
            } else {
                None
            };
            if let Some(tag) = row {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`{name}` yields the `{tag}` row"),
                );
                return Ok(error_value(name, tag));
            }
            if name == "os_term_open_pty" {
                return unsupported(
                    "`os_term_open_pty` makes a pseudo-terminal and opens its master and its \
                     slave (`posix_openpt`, `grantpt`, `unlockpt`): std has no call for it, and \
                     this machine admits no `unsafe` ([os.term.pty], [os.term.pty.note])"
                        .to_owned(),
                );
            }
            unsupported(
                "`os_term_pty_name` asks the host for a master's slave name (`ptsname_r`): std \
                 has no call for it, and this machine admits no `unsafe` ([os.term.pty])"
                    .to_owned(),
            )
        }
        // wolf-lang#1091 (wolf-lang#1091; `[os.term.size.set]`, `[os.term.attr]`): the
        // window's size set, and one setting read or set by RFC 4254 section
        // 8's opcode (with RFC 8160's 42). The order of refusal is the
        // clauses', and every step before the terminal's own answer needs no
        // host call: the SHAPE (`invalid`: a size field outside 0..65535; an
        // op outside the vocabulary, or a set's value outside its op's range),
        // then the HOST (`unsupported`: a windows observation target, an op
        // the target's `termios` lacks, a set speed the runtime's table does
        // not name), then the HANDLE (`io`: closed, forged or not a terminal;
        // std's `IsTerminal` answers the last). A call that reaches a terminal
        // is refused by name: the size is a `TIOCSWINSZ` `ioctl` and the
        // settings `tcgetattr` and `tcsetattr`, none in std, and this machine
        // admits no `unsafe`. The target is the observation's, as for every
        // `[os.term]` call here.
        #[cfg(not(target_family = "wasm"))]
        "os_term_set_size" | "os_term_attr" | "os_term_set_attr" => {
            let arity = match name {
                "os_term_set_size" => 5,
                "os_term_attr" => 2,
                _ => 3,
            };
            let ints: Vec<i128> = args
                .iter()
                .filter_map(|v| match v {
                    Value::Int(n, _) => Some(*n),
                    _ => None,
                })
                .collect();
            if args.len() != arity || ints.len() != arity {
                return unsupported(format!("`{name}` takes {arity} integers"));
            }
            let (fd, rest) = (ints[0], &ints[1..]);
            let shaped = match name {
                "os_term_set_size" => rest.iter().all(|n| (0..=65_535).contains(n)),
                "os_term_attr" => term_op(rest[0]).is_some(),
                _ => term_op(rest[0]).is_some_and(|kind| term_value_shaped(kind, rest[1])),
            };
            let lacks = name != "os_term_set_size"
                && (term_op_lacking(rest[0])
                    || (name == "os_term_set_attr"
                        && term_op(rest[0]) == Some(TermOp::Speed)
                        && !TERM_SPEEDS.contains(&rest[1])));
            let row = if !shaped {
                Some("invalid")
            } else if crate::attrs::build_target().contains("-windows-") || lacks {
                Some("unsupported")
            } else if machine.files().is_terminal(fd) != Some(true) {
                Some("io")
            } else {
                None
            };
            if let Some(tag) = row {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`{name}` yields the `{tag}` row"),
                );
                return Ok(error_value(name, tag));
            }
            let why = match name {
                "os_term_set_size" => {
                    "sets a terminal's window size, a `TIOCSWINSZ` `ioctl`: std has no call for \
                     it, and this machine admits no `unsafe` ([os.term.size.set])"
                }
                "os_term_attr" => {
                    "reads one of a terminal's settings (`tcgetattr`): std has no call for it, \
                     and this machine admits no `unsafe` ([os.term.attr])"
                }
                _ => {
                    "sets one of a terminal's settings and reads it back (`tcsetattr`, \
                     `tcgetattr`): std has no call for either, and this machine admits no \
                     `unsafe` ([os.term.attr])"
                }
            };
            unsupported(format!("`{name}` {why}"))
        }
        // wolf-lang#1102's second lane (wolf-lang#1102; `[os.ready.wait]`,
        // `[os.ready.note]`): one wait over handles of both tables and a
        // meaning set, answering every ready element. Its rows in the
        // clause's order, each decided without the host: a non-zero set the
        // shape rule refuses `io`; a deadline below -1 `invalid`; a windows
        // observation target `unsupported`; a wait nothing could end (no
        // element, set 0, deadline -1) `io`; a negative element, or one that
        // names no live handle of its table (bit 61 a net handle, bit 62 write
        // interest), `io`. Every other wait is refused by name: the wait is
        // `poll(2)` over the descriptors and the hub's wake pipe, std has no
        // `poll`, and this machine never listens. The target is the
        // observation's, as for the session and pseudo-terminal calls.
        #[cfg(not(target_family = "wasm"))]
        "os_wait_ready" => {
            let (
                Some(Value::List(items, _, _)),
                Some(Value::Int(set, _)),
                Some(Value::Int(deadline, _)),
            ) = (args.first(), args.get(1), args.get(2))
            else {
                return unsupported(
                    "`os_wait_ready` takes a `List[int]` of elements, an integer meaning set and \
                     a deadline in ms"
                        .to_owned(),
                );
            };
            let mut entries = Vec::with_capacity(items.len());
            for slot in items.iter() {
                let Value::Int(entry, _) = &slot.value else {
                    return unsupported(format!(
                        "`os_wait_ready`'s elements hold {}, not an integer",
                        slot.value.kind()
                    ));
                };
                entries.push(*entry);
            }
            let row = if ready_set_refused(*set) {
                Some("io")
            } else if *deadline < -1 {
                Some("invalid")
            } else if crate::attrs::build_target().contains("-windows-") {
                Some("unsupported")
            } else if (entries.is_empty() && *set == 0 && *deadline == -1)
                || !entries.iter().all(|e| ready_element_live(machine, *e))
            {
                Some("io")
            } else {
                None
            };
            if let Some(tag) = row {
                machine.set_last_os_error(0);
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`os_wait_ready` yields the `{tag}` row"),
                );
                return Ok(error_value(name, tag));
            }
            unsupported(
                "`os_wait_ready` waits on handles of both tables and a meaning set, answering \
                 every ready one: that is `poll(2)` and the signal hub's wake pipe, std has no \
                 `poll`, this machine never listens, and it admits no `unsafe` \
                 ([os.ready.wait], [os.ready.note])"
                    .to_owned(),
            )
        }
        // wolf-lang#1102's second lane (wolf-lang#1102; `[os.ready.set]`): the
        // readiness set the kernel holds, in four calls. A set is an `epoll`
        // or `kqueue` object; std has neither, and this machine admits no
        // `unsafe`, so the open is refused by name (a windows observation
        // target answers its `unsupported` row first). No set can be made
        // here, so every set number is forged, which the clause answers
        // `io`: the change of an entry after its `invalid` and windows rows,
        // the wait after its set's shape, its deadline and windows, and the
        // close on every host ("where no set can be made every number is
        // forged").
        #[cfg(not(target_family = "wasm"))]
        "os_ready_open" | "os_ready_set" | "os_ready_wait" | "os_ready_close" => {
            let arity = match name {
                "os_ready_open" => 0,
                "os_ready_set" => 4,
                "os_ready_wait" => 3,
                _ => 1,
            };
            let ints: Vec<i128> = args
                .iter()
                .filter_map(|v| match v {
                    Value::Int(n, _) => Some(*n),
                    _ => None,
                })
                .collect();
            if args.len() != arity || ints.len() != arity {
                return unsupported(format!("`{name}` takes {arity} integers"));
            }
            let windows = crate::attrs::build_target().contains("-windows-");
            let tag = match name {
                "os_ready_open" if windows => "unsupported",
                "os_ready_open" => {
                    return unsupported(
                        "`os_ready_open` makes a readiness set the kernel holds (`epoll`, \
                         `kqueue`): std has neither, and this machine admits no `unsafe` \
                         ([os.ready.set], [os.ready.note])"
                            .to_owned(),
                    );
                }
                "os_ready_set" if !(0..=3).contains(&ints[2]) || ints[3] < 0 => "invalid",
                "os_ready_wait" if ready_set_refused(ints[1]) => "io",
                "os_ready_wait" if ints[2] < -1 => "invalid",
                "os_ready_set" | "os_ready_wait" if windows => "unsupported",
                _ => "io",
            };
            machine.set_last_os_error(0);
            machine.note(
                Rule::ErrUnion,
                span,
                format_args!("`{name}` yields the `{tag}` row"),
            );
            Ok(error_value(name, tag))
        }
        // wolf-lang#804 (wolf-lang#795, `[os.signal.wait.fds]`;
        // wolf-interp#268): one wait over several descriptors, a set and a
        // deadline. Its rows in the clause's order — a set the shape rule
        // refuses is `io` (as for `os_signal_wait_fd`), a deadline below -1
        // `invalid`, windows `unsupported`, a closed or forged handle `io` —
        // are each decided without the host. The wait itself is `poll(2)`
        // over the descriptors and a wake pipe a listener writes; std has no
        // `poll` and this machine never listens (`[os.term.note]` R8), so a
        // well-formed wait is refused by name.
        #[cfg(not(target_family = "wasm"))]
        "os_signal_wait_fds" => {
            let (
                Some(Value::List(fds, _, _)),
                Some(Value::Int(set, _)),
                Some(Value::Int(deadline, _)),
            ) = (args.first(), args.get(1), args.get(2))
            else {
                return unsupported(
                    "`os_signal_wait_fds` takes a `List[int]` of handles, an integer meaning set \
                     and a deadline in ms"
                        .to_owned(),
                );
            };
            let handles: Vec<i128> = fds
                .iter()
                .filter_map(|slot| match &slot.value {
                    Value::Int(h, _) => Some(*h),
                    _ => None,
                })
                .collect();
            let row = if *set == 0 || *set & !SIG_LISTENABLE != 0 {
                Some("io")
            } else if *deadline < -1 {
                Some("invalid")
            } else if cfg!(windows) {
                Some("unsupported")
            } else if handles.len() != fds.len() || {
                let mut files = machine.files();
                !handles.iter().all(|h| files.names_a_stream(*h))
            } {
                Some("io")
            } else {
                None
            };
            if let Some(tag) = row {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`os_signal_wait_fds` yields the `{tag}` row"),
                );
                return Ok(error_value(name, tag));
            }
            unsupported(
                "`os_signal_wait_fds` waits on descriptors, a signal set and a deadline: this \
                 machine admits no `unsafe`, std has no `poll`, and it never listens \
                 ([os.signal.wait.fds], [os.editor.calls.note], [os.term.note] R8)"
                    .to_owned(),
            )
        }
        // wolf-lang#803 (wolf-lang `[os.proc.fork]`, `[os.proc.fork.note]`;
        // R5 A; wolf-interp#269): a child that keeps running wolf code. A
        // fork needs `fork(2)`, which Rust's standard library does not have,
        // and this machine admits no `unsafe` — so on a host that has one
        // the call is refused by name, before `busy` (the compiled runtime's
        // rule for its own threads, which this machine never forks). windows
        // has no fork: the `unsupported` row, as every machine answers there.
        #[cfg(not(target_family = "wasm"))]
        "os_fork" => {
            if cfg!(windows) {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    "`os_fork` yields the `unsupported` row",
                );
                return Ok(error_value(name, "unsupported"));
            }
            unsupported(
                "`os_fork` makes a child that keeps running this program: Rust's standard \
                 library has no fork, and this machine admits no `unsafe` ([os.proc.fork], \
                 [os.proc.fork.note] R5 A)"
                    .to_owned(),
            )
        }
        // wolf-lang#1089 (wolf-lang#1089; `[os.proc.session]`, `[os.proc.session.note]`):
        // the spawn in a new session, `os_spawn_job` with a `setsid` first in
        // the child in place of the group and the terminal. Its order of
        // refusal is the clause's, and the first two steps need no host call:
        // the SHAPE (`invalid`: a map `[os.proc.fds]` calls invalid, a
        // `defaults` below 0 or with a bit outside the twenty listenable
        // meanings), then the HOST (a windows observation target answers the
        // `unsupported` row). Every other call is refused by name, before the
        // sources and the program: Rust's standard library has no stable way
        // to start a child in a new session (`process_setsid` is unstable),
        // and this machine admits no `unsafe` for a hook of its own. The
        // target is the observation's, as for `os_pgid`, so a bundle observed
        // as linux answers as linux on any exporter.
        #[cfg(not(target_family = "wasm"))]
        "os_spawn_session" => {
            let (
                Some(Value::Str(_)),
                Some(Value::List(args_list, _, _)),
                Some(Value::List(map, _, _)),
                Some(Value::Int(defaults, _)),
            ) = (args.first(), args.get(1), args.get(2), args.get(3))
            else {
                return unsupported(
                    "`os_spawn_session` takes an executable `str`, a `List[str]` of arguments, a \
                     `List[int]` descriptor map and an integer"
                        .to_owned(),
                );
            };
            if let Some(slot) = args_list
                .iter()
                .find(|slot| !matches!(slot.value, Value::Str(_)))
            {
                return unsupported(format!(
                    "`os_spawn_session`'s arguments hold {}, not `str`",
                    slot.value.kind()
                ));
            }
            let mut flat = Vec::with_capacity(map.len());
            for slot in map.iter() {
                let Value::Int(n, _) = &slot.value else {
                    return unsupported(format!(
                        "`os_spawn_session`'s map holds {}, not `int`",
                        slot.value.kind()
                    ));
                };
                flat.push(*n);
            }
            machine.set_last_os_error(0);
            let defaults = *defaults;
            let row =
                if fd_map_of(&flat).is_none() || defaults < 0 || defaults & !SIG_LISTENABLE != 0 {
                    Some("invalid")
                } else if crate::attrs::build_target().contains("-windows-") {
                    Some("unsupported")
                } else {
                    None
                };
            if let Some(tag) = row {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`os_spawn_session` yields the `{tag}` row"),
                );
                return Ok(error_value(name, tag));
            }
            unsupported(
                "`os_spawn_session` starts a child in a new session, a `setsid` in the child \
                 before its exec: Rust's standard library has no stable call for it \
                 (`process_setsid` is unstable), and this machine admits no `unsafe` \
                 ([os.proc.session], [os.proc.session.note])"
                    .to_owned(),
            )
        }
        // wolf-lang#1697: the session of process `pid`. First the numbers
        // that name no process, before any target: `getsid(0)` is the
        // caller's own, `net_peer_cred` answers -1 for a peer it cannot
        // name, and a host cuts a longer number to its 32 bits. Then
        // windows' `unsupported` row. The host's answer this machine cannot
        // ask, and the freestanding target refuses the call by name
        // (`[os.term.session.of]`), so both are the same refusal.
        #[cfg(not(target_family = "wasm"))]
        "os_sid_of" => {
            let [Value::Int(pid, _)] = &args[..] else {
                return unsupported("`os_sid_of` takes one integer process id".to_owned());
            };
            machine.set_last_os_error(0);
            let row = if !(1..=i128::from(i32::MAX)).contains(pid) {
                "not_found"
            } else if crate::attrs::build_target().contains("-windows-") {
                "unsupported"
            } else {
                return unsupported(
                    "`os_sid_of` reads another process's session id: std has no `getsid`, and \
                     this machine admits no `unsafe` ([os.term.session.of], wolf-lang#1697)"
                        .to_owned(),
                );
            };
            machine.note(
                Rule::ErrUnion,
                span,
                format_args!("`os_sid_of` yields the `{row}` row"),
            );
            Ok(error_value(name, row))
        }
        // wolf-lang#1089 (wolf-lang#1089; `[os.term.session]`): this process into a
        // session of its own, and its session id. Neither has a shape: the
        // HOST first (a windows observation target answers the `unsupported`
        // row), then the host's own answer, which this machine cannot ask —
        // std has no `setsid` on the calling process and no `getsid`, and this
        // machine admits no `unsafe` — so a call anywhere else is refused by
        // name.
        #[cfg(not(target_family = "wasm"))]
        "os_setsid" | "os_sid" => {
            if !args.is_empty() {
                return unsupported(format!("`{name}` takes no argument"));
            }
            if crate::attrs::build_target().contains("-windows-") {
                machine.note(
                    Rule::ErrUnion,
                    span,
                    format_args!("`{name}` yields the `unsupported` row"),
                );
                return Ok(error_value(name, "unsupported"));
            }
            let why = if name == "os_setsid" {
                "moves this process into a new session: std has no `setsid` on the calling process"
            } else {
                "reads this process's session id: std has no `getsid`"
            };
            unsupported(format!(
                "`{name}` {why}, and this machine admits no `unsafe` ([os.term.session])"
            ))
        }
        // #217 (`[os.proc.job]`): the job spawn — SHAPE (`invalid`), HOST
        // (windows: any option or a non-empty map is `unsupported`), then
        // this machine's limits by name (a `tty` handoff or `defaults` need
        // `tcsetpgrp`/`sigaction` in the child; the map's own limits are
        // `os_spawn_fds`'s), then the sources and the program. A group goes
        // through std's `process_group`.
        #[cfg(not(target_family = "wasm"))]
        "os_spawn_job" => {
            let (
                Some(Value::Str(exe)),
                Some(Value::List(args_list, _, _)),
                Some(Value::List(map, _, _)),
                Some(Value::Int(group, _)),
                Some(Value::Int(tty, _)),
                Some(Value::Int(defaults, _)),
            ) = (
                args.first(),
                args.get(1),
                args.get(2),
                args.get(3),
                args.get(4),
                args.get(5),
            )
            else {
                return unsupported(
                    "`os_spawn_job` takes an executable `str`, a `List[str]` of arguments, a \
                     `List[int]` descriptor map and three integers"
                        .to_owned(),
                );
            };
            let (group, tty, defaults) = (*group, *tty, *defaults);
            let mut flat = Vec::with_capacity(map.len());
            for slot in map.iter() {
                let Value::Int(n, _) = &slot.value else {
                    return unsupported(format!(
                        "`os_spawn_job`'s map holds {}, not `int`",
                        slot.value.kind()
                    ));
                };
                flat.push(*n);
            }
            let mut argv = Vec::with_capacity(args_list.len() + 1);
            argv.push(exe.text.clone());
            for slot in args_list.iter() {
                let Value::Str(part) = &slot.value else {
                    return unsupported(format!(
                        "`os_spawn_job`'s arguments hold {}, not `str`",
                        slot.value.kind()
                    ));
                };
                argv.push(part.text.clone());
            }
            let answer = spawn_job_answer(machine, &argv, &flat, group, tty, defaults);
            match answer {
                Ok(Ok(handle)) => Ok(Value::Int(handle, IntTy::INT)),
                Ok(Err(tag)) => {
                    machine.note(
                        Rule::ErrUnion,
                        span,
                        format_args!("`os_spawn_job` yields the `{tag}` row"),
                    );
                    Ok(error_value("os_spawn_job", tag))
                }
                Err(reason) => unsupported(reason),
            }
        }
        // #213 (`[os.proc.fds]`): the spawn with a descriptor map. The map's
        // rules and their order are the clause's: SHAPE (`invalid`), HOST
        // (windows refuses a non-empty map with the `unsupported` row), then
        // this machine's own limit, by name — a target above 2 or a `-1`
        // ("closed in the child") needs a descriptor placed or closed between
        // fork and exec, which std offers no safe call for and this crate
        // admits no `unsafe` to make — then the SOURCES (`io`), then the
        // program. Targets 0, 1 and 2 are served from this machine's own fs
        // table (a pipe end, an open file) or its standard streams; an
        // unmapped one keeps `[os.proc.spawn]`'s posture: 0 the null device,
        // 1 and 2 inherited.
        #[cfg(not(target_family = "wasm"))]
        "os_spawn_fds" => {
            let (
                Some(Value::Str(exe)),
                Some(Value::List(args_list, _, _)),
                Some(Value::List(map, _, _)),
            ) = (args.first(), args.get(1), args.get(2))
            else {
                return unsupported(
                    "`os_spawn_fds` takes an executable `str`, a `List[str]` of arguments \
                     and a `List[int]` descriptor map"
                        .to_owned(),
                );
            };
            let mut flat = Vec::with_capacity(map.len());
            for slot in map.iter() {
                let Value::Int(n, _) = &slot.value else {
                    return unsupported(format!(
                        "`os_spawn_fds`'s map holds {}, not `int`",
                        slot.value.kind()
                    ));
                };
                flat.push(*n);
            }
            let mut argv = Vec::with_capacity(args_list.len() + 1);
            argv.push(exe.text.clone());
            for slot in args_list.iter() {
                let Value::Str(part) = &slot.value else {
                    return unsupported(format!(
                        "`os_spawn_fds`'s arguments hold {}, not `str`",
                        slot.value.kind()
                    ));
                };
                argv.push(part.text.clone());
            }
            let answer = spawn_fds_answer(machine, &argv, &flat);
            match answer {
                Ok(Ok(handle)) => Ok(Value::Int(handle, IntTy::INT)),
                Ok(Err(tag)) => {
                    machine.note(
                        Rule::ErrUnion,
                        span,
                        format_args!("`os_spawn_fds` yields the `{tag}` row"),
                    );
                    Ok(error_value("os_spawn_fds", tag))
                }
                Err(reason) => unsupported(reason),
            }
        }
        #[cfg(not(target_family = "wasm"))]
        "os_spawn" => {
            machine.set_last_os_error(0);
            let Some(Value::List(items, _, _)) = args.first() else {
                return unsupported(
                    "`os_spawn` takes a `List[str]` argv (argv-array only — no shell-string \
                     spawn exists anywhere, by construction)"
                        .to_owned(),
                );
            };
            let mut argv = Vec::with_capacity(items.len());
            for slot in items.iter() {
                let Value::Str(part) = &slot.value else {
                    return unsupported(format!(
                        "`os_spawn`'s argv holds {}, not `str`",
                        slot.value.kind()
                    ));
                };
                argv.push(part.text.clone());
            }
            let cwd = machine.files().moved_cwd();
            let (spawned, code) = {
                let mut children = machine.children();
                let answer = children.spawn_in(&argv, cwd.as_deref());
                (answer, children.spawn_error())
            };
            machine.set_last_os_error(code);
            match spawned {
                Ok(handle) => Ok(Value::Int(handle, IntTy::INT)),
                Err(tag) => {
                    machine.note(
                        Rule::ErrUnion,
                        span,
                        format_args!("`os_spawn` yields the `{tag}` row"),
                    );
                    Ok(error_value("os_spawn", tag))
                }
            }
        }
        #[cfg(not(target_family = "wasm"))]
        "os_wait" | "os_kill" => {
            let Some(Value::Int(handle, _)) = args.first() else {
                return unsupported(format!("`{name}` takes an integer child handle"));
            };
            let handle = *handle;
            let answer = if name == "os_wait" {
                let waited = machine.children().wait(handle);
                waited.map(|code| Value::Int(code, IntTy::INT))
            } else {
                let killed = machine.children().kill(handle);
                killed.map(|()| Value::Unit)
            };
            match answer {
                Ok(value) => Ok(value),
                Err(tag) => {
                    machine.note(
                        Rule::ErrUnion,
                        span,
                        format_args!("`{name}` yields the `{tag}` row"),
                    );
                    Ok(error_value(name, tag))
                }
            }
        }
        // [os.random.checked/.sole]: scheduling determinism never changes
        // key material. No Machine/Sched PRNG is consulted here.
        #[cfg(not(target_family = "wasm"))]
        "os_random" => {
            let [Value::Int(n, _)] = args.as_slice() else {
                return unsupported("`os_random` takes exactly one `int` byte count");
            };
            let bytes = match entropy_bytes(*n, getrandom::getrandom) {
                Ok(bytes) => bytes,
                Err(EntropyFailure::Contract) => {
                    return machine.fault(
                        TrapKind::Assert,
                        Rule::RandomFill,
                        span,
                        "`os_random` needs a nonnegative, representable byte count".to_owned(),
                    );
                }
                Err(EntropyFailure::Source) => {
                    return machine.fault(
                        TrapKind::Assert,
                        Rule::RandomTrap,
                        span,
                        "`os_random`: the OS entropy source failed; no fallback".to_owned(),
                    );
                }
            };
            let home = machine.allocate(
                span,
                "os_random",
                ledger::container_bytes(bytes.len() as u64),
            )?;
            Ok(Value::list(
                bytes
                    .into_iter()
                    .map(|b| Slot::live(Value::Int(i128::from(b), IntTy::INT)))
                    .collect(),
                Some(ElemTy::Int(IntTy::INT)),
                Some(home),
            ))
        }
        #[cfg(target_family = "wasm")]
        "os_random" => unsupported(
            "`os_random` is the OS entropy tier [os.random]; this wasm build has no host entropy shim \
             (crypto.getRandomValues), so the tier is declined rather than seeded or mocked",
        ),
        // The time trio needs a clock and a way to block, and wasm has
        // neither to call: `Instant`, `SystemTime` and `thread::sleep` all
        // abort the module. A guessed clock would make the tier *look*
        // present and report numbers no wolf program should trust, so the
        // surface is declined here exactly as the process trio is declined
        // above (`[proto.record.unsupported]`).
        #[cfg(target_family = "wasm")]
        "time_now_ms" | "time_sleep_ms" | "time_unix_ms" | "os_clock_ns" => unsupported(format!(
            "`{name}` is s40's time v0; this wasm build has no clock to read and no way to \
             block, so the tier is declined rather than mocked"
        )),
        // time v0 (wolf-lang `73ea338`, the X12 posture): monotonic ms from a process-local
        // anchor — values compare and subtract, never wall timestamps.
        #[cfg(not(target_family = "wasm"))]
        "time_now_ms" => Ok(Value::Int(machine.monotonic_ms(), IntTy::INT)),
        // wolf-lang#804 (wolf-lang#798, `[os.clock.ns]`; wolf-interp#268): the same
        // monotonic clock at nanoseconds, from THE SAME anchor, so
        // `os_clock_ns() / 1000000` read after a `time_now_ms()` is never
        // smaller than it; it saturates at the largest `int`. No row.
        #[cfg(not(target_family = "wasm"))]
        "os_clock_ns" => Ok(Value::Int(machine.monotonic_ns(), IntTy::INT)),
        #[cfg(not(target_family = "wasm"))]
        "time_sleep_ms" => {
            let Some(Value::Int(ms, _)) = args.first() else {
                return unsupported("`time_sleep_ms` takes a duration in ms".to_owned());
            };
            if *ms > 0 {
                let capped = u64::try_from(*ms).unwrap_or(u64::MAX);
                if machine.concurrent() {
                    // A concurrent program's sleep parks the TASK, never the
                    // scheduler: a raw `thread::sleep` here held the baton
                    // for the whole duration, so a sibling's armed net
                    // deadline was observed at the sleep's length instead of
                    // its own (wolf-interp#40 measured 503ms against 60ms).
                    // The park bound becomes the earliest pending wakeup —
                    // see `Sched::sleep_park`.
                    // A cancellation ends the sleep early; the pending flag
                    // delivers at the task's next blocking point, exactly as
                    // it would after a full-length sleep. A kill unwinds.
                    let wake = machine.sched_block(|sched, task| sched.sleep_park(task, capped));
                    if wake == super::sched::Wake::Killed {
                        return Err(Signal::ProcKilled);
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(capped));
                }
            }
            Ok(Value::Unit)
        }
        #[cfg(not(target_family = "wasm"))]
        "time_unix_ms" => {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i128)
                .unwrap_or(0);
            Ok(Value::Int(ms, IntTy::INT))
        }
        // std.x.json's wolf-lang `73ea338` query tier, on lupin's OWN RFC 8259 reading
        // (`e2dbd40d` — `crate::json` states the independence contract and the
        // empirically pinned edges; porting `wolf_mem::json` is forbidden,
        // and a divergence between the two independent parsers is a finding
        // to file, never to paper). PURE — no capability, no sandbox
        // category; errors are rows, never traps.
        "json_valid" => {
            let Some(Value::Str(text)) = args.first() else {
                return unsupported("`json_valid` takes one `str` of JSON text".to_owned());
            };
            Ok(Value::Bool(crate::json::valid(text)))
        }
        "json_get" | "json_type" | "json_len" => {
            let (Some(Value::Str(text)), Some(Value::Str(path))) = (args.first(), args.get(1))
            else {
                return unsupported(format!(
                    "`{name}` takes JSON text and a dotted path, both `str`"
                ));
            };
            let answer = match name {
                "json_get" => crate::json::get(text, path).map(|text| Value::Str(text.into())),
                "json_type" => crate::json::kind(text, path).map(|kind| Value::Str(kind.into())),
                _ => crate::json::len(text, path).map(|n| Value::Int(n as i128, IntTy::INT)),
            };
            match answer {
                Ok(value) => {
                    if let Value::Str(text) = &value {
                        machine.allocate(span, name, ledger::str_bytes(text.len() as u64))?;
                    }
                    Ok(value)
                }
                Err(err) => {
                    let tag = match err {
                        crate::json::Error::Parse => "parse",
                        crate::json::Error::Missing => "missing",
                        crate::json::Error::Kind => "kind",
                    };
                    machine.note(
                        Rule::ErrUnion,
                        span,
                        format_args!("`{name}` yields the `{tag}` row"),
                    );
                    Ok(error_value(name, tag))
                }
            }
        }
        // `str_from_utf8(b: List[int]) -> str ! {utf8}` (wolf-lang `e794ea7`, wolf-lang#58) —
        // the str-construction border, and the ONLY way a wolf program builds
        // a `str` out of numbers.
        //
        // It VALIDATES, which is the whole reason it exists: wolf-lang declined an
        // unchecked bytes-to-str path because that is the forging hole, and
        // every other str-producing entry only ever narrows an ALREADY-valid
        // `str` on code-point boundaries. A cast would have made "every `str`
        // is valid UTF-8" a hope instead of an invariant.
        //
        // Two refusals, in this order, and the order is observable because
        // the first one is not UTF-8's:
        //
        // 1. An element outside `0..=255` is not a byte at all — `List[int]`
        //    holds `int`s, so `300` and `-1` are reachable — and is refused
        //    before the decoder ever sees the sequence.
        // 2. The byte sequence then goes through Rust's `String::from_utf8`,
        //    which is the same reference the counterparty uses on both of its
        //    lanes (`wolf_mem::ubcheck::str_from_utf8` calls it; the native
        //    lane's `__wolf_rt_str_from_utf8` calls `core::str::from_utf8`).
        //    So the refused set here is exactly UTF-8's: a lone continuation
        //    byte, a truncated multi-byte sequence, an overlong encoding, a
        //    surrogate (U+D800..U+DFFF), and a scalar past U+10FFFF.
        //
        // An interior NUL is VALID text and is accepted — a wolf `str` carries
        // its length, so nothing terminates — and the empty list decodes to
        // the empty string. Both are pinned by
        // `corpus/strings/from_utf8_border.lu`.
        //
        // The failure is the `utf8` ROW with an EMPTY payload, matching
        // `Value::ErrTag { tag: "utf8", payload: Vec::new() }` on the checked
        // lane and rc≠0 on the native one. Bytes off a socket are data, and
        // mis-encoded data is an outcome a caller handles with `else`.
        "str_from_utf8" => {
            let Some(Value::List(items, _, _)) = args.first() else {
                return unsupported("`str_from_utf8` takes a `List[byte]`".to_owned());
            };
            let mut bytes: Vec<u8> = Vec::with_capacity(items.len());
            for slot in items.iter() {
                match slot.value {
                    // wolf-lang#236 (#231): the argument is a `List[byte]` now, so the
                    // element IS an octet and the range check below has
                    // nothing left to reject — the type carries the domain.
                    Value::Byte(b) => bytes.push(b),
                    // The `List[int]` shape the signature carried from wolf-lang `e794ea7` to
                    // wolf-lang#229. A typed program can no longer produce it, but a
                    // list built by machinery still can, and an element
                    // outside `0..=255` is refused BEFORE the decoder sees the
                    // sequence — the first of the two refusals, whose order is
                    // observable because it is not UTF-8's.
                    Value::Int(n, _) => match u8::try_from(n) {
                        Ok(byte) => bytes.push(byte),
                        Err(_) => {
                            machine.note(
                                Rule::ErrUnion,
                                span,
                                "`str_from_utf8` yields the `utf8` row",
                            );
                            return Ok(error_value("str_from_utf8", "utf8"));
                        }
                    },
                    // Unreachable from typed source — sema types the argument
                    // `List[byte]` — so this is the counterparty's `refuse`
                    // ("unmodelled"), NOT the `utf8` row. Conflating the two
                    // would answer a row where the compiler answers nothing.
                    _ => {
                        return unsupported(format!(
                            "`str_from_utf8` was given a list holding {}, not bytes",
                            slot.value.kind()
                        ));
                    }
                }
            }
            match String::from_utf8(bytes) {
                // Charged since 0.1.21 but never HOMED, so the answer read
                // clean after its region died (wolf-interp#111,
                // `corpus/memory/region_str_from_utf8_return.lu`).
                Ok(text) => produced_str(machine, text, "str_from_utf8", span),
                Err(_) => {
                    machine.note(
                        Rule::ErrUnion,
                        span,
                        "`str_from_utf8` yields the `utf8` row",
                    );
                    Ok(error_value("str_from_utf8", "utf8"))
                }
            }
        }
        // Collection constructors are allocation sites (`[mem.model.alloc]`),
        // so they land in the current region (`[mem.region.create.3]`).
        "List" => {
            let home = machine.allocate(span, "List", ledger::container_bytes(0))?;
            // The element checking context (issue #21) is stamped by the
            // caller (`eval_call`), which alone sees the constructor's
            // bracket type argument. The charged region is the value's home
            // (#25): accesses consult its state from here on.
            Ok(Value::list(Vec::new(), None, Some(home)))
        }
        "Map" => {
            let home = machine.allocate(span, "Map", ledger::container_bytes(0))?;
            Ok(Value::Map(Vec::new().into(), Some(home)))
        }
        "Pool" => {
            // The pool is anchored to the region that is current when it is
            // built, and `Store::new_pool` charges the allocation itself.
            let current = machine.current_region();
            let elem = match machine
                .store()
                .region(current)
                .map(|region| region.strategy.clone())
            {
                Some(super::region::Strategy::Pool(ty)) => ty,
                _ => "_".to_owned(),
            };
            let built = machine.store().new_pool(elem);
            let pool = match built {
                Ok(pool) => pool,
                // The pool's own backing allocation is a charge like any
                // other, so a capped region refuses it at this site too.
                Err(breach) => return machine.cap_breach(breach, span, "`Pool`"),
            };
            machine.note(
                Rule::HandleTwoPhase,
                span,
                format_args!("pool#{pool} built; slots are reserved then initialized"),
            );
            Ok(Value::PoolRef(pool))
        }
        // -- the accounting surface (`[mem.region.account]`, wolf-lang#187) --
        //
        // Two readings of state this machine already holds. They are *pure*:
        // no allocation, no capability, no ambient OS surface — so nothing
        // here charges the ledger it reports, and two adjacent reads with no
        // intervening allocation agree by construction.
        //
        // What a byte means is `region::ledger`'s business, and the clause
        // says units are per-tier measured facts. What is contractual —
        // zero at creation, monotone, stable, reclaimed wholesale — is the
        // ledger's arithmetic, and the two witnesses print those relations
        // as booleans precisely so the three lanes compare where they agree.
        "region_bytes" => {
            let Some(value) = args.first() else {
                return unsupported("`region_bytes` takes a region".to_owned());
            };
            // The liveness/generation/claim consult is the ordinary one: a
            // region value that outlived its region's wholesale free is a
            // `region-fault` here exactly as it is at `in r { … }`. Reading a
            // ledger is a touch.
            let id = machine.region_id_of(value, span, "`region_bytes`")?;
            let bytes = machine.store().bytes(id);
            Ok(Value::Int(i128::from(bytes), IntTy::INT))
        }
        "live_region_bytes" => {
            let total = machine.store().live_bytes();
            Ok(Value::Int(i128::from(total), IntTy::INT))
        }
        "min" | "max" => {
            let mut best: Option<i128> = None;
            let mut ty = IntTy::LITERAL;
            for arg in &args {
                let Value::Int(v, t) = arg else {
                    return unsupported(format!("`{name}` takes integers, got {}", arg.kind()));
                };
                if !t.literal {
                    ty = *t;
                }
                best = Some(match best {
                    None => *v,
                    Some(current) => {
                        if (name == "min") == (*v < current) {
                            *v
                        } else {
                            current
                        }
                    }
                });
            }
            match best {
                Some(v) => Ok(Value::Int(v, ty)),
                None => unsupported(format!("`{name}` needs at least one argument")),
            }
        }
        "assert" => {
            // The indirect spelling (`assert` as a value, applied late). The
            // intrinsic's lazy-message form lives in `eval_call`
            // (`[conf.trap.assert]`); by the time a value application lands
            // here the arguments are already evaluated, so all that is left
            // of the contract is the failing-path rendering.
            let ok = args.first().and_then(Value::as_bool).unwrap_or(false);
            if ok {
                return Ok(Value::Unit);
            }
            let program_message = args.get(1).map(ToString::to_string);
            if let Some(msg) = &program_message {
                machine.out(&format!("{msg}\n"));
            }
            machine
                .fault(
                    TrapKind::Assert,
                    Rule::Assert,
                    span,
                    "assertion failed".to_owned(),
                )
                .map_err(|signal| super::with_program_message(signal, program_message))
        }
        // -- spec/03: the concurrency constructors (`859df403`) ------------------
        "channel" => {
            // `channel[T](n)`: capacity n ≥ 1 buffers, n = 0 is rendezvous
            // (`[conc.chan.buf]`); an ABSENT capacity is rendezvous by
            // `[conc.chan.default]` — the clause the 13b811f pin added to
            // adopt this machine's behavior as normative (the book's ledger
            // spec-gap row: this default predates the clause).
            // The type argument was consumed by the bracket application;
            // sendability is E1102's static half.
            let cap = match args.first() {
                None => 0,
                Some(Value::Int(n, _)) if *n >= 0 => usize::try_from(*n).unwrap_or(0),
                Some(other) => {
                    return unsupported(format!(
                        "`channel[T](n)` takes a non-negative capacity, got {}",
                        other.kind()
                    ));
                }
            };
            machine.chan_new(cap, span)
        }
        "Mutex" => {
            // `Mutex(v)` — the `sync` wrapper (`[conc.mm.hb.mutex]`); `when`
            // is its only access surface in the pinned corpus.
            let value = args.into_iter().next().unwrap_or(Value::Unit);
            let id = machine.shared_mutex(value);
            machine.note(
                Rule::SchedAcquire,
                span,
                format_args!(
                    "mutex#{id} created; acquisitions are totally ordered per sync object"
                ),
            );
            Ok(Value::MutexRef(id))
        }
        // -- Tier 3: the modelled C intrinsics (see `c_intrinsic`) ---------
        //
        // The modelled set's real signatures (wolf-interp#18 item 4):
        // `malloc(size)`, `calloc(count, size)`, `free(ptr)`,
        // `memset(ptr, byte, len)`, `memcpy(dst, src, len)` — exact arity,
        // `size_t` arguments are non-negative integers, pointer arguments
        // are raw pointers. A call shaped otherwise is refused with the
        // shape named; C would have coerced silently, and silently is how
        // the chapter 9 differential caught this machine accepting it.
        "c.malloc" | "c.calloc" => {
            c_arity(name, &args, if name == "c.calloc" { 2 } else { 1 })?;
            // `malloc(size)` is one byte count; `calloc(n, size)` is a COUNT
            // and an ELEMENT SIZE — the allocation is `n * size` bytes
            // (issue #13: modeling it as `n` bytes made `calloc(8, 8)` an
            // 8-byte block, and wolf-lang `6bfff9a`'s native differential caught the 64-byte
            // memcpy that real glibc accepts).
            let size = if name == "c.calloc" {
                let count = c_size(&args, name)?;
                let elem = c_len(&args, 1, name)?;
                count.checked_mul(elem).ok_or_else(|| {
                    // Real calloc reports this overflow by returning NULL;
                    // the model has no null-returning surface pinned, so the
                    // honest verdict is unsupported, not an invented block.
                    Signal::Unsupported(format!(
                        "`c.calloc({count}, {elem})` overflows the size computation"
                    ))
                })?
            } else {
                c_size(&args, name)?
            };
            let ptr = machine.prov().host_alloc(size, span);
            if name == "c.calloc" {
                // `calloc` zeroes, which is *observable* here: §7/L1 is a read
                // of memory nothing wrote, and calloc wrote.
                machine.prov().init_range(ptr, size);
            }
            machine.note(
                Rule::BoundaryFfi,
                span,
                format_args!(
                    "`{name}` allocates {size} byte(s) → {ptr}, exposed per the FFI posture"
                ),
            );
            Ok(Value::Raw(ptr))
        }
        "c.free" => {
            c_arity(name, &args, 1)?;
            let Some(Value::Raw(ptr)) = args.first().copied_raw() else {
                return unsupported("`c.free` takes a raw pointer".to_owned());
            };
            if machine.prov().host_free(ptr, span) {
                machine.note(
                    Rule::ProvRegion,
                    span,
                    format_args!("`c.free({ptr})`: the allocation's whole tag tree is Disabled"),
                );
                return Ok(Value::Unit);
            }
            // A double free, a free of an interior pointer, or a free of
            // something that never came from the modelled heap. The row is the
            // dangling-raw-pointer one: `free` derefs the block it releases.
            machine.ub_from_builtin(
                UbRow::L2,
                span,
                ptr.alloc,
                format!(
                    "`c.free({ptr})` releases a block that is not a live allocation of the \
                     modelled C heap at offset 0"
                ),
            )
        }
        "c.memset" => {
            c_arity(name, &args, 3)?;
            let Some(Value::Raw(ptr)) = args.first().copied_raw() else {
                return unsupported("`c.memset` takes a raw pointer".to_owned());
            };
            // The byte is an `int` in the modelled signature; defaulting a
            // non-int to 0 was the silent coercion #18 item 4 retired.
            let Some(byte) = args.get(1).and_then(Value::as_int) else {
                return unsupported(format!(
                    "`c.memset`'s byte argument must be an integer, got {}",
                    args.get(1)
                        .map_or_else(|| "nothing".to_owned(), Value::kind)
                ));
            };
            let len = c_len(&args, 2, name)?;
            machine.raw_fill(ptr, byte, len, span)?;
            machine.note(
                Rule::BoundaryFfi,
                span,
                format_args!(
                    "`c.memset({ptr}, {byte}, {len})` — a checked write of the whole range"
                ),
            );
            Ok(Value::Unit)
        }
        "c.memcpy" => {
            c_arity(name, &args, 3)?;
            let (Some(Value::Raw(dst)), Some(Value::Raw(src))) =
                (args.first().copied_raw(), args.get(1).copied_raw())
            else {
                return unsupported("`c.memcpy` takes two raw pointers".to_owned());
            };
            let len = c_len(&args, 2, name)?;
            machine.raw_copy(dst, src, len, span)?;
            Ok(Value::Unit)
        }
        // The wolf-lang `dae8ea0` net family (`e2dbd40d`): one dispatch arm, the semantics in
        // `eval::net`. No sockets on wasm — the tier declines there.
        #[cfg(target_family = "wasm")]
        "net_listen" | "net_listen_unix" | "net_listen_with" | "net_adopt_listener"
        | "net_wait" | "net_port" | "net_accept" | "net_connect" | "net_connect_unix"
        | "net_read" | "net_write" | "net_read_bytes" | "net_write_bytes" | "net_writev"
        | "net_writev_head" | "net_nodelay" | "net_close" | "net_deadline" | "net_write_some"
        | "net_peer_cred" => unsupported(format!(
            "`{name}` is the s39 net tier; this wasm build has no sockets to open, so the \
                 tier is declined rather than mocked"
        )),
        #[cfg(not(target_family = "wasm"))]
        "net_listen" | "net_listen_unix" | "net_listen_with" | "net_adopt_listener"
        | "net_wait" | "net_port" | "net_accept" | "net_connect" | "net_connect_unix"
        | "net_read" | "net_write" | "net_read_bytes" | "net_write_bytes" | "net_writev"
        | "net_writev_head" | "net_nodelay" | "net_close" | "net_deadline" | "net_write_some"
        | "net_peer_cred" => machine.net_call(name, &args, span),
        other => unsupported(format!(
            "`{other}` is in the ambient std stub but has no pinned semantics; the real std \
             surface is not specified yet, and guessing it would put invented behavior into a \
             differential comparison"
        )),
    }
}

/// Reads a member that is not a stored field: `xs.len`, `s.len`.
///
/// # Errors
///
/// `unsupported` when the receiver has no such member.
pub fn property(machine: &mut Machine, receiver: &Value, name: &str, span: Span) -> BResult {
    let _ = span;
    match (receiver, name) {
        (Value::List(items, _, _), "len") => Ok(Value::Int(items.len() as i128, IntTy::INT)),
        // `[type.range.accessor]` (wolf-lang#357): `start` and `end` read the
        // endpoints as properties, the way `xs.len` is read. `end` is
        // exclusive always — the value was normalized where it was built, so
        // `(2..=7).end` is 8 here without a second rule. A range has no `len`
        // of its own (`[type.range.value]`): `r.end - r.start` is the count.
        (Value::Range { start, elem, .. }, "start") => Ok(elem.endpoint(*start)),
        (Value::Range { end, elem, .. }, "end") => Ok(elem.endpoint(*end)),
        (Value::Map(pairs, _), "len") => Ok(Value::Int(pairs.len() as i128, IntTy::INT)),
        // the byte-offset rule: `str` is bytes, and `len` is a byte count — the same unit
        // slicing uses, so `s[..s.len]` is the whole string.
        // Duration constructors (`[conc.select.timeout]`): `1.s`, `20.ms`.
        // Member access on an int literal parses by `[gram.amb.intdot]`.
        (Value::Int(v, _), "s" | "ms" | "us" | "ns") if *v >= 0 => {
            let scale: u128 = match name {
                "s" => 1_000_000_000,
                "ms" => 1_000_000,
                "us" => 1_000,
                _ => 1,
            };
            let v = u128::try_from(*v).unwrap_or_default();
            Ok(Value::Duration(v.saturating_mul(scale)))
        }
        (Value::Str(s), "len") => Ok(Value::Int(s.len() as i128, IntTy::INT)),
        // Projection *through* an RC cell: `[mem.shared.rc.1]`'s cell holds the
        // payload, and reading a field of a `shared T` reads the payload's.
        // Writes through a `shared` are not implemented — there is no pinned
        // interior-mutability surface, and guessing one would put invented
        // behavior into a differential comparison.
        (Value::Shared(cell), field) => {
            let payload = match machine.store().cell(*cell) {
                Some(cell) if !cell.dead => cell.value.clone(),
                _ => {
                    return unsupported(format!(
                        "shared#{cell}'s payload was released; `[mem.shared.rc.1]` says a strong \
                         reference keeps it alive, so reaching a dead one is an interpreter bug"
                    ));
                }
            };
            machine.note(Rule::SharedRc, span, format_args!("shared#{cell}.{field}"));
            property(machine, &payload, field, span)
        }
        (
            Value::Struct {
                name: ty, fields, ..
            },
            field,
        ) => match fields.iter().find(|(f, _)| f == field) {
            Some((_, slot)) => Ok(slot.value.clone()),
            None => {
                let _ = machine;
                unsupported(format!("`{ty}` has no field `{field}`"))
            }
        },
        (other, field) => unsupported(format!("{} has no member `{field}`", other.kind())),
    }
}

/// `[type.method.home]`: a std data type's **home module**, as `(type
/// constructor, module directory under the std root)`. The table is closed —
/// `List`, `Map`, `str` and the two `range`s — so every other receiver
/// answers `None` and keeps exactly the method surface it had (builtin,
/// inherent, trait).
#[must_use]
pub fn home_of(value: &Value) -> Option<(&'static str, &'static str)> {
    match value {
        Value::List(..) => Some(("List", "list")),
        Value::Map(..) => Some(("Map", "map")),
        Value::Str(_) => Some(("str", "str")),
        Value::Range { .. } => Some(("range", "range")),
        _ => None,
    }
}

/// Every home type with the directory its module lives in — the loader walks
/// this to decide which home modules a program needs (`[type.method.root]`).
pub const HOMES: &[(&str, &str)] = &[
    ("List", "list"),
    ("Map", "map"),
    ("str", "str"),
    ("range", "range"),
];

/// `[type.method.resolve]` step (1): the builtin methods of each home type —
/// exactly the names [`method`] answers for that receiver, and so exactly the
/// names that never reach the home module. `len` and `count` are this
/// machine's older spellings of the `len` property and agree with std's
/// functions of the same names, which is std's obligation under the clause,
/// not the resolver's. `str.get`'s range spelling is served in `eval_method`
/// ahead of the table and is the same name.
///
/// `eval::tests::every_builtin_method_the_table_names_dispatches` holds the
/// table to the match arms.
pub const BUILTIN_METHODS: &[(&str, &[&str])] = &[
    (
        "List",
        &[
            "push",
            "pop",
            "len",
            "count",
            "is_empty",
            "get",
            "first",
            "last",
            "clear",
            "reset",
            "reserve",
            "copy_within",
            "par",
        ],
    ),
    (
        "Map",
        &["len", "count", "is_empty", "pairs", "clear", "remove"],
    ),
    (
        "str",
        &[
            "len",
            "is_empty",
            "upper",
            "lower",
            "trim",
            "trim_start",
            "trim_end",
            "get",
            "chars",
            "bytes",
            "repeat",
            "contains",
            "starts_with",
            "ends_with",
            "find",
            "rfind",
            "count",
            "split",
            "strip_prefix",
            "strip_suffix",
            "replace",
            "words",
            "lines",
            "to_int",
        ],
    ),
    ("range", &[]),
];

/// Is `name` a step-(1) builtin method on `receiver`? `false` for any
/// receiver with no home module, whose surface this table does not describe.
#[must_use]
pub fn is_builtin_method(receiver: &Value, name: &str) -> bool {
    let Some((ctor, _)) = home_of(receiver) else {
        return false;
    };
    BUILTIN_METHODS
        .iter()
        .find(|(ty, _)| *ty == ctor)
        .is_some_and(|(_, names)| names.contains(&name))
}

/// Whether [`method`] can change `receiver` in place — that is, whether the
/// arm it dispatches to takes the receiver's elements mutably.
///
/// `List.push`, `List.pop`, `List.clear`/`reset`, `List.reserve`,
/// `List.copy_within`, `Map.clear` and `Map.remove` do. Every other arm either
/// reads its receiver and returns a fresh value, or changes *machine* state (the store, the provenance forest, the
/// scheduler) behind a receiver that is an immutable id.
///
/// The caller uses this to know whether the end of a lend is a write. Both
/// answers are safe in the direction that matters: the lend restores the
/// value either way, so a method wrongly called read-only still lands its
/// mutation — it would only skip the write's checks. The `debug_assertions`
/// arm of [`Machine::eval_method`](super::Machine::eval_method) compares this
/// against the whole-value comparison on every method call the test suite and
/// the corpus make, so drift here is caught rather than deduced.
#[must_use]
pub fn mutates_receiver(receiver: &Value, name: &str) -> bool {
    matches!(
        (receiver, name),
        (
            Value::List(..),
            "push" | "pop" | "clear" | "reset" | "reserve" | "copy_within"
        ) | (Value::Map(..), "clear" | "remove")
    )
}

/// O(1) internal writeback witness: push/pop/reset change length, while
/// reserve can change only the capacity in the header. This is not wolf's
/// value equality (which ignores capacity). Retaining header changes also
/// preserves reservations made inside an impl method's inout receiver.
#[must_use]
pub fn container_write_stamp(value: &Value) -> Option<(usize, u64)> {
    match value {
        Value::List(items, _, _) => Some((items.len(), items.capacity)),
        Value::Map(pairs, _) => Some((pairs.len(), 0)),
        _ => None,
    }
}

/// Calls a method on a receiver. `receiver` is mutable: a mutating method
/// changes it, and the caller stores the whole value back into the receiver's
/// place — value semantics all the way down (`[mem.model.value]`).
///
/// # Errors
///
/// A trap, or `unsupported` for a method outside this subset.
#[allow(clippy::too_many_lines)]
pub fn method(
    machine: &mut Machine,
    receiver: &mut Value,
    name: &str,
    args: Vec<Value>,
    span: Span,
) -> BResult {
    // A closure or function stored in a field is called, not dispatched.
    match (&mut *receiver, name) {
        (Value::List(items, elem, home), "push") => {
            // The receiver's home is consulted before anything diverges
            // (#25): `push` writes into the region's storage, so a `Freed`
            // or `Frozen` home faults here — the same consult a struct
            // field write runs — and a trapping push mutates nothing.
            machine.check_home_write(*home, "this `push`", span)?;
            // The write path diverges a shared CoW list before mutating
            // (#28): a caller holding the same spine observes nothing.
            let home = *home;
            let items = std::sync::Arc::make_mut(items);
            let was = items.capacity;
            // Issue #21 (the #53 mechanism): a container-element literal
            // adopts the container's element type — or `int` (64-bit,
            // locked: `[arith.literal.default]`'s container half) when the
            // container carries none — like every other int literal meeting
            // its context. A literal outside the adopted width traps here,
            // before the write lands (X3).
            let elem = *elem;
            for arg in args {
                // lupin 0.1.26 (wolf-interp#62): a `List[byte]` element takes no
                // `int`, whatever its value. `[type.byte]` gives a `byte` no
                // numeric-literal adoption "in any position", so there is
                // nothing here to range-check and nothing to adopt — the
                // element type decides before the width does. The compilers
                // refuse the program at typecheck (E0401) and `sema::scalar_check`
                // now refuses it at `resolve` wherever it can see both types;
                // this is the same law at the rung where a list's element type
                // is a fact about the VALUE, which is where the flows the
                // static pass declined to guess about arrive. A static
                // property never becomes a trap here (CONTRIBUTING, "the sema
                // boundary"), so the answer is the by-name refusal.
                if matches!(elem, Some(ElemTy::Byte)) && matches!(arg, Value::Int(..)) {
                    return unsupported(
                        "a `List[byte]` element takes no `int` (`[type.byte]`) — a `byte` \
                         adopts no numeric literal in any position; narrow the value with \
                         `… as byte`, which keeps the low eight bits (`[type.byte.cast]`). \
                         The counterparty refuses the program at typecheck with E0401"
                            .to_owned(),
                    );
                }
                let arg = match arg {
                    Value::Int(v, ty) if ty.literal => {
                        let target = elem.and_then(ElemTy::int).unwrap_or(IntTy::INT);
                        if !target.holds(v) {
                            return machine.fault(
                                TrapKind::Overflow,
                                Rule::ArithChecked,
                                span,
                                format!(
                                    "`push` stored {v}, outside `{}` — checked arithmetic \
                                     traps in every profile (X3)",
                                    target.name()
                                ),
                            );
                        }
                        Value::Int(v, target)
                    }
                    arg => arg,
                };
                items.push(Slot::live(arg));
            }
            // `[mem.region.account.1]`: a growth realloc charges the whole new
            // buffer to the list's **birth** region — the region ambient at
            // the constructor, not the one ambient at this push
            // (`[mem.region.create.3]`'s attribution). A push that fits the
            // modelled capacity charges nothing, which is what makes two
            // reads with no intervening growth agree.
            // `[type.byte]`: a `List[byte]` strides by 1, so the growth
            // realloc charges one ledger byte per element rather than a full
            // value slot. The stride is read off the ELEMENT rather than off a
            // declared element type, because a wolf list is homogeneous and
            // the value in hand is the one thing this machine always has —
            // `List[byte]()` carries no elements to be read from, and an empty
            // container charges its header either way.
            let stride = if items
                .last()
                .is_some_and(|s| matches!(s.value, Value::Byte(_)))
            {
                ledger::BYTE_SLOT_BYTES
            } else {
                ledger::SLOT_BYTES
            };
            let grown = ledger::growth_bytes_strided(was, items.len() as u64, stride);
            if items.len() as u64 > items.capacity {
                items.capacity = ledger::slot_capacity(items.len() as u64);
            }
            if let Some(home) = home {
                let charged = machine.store().charge_growth(home, grown);
                if let Err(breach) = charged {
                    // The growth realloc is an allocating site like any other,
                    // and it is measured against the BIRTH region's cap — the
                    // same attribution the charge itself uses.
                    return machine.cap_breach(breach, span, "`push` growing the list");
                }
            }
            machine.note(Rule::Alloc, span, "List.push");
            Ok(Value::Unit)
        }
        (Value::List(items, _, home), "pop") => {
            // The other CoW divergence point — the same #25 consult as
            // `push`, before `Arc::make_mut` diverges anything.
            machine.check_home_write(*home, "this `pop`", span)?;
            // `pop` answers the last element, so a moved one is a read of a
            // moved element (#141) — asked before the list shrinks.
            if let Some(SlotState::Moved(at)) = items.last().map(|slot| slot.state) {
                return machine.moved_element("the last element", at, span);
            }
            // The element it answers is read (#232), asked before the list
            // shrinks, so a faulting `pop` takes nothing.
            if let Some(slot) = items.last() {
                machine.check_home_read(&slot.value, || "the last element".to_owned(), span)?;
            }
            match std::sync::Arc::make_mut(items).pop() {
                Some(slot) => Ok(slot.value),
                // `[mem.list.pop]` (wolf-lang#274, wolf-lang#277): `pop` on an empty
                // list is the payload-free row `none`, never a `bounds`
                // trap. `[mem.ub.defined]` rules *indices and slices*, and
                // `pop` takes no index — reading it as one was an analogy,
                // not a clause. The subscript `xs[i]` stays the faulting
                // twin, exactly as `s[a..b]` is `s.get(a..b)`'s
                // (`[mem.str.get]`), and this arm is `str.get`'s sibling
                // down to the citation.
                None => {
                    machine.note(Rule::ErrUnion, span, LIST_NONE_ROW);
                    Ok(error("none"))
                }
            }
        }
        // `[type.method.resolve]` step (1) names `clear` among `List`'s
        // builtins: it drains in place, a `mut` receiver like `push`/`pop`,
        // and consults the home region first for the same reason they do.
        (Value::List(items, _, home), "clear" | "reset") => {
            machine.check_home_write(*home, "this `clear`", span)?;
            std::sync::Arc::make_mut(items).clear();
            Ok(Value::Unit)
        }
        (Value::List(items, elem, home), "reserve") => {
            machine.check_home_write(*home, "this `reserve`", span)?;
            let [Value::Int(want, _)] = args.as_slice() else {
                return unsupported("`List.reserve` takes one `int` capacity".to_owned());
            };
            if *want <= 0 || *want <= i128::from(items.capacity) {
                return Ok(Value::Unit);
            }
            let Ok(want) = u64::try_from(*want) else {
                return machine.fault(
                    TrapKind::AllocContract,
                    Rule::Alloc,
                    span,
                    "list capacity is outside the ledger's domain",
                );
            };
            let Some(want) = want.max(4).checked_next_power_of_two() else {
                return machine.fault(
                    TrapKind::AllocContract,
                    Rule::Alloc,
                    span,
                    "list capacity exceeds the ledger's domain",
                );
            };
            let stride = if matches!(elem, Some(ElemTy::Byte)) {
                ledger::BYTE_SLOT_BYTES
            } else {
                ledger::SLOT_BYTES
            };
            let bytes = ledger::round_to_grain(
                ledger::HEADER_BYTES.saturating_add(want.saturating_mul(stride)),
            );
            if let Some(home) = *home {
                let charged = machine.store().charge_growth(home, bytes);
                if let Err(breach) = charged {
                    return machine.cap_breach(breach, span, "List.reserve");
                }
            }
            std::sync::Arc::make_mut(items).capacity = want;
            Ok(Value::Unit)
        }
        (Value::List(items, elem, home), "copy_within") => {
            copy_within(machine, items, *elem, *home, &args, span)
        }
        // `[conc.task.par]`: the one builtin combinator (`[type.comb.builtin]`),
        // found at step (1) and needing no std root. `xs` is read, never
        // moved; the chunked desugar lives with the rest of the task tier.
        (Value::List(items, _, _), "par") => {
            // Every element goes to a task, so each is read (#141).
            if let Some((_, at)) = first_moved(items) {
                return machine.moved_element("an element `par` hands to a task", at, span);
            }
            let items: Vec<Value> = items.iter().map(|slot| slot.value.clone()).collect();
            machine.eval_par(items, args, span)
        }
        (Value::List(items, _, _), "len" | "count") => {
            Ok(Value::Int(items.len() as i128, IntTy::INT))
        }
        (Value::List(items, _, _), "is_empty") => Ok(Value::Bool(items.is_empty())),
        (Value::List(items, _, _), "get") => {
            let Some(Value::Int(index, _)) = args.first() else {
                return unsupported("`get` takes an integer index".to_owned());
            };
            // `get` is origin-free — the origin marker shifts subscripts only
            // (W0317) — so the index is 0-based whatever `xs[i]` reads as.
            match usize::try_from(*index).ok().and_then(|i| items.get(i)) {
                Some(slot) => element_value(machine, slot, || format!("element {index}"), span),
                // `none`, not the `OutOfBounds` this machine minted before
                // `[mem.list.pop]`: one mark per condition, lowercase for a
                // payload-free mark (W0603, `[mem.str.parse]`'s pact), and
                // the CapCase name is reserved for a payload's type.
                None => {
                    machine.note(Rule::ErrUnion, span, LIST_NONE_ROW);
                    Ok(error("none"))
                }
            }
        }
        // `[mem.list.pop]` admits these two by definition: `xs.first()` is
        // `get(0)` and `xs.last()` is `get(xs.len - 1)`, so an empty list
        // answers the same `none` and no fourth outcome exists.
        (Value::List(items, _, _), name @ ("first" | "last")) => {
            let hit = if name == "first" {
                items.first()
            } else {
                items.last()
            };
            match hit {
                Some(slot) => element_value(machine, slot, || format!("the {name} element"), span),
                None => {
                    machine.note(Rule::ErrUnion, span, LIST_NONE_ROW);
                    Ok(error("none"))
                }
            }
        }

        (Value::Map(pairs, _), "len" | "count") => Ok(Value::Int(pairs.len() as i128, IntTy::INT)),
        (Value::Map(pairs, _), "is_empty") => Ok(Value::Bool(pairs.is_empty())),
        // `[type.map]`'s surface: "`m.clear()` drains (a `mut` receiver)",
        // and `[type.method.resolve]` step (1) lists it among `Map`'s builtins.
        (Value::Map(pairs, _), "clear") => {
            pairs.clear();
            Ok(Value::Unit)
        }
        // `[type.map]` (wolf-lang#344, the std-defined container rule on wolf-lang#11; wolf-interp#118's
        // second clause): `m.remove(k)` erases a key through a `mut` receiver
        // and answers `V ! {none}` — the erased value, or the `none` row with
        // the map unchanged, which is the READ's shape (`[mem.map.absent]`),
        // deliberately the same answer as `m[k]` so the two reads of an
        // absent key cannot disagree.
        //
        // "The remaining entries keep their order" costs nothing to honour
        // here: `Value::Map` is a `Vec` of pairs held in insertion order
        // (there is no hashing to perturb), so an erase is `Vec::remove` and
        // the survivors cannot reorder. That is the clause's stated cost
        // exactly — one scan to the key, one shift of the entries after it,
        // nothing freed.
        //
        // The zero-argument spelling is refused by SHAPE, not by name: the
        // table above now claims `remove`, and
        // `eval::tests::every_builtin_method_the_table_names_dispatches`
        // calls every claimed name with no arguments and requires that it
        // not answer "has no method".
        (Value::Map(pairs, _), "remove") => {
            let [key] = args.as_slice() else {
                return unsupported(format!(
                    "`remove` takes exactly one argument, the key to erase; {} given",
                    args.len()
                ));
            };
            match pairs.iter().position(|(k, _)| super::value_eq(k, key)) {
                // The erased value is answered, so a moved one is a read of
                // a moved element (#141) — asked before the entry goes.
                Some(at) => {
                    if let SlotState::Moved(moved_at) = pairs[at].1.state {
                        return machine.moved_element(
                            &format!("the value at key {key}"),
                            moved_at,
                            span,
                        );
                    }
                    Ok(pairs.remove(at).1.value)
                }
                None => {
                    machine.note(Rule::ErrUnion, span, MAP_NONE_ROW);
                    Ok(error("none"))
                }
            }
        }
        // Every value is read into a fresh live slot, so a moved one would
        // come back out laundered: it is a read of a moved element (#141).
        (Value::Map(pairs, _), "pairs") if pairs.iter().any(|(_, slot)| !slot.is_live()) => {
            let (key, moved_at) = pairs
                .iter()
                .find_map(|(key, slot)| match slot.state {
                    SlotState::Moved(at) => Some((key, at)),
                    SlotState::Live => None,
                })
                .expect("a slot that is not live is moved");
            machine.moved_element(&format!("the value at key {key}"), moved_at, span)
        }
        (Value::Map(pairs, _), "pairs") => Ok(Value::list(
            pairs
                .iter()
                .map(|(key, slot)| {
                    Slot::live(Value::Tuple(vec![
                        Slot::live(key.clone()),
                        Slot::live(slot.value.clone()),
                    ]))
                })
                .collect(),
            None,
            // A fresh container minted at the call lands in the ambient
            // region, which is its home (#25).
            Some(machine.current_region()),
        )),

        // -- the wolf-lang `01ab40c` builtin `str` surface -----------------------
        //
        // `corpus/strings/builtin_methods.lu` is the witness: `len` is bytes
        // and says so, probes take `str` needles, offsets out are BYTE
        // offsets, absence is a row (`none`), never a sentinel, and views
        // materialize `List`s at v0.
        (Value::Str(s), "len") => Ok(Value::Int(s.len() as i128, IntTy::INT)),
        (Value::Str(s), "is_empty") => Ok(Value::Bool(s.is_empty())),
        // `[mem.region.escape]` (wolf-lang#373, wolf-lang#321): "every `str`-producing
        // builtin that materializes — `upper`, `lower`, `repeat` and
        // `replace` build fresh bytes in the ambient region, and so does the
        // free producer `str_from_utf8` … each is a site exactly as `+` is".
        // So each answer is charged there and carries it as its home, and a
        // read after that region's wholesale free is the
        // `[mem.region.intra.2]` fault (E1010's dynamic half). The view side
        // of `[mem.str.view]` — `trim`, `get`, `strip_*`, the `split`/
        // `words`/`lines` pieces — allocates nothing, and since wolf-lang#422
        // (wolf-lang#392, wolf-interp#126) each product carries its
        // RECEIVER's home ([`view`]): the bytes it names live where the
        // receiver's live.
        (Value::Str(s), "upper") => produced_str(machine, s.to_uppercase(), "upper", span),
        (Value::Str(s), "lower") => produced_str(machine, s.to_lowercase(), "lower", span),
        // `[mem.str.ws]` (wolf-lang#440, wolf-interp#125): "the family takes no
        // argument" — a cutset is E0402 on every implementation. Through
        // 0.1.43 `trim` read one as a cutset and the other four ignored
        // theirs. The resolve rung refuses the call where it can see the
        // receiver is a `str`; one it could not see reaches here with its
        // argument and is declined by name, never trimmed by it.
        (Value::Str(_), "trim" | "trim_start" | "trim_end" | "words" | "lines")
            if !args.is_empty() =>
        {
            unsupported(format!(
                "`{name}` takes 0 arguments, but this call passes {} — `[mem.str.ws]`'s \
                 family takes no argument (E0402, which this machine decides at resolve only \
                 where it can see the receiver is a `str`)",
                args.len()
            ))
        }
        (Value::Str(s), "trim") => Ok(view(s, s.trim())),
        (Value::Str(s), "trim_start") => Ok(view(s, s.trim_start())),
        (Value::Str(s), "trim_end") => Ok(view(s, s.trim_end())),
        (Value::Str(s), "get") => {
            // `[mem.str.get]` — the boundary primitive, when the range
            // arrived as an evaluated value (`s.get(a..b)`, `s.get(r)`).
            // Open-ended and `^n` endpoints have no value shape; those
            // spellings are read off the syntax in `eval_method` and land
            // in `str_get` directly.
            let Some(Value::Range { start, end, .. }) = args.first() else {
                return unsupported("`str.get` takes a byte range, like `s.get(4..8)`".to_owned());
            };
            // A range VALUE's `end` is exclusive by construction
            // (`[type.range.accessor]`); `..=` was normalized where it was
            // built, so there is no inclusive flag left to honour here.
            str_get(machine, s, Some(*start), Some(*end), false, span)
        }
        (Value::Str(s), "chars") => {
            // `[mem.str.chars]` (; typed by wolf-lang `a900b8c`): the Unicode scalar
            // values encoded in `s`, in string order, one per code point, as
            // `char`s — `List[char]`, materialized like `bytes()`. Every
            // `str` is valid UTF-8 (`[mem.str.get]`), so the decode is total:
            // no yield is an error case, and a surrogate or out-of-range
            // value cannot appear — every element fits `char`'s domain by
            // construction. The byte tier is unchanged: `bytes()` stays the
            // byte view; `char` is the scalar tier, never a byte.
            Ok(Value::list(
                s.chars().map(|c| Slot::live(Value::Char(c))).collect(),
                None,
                Some(machine.current_region()),
            ))
        }
        (Value::Str(s), "bytes") => {
            // `[mem.str.chars]` (wolf-lang#236, wolf-lang#231): the byte tier has its
            // element type — `bytes()` returns `List[byte]`, not `List[int]`.
            // A `byte` IS the octet, so nothing converts on the way out and
            // `str_from_utf8` takes the answer straight back.
            //
            // The MATERIALIZING position charges (`[mem.str.view]`: a `let`
            // binding and a return materialize), at exact capacity, because
            // the length is known before the buffer is minted and there is no
            // push history to pay. `bytes()` in a CONSUMED position — the
            // walk, the index, the length — never reaches here: `eval` takes
            // it as the receiver's own view and charges nothing (#232).
            let bytes: Vec<Slot> = s.bytes().map(|b| Slot::live(Value::Byte(b))).collect();
            if machine.is_consumed_view(span) {
                // The view: the receiver's own `{ptr, len}`, charged to
                // nobody. The list this machine hands back is a
                // representation detail — a tree-walk has no pointers — and
                // the LEDGER is where the two positions differ, which is the
                // only place a wolf program can tell them apart.
                return Ok(Value::list(bytes, Some(ElemTy::Byte), None));
            }
            let home = machine.allocate(
                span,
                "str.bytes",
                ledger::byte_buffer_bytes(bytes.len() as u64),
            )?;
            Ok(Value::list(bytes, Some(ElemTy::Byte), Some(home)))
        }
        (Value::Str(s), "repeat") => {
            let Some(Value::Int(n, _)) = args.first() else {
                return unsupported("`repeat` takes a count".to_owned());
            };
            if *n < 0 {
                // `[mem.str.repeat]` (wolf-lang `3d5cee6`, #57): a negative count is a caller
                // contract violation — the deterministic `assert` trap on
                // every lane. Not `bounds` (no access is out of range), and
                // not the empty string (the older answer, retired by the
                // clause); `[conf.trap.map]`'s `assert` row names ruled
                // caller-contract violations of builtin surfaces now.
                return machine.fault(
                    TrapKind::Assert,
                    Rule::Assert,
                    span,
                    format!(
                        "`repeat({n})`: a negative repeat count is a caller contract violation \
                         (`[mem.str.repeat]`)"
                    ),
                );
            }
            produced_str(
                machine,
                s.repeat(usize::try_from(*n).unwrap_or_default()),
                "repeat",
                span,
            )
        }
        (Value::Str(s), "contains") => Ok(Value::Bool(match args.first() {
            Some(Value::Str(needle)) => s.contains(needle.as_str()),
            _ => false,
        })),
        (Value::Str(s), "starts_with") => Ok(Value::Bool(match args.first() {
            Some(Value::Str(prefix)) => s.starts_with(prefix.as_str()),
            _ => false,
        })),
        (Value::Str(s), "ends_with") => {
            let Some(Value::Str(suffix)) = args.first() else {
                return unsupported("`ends_with` takes a `str` needle".to_owned());
            };
            Ok(Value::Bool(s.ends_with(suffix.as_str())))
        }
        (Value::Str(s), "find" | "rfind") => {
            // Byte offsets out; absence is a row, not a sentinel
            // (`s.find("wolf") else 0 - 1` is the caller's choice, not ours).
            let Some(Value::Str(needle)) = args.first() else {
                return unsupported(format!("`{name}` takes a `str` needle"));
            };
            let hit = if name == "find" {
                s.find(needle.as_str())
            } else {
                s.rfind(needle.as_str())
            };
            match hit {
                Some(offset) => Ok(Value::Int(offset as i128, IntTy::INT)),
                None => {
                    machine.note(Rule::ErrUnion, span, "`find` yields the `none` row");
                    Ok(error("none"))
                }
            }
        }
        (Value::Str(s), "count") => {
            let Some(Value::Str(needle)) = args.first() else {
                return unsupported("`count` takes a `str` needle".to_owned());
            };
            if needle.is_empty() {
                // `[mem.str.empty]` (wolf-lang `3d5cee6`, #56): the searching family is
                // DEFINED on an empty needle — it matches nothing, so the
                // count is 0 on every lane.
                return Ok(Value::Int(0, IntTy::INT));
            }
            Ok(Value::Int(
                s.matches(needle.as_str()).count() as i128,
                IntTy::INT,
            ))
        }
        (Value::Str(s), "split") => {
            let Some(Value::Str(sep)) = args.first() else {
                return unsupported("`split` takes a `str` separator".to_owned());
            };
            if sep.is_empty() {
                // `[mem.str.empty]`: an empty separator matches nothing, so
                // the split yields the whole string as its one piece.
                return Ok(Value::list(
                    vec![Slot::live(Value::Str(s.clone()))],
                    None,
                    Some(machine.current_region()),
                ));
            }
            Ok(Value::list(
                s.split(sep.as_str())
                    .map(|part| Slot::live(view(s, part)))
                    .collect(),
                None,
                Some(machine.current_region()),
            ))
        }
        (Value::Str(s), "strip_prefix" | "strip_suffix") => {
            let Some(Value::Str(needle)) = args.first() else {
                return unsupported(format!("`{name}` takes a `str` needle"));
            };
            let stripped = if name == "strip_prefix" {
                s.strip_prefix(needle.as_str())
            } else {
                s.strip_suffix(needle.as_str())
            };
            match stripped {
                // The receiver's home, never the needle's: the rest is a
                // subslice of `s` and never of `needle` (wolf-lang#422).
                Some(rest) => Ok(view(s, rest)),
                None => {
                    machine.note(Rule::ErrUnion, span, "`strip` yields the `none` row");
                    Ok(error("none"))
                }
            }
        }
        (Value::Str(s), "replace") => {
            let (Some(Value::Str(from)), Some(Value::Str(to))) = (args.first(), args.get(1)) else {
                return unsupported("`replace` takes two `str` arguments".to_owned());
            };
            if from.is_empty() {
                // `[mem.str.empty]`: an empty needle matches nothing, so the
                // replacement is the identity — of the TEXT. The answer is
                // still `replace`'s fresh `str` (`[mem.region.escape]` names
                // the call a site, and a static checker cannot see the needle
                // is empty), so it is charged and homed like any other.
                return produced_str(machine, s.text.clone(), "replace", span);
            }
            produced_str(
                machine,
                s.replace(from.as_str(), to.as_str()),
                "replace",
                span,
            )
        }
        (Value::Str(s), "words") => Ok(Value::list(
            s.split_whitespace()
                .map(|word| Slot::live(view(s, word)))
                .collect(),
            None,
            Some(machine.current_region()),
        )),
        (Value::Str(s), "lines") => Ok(Value::list(
            s.lines().map(|line| Slot::live(view(s, line))).collect(),
            None,
            Some(machine.current_region()),
        )),
        (Value::Str(s), "to_int") => {
            // `[mem.str.to_int]`: `s.to_int() -> int ! {parse}`. `-> !int` is a
            // value, tagged; there is no unwinding (`[err.union]`).
            //
            // The row is the lowercase payload-free mark `parse`, not the
            // `NotAnInt` this implementation served from before 0.1.13 and the
            // compiler copied at wolf-lang#269. `[mem.str.parse]` (wolf-lang#272, wolf-lang#265)
            // rules the rename: the language's own pact is that payload-free
            // marks are lowercase bare words and CapCase names a payload's type
            // (W0603 warns a program that breaks it, and lists `parse` among its
            // examples), the OS families spell their conditions that way, and
            // the json builtins already answer `parse` for exactly this
            // condition. One mark per condition, never per method, so a second
            // parser would share it. The row carries no payload: the text is the
            // caller's, and a payload would copy it.
            //
            // The whitespace run the clause ignores is "exactly the set `trim`
            // removes", which is what `s.trim()` here means — the same call the
            // `trim` builtin two hundred lines up makes, so `s.to_int()` and
            // `s.trim().to_int()` are one value on every input by construction
            // rather than by coincidence.
            //
            // Parsed as `i64` and NOT as `i128` (wolf-interp#69, wolf-lang#263,
            // wolf-lang#269). `int` IS `IntTy::INT` — 64 bits, signed, checked — so an
            // `i128` parse accepts `"9223372036854775808"` and mints a
            // `Value::Int` holding a number no `int` can hold. Nothing rejects
            // it at the mint site, and the program's FIRST arithmetic on that
            // value then traps with an overflow it never wrote: a range error
            // at the parse displaced into a trap somewhere else, which is the
            // worst possible place to put it. `[mem.str.to_int]` now states it
            // outright — a magnitude outside `int`'s range is the row, because
            // there is no `int` the text names and X3 forbids a quiet wrap.
            match s.trim().parse::<i64>() {
                Ok(v) => Ok(Value::Int(i128::from(v), IntTy::INT)),
                Err(_) => {
                    machine.note(Rule::ErrUnion, span, "`to_int` yields an error value");
                    Ok(error("parse"))
                }
            }
        }

        // -- Tier 3: raw pointers (`[mem.unsafe.raw.1]`) -------------------
        (Value::Raw(ptr), "is_null") => Ok(Value::Bool(ptr.is_null())),
        // The strict-provenance spellings beside the casts
        // (`[mem.prov.expose]`, wolf-lang#565; wolf-interp#184). An address is the
        // 64-bit word read as `int`, as `p as int` reads it.
        (Value::Raw(ptr), "addr") => {
            let ptr = *ptr;
            // The clause says `addr` reads without exposing. This machine
            // still exposes here: every machine answers `1` on
            // `tests/rulings_is70/addr_no_expose` (a C pointer behaves as
            // exposed on the checked machine), and an unexposing `addr`
            // would part there, so the reading waits for a witness.
            machine.prov().expose(ptr, span);
            let address = machine.prov().address_of(ptr);
            machine.note(
                Rule::ProvExpose,
                span,
                format_args!("{ptr}.addr exposes its tag"),
            );
            Ok(Value::Int(as_int_bits(address), IntTy::INT))
        }
        (Value::Raw(ptr), "expose") => {
            // `p.expose()` is the cast `p as int`: it exposes the tag.
            let ptr = *ptr;
            machine.prov().expose(ptr, span);
            let address = machine.prov().address_of(ptr);
            machine.note(
                Rule::ProvExpose,
                span,
                format_args!("{ptr}.expose exposes its tag"),
            );
            Ok(Value::Int(as_int_bits(address), IntTy::INT))
        }
        (Value::Raw(ptr), "with_addr") => {
            // `p.with_addr(a)` is `p`'s own provenance at address `a`: an
            // offset from `p`, never a resolution among exposed tags.
            let ptr = *ptr;
            let [Value::Int(a, _)] = args.as_slice() else {
                return unsupported("`with_addr` takes one integer address".to_owned());
            };
            let word = super::prov::address_word(*a);
            let delta = word - machine.prov().address_of(ptr);
            let moved = super::prov::RawPtr {
                offset: ptr.offset + delta,
                ..ptr
            };
            machine.note(
                Rule::ProvExpose,
                span,
                format_args!("{ptr}.with_addr keeps its provenance at {moved}"),
            );
            Ok(Value::Raw(moved))
        }
        (Value::Raw(ptr), "with_exposed") => {
            // `p.with_exposed(a)` is the cast `a as *T` at `p`'s pointee.
            let ptr = *ptr;
            let [Value::Int(a, _)] = args.as_slice() else {
                return unsupported("`with_exposed` takes one integer address".to_owned());
            };
            let word = super::prov::address_word(*a);
            let made = machine.pointer_at(word, ptr.elem, ptr.signed, ptr.kind);
            machine.note(
                Rule::ProvExpose,
                span,
                format_args!("with_exposed: {word} becomes {made} with wildcard provenance"),
            );
            Ok(Value::Raw(made))
        }

        (Value::Closure(_) | Value::Fn(_), "call") => {
            let target = receiver.clone();
            machine.invoke(target, args, span)
        }

        // -- spec/03: scopes, channels, procs (`859df403`) -----------------------
        (Value::Scope(scope), "spawn") => {
            // `s.spawn(closure)` — task spawning is a *method* on a scope
            // handle; only procs have a keyword (`[gram.expr.conc]`).
            let scope = *scope;
            match args.into_iter().next() {
                Some(Value::Closure(closure)) => machine.spawn_closure_task(scope, &closure, span),
                Some(Value::Fn(qualified)) => {
                    // `s.spawn(worker)` — a named function with no captures.
                    let closure = super::value::ClosureValue {
                        params: Vec::new(),
                        // A named fn has no captures and takes no loans.
                        loans: Vec::new(),
                        claimed: Vec::new(),
                        decl: None,
                        body: crate::ast::Expr {
                            kind: Box::new(crate::ast::ExprKind::Call {
                                callee: crate::ast::Expr {
                                    kind: Box::new(crate::ast::ExprKind::Path(crate::ast::Path {
                                        segments: qualified
                                            .split("::")
                                            .map(|part| crate::ast::Ident {
                                                name: part.to_owned(),
                                                span,
                                            })
                                            .collect(),
                                        span,
                                    })),
                                    span,
                                    anchor: "gram.expr.primary",
                                },
                                args: Vec::new(),
                            }),
                            span,
                            anchor: "gram.expr.primary",
                        },
                        captures: Vec::new(),
                    };
                    machine.spawn_closure_task(scope, &closure, span)
                }
                other => unsupported(format!(
                    "`spawn` takes a closure, got {}",
                    other.map_or_else(|| "nothing".to_owned(), |v| v.kind())
                )),
            }
        }
        (Value::Chan(chan), "send") => {
            let chan = *chan;
            let value = args.into_iter().next().unwrap_or(Value::Unit);
            machine.chan_send(chan, value, span)
        }
        (Value::Chan(chan), "recv") => {
            let chan = *chan;
            machine.chan_recv(chan, span)
        }
        (Value::Chan(chan), "close") => {
            let chan = *chan;
            machine.chan_close(chan, span)
        }
        (Value::Proc(proc), "monitor") => {
            let proc = *proc;
            machine.proc_monitor(proc, span)
        }
        (Value::Proc(proc), "kill") => {
            let proc = *proc;
            machine.proc_kill(proc, span)
        }
        (Value::Proc(proc), "link") => {
            let proc = *proc;
            // `a.link(b)` names the partner; `w.link()` couples with the
            // calling task's proc ([conc.proc.link.pair]).
            let other = match args.first() {
                Some(Value::Proc(other)) => Some(*other),
                None => None,
                Some(other) => {
                    return unsupported(format!(
                        "`link` couples procs: expected a proc argument, got {}",
                        other.kind()
                    ));
                }
            };
            machine.proc_link(proc, other, span)
        }
        (Value::Proc(proc), "cancel") => {
            let proc = *proc;
            machine.proc_cancel(proc, span)
        }
        (Value::Proc(proc), "join") => {
            let proc = *proc;
            machine.proc_join(proc, span)
        }
        // Exit-reason predicates (`[conc.proc.exit]`): the closed set as
        // structural tags, queried without a `match`.
        (Value::Error(err), "is_normal") => Ok(Value::Bool(err.tag == "normal")),
        (Value::Error(err), "is_error") => Ok(Value::Bool(err.tag == "error")),
        (Value::Error(err), "is_killed") => Ok(Value::Bool(err.tag == "killed")),
        (Value::Error(err), "is_cancelled") => Ok(Value::Bool(err.tag == "cancelled")),
        // wolf-lang#204's fifth member and its one named kind (`[conc.proc.exit]`,
        // `[mem.region.cap.3]`): the class, and the allocation contract the
        // region-cap breach files under. `is_alloc_contract()` reads the
        // payload rather than a second tag, because `[conf.trap.set]` is the
        // closed vocabulary the payload is drawn from — a predicate per kind
        // would fork it.
        (Value::Error(err), "is_fault") => Ok(Value::Bool(err.tag == "fault")),
        (Value::Error(err), "is_alloc_contract") => Ok(Value::Bool(
            err.tag == "fault"
                && matches!(err.payload.first(), Some(Value::Str(kind))
                    if kind == crate::trap::TrapKind::AllocContract.as_str()),
        )),

        // -- Tier 2: pools and handles (`[mem.shared.handle]`) -------------
        (Value::PoolRef(pool), "reserve") => {
            let pool = *pool;
            // Reserving is a write into the pool's region.
            machine.check_pool_region(pool, span, true)?;
            let reserved = machine.store().reserve(pool);
            let (index, generation) = match reserved {
                None => return unsupported(format!("pool#{pool} does not exist")),
                Some(Ok(slot)) => slot,
                Some(Err(breach)) => {
                    return machine.cap_breach(breach, span, "`reserve` growing the pool");
                }
            };
            machine.note(
                Rule::HandleTwoPhase,
                span,
                format_args!("reserve pool#{pool}[{index}] at generation {generation}"),
            );
            Ok(Value::Handle(HandleValue {
                pool,
                index,
                generation,
            }))
        }
        (Value::PoolRef(pool), "init") => {
            let pool = *pool;
            machine.check_pool_region(pool, span, true)?;
            let (handle, value) = two_phase_args(&args, "init")?;
            machine.race_check_pool(pool, handle.index, true, span)?;
            // The slot is region data, so §4's store goes through §3's edge
            // table exactly like a struct field does.
            let owner = machine.store().pool_region(pool);
            machine.check_edge_into(owner, &value, span, "pool slot")?;
            if machine
                .store()
                .init_slot(pool, handle.index, handle.generation, value)
            {
                machine.note(
                    Rule::HandleTwoPhase,
                    span,
                    format_args!("init pool#{pool}[{}]", handle.index),
                );
                Ok(Value::Unit)
            } else {
                machine.stale_handle(handle, span)
            }
        }
        (Value::PoolRef(pool), "remove") => {
            let pool = *pool;
            machine.check_pool_region(pool, span, true)?;
            let Some(handle) = handle_arg(&args) else {
                return unsupported("`remove` takes a handle".to_owned());
            };
            machine.race_check_pool(pool, handle.index, true, span)?;
            if machine
                .store()
                .remove_slot(pool, handle.index, handle.generation)
            {
                machine.note(
                    Rule::HandleStale,
                    span,
                    format_args!(
                        "pool#{pool}[{}] freed; its generation bumped and every outstanding \
                         handle to it is now stale",
                        handle.index
                    ),
                );
                Ok(Value::Unit)
            } else {
                machine.stale_handle(handle, span)
            }
        }
        (Value::PoolRef(pool), "get") => {
            let pool = *pool;
            let Some(handle) = handle_arg(&args) else {
                return unsupported("`get` takes a handle".to_owned());
            };
            let _ = pool;
            machine.read_slot(handle, span)
        }
        (Value::PoolRef(pool), "len" | "count" | "is_empty") => {
            machine.check_pool_region(*pool, span, false)?;
            let count = machine
                .store()
                .pool(*pool)
                .map(|p| p.slots.iter().filter(|s| s.life == SlotLife::Live).count())
                .unwrap_or_default();
            if name == "is_empty" {
                Ok(Value::Bool(count == 0))
            } else {
                Ok(Value::Int(count as i128, IntTy::INT))
            }
        }
        (Value::PoolRef(pool), "alive" | "has") => {
            machine.check_pool_region(*pool, span, false)?;
            let Some(handle) = handle_arg(&args) else {
                return unsupported(format!("Pool.{name} takes a handle"));
            };
            if handle.pool != *pool {
                return unsupported(format!(
                    "Pool.{name} with a handle from another pool is outside the pinned accessor contract"
                ));
            }
            let life = machine
                .store()
                .slot(*pool, handle.index, handle.generation)
                .map(|s| s.life);
            match life {
                Some(SlotLife::Reserved) => unsupported(format!(
                    "Pool.{name} on a reserved slot is outside the pinned accessor contract"
                )),
                Some(SlotLife::Live) => Ok(Value::Bool(true)),
                _ => Ok(Value::Bool(false)),
            }
        }
        (Value::PoolRef(pool), "clear") => {
            machine.check_pool_region(*pool, span, true)?;
            let slots = machine
                .store()
                .pool(*pool)
                .expect("checked pool")
                .slots
                .iter()
                .enumerate()
                .map(|(i, s)| (i, s.generation, s.life))
                .collect::<Vec<_>>();
            if slots.iter().any(|(_, _, life)| *life == SlotLife::Reserved) {
                return unsupported(
                    "Pool.clear with reserved slots is outside the pinned accessor contract",
                );
            }
            for (index, _, life) in &slots {
                if *life == SlotLife::Live {
                    machine.race_check_pool(*pool, *index, true, span)?;
                }
            }
            for (index, generation, life) in slots {
                if life == SlotLife::Live {
                    machine.store().remove_slot(*pool, index, generation);
                }
            }
            machine.note(
                Rule::HandleStale,
                span,
                "clear invalidated the live pool slots",
            );
            Ok(Value::Unit)
        }

        // -- Tier 2: `shared` and `weak` (`[mem.shared.rc]`) ---------------
        (Value::Shared(cell), "clone") => {
            let cell = *cell;
            if machine.store().retain(cell) {
                machine.note(
                    Rule::SharedRc,
                    span,
                    format_args!("shared#{cell} cloned: one more strong owner"),
                );
                Ok(Value::Shared(cell))
            } else {
                unsupported(format!("shared#{cell} has no payload to clone"))
            }
        }
        (Value::Shared(cell), "downgrade") => {
            let cell = *cell;
            machine.store().downgrade(cell);
            machine.note(
                Rule::SharedWeak,
                span,
                format_args!("shared#{cell} downgraded: a weak edge keeps nothing alive"),
            );
            Ok(Value::Weak(cell))
        }
        (Value::Shared(cell), "strong_count") => {
            let count = machine.store().cell(*cell).map_or(0, |c| c.strong);
            Ok(Value::Int(i128::from(count), IntTy::INT))
        }
        (Value::Weak(cell), "upgrade") => {
            let cell = *cell;
            if machine.store().upgrade(cell) {
                machine.note(
                    Rule::SharedWeak,
                    span,
                    format_args!("weak#{cell} upgraded: the payload is still alive"),
                );
                Ok(Value::Shared(cell))
            } else {
                // `[mem.shared.rc.3]`: "upgrading yields an **option-shaped**
                // result the caller must handle". The clause names the shape
                // and not the tag; `None` is the shape's own word, and the
                // corpus handles it with a wildcard `else |_|`, so nothing
                // observable turns on the choice. Recorded as an open question
                // in `docs/approximation-contract.md`.
                machine.note(
                    Rule::SharedWeak,
                    span,
                    format_args!("weak#{cell} upgraded to nothing: the payload is gone"),
                );
                Ok(error("None"))
            }
        }

        // -- Tier 1: region values (`[mem.region]`) -------------------------
        (Value::Region(handle), "is_closed") => {
            let state = machine.store().state(handle.id);
            if machine.keeps(Rule::RegionOpen) {
                let label = machine.store().label(handle.id);
                let state = state.map_or_else(|| "gone".to_owned(), |state| state.to_string());
                machine.note(Rule::RegionOpen, span, format_args!("{label} is {state}"));
            }
            Ok(Value::Bool(!matches!(
                state,
                Some(super::region::RegionState::Open)
            )))
        }
        (Value::Region(handle), "is_frozen") => {
            let frozen =
                machine.store().state(handle.id) == Some(super::region::RegionState::Frozen);
            Ok(Value::Bool(frozen))
        }

        // `[type.method.take]`: `take` is the ownership verb and never a method
        // name. It parses in member position and no step finds it, and the
        // refusal names the two slices the clause gives the prefix and the
        // suffix.
        (receiver @ Value::List(..), "take") => unsupported(format!(
            "`{}` has no method `take`: `take` is the ownership verb and never a method name \
             ([type.method.take]) — the first `n` elements are the slice `xs[..n]` (faults \
             `bounds` past the end), the clamped prefix is `xs[..min(n, xs.len)]`, and the \
             suffix is `xs[n..]` (the counterparty's E0403)",
            receiver.kind()
        )),
        (receiver, name) => unsupported(format!(
            "`{}` has no method `{name}` in this machine's std subset",
            receiver.kind()
        )),
    }
}

/// An element's value, read out of its slot — or `[mem.tier0.move.2]`'s
/// `use-after-move` when the slot was moved out (wolffe-lang/wolf-interp#141),
/// or `[mem.region.intra.2]`'s `region-fault` when the value's own home was
/// freed (wolffe-lang/wolf-interp#232).
///
/// `Slot::take_value` marks a moved element and leaves its bytes behind; every
/// read that picks an element out of a container VALUE comes through here, so
/// none of them can hand those bytes on. `what` renders the element for the
/// trap line and is only built on the fault path.
fn element_value(
    machine: &mut Machine,
    slot: &Slot,
    what: impl FnOnce() -> String,
    span: Span,
) -> BResult {
    match slot.state {
        // An element whose own home died with its region is a read of freed
        // bytes, as a path read of the same element is (#232).
        SlotState::Live => {
            machine.check_home_read(&slot.value, what, span)?;
            Ok(slot.value.clone())
        }
        SlotState::Moved(at) => machine.moved_element(&what(), at, span),
    }
}

/// The first slot of `slots` that was moved out, with its position and move
/// site — the element a read of every slot in turn would trap on first.
pub(crate) fn first_moved(slots: &[Slot]) -> Option<(usize, Span)> {
    slots
        .iter()
        .enumerate()
        .find_map(|(i, slot)| match slot.state {
            SlotState::Moved(at) => Some((i, at)),
            SlotState::Live => None,
        })
}

/// The signature [`copy_within`] refuses every other argument shape by.
const COPY_WITHIN_SIGNATURE: &str = "copy_within(src: range[int], to: int)";

/// `[mem.list.copy-within]` (wolf-lang#1377, #435): `(mut xs).copy_within(src,
/// to)` copies `xs[src.start..src.end]` to the positions from `to` on, inside
/// the same list. After the call `xs[to + k]` holds what `xs[src.start + k]`
/// held before it, for every `0 <= k < n` with `n = src.end - src.start`; every
/// other element, the length and the capacity are unchanged, and the two
/// ranges may overlap either way, with a copy through a temporary list's
/// answer.
///
/// The questions are asked in the order the two machines answer them: the
/// static refusals first, since a program the compiler refuses never runs
/// there, then the faults of a defined execution, all before any element
/// changes.
///
/// 1. The arguments are a `range[int]` value and an `int`: any other shape is
///    the checker's, so `unsupported` by the signature. The range is already
///    exclusive (`a..=b` is normalised where it is built), and both count from
///    0 in any origin scope, as a range value always does.
/// 2. The call reads the whole list (`[mem.model.place.elem]` 1(c)), so a
///    moved element anywhere in it is a read of a moved element (E1001's
///    counterpart). A receiver place traps before the arm, at the receiver;
///    this is the same rule for a receiver this machine reached otherwise.
/// 3. The element type reaches no storage (`[mem.region.scalar]`), or the call
///    is the compiler's E1017. The resolve rung refuses the shapes it can see;
///    here the class is read off the values in hand (a list carries a declared
///    element type only for the integer widths and `byte`), and one that
///    reaches storage is refused by name, `unsupported`: never a copy of a
///    program the compiler refuses.
/// 4. The receiver's home is consulted as `push`'s and `reserve`'s is: a
///    `Freed` or `Frozen` home faults.
/// 5. The domain, `0 <= src.start <= src.end <= xs.len` and `0 <= to <=
///    xs.len - n`, compared in `i128` so no endpoint overflows: outside it the
///    call traps `bounds` (`[mem.ub.defined]`).
///
/// The copy allocates nothing and charges no ledger (`[mem.region.account.1]`):
/// the elements reach no storage, so the slots are copied as they are, front
/// to back when the destination is before the source and back to front
/// otherwise, which is the temporary list's answer.
fn copy_within(
    machine: &mut Machine,
    items: &mut std::sync::Arc<super::value::ListItems>,
    elem: Option<ElemTy>,
    home: Option<super::region::RegionId>,
    args: &[Value],
    span: Span,
) -> BResult {
    let (start, end, to) = match args {
        [
            Value::Range {
                start,
                end,
                elem: super::value::RangeElem::Int(_),
            },
            Value::Int(to, _),
        ] => (*start, *end, *to),
        _ => {
            let given: Vec<String> = args.iter().map(Value::kind).collect();
            return unsupported(format!(
                "`List.{COPY_WITHIN_SIGNATURE}` takes a `range[int]` value and an `int` \
                 ([mem.list.copy-within]), and was given ({}): the counterparty's checker \
                 refuses any other shape",
                given.join(", ")
            ));
        }
    };
    if let Some((index, at)) = first_moved(items) {
        return machine.moved_element(&format!("element {index} of the list"), at, span);
    }
    if elem.is_none()
        && let Some((index, slot)) = items
            .iter()
            .enumerate()
            .find(|(_, slot)| !super::scalar_only(&slot.value))
    {
        return unsupported(format!(
            "`copy_within` copies only elements that reach no storage ([mem.list.copy-within], \
             [mem.region.scalar]), and element {index} is {}, which reaches storage: the \
             counterparty's E1017 at the call. For such a list write the loop \
             `xs[to + k] = copy xs[src.start + k]`, in the order that reads each element before \
             it is overwritten",
            slot.value.kind()
        ));
    }
    machine.check_home_write(home, "this `copy_within`", span)?;
    let len = items.len() as i128;
    let n = end.checked_sub(start);
    let inside =
        0 <= start && start <= end && end <= len && n.is_some_and(|n| 0 <= to && to <= len - n);
    if !inside {
        return machine.fault(
            TrapKind::Bounds,
            Rule::Bounds,
            span,
            format!(
                "`copy_within({start}..{end}, {to})` is outside a list of {len} element(s): the \
                 domain is `0 <= src.start <= src.end <= xs.len` and `0 <= to <= xs.len - n` \
                 ([mem.list.copy-within]), checked before any element changes"
            ),
        );
    }
    // Inside the domain every number is in `0..=len`.
    let (start, to, n) = (start as usize, to as usize, (end - start) as usize);
    if n == 0 || start == to {
        return Ok(Value::Unit);
    }
    let items = std::sync::Arc::make_mut(items);
    if to < start {
        for k in 0..n {
            items[to + k] = items[start + k].clone();
        }
    } else {
        for k in (0..n).rev() {
            items[to + k] = items[start + k].clone();
        }
    }
    Ok(Value::Unit)
}

/// `e[i]` where `e` turned out to be a collection.
///
/// # Errors
///
/// `trap(bounds)` for an out-of-range index (`[mem.ub.defined]`: "OOB index /
/// split-code-point slice → trap `bounds`"), `unsupported` otherwise.
pub fn index(
    machine: &mut Machine,
    target: &Value,
    index: &Value,
    origin: u8,
    span: Span,
) -> BResult {
    match (target, index) {
        (Value::List(..) | Value::Tuple(_), Value::Int(i, _)) => {
            // The origin shift applies HERE — after the brackets resolved as
            // ordinal indexing (`[gram.expr.index.origin]`): under origin 1
            // the spelled index lowers by one checked subtraction, and the
            // ordinary bounds check judges the lowered value. The trap line
            // renders the index THE WRITER WROTE (`{i}`), never the lowered
            // one — the writer's-mode duty the index-origin rule puts on a machine whose human
            // line prints numbers. Map keys, pool handles and raw offsets
            // never reach this arm and never shift.
            let effective = if origin == 1 {
                machine.origin_shift(*i, span)?
            } else {
                *i
            };
            let items = target.seq_slots().expect("sequence arm");
            match usize::try_from(effective).ok().and_then(|e| items.get(e)) {
                Some(slot) => element_value(machine, slot, || format!("element {i}"), span),
                None => machine.fault(
                    TrapKind::Bounds,
                    Rule::Bounds,
                    span,
                    format!(
                        "index {i} is outside a collection of {} element(s)",
                        items.len()
                    ),
                ),
            }
        }
        // `pool[h]` — the checked slot access of `[mem.shared.handle.3]`. Every
        // deref compares generations; a stale one is `stale-handle`, in every
        // profile (`[mem.shared.handle.2]`).
        (Value::PoolRef(pool), Value::Handle(handle)) => {
            if handle.pool != *pool {
                return unsupported(format!(
                    "a handle into pool#{} was used against pool#{pool}; handles are indices into \
                     one pool",
                    handle.pool
                ));
            }
            machine.read_slot(*handle, span)
        }
        // `[mem.map.absent]` (wolf-lang#324): `m[k]` is `V ! {none}` — a bound key
        // answers its value, an absent key the payload-free tag `none`,
        // never `()` (this machine's answer through 0.1.33, the one
        // unchecked, untyped read the language had), never a zero, never a
        // trap. Keys compare by value (`[type.map.key]`: bytes for a `str`,
        // the value for `int`/`char`/`bool`; an `int` key's width is not
        // part of the key).
        (Value::Map(pairs, _), key) => match pairs.iter().find(|(k, _)| super::value_eq(k, key)) {
            Some((k, slot)) => {
                element_value(machine, slot, || format!("the value at key {k}"), span)
            }
            None => {
                machine.note(Rule::ErrUnion, span, MAP_NONE_ROW);
                Ok(error("none"))
            }
        },
        (Value::Str(_), Value::Int(_, _)) => unsupported(
            "there is no `s[i]` character indexing in wolf (D25); slice with a range".to_owned(),
        ),
        (Value::Raw(_), _) => unsupported(
            "a raw index is provenance-checked in `eval` before it reaches the std subset"
                .to_owned(),
        ),
        (target, index) => unsupported(format!(
            "{} cannot be indexed by {}",
            target.kind(),
            index.kind()
        )),
    }
}

/// `s[a..b]` — byte-offset checked slicing.
///
/// # Errors
///
/// `trap(bounds)` when an endpoint is outside the string or lands inside a
/// UTF-8 code point ("split-code-point slice", `[mem.ub.defined]`).
pub fn slice(
    machine: &mut Machine,
    target: &Value,
    start: Option<i128>,
    end: Option<i128>,
    inclusive: bool,
    writer: Option<(i128, i128)>,
    span: Span,
) -> BResult {
    // `writer` is Some only inside a 1-origin scope: the endpoint values as
    // the writer's mode reads them (spelled plain values as written, `^n`
    // and open sides as resolved), for the human bounds line — the index-origin rule's
    // writer's-mode duty. The CHECK always judges the lowered `from..to`.
    let range_text = |from: i128, to: i128| match writer {
        Some((wf, wt)) => format!("{wf}..{wt} (origin 1)"),
        None => format!("{from}..{to}"),
    };
    match target {
        Value::Str(s) => {
            let len = s.len() as i128;
            let from = start.unwrap_or(0);
            let to = end.map_or(len, |e| if inclusive { e + 1 } else { e });
            if from < 0 || to > len || from > to {
                let range = range_text(from, to);
                return machine.fault(
                    TrapKind::Bounds,
                    Rule::Bounds,
                    span,
                    format!("byte range {range} is outside a {len}-byte string"),
                );
            }
            let (from, to) = (from as usize, to as usize);
            if !s.is_char_boundary(from) || !s.is_char_boundary(to) {
                let range = range_text(from as i128, to as i128);
                return machine.fault(
                    TrapKind::Bounds,
                    Rule::Bounds,
                    span,
                    format!("byte range {range} splits a UTF-8 code point"),
                );
            }
            Ok(view(s, &s[from..to]))
        }
        Value::List(items, elem, _) => {
            let len = items.len() as i128;
            let from = start.unwrap_or(0);
            let to = end.map_or(len, |e| if inclusive { e + 1 } else { e });
            if from < 0 || to > len || from > to {
                let range = range_text(from, to);
                return machine.fault(
                    TrapKind::Bounds,
                    Rule::Bounds,
                    span,
                    format!("range {range} is outside a {len}-element List"),
                );
            }
            // Every element in the range is read into the new list, so a
            // moved one is a read of a moved element (#141) — the mark is not
            // carried into the copy for some later read to find.
            let (from, to) = (from as usize, to as usize);
            // The trap names no position: under origin 1 the writer's number
            // is not this 0-based one, and the move site says which.
            if let Some((_, at)) = first_moved(&items[from..to]) {
                return machine.moved_element("an element in the sliced range", at, span);
            }
            // The slice is a NEW list minted at this expression, so its home
            // is the ambient region here — not the receiver's (#25).
            Ok(Value::list(
                items[from..to].to_vec(),
                *elem,
                Some(machine.current_region()),
            ))
        }
        other => unsupported(format!("{} cannot be sliced", other.kind())),
    }
}

/// `s.get(a..b) -> str ! {none}` — `[mem.str.get]`, the boundary
/// primitive (wolf-lang `01ab40c`, the core of wolf-lang#17).
///
/// Answers the same question as the checked slice `s[a..b]` with the same
/// domain: **exactly** the inputs on which `s[a..b]` faults `bounds` — an
/// offset outside `0..=s.len`, `b < a`, or an offset that splits a UTF-8
/// code point — answer the tag `none`, and every other input answers the
/// slice value `s[a..b]` would produce, bit-identical. No third outcome
/// exists: `get` never faults on any input. End-relative endpoints (`^n`)
/// and open ends were resolved by the caller before the domain question
/// is asked, exactly as in `s[a..b]`.
///
/// # Errors
///
/// None from the range itself — that is the whole point. `Err` here is
/// only the machine's own signal plumbing.
pub fn str_get(
    machine: &mut Machine,
    s: &super::value::Str,
    start: Option<i128>,
    end: Option<i128>,
    inclusive: bool,
    span: Span,
) -> BResult {
    let len = s.len() as i128;
    let from = start.unwrap_or(0);
    let to = end.map_or(len, |e| if inclusive { e + 1 } else { e });
    let miss = |machine: &mut Machine| {
        machine.note(
            Rule::ErrUnion,
            span,
            "`str.get` answers the `none` row — oob and split-code-point are the same miss",
        );
        Ok(error("none"))
    };
    if from < 0 || to > len || from > to {
        return miss(machine);
    }
    let (from, to) = (from as usize, to as usize);
    if !s.is_char_boundary(from) || !s.is_char_boundary(to) {
        return miss(machine);
    }
    Ok(view(s, &s[from..to]))
}

/// A `[mem.str.view]` product: `text` is a subslice of `receiver`'s own
/// storage, so it lives where the receiver's bytes live and carries the
/// receiver's home (`[mem.region.escape]`, wolf-lang#422 for wolf-lang#392;
/// wolf-interp#126). It allocates nothing and charges nothing — allocating
/// nothing and pointing nowhere are different properties — and a view of a
/// literal (home `None`) stays site-free. Through 0.1.43 every view minted a
/// home-less `str`, so a view of a region-built `str` left its region clean
/// and printed from freed bytes; the region fault is the clause's answer.
fn view(receiver: &super::value::Str, text: &str) -> Value {
    Value::Str(super::value::Str {
        text: text.to_owned(),
        home: receiver.home,
    })
}

/// Exact arity for a modelled C intrinsic (wolf-interp#18 item 4): C
/// would coerce or ignore extras silently; the model refuses with the
/// shape named instead.
fn c_arity(name: &str, args: &[Value], want: usize) -> Result<(), Signal> {
    if args.len() == want {
        return Ok(());
    }
    Err(Signal::Unsupported(format!(
        "`{name}` takes exactly {want} argument(s), got {} — the modelled signature is the \
         real one (approximation-contract §8)",
        args.len()
    )))
}

/// A `size_t`-shaped argument.
fn c_size(args: &[Value], name: &str) -> Result<usize, Signal> {
    match args.first().and_then(Value::as_int) {
        Some(n) if n >= 0 => usize::try_from(n).map_err(|_| {
            Signal::Unsupported(format!(
                "`{name}` was asked for {n} bytes, which does not fit"
            ))
        }),
        _ => Err(Signal::Unsupported(format!(
            "`{name}` takes a non-negative byte count"
        ))),
    }
}

fn c_len(args: &[Value], at: usize, name: &str) -> Result<usize, Signal> {
    match args.get(at).and_then(Value::as_int) {
        Some(n) if n >= 0 => usize::try_from(n)
            .map_err(|_| Signal::Unsupported(format!("`{name}`'s length {n} does not fit"))),
        _ => Err(Signal::Unsupported(format!(
            "`{name}` takes a non-negative length"
        ))),
    }
}

/// `Option<&Value>` → `Option<Value>` for the `Copy`-shaped raw pointer, so the
/// call sites above read as one `let … else`.
/// A 64-bit address word read as `int`: its bits, so a higher-half address
/// is negative (`[mem.prov.expose]`).
fn as_int_bits(word: i128) -> i128 {
    if word >= 1i128 << 63 {
        word - (1i128 << 64)
    } else {
        word
    }
}

trait CopiedRaw {
    fn copied_raw(self) -> Option<Value>;
}

impl CopiedRaw for Option<&Value> {
    fn copied_raw(self) -> Option<Value> {
        match self {
            Some(Value::Raw(ptr)) => Some(Value::Raw(*ptr)),
            _ => None,
        }
    }
}

/// The declared error ROW of a builtin, where this repo pins one — the
/// prelude signatures the net and process module docs record from empirical
/// probes (`eval::net`, `eval::os`), and the mint-site closures of the
/// env/json/cwd/utf8 surfaces (the full set of tags each call can answer,
/// which IS its row: nothing else ever comes out of it).
///
/// Why the whole row and not just the raised tag (wolf-interp#47, wolf-std
/// F-0097): a handler's arm resolution asks the scrutinee's row which bare
/// lowercase arm names are TAGS (`[gram.expr.tagident]`'s "exactly as wide
/// as the declared row"; `eval::Machine::match_pattern`). A value carrying
/// only its own tag would let the *sibling* arms read as bindings again —
/// `match e { io => …, refused => … }` over a `refused` raise needs `io` to
/// resolve as a tag to NOT match — so the row rides whole, exactly as a
/// module-raised value's does (the #29 mechanism at the builtin's address).
///
/// The spec pins none of these signatures — the prelude "is not specified
/// yet" — so this table is this implementation's reading of its own pinned
/// module docs, never a guess at upstream's; the silence is filed rather
/// than absorbed (the lupin 0.1.15 pattern).
pub(crate) fn declared_row(name: &str) -> &'static [&'static str] {
    match name {
        // The wolf-lang `dae8ea0` net tier (`eval::net`'s module doc, probed prelude sigs).
        "net_listen" | "net_port" | "net_close" | "net_deadline" => &["io"],
        // `[os.net.nodelay]` (wolf-lang#262) — the second wolf-lang#262 clause that pins its
        // row outright, and it is one tag: a listener, a unix stream, a
        // forged or a closed handle are all `io`.
        "net_nodelay" => &["io"],
        // `[os.net.wait]` — the one wolf-lang#240 clause that names no host, so the
        // row is a single tag and no `unsupported` sits beside it.
        "net_wait" => &["io"],
        // `[os.net.listen.opts]` and `[os.proc.inherit]`'s child half: two
        // more rows the spec pins outright. `exists` is the "already in
        // use" answer, `denied` the privileged port, `unsupported` the
        // option or the construct refused BY NAME.
        "net_listen_with" => &["unsupported", "exists", "denied", "io"],
        "net_adopt_listener" => &["unsupported", "io"],
        // `[os.net.unix]` (wolf-lang#236, wolf-lang#227) — the ONE tier whose rows the
        // spec pins outright, so these two rows are the clause's and not this
        // implementation's reading. `unsupported` is the HOST, refused by
        // name and never a bare `io`; every other row is the path.
        "net_listen_unix" => &["unsupported", "exists", "not_found", "denied", "io"],
        "net_connect_unix" => &["unsupported", "refused", "not_found", "denied", "io"],
        "net_accept" => &["timeout", "io"],
        "net_connect" => &["refused", "timeout", "io"],
        "net_read" => &["closed", "timeout", "utf8", "io"],
        "net_write" => &["closed", "io"],
        // `[os.net.writev]` (wolf-lang#262): "the rows are `net_write`'s exactly" —
        // pinned by the clause, and notably NOT carrying `invalid`, which is
        // `net_write_bytes`'s own pre-write check over a shape a typed
        // `List[List[byte]]` cannot present.
        "net_writev" => &["closed", "io"],
        // `[os.net.writev.head]`: "the same rows" as `[os.net.writev]`.
        "net_writev_head" => &["closed", "io"],
        // The wolf-lang `7b5897b` byte pair (lupin 0.1.19, wolf-interp#52 / wolf-std F-0102):
        // no `utf8` row anywhere — a lone 0x80 is data — and `invalid`
        // is `net_write_bytes`' whole pre-write check (an element outside
        // 0..=255; wolf-std's facade adopts both rows verbatim).
        "net_read_bytes" => &["closed", "timeout", "io"],
        "net_write_bytes" => &["closed", "invalid", "io"],
        // The wolf-lang `5be3dd2` and `17ba766` fs tier (#109). `[os.fs.open]` pins the open family's
        // rows outright and `[os.fs.fstat]` pins the stat's; the rest are
        // the witnesses' and the probed lane's, and each one is written
        // where `eval::fs` answers it.
        //
        // `invalid` sits on `fs_open_mode` ALONE: it is the moded spelling's
        // own pre-open check over a mode outside the set, and `fs_open` and
        // `fs_create` carry their mode themselves, so no program can reach it
        // through them (`corpus/fs/open_nonblock.lu` pins the row on the
        // moded call).
        // Every row below was re-read at #116 off the compiled lane's own
        // E0602 ("this can also fail with …") at wolf 0.2.14, pin 30731a6 —
        // the declared row is what decides whether a lowercase arm reads as
        // a tag or binds, so a row this table spelled wider or narrower than
        // the call's was a handler that ran the wrong arm (wolf-interp#112).
        // `fs_create` declares no `not_found`: a missing parent is `io` there.
        "fs_open" => &["not_found", "denied", "io"],
        "fs_create" => &["denied", "io"],
        "fs_open_mode" => &["not_found", "denied", "exists", "invalid", "io"],
        // `[os.fs.fstat]`: "the row set is the path stat's, so one handler
        // serves both spellings"; on a handle the hosts answer `io` for
        // nearly everything, the entry being already resolved.
        "fs_fstat" | "fs_size" | "fs_modified_ms" => &["not_found", "denied", "io"],
        // #218: the record's row set is `fs_size`'s (`[os.fs.stat]`);
        // `invalid` is a path that is not a link (`[os.fs.readlink]`); a
        // listing of bytes has no `utf8` (`[os.fs.readdir]`).
        "fs_stat" | "fs_lstat" | "fs_read_dir_entries" => &["not_found", "denied", "io"],
        "fs_read_link" => &["not_found", "denied", "invalid", "io"],
        // #236: the changers' rows, as `[os.host.sigs]` lists them.
        // `unsupported` is windows' answer to a mode and a symbolic link.
        "fs_fstat_record" => &["io"],
        "fs_statfs" => &["not_found", "denied", "io"],
        "fs_open_at" | "fs_create_dir_at" | "fs_symlink_at" => &[
            "denied",
            "exists",
            "invalid",
            "io",
            "not_found",
            "unsupported",
        ],
        "fs_stat_at"
        | "fs_lstat_at"
        | "fs_remove_at"
        | "fs_remove_dir_at"
        | "fs_read_dir_entries_at" => &["denied", "invalid", "io", "not_found", "unsupported"],
        "fs_link_at" | "fs_rename_noreplace_at" => &[
            "cross_device",
            "denied",
            "exists",
            "invalid",
            "io",
            "not_found",
            "unsupported",
        ],
        "fs_set_mode_fd" => &["denied", "invalid", "io", "unsupported"],
        "fs_set_mode" => &["not_found", "denied", "invalid", "unsupported", "io"],
        "fs_open_perm" | "fs_create_dir_mode" | "fs_symlink" => &[
            "not_found",
            "denied",
            "exists",
            "invalid",
            "unsupported",
            "io",
        ],
        "fs_link" => &["not_found", "denied", "exists", "cross_device", "io"],
        "fs_set_times" => &["not_found", "denied", "invalid", "io"],
        "fs_truncate" => &["invalid", "io"],
        // #244: the owner's rows, as `[os.host.sigs]` lists them.
        "fs_set_owner" => &["not_found", "denied", "invalid", "unsupported", "io"],
        "fs_set_owner_fd" => &["denied", "invalid", "unsupported", "io"],
        // wolf-lang#804 (`[os.host.sigs]`'s three lines; wolf-interp#268).
        "fs_sync" => &["io"],
        "fs_access" => &["denied", "invalid", "io", "not_found", "unsupported"],
        "fs_sync_dir" => &["denied", "invalid", "io", "not_found", "unsupported"],
        "fs_realpath" => &["io", "not_found"],
        // `eof` is the read's own row — a read that wanted bytes and got
        // none. No corpus file reads twice, so it is pinned by `eval::fs`'s
        // unit tests rather than by the census; `[os.fs.open]`'s mode-5
        // prose is the clause that names it.
        "fs_read" => &["eof", "utf8", "io"],
        "fs_read_chunk" => &["eof", "io"],
        "fs_write" | "fs_close" => &["io"],
        // The handle's byte write (wolf-interp#112): `invalid` as at
        // `net_write_bytes`, over a shape a typed `List[byte]` cannot present.
        "fs_write_chunk" => &["invalid", "io"],
        // `[os.fs.seek]`, `[os.fs.tell]`, `[os.fs.read_at]` (#171): the
        // handle's offset. `unseekable` is a handle with no offset (a pipe,
        // a fifo, a socket, a terminal); `invalid` a whence outside the set
        // or an offset below zero; a tell cannot earn `invalid`.
        "fs_seek" => &["invalid", "io", "unseekable"],
        "fs_tell" => &["io", "unseekable"],
        "fs_read_at" => &["eof", "invalid", "io", "unseekable"],
        // The path readers: `utf8` on the text spelling and not on the byte
        // one, which is `net_read`/`net_read_bytes`'s split exactly — a lone
        // 0x80 is data to a byte reader and a refusal to a text reader.
        "fs_read_text" => &["not_found", "denied", "utf8", "io"],
        "fs_read_bytes" | "fs_write_text" | "fs_remove" | "fs_remove_dir_all" | "fs_remove_dir" => {
            &["not_found", "denied", "io"]
        }
        // `cross_device` and `exists` are the rename's own: the two host
        // refusals a caller answers with a copy (std.fs `move_file` takes
        // both as its fallback's triggers).
        "fs_rename" => &["not_found", "denied", "cross_device", "exists", "io"],
        // `exists` is the one-level create's point: it CREATED the directory
        // or it says what was already there.
        "fs_create_dir" => &["exists", "not_found", "denied", "io"],
        // The idempotent chain declares neither: an existing directory is
        // success and anything else in the way is `io`.
        "fs_create_dir_all" => &["denied", "io"],
        // `utf8` is a listing that holds a name no `str` can carry.
        "fs_read_dir" => &["not_found", "denied", "utf8", "io"],
        // `invalid` as at `net_write_bytes`: an element outside the octet,
        // checked before the write.
        "fs_write_bytes" => &["not_found", "denied", "invalid", "io"],
        // The wolf-lang `73ea338` process trio (`eval::os`'s module doc, probed prelude sigs).
        "os_spawn" => &["not_found", "denied", "io"],
        "os_wait" => &["signal", "io"],
        "os_kill" | "os_cwd" => &["io"],
        // wolf-lang `17ba766`'s `os_exe` (wolf-lang#69) and `[os.cpus]`'s single row: a
        // host that cannot answer, which is a ROW rather than a silent
        // default precisely so a program can say it did not learn the
        // number ([os.cpus], wolf-lang#233).
        "os_exe" | "os_cpus" => &["io"],
        "os_core_limit" | "os_core_off" => &["unsupported"],
        // `[os.hostname]`'s line of `[os.host.sigs]` (wolf 0.2.42).
        "os_hostname" => &["io", "unsupported", "utf8"],
        "os_set_core_limit" => &["denied", "invalid", "unsupported"],
        // `[os.proc.inherit]`: `unsupported` is the HOST (or, here, the
        // machine) refusing the handoff BY NAME; the rest is `os_spawn`'s
        // own row.
        "os_spawn_with" => &["unsupported", "not_found", "denied", "io"],
        // #213: the map's shape is `invalid` and windows' refusal of a
        // non-empty map `unsupported`, before any program is looked for.
        "os_spawn_fds" => &["unsupported", "invalid", "not_found", "denied", "io"],
        "os_pipe" | "os_isatty" => &["io"],
        // #224 (`[os.proc.exec]`): the spawn map's rows; it returns only
        // with one of them.
        "os_exec" => &["unsupported", "invalid", "not_found", "denied", "io"],
        // #217 (`[os.host.sigs]`'s eleven lines).
        "os_signal_ignore" | "os_signal_default" => &["unsupported", "io"],
        // wolf-lang `d99d81a`'s three (`[os.host.sigs]`), resolved at #264 (#259).
        "os_signal_listen" | "os_signal_wait" | "os_signal_raise" => &["io"],
        "os_signal_poll" | "os_proc_pid" | "os_wait_status" => &["io"],
        // #254 (`[os.host.sigs]`'s line); wolf-lang#789's two siblings.
        "os_wait_poll" | "os_wait_status_core" | "os_wait_poll_core" => &["io"],
        "os_spawn_job" => &["unsupported", "invalid", "not_found", "denied", "io"],
        "os_pgid" => &["unsupported"],
        // #238 (`[os.host.sigs]`'s five lines; `os_pid` has no row).
        "os_ppid" | "os_signal_ignored" => &["unsupported"],
        // #244 (`[os.host.sigs]`'s six lines).
        "os_uid" | "os_euid" | "os_gid" | "os_egid" => &["unsupported"],
        "os_groups" => &["unsupported", "io"],
        "os_set_ids" => &["denied", "invalid", "unsupported", "io"],
        "os_signal_send" => &["unsupported", "invalid", "not_found", "denied", "io"],
        "os_signal_number" => &["unsupported", "invalid"],
        // #252 (`[os.host.sigs]`'s six lines).
        "os_signal_send_group" | "os_signal_send_all" => {
            &["unsupported", "invalid", "not_found", "denied", "io"]
        }
        "os_set_pgid" => &["denied", "invalid", "unsupported", "io"],
        "os_signal_last" | "os_signal_realtime" => &["unsupported"],
        "os_signal_text" => &["unsupported", "invalid"],
        // wolf-lang#789 (`[os.host.sigs]`'s three lines).
        "os_signal_ignore_one" | "os_signal_default_one" => &["invalid", "io", "unsupported"],
        "os_exit_signal" => &["invalid", "unsupported"],
        "os_term_foreground" | "os_term_mode" | "os_term_set_foreground" => &["unsupported", "io"],
        "os_term_set_mode" => &["unsupported", "invalid", "io"],
        // wolf-lang#804's two terminal-side lines; wolf-lang#803's fork (`busy`).
        "os_term_restore_at_exit" | "os_signal_wait_fds" => &["invalid", "io", "unsupported"],
        "os_fork" => &["busy", "io", "unsupported"],
        // wolf-lang#1089 and wolf-lang#1102 (`[os.host.sigs]`'s three lines).
        "os_spawn_session" => &["unsupported", "invalid", "not_found", "denied", "io"],
        "os_setsid" => &["denied", "io", "unsupported"],
        "os_sid" => &["unsupported"],
        "os_sid_of" => &["denied", "not_found", "unsupported"],
        // wolf-lang#1089 and wolf-lang#1102's second lane (`[os.host.sigs]`'s seven lines).
        "os_wait_ready" | "os_ready_set" | "os_ready_wait" => &["invalid", "io", "unsupported"],
        "os_ready_open" | "net_peer_cred" => &["io", "unsupported"],
        "os_ready_close" => &["io"],
        "net_write_some" => &["busy", "closed", "invalid", "io"],
        // wolf-lang#1091 (`[os.host.sigs]`'s five lines).
        "os_term_open_pty" | "os_term_pty_name" => &["io", "unsupported"],
        "os_term_set_size" | "os_term_attr" | "os_term_set_attr" => {
            &["invalid", "io", "unsupported"]
        }
        // #242 (`[os.host.sigs]`'s three lines).
        "os_term_size" | "os_term_chars" | "os_signal_wait_fd" => &["unsupported", "io"],
        "os_chroot" => &["denied", "io", "not_found", "unsupported"],
        "os_getpriority" => &["unsupported"],
        "os_setpriority" => &["denied", "io", "unsupported"],
        "os_signal_action_one" => &["invalid", "io", "unsupported"],
        "os_chdir" => &["not_found", "denied", "io"],
        // The env pair and the json query tier: mint-site closures.
        "env_get" => &["invalid", "missing"],
        "env_set" | "env_unset" => &["invalid"],
        // #236 (`[os.fs.umask]`).
        "os_umask" => &["invalid", "unsupported"],
        "json_get" | "json_type" | "json_len" => &["parse", "missing", "kind"],
        // wolf-lang `e794ea7`: the one str-construction border (`utf8`, never a trap).
        "str_from_utf8" => &["utf8"],
        // `[os.fs.copy]` (#211): the chunk pair's rows — `eof` from the
        // read, `io` from either side.
        "fs_copy_chunk" => &["eof", "io"],
        // `[mem.list.bytes]` (#211): absence, as `xs.get(i)` answers it.
        "bytes_find" => &["none"],
        _ => &[],
    }
}

/// A `str` a builtin MATERIALIZES (`[mem.region.escape]`, wolf-lang#373): the fresh
/// bytes are charged to the ambient region at the call, at exact size, and
/// the value carries that region as its home — the same site rule
/// `Machine::built_str` gives `+` and interpolation.
/// `trap(argument-utf8)` (`[os.env.argv]`): a text argv reader met an
/// argument that is not UTF-8. The words are the compilers', the OS argv
/// index in them (the name is zero), and they ride the record's
/// `trap_message` as the checked machine's do.
fn argument_utf8(machine: &mut Machine, index: usize, span: Span) -> BResult {
    let words = format!("argument {index} is not UTF-8; read it with env_args_bytes()");
    machine
        .fault(TrapKind::ArgumentUtf8, Rule::ArgvUtf8, span, words.clone())
        .map_err(|signal| super::with_program_message(signal, Some(words)))
}

fn produced_str(machine: &mut Machine, text: String, what: &str, span: Span) -> BResult {
    let home = machine.allocate(span, what, ledger::str_bytes(text.len() as u64))?;
    Ok(Value::Str(super::value::Str::built(text, Some(home))))
}

/// The row-carrying error value a named builtin raises — pub(crate) because
/// the net tier (`eval::net`) mints the same shape. The tag travels with the
/// raising builtin's whole declared row ([`declared_row`]) so a downstream
/// handler's arms discriminate (wolf-interp#47).
pub(crate) fn error_value(name: &str, tag: &str) -> Value {
    Value::Error(Box::new(super::value::ErrorValue {
        tag: tag.to_owned(),
        payload: Vec::new(),
        enum_variant: false,
        enum_module: None,
        row: declared_row(name)
            .iter()
            .map(|tag| (*tag).to_owned())
            .collect(),
    }))
}

/// The one reason the four recoverable `List` reads cite. `[mem.list.pop]`
/// states them as one rule, so they say one thing (`OutOfBounds` retired
/// with the clause — the second CapCase payload-free mark W0603 counted).
const MAP_NONE_ROW: &str = "`m[k]` is `V ! {none}` — an absent key answers the `none` row, never `()`, a zero or a \
     trap (`[mem.map.absent]`); `m[k] = v` is the one place an absent key is a place";

const LIST_NONE_ROW: &str = "`pop`/`get`/`first`/`last` answer the `none` row — the recoverable List reads never fault \
     (`[mem.list.pop]`); `xs[i]` is the faulting twin";

/// The bare-tag error value of the surfaces with no pinned row (`none`, … —
/// the option-shaped members): the tag alone, no row vocabulary, exactly as
/// before #47's fix. Widening these is a separate ruling; nothing files a
/// bug against them.
fn error(tag: &str) -> Value {
    Value::Error(Box::new(super::value::ErrorValue {
        tag: tag.to_owned(),
        payload: Vec::new(),
        enum_variant: false,
        enum_module: None,
        row: Vec::new(),
    }))
}

/// The handle argument of `remove(h)` / `get(h)`.
fn handle_arg(args: &[Value]) -> Option<HandleValue> {
    match args.first() {
        Some(Value::Handle(handle)) => Some(*handle),
        _ => None,
    }
}

/// `init(h, v)`'s two arguments — phase two of `[mem.shared.handle.1]`.
fn two_phase_args(args: &[Value], name: &str) -> Result<(HandleValue, Value), Signal> {
    match (args.first(), args.get(1)) {
        (Some(Value::Handle(handle)), Some(value)) => Ok((*handle, value.clone())),
        _ => Err(Signal::Unsupported(format!(
            "`{name}` takes a handle and a value; pools are two-phase \
             (`[mem.shared.handle.1]`)"
        ))),
    }
}

/// #213 (`[os.proc.fds]`): `os_spawn_fds` past its argument shapes. The
/// outer `Err` is this machine's by-name refusal (a target above 2, or a
/// close); the inner one a row of the call's own.
#[cfg(not(target_family = "wasm"))]
fn spawn_fds_answer(
    machine: &mut Machine,
    argv: &[String],
    flat: &[i128],
) -> Result<Result<i128, &'static str>, String> {
    machine.set_last_os_error(0);
    let Some(pairs) = fd_map_of(flat) else {
        return Ok(Err("invalid"));
    };
    if cfg!(windows) && !pairs.is_empty() {
        return Ok(Err("unsupported"));
    }
    if let Some(&(target, _)) = pairs.iter().find(|(t, s)| *t > 2 || s.is_none()) {
        return Err(format!(
            "a descriptor map that {} in os_spawn_fds: this machine admits no `unsafe`, and \
             placing or closing a child's descriptor between fork and exec has no safe call \
             in std ([os.proc.fds])",
            if target > 2 {
                "names a descriptor above 2"
            } else {
                "closes a descriptor"
            }
        ));
    }
    let mut stdio: [Option<std::fs::File>; 3] = [None, None, None];
    for &(target, source) in &pairs {
        let Some(file) = source.and_then(|h| machine.files().duplicate(h)) else {
            return Ok(Err("io"));
        };
        let at = usize::try_from(target).expect("a target in 0..=2");
        stdio[at] = Some(file);
    }
    let cwd = machine.files().moved_cwd();
    let (spawned, code) = {
        let mut children = machine.children();
        let answer = children.spawn_fds(argv, stdio, cwd.as_deref());
        (answer, children.spawn_error())
    };
    machine.set_last_os_error(code);
    Ok(spawned)
}

/// #224 (`[os.proc.exec]`): the search path a bare program name falls back
/// to when the handed environment names no `PATH` — the clause's.
#[cfg(not(target_family = "wasm"))]
const EXEC_DEFAULT_PATH: &str = "/usr/bin:/bin";

/// #224 (`[os.proc.exec]`): `os_exec` past its argument shapes. `Ok(tag)`
/// is the row a failed exec answers (a successful one never returns); the
/// `Err` is this machine's by-name refusal.
#[cfg(not(target_family = "wasm"))]
fn exec_answer(
    machine: &mut Machine,
    exe: &str,
    argv: &[String],
    env: &[String],
    flat: &[i128],
) -> Result<&'static str, String> {
    machine.set_last_os_error(0);
    let entry_ok = |e: &String| match e.split_once('=') {
        None => false,
        Some((name, _)) => !name.is_empty() && !e.contains('\0'),
    };
    if argv.is_empty()
        || exe.contains('\0')
        || argv.iter().any(|w| w.contains('\0'))
        || !env.iter().all(entry_ok)
    {
        return Ok("invalid");
    }
    let Some(pairs) = fd_map_of(flat) else {
        return Ok("invalid");
    };
    if cfg!(windows) {
        return Ok("unsupported");
    }
    if let Some(&(target, _)) = pairs.iter().find(|(t, s)| *t > 2 || s.is_none()) {
        return Err(format!(
            "a descriptor map that {} in os_exec: this machine admits no `unsafe`, and placing \
             or closing a descriptor across an exec has no safe call in std ([os.proc.exec])",
            if target > 2 {
                "names a descriptor above 2"
            } else {
                "closes a descriptor"
            }
        ));
    }
    let mut stdio: [Option<std::fs::File>; 3] = [None, None, None];
    for &(target, source) in &pairs {
        let Some(file) = source.and_then(|h| machine.files().duplicate(h)) else {
            return Ok("io");
        };
        let at = usize::try_from(target).expect("a target in 0..=2");
        stdio[at] = Some(file);
    }
    let Ok(dir) = machine.fs_working_dir() else {
        return Ok("io");
    };
    let search = env
        .iter()
        .find_map(|e| e.strip_prefix("PATH="))
        .unwrap_or(EXEC_DEFAULT_PATH);
    let program = match exec_resolve(exe, search, &dir) {
        Ok(p) => p,
        Err(tag) => return Ok(tag),
    };
    machine.flush_for_exec();
    let (tag, code) = exec_replace(&program, argv, env, stdio, &dir);
    machine.set_last_os_error(code);
    Ok(tag)
}

/// #224 (`[os.proc.exec]`): the program `exe` names, asked before anything
/// moves — std's exec changes this process's descriptors before it tries
/// the program, so a refusal this machine can see coming must come first.
/// A name with `/` is used as written (relative to `dir`, the machine's
/// working directory): missing is `not_found`, a directory or a file with
/// no execute bit `denied`. A bare name is searched along `path`, an empty
/// component `dir`; the first regular file with an execute bit wins; none
/// is `not_found`, or `denied` when a candidate was a file without one.
#[cfg(not(target_family = "wasm"))]
fn exec_resolve(exe: &str, path: &str, dir: &std::path::Path) -> Result<String, &'static str> {
    #[cfg(unix)]
    fn runnable(md: &std::fs::Metadata) -> bool {
        use std::os::unix::fs::PermissionsExt as _;
        md.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    fn runnable(_md: &std::fs::Metadata) -> bool {
        false
    }
    if exe.is_empty() {
        return Err("not_found");
    }
    if exe.contains('/') {
        return match std::fs::metadata(dir.join(exe)) {
            Err(e) => Err(match e.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => "not_found",
                std::io::ErrorKind::PermissionDenied => "denied",
                _ => "io",
            }),
            Ok(md) if !md.is_file() || !runnable(&md) => Err("denied"),
            Ok(_) => Ok(exe.to_owned()),
        };
    }
    let mut saw_unrunnable = false;
    for component in path.split(':') {
        let cand = if component.is_empty() {
            format!("./{exe}")
        } else {
            format!("{}/{exe}", component.trim_end_matches('/'))
        };
        let Ok(md) = std::fs::metadata(dir.join(&cand)) else {
            continue;
        };
        if !md.is_file() {
            continue;
        }
        if runnable(&md) {
            return Ok(cand);
        }
        saw_unrunnable = true;
    }
    Err(if saw_unrunnable {
        "denied"
    } else {
        "not_found"
    })
}

/// Direct `execve`: POSIX's ENOEXEC is a failure, never permission to
/// invoke a shell. Safe nix calls preserve this crate's no-unsafe boundary.
/// On failure restore descriptor mappings and cwd before handing back the
/// original errno, including a failure while installing the map.
///
/// SIGPIPE (#308, wolf-interp#307): Rust's runtime ignores it before
/// `main`, and `execve` keeps an ignored signal ignored, so 0.1.57 handed
/// every image it started an ignored SIGPIPE the program never asked for
/// (std's exec, before the direct `execve`, set it back itself). Just before the
/// `execve` SIGPIPE is CAUGHT instead — signal-hook's safe flag action, a
/// handler that only stores to a flag — and POSIX `execve` sets every
/// caught signal to its default in the new image. If the exec
/// fails the action is removed, and lupin's own SIGPIPE is ignored again,
/// as before the call (measured: `ci/r41e/calib-candidate-e194b69.log`;
/// pinned by `tests/exec_sigpipe_r41e.rs`), so a write to a pipe with no
/// reader is still the program's `io` row (EPIPE). The signal mask is
/// passed through unchanged, as 0.1.56 and every spawn path do.
#[cfg(all(unix, not(target_family = "wasm")))]
fn exec_replace(
    program: &str,
    argv: &[String],
    env: &[String],
    stdio: [Option<std::fs::File>; 3],
    dir: &std::path::Path,
) -> (&'static str, i128) {
    use nix::unistd::{dup2_stderr, dup2_stdin, dup2_stdout, execve};
    use std::ffi::CString;
    use std::os::fd::AsFd;
    let program = CString::new(program).expect("validated executable");
    let argv: Vec<_> = argv
        .iter()
        .map(|s| CString::new(s.as_str()).expect("validated argv"))
        .collect();
    let env: Vec<_> = env
        .iter()
        .map(|s| CString::new(s.as_str()).expect("validated environment"))
        .collect();
    let run = || -> std::io::Result<()> {
        let old_dir = std::env::current_dir()?;
        let old_zero = std::io::stdin().as_fd().try_clone_to_owned()?;
        let old_one = std::io::stdout().as_fd().try_clone_to_owned()?;
        let old_two = std::io::stderr().as_fd().try_clone_to_owned()?;
        let error = (|| -> std::io::Result<()> {
            std::env::set_current_dir(dir)?;
            if let Some(file) = &stdio[0] {
                dup2_stdin(file)?;
            }
            if let Some(file) = &stdio[1] {
                dup2_stdout(file)?;
            }
            if let Some(file) = &stdio[2] {
                dup2_stderr(file)?;
            }
            let pipe = signal_hook::flag::register(
                signal_hook::consts::SIGPIPE,
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            )?;
            let answer = execve(&program, &argv, &env);
            signal_hook::low_level::unregister(pipe);
            match answer {
                Err(error) => Err(error.into()),
                Ok(never) => match never {},
            }
        })();
        let _ = dup2_stdin(&old_zero);
        let _ = dup2_stdout(&old_one);
        let _ = dup2_stderr(&old_two);
        let _ = std::env::set_current_dir(old_dir);
        error
    };
    let error = run().expect_err("execve only returns on failure");
    let tag = match error.kind() {
        std::io::ErrorKind::NotFound => "not_found",
        std::io::ErrorKind::PermissionDenied => "denied",
        _ => "io",
    };
    (tag, error.raw_os_error().map_or(0, i128::from))
}

#[cfg(all(not(unix), not(target_family = "wasm")))]
fn exec_replace(
    _program: &str,
    _argv: &[String],
    _env: &[String],
    _stdio: [Option<std::fs::File>; 3],
    _dir: &std::path::Path,
) -> (&'static str, i128) {
    ("unsupported", 0)
}

/// The wasm build's reason for declining a name of the hosted-only process
/// and signal tier (#255, wolf-interp#245). The tier is more than the wolf-lang `73ea338`
/// trio it began as: it reads this process's ids, its parent's, a signal's
/// number on the host, and it signals and starts processes. A page has no
/// host process for any of those, so the decline names the tier and the
/// missing process, never "spawning" — `os_pid` spawns nothing, and until
/// #255 the reason said it was "the wolf-lang `73ea338` process trio" with "no processes to
/// spawn" (wolf-web#61 saw it in all six cells of the site's gate).
#[cfg(any(test, target_family = "wasm"))]
pub(crate) fn hosted_tier_decline(name: &str) -> String {
    format!(
        "`{name}` belongs to the hosted-only process and signal tier ([os.proc], \
         [os.signal]): this wasm build runs in a page, with no host process of its own to \
         ask about, signal from or start another from, so the tier is declined rather \
         than mocked"
    )
}

/// #217 (`[os.proc.job]`): `os_spawn_job` past its argument shapes; the
/// outer `Err` is this machine's by-name refusal, the inner a row.
#[cfg(not(target_family = "wasm"))]
fn spawn_job_answer(
    machine: &mut Machine,
    argv: &[String],
    flat: &[i128],
    group: i128,
    tty: i128,
    defaults: i128,
) -> Result<Result<i128, &'static str>, String> {
    machine.set_last_os_error(0);
    let Some(pairs) = fd_map_of(flat) else {
        return Ok(Err("invalid"));
    };
    if group < -1 || tty < -1 || defaults < 0 || defaults & !SIG_LISTENABLE != 0 {
        return Ok(Err("invalid"));
    }
    let plain = group == -1 && tty == -1 && defaults == 0;
    if cfg!(windows) && !(plain && pairs.is_empty()) {
        return Ok(Err("unsupported"));
    }
    if tty >= 0 || defaults != 0 {
        return Err(format!(
            "an os_spawn_job that {}: this machine admits no `unsafe`, and std has no call to \
             make that change in the child before exec ([os.proc.job], [os.term.note] R8)",
            if tty >= 0 {
                "hands the child the terminal"
            } else {
                "sets dispositions back to default"
            }
        ));
    }
    if let Some(&(target, _)) = pairs.iter().find(|(t, s)| *t > 2 || s.is_none()) {
        return Err(format!(
            "a descriptor map that {} in os_spawn_job: this machine admits no `unsafe`, and \
             placing or closing a child's descriptor between fork and exec has no safe call \
             in std ([os.proc.fds])",
            if target > 2 {
                "names a descriptor above 2"
            } else {
                "closes a descriptor"
            }
        ));
    }
    let mut stdio: [Option<std::fs::File>; 3] = [None, None, None];
    for &(target, source) in &pairs {
        let Some(file) = source.and_then(|h| machine.files().duplicate(h)) else {
            return Ok(Err("io"));
        };
        let at = usize::try_from(target).expect("a target in 0..=2");
        stdio[at] = Some(file);
    }
    let g = (group >= 0).then(|| i32::try_from(group).unwrap_or(i32::MAX));
    let cwd = machine.files().moved_cwd();
    let (spawned, code) = {
        let mut children = machine.children();
        let answer = children.spawn_job(argv, stdio, cwd.as_deref(), g);
        (answer, children.spawn_error())
    };
    machine.set_last_os_error(code);
    Ok(spawned)
}

/// #213 (`[os.proc.fds]`): the flat `[target, source, …]` map as pairs, or
/// `None` for a list that is not a map — the `invalid` row: an odd length, a
/// target outside `0..=255`, a target named twice, a source below `-1`, more
/// than 64 pairs. A source of `-1` ("closed in the child") is `None`.
#[cfg(not(target_family = "wasm"))]
/// #244 (`[os.proc.ids.set]`, `[os.fs.owner]`): the largest user or group
/// id — one below the all-ones word every host call reads as "leave this
/// id alone".
pub(crate) const ID_MAX: i128 = 0xFFFF_FFFE;

/// #244 (`[os.proc.ids.set]`): the most supplementary groups one drop takes.
#[cfg(not(target_family = "wasm"))]
const GROUPS_MAX: usize = 65536;

#[cfg(not(target_family = "wasm"))]
fn fd_map_of(flat: &[i128]) -> Option<Vec<(i128, Option<i128>)>> {
    if !flat.len().is_multiple_of(2) || flat.len() / 2 > 64 {
        return None;
    }
    let mut out: Vec<(i128, Option<i128>)> = Vec::with_capacity(flat.len() / 2);
    for pair in flat.chunks_exact(2) {
        let (target, source) = (pair[0], pair[1]);
        if !(0..=255).contains(&target) || source < -1 || out.iter().any(|&(t, _)| t == target) {
            return None;
        }
        out.push((target, (source >= 0).then_some(source)));
    }
    Some(out)
}

/// `[os.term.mode]`'s shape: a mode is a set of fields — bits 0..7 (#217's
/// three, #242's `FLOW` and `EXTENDED`, wolf-lang#804's `RAW_CR`, `RAW_OUTPUT` and
/// `STRIP8`; each new bit's 0 is the usual setting), `VMIN` in
/// bits 8..15 and `VTIME` in 16..23; wolf-lang#1009 and wolf-lang#1023 adds `RAW_LF` at bit 24.
/// A negative mode, or any bit from 25 up,
/// is `invalid` before the handle is read, for `os_term_set_mode` and
/// `os_term_restore_at_exit` alike.
#[cfg(not(target_family = "wasm"))]
fn term_mode_shape(mode: i128) -> bool {
    mode >= 0 && mode & !0x01FF_FFFF == 0
}

/// wolf-lang#1091 (`[os.term.attr]`): what RFC 4254 section 8's opcode (with RFC
/// 8160's 42) names, which fixes the range of a value set through it.
#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum TermOp {
    /// 1..18, a `c_cc` character: -1..255.
    Char,
    /// 30..42, 50..62, 70..75, 92 and 93, a flag: 0..1.
    Flag,
    /// 90 CS7 and 91 CS8, the character size: 0..1.
    Size,
    /// 128 and 129, a speed in bits per second: 0..4294967295.
    Speed,
}

/// wolf-lang#1091: the kind of the op, or `None` outside the 56 of the vocabulary (0,
/// 19..29, 43..49, 63..69, 76..89, 94..127, 130 and up, a negative).
#[cfg(not(target_family = "wasm"))]
fn term_op(op: i128) -> Option<TermOp> {
    match op {
        1..=18 => Some(TermOp::Char),
        30..=42 | 50..=62 | 70..=75 | 92 | 93 => Some(TermOp::Flag),
        90 | 91 => Some(TermOp::Size),
        128 | 129 => Some(TermOp::Speed),
        _ => None,
    }
}

/// wolf-lang#1091: whether a set's `value` is inside its op's range.
#[cfg(not(target_family = "wasm"))]
fn term_value_shaped(kind: TermOp, value: i128) -> bool {
    match kind {
        TermOp::Char => (-1..=255).contains(&value),
        TermOp::Flag | TermOp::Size => (0..=1).contains(&value),
        TermOp::Speed => (0..=4_294_967_295).contains(&value),
    }
}

/// wolf-lang#1091 (`[os.term.attr]`): whether the observation target's `termios`
/// lacks the op — macOS 15, 16, 37, 52 and 71; linux 11, 15 and 17 (and
/// PAX, which runs linux's static binaries). Every other unix target reads
/// linux's, as `corpus/os/pty_rows.lu`'s own `lacks` does. A decision about
/// the target, never a host call, so a bundle observed as linux answers as
/// linux on any exporter.
#[cfg(not(target_family = "wasm"))]
fn term_op_lacking(op: i128) -> bool {
    if crate::attrs::build_target().ends_with("-darwin") {
        matches!(op, 15 | 16 | 37 | 52 | 71)
    } else {
        matches!(op, 11 | 15 | 17)
    }
}

/// wolf-lang#1091 (`[os.term.attr]`): the runtime's own table of the speeds every host
/// names, in bits per second; a set of any other is `unsupported`.
#[cfg(not(target_family = "wasm"))]
const TERM_SPEEDS: [i128; 19] = [
    0, 50, 75, 110, 134, 150, 200, 300, 600, 1200, 1800, 2400, 4800, 9600, 19200, 38400, 57600,
    115_200, 230_400,
];

/// #238 (wolf-lang#679, `[os.signal.set]`): the twenty listenable meanings
/// (bits 0..19).
#[cfg(not(target_family = "wasm"))]
const SIG_LISTENABLE: i128 = (1 << 20) - 1;

/// wolf-lang#1089 and wolf-lang#1102's second lane (`[os.ready.wait]`): an element's bit 61, a net
/// handle, and bit 62, write interest (`[os.signal.wait.write]`'s mark).
#[cfg(not(target_family = "wasm"))]
const READY_NET: i128 = 1 << 61;
#[cfg(not(target_family = "wasm"))]
const READY_WRITE: i128 = 1 << 62;

/// wolf-lang#1089 and wolf-lang#1102's second lane (`[os.ready.wait]`, `[os.ready.set]`): whether a wait's
/// meaning set is one `[os.signal.set]`'s shape rule refuses. Set 0 asks for
/// no meaning and passes; any other set is held to the rule: a bit outside
/// the twenty listenable meanings, or a negative set, is refused.
#[cfg(not(target_family = "wasm"))]
fn ready_set_refused(set: i128) -> bool {
    set != 0 && set & !SIG_LISTENABLE != 0
}

/// wolf-lang#1089 and wolf-lang#1102's second lane (`[os.ready.wait]`): whether one element names a live
/// handle of its table. A negative element names none; bit 61 reads the
/// rest as a net handle (a listener or a stream of either family), and
/// without it the rest is an fs handle as `os_signal_wait_fds` takes one (0..2
/// the standard streams, 3 and up the fs table); bit 62 asks for write
/// interest and names nothing itself. Any other high bit leaves a number no
/// table holds.
#[cfg(not(target_family = "wasm"))]
fn ready_element_live(machine: &Machine, element: i128) -> bool {
    if element < 0 {
        return false;
    }
    let handle = element & !(READY_NET | READY_WRITE);
    if element & READY_NET != 0 {
        let mut net = machine.net();
        net.names_a_socket(handle)
    } else {
        let mut files = machine.files();
        files.names_a_stream(handle)
    }
}

/// #238: one meaning of the whole table — the twenty, `KILL`, `STOP` and
/// the six fault signals (bits 0..27).
#[cfg(not(target_family = "wasm"))]
fn sig_one_sendable(m: i128) -> bool {
    m > 0 && m & (m - 1) == 0 && m & !((1 << 28) - 1) == 0
}

/// #252 (`[os.signal.host]`): the observation target's last signal number
/// as its ABI fixes it — 64 on linux (the kernel's 64; glibc's and musl's
/// `SIGRTMAX`), 31 on macOS. `None` on any other target. This is a shape
/// bound, not a host call: the bundle must use the same fixed target here
/// as in the following error/refusal decision. Ordinary observations use
/// `HOST_TRIPLE` and retain their host's bounds.
#[cfg(not(target_family = "wasm"))]
fn target_last_signal() -> Option<i128> {
    let target = crate::attrs::build_target();
    if target.contains("-linux-") {
        Some(64)
    } else if target.ends_with("-darwin") {
        Some(31)
    } else {
        None
    }
}

/// #252 (`[os.signal.send]`, `[os.signal.host]`): the SHAPE of a sending
/// call's meaning (and `os_signal_text`'s, which takes 0 since wolf-lang#789; with
/// `zero` false, the one-meaning calls' of wolf-lang#789): 0 where `zero` allows
/// it, one of the 28, or `-N` for the host's signal `N`,
/// `1 <= N <=` the host's last. Windows has no numbers: any `-N` is past
/// the shape there (the call answers `unsupported`).
#[cfg(not(target_family = "wasm"))]
fn sig_send_shape(m: i128, zero: bool) -> bool {
    if m == 0 {
        return zero;
    }
    if m < 0 {
        if crate::attrs::build_target().contains("-windows-") {
            return true;
        }
        return target_last_signal()
            .is_some_and(|last| m.checked_neg().is_some_and(|n| (1..=last).contains(&n)));
    }
    sig_one_sendable(m)
}

/// wolf-lang#789 (`[os.signal.disp.one]`): `KILL` or `STOP`, by its bit or by its
/// host number `-N` — the two signals no process can catch or ignore, so
/// no disposition call takes them. A host with no numbering here
/// (windows; any host [`host_signal_number`] does not carry) names
/// neither by a number.
#[cfg(not(target_family = "wasm"))]
fn sig_uncatchable(m: i128) -> bool {
    const KILL: i128 = 1 << 20;
    const STOP: i128 = 1 << 21;
    if m == KILL || m == STOP {
        return true;
    }
    m < 0
        && [KILL, STOP]
            .into_iter()
            .any(|bit| host_signal_number(bit).is_some_and(|n| m.checked_neg() == Some(n)))
}

/// #238 (`[os.signal.number]`): a meaning's signal number, by bit index,
/// as the host's ABI fixes it — linux (the generic numbering x86-64 and
/// aarch64 share) and macOS. `None` on any other host: this machine links
/// no libc to ask, and does not guess.
#[cfg(not(target_family = "wasm"))]
fn host_signal_number(m: i128) -> Option<i128> {
    // RELOAD TERMINATE QUIT UPGRADE INTERRUPT SUSPEND BG_READ BG_WRITE CHILD
    // USER ALARM BROKEN_PIPE ABORT CONTINUE RESIZE URGENT VIRTUAL_ALARM
    // PROFILE_ALARM CPU_LIMIT FILE_LIMIT KILL STOP SEGMENT_FAULT BUS_ERROR
    // ARITHMETIC ILLEGAL BREAKPOINT BAD_SYSCALL
    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "riscv64"
        )
    ))]
    const TABLE: Option<[i128; 28]> = Some([
        1, 15, 3, 12, 2, 20, 21, 22, 17, 10, 14, 13, 6, 18, 28, 23, 26, 27, 24, 25, 9, 19, 11, 7,
        8, 4, 5, 31,
    ]);
    #[cfg(target_os = "macos")]
    const TABLE: Option<[i128; 28]> = Some([
        1, 15, 3, 31, 2, 18, 21, 22, 20, 30, 14, 13, 6, 19, 28, 16, 26, 27, 24, 25, 9, 17, 11, 10,
        8, 4, 5, 12,
    ]);
    #[cfg(not(any(
        all(
            target_os = "linux",
            any(
                target_arch = "x86_64",
                target_arch = "aarch64",
                target_arch = "riscv64"
            )
        ),
        target_os = "macos"
    )))]
    const TABLE: Option<[i128; 28]> = None;
    let i = usize::try_from(m.trailing_zeros()).ok()?;
    TABLE.map(|t| t[i])
}

#[cfg(all(test, not(target_family = "wasm")))]
mod signal_shape_target_tests {
    use super::sig_send_shape;

    #[test]
    fn signal_shape_uses_the_observation_target_not_the_exporter() {
        let original = crate::attrs::build_target();
        for (target, last) in [
            ("x86_64-unknown-linux-gnu", Some(64)),
            ("aarch64-apple-darwin", Some(31)),
            ("x86_64-pc-windows-msvc", None),
        ] {
            crate::attrs::with_build_target(target, || {
                assert!(sig_send_shape(0, true));
                assert!(!sig_send_shape(0, false));
                assert!(sig_send_shape(1, false));
                assert!(!sig_send_shape(3, true));
                assert!(!sig_send_shape(1 << 28, true));
                for m in [-1, -31, -32, -64, -65, -1099511627776, i128::MIN] {
                    let expected =
                        last.is_none_or(|last| m.checked_neg().is_some_and(|n| n <= last));
                    assert_eq!(sig_send_shape(m, true), expected, "{target}: {m}");
                }
                // An exporter already observing Windows must still use
                // Linux's bounds inside the bundle, then restore Windows.
                crate::attrs::with_build_target("x86_64-unknown-linux-gnu", || {
                    assert!(sig_send_shape(-64, true));
                    assert!(!sig_send_shape(-65, true));
                    assert!(!sig_send_shape(-1099511627776, true));
                });
                assert_eq!(crate::attrs::build_target(), target);
            });
            assert_eq!(crate::attrs::build_target(), original);
        }
    }
}

// Keep filling at one boundary. getrandom owns EINTR and short reads; a failed
// fill never hands even a partial buffer to wolf. Allocation failure uses the
// same fail-closed trap as a failed OS request, never a PRNG or empty success.
#[cfg(not(target_family = "wasm"))]
#[derive(Debug, PartialEq, Eq)]
enum EntropyFailure {
    Contract,
    Source,
}

#[cfg(not(target_family = "wasm"))]
fn entropy_bytes<E>(
    n: i128,
    fill: impl FnOnce(&mut [u8]) -> Result<(), E>,
) -> Result<Vec<u8>, EntropyFailure> {
    let n = usize::try_from(n).map_err(|_| EntropyFailure::Contract)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(n)
        .map_err(|_| EntropyFailure::Source)?;
    bytes.resize(n, 0);
    if n != 0 {
        fill(&mut bytes).map_err(|_| EntropyFailure::Source)?;
    }
    Ok(bytes)
}

#[cfg(all(test, not(target_family = "wasm")))]
mod entropy_tests {
    use super::{EntropyFailure, entropy_bytes};

    #[test]
    fn empty_and_negative_requests_never_touch_the_source() {
        assert_eq!(
            entropy_bytes::<()>(0, |_| panic!("empty needs no entropy")),
            Ok(vec![])
        );
        assert_eq!(
            entropy_bytes::<()>(-1, |_| panic!("invalid count")),
            Err(EntropyFailure::Contract)
        );
    }

    #[test]
    fn partial_entropy_on_failure_is_never_returned() {
        assert_eq!(
            entropy_bytes(32, |b| {
                b[0] = 7;
                Err(())
            }),
            Err(EntropyFailure::Source)
        );
        assert_eq!(
            entropy_bytes(i128::from(usize::MAX as u64), |_| Ok::<_, ()>(())),
            Err(EntropyFailure::Source)
        );
    }

    #[test]
    fn the_fill_boundary_owns_the_whole_buffer() {
        assert_eq!(
            entropy_bytes(3, |b| {
                b.copy_from_slice(&[0, 128, 255]);
                Ok::<_, ()>(())
            }),
            Ok(vec![0, 128, 255])
        );
    }
}
