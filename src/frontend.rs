//! The phase ladder, and what this implementation actually completes on it.
//!
//! This is where `spec/01`'s lexer and parser, `sema`'s module machinery and
//! `eval`'s dynamic semantics meet `spec/06`'s observation record. The whole
//! file is one contract: `[proto.record.phase]`.
//!
//! > `phase_reached` names the deepest phase that **completed**. An
//! > implementation that cannot complete a phase because a construct is outside
//! > its current coverage reports the last *completed* phase with verdict
//! > `unsupported` — never the incomplete phase. A `fail(CODE)` verdict reports
//! > the phase that failed as `phase_reached`.
//!
//! # The ladder mapping (`2db56b73` to `ad995d98`)
//!
//! The canonical ladder is `none, lex, parse, resolve, typecheck, mem, wir,
//! run`. It is the *compiler's* pipeline; an interpreter does not have all of
//! it, and pretending otherwise is what `[proto.record.phase]` forbids. What
//! this implementation completes, rung by rung:
//!
//! | rung | wolf-interp | note |
//! |---|---|---|
//! | `lex` | the mode-stack lexer | `4d9ed236` |
//! | `parse` | the full-surface parser | `4d9ed236` |
//! | `resolve` | **sema-lite** — the module graph, item collection, visibility, and (since `859df403`) the module laws E0302–E0305 | `2db56b73`, `859df403` |
//! | `typecheck` | *not implemented* | the type checker is the compiler's half (`sema` docs) |
//! | `mem` | *not implemented* | the borrow/region checkers are the compiler's half |
//! | `wir` | *not implemented* | there is no IR here; a tree-walk has no lowering |
//! | `run` | the tree-walk evaluator: `ad995d98`'s region machine, `b8e33ab5`'s provenance oracle, `859df403`'s sim scheduler (spec/03) | `2db56b73` to `859df403` |
//!
//! Two consequences, both deliberate:
//!
//! - `--phase=typecheck|mem|wir` reports `resolve` + `unsupported`. It asks the
//!   implementation to *stop after* a phase this one never performs, and the
//!   deepest thing it did complete is `resolve`.
//! - `--phase=run` (and the default) can report `run` even though `typecheck`
//!   and `mem` were skipped, because the run **completed**. The static rungs
//!   this machine skips are exactly the properties it enforces dynamically
//!   instead — that is the sema boundary, not a gap in the evidence.
//!
//! A program the machine cannot evaluate — regions, `shared`, concurrency,
//! comptime, method dispatch, an unimplemented std name — reports `resolve`
//! (the last completed rung) with verdict `unsupported` and the reason on the
//! `x-unsupported` extension key (`[proto.record.ext]`; the verdict itself
//! carries no payload, per `[proto.record.verdict]`).

use std::path::{Path, PathBuf};

use crate::diag::Diag;
use crate::eval::prov::UbFinding;
use crate::eval::{Machine, Outcome, SchedRequest, Trap};
use crate::lex;
use crate::parse;
use crate::phase::Phase;
use crate::protocol::{Diagnostic, Verdict};
use crate::sema::{self, LoadError};

/// What the implementation made of one program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub phase_reached: Phase,
    pub verdict: Verdict,
    /// Empty unless the verdict is `fail`, and then exactly one: this parser
    /// performs no recovery, so there is no second diagnostic to report and
    /// `[proto.cmp.phase]` compares only the first anyway.
    pub diagnostics: Vec<Diagnostic>,
    /// The diagnostic behind a `fail`, with its message and clause anchor —
    /// for humans, never for the wire.
    pub detail: Option<Diag>,
    /// The warning observations (`[proto.record.warn]`, wolf-lang `955bb58` — issue #19):
    /// `Some` once the lint pass has run (the program loaded), `None` before
    /// it could — honest-absent, never an empty array the analyses did not
    /// stand behind.
    pub warnings: Option<Vec<crate::protocol::Warning>>,
    /// The program's output, when it ran.
    pub stdout: Vec<u8>,
    /// Why the verdict is `unsupported`. Rides `x-unsupported`; never the
    /// verdict itself (`[proto.record.verdict]` gives verdicts no payload).
    pub reason: Option<String>,
    /// The fault behind a `trap`, for humans: spans, clause anchor, one
    /// sentence.
    pub trap: Option<Trap>,
    /// The finding behind a `ub` verdict: the §7 row, the two spans, the
    /// licensed optimization and the borrow-tree slice.
    pub ub: Option<UbFinding>,
    /// `--trace`'s rule log, when it was asked for.
    pub trace: Vec<String>,
    /// Regions still holding memory when the program ended (`ad995d98`'s leak
    /// assertion). Empty for every phase that does not run.
    pub leaks: Vec<crate::eval::region::RegionId>,
    /// C allocations never freed. Leaks are defined and safe
    /// (`[mem.ub.defined]`); this is a report.
    pub host_leaks: Vec<crate::eval::prov::AllocId>,
    /// `Err` when the region forest invariant broke during the run — an
    /// interpreter bug, surfaced rather than swallowed.
    pub forest: Result<(), String>,
    /// The file each entry of `warnings` lies in, as the loader named it
    /// (wolf-lang#437); index for index with `warnings`.
    pub warning_files: Vec<String>,
    /// `[proto.record.diag]`'s file table (wolf-lang#437), package-relative,
    /// the entry at index 0 — `Some` only when a diagnostic lies outside the
    /// entry. When it is `Some`, every entry of `diagnostics` carries its
    /// `file` index already and `warning_file_index` holds the warnings'.
    pub files: Option<Vec<String>>,
    /// The `files` index of each entry of `warnings`, for the warning-severity
    /// diagnostics the record builds from them. Empty when `files` is `None`.
    pub warning_file_index: Vec<u64>,
    /// #255 (wolf-interp#249): the verdict is `unsupported` and the refusal
    /// came DURING the run — the program had started (and may have printed,
    /// spawned, written). `phase_reached` still names the deepest phase
    /// that completed (`[proto.record.phase]`), so the record says this on
    /// `x-unsupported-at`.
    pub refused_in_run: bool,
    /// #255 (wolf-interp#249): the processes the run started and this
    /// machine ended because it refused (`eval::Run::ended`), by id.
    pub ended: Vec<u32>,
}

impl Observation {
    fn failed(phase: Phase, diag: Diag) -> Observation {
        Observation {
            diagnostics: vec![diag.to_protocol()],
            verdict: Verdict::Fail(diag.code.to_owned()),
            detail: Some(diag),
            ..Observation::clean(phase, Verdict::Pass)
        }
    }

    /// Several rejections in one file: every one on the wire, the first the
    /// verdict's (`[proto.cmp.phase]` compares the first).
    fn failed_all(phase: Phase, diags: Vec<Diag>) -> Observation {
        let mut diags = diags.into_iter();
        let first = diags.next().expect("a refusal carries a diagnostic");
        let mut observation = Observation::failed(phase, first);
        observation
            .diagnostics
            .extend(diags.map(|diag| diag.to_protocol()));
        observation
    }

    fn clean(phase: Phase, verdict: Verdict) -> Observation {
        Observation {
            phase_reached: phase,
            verdict,
            diagnostics: Vec::new(),
            detail: None,
            warnings: None,
            stdout: Vec::new(),
            reason: None,
            trap: None,
            ub: None,
            trace: Vec::new(),
            leaks: Vec::new(),
            host_leaks: Vec::new(),
            forest: Ok(()),
            warning_files: Vec::new(),
            files: None,
            warning_file_index: Vec::new(),
            refused_in_run: false,
            ended: Vec::new(),
        }
    }

    pub(crate) fn unsupported(phase: Phase, reason: impl Into<String>) -> Observation {
        Observation {
            reason: Some(reason.into()),
            ..Observation::clean(phase, Verdict::Unsupported)
        }
    }
}

/// One admission refusal: the program never gets to run (or to explore).
#[derive(Debug)]
pub enum Refusal {
    /// A static rejection — `fail` at this machine's resolve rung.
    Reject(Box<crate::diag::Diag>),
    /// Several static rejections in one file, reported together as the
    /// compiler reports them — the closed attribute set's E0817s and E0818
    /// (`attrs::check`, wolf-interp#174). The first is the verdict's.
    RejectAll(Vec<crate::diag::Diag>),
    /// Outside this implementation's scope (`[proto.record.unsupported]`).
    Unsupported(String),
}

/// The static admission ladder every door that evaluates a program must
/// clear (issue #22): the module laws the resolve rung owns (the directory-module rule,
/// E0302–E0305), then the pin statics (E0004; the E11xx capture law), then
/// the eager raise check. `run`, the record surface, and the explorer all
/// ask THIS question — an E1101 rejection refuses exploration exactly as it
/// refuses running, because a schedule space only exists for an admitted
/// program.
#[must_use]
pub fn admit(program: &sema::Program) -> Option<Refusal> {
    admit_with(program, crate::lint::analyze(program).statics)
}

/// [`admit`] over an already-computed lint analysis, so `observe_with` (which
/// also needs the warnings half) runs the walk once.
fn admit_with(program: &sema::Program, statics: Vec<crate::diag::Diag>) -> Option<Refusal> {
    // #189 (wolf-interp#174): an attribute nothing reads, or an ABI string
    // that is not `"c"`, is refused before name resolution judges anything
    // else — every one of them, as the compiler lists them.
    let attributes = crate::attrs::check(program);
    if !attributes.is_empty() {
        return Some(Refusal::RejectAll(attributes));
    }
    // #199 (wolf-interp#190): `extern "c" let`'s shape (E0821), then the
    // module initializers as the comptime engine reads them (E0705), then
    // module state that is not static data, refused by name — before the
    // module-`var` E1301 the tier walk reports (`statics::not_static_data`
    // says why the order matters).
    let externs = crate::statics::extern_let_check(program);
    if !externs.is_empty() {
        return Some(Refusal::RejectAll(externs));
    }
    let initializers = crate::statics::init_check(program);
    if !initializers.is_empty() {
        return Some(Refusal::RejectAll(initializers));
    }
    if let Some(reason) = crate::statics::not_static_data(program) {
        return Some(Refusal::Unsupported(reason));
    }
    if let Some(diag) = crate::variadic::check(program) {
        return Some(Refusal::Reject(Box::new(diag)));
    }
    // #356: a check that judges one family reports every finding of it, as
    // the compiler lists them (`sema::resolve_refusal`).
    if let Some(mut diags) = sema::resolve_refusal(program) {
        return Some(if diags.len() == 1 {
            Refusal::Reject(Box::new(diags.remove(0)))
        } else {
            Refusal::RejectAll(diags)
        });
    }
    // #199 (wolf-interp#188): the layout queries' static half (E0708,
    // E0403) and a lent packed field (E0819), every site listed.
    let queries = crate::layout::query_check(program);
    if !queries.is_empty() {
        return Some(Refusal::RejectAll(queries));
    }
    let lends = crate::layout::lend_check(program);
    if !lends.is_empty() {
        return Some(Refusal::RejectAll(lends));
    }
    // #255 (wolf-interp#251, `[type.int.shift]`): a module initialiser
    // folded by the rule the run uses (E0706 at the operator that faults).
    if let Some(diag) = crate::statics::fold_check(program) {
        return Some(Refusal::Reject(Box::new(diag)));
    }
    // ... and a shift whose two operands' declared types differ (E0401 at the
    // count, `[type.int.shift]` (5)).
    if let Some(diag) = crate::lint::shift_operand_check(program) {
        return Some(Refusal::Reject(Box::new(diag)));
    }
    if let Some(diag) = statics.into_iter().next() {
        return Some(Refusal::Reject(Box::new(diag)));
    }
    if let Some(reason) = sema::raise_check(program) {
        return Some(Refusal::Unsupported(reason));
    }
    // #168 (`[type.row.match]`): the shapes the clause refuses by name — an
    // or-pattern mixing the halves, an `@` at the top of an arm — are refused
    // before anything runs; the checker spends no code on them either.
    if let Some(reason) = crate::rowmatch::by_name_refusal(program) {
        return Some(Refusal::Unsupported(reason));
    }
    // #199 (`[abi.link.section]`): a placed section needs an image, which
    // this machine does not have — refused by name after every refusal
    // with a code, as the checked machine orders them.
    if let Some(reason) = crate::statics::section_placement(program) {
        return Some(Refusal::Unsupported(reason));
    }
    if let Some(reason) = crate::statics::link_symbol(program) {
        return Some(Refusal::Unsupported(reason));
    }
    // wolf-interp#57: what `main` may return is a declaration fact, so it is
    // decided here rather than from the value `finish` was handed — a
    // program refused for its `main` signature must not have run first.
    sema::main_return_check(program).map(Refusal::Unsupported)
}

/// The deepest rung this implementation can reach on a well-formed program it
/// can evaluate.
pub const DEEPEST_SUPPORTED: Phase = Phase::Run;

/// The deepest *static* rung this implementation completes. Everything between
/// here and [`DEEPEST_SUPPORTED`] belongs to the compiler.
pub const DEEPEST_STATIC: Phase = Phase::Resolve;

/// Observes one source buffer at the requested rung, with no module graph.
///
/// The frontend-only door: `lex`, `parse`, and — because a single buffer is a
/// one-file root module — `resolve` and `run` as well.
#[must_use]
pub fn observe(source: &[u8], requested: Option<Phase>) -> Observation {
    observe_with(
        None,
        source,
        requested,
        crate::eval::Trace::Off,
        &SchedRequest::Default,
        false,
        None,
        None,
        None,
    )
}

/// Observes the program rooted at `file`, loading its module graph (the directory-module rule:
/// directory = module).
#[must_use]
pub fn observe_file(
    file: &Path,
    source: &[u8],
    requested: Option<Phase>,
    trace: crate::eval::Trace,
    request: &SchedRequest,
    std_root: Option<&Path>,
) -> Observation {
    observe_with(
        Some(file),
        source,
        requested,
        trace,
        request,
        false,
        std_root,
        None,
        None,
    )
}

/// The front door: run the program (its module graph when `file` names
/// one on disk, a single-buffer root module for stdin) with the program's
/// stdout passed through live. The observation still carries the buffered
/// copy; the caller maps the verdict onto the documented exit codes.
#[must_use]
pub fn observe_live(
    file: Option<&Path>,
    source: &[u8],
    request: &SchedRequest,
    std_root: Option<&Path>,
) -> Observation {
    observe_live_traced(file, source, request, std_root, None)
}

/// [`observe_live`] with the place trace (#195, `lupin --trace-places`):
/// `places` receives one JSON line per statement, on its own sink and never
/// on the program's stdout. The observation is the one [`observe_live`]
/// makes; the trace decides nothing in it.
#[must_use]
pub fn observe_live_traced(
    file: Option<&Path>,
    source: &[u8],
    request: &SchedRequest,
    std_root: Option<&Path>,
    places: Option<crate::eval::PlaceTrace>,
) -> Observation {
    observe_with(
        file,
        source,
        None,
        crate::eval::Trace::Off,
        request,
        true,
        std_root,
        places,
        None,
    )
}

/// The script host mode's door (`lupin script-host`): [`observe_live`] under
/// `host`'s limits, with no copy of the output kept. The observation is the
/// run's; when the host ended it, the reason is the host's to say.
#[must_use]
pub fn observe_script(
    file: &Path,
    source: &[u8],
    std_root: Option<&Path>,
    host: std::sync::Arc<crate::eval::script::ScriptHost>,
) -> Observation {
    observe_with(
        Some(file),
        source,
        None,
        crate::eval::Trace::Off,
        &SchedRequest::Default,
        true,
        std_root,
        None,
        Some(host),
    )
}

/// As [`observe`], with a schedule request: the stdin record surface
/// (`lupin run - --json` observes a buffer, not a path).
#[must_use]
pub fn observe_buffer(
    source: &[u8],
    requested: Option<Phase>,
    request: &SchedRequest,
) -> Observation {
    observe_with(
        None,
        source,
        requested,
        crate::eval::Trace::Off,
        request,
        false,
        None,
        None,
        None,
    )
}

/// [`observe_file`] at the `run` rung with the place trace on (#195): the
/// in-process door `tests/place_trace.rs` holds against [`observe_file`]
/// over the corpus, so "the trace never changes behaviour" is a test.
#[must_use]
pub fn observe_file_traced(
    file: &Path,
    source: &[u8],
    places: crate::eval::PlaceTrace,
) -> Observation {
    observe_with(
        Some(file),
        source,
        None,
        crate::eval::Trace::Off,
        &SchedRequest::Default,
        false,
        None,
        Some(places),
        None,
    )
}

/// [`observe_with_spans`], then `[proto.record.diag]`'s file index
/// (wolf-lang#437) resolved against the package the entry roots.
#[allow(clippy::too_many_arguments)]
fn observe_with(
    file: Option<&Path>,
    source: &[u8],
    requested: Option<Phase>,
    trace: crate::eval::Trace,
    request: &SchedRequest,
    live: bool,
    std_root: Option<&Path>,
    places: Option<crate::eval::PlaceTrace>,
    script: Option<std::sync::Arc<crate::eval::script::ScriptHost>>,
) -> Observation {
    let mut observation = observe_with_spans(
        file, source, requested, trace, request, live, std_root, places, script,
    );
    if let Some(entry) = file {
        attribute_files(&mut observation, entry, std_root);
    }
    observation
}

/// `[proto.record.diag]`'s file index (wolf-lang#437, the shape wolf-lang#454 fixed on
/// the issue). A span is a byte range in ONE file and a package is a
/// directory of files, so when any diagnostic — the rejection or a
/// warning-severity observation — lies outside the entry, the record names
/// the files: package-relative, `/`-separated, no leading `./`, the entry at
/// index 0, then each other file once in order of first appearance in
/// `diagnostics`, and a std module as `std/` plus its path under the std
/// root. Otherwise nothing is added, so a single-file record — and a
/// multi-module record whose diagnostics all sit in the entry — is exactly
/// what it was.
fn attribute_files(observation: &mut Observation, entry: &Path, std_root: Option<&Path>) {
    fn strip_dot(path: &Path) -> PathBuf {
        path.components()
            .filter(|component| !matches!(component, std::path::Component::CurDir))
            .collect()
    }
    let package_root = strip_dot(entry.parent().unwrap_or_else(|| Path::new("")));
    let env_root = std::env::var_os("LUPIN_STD").map(PathBuf::from);
    let std_root = std_root
        .map(Path::to_path_buf)
        .or(env_root)
        .or_else(crate::sema::default_std_root)
        .map(|root| strip_dot(&root));
    let relative = |raw: &str| -> String {
        let path = strip_dot(Path::new(raw));
        if let Ok(inside) = path.strip_prefix(&package_root) {
            return crate::slash_path(inside);
        }
        if let Some(root) = &std_root
            && let Ok(inside) = path.strip_prefix(root)
        {
            return format!("std/{}", crate::slash_path(inside));
        }
        crate::slash_path(&path)
    };
    let entry_path = relative(&crate::slash_path(entry));

    // Each diagnostic's file, in the order the record will list them: the
    // rejection (or nothing), then the warnings.
    let rejection = observation
        .detail
        .as_ref()
        .and_then(|diag| diag.file.as_deref().map(String::as_str))
        .map_or_else(|| entry_path.clone(), &relative);
    let mut order: Vec<String> = observation
        .diagnostics
        .iter()
        .map(|_| rejection.clone())
        .collect();
    let warned = observation.warnings.as_ref().map_or(0, Vec::len);
    order.extend((0..warned).map(|at| {
        observation
            .warning_files
            .get(at)
            .map_or_else(|| entry_path.clone(), |raw| relative(raw))
    }));
    if order.iter().all(|path| *path == entry_path) {
        return;
    }
    let mut files = vec![entry_path];
    let mut index_of = |path: &String| -> u64 {
        let at = files
            .iter()
            .position(|known| known == path)
            .unwrap_or_else(|| {
                files.push(path.clone());
                files.len() - 1
            });
        u64::try_from(at).unwrap_or(u64::MAX)
    };
    let indices: Vec<u64> = order.iter().map(&mut index_of).collect();
    let (rejections, warnings) = indices.split_at(observation.diagnostics.len());
    for (diagnostic, index) in observation.diagnostics.iter_mut().zip(rejections) {
        diagnostic.file = Some(*index);
    }
    observation.warning_file_index = warnings.to_vec();
    observation.files = Some(files);
}

#[allow(clippy::too_many_arguments)]
fn observe_with_spans(
    file: Option<&Path>,
    source: &[u8],
    requested: Option<Phase>,
    trace: crate::eval::Trace,
    request: &SchedRequest,
    live: bool,
    std_root: Option<&Path>,
    places: Option<crate::eval::PlaceTrace>,
    script: Option<std::sync::Arc<crate::eval::script::ScriptHost>>,
) -> Observation {
    if requested == Some(Phase::None) {
        return Observation::clean(Phase::None, Verdict::Pass);
    }

    // -- lex ---------------------------------------------------------------
    let lexed = lex::lex_bytes(source);
    if requested == Some(Phase::Lex) {
        return match lexed.first_error() {
            Some(error) => Observation::failed(Phase::Lex, error.clone()),
            None => Observation::clean(Phase::Lex, Verdict::Pass),
        };
    }

    // -- parse -------------------------------------------------------------
    // `[proto.record.first]` (wolf-interp#175): the parser runs
    // over the lexer's recovered stream even when lexing failed, and the
    // earliest diagnostic of the two tiers is the record's — a lex error
    // only when nothing the parser finds starts before it. A deferred lex
    // diagnostic (E0007) is a parse-tier finding, as before.
    if let Err(first) = parse::first_of(&lexed) {
        let (first, tier) = *first;
        let phase = match tier {
            parse::Tier::Lex => Phase::Lex,
            parse::Tier::Parse => Phase::Parse,
        };
        return Observation::failed(phase, first);
    }
    if requested == Some(Phase::Parse) {
        return Observation::clean(Phase::Parse, Verdict::Pass);
    }

    // -- resolve (sema-lite) ----------------------------------------------
    let program = match file {
        Some(file) => sema::load_with(file, std_root),
        None => sema::load_source("<buffer>", std::str::from_utf8(source).unwrap_or_default()),
    };
    let program = match program {
        Ok(program) => program,
        Err(LoadError::Syntax { file: module, diag }) => {
            // A sibling file of the same module failed the frontend. The phase
            // that failed is that file's parse rung, and its code is the one
            // the protocol compares. The reason names the module file
            // *relative to the entry's directory* — records travel between
            // machines and get byte-compared (the export gate re-exports and
            // diffs), so an absolute path here would make identical
            // observations compare unequal.
            let display = file
                .and_then(Path::parent)
                .and_then(|dir| Path::new(&module).strip_prefix(dir).ok())
                .map_or_else(|| module.clone(), crate::slash_path);
            let mut observation =
                Observation::failed(Phase::Parse, (*diag).in_file(module.clone()));
            observation.reason = Some(format!("in module file `{display}`"));
            return observation;
        }
        Err(LoadError::Io(message)) => {
            return Observation::unsupported(
                Phase::Parse,
                format!("the module graph could not be read: {message}"),
            );
        }
    };
    // The lint pass (wolf-lang `955bb58`, issue #19) and the pin-13b811f statics run the
    // moment the program is loaded: every observation from here on carries
    // the warnings array — `[proto.record.warn]`'s "includes the array
    // whenever it runs warning analyses", and it now does.
    let analysis = crate::lint::analyze(&program);
    let warnings = Some(analysis.warnings);
    let warning_files = analysis.warning_files;
    let attach = |mut observation: Observation| {
        observation.warnings = warnings.clone();
        observation.warning_files = warning_files.clone();
        observation
    };
    // The shared admission ladder (issue #22): the module laws the resolve
    // rung owns (E0302–E0305; DIV-2026-002..005), then the pin
    // statics (E0004; the E11xx capture law — issue #19's realignment) at
    // this machine's resolve rung with the counterparty's codes and spans,
    // first in source order, then the eager raise check (issue #12(c)).
    // The explorer asks the same function, so the two doors cannot drift.
    match admit_with(&program, analysis.statics) {
        Some(Refusal::Reject(diag)) => {
            return attach(Observation::failed(Phase::Resolve, *diag));
        }
        Some(Refusal::RejectAll(diags)) => {
            return attach(Observation::failed_all(Phase::Resolve, diags));
        }
        Some(Refusal::Unsupported(reason)) => {
            return attach(Observation::unsupported(Phase::Resolve, reason));
        }
        None => {}
    }
    if requested == Some(Phase::Resolve) {
        return attach(Observation::clean(Phase::Resolve, Verdict::Pass));
    }

    // -- typecheck / mem / wir: not this implementation's -------------------
    if matches!(requested, Some(Phase::Typecheck | Phase::Mem | Phase::Wir)) {
        let asked = requested.expect("checked");
        return attach(Observation::unsupported(
            DEEPEST_STATIC,
            format!(
                "`--phase={asked}` asks this implementation to stop after a phase it does not \
                 perform: the type checker, the borrow/region checkers and the IR are the \
                 compiler's half of the split. Every property they prove statically is enforced \
                 dynamically at `run` instead"
            ),
        ));
    }

    // -- run ---------------------------------------------------------------
    let mut machine = Machine::with_request(&program, request).tracing(trace);
    if let Some(places) = places {
        machine = machine.trace_places(places);
    }
    if live {
        machine = machine.live_stdout();
        // The same front door also means the program is standing in the
        // user's own directory (#109): its files land there, not in a
        // private observation root.
        #[cfg(not(target_family = "wasm"))]
        {
            machine = machine.user_cwd();
        }
    }
    if let Some(host) = script {
        host.loaded(&program);
        machine = machine.script_host(host);
    }
    let run = machine.run();
    let mut observation = match run.outcome {
        Outcome::Exit(status) => Observation::clean(Phase::Run, Verdict::Exit(status)),
        Outcome::Trap(trap) => Observation {
            trap: Some((*trap).clone()),
            ..Observation::clean(Phase::Run, Verdict::Trap(trap.kind))
        },
        // `[proto.record.phase]`: the run *completed* — it reached a defined
        // stopping point, and "this execution has no defined behavior" is that
        // point. `run` is therefore the deepest completed phase, exactly as it
        // is for a trap; the verdict is what carries the difference.
        Outcome::Ub(finding) => Observation {
            ub: Some((*finding).clone()),
            ..Observation::clean(Phase::Run, Verdict::Ub(finding.anchor().to_owned()))
        },
        // The run did not complete, so `run` is not the deepest *completed*
        // phase — `resolve` is. Inflating it here is exactly the lie
        // `[proto.record.phase]` names.
        Outcome::Unsupported(reason) => Observation {
            refused_in_run: true,
            ..Observation::unsupported(DEEPEST_STATIC, reason)
        },
    };
    observation.ended = run.ended;
    observation.warnings = warnings;
    observation.warning_files = warning_files;
    observation.stdout = run.stdout;
    observation.trace = run.trace;
    observation.leaks = run.leaks;
    observation.host_leaks = run.host_leaks;
    observation.forest = run.forest;
    observation
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLEAN: &str =
        "fn main() -> !int {\n    let who = \"wolf\"\n    print(\"hi, {who}\")\n    0\n}\n";
    const BAD_PARSE: &str = "fn main() -> !int {\n    let a = 1\n        + 2\n    0\n}\n";
    const BAD_LEX: &str = "fn main() -> !int {\n    let s = \"unclosed\n    0\n}\n";
    const REGIONS: &str = "fn main() -> !int {\n    region r { let a = 1 }\n    0\n}\n";
    const CONCURRENCY: &str = "fn main() -> !int {\n    scope s { let a = 1 }\n    0\n}\n";

    #[test]
    fn a_clean_program_passes_at_the_rung_it_was_asked_for() {
        for rung in [Phase::Lex, Phase::Parse, Phase::Resolve] {
            let obs = observe(CLEAN.as_bytes(), Some(rung));
            assert_eq!(obs.verdict, Verdict::Pass, "{rung:?}");
            assert_eq!(obs.phase_reached, rung);
            assert!(obs.diagnostics.is_empty());
        }
    }

    #[test]
    fn a_clean_program_runs_at_the_run_rung_and_by_default() {
        for rung in [None, Some(Phase::Run)] {
            let obs = observe(CLEAN.as_bytes(), rung);
            assert_eq!(obs.verdict, Verdict::Exit(0), "{rung:?}");
            assert_eq!(obs.phase_reached, Phase::Run);
            assert_eq!(obs.stdout, b"hi, wolf\n");
        }
    }

    #[test]
    fn the_static_rungs_this_implementation_skips_are_declared_not_claimed() {
        // `--phase=typecheck` asks it to stop after a phase it never performs.
        for rung in [Phase::Typecheck, Phase::Mem, Phase::Wir] {
            let obs = observe(CLEAN.as_bytes(), Some(rung));
            assert_eq!(obs.verdict, Verdict::Unsupported, "{rung:?}");
            assert_eq!(obs.phase_reached, Phase::Resolve, "{rung:?}");
            assert!(obs.reason.is_some());
        }
    }

    #[test]
    fn the_concurrency_rung_moved_at_is06() {
        // `scope s { … }` was `unsupported` through `069d5e0f`; the sim scheduler
        // runs it now — spawn commit, join, and all (spec/03 §2).
        let obs = observe(CONCURRENCY.as_bytes(), None);
        assert_eq!(obs.verdict, Verdict::Exit(0));
        assert_eq!(obs.phase_reached, Phase::Run);
    }

    #[test]
    fn a_construct_outside_coverage_reports_the_last_completed_phase() {
        // The opaque C body is still outside: its meaning is c10's.
        let obs = observe(b"fn main() -> int {\n    unsafe c [] { }\n    0\n}\n", None);
        assert_eq!(obs.verdict, Verdict::Unsupported);
        assert_eq!(obs.phase_reached, Phase::Resolve);
        assert!(obs.reason.expect("a reason").contains("c10"));
    }

    #[test]
    fn a_region_block_runs_at_is03_and_leaks_nothing() {
        // The rung moved: `region r { … }` was `unsupported` at `2db56b73` and is a
        // run outcome now, with the sprint's leak assertion clean.
        let obs = observe(REGIONS.as_bytes(), None);
        assert_eq!(obs.verdict, Verdict::Exit(0));
        assert_eq!(obs.phase_reached, Phase::Run);
        assert!(obs.leaks.is_empty(), "{:?}", obs.leaks);
        assert_eq!(obs.forest, Ok(()));
    }

    #[test]
    fn a_parse_failure_reports_the_phase_that_failed() {
        let obs = observe(BAD_PARSE.as_bytes(), None);
        assert_eq!(obs.phase_reached, Phase::Parse);
        assert_eq!(obs.verdict, Verdict::Fail("E0001".to_owned()));
        assert_eq!(obs.diagnostics.len(), 1);
        assert_eq!(obs.diagnostics[0].severity, "error");
    }

    #[test]
    fn a_parse_failure_still_passes_the_lex_rung() {
        let obs = observe(BAD_PARSE.as_bytes(), Some(Phase::Lex));
        assert_eq!(obs.verdict, Verdict::Pass);
        assert_eq!(obs.phase_reached, Phase::Lex);
    }

    #[test]
    fn a_lex_failure_reports_the_lex_rung_at_every_depth() {
        for rung in [None, Some(Phase::Lex), Some(Phase::Parse), Some(Phase::Run)] {
            let obs = observe(BAD_LEX.as_bytes(), rung);
            assert_eq!(obs.phase_reached, Phase::Lex, "{rung:?}");
            assert!(matches!(obs.verdict, Verdict::Fail(_)), "{rung:?}");
        }
    }

    #[test]
    fn phase_none_completes_trivially() {
        let obs = observe(BAD_LEX.as_bytes(), Some(Phase::None));
        assert_eq!(obs.phase_reached, Phase::None);
        assert_eq!(obs.verdict, Verdict::Pass);
    }

    #[test]
    fn spans_on_the_wire_are_byte_offsets_into_the_source() {
        let obs = observe(BAD_PARSE.as_bytes(), None);
        let [start, end] = obs.diagnostics[0].span;
        assert!(start < end);
        assert_eq!(&BAD_PARSE.as_bytes()[start as usize..end as usize], b"+");
    }

    #[test]
    fn a_trap_reports_the_run_rung_and_the_kind() {
        let obs = observe(b"fn main() -> int {\n    var d = 0\n    10 / d\n}\n", None);
        assert_eq!(obs.phase_reached, Phase::Run);
        assert_eq!(obs.verdict, Verdict::Trap(crate::trap::TrapKind::DivZero));
        assert_eq!(obs.trap.expect("a trap").rule.anchor(), "mem.ub.defined");
    }
}
