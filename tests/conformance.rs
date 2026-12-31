//! Spec conformance at the `lex` and `parse` rungs.
//!
//! This is the sprint's acceptance test, and it is driven entirely by the
//! pinned corpus's own ledger rather than by a list maintained here:
//!
//! - `phase:` names the deepest rung that succeeds today
//!   (`[conf.directive.phase]`). A file whose ledger phase is `parse` or deeper
//!   **must parse clean**; a file whose ledger phase is `lex` lexes clean and
//!   then **must fail at parse**.
//! - `check: fail(CODE)` matches the failing code **exactly**
//!   (`[conf.directive.check]`), so the four `corpus/grammar/` counter-examples
//!   pin four of our codes to the byte.
//! - `member: true` files are compiled through their module's entry file and
//!   are never conform-run directly (`[conf.directive.member]`) — but they are
//!   still wolf, so they still have to parse.
//!
//! Nothing here hardcodes a file name. A pin bump that adds a corpus file adds
//! a case; a pin bump that moves a file's ledger phase moves the expectation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wolf_interp::corpus::{self, Outcome};
use wolf_interp::directive::Check;
use wolf_interp::frontend;
use wolf_interp::parse;
use wolf_interp::phase::Phase;
use wolf_interp::protocol::Verdict;

fn upstream() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(wolf_interp::upstream_root())
}

struct Case {
    /// Corpus-relative, `/`-separated.
    path: String,
    source: Vec<u8>,
    /// `None` for `member: true` files.
    ledger_phase: Option<Phase>,
    check: Option<Check>,
    /// The file's own `conforms:` tags. lupin 0.1.26 reads them: E0401 is pinned both
    /// by files this rung owns and by files it does not, and `type.byte` is
    /// the corpus's own statement of which is which (wolf-interp#58's rule —
    /// derive the set from the directive, never hand-write it).
    conforms: Vec<String>,
}

fn cases() -> Vec<Case> {
    let root = upstream().join("corpus");
    let report = corpus::walk(&root, None).expect("the pinned corpus is walkable");
    report
        .files
        .into_iter()
        .map(|file| {
            let source = std::fs::read(root.join(&file.path)).expect("readable");
            let (ledger_phase, check, conforms) = match &file.outcome {
                Outcome::Entry(d) => (d.phase, d.check.clone(), d.conforms.clone()),
                Outcome::Member(_) => (None, None, Vec::new()),
                Outcome::Failed(reason) => panic!("{}: {reason}", file.path),
            };
            Case {
                path: file.path,
                source,
                ledger_phase,
                check,
                conforms,
            }
        })
        .collect()
}

/// The code a `check: fail(CODE)` directive pins, if it pins one.
fn pinned_code(check: Option<&Check>) -> Option<&str> {
    match check {
        Some(Check::Fail(code)) => Some(code.as_str()),
        _ => None,
    }
}

/// Does this file pin the E0401 the **resolve** rung owns?
///
/// E0401 is the one code the two rungs share. Since lupin 0.1.26 (wolf-interp#62)
/// resolve owns `[type.byte]`'s domain — an `int` in a byte slot, refused at
/// the counterparty's own span — while the numeric-literal files pinning
/// the same code stay the conservatism class, because their rule is the
/// checker's. The corpus says which is which: a byte-domain witness tags
/// `type.byte`.
/// The code a file pins that this machine decides at resolve FROM A
/// DECLARATION — the lupin 0.1.26 rule (derive the set from the directive, never
/// hand-write it), widened at 662b14c (#93): E0401 by `[type.byte]`'s files
/// and by `[type.fn.ret]`'s two tail witnesses (`sema::tail_check` reads the
/// signature alone), and E0409 by `[type.row.operand]`'s two row-operand
/// witnesses (`sema::row_operand_check` reads the annotation that made the
/// name a `!T`). E0409 is NOT a resolve-rung code in general: the
/// `strings/concat_*` mixes pin it too and this machine decides those
/// dynamically, so the conforms tag is what tells the two apart.
///
/// Widened at c9237c1 (#101): the key protocol's E0417/E0418 by
/// `[mem.map.absent]`/`[type.map.key]` (the binding a `Map[K, V]()`
/// initializer, an annotation or a parameter made a map; the key type where
/// it is spelled), and the operator bridge's four — E0501 by
/// `[generics.golden.def-site]` (the bound read off the generic parameter),
/// E0301/E0502/E0514 by `[type.trait.op]` (the trait in scope by name, the
/// impl for the struct, the method's shape). E0301 is NOT a resolve-rung code
/// in general either: the `resolve/*` module-law files pin it for other
/// reasons, and the conforms tag tells them apart.
///
/// Widened again at 2e4ca769 (#133) past its own name: E1001 by
/// `[mem.region.edge.elem]` is a MOVE analysis, not a declaration read, and
/// it earns a row here because it lands on the same rung for the same reason
/// — the fact is settled where the store edge is, and the table's discipline
/// (key on the clause, never on the code) is what keeps it from claiming the
/// four `fail(E1001)` files this machine traps on instead.
/// The files this machine refuses at `resolve` where the `conforms:` tag
/// CANNOT tell them from a sibling it does not refuse. The table below keys
/// on the clause on purpose, and this is the case that defeats the
/// discipline rather than an exception to it: `typecheck/generic_bind_once.lu`
/// and `typecheck/generic_bind_scalar.lu` arrive together at the `2e4ca769`
/// pin (wolf-lang#399, wolf-lang#319), carry the SAME two tags
/// (`type.generic.bind`, `gram.item.fn`) and the same pinned `fail(E0401)`,
/// and this machine answers E0401 at `resolve` for the first while RUNNING
/// the second to `exit(0)`. The difference is #93's declaration read-back,
/// which covers a struct-typed argument and not a scalar one — the half of
/// `[type.generic.bind]` this machine still owes, and a conservatism row
/// until it lands. Nothing in the directive or the tags separates them, so
/// the path does, and the row leaves the day the mirror lands.
const RESOLVE_REFUSALS_BY_PATH: &[(&str, &str)] = &[("typecheck/generic_bind_once.lu", "E0401")];

/// Module MEMBERS — files with no `check:` of their own — whose own text is
/// the refusal their entry pins, so this machine refuses them read alone.
/// `resolve/sibling_diag/geometry/shapes.lu` arrives at the `ec56a08f` pin
/// (r24, wolf-lang v0.2.18; wolf-lang#454, wolf-lang#437): the duplicate `area` is
/// in the member, the entry `main.lu` pins `fail(E0302)` with the span in
/// the member (`[proto.record.diag]`'s `files`/`file`), and the member read
/// alone answers `fail(E0302)` at `resolve` with the same span `[245,249]`.
/// Measured red first: `left: Fail("E0302"), right: Pass` (the Linux build
/// host).
const MEMBER_REFUSALS_BY_PATH: &[(&str, &str)] =
    &[("resolve/sibling_diag/geometry/shapes.lu", "E0302")];

/// Module ENTRIES that name a type a sibling member declares, so that read
/// ALONE — as these tests read every file, through `frontend::observe` of
/// the file's own bytes — the name names nothing. #276 (wolf-interp#275): a
/// struct literal's head resolves where it is written, so
/// `typecheck/method_scope/main.lu`'s `P { x: 1 }` (`P` is `p.lu`'s) is
/// E0301 at `P` (`[329,330]`) read alone. In its module — the corpus walk,
/// which loads the directory — `P` resolves and the entry answers what it
/// answered before. Measured red first: `left: Fail("E0301"), right: Pass`
/// (`tier pr` run 39619755163, ubuntu shard 2 and the windows smoke); every
/// other corpus file answers alone as it did at 0.1.55 (#276, the Linux build host
/// `scripts/isolated.py`: 1,002 files, one moved).
const ENTRIES_READ_ALONE: &[(&str, &str)] = &[("typecheck/method_scope/main.lu", "E0301")];

/// wolf-interp#402 and #404 (`[mem.tier0.mode.read]`'s static rule): the
/// corpus files that return a `read` parameter's value or store it into a
/// `mut` parameter, each `fail(E1002)`, which this machine now refuses at
/// `resolve`. Keyed on the path and not on the
/// clause: `memory/read_param_escape_static.lu` carries the same tags and
/// the same pinned code, and stores into module state, which this check
/// does not judge (the file is declined by name, out of scope); and
/// `memory/byte_view_escape.lu`, the same rule, is tagged for the string
/// view (`mem.str.view.lend`) and not for the read mode.
const READ_PARAM_ESCAPES: &[&str] = &[
    "memory/byte_view_escape.lu",
    "memory/nested_fn_read_param_return.lu",
    "memory/read_param_escape_field.lu",
    "memory/read_param_escape_generic.lu",
    "memory/read_param_escape_local.lu",
    "memory/read_param_escape_mut.lu",
    "memory/read_param_return.lu",
];

fn declaration_read_code(case: &Case) -> Option<&str> {
    if let Some((_, code)) = MEMBER_REFUSALS_BY_PATH
        .iter()
        .chain(ENTRIES_READ_ALONE)
        .find(|(path, _)| case.path.ends_with(path))
    {
        return Some(code);
    }
    let code = pinned_code(case.check.as_ref())?;
    if let Some((_, code)) = RESOLVE_REFUSALS_BY_PATH
        .iter()
        .find(|(path, _)| case.path.ends_with(path))
    {
        return Some(code);
    }
    let owned = match code {
        // wolf-lang#357 (`[type.list.lit]`, `[type.range.name]`, `[type.err.alias]`,
        // wolf-interp#106): the list literal's first misfit element and the
        // bare empty literal, `range[T]` outside the closed family, and an
        // error-set alias cycle are all decided from declarations at resolve.
        "E0401" => [
            "type.byte",
            "type.fn.ret",
            "type.list.lit",
            "type.range.name",
            "gram.pat.or",
        ]
        .as_slice(),
        "E0419" => ["type.list.lit"].as_slice(),
        // #172 (wolf-interp#125): `[mem.str.ws]`'s "the family takes no
        // argument" is decided where the receiver is visibly a `str`.
        "E0402" => ["mem.str.ws"].as_slice(),
        // wolf-lang#748's folded module shift is already checked by statics::fold_check.
        // Do not claim the separate comptime-function E0706 row.
        "E0706" => ["type.int.shift"].as_slice(),
        "E0610" => ["type.err.alias", "type.err.alias.cycle"].as_slice(),
        "E1002"
            if READ_PARAM_ESCAPES
                .iter()
                .any(|path| case.path.ends_with(path)) =>
        {
            return Some(code);
        }
        // #356 (`[gram.type.row.dup]`, wolf-lang#1065): a tag a row spells
        // twice is decided from the row's own spelling at resolve. The pin's
        // one E0601 row, `rows/negative/dup_tags.lu`, tags `err.rows`
        // (wolf-lang's later copy adds `gram.type.row.dup`). Measured red
        // first: `left: Fail("E0601"), right: Pass`.
        "E0601" => ["err.rows", "gram.type.row.dup", "type.err.alias.cycle"].as_slice(),
        // `[type.row.match]` joins at the dfcc2f13 pin (r27, wolf-lang
        // v0.2.21; #168 mirrored the fallible-match ruling): a `match` over a fallible value
        // is judged from the scrutinee's row at resolve, so its E0801 (an
        // uncovered half) and E0816 (a tag that is also a variant) are
        // resolve-rung refusals. Keyed on the CLAUSE and not on E0801 at
        // large: `typecheck/match_missing.lu`,
        // `match_arm_product_nonexhaustive.lu` and `match_str_nonexhaustive.lu`
        // pin E0801 for enum, product and `str` exhaustiveness, which is the
        // typecheck rung this machine does not perform (`unsupported`).
        // Measured red first: `left: Fail("E0801"), right: Pass` on
        // `rows/negative/match_row_missing_tag.lu` (the Linux build
        // host).
        "E0801" | "E0816" => ["type.row.match"].as_slice(),
        // `[type.row.defer]` joins at the same pin (#168 mirrored ruling
        // #19): a `?` under a `defer` or `errdefer` is refused at resolve,
        // E0611 at the `?` (`rows/negative/try_in_{defer,errdefer,
        // defer_block}.lu`).
        "E0611" => ["type.row.defer"].as_slice(),
        // wolf-interp#400 (`[type.err.alias.transparent]`'s width rule, with
        // `[conc.select]`'s code): `?` into a declared row that lacks a tag
        // its operand can raise is decided from the two signatures at
        // resolve, E0602 at the `?` (`rows/negative/missing_tag.lu`, tagged
        // `err.propagate`; `rows/negative/open_into_closed.lu`, tagged
        // `err.rows.open`).
        "E0602" => ["err.propagate", "err.rows.open"].as_slice(),
        "E0609" => ["gram.type.row.flatten"].as_slice(),
        "E0606" => ["err.rows"].as_slice(),
        "E0605" => ["err.rows.inferred"].as_slice(),
        // #189 (wolf-interp#179's errdefer half): `errdefer` in a function
        // whose declared result carries no row is decided from the
        // signature at resolve, E0607 at the keyword
        // (`rows/negative/errdefer_infallible.lu`). Measured red first:
        // `left: Fail("E0607"), right: Pass` (the Linux build
        // host).
        "E0607" => ["err.errdefer"].as_slice(),
        "E0409" => ["type.row.operand", "type.int.not"].as_slice(),
        "E0417" => ["mem.map.absent"].as_slice(),
        // The seven `map_trait_default_*` rows of 44dc409d reach the key through a
        // trait's default body, which is the checker's to follow. They run here.
        "E0418" if case.path.contains("map_trait_default_") => return None,
        "E0418" => ["type.map.key"].as_slice(),
        // Joined at 44dc409d, whose corpus has rows for what this machine
        // already refused at resolve: names declared or bound twice (#356), a
        // type that contains itself by value, an element `copy_within` cannot
        // copy, a tag that can never be raised, and a `select` arm that spells
        // a variant (#339, #343). E0806 is keyed on the arm's clause, because
        // `typecheck/refutable_let.lu` pins it for a pattern, the checker's.
        "E0302" => ["gram.item.type.names"].as_slice(),
        "E0404" => ["type.rec"].as_slice(),
        "E0604" => ["gram.expr.tagident"].as_slice(),
        "E0827" => ["gram.pat.names"].as_slice(),
        "E0828" => ["gram.pat.or"].as_slice(),
        "E1017" => ["mem.list.copy-within"].as_slice(),
        "E0806" => ["gram.pat.binder"].as_slice(),
        "E0501" => ["generics.golden.def-site"].as_slice(),
        "E0502" | "E0514" => ["type.trait.op"].as_slice(),
        // `[gram.expr.variant]` joins at #124 (wolf-lang#348,
        // wolf-interp#118): a bare variant value is decided from the enum
        // declarations in scope, so it is a resolve-rung refusal exactly like
        // the rest of this table.
        //
        // Keyed on the CLAUSE and not on E0301 at large, because the same
        // code still answers `unsupported` where the fact behind it is a
        // typecheck one — `rows/negative/tag_undeclared_arg.lu` and
        // `typecheck/method_home_no_std.lu` both pin `fail(E0301)` and both
        // are `unsupported` here. Widening this row to the code would assert
        // a refusal on those two and be wrong about both.
        "E0301" => [
            "type.trait.op",
            "gram.expr.variant",
            "gram.amb.brackets",
            "gram.expr.if.head",
        ]
        .as_slice(),
        // `[mem.region.edge.elem]` joins at #133 (2e4ca769, wolf-lang
        // v0.2.15, wolf-lang#385 ruled option 3). `memory/push_take_moves.lu`
        // is the first corpus file to pin use-after-`take`, and this machine
        // refuses it at `resolve` — a MATCH, not the conservatism row #133
        // predicted, because the move analysis does not live on the
        // `typecheck` rung its `check:` names.
        //
        // Keyed on the store-edge clause and NOT on `mem.tier0.move.2`, which
        // all five of the corpus's `fail(E1001)` files carry, and not on
        // E1001 at large: the OTHER four — `destructure_partial_move.lu`,
        // `match_arm_whole_move.lu`, `move_use_after.lu` and
        // `struct_destructure_partial_move.lu` — are DYNAMIC COUNTERPARTS
        // here, run to a `trap(use-after-move)`. Widening this row to the
        // code or to the shared tag asserts a static refusal on four files
        // that trap instead and is wrong about all four. Measured, not
        // assumed: the blanket-code spelling was written first and CI and the
        // local suite both went red on `destructure_partial_move.lu`
        // (`left: Pass, right: Fail("E1001")`).
        //
        // The ec56a08f pin (r24, wolf-lang v0.2.18) brings wolf-lang#456's two index
        // stores that MOVE (`outs[0] = take xs`, `m["a"] = take xs`,
        // `memory/index_store_take_{list,map}.lu`): they cite the same store-
        // edge clause and pin the same E1001, but this machine's resolve rung
        // refuses only the `push(take …)` spelling; the index store runs and
        // traps `use-after-move` at the later push — a dynamic counterpart
        // (#139's mirror of wolf-lang#438). Both carry `gram.expr.assign`, the
        // index-store clause `push_take_moves.lu` does not, and that is the
        // key: measured red first (`left: Pass, right: Fail("E1001")` on
        // `index_store_take_list.lu`, the Linux build host).
        "E1001"
            if case
                .conforms
                .iter()
                .any(|tag| tag.as_str() == "gram.expr.assign") =>
        {
            return None;
        }
        "E1001" => ["mem.region.edge.elem"].as_slice(),
        _ => return None,
    };
    case.conforms
        .iter()
        .any(|tag| owned.contains(&tag.as_str()))
        .then_some(code)
}

/// A corpus file whose disagreement with this implementation is already
/// filed and triaged in `docs/divergence-log.md`.
///
/// A filed divergence stays visible in every differential report
/// (`x-filed`); what it stops doing is failing *these* tests, which assert
/// the corpus and this implementation agree — for a filed finding they
/// documentedly do not, and re-asserting the disagreement every run adds no
/// information. The entry leaves `differ::FILED_DIVERGENCES` only when the
/// resolving commit lands, and then these tests resume asserting.
fn is_filed_divergence(path: &str) -> bool {
    wolf_interp::differ::filed(path).is_some()
}

/// Rows whose pinned `check:` a later ruling changed upstream, which this
/// machine already follows. Each names the clause and the wolf-lang commit
/// that re-spells the row; the entry leaves when the re-pin carries that
/// commit, and [`a_row_ruled_ahead_of_the_pin_answers_as_ruled`] asserts what
/// the row does meanwhile, so the list hides nothing.
const RULED_AHEAD_OF_PIN: &[(&str, Verdict, &str)] = &[];

/// Pinned rows whose resolve-rung code belongs to a surface this machine
/// does not mirror yet, each naming its open issue. The surface does not
/// resolve here, so the row takes the default path — the resolve rung
/// completes and every deeper rung is declined by name — instead of
/// answering the pinned code. A row leaves when its mirror lands and the
/// code is answered; the run walk counts the same rows out of scope.
///
/// Empty since #201: wolf-lang#564's `memory/volatile_outside_unsafe.lu` and wolf-lang#593's
/// `conc/atomic_outside_unsafe.lu` (r30 listed them for wolf-interp#185 and
/// #194) answer their pinned E1301 now.
const AWAITING_MIRROR: &[(&str, &str)] = &[];

// A buffer has no sibling files. This new row's qualified module-var
// ring fact is visible only with the loaded `counter/` module. The CLI
// corpus and variadic_is81's module-context test still require E1301.
fn needs_module_for_tier_fact(path: &str) -> bool {
    path == "memory/static_qualified_var_outside_unsafe/main.lu"
}

fn is_awaiting_mirror(path: &str) -> bool {
    AWAITING_MIRROR.iter().any(|(row, _)| path.ends_with(row))
}

/// Pinned rows this machine declines by name at resolve (#199,
/// wolf-interp#190), whatever the row pins: module state of a type that is
/// not static data (`[mem.static.3]`), and a declared link-time symbol
/// (`[abi.link.extern]`: the machines model no link). The last two arrived
/// with the 294d626d re-pin (r30).
const DECLINED_AT_RESOLVE: &[&str] = &[
    "memory/read_param_escape_static.lu",
    "memory/static_list_let.lu",
    "membrane/extern_let_image.lu",
];

fn is_ruled_ahead_of_pin(path: &str) -> bool {
    RULED_AHEAD_OF_PIN
        .iter()
        .any(|(row, _, _)| path.ends_with(row))
}

#[test]
fn a_row_ruled_ahead_of_the_pin_answers_as_ruled() {
    for (row, want, why) in RULED_AHEAD_OF_PIN {
        let case = cases()
            .into_iter()
            .find(|case| case.path.ends_with(row))
            .unwrap_or_else(|| panic!("{row} is in the pinned corpus ({why})"));
        let observation = frontend::observe(&case.source, Some(Phase::Resolve));
        assert_eq!(&observation.verdict, want, "{row}: {why}");
    }
}

// (#199's `RULED_AHEAD_OF_PIN` stood here: `grammar/attr_repr_unimplemented.lu`,
// whose `#[repr(c, packed)]` this machine implements since #199
// (wolf-interp#188) while the vendored v0.2.22 row pinned E0817, and
// `grammar/attr_section.lu`, whose `#[section]` on a fn is refused by name
// since #199 (#190). The 294d626d pin (r30, wolf-lang v0.2.24) carries
// both re-spellings (`#[repr(c, transparent)]`; `#[section]` on a `const`
// and `#[link_section]`, E0817), and both waivers retired by name when
// `a_row_ruled_ahead_of_the_pin_answers_as_ruled` went red.)

// (#189's `RULED_AHEAD_OF_PIN` stood here: `memory/unsafe_sig.lu`, which
// this machine ran (wolf-lang#549's `[mem.unsafe.sig]` admits `*T` in a private fn's
// signature) while the vendored 0.2.21 row pinned E1302 on a private `peek`,
// and `comptime.lu`, whose `#[noalloc]` the closed attribute set refuses
// E0817. The 8e36bc1a pin (r28) carries wolf-lang be13b445's `pub fn peek`
// and e951afbb's attribute-free row: the one fails E1302 at resolve as
// pinned, the other resolves. Both retired by name when
// `a_row_ruled_ahead_of_the_pin_answers_as_ruled` went red.)

/// Whether a `phase: lex` row's lexical fault comes AFTER the parse refusal
/// it pins. The first-diagnostic ruling (`[proto.record.first]`, wolf-lang#546; wolf-interp#175,
/// #189): the record's diagnostic is the earliest across lex and parse, so
/// `rows/negative/first_parse_before_lex.lu` and
/// `first_boundary_before_lex.lu` (the 8e36bc1a pin, r28) carry an
/// unterminated string past the parse error they pin. The ledger phase and
/// the `check:` code are the corpus's statement of it; nothing is listed by
/// name (wolf-interp#58).
fn parse_refusal_precedes_lex_fault(case: &Case, lexed: &frontend::Observation) -> bool {
    let (Some(Phase::Lex), Some(code), Some(lex_fault)) = (
        case.ledger_phase,
        pinned_code(case.check.as_ref()),
        lexed.detail.as_ref(),
    ) else {
        return false;
    };
    let parsed = frontend::observe(&case.source, Some(Phase::Parse));
    parsed.verdict == Verdict::Fail(code.to_owned())
        && parsed
            .detail
            .is_some_and(|first| first.span.start < lex_fault.span.start)
}

/// A `member` file the frontend rungs do not judge on its own: its module's
/// entry pins a frontend failure the member is the subject of, or a
/// disagreement filed against that entry ([`is_member_of_a_filed_dir`]),
/// whose waiver dies with the filing, exactly as [`is_filed_divergence`]'s
/// does.
fn is_member_of_filed_module(case: &Case) -> bool {
    is_member_of_a_failing_module(case) || is_member_of_a_filed_dir(case)
}

/// A `member` file whose module the corpus itself pins as failing the
/// frontend: an entry beside it pins `check: fail(…)` at `phase: lex` or
/// `parse`. The module-membership broken-sibling witness is the shape — `mangled.lu` is
/// deliberately unparseable and `entry.lu` pins the module's E0202 — and
/// since DIV-2026-019 closed (#312, wolf-interp#304) the corpus's own
/// directive, not a filing, says the member is that pin's subject.
fn is_member_of_a_failing_module(case: &Case) -> bool {
    static DIRS: std::sync::OnceLock<std::collections::BTreeSet<String>> =
        std::sync::OnceLock::new();
    let dirs = DIRS.get_or_init(|| {
        cases()
            .into_iter()
            .filter(|entry| {
                matches!(entry.check, Some(Check::Fail(_)))
                    && entry
                        .ledger_phase
                        .is_some_and(|phase| phase <= Phase::Parse)
            })
            .filter_map(|entry| entry.path.rsplit_once('/').map(|(dir, _)| dir.to_owned()))
            .collect()
    });
    case.ledger_phase.is_none()
        && case
            .path
            .rsplit_once('/')
            .is_some_and(|(dir, _)| dirs.contains(dir))
}

/// A `member` file in a directory whose entry's disagreement is filed — the
/// member is the filed pin's *subject*, not a case of its own (none at the
/// b16353e8 pin; DIV-2026-019 carried the module-membership broken sibling until #312).
fn is_member_of_a_filed_dir(case: &Case) -> bool {
    case.ledger_phase.is_none()
        && case.path.rsplit_once('/').is_some_and(|(dir, _)| {
            wolf_interp::differ::FILED_DIVERGENCES
                .iter()
                .any(|(file, _, _)| file.starts_with(&format!("{dir}/")))
        })
}

#[test]
fn every_corpus_file_lexes_clean() {
    // Every ledger phase in the corpus is `lex` or deeper *except* the files
    // whose ledger is `phase: none` — a corpus file that is refused BY the
    // lexer, and whose own directive says so. Everything else is not allowed
    // a lexical fault, the counter-examples included: they are syntax
    // errors, not lexical ones.
    //
    // The exemption arrived at e6cf24e (lupin 0.1.21) with r04's
    // `grammar/char_uni_seven_digits.lu` — the corpus's first `phase: none`
    // entry, pinning `fail(E0101)` for a `\u{…}` escape whose digit count
    // leaves the production's one-to-six.
    let mut failures = Vec::new();
    for case in cases() {
        if case.ledger_phase == Some(Phase::None) {
            let observation = frontend::observe(&case.source, Some(Phase::Lex));
            assert!(
                matches!(observation.verdict, Verdict::Fail(_)),
                "{}: ledger says `phase: none`, so the lexer must reject it; got {}",
                case.path,
                observation.verdict
            );
            let expected = pinned_code(case.check.as_ref())
                .unwrap_or_else(|| panic!("{}: a none-ledger file must pin a code", case.path));
            let Verdict::Fail(code) = &observation.verdict else {
                unreachable!("checked above")
            };
            assert_eq!(code, expected, "{}", case.path);
            continue;
        }
        let observation = frontend::observe(&case.source, Some(Phase::Lex));
        if observation.verdict != Verdict::Pass
            && !parse_refusal_precedes_lex_fault(&case, &observation)
        {
            failures.push(format!(
                "  {}: {} ({:?})",
                case.path, observation.verdict, observation.detail
            ));
        }
        assert_eq!(observation.phase_reached, Phase::Lex, "{}", case.path);
    }
    assert!(failures.is_empty(), "lex rung:\n{}", failures.join("\n"));
}

#[test]
fn files_that_reach_parse_or_deeper_parse_clean() {
    let mut failures = Vec::new();
    let mut checked = 0usize;
    for case in cases() {
        // Members carry no ledger phase but are compiled through their entry,
        // so they must parse too.
        let must_parse = match case.ledger_phase {
            None => true,
            Some(phase) => phase >= Phase::Parse,
        };
        if !must_parse || is_filed_divergence(&case.path) || is_member_of_filed_module(&case) {
            continue;
        }
        checked += 1;
        let observation = frontend::observe(&case.source, Some(Phase::Parse));
        if observation.verdict != Verdict::Pass {
            failures.push(format!(
                "  {}: {} — {}",
                case.path,
                observation.verdict,
                observation
                    .detail
                    .map_or_else(|| "no detail".to_owned(), |d| d.to_string())
            ));
        }
    }
    assert!(failures.is_empty(), "parse rung:\n{}", failures.join("\n"));
    assert!(checked > 50, "expected most of the corpus to reach parse");
}

#[test]
fn files_whose_ledger_stops_at_lex_fail_at_parse_with_their_pinned_code() {
    let mut seen = BTreeMap::new();
    for case in cases() {
        if case.ledger_phase != Some(Phase::Lex) {
            continue;
        }
        let observation = frontend::observe(&case.source, Some(Phase::Parse));
        assert_eq!(
            observation.phase_reached,
            Phase::Parse,
            "{}: a parse failure reports the phase that failed",
            case.path
        );
        let Verdict::Fail(code) = &observation.verdict else {
            panic!(
                "{}: ledger says `phase: lex`, so parse must reject it; got {}",
                case.path, observation.verdict
            );
        };
        // `[conf.directive.check]`: a `fail(CODE)` expectation matches exactly.
        let expected = pinned_code(case.check.as_ref())
            .unwrap_or_else(|| panic!("{}: a lex-ledger file must pin a code", case.path));
        assert_eq!(code, expected, "{}", case.path);
        seen.insert(case.path.clone(), code.clone());
    }

    // The `[gram.amb]` counter-examples are the reason this rung exists; if a
    // pin bump drops one, the loss should be loud. E0210 joined at 8b04edf:
    // the §3.3 receiver ruling's detached-moded-receiver error, and the first
    // *spec-pinned* E02xx code (the rest of that family is implementation
    // choice per `[mem.codes]`). E0201 joined with wolf-lang `ba5dcf8`, which
    // gave the corpus `grammar/range_bare.lu` — a range with no endpoint —
    // and so took that code out of this implementation's UNPINNED_CODES.
    // E0211 joined at addcd7f (lupin 0.1.17): `grammar/index_origin_misplaced.lu`
    // pins the index-origin position rule — a `#![…]` below the first declaration
    // is refused by position (`[gram.attr.index]`); it sorts first because
    // the map is path-ordered.
    // The let_group pair joined at c88ab64 (lupin 0.1.19): the two comma-group refusals-by-
    // name — the bare-tuple spelling (`let a, b = 1, 2`) and the
    // one-initializer-for-several-names spelling (`var i, c = 0`) — both
    // E0201 at the token where the group's grammar breaks, exactly the
    // parse this machine has answered since lupin 0.1.17's comma-group rider.
    // The comma trio joined at e6cf24e (lupin 0.1.21): the pattern-family tightening
    // (wolf-lang#190) makes the separator required throughout the pattern
    // family — `Point { x .. }`, `Point { x y }` and `(a b)` are E0201 at
    // the token where the list breaks. All three answered at first sight:
    // this parser's letter was the measured one, and the compiler's
    // comma-less acceptance was the accident the clause closed.
    // The comma PAIR joined at 2bfbe5e (lupin 0.1.22): the comma tightening carries the pattern-family method into
    // the struct-LITERAL and closure-parameter loops
    // (`grammar/struct_literal_no_separator.lu`,
    // `grammar/closure_params_no_separator.lu`), and this parser answered
    // both at first sight and at the same span — `Point { x: 1 y: 2 }`
    // reports at `y` (18:26) and `fn(a b)` at `b` (14:18), the token the
    // missing comma should precede, which is byte-for-byte where wolf-lang#204
    // measured wolfc pointing.
    // `grammar/match_range_open.lu` joined at e0ce018 (#87): wolf-lang#294 and wolf-lang#295's
    // `[gram.pat.range]` refuses the open spellings in pattern position —
    // `10..` and `..hi` are the slice forms of `[gram.expr.primary]`, not
    // patterns — and E0201 is the code both machines answer. This one is
    // worth reading twice: the parser answered E0201 here BEFORE the range
    // production existed, because a parser with no range arm hits `..` where
    // it wanted `=>`. The code was right by accident and the message said
    // nothing about ranges, which is the papercut the clause names. A code
    // ledger cannot see that difference; `parse::tests` reads the string.
    // wolf-lang#317's three bare-`if` refusals joined at c9237c1 (#101): `let` in a
    // bare branch, a condition followed by neither `{` nor `then`, and a
    // bare `then` branch before a braced `else` — E0201 at the compiler's
    // own bytes, mirrored at 0.1.33 from the trunk clause and measured
    // in-repo (`tests/s151/`, retired here) before the pin carried them.
    // They sort between `closure_params_no_separator` and
    // `index_origin_misplaced`.
    // `rows/negative/error_alias_open.lu` joined at 30731a6 (#113): wolf-lang#357's
    // `[gram.item.error]` refuses the open marker inside an alias — E0201
    // at the `..`, bytes 368..370 on both machines. It is the first
    // grammar-tier pin outside `grammar/` and sorts last.
    // `grammar/type_position_keyword.lu` joined at 2e4ca769 (#133, wolf-lang
    // v0.2.15): wolf-lang#399 landed the corpus file wolf-lang#320 asked for, so E0206
    // — "a keyword where a type must begin" — is PINNED at last and stops
    // being an implementation choice. This side already answers the
    // counterparty's number: #93 moved `assume noalias` off E0206 to E0212
    // precisely so that following wolfc here would cost nothing, and the file
    // is a match at first sight. It sorts between
    // `grammar/tuple_pattern_no_separator.lu` and `grammar/when_reserved.lu`.
    // wolf-lang#546's four `rows/negative/first_*` rows joined at 8e36bc1a (r28,
    // wolf-lang v0.2.22, `[proto.record.first]`): E0202 at an
    // unclosed `(` one byte before a string's E0102
    // (`first_boundary_before_lex.lu`) and E0207 "expected a pattern" three
    // times (`first_keyword_pattern.lu`, `first_parse_before_lex.lu`,
    // `first_parse_before_resolve.lu`). #189 (#175) answered all four
    // before the pin carried them; they sort last, after `error_alias_open`.
    // #296 and #303 / a5378e3f adds if_brace_next_line (E0201) and the C
    // ellipsis position row (E0822); preserve every prior code cell.
    // 44dc409d adds four: `match_pattern_signed_literal` (E0207, a literal
    // pattern has no sign) and the `then` and binder rows `refuse_bare_then`,
    // `refuse_missing_semicolon` and `refuse_two_binders` (E0201 each).
    assert_eq!(
        seen.values().cloned().collect::<Vec<_>>(),
        vec![
            "E0201", "E0201", "E0201", "E0201", "E0201", "E0211", "E0201", "E0201", "E0207",
            "E0201", "E0001", "E0201", "E0210", "E0201", "E0201", "E0201", "E0002", "E0201",
            "E0201", "E0201", "E0006", "E0201", "E0206", "E0008", "E0822", "E0201", "E0202",
            "E0207", "E0207", "E0207"
        ],
        "the pinned grammar-tier codes changed: {seen:?}"
    );
}

#[test]
fn the_spans_of_pinned_failures_point_at_the_offending_source() {
    // Codes travel with spans (`[proto.record.diag]`, `[proto.cmp.phase]`), so
    // a code that is right at the wrong offset is still a divergence. Each
    // assertion below names the source text the span must cover.
    let expectations: &[(&str, &str)] = &[
        ("grammar/newline_leading.lu", "+"),
        ("grammar/semicolon.lu", ";"),
        // The amended §9 reservation pins E0006's primary span to the opening
        // `{` — not the whole literal, which is what `4d9ed236` reported.
        ("grammar/structlit_cond.lu", "{"),
        ("grammar/when_reserved.lu", "when"),
    ];
    for (relative, text) in expectations {
        let source = std::fs::read(upstream().join("corpus").join(relative)).expect("readable");
        let observation = frontend::observe(&source, Some(Phase::Parse));
        let [start, end] = observation.diagnostics[0].span;
        let slice = std::str::from_utf8(&source[start as usize..end as usize]).expect("utf-8");
        assert_eq!(slice, *text, "{relative}");
    }
}

#[test]
fn every_parseable_file_resolves_under_sema_lite() {
    // `resolve` is this implementation's sema-lite rung (see `frontend`'s
    // ladder mapping). It takes signatures at face value and checks nothing a
    // type checker would, so *every* file that parses must also resolve —
    // with two carve-outs: since 0.1.2 the rung owns E0410 (`let`
    // reassignment, issue #8), since 0.1.4 it owns E1007 (the X1
    // call-site mode law, issue #15 — running the disagreement computes a
    // wrong answer, and `[conf.trap.map]` gives it no dynamic meaning), and
    // since 0.1.5 it owns the pin-f0da6e6 tier statics (issue #18):
    // E1301/E1302 (the unsafe ring and its signature boundary — DIV-2026-012
    // while it was open; the [proto.cmp.rung] closure at 0.1.7 emptied the
    // filed list, so the two files assert here directly now), E0805 (the cast
    // matrix's bool column), E0411 (`s[i]`), E0412/E0413 (format specs,
    // comptime-known at the literal). Since 0.1.6 (the 13b811f re-pin,
    // issue #19) it owns E0004 (`1.e5` — `int` has no member `e5`) and the
    // E11xx capture law: E1101 (a task writes to a captured name), E1102
    // (a visibly unsendable channel payload), E1103 (nested `when`). Since
    // 0.1.8 (the 3d5cee6 re-pin) it owns E0809 (wolf-lang `3d5cee6`: an `else` handler
    // pattern must cover the operand's whole row). Since `67f58acf` it owns E0812
    // (explicit generic application arity, wolf-lang#111 — both counts are
    // syntax, `lint::Walk::explicit_apply`). A file
    // Since lupin 0.1.17 it owns E0813 (the origin-marker validation,
    // `[gram.attr.index]` — bad args, duplicates, unknown inner attributes,
    // refused by name). A file
    // that *pins* one of these codes fails here exactly as the corpus says. Any other resolve failure
    // would mean the module machinery broke, not that a program is
    // ill-typed.
    for case in cases() {
        if case.ledger_phase.is_some_and(|p| p < Phase::Parse)
            || is_filed_divergence(&case.path)
            || is_member_of_filed_module(&case)
            || is_ruled_ahead_of_pin(&case.path)
        {
            continue;
        }
        let observation = frontend::observe(&case.source, Some(Phase::Resolve));
        if let Some(code) = declaration_read_code(&case) {
            assert_eq!(
                observation.verdict,
                Verdict::Fail(code.to_owned()),
                "{}",
                case.path
            );
            assert_eq!(observation.phase_reached, Phase::Resolve, "{}", case.path);
            continue;
        }
        // E0815 (wolf-lang#294 and wolf-lang#295, `[gram.pat.range]`) joins the set at e0ce018: an
        // empty range arm is decided from its two literals, so it is a
        // resolve-rung refusal like the rest of this list.
        // E0416 (wolf-lang#296, `[mem.str.imm]`) joins the set at 662b14c: a `str`
        // slice on the left of `=` is decided from the declaration that typed
        // the name (`sema::row_operand_check`, the RowWalk), a resolve-rung
        // refusal like the rest. E0409 is NOT here — see
        // `declaration_read_code` for the half of it this rung owns.
        // E0817 and E0818 (wolf-lang#543's `[gram.item.attr.set]`, `[gram.item.attr.cfg]`
        // and `[abi.c.seams]`; #189, wolf-interp#174) join at the 8e36bc1a pin
        // (r28), which carries the `grammar/attr_*`, `cfg_*` and
        // `extern_abi_interrupt.lu` rows: an attribute nothing reads, a `cfg`
        // this machine cannot read and an ABI string other than `"c"` are
        // decided from the item's syntax at resolve, like the rest.
        // E0708, E0819, E0820 and E0821 (wolf-lang#573's and wolf-lang#576's `[abi.layout.*]`
        // and `[abi.link.extern]`; #199, wolf-interp#188 and #190) join for
        // the same reason: a layout query's type, a packed field's lend, a
        // representation and an `extern "c" let` are decided from syntax at
        // resolve. E0705 does not: `comptime/runtime_arg.lu` pins it for a
        // `comptime fn` argument this machine declines by name; only a
        // module initializer's E0705 (`[mem.static.3]`) is decided here.
        // E1307, E1308 and E1309 (wolf-lang#564's `[mem.unsafe.volatile.1]`, wolf-lang#593's
        // `[conc.mm.atomic.raw.1]` and `[conc.mm.atomic.order]`; #201,
        // wolf-interp#185 and #194) join at the 294d626d pin (r30), which
        // carries the `memory/volatile_*` and `conc/atomic_*` rows: a pointee
        // and an order operand are read off the syntax at resolve.
        // A module initializer's E0705 (`[mem.static.3]`; #199,
        // wolf-interp#190) is decided at resolve; the `memory/static_*` rows
        // arrive with the v0.2.23 re-pin.
        if pinned_code(case.check.as_ref()) == Some("E0705") && case.path.contains("memory/static_")
        {
            assert_eq!(
                observation.verdict,
                Verdict::Fail("E0705".to_owned()),
                "{}",
                case.path
            );
            assert_eq!(observation.phase_reached, Phase::Resolve, "{}", case.path);
            continue;
        }
        if let Some(
            code @ ("E0410" | "E1007" | "E0805" | "E0411" | "E0412" | "E0413" | "E0004" | "E0809"
            | "E0810" | "E0812" | "E0813" | "E0815" | "E0416" | "E1101" | "E1102" | "E1103"
            | "E1301" | "E1302" | "E0817" | "E0818" | "E0708" | "E0819" | "E0820" | "E0821"
            | "E1307" | "E1308" | "E1309"),
        ) = pinned_code(case.check.as_ref())
            .filter(|_| !is_awaiting_mirror(&case.path) && !needs_module_for_tier_fact(&case.path))
        {
            assert_eq!(
                observation.verdict,
                Verdict::Fail(code.to_owned()),
                "{}",
                case.path
            );
            assert_eq!(observation.phase_reached, Phase::Resolve, "{}", case.path);
            continue;
        }
        // E0414 — what `main` may return (wolf-lang#106) — is a DECLARATION
        // fact, and since wolf-interp#57 this implementation decides it on
        // the admission ladder rather than from the value `main` handed back.
        // So the resolve rung completes and then declines, which is the
        // accept-set boundary `[proto.record.unsupported]` exists for: the
        // code itself is wolfc's typecheck rung, which this machine never
        // performs. Before the move the program RAN first and printed.
        if pinned_code(case.check.as_ref()) == Some("E0414") {
            assert_eq!(observation.verdict, Verdict::Unsupported, "{}", case.path);
            assert_eq!(observation.phase_reached, Phase::Resolve, "{}", case.path);
            continue;
        }
        // #199 (wolf-interp#190): module state that is not static data and
        // a declared link-time symbol are declined by name on the admission
        // ladder, the same accept-set boundary as E0414 above.
        if DECLINED_AT_RESOLVE
            .iter()
            .any(|row| case.path.ends_with(row))
        {
            assert_eq!(observation.verdict, Verdict::Unsupported, "{}", case.path);
            assert_eq!(observation.phase_reached, Phase::Resolve, "{}", case.path);
            continue;
        }
        assert_eq!(observation.verdict, Verdict::Pass, "{}", case.path);
        assert_eq!(observation.phase_reached, Phase::Resolve, "{}", case.path);
        assert!(observation.diagnostics.is_empty(), "{}", case.path);
    }
}

#[test]
fn the_static_rungs_this_implementation_does_not_perform_are_declared() {
    // `[proto.record.phase]`: never claim the incomplete phase. `typecheck`,
    // `mem` and `wir` are the compiler's half of the split — asked for them,
    // this implementation reports the deepest rung it *did* complete and says
    // `unsupported`, which is what keeps the conservatism ledger truthful.
    // A file the resolve rung itself rejects (E0410, E1007, and the 0.1.5
    // tier statics) never gets that far: it fails at resolve whatever
    // deeper rung was requested.
    for case in cases() {
        if case.ledger_phase.is_some_and(|p| p < Phase::Parse)
            || is_filed_divergence(&case.path)
            || is_member_of_filed_module(&case)
            || is_ruled_ahead_of_pin(&case.path)
        {
            continue;
        }
        for rung in [Phase::Typecheck, Phase::Mem, Phase::Wir] {
            let observation = frontend::observe(&case.source, Some(rung));
            if let Some(code) = declaration_read_code(&case) {
                assert_eq!(
                    observation.verdict,
                    Verdict::Fail(code.to_owned()),
                    "{}",
                    case.path
                );
                assert_eq!(observation.phase_reached, Phase::Resolve, "{}", case.path);
                continue;
            }
            if pinned_code(case.check.as_ref()) == Some("E0705")
                && case.path.contains("memory/static_")
            {
                assert_eq!(
                    observation.verdict,
                    Verdict::Fail("E0705".to_owned()),
                    "{}",
                    case.path
                );
                assert_eq!(observation.phase_reached, Phase::Resolve, "{}", case.path);
                continue;
            }
            if let Some(
                code @ ("E0410" | "E1007" | "E0805" | "E0411" | "E0412" | "E0413" | "E0004"
                | "E0809" | "E0810" | "E0812" | "E0813" | "E0815" | "E0416" | "E1101"
                | "E1102" | "E1103" | "E1301" | "E1302" | "E0817" | "E0818" | "E0708"
                | "E0819" | "E0820" | "E0821" | "E1307" | "E1308" | "E1309"),
            ) = pinned_code(case.check.as_ref()).filter(|_| {
                !is_awaiting_mirror(&case.path) && !needs_module_for_tier_fact(&case.path)
            }) {
                assert_eq!(
                    observation.verdict,
                    Verdict::Fail(code.to_owned()),
                    "{}",
                    case.path
                );
                assert_eq!(observation.phase_reached, Phase::Resolve, "{}", case.path);
                continue;
            }
            assert_eq!(observation.verdict, Verdict::Unsupported, "{}", case.path);
            assert_eq!(observation.phase_reached, Phase::Resolve, "{}", case.path);
            assert!(observation.diagnostics.is_empty(), "{}", case.path);
        }
    }
}

#[test]
fn the_ambiguity_annex_pairs_read_the_way_section_eight_says() {
    // §8 documents each ambiguity class with paired files: the accepted reading
    // and, where one exists, the counter-example. Both halves of every pair are
    // exercised here by name, because the *pairing* is the claim.
    let pairs: &[(&str, &[&str], &[&str])] = &[
        (
            "gram.amb.brackets",
            &[
                "grammar/brackets_index.lu",
                "grammar/brackets_generic_call.lu",
            ],
            &[],
        ),
        (
            "gram.amb.intdot",
            &["grammar/intdot_member.lu", "grammar/intdot_range.lu"],
            &[],
        ),
        (
            "gram.amb.fmtcolon",
            &["grammar/interp_fmtcolon.lu", "grammar/interp_nested.lu"],
            &[],
        ),
        (
            "gram.amb.else",
            &["grammar/else_default.lu", "grammar/else_chain.lu"],
            &[],
        ),
        (
            "gram.amb.bang",
            &["grammar/bang_not.lu", "grammar/bang_errunion.lu"],
            &[],
        ),
        ("gram.amb.closure", &["grammar/closure_extent.lu"], &[]),
        // `structlit_paren.lu` was the accepted half here through a release
        // in which it did not RUN: its `p == (Point { x: 0 })` became E0301
        // one rung later under wolf-lang#328's `[type.trait.op]` (DIV-2026-023,
        // wolf-lang#341). wolf-lang#350 re-pinned it — the file's own subject is
        // `[gram.amb.structlit]` and needs no equality, so it binds the
        // parenthesized literal and reads it — and it is `run(exit=0)` at
        // `a7f517e`. The annex pair is unchanged either way, which is the
        // point of judging it at `parse`.
        (
            "gram.amb.structlit",
            &["grammar/structlit_paren.lu"],
            &["grammar/structlit_cond.lu"],
        ),
        ("gram.amb.when", &[], &["grammar/when_reserved.lu"]),
        (
            "gram.amb.newline",
            &["grammar/newline_trailing.lu"],
            &["grammar/newline_leading.lu"],
        ),
    ];

    for (anchor, accepted, rejected) in pairs {
        for relative in *accepted {
            let source = std::fs::read(upstream().join("corpus").join(relative)).expect("readable");
            let observation = frontend::observe(&source, Some(Phase::Parse));
            assert_eq!(
                observation.verdict,
                Verdict::Pass,
                "[{anchor}] {relative} must parse: {:?}",
                observation.detail
            );
        }
        for relative in *rejected {
            let source = std::fs::read(upstream().join("corpus").join(relative)).expect("readable");
            let observation = frontend::observe(&source, Some(Phase::Parse));
            assert!(
                matches!(observation.verdict, Verdict::Fail(_)),
                "[{anchor}] {relative} must be rejected"
            );
        }
    }
}

#[test]
fn the_corpus_is_the_only_source_of_pinned_codes() {
    // Every code this implementation invents is published in `diag::UNPINNED_CODES`;
    // every code the corpus pins must NOT be in that table. If they ever
    // overlap, one of the two lists is lying.
    let pinned: Vec<String> = cases()
        .iter()
        .filter_map(|c| pinned_code(c.check.as_ref()).map(ToOwned::to_owned))
        .collect();
    for (code, _, _) in wolf_interp::diag::UNPINNED_CODES {
        assert!(
            !pinned.contains(&(*code).to_owned()),
            "{code} is pinned by the corpus and must not be listed as an implementation choice"
        );
    }
}

#[test]
fn the_parser_is_deterministic_over_the_corpus() {
    // Two runs, same verdict, same span. Cheap, and it catches the entire class
    // of bugs where a parse depends on allocator or hash iteration order.
    for case in cases() {
        let Ok(text) = std::str::from_utf8(&case.source) else {
            continue;
        };
        let first = parse::parse_source(text).map(|p| p.unit);
        let second = parse::parse_source(text).map(|p| p.unit);
        assert!(first == second, "{} parsed differently twice", case.path);
    }
}
