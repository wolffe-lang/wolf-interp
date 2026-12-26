//! The script host mode's state (`lupin script-host`): a program that waits
//! on a socket for days, bounded by what it does between two inputs.
//!
//! Nothing here is language semantics. A machine carries a [`ScriptHost`]
//! only when that command built it; every other door leaves it absent, and
//! the machine is then exactly what it was.
//!
//! # A turn
//!
//! A **turn** is the work done between two inputs. It begins when a wait, a
//! read, an accept or a sleep answers, and ends at the next one. The turn
//! before the first input is the **start** and has limits of its own. Time
//! the kernel holds the program parked is not counted.
//!
//! # A stop is final
//!
//! A limit reached, or a call the mode refuses, is a [`Stop`]. It travels as
//! the machine's `unsupported` signal, which a few places inside the
//! evaluator catch to try something else. So the stop is kept here, every
//! later step meets it again, and the command reads it from here and never
//! from the outcome.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Map, Value as Json};

use super::value::Value;
use crate::diag::Span;
use crate::sema::Program;

/// How many steps pass between two looks at the clock.
const CLOCK_EVERY: u64 = 4096;

/// The limits of one run. Zero turns a limit off.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub start_steps: u64,
    pub start_ms: u64,
    pub turn_steps: u64,
    pub turn_ms: u64,
    /// Waits in a row that found something ready while the program took
    /// nothing: a loop around a socket whose end it ignores.
    pub idle_ready: u64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            start_steps: 10_000_000,
            start_ms: 5_000,
            turn_steps: 2_000_000,
            turn_ms: 1_000,
            idle_ready: 1_000,
        }
    }
}

/// Where something happened, as the report spells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub file: String,
    pub line: usize,
    pub col: usize,
}

/// Why the mode ended a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop {
    pub reason: &'static str,
    pub detail: String,
    /// `None` when the file cannot be told: a module of several files.
    pub site: Option<Site>,
}

#[derive(Debug)]
struct Turn {
    began: Instant,
    parked: Duration,
}

/// The mode's half of a machine, shared by every task of the run.
pub struct ScriptHost {
    limits: Limits,
    report: Mutex<Box<dyn Write + Send>>,
    turn: Mutex<Turn>,
    /// Steps taken in this turn.
    steps: AtomicU64,
    /// Inputs answered: zero while the start is running.
    turns: AtomicU64,
    /// Returns from the kernel's wait.
    wakes: AtomicU64,
    /// See [`Limits::idle_ready`].
    idle_ready: AtomicU64,
    stopped: AtomicBool,
    stop: Mutex<Option<Stop>>,
    /// The site of the last trap raised.
    fault: Mutex<Option<Site>>,
}

fn locked<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("script host lock")
}

impl ScriptHost {
    /// A host that writes its records to `report`.
    #[must_use]
    pub fn new(limits: Limits, report: Box<dyn Write + Send>) -> ScriptHost {
        ScriptHost {
            limits,
            report: Mutex::new(report),
            turn: Mutex::new(Turn {
                began: Instant::now(),
                parked: Duration::ZERO,
            }),
            steps: AtomicU64::new(0),
            turns: AtomicU64::new(0),
            wakes: AtomicU64::new(0),
            idle_ready: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            stop: Mutex::new(None),
            fault: Mutex::new(None),
        }
    }

    /// The program is loaded and about to run: says what it is made of
    /// (standard library files aside) and starts the start's clock.
    pub(crate) fn loaded(&self, program: &Program) {
        let mut files = BTreeMap::new();
        for unit in program.modules.values().flat_map(|module| &module.units) {
            if !unit.from_std {
                files.insert(
                    shown(&unit.file, &program.entry),
                    crate::sha256::hex(unit.source.as_bytes()),
                );
            }
        }
        let files: Vec<Json> = files
            .into_iter()
            .map(|(path, sha256)| serde_json::json!({ "path": path, "sha256": sha256 }))
            .collect();
        let mut record = Map::new();
        record.insert("files".to_owned(), files.into());
        self.record("loaded", record);
        *locked(&self.turn) = Turn {
            began: Instant::now(),
            parked: Duration::ZERO,
        };
    }

    /// Writes one record: a line of JSON. A report that cannot be written is
    /// its reader's condition, not the program's.
    pub fn record(&self, name: &str, fields: Map<String, Json>) {
        let mut line = Map::new();
        line.insert("lupin-script".to_owned(), 1.into());
        line.insert("record".to_owned(), name.into());
        line.extend(fields);
        let mut report = locked(&self.report);
        let _ = writeln!(report, "{}", Json::Object(line));
        let _ = report.flush();
    }

    /// One evaluation step. `Some` when the run must end, with the reason
    /// and the sentence behind it.
    pub(crate) fn step(&self) -> Option<(&'static str, String)> {
        if self.stopped.load(Ordering::Relaxed) {
            return self.stopped().map(|stop| (stop.reason, stop.detail));
        }
        let taken = self.steps.fetch_add(1, Ordering::Relaxed) + 1;
        let start = self.in_start();
        let limit = if start {
            self.limits.start_steps
        } else {
            self.limits.turn_steps
        };
        if limit != 0 && taken > limit {
            return Some(if start {
                (
                    "start-steps",
                    format!("{limit} evaluation steps before the first input"),
                )
            } else {
                (
                    "turn-steps",
                    format!("{limit} evaluation steps in one turn"),
                )
            });
        }
        if taken.is_multiple_of(CLOCK_EVERY) {
            return self.clock();
        }
        None
    }

    /// The clock's half of the limits.
    pub(crate) fn clock(&self) -> Option<(&'static str, String)> {
        let worked = {
            let turn = locked(&self.turn);
            turn.began.elapsed().saturating_sub(turn.parked)
        };
        let (limit, reason, when) = if self.in_start() {
            (self.limits.start_ms, "start-ms", "before the first input")
        } else {
            (self.limits.turn_ms, "turn-ms", "in one turn")
        };
        (limit != 0 && worked >= Duration::from_millis(limit))
            .then(|| (reason, format!("{limit} ms of work {when}")))
    }

    fn in_start(&self) -> bool {
        self.turns.load(Ordering::Relaxed) == 0
    }

    /// An input arrived: a new turn, with whole budgets.
    pub(crate) fn next_turn(&self) {
        self.turns.fetch_add(1, Ordering::Relaxed);
        self.steps.store(0, Ordering::Relaxed);
        *locked(&self.turn) = Turn {
            began: Instant::now(),
            parked: Duration::ZERO,
        };
    }

    /// The kernel held the program for this long and let it go.
    #[cfg_attr(not(unix), allow(dead_code, reason = "the mode is served on unix"))]
    pub(crate) fn woke(&self, parked: Duration) {
        self.wakes.fetch_add(1, Ordering::Relaxed);
        locked(&self.turn).parked += parked;
    }

    /// The program took, sent or closed something, or a deadline passed.
    pub(crate) fn progressed(&self) {
        self.idle_ready.store(0, Ordering::Relaxed);
    }

    /// A wait found something ready. `Some` when it has done so too often
    /// with nothing taken in between.
    pub(crate) fn found_ready(&self) -> Option<(&'static str, String)> {
        let limit = self.limits.idle_ready;
        let seen = self.idle_ready.fetch_add(1, Ordering::Relaxed) + 1;
        (limit != 0 && seen > limit).then(|| {
            (
                "spin",
                format!(
                    "{limit} waits in a row found a socket ready and the program took nothing \
                     from it: a closed socket stays ready until it is closed here too"
                ),
            )
        })
    }

    /// Ends the run. The first stop is the one that is kept.
    pub(crate) fn set_stop(&self, stop: Stop) {
        let mut slot = locked(&self.stop);
        if slot.is_none() {
            *slot = Some(stop);
        }
        self.stopped.store(true, Ordering::Relaxed);
    }

    /// Why the mode ended the run, if it did.
    #[must_use]
    pub fn stopped(&self) -> Option<Stop> {
        locked(&self.stop).clone()
    }

    pub(crate) fn set_fault(&self, site: Option<Site>) {
        *locked(&self.fault) = site;
    }

    /// Where the last trap was raised.
    #[must_use]
    pub fn fault(&self) -> Option<Site> {
        locked(&self.fault).clone()
    }

    #[must_use]
    pub fn turns(&self) -> u64 {
        self.turns.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn wakes(&self) -> u64 {
        self.wakes.load(Ordering::Relaxed)
    }
}

/// A loaded file's name as the reader knows it. The loader reaches the files
/// beside a bare `main.lu` through the directory `.`, and spells an absolute
/// path with its first slash twice.
#[must_use]
pub fn shown(file: &str, entry: &str) -> String {
    if let Some(rest) = file.strip_prefix("//") {
        return format!("/{rest}");
    }
    let bare = !entry.contains('/');
    file.strip_prefix("./")
        .filter(|_| bare)
        .unwrap_or(file)
        .to_owned()
}

/// `span` in `module`'s own file, when the module has just one. A span says
/// where in a file and not in which, so a module of several files has no
/// answer here and none is guessed.
pub(crate) fn site(program: &Program, module: &str, span: Span) -> Option<Site> {
    let [unit] = program.modules.get(module)?.units.as_slice() else {
        return None;
    };
    let (line, col) = crate::diag::line_col(&unit.source, span.start);
    Some(Site {
        file: shown(&unit.file, &program.entry),
        line,
        col,
    })
}

/// This process's largest resident size so far, in KiB.
#[cfg(unix)]
#[must_use]
pub fn peak_kib() -> Option<u64> {
    use nix::sys::resource::{UsageWho, getrusage};
    let peak = u64::try_from(getrusage(UsageWho::RUSAGE_SELF).ok()?.max_rss()).ok()?;
    // Darwin counts bytes, every other host KiB.
    Some(if cfg!(target_vendor = "apple") {
        peak / 1024
    } else {
        peak
    })
}

/// The calls this mode refuses: starting a process, becoming another one,
/// TCP, and standard input. A Unix socket is served.
///
/// Standard input may be the script's own connection, put there by whoever
/// started it, and a byte read from it would be missing from the messages.
/// So no file call touches descriptor 0, whether it reads or only changes a
/// setting.
pub(crate) fn refused(name: &str, args: &[Value]) -> Option<&'static str> {
    match name {
        "read_line" => Some("standard input"),
        _ if name.starts_with("fs_") && matches!(args.first(), Some(Value::Int(0, _))) => {
            Some("standard input")
        }
        "os_spawn" | "os_spawn_with" | "os_spawn_fds" | "os_spawn_job" | "os_spawn_session"
        | "os_fork" => Some("starting a process"),
        "os_exec" => Some("replacing this process"),
        "net_listen" | "net_listen_with" | "net_connect" => Some("TCP"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(limits: Limits) -> ScriptHost {
        ScriptHost::new(limits, Box::new(std::io::sink()))
    }

    #[test]
    fn a_name_is_shown_as_it_was_given() {
        for (file, entry, want) in [
            ("./main.lu", "main.lu", "main.lu"),
            ("main.lu", "main.lu", "main.lu"),
            ("./part.lu", "./main.lu", "./part.lu"),
            ("ui/part.lu", "ui/main.lu", "ui/part.lu"),
            ("//etc/ui/part.lu", "//etc/ui/main.lu", "/etc/ui/part.lu"),
        ] {
            assert_eq!(shown(file, entry), want);
        }
    }

    #[test]
    fn a_step_limit_is_the_turns_own() {
        let host = host(Limits {
            start_steps: 2,
            turn_steps: 3,
            ..Limits::default()
        });
        assert!(host.step().is_none() && host.step().is_none());
        assert_eq!(host.step().expect("over").0, "start-steps");
        for _ in 0..5 {
            host.next_turn();
            for _ in 0..3 {
                assert!(host.step().is_none());
            }
            assert_eq!(host.step().expect("over").0, "turn-steps");
        }
    }

    #[test]
    fn a_zero_turns_a_limit_off() {
        let host = host(Limits {
            start_steps: 0,
            start_ms: 0,
            turn_steps: 0,
            turn_ms: 0,
            idle_ready: 0,
        });
        for _ in 0..3 * CLOCK_EVERY {
            assert!(host.step().is_none());
            assert!(host.found_ready().is_none());
        }
        assert!(host.clock().is_none());
    }

    #[test]
    fn parked_time_is_not_work() {
        let host = host(Limits {
            turn_ms: 20,
            ..Limits::default()
        });
        host.next_turn();
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(host.clock().expect("over").0, "turn-ms");
        host.woke(Duration::from_secs(1));
        assert!(host.clock().is_none());
        assert_eq!(host.wakes(), 1);
    }

    #[test]
    fn progress_starts_the_idle_count_again() {
        let host = host(Limits {
            idle_ready: 2,
            ..Limits::default()
        });
        for _ in 0..4 {
            assert!(host.found_ready().is_none() && host.found_ready().is_none());
            host.progressed();
        }
        assert!(host.found_ready().is_none() && host.found_ready().is_none());
        assert_eq!(host.found_ready().expect("over").0, "spin");
    }

    #[test]
    fn the_first_stop_is_kept_and_met_by_every_later_step() {
        let host = host(Limits::default());
        for reason in ["spin", "refused"] {
            host.set_stop(Stop {
                reason,
                detail: reason.to_owned(),
                site: None,
            });
        }
        assert_eq!(host.step().expect("stopped").0, "spin");
        assert_eq!(host.step().expect("still stopped").0, "spin");
    }
}
