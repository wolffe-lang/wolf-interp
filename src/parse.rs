//! Hand-written recursive descent over `spec/01-grammar.md` §2–§6.
//!
//! # No recovery, on purpose
//!
//! The first error wins. There are no error nodes, no resynchronisation points,
//! no "expected `)`, inserting one" heuristics. A parse either yields a tree or
//! yields exactly one [`Diag`] — span, code, and the `[gram.…]` clause whose
//! production failed. This is a deliberate `4d9ed236` non-target: divergence from the
//! compiler's *recovered* parse of ill-formed input is acceptable and
//! interesting, and the differential protocol only compares the first
//! diagnostic anyway (`[proto.cmp.phase]`).
//!
//! # The precedence climb
//!
//! [`PRECEDENCE`] is a transcription of §3.2's table — tier number, operator
//! spellings, associativity — kept as *data* so `tests/spec_extract.rs` can
//! re-read the table out of the pinned markdown and diff it against this. The
//! spec asks for "one authoritative table, two independent transcriptions"; a
//! transcription diff is a finding, so it is made mechanical rather than
//! trusted.
//!
//! # Where the spec underdetermines, we choose and say so
//!
//! Every such choice is listed in [`CHOICES`], with the clause it interprets.

use crate::ast::*;
use crate::diag::{self, Diag, Span};
use crate::lex::{self, Lexed, Tok, Token};

/// Associativity, per §3.2's third column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assoc {
    Left,
    Right,
    /// "does not chain" — `a < b < c` is a parse error (E0003).
    None,
}

/// §3.2's operator table, tightest first — every row the document gives an
/// associativity. Tiers 1 and 3 are marked `—` there (primaries and prefix
/// operators bind by shape, not by a climb) and are the only rows absent.
///
/// Tier 2 is here as data even though [`Parser::parse_postfix`] handles it
/// structurally: leaving it out would let the postfix row change under us
/// without `tests/spec_extract.rs` noticing, and noticing is this table's job.
pub const PRECEDENCE: &[(u8, &[&str], Assoc)] = &[
    (2, &["(", "[", ".", "?"], Assoc::Left),
    (4, &["as"], Assoc::Left),
    (5, &["*", "/", "%"], Assoc::Left),
    (6, &["+", "-"], Assoc::Left),
    (7, &["<<", ">>"], Assoc::Left),
    (8, &["&"], Assoc::Left),
    (9, &["^"], Assoc::Left),
    (10, &["|"], Assoc::Left),
    (11, &["==", "!=", "<", ">", "<=", ">=", "<=>"], Assoc::None),
    (12, &["&&"], Assoc::Left),
    (13, &["||"], Assoc::Left),
    (14, &["..", "..="], Assoc::None),
    (15, &["else"], Assoc::Right),
];

/// Tier 3's prefix operators, per §3.2 row 3.
pub const PREFIX_OPERATORS: &[&str] = &["!", "-", "&", "&mut", "*", "move", "copy", "shared"];

/// Places where `spec/01-grammar.md` does not determine the parse, and what
/// this implementation does instead. Each is a candidate spec amendment; the
/// process (`[proto.cmp.triage]`) says the document is the defendant, so these
/// are published rather than absorbed.
pub const CHOICES: &[(&str, &str)] = &[
    (
        "gram.expr.if",
        "a jump inside a bare branch takes its operand at tier 14. `[gram.expr.if]` \
         makes each bare branch one `expr`, and `expr ::= else_expr | jump_expr` \
         with `jump_expr ::= 'return' expr?` would let `if c then return x else y` \
         read `x else y` as the operand; `[gram.amb.else]` says the `if`'s own \
         `else` binds first inside a bare branch and does not mention jumps. This \
         parser stops the operand where a bare branch stops — `else y` is the \
         `if`'s — so `return` is spelled the same bare or braced.",
    ),
    (
        "gram.amb.structlit",
        "E0006 fires only when the brace body cannot be a block — `IDENT :` or \
         `IDENT ,`. The shorthand `{ x }` is genuinely ambiguous with a block, and \
         §3.4 resolves it in the block's favour, so it is a block, silently. \
         (The amendment settled E0006's *span*, not its trigger; this stays open.)",
    ),
    (
        "gram.item.fn",
        "a bodyless `fn` is accepted inside a `trait` body as well as under \
         `extern`. §2.6 makes `trait_member ::= fn_item` while §2.3's prose says \
         \"Bodyless form (TERM) only under `extern`\"; the pinned corpus's \
         `traits/*.lu` are full of bodyless trait methods, so the prose is the \
         narrower of the two and the corpus decides. E0204 still rejects a \
         bodyless `fn` at item or `impl` level.",
    ),
    (
        "gram.lex.number",
        "E0004 is unreachable *at this rung*: `[gram.amb.intdot]` requires `1.e5` \
         to *parse* as member access on `1`, so nothing at the parse tier can \
         reject it. The code stays an ERROR, never a lint (issue #19's s68 \
         correction): `int` has no member `e5`, so the expression has no meaning \
         ([diag.sev.error]) — sema produces E0004 at the resolve rung \
         (`lint::analyze`), closing the last E000x unsupported(interp) \
         conservatism row.",
    ),
    (
        "gram.expr.unsafe",
        "`unsafe c { … }`'s body is skipped brace-balanced over already-lexed \
         tokens. C text that is not also wolf-lexable (a multi-character \
         constant `'ab'`, say — is26: plain C char literals lex as wolf \
         CHAR_LIT now) therefore fails at the lex rung rather than being \
         ignored.",
    ),
    (
        "gram.lex.char",
        "`\\u{…}` in a char literal takes one to six hex digits — the PROSE \
         reading. CHAR_ESC's own EBNF says `'\\u{' HEX_DIGIT+ '}'`, unbounded, \
         so `'\\u{0000041}'` (seven digits, value 0x41) is refused here \
         (E0110) where the EBNF reading would accept it. The string tier's \
         `\\u{…}` ([gram.lex.str]) states no digit cap at all, so the two \
         escape tiers differ unless an amendment says otherwise.",
    ),
    (
        "gram.pat.struct",
        "the EMPTY struct pattern's phase. The clause's production requires at \
         least one field_pat (\"ignore everything\" is spelled `_`), which by \
         the letter makes `Point { }` and `Point { .. }` parse errors — but \
         the counterparty's diag registry claims \"empty\" for E0814, a \
         resolve-tier code, so its parser must ADMIT the empty form and refuse \
         it later. This parser matches that shape: the braces parse, and the \
         field-set check refuses the empty pattern by E0814's name toward the \
         `_` spelling. An amendment could settle whether emptiness is a \
         grammar fact or a field-set fact; until then the two machines agree \
         in class either way (is30, s129/#179).",
    ),
];

/// Choices `4d9ed236` published that the pin bump to `[gram.lex.rails]` + the seven
/// sibling amendments **closed**. Kept as a table, not deleted, because the
/// point of the divergence pipeline is that a filed gap has a visible fate:
/// each row names the clause that now decides it, and a test asserts the
/// implementation still behaves the way the amendment says.
///
/// This is the `4d9ed236`→`2db56b73` CHOICES ledger update in machine-readable form.
pub const CHOICES_RESOLVED: &[(&str, &str)] = &[
    (
        "gram.lex.rails",
        "syntactic recursion depth. is01 railed at 32 (borrowed from the string \
         rail) and filed the gap; the amendment makes 256 normative and requires \
         both implementations to enforce the same value. MAX_NESTING is 256.",
    ),
    (
        "gram.lex.ident",
        "`_foo` is an identifier. is01 accepted it against a literal reading of \
         `IDENT ::= XID_Start XID_Continue*`; the amended production is \
         `('_' XID_Continue+) | (XID_Start XID_Continue*)`, and a bare `_` stays \
         the wildcard.",
    ),
    (
        "gram.expr.region",
        "`freeze` takes a tier-3 operand. is01 parsed `freeze r == x` as \
         `(freeze r) == x`; the amended EBNF reads `'freeze' prefix_operand` and \
         the prose spells the same example out.",
    ),
    (
        "gram.amb.structlit",
        "the `in`-block header is a no-struct-literal position. is01 inferred it \
         (otherwise `in r { … }` eats its own block); `[gram.amb.structlit]` now \
         names condition/`in`-header/scrutinee explicitly.",
    ),
    (
        "gram.expr.flow",
        "match-arm separators follow the §3.4 prose, not `arm_sep ::= ',' | TERM` \
         read alone. The amendment brings the EBNF into line with the prose.",
    ),
    (
        "gram.amb.structlit",
        "E0006's primary span is the opening `{`. is01 spanned the whole \
         `Point { x: 0 }`; §9's reservation now pins the brace, and the parser \
         was moved onto it.",
    ),
];

/// How deep syntactic nesting may go before the parser refuses.
///
/// **Normative since the `[gram.lex.rails]` amendment**, which `4d9ed236`'s fuzz
/// smoke provoked: "expression/statement recursion depth **256** — deeper input
/// is rejected with a diagnostic at the point the rail is hit. Both
/// implementations enforce identical rail values (differential-tested)."
///
/// `4d9ed236` railed at 32 (the string rail's number, reused so there was one figure
/// to argue about) and filed the gap; the amendment picked 256 and made it a
/// differential-comparison surface, so the number here is the spec's, not a
/// tolerance. The rail is still enforced with E0207 — the *code* remains this
/// implementation's invention (`diag::UNPINNED_CODES`), only the depth is
/// pinned.
///
/// 256 frames of `parse_expr` fit inside a debug build's 2 MiB test-thread
/// stack with room to spare; `tests/fuzz_smoke.rs` proves it at the boundary.
/// The deepest nesting anywhere in the pinned corpus is 6.
pub const MAX_NESTING: usize = 256;

type PResult<T> = Result<T, Diag>;

/// A successfully parsed unit, plus anything the lexer deferred to this tier.
#[derive(Debug, Clone)]
pub struct Parsed {
    pub unit: Unit,
    /// Parse-tier diagnostics the *lexer* detected — today only E0007
    /// (`[gram.lex.str]` says depth-8 nesting must still tokenize so the parser
    /// can produce the friendly error).
    pub deferred: Vec<Diag>,
}

/// The half of every `[gram.pat.range]` refusal that names the range form.
///
/// `[gram.pat.range]` is explicit that "the diagnostic must say the word
/// `range`, which is the papercut the book carried": a reader who writes
/// `10..` in an arm gets told what a range pattern IS and where the open
/// spellings live, not merely that a token was unexpected. Both refusal sites
/// — the leading `..`/`..=` in pattern position and a missing high end —
/// close with this sentence, so the two can never drift apart.
const RANGE_IS_A_SLICE: &str = "the open ranges `..hi` and `lo..` are the slice spellings of \
                                `[gram.expr.primary]`, not patterns";

/// Stack reserved for the recursive descent, in bytes.
///
/// `[gram.lex.rails]` makes depth **256** normative and differential-tested, so
/// the parser has to *reach* 256 in order to be the thing that stops the
/// program — a stack overflow at depth 190 is not "enforcing the rail", it is
/// crashing, and `[proto.record]` has no verdict for a crash.
///
/// A debug build of this parser needs between 8 and 16 MiB to climb 260 nested
/// `(`; a release build needs far less. Rather than depend on the ambient
/// thread's stack (2 MiB by default, 8 MiB for the main thread on Linux, and
/// 1 MiB on Windows), [`parse`] runs the descent on a thread whose stack it
/// chose. The reservation is address space, not memory: only the pages the
/// descent actually touches are ever committed.
#[cfg_attr(
    target_family = "wasm",
    expect(dead_code, reason = "no thread to size")
)]
const PARSE_STACK: usize = 64 * 1024 * 1024;

/// Parses an already-lexed token stream.
///
/// Runs the descent on a [`PARSE_STACK`]-sized thread so the nesting rail, not
/// the stack, is what stops hostile input (`[gram.lex.rails]`).
///
/// # Errors
///
/// The first parse failure, as a `{code, span, anchor, message}` diagnostic.
/// There is never a second: this parser does not recover.
/// On wasm there is no thread to borrow a stack from: `std::thread::Builder`
/// reports the operation unsupported and the `expect` below would abort the
/// module. The descent runs on the ambient stack instead, and the embedder
/// reserves it at link time (`-C link-arg=-zstack-size=…`), which is the same
/// bargain — a chosen reservation rather than the platform's default — reached
/// through the only lever wasm offers.
#[cfg(target_family = "wasm")]
pub fn parse(lexed: &Lexed) -> Result<Parsed, Diag> {
    parse_on_this_stack(lexed)
}

#[cfg(not(target_family = "wasm"))]
pub fn parse(lexed: &Lexed) -> Result<Parsed, Diag> {
    // `cfg(target = "…")` is decided while parsing, on the stack thread
    // below: carry the caller's build target onto it (`attrs::build_target`).
    let target = crate::attrs::build_target();
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(PARSE_STACK)
            .name("wolf-interp-parse".to_owned())
            .spawn_scoped(scope, move || {
                crate::attrs::with_build_target(target, || parse_on_this_stack(lexed))
            })
            .expect("the parser's stack thread must spawn")
            .join()
            // The descent itself never panics; a panic here is an interpreter
            // bug and is propagated rather than converted into a verdict.
            .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
    })
}

fn parse_on_this_stack(lexed: &Lexed) -> Result<Parsed, Diag> {
    let mut parser = Parser {
        tokens: &lexed.tokens,
        pos: 0,
        eof: lexed
            .tokens
            .last()
            .map_or(Span::empty(0), |t| Span::empty(t.span.end)),
        no_struct_lit: false,
        in_trait_body: false,
        in_members: false,
        depth: 0,
        pending_items: std::collections::VecDeque::new(),
        pending_stmts: std::collections::VecDeque::new(),
        origin: 0,
    };
    let unit = parser.parse_unit()?;

    // A deferred diagnostic that sits before the (nonexistent) parse error is
    // still the file's first diagnostic.
    Ok(Parsed {
        unit,
        deferred: lexed.deferred.clone(),
    })
}

/// Lexes and parses one source string, returning the first diagnostic of the
/// whole frontend in source order.
///
/// # Errors
///
/// The first lex-tier or parse-tier diagnostic ([`first_of`]).
pub fn parse_source(source: &str) -> Result<Parsed, Diag> {
    let lexed = lex::lex(source);
    first_of(&lexed).map_err(|first| first.0)
}

/// Which tier a frontend refusal belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Lex,
    Parse,
}

/// The frontend's first diagnostic, `[proto.record.first]` (the first-diagnostic ruling,
/// wolf-lang#377; wolf-interp#175): the diagnostic at the earliest byte
/// offset wins, and at the same offset the earlier phase. So the parser
/// runs even when the lexer failed — over the lexer's recovered token
/// stream — and a parse error, an unclosed delimiter (reported at its
/// opener, [`unclosed_delimiter`]) or a deferred lex finding that starts
/// before the first lex error is the file's first diagnostic. Until #189
/// this machine stopped at the first lex error, wherever it sat.
///
/// # Errors
///
/// The first diagnostic and its tier.
pub fn first_of(lexed: &Lexed) -> Result<Parsed, Box<(Diag, Tier)>> {
    let parsed = parse(lexed);
    // The parse tier's candidates, in tie-break order (`min_by_key` keeps the
    // first of equals): a deferred lex finding (E0007) before the parse
    // error at the same offset, as before #189; an unclosed delimiter next.
    let mut parse_tier: Vec<Diag> = lexed.deferred.clone();
    if let Err(error) = &parsed {
        parse_tier.extend(unclosed_delimiter(&lexed.tokens, Some(error.span.start)));
        // A parse error AT a token the lexer recovered from its own error
        // (`Tok::Error`, e.g. the whole of `'\u{0000041}'`) is that lex
        // error's consequence, never a finding before it — the escape's
        // E0101 inside the literal stays first
        // (`grammar/char_uni_seven_digits.lu`).
        let at_recovery = lexed
            .tokens
            .iter()
            .any(|t| t.tok == Tok::Error && t.span.start == error.span.start);
        if !at_recovery {
            parse_tier.push(error.clone());
        }
    }
    let parse_first = parse_tier.into_iter().min_by_key(|d| d.span.start);
    match (lexed.first_error(), parse_first) {
        (Some(lex), Some(parse)) if parse.span.start < lex.span.start => {
            Err(Box::new((parse, Tier::Parse)))
        }
        (Some(lex), _) => Err(Box::new((lex.clone(), Tier::Lex))),
        (None, Some(parse)) => Err(Box::new((parse, Tier::Parse))),
        (None, None) => parsed.map_err(|error| Box::new((error, Tier::Parse))),
    }
}

/// The statement keywords that can never stand inside a `(` or `[` group
/// (`let` has no expression form; the items are top-level or block-level
/// declarations). The compiler's parser stops a wrecked group at the first
/// one and reports the wreck there (`docs/diagnostics.md` E0202: "the parser
/// instead stops at the next declaration keyword and reports the wreck
/// once"). `fn` and `type` are left out: both spell types inside a group
/// (`f: fn(int) -> int`, `[T: type]`).
const WRECK_KEYWORDS: [&str; 9] = [
    "let", "var", "const", "struct", "enum", "trait", "impl", "use", "import",
];

/// One entry of the delimiter scan's stack: an opener, or the start of an
/// interpolation, which is its own group — a closer inside `{…}` of a string
/// belongs to the interpolation and never closes an opener outside the
/// string (wolf-interp#304: `print("{\"k\": 1}")`'s `)` sits inside the
/// interpolation, and the `(` before the string is never closed).
#[derive(Clone, Copy)]
enum Group {
    Open(char, Span),
    Interp,
}

/// The delimiter scan over a token stream, shared by both readings of the
/// wreck in [`unclosed_delimiter`].
#[derive(Default)]
struct DelimScan {
    stack: Vec<Group>,
    /// The opener each wreck reports: its innermost delimiter left open.
    wrecks: Vec<Span>,
}

impl DelimScan {
    /// The innermost opener of `left` (the entries a wreck leaves open),
    /// recorded as that wreck's report.
    fn wreck(&mut self, left: impl Iterator<Item = Group>) {
        if let Some(span) = left
            .filter_map(|group| match group {
                Group::Open(_, span) => Some(span),
                Group::Interp => None,
            })
            .last()
        {
            self.wrecks.push(span);
        }
    }

    /// The innermost open delimiter of the current group, if any.
    fn innermost(&self) -> Option<(char, Span)> {
        match self.stack.last() {
            Some(Group::Open(kind, span)) => Some((*kind, *span)),
            _ => None,
        }
    }

    fn step(&mut self, token: &Token) {
        let want = match &token.tok {
            Tok::LParen => {
                self.stack.push(Group::Open('(', token.span));
                return;
            }
            Tok::LBracket | Tok::HashBracket | Tok::HashBangBracket => {
                self.stack.push(Group::Open('[', token.span));
                return;
            }
            Tok::LBrace => {
                self.stack.push(Group::Open('{', token.span));
                return;
            }
            Tok::InterpStart => {
                self.stack.push(Group::Interp);
                return;
            }
            Tok::InterpEnd => {
                // Every opener the interpolation left open is wrecked by its
                // end, a closer of another kind.
                if let Some(at) = self
                    .stack
                    .iter()
                    .rposition(|group| matches!(group, Group::Interp))
                {
                    let left: Vec<Group> = self.stack.drain(at..).skip(1).collect();
                    self.wreck(left.into_iter());
                }
                return;
            }
            Tok::Kw(word) if WRECK_KEYWORDS.contains(word) => {
                // A statement keyword inside `(`/`[`: the group is wrecked
                // here, back to the block or interpolation that holds it.
                let keep = self
                    .stack
                    .iter()
                    .rposition(|group| !matches!(group, Group::Open('(' | '[', _)))
                    .map_or(0, |at| at + 1);
                if keep < self.stack.len() {
                    let left: Vec<Group> = self.stack.drain(keep..).collect();
                    self.wreck(left.into_iter());
                }
                return;
            }
            Tok::RParen => '(',
            Tok::RBracket => '[',
            Tok::RBrace => '{',
            _ => return,
        };
        // A closer looks no further out than its own interpolation.
        let floor = self
            .stack
            .iter()
            .rposition(|group| matches!(group, Group::Interp))
            .map_or(0, |at| at + 1);
        let Some(at) = self.stack[floor..]
            .iter()
            .rposition(|group| matches!(group, Group::Open(kind, _) if *kind == want))
            .map(|at| at + floor)
        else {
            // A closer that matches nothing open is the parser's to report.
            return;
        };
        let left: Vec<Group> = self.stack.drain(at..).skip(1).collect();
        self.wreck(left.into_iter());
    }

    /// The end of the stream wrecks whatever is still open, outermost group
    /// first: its innermost opener is the report.
    fn finish(&mut self) {
        let left = std::mem::take(&mut self.stack);
        self.wreck(left.into_iter());
    }
}

/// Whether the `(`/`[` group `open` that the parse error at token `from`
/// sits in ever closes: scanning on from the error, its own closer must come
/// before a closer of another kind, a statement keyword, the end of its
/// interpolation or the end of the file — each of which wrecks it.
fn group_closes(tokens: &[Token], from: usize, kind: char) -> bool {
    let mut local: Vec<Option<char>> = Vec::new();
    for token in &tokens[from..] {
        let closer = match &token.tok {
            Tok::LParen => {
                local.push(Some('('));
                continue;
            }
            Tok::LBracket | Tok::HashBracket | Tok::HashBangBracket => {
                local.push(Some('['));
                continue;
            }
            Tok::LBrace => {
                local.push(Some('{'));
                continue;
            }
            Tok::InterpStart => {
                local.push(None);
                continue;
            }
            Tok::InterpEnd => {
                match local.iter().rposition(Option::is_none) {
                    Some(at) => local.truncate(at),
                    None => return false,
                }
                continue;
            }
            Tok::Kw(word) if WRECK_KEYWORDS.contains(word) => {
                if matches!(local.last(), None | Some(Some('(' | '['))) {
                    return false;
                }
                continue;
            }
            Tok::RParen => '(',
            Tok::RBracket => '[',
            Tok::RBrace => '{',
            _ => continue,
        };
        match local.last() {
            Some(Some(top)) if *top == closer => {
                local.pop();
            }
            Some(_) => return false,
            None => return closer == kind,
        }
    }
    false
}

/// **E0202 at the opener** of a delimiter the parser can never close — "a
/// boundary sits at its opener" (`[proto.record.first]`'s named
/// consequence; wolf-interp#175 and #304). Two readings of the compiler's
/// wreck, measured black-box against wolf 0.2.36 (#312: 45 shapes in
/// `tests/fixtures/is82/delims/`, pinned by `tests/mirror_is82.rs`), and
/// the earliest report of either wins:
///
/// - **the scan**: a closer of another kind, a statement keyword inside a
///   `(`/`[` group, the end of an interpolation or the end of the file
///   wrecks every opener it leaves open, and the wreck is reported at the
///   INNERMOST of them (`([1, [2)` is E0202 at the second `[`; two `(`s a
///   string swallowed, at the second). An interpolation is a group of its
///   own: a closer inside one never closes an opener outside the string;
/// - **the parse error**: when the parser fails inside a `(`/`[` group, that
///   group is reported at its opener unless its own closer comes before
///   anything that wrecks it (`foo(1 2)` stays E0201; `(1` then `foo([2` on
///   the next line is E0202 at the `(`).
fn unclosed_delimiter(tokens: &[Token], error_at: Option<usize>) -> Option<Diag> {
    let mut scan = DelimScan::default();
    let mut at_error: Option<(char, Span, usize)> = None;
    for (index, token) in tokens.iter().enumerate() {
        if at_error.is_none()
            && let Some(at) = error_at
            && token.span.start >= at
        {
            at_error = scan.innermost().map(|(kind, span)| (kind, span, index));
            if at_error.is_none() {
                // The error sits in no group: nothing to read there.
                at_error = Some(('\0', Span::new(0, 0), index));
            }
        }
        scan.step(token);
    }
    scan.finish();
    let mut reports = scan.wrecks;
    if let Some((kind @ ('(' | '['), span, index)) = at_error
        && !group_closes(tokens, index, kind)
    {
        reports.push(span);
    }
    reports
        .into_iter()
        .min_by_key(|span| span.start)
        .map(|span| {
            let opener = Span::new(span.start, span.start + 1);
            Diag::new(
                diag::E_UNEXPECTED_EOF,
                opener,
                "gram.lex.newline",
                "this delimiter is never closed: the group it opens ends before its closer — at a \
             closer of another kind, a statement keyword, the end of its interpolation or the \
             end of the file",
            )
        })
}

/// The origin a node's attributes put in force, when the marker is exactly
/// well-formed: a single-segment `index` attr whose input is one integer
/// literal `0` or `1`, appearing once across the node's attributes
/// (`[gram.attr.index]`). Anything else decides NOTHING here — a faulty
/// marker takes no effect (one mistake is one diagnostic, the resolve-rung
/// E0813, never a scope of shifted subscripts). `pub(crate)` because the
/// lint walk replays the same lexical scoping for W0317 (`.get` is
/// origin-free, so a literal fed to it inside a 1-origin scope warns) —
/// one reading of the marker, two consumers.
pub(crate) fn index_origin_of(attrs: &[Attribute]) -> Option<u8> {
    let mut found: Option<u8> = None;
    for attribute in attrs {
        for attr in &attribute.attrs {
            if !(attr.path.is_single() && attr.path.segments[0].name == "index") {
                continue;
            }
            let Some(AttrInput::Args(args)) = &attr.input else {
                return None;
            };
            let [AttrArg::Literal(lit)] = args.as_slice() else {
                return None;
            };
            let ExprKind::Int(text) = &*lit.kind else {
                return None;
            };
            let origin = match text.as_str() {
                "0" => 0,
                "1" => 1,
                _ => return None,
            };
            if found.is_some() {
                // Duplicated `index` items on one node: E0813's case.
                return None;
            }
            found = Some(origin);
        }
    }
    found
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    eof: Span,
    /// `[gram.amb.structlit]`: in condition, `in`-header and scrutinee position
    /// a `{` begins the block, so struct literals need parens. The flag is
    /// cleared by every `(`, `[` and `{` — a nested expression is no longer in
    /// that position.
    no_struct_lit: bool,
    /// Inside a `trait` body, where `fn_item`'s bodyless form is legal without
    /// `extern` — see [`CHOICES`].
    in_trait_body: bool,
    /// Inside an impl or trait body, where a token that starts no member keeps
    /// the generic E0201 (E0203 is the top level's, wolf-interp#175).
    in_members: bool,
    /// Current syntactic nesting, against [`MAX_NESTING`].
    depth: usize,
    /// The tail of a comma-grouped binding (`[gram.item.let]`) parsed
    /// at item position: the group is the SEQUENCE of single bindings, so
    /// `parse_item` returns the first and the unit/member loops drain the
    /// rest, in order, before parsing anything new.
    pending_items: std::collections::VecDeque<Item>,
    /// The same tail at statement position, drained by the block loop.
    pending_stmts: std::collections::VecDeque<Stmt>,
    /// The subscript origin in lexical force (`[gram.attr.index]`):
    /// 0 — today's language — unless an `index` marker's scope encloses the
    /// current position. Purely lexical, so the PARSER is the tier that
    /// knows it; every `BracketApply` node is stamped with the value in
    /// force at its site.
    origin: u8,
}

impl<'a> Parser<'a> {
    // -- token plumbing ----------------------------------------------------

    fn tok(&self) -> Option<&'a Tok> {
        self.tokens.get(self.pos).map(|t| &t.tok)
    }

    fn tok_at(&self, offset: usize) -> Option<&'a Tok> {
        self.tokens.get(self.pos + offset).map(|t| &t.tok)
    }

    fn span(&self) -> Span {
        self.tokens.get(self.pos).map_or(self.eof, |t| t.span)
    }

    fn prev_span(&self) -> Span {
        self.tokens
            .get(self.pos.saturating_sub(1))
            .map_or(self.eof, |t| t.span)
    }

    fn advance(&mut self) -> Span {
        let span = self.span();
        self.pos += 1;
        span
    }

    fn at(&self, tok: &Tok) -> bool {
        self.tok() == Some(tok)
    }

    fn at_kw(&self, kw: &str) -> bool {
        matches!(self.tok(), Some(Tok::Kw(k)) if *k == kw)
    }

    /// A contextual keyword (`[gram.inv.ctx]`) — an identifier everywhere else,
    /// so it is matched by spelling and never by token kind.
    fn at_ctx(&self, word: &str) -> bool {
        matches!(self.tok(), Some(Tok::Ident(name)) if name == word)
    }

    fn eat(&mut self, tok: &Tok) -> bool {
        if self.at(tok) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.at_kw(kw) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn eat_ctx(&mut self, word: &str) -> bool {
        if self.at_ctx(word) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn error(&self, code: &'static str, anchor: &'static str, message: impl Into<String>) -> Diag {
        Diag::new(code, self.span(), anchor, message)
    }

    /// A token that cannot begin a pattern where one starts (`let = 1`,
    /// `let mut f`): **E0207**, the compiler's "expected a pattern" on all
    /// three lanes (wolf-interp#175, `rows/negative/first_keyword_pattern.lu`,
    /// `first_parse_before_resolve.lu`). The file ending here stays E0202.
    fn expected_pattern(&self, anchor: &'static str) -> Diag {
        match self.tok() {
            Some(tok) => Diag::new(
                diag::E_EXPECTED_PATTERN,
                self.span(),
                anchor,
                format!("expected a pattern, found {}", tok.describe()),
            ),
            None => self.unexpected(anchor, "a pattern"),
        }
    }

    /// `[gram.pat.lit]`: the parser is at `-` in pattern position. A literal
    /// pattern has no sign, so this is the compiler's E0207, spanning the `-`
    /// and the numeric literal after it (the `-` alone when none follows),
    /// with the guard spelling as its help.
    fn signed_literal_pattern(&self) -> Diag {
        let minus = self.span();
        let end = match (self.tok_at(1), self.tokens.get(self.pos + 1)) {
            (Some(Tok::Int(_) | Tok::Float(_)), Some(t)) => t.span.end,
            _ => minus.end,
        };
        Diag::new(
            diag::E_EXPECTED_PATTERN,
            Span::new(minus.start, end),
            "gram.pat",
            "a literal pattern has no sign — a signed literal is an expression, not a pattern",
        )
        .with_help(diag::Help {
            span: Span::new(minus.start, end),
            note: "a literal pattern is a literal, and an integer literal carries no sign \
                   ([gram.pat.lit]); match a negative value in a guard: `n if n == -1 => …`"
                .to_owned(),
        })
    }

    fn unexpected(&self, anchor: &'static str, wanted: &str) -> Diag {
        match self.tok() {
            None => Diag::new(
                diag::E_UNEXPECTED_EOF,
                self.eof,
                anchor,
                format!("the file ends where {wanted} was required"),
            ),
            Some(tok) => Diag::new(
                diag::E_UNEXPECTED_TOKEN,
                self.span(),
                anchor,
                format!("expected {wanted}, found {}", tok.describe()),
            ),
        }
    }

    /// Type position holds a token that cannot begin a type (`[gram.type]`):
    /// `fn f(p: proc)`, `fn f(s: scope)`. E0206 — the counterparty's number
    /// for this shape, followed (wolf-interp#89; see
    /// [`diag::E_EXPECTED_TYPE`]). The file ending here stays E0003.
    fn expected_type(&self, anchor: &'static str) -> Diag {
        match self.tok() {
            None => self.unexpected(anchor, "a type"),
            // `[conc.proc.handle]` (wolf-lang#430, wolf-interp#130): the lowercase
            // `scope`/`proc` are the block and spawn KEYWORDS, never types,
            // and the refusal's help names the capitalised spelling.
            Some(Tok::Kw("scope")) => Diag::new(
                diag::E_EXPECTED_TYPE,
                self.span(),
                anchor,
                "expected a type, found keyword `scope` — a scope handle's type is `Scope` \
                 (`[conc.proc.handle]`); `scope` opens the block"
                    .to_owned(),
            ),
            Some(Tok::Kw("proc")) => Diag::new(
                diag::E_EXPECTED_TYPE,
                self.span(),
                anchor,
                "expected a type, found keyword `proc` — a proc handle's type is `Proc[T]`, `T` \
                 the value its join collects (`[conc.proc.handle]`); `proc` spells the spawn"
                    .to_owned(),
            ),
            Some(tok) => Diag::new(
                diag::E_EXPECTED_TYPE,
                self.span(),
                anchor,
                format!("expected a type, found {}", tok.describe()),
            ),
        }
    }

    fn expect(&mut self, tok: &Tok, anchor: &'static str) -> PResult<Span> {
        if self.at(tok) {
            Ok(self.advance())
        } else {
            Err(self.unexpected(anchor, &tok.describe()))
        }
    }

    /// The closer of a comma-separated list, with the pattern-family teach-note
    /// (wolf-interp#56).
    ///
    /// A separator loop breaks the moment it fails to eat a `,`; if the very
    /// next token is not the closer, the reason is almost always that the
    /// comma is missing, and saying only "expected `}`, found identifier `y`"
    /// leaves the learner to work that out. `after` carries the byte offset
    /// where the comma belongs — the end of the last member the loop DID
    /// parse — and is `None` when the list was empty or ended at its closer,
    /// the two cases where the missing comma is not the story.
    ///
    /// The primary span never moves: it stays on the offending token, byte
    /// for byte where the counterparty puts it. All that grows is the
    /// sentence and the pointer, both of which `[proto.record.diag]`
    /// keeps off the wire.
    fn expect_list_close(
        &mut self,
        closer: &Tok,
        anchor: &'static str,
        members: &str,
        after: Option<usize>,
    ) -> PResult<Span> {
        if self.at(closer) {
            return Ok(self.advance());
        }
        let diag = self.unexpected(anchor, &closer.describe());
        let Some(at) = after else {
            return Err(diag);
        };
        // At the end of input the refusal is E0203 ("the file ends where …
        // was required") and the fix is a closer, not a comma.
        if diag.code != diag::E_UNEXPECTED_TOKEN {
            return Err(diag);
        }
        let message = format!("{}; {members} are separated — add the comma", diag.message);
        Err(Diag::new(diag.code, diag.span, anchor, message)
            .with_help(diag::Help::insert(at, "the comma goes here")))
    }

    fn expect_kw(&mut self, kw: &'static str, anchor: &'static str) -> PResult<Span> {
        if self.at_kw(kw) {
            Ok(self.advance())
        } else {
            Err(self.unexpected(anchor, &format!("keyword `{kw}`")))
        }
    }

    /// Every position that wants a *name*. A reserved keyword here is E0008 —
    /// "keyword as identifier", the code `corpus/grammar/when_reserved.lu`
    /// pins.
    fn expect_ident(&mut self, anchor: &'static str) -> PResult<Ident> {
        match self.tok() {
            Some(Tok::Ident(name)) => {
                let span = self.advance();
                Ok(Ident {
                    name: name.clone(),
                    span,
                })
            }
            Some(Tok::Kw(kw)) => Err(Diag::new(
                diag::E_KEYWORD_AS_IDENT,
                self.span(),
                anchor,
                format!(
                    "`{kw}` is a reserved keyword and cannot be a name; wolf has no raw \
                     identifiers, so pick another name"
                ),
            )),
            _ => Err(self.unexpected(anchor, "an identifier")),
        }
    }

    /// Skips inserted terminators. An **explicit** `;` is never skipped: at
    /// statement position it is an empty statement (E0002), and everywhere else
    /// it is the statement's own terminator.
    fn skip_inserted_terms(&mut self) {
        while matches!(self.tok(), Some(Tok::Term { explicit: false })) {
            self.pos += 1;
        }
    }

    fn skip_terms(&mut self) {
        while matches!(self.tok(), Some(Tok::Term { .. })) {
            self.pos += 1;
        }
    }

    /// A statement terminator: the inserted one, an explicit `;`, or — Go's
    /// rule 2 — nothing at all before a closing `}` or the end of input.
    fn expect_term(&mut self, anchor: &'static str) -> PResult<()> {
        match self.tok() {
            Some(Tok::Term { .. }) => {
                self.pos += 1;
                Ok(())
            }
            None | Some(Tok::RBrace) => Ok(()),
            _ => Err(self.unexpected(anchor, "an end of statement")),
        }
    }

    /// Runs `f` with the struct-literal restriction in a known state, restoring
    /// it afterwards. Every bracketed context clears it: inside `(…)` a struct
    /// literal is legal again, which is exactly the fix E0006 suggests.
    fn with_struct_lit<T>(&mut self, allowed: bool, f: impl FnOnce(&mut Self) -> T) -> T {
        let saved = self.no_struct_lit;
        self.no_struct_lit = !allowed;
        let out = f(self);
        self.no_struct_lit = saved;
        out
    }

    fn with_trait_body<T>(&mut self, inside: bool, f: impl FnOnce(&mut Self) -> T) -> T {
        let saved = self.in_trait_body;
        self.in_trait_body = inside;
        let out = f(self);
        self.in_trait_body = saved;
        out
    }

    /// Runs one recursive production against the nesting rail.
    ///
    /// Every production that can recur through itself without consuming a
    /// bounded amount of input goes through here: expressions, prefix chains,
    /// types, patterns and blocks. The rail is the parser's, not the spec's —
    /// see [`MAX_NESTING`].
    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> PResult<T>) -> PResult<T> {
        if self.depth >= MAX_NESTING {
            return Err(self.error(
                diag::E_NESTING_RAIL,
                "gram.expr",
                format!("syntax nested more than {MAX_NESTING} deep"),
            ));
        }
        self.depth += 1;
        let out = f(self);
        self.depth -= 1;
        out
    }

    // -- unit & items ------------------------------------------------------

    fn parse_unit(&mut self) -> PResult<Unit> {
        let start = self.span().start;
        // `inner_attribute` (`[gram.attr.index]`): legal only as the
        // file's first non-trivia construct — after the shebang and any
        // `//!` header lines, before every declaration. Parsed here, once;
        // any later `#![` is E0211 (the item/stmt parsers refuse it).
        let inner_attrs = self.parse_inner_attributes()?;
        if let Some(origin) = index_origin_of(&inner_attrs) {
            self.origin = origin;
        }
        let mut items = Vec::new();
        loop {
            // A comma-grouped binding's tail comes before anything new:
            // the group IS the sequence of single bindings, in order.
            if let Some(item) = self.pending_items.pop_front() {
                items.push(item);
                continue;
            }
            self.skip_inserted_terms();
            match self.tok() {
                None => break,
                Some(Tok::Term { explicit: true }) => return Err(self.empty_statement()),
                Some(tok) if tok.is_binary_only() => return Err(self.leading_operator()),
                _ => {}
            }
            items.push(self.parse_item()?);
        }
        // `[gram.item.attr.cfg]`: a node another target gates is removed
        // after parsing, before resolution (wolf-interp#174).
        items.retain(|item| crate::attrs::cfg_keeps(&item.attrs));
        let end = self.prev_span().end;
        Ok(Unit {
            inner_attrs,
            items,
            span: Span::new(start, end.max(start)),
        })
    }

    /// The leading `#![…]` group, when the file opens with one. A SECOND
    /// consecutive group is already "later than the first non-trivia
    /// construct" and is refused exactly as a buried one is (E0211).
    fn parse_inner_attributes(&mut self) -> PResult<Vec<Attribute>> {
        let mut out = Vec::new();
        loop {
            self.skip_inserted_terms();
            if !self.at(&Tok::HashBangBracket) {
                break;
            }
            if !out.is_empty() {
                return Err(self.inner_attr_misplaced());
            }
            let start = self.advance().start;
            let mut attrs = vec![self.parse_attr()?];
            while self.eat(&Tok::Comma) {
                if self.at(&Tok::RBracket) {
                    break;
                }
                attrs.push(self.parse_attr()?);
            }
            let end = self.expect(&Tok::RBracket, "gram.attr.index")?.end;
            out.push(Attribute {
                attrs,
                span: Span::new(start, end),
            });
        }
        Ok(out)
    }

    /// E0211 — `[gram.attr.index]`: "a file-wide `#![…]` attribute is legal
    /// only as the file's first non-trivia construct; anywhere else it is
    /// refused, parsed but never in force."
    fn inner_attr_misplaced(&self) -> Diag {
        Diag::new(
            diag::E_INNER_ATTR_MISPLACED,
            self.span(),
            "gram.attr.index",
            "a file-wide `#![…]` attribute speaks for the whole file, so it is legal only as \
             the file's first non-trivia construct — move it above every declaration; the \
             scoped spelling for one statement is the outer form `#[…]`",
        )
    }

    /// E0002 — `[gram.lex.newline]`: "An empty statement (a `;` with no
    /// statement before it on the same line) is an error."
    fn empty_statement(&self) -> Diag {
        Diag::new(
            diag::E_EMPTY_STATEMENT,
            self.span(),
            "gram.lex.newline",
            "an empty statement; `;` only separates statements inside a single-line block",
        )
    }

    /// E0001 — `[gram.amb.newline]`: continuation is trailing-operator style,
    /// so a statement that *begins* with a binary operator is the broken half
    /// of a line the writer meant to continue.
    fn leading_operator(&self) -> Diag {
        let found = self.tok().map_or_else(String::new, Tok::describe);
        Diag::new(
            diag::E_LEADING_OPERATOR,
            self.span(),
            "gram.amb.newline",
            format!(
                "a statement cannot begin with {found}; a terminator was inserted at the end \
                 of the previous line, so continuations put the operator there instead"
            ),
        )
    }

    fn parse_attributes(&mut self) -> PResult<Vec<Attribute>> {
        let mut out = Vec::new();
        loop {
            self.skip_inserted_terms();
            if !self.at(&Tok::HashBracket) {
                break;
            }
            let start = self.advance().start;
            let mut attrs = vec![self.parse_attr()?];
            while self.eat(&Tok::Comma) {
                if self.at(&Tok::RBracket) {
                    break;
                }
                attrs.push(self.parse_attr()?);
            }
            let end = self.expect(&Tok::RBracket, "gram.item.attr")?.end;
            out.push(Attribute {
                attrs,
                span: Span::new(start, end),
            });
        }
        Ok(out)
    }

    fn parse_attr(&mut self) -> PResult<Attr> {
        let path = self.parse_path("gram.item.attr")?;
        let start = path.span.start;
        let input = if self.at(&Tok::LParen) {
            self.advance();
            let mut args = Vec::new();
            if !self.at(&Tok::RParen) {
                loop {
                    args.push(self.parse_attr_arg()?);
                    if !self.eat(&Tok::Comma) || self.at(&Tok::RParen) {
                        break;
                    }
                }
            }
            self.expect(&Tok::RParen, "gram.item.attr")?;
            Some(AttrInput::Args(args))
        } else if self.eat(&Tok::Assign) {
            Some(AttrInput::Literal(Box::new(self.parse_literal_only()?)))
        } else {
            None
        };
        Ok(Attr {
            path,
            input,
            span: Span::new(start, self.prev_span().end),
        })
    }

    fn parse_attr_arg(&mut self) -> PResult<AttrArg> {
        // `attr_arg ::= attr | literal`; `key = "v"` is an attr with `=` input.
        if matches!(self.tok(), Some(Tok::Ident(_))) {
            Ok(AttrArg::Nested(self.parse_attr()?))
        } else {
            Ok(AttrArg::Literal(Box::new(self.parse_literal_only()?)))
        }
    }

    /// Attributes are closed and structured — not token soup
    /// (`[gram.item.attr]`), so only literals appear in their leaves.
    fn parse_literal_only(&mut self) -> PResult<Expr> {
        let anchor = "gram.item.attr";
        match self.tok() {
            Some(Tok::Int(_) | Tok::Float(_) | Tok::Char(_) | Tok::StrStart(_)) => {
                self.parse_primary()
            }
            Some(Tok::Kw("true" | "false")) => self.parse_primary(),
            Some(Tok::Minus) => {
                let start = self.advance().start;
                let operand = self.parse_literal_only()?;
                let span = Span::new(start, operand.span.end);
                Ok(Expr {
                    kind: Box::new(ExprKind::Unary {
                        op: UnOp::Neg,
                        operand,
                    }),
                    span,
                    anchor,
                })
            }
            _ => Err(self.unexpected(anchor, "a literal")),
        }
    }

    fn parse_visibility(&mut self) -> PResult<Option<Visibility>> {
        if !self.at_kw("pub") {
            return Ok(None);
        }
        let start = self.advance().start;
        let mut package_only = false;
        if self.at(&Tok::LParen) {
            self.advance();
            if !self.eat_ctx("pkg") {
                return Err(self.unexpected("gram.item.unit", "`pkg`"));
            }
            self.expect(&Tok::RParen, "gram.item.unit")?;
            package_only = true;
        }
        Ok(Some(Visibility {
            package_only,
            span: Span::new(start, self.prev_span().end),
        }))
    }

    fn at_item_start(&self) -> bool {
        match self.tok() {
            Some(Tok::HashBracket) => true,
            Some(Tok::Kw(kw)) => matches!(
                *kw,
                "pub"
                    | "fn"
                    | "let"
                    | "var"
                    | "const"
                    | "type"
                    | "struct"
                    | "enum"
                    | "trait"
                    | "impl"
                    | "use"
                    | "import"
                    | "comptime"
                    | "extern"
                    | "export"
            ),
            _ => false,
        }
    }

    fn parse_item(&mut self) -> PResult<Item> {
        let attrs = self.parse_attributes()?;
        // `#[index(n)]` on an item scopes the item's full lexical extent
        // (`[gram.attr.index]`) — same law as the statement form.
        let saved = self.origin;
        if let Some(origin) = index_origin_of(&attrs) {
            self.origin = origin;
        }
        let result = self.parse_item_inner(attrs);
        self.origin = saved;
        result
    }

    #[allow(clippy::too_many_lines)]
    fn parse_item_inner(&mut self, attrs: Vec<Attribute>) -> PResult<Item> {
        self.skip_inserted_terms();
        let start = self.span().start;
        let visibility = self.parse_visibility()?;
        if self.at(&Tok::HashBangBracket) {
            // `[gram.attr.index]`: the file-wide form is legal only as the
            // file's first non-trivia construct; below any declaration it
            // would silently change how every subscript ABOVE it reads.
            return Err(self.inner_attr_misplaced());
        }

        let (kind, anchor) = match self.tok() {
            // `extern "c" let NAME: *T` (`[abi.link.extern]`, wolf-lang#576): the
            // binding keyword after the ABI string decides the form; the
            // `var`/`const` misspellings are read too, for E0821.
            Some(Tok::Kw("extern")) if self.extern_binding_ahead() => (
                ItemKind::ExternLet(Box::new(self.parse_extern_let()?)),
                "gram.item.let",
            ),
            Some(Tok::Kw("comptime" | "extern" | "export" | "fn")) => (
                ItemKind::Fn(Box::new(self.parse_fn_decl()?)),
                "gram.item.fn",
            ),
            Some(Tok::Kw("let" | "var" | "const")) => {
                // A comma-grouped binding is the sequence of single
                // bindings: the first is this item, the rest go to the
                // pending queue the calling loop drains next.
                let mut group = self.parse_binding_group()?.into_iter();
                let first = group.next().expect("a binding group has a binder");
                for binding in group {
                    let span = binding.span;
                    self.pending_items.push_back(Item {
                        attrs: attrs.clone(),
                        visibility: visibility.clone(),
                        kind: ItemKind::Binding(Box::new(binding)),
                        span,
                        anchor: "gram.item.let",
                    });
                }
                (ItemKind::Binding(Box::new(first)), "gram.item.let")
            }
            Some(Tok::Kw("type")) => (
                ItemKind::TypeAlias(Box::new(self.parse_type_alias()?)),
                "gram.item.type",
            ),
            Some(Tok::Kw("struct")) => (
                ItemKind::Struct(Box::new(self.parse_struct_def(true)?)),
                "gram.item.type",
            ),
            Some(Tok::Kw("enum")) => (
                ItemKind::Enum(Box::new(self.parse_enum_def(true)?)),
                "gram.item.type",
            ),
            Some(Tok::Kw("trait")) => (
                ItemKind::Trait(Box::new(self.parse_trait_def()?)),
                "gram.item.trait",
            ),
            Some(Tok::Kw("impl")) => (
                ItemKind::Impl(Box::new(self.parse_impl_def()?)),
                "gram.item.trait",
            ),
            Some(Tok::Kw("use")) => (
                ItemKind::Use(Box::new(self.parse_use_decl()?)),
                "gram.item.use",
            ),
            Some(Tok::Kw("import")) => {
                self.advance();
                // `import c "header"` — `c` is contextual (`[gram.inv.ctx]`).
                if !self.eat_ctx("c") {
                    return Err(self.unexpected("gram.item.use", "`c`"));
                }
                let literal = self.parse_string_literal("gram.item.use")?;
                self.expect_term("gram.item.use")?;
                (ItemKind::ImportC(Box::new(literal)), "gram.item.use")
            }
            // `[gram.item.error]` (wolf-lang#357): `error` is CONTEXTUAL — the
            // keyword only in item position with an `IDENT` and an `=` after
            // it. Two tokens of lookahead decide, so `error(reason)`, a field
            // or a binding named `error` and `error = 1` all keep parsing as
            // the identifier they always were (`[gram.inv.ctx]`).
            Some(Tok::Ident(word))
                if word == "error"
                    && matches!(self.tok_at(1), Some(Tok::Ident(_)))
                    && self.tok_at(2) == Some(&Tok::Assign) =>
            {
                (
                    ItemKind::ErrorAlias(Box::new(self.parse_error_alias()?)),
                    "gram.item.error",
                )
            }
            // A top-level token that starts no declaration is **E0203** at
            // the token, the compiler's number (wolf-interp#175, the compiler's
            // `union` pair); a member list keeps the generic E0201.
            _ if !self.in_members && self.tok().is_some() => {
                let mut diag = self.unexpected("gram.item.unit", "a declaration");
                diag.code = diag::E_EXPECTED_DECLARATION;
                return Err(diag);
            }
            _ => return Err(self.unexpected("gram.item.unit", "an item")),
        };

        Ok(Item {
            attrs,
            visibility,
            kind,
            span: Span::new(start, self.prev_span().end),
            anchor,
        })
    }

    /// At `extern`: whether the ABI string is followed by `let`, `var` or
    /// `const` — an `extern_let_item`, not a bodyless fn. The string is
    /// skipped token by token (its interpolations nest).
    fn extern_binding_ahead(&self) -> bool {
        if !matches!(self.tok_at(1), Some(Tok::StrStart(_))) {
            return false;
        }
        let mut depth = 0usize;
        let mut offset = 1;
        while let Some(tok) = self.tok_at(offset) {
            match tok {
                Tok::StrStart(_) => depth += 1,
                Tok::StrEnd => {
                    depth -= 1;
                    if depth == 0 {
                        return matches!(
                            self.tok_at(offset + 1),
                            Some(Tok::Kw("let" | "var" | "const"))
                        );
                    }
                }
                _ => {}
            }
            offset += 1;
        }
        false
    }

    /// `extern STRING ('let'|'var'|'const') IDENT (':' type)? ('=' expr)?
    /// TERM` — the production's `let` and `: type` and no initializer are
    /// the checker's to demand (E0821), so the misuses parse.
    fn parse_extern_let(&mut self) -> PResult<ExternLet> {
        let anchor = "gram.item.let";
        let start = self.expect_kw("extern", anchor)?.start;
        let abi = self.parse_string_literal(anchor)?;
        let kind = match self.tok() {
            Some(Tok::Kw("var")) => BindingKind::Var,
            Some(Tok::Kw("const")) => BindingKind::Const,
            _ => BindingKind::Let,
        };
        let kind_span = self.advance();
        let name = self.expect_ident(anchor)?;
        let ty = if self.eat(&Tok::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let value = if self.eat(&Tok::Assign) {
            Some(self.with_struct_lit(true, Parser::parse_expr)?)
        } else {
            None
        };
        // The item runs through its line terminator — the compiler's E0821
        // span for the form inside a body (`[23,45]` on `extern "c" let X:
        // *u8\n` four spaces in; wolf 0.2.23).
        let end = match self.tok() {
            Some(Tok::Term { explicit: false }) => self.span().start + 1,
            Some(Tok::Term { explicit: true }) => self.span().end,
            _ => self.prev_span().end,
        };
        self.expect_term(anchor)?;
        Ok(ExternLet {
            abi,
            kind,
            kind_span,
            name,
            ty,
            value,
            span: Span::new(start, end),
        })
    }

    fn parse_fn_decl(&mut self) -> PResult<FnDecl> {
        let anchor = "gram.item.fn";
        let start = self.span().start;
        let mut quals = Vec::new();
        loop {
            if self.at_kw("comptime") {
                quals.push(FnQual::Comptime(self.advance()));
            } else if self.at_kw("export") {
                quals.push(FnQual::Export(self.advance()));
            } else if self.at_kw("extern") {
                let kw = self.advance();
                let abi = self.parse_string_literal(anchor)?;
                let span = Span::new(kw.start, abi.span.end);
                quals.push(FnQual::Extern { abi, span });
            } else {
                break;
            }
        }
        let is_extern = quals.iter().any(|q| matches!(q, FnQual::Extern { .. }));
        self.expect_kw("fn", anchor)?;
        let name = self.expect_ident(anchor)?;
        let generics = self.parse_generics()?;

        self.expect(&Tok::LParen, anchor)?;
        let membrane = quals.iter().any(|q| match q {
            FnQual::Export(_) => true,
            FnQual::Extern { abi, .. } => abi.as_plain_text().as_deref() == Some("c"),
            _ => false,
        });
        let (params, variadic) = self.with_struct_lit(true, |p| p.parse_params(membrane))?;
        self.expect(&Tok::RParen, anchor)?;

        let ret = if self.eat(&Tok::Arrow) {
            Some(self.parse_ret_type()?)
        } else {
            None
        };

        let body = if self.at(&Tok::LBrace) {
            // A default method's body is an ordinary body; items nested in it
            // are not trait members and still need bodies of their own.
            Some(self.with_trait_body(false, |p| p.with_struct_lit(true, Parser::parse_block))?)
        } else {
            // `[gram.item.fn]`: "Bodyless form (TERM) only under `extern`" —
            // plus trait members, which §2.6 builds out of `fn_item` and the
            // pinned corpus writes bodyless throughout (see [`CHOICES`]).
            if !is_extern && !self.in_trait_body {
                return Err(self.error(
                    diag::E_FN_NEEDS_BODY,
                    anchor,
                    "a function needs a body unless it is `extern` or a trait member",
                ));
            }
            self.expect_term(anchor)?;
            None
        };

        Ok(FnDecl {
            quals,
            name,
            generics,
            params,
            variadic,
            ret,
            body,
            span: Span::new(start, self.prev_span().end),
        })
    }

    fn parse_params(&mut self, membrane: bool) -> PResult<(Vec<Param>, Option<Span>)> {
        let anchor = "gram.item.fn";
        let mut params = Vec::new();
        if self.at(&Tok::RParen) {
            return Ok((params, None));
        }
        loop {
            self.skip_inserted_terms();
            let start = self.span().start;
            let mode = self.parse_param_mode();
            // The lexer keeps `..` and `.` for range/member syntax. Here
            // only an adjacent pair is the clause's three-byte ellipsis.
            if self.at(&Tok::DotDot) {
                let dots = self.advance();
                let contiguous = self.at(&Tok::Dot) && self.span().start == dots.end;
                let span = if contiguous {
                    Span::new(dots.start, self.advance().end)
                } else {
                    dots
                };
                if !contiguous
                    || !membrane
                    || params.is_empty()
                    || mode.is_some()
                    || !self.at(&Tok::RParen)
                {
                    return Err(Diag::new(
                        "E0822",
                        span,
                        "abi.c.variadic.syntax",
                        "`...` belongs after the last named parameter of an `extern \"c\" fn` or `export fn`",
                    ));
                }
                return Ok((params, Some(span)));
            }
            // `param ::= param_mode? IDENT ':' type | param_mode? 'self' view_set?`
            let kind = if self.at_ctx("self") {
                self.advance();
                let mut view_set = Vec::new();
                if self.at(&Tok::Dot) && self.tok_at(1) == Some(&Tok::LBrace) {
                    self.advance();
                    self.advance();
                    loop {
                        view_set.push(self.expect_ident(anchor)?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(&Tok::RBrace, anchor)?;
                }
                ParamKind::SelfParam { view_set }
            } else {
                let name = self.expect_ident(anchor)?;
                // The counter-example `fn f(x: mut int)` dies here: modes
                // precede the *name*, so `mut` after `:` is not a type.
                self.expect(&Tok::Colon, anchor)?;
                if self.at(&Tok::DotDot) {
                    return Err(self.misplaced_ellipsis());
                }
                let ty = self.parse_type()?;
                ParamKind::Named { name, ty }
            };
            params.push(Param {
                mode,
                kind,
                span: Span::new(start, self.prev_span().end),
            });
            self.skip_inserted_terms();
            if !self.eat(&Tok::Comma) {
                if self.at(&Tok::DotDot) {
                    return Err(self.misplaced_ellipsis());
                }
                break;
            }
            self.skip_inserted_terms();
            if self.at(&Tok::RParen) {
                break;
            }
        }
        Ok((params, None))
    }

    fn misplaced_ellipsis(&mut self) -> Diag {
        let first = self.advance();
        let end = if self.at(&Tok::Dot) && self.span().start == first.end {
            self.advance().end
        } else {
            first.end
        };
        Diag::new(
            "E0822",
            Span::new(first.start, end),
            "abi.c.variadic.syntax",
            "`...` belongs after the last named parameter of an `extern \"c\" fn` or `export fn`",
        )
    }

    fn parse_param_mode(&mut self) -> Option<ParamMode> {
        if self.eat_kw("mut") {
            Some(ParamMode::Mut)
        } else if self.eat_kw("take") {
            Some(ParamMode::Take)
        } else {
            None
        }
    }

    fn parse_generics(&mut self) -> PResult<Vec<GenericParam>> {
        let anchor = "gram.item.fn";
        if !self.at(&Tok::LBracket) {
            return Ok(Vec::new());
        }
        self.advance();
        let mut out = Vec::new();
        loop {
            self.skip_inserted_terms();
            if self.at(&Tok::RBracket) {
                break;
            }
            let name = self.expect_ident(anchor)?;
            let start = name.span.start;
            let bound = if self.eat(&Tok::Colon) {
                if self.at_kw("type") {
                    Some(Bound::TypeOfTypes(self.advance()))
                } else {
                    let mut paths = vec![self.parse_path(anchor)?];
                    while self.eat(&Tok::Plus) {
                        paths.push(self.parse_path(anchor)?);
                    }
                    Some(Bound::Paths(paths))
                }
            } else {
                None
            };
            out.push(GenericParam {
                name,
                bound,
                span: Span::new(start, self.prev_span().end),
            });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RBracket, anchor)?;
        Ok(out)
    }

    /// `let_item ::= 'let' binder (',' binder)* TERM` — comma-grouped binders
    /// under one keyword (`[gram.item.let]`), each binder a complete
    /// `pattern (':' type)? '=' expr`. Unambiguous by construction: every
    /// binder has its own `=`, call arguments are bracketed, and wolf has no
    /// unparenthesized tuple expressions, so a comma at statement depth can
    /// only begin the next binder. The returned sequence IS the semantics:
    /// single bindings, left to right (a later binder may read an earlier
    /// one) — the callers flatten it into consecutive statements/items.
    /// `const_item` keeps its single-IDENT production.
    fn parse_binding_group(&mut self) -> PResult<Vec<Binding>> {
        let anchor = "gram.item.let";
        let group_start = self.span().start;
        let kind = if self.eat_kw("let") {
            BindingKind::Let
        } else if self.eat_kw("var") {
            BindingKind::Var
        } else {
            self.expect_kw("const", anchor)?;
            BindingKind::Const
        };
        let mut out: Vec<Binding> = Vec::new();
        loop {
            let start = if out.is_empty() {
                group_start
            } else {
                self.span().start
            };
            // `const_item` binds an IDENT, not a pattern.
            let pattern = if kind == BindingKind::Const {
                let name = self.expect_ident(anchor)?;
                let span = name.span;
                Pattern {
                    kind: Box::new(PatKind::Binding(name)),
                    span,
                    anchor: "gram.pat",
                }
            } else {
                self.parse_pattern()?
            };
            let ty = if self.eat(&Tok::Colon) {
                Some(self.parse_type()?)
            } else {
                None
            };
            // the comma-group refusals, by name: a binder without an initializer —
            // `var i, c` / `var i: int, c: int` / one initializer for
            // several names, `var i, c = 0` — and Python's bare-tuple
            // `let a, b = 1, 2` all stop HERE, at a binder that is not
            // followed by its own `=`. Bindings always initialize.
            if !self.at(&Tok::Assign)
                && matches!(self.tok(), None | Some(Tok::Comma | Tok::Term { .. }))
            {
                return Err(self.error(
                    diag::E_UNEXPECTED_TOKEN,
                    anchor,
                    "this binder has no initializer — bindings always initialize, and each \
                     binder in a group carries its own `=` (D63). One value into several names \
                     is `(i, c) = (0, 0)` (a tuple pattern destructures); several values are \
                     `i = 0, c = 0` (one `=` per binder). Python's bare `a, b = 1, 2` is not \
                     adopted",
                ));
            }
            self.expect(&Tok::Assign, anchor)?;
            let value = self.with_struct_lit(true, Parser::parse_expr)?;
            out.push(Binding {
                kind,
                pattern,
                ty,
                value,
                span: Span::new(start, self.prev_span().end),
            });
            if kind != BindingKind::Const && self.eat(&Tok::Comma) {
                continue;
            }
            break;
        }
        self.expect_term(anchor)?;
        // The single-binding span always reached through the terminator; the
        // group's LAST binder keeps that shape (earlier binders end at their
        // own initializer — the comma is the group's, not the binder's).
        if let Some(last) = out.last_mut() {
            last.span = Span::new(last.span.start, self.prev_span().end);
        }
        Ok(out)
    }

    fn parse_type_alias(&mut self) -> PResult<TypeAlias> {
        let anchor = "gram.item.type";
        let start = self.expect_kw("type", anchor)?.start;
        let name = self.expect_ident(anchor)?;
        let generics = self.parse_generics()?;
        self.expect(&Tok::Assign, anchor)?;
        let def = if self.at_kw("struct") {
            TypeDef::Struct(Box::new(self.parse_struct_def(false)?))
        } else if self.at_kw("enum") {
            TypeDef::Enum(Box::new(self.parse_enum_def(false)?))
        } else {
            TypeDef::Alias(self.parse_type()?)
        };
        // `type_item ::= … TERM?` — the terminator is optional here because the
        // struct/enum forms end in `}`.
        if matches!(self.tok(), Some(Tok::Term { .. })) {
            self.pos += 1;
        }
        Ok(TypeAlias {
            name,
            generics,
            def,
            span: Span::new(start, self.prev_span().end),
        })
    }

    /// `error_item ::= 'error' IDENT '=' error_row TERM?` — `[gram.item.error]`
    /// (wolf-lang#357, wolf-lang#36; wolf-interp#106).
    ///
    /// The right-hand side is exactly `error_row`, so an alias composes by
    /// naming another alias in an entry; the checker flattens at use
    /// (`[gram.type.row.flatten]`, `sema::expand_error_aliases`). The open
    /// marker is refused HERE, E0201 at the `..`: an alias is a closed set
    /// of tags by definition, and "these tags and any others" is not a set a
    /// name can stand for (`rows/negative/error_alias_open.lu`).
    fn parse_error_alias(&mut self) -> PResult<ErrorAliasDef> {
        let anchor = "gram.item.error";
        let start = self.span().start;
        if !self.eat_ctx("error") {
            return Err(self.unexpected(anchor, "`error`"));
        }
        let name = self.expect_ident(anchor)?;
        self.expect(&Tok::Assign, anchor)?;
        let row = self.parse_error_row()?;
        if let Some(open_at) = row.open_at {
            return Err(Diag::new(
                diag::E_UNEXPECTED_TOKEN,
                open_at,
                anchor,
                format!(
                    "expected a tag, found `..`: an error-set alias names a closed set of tags, \
                     and `{}` cannot stand for \"these tags and any others\" — write the open \
                     row at each use, with no name (`[gram.item.error]`)",
                    name.name
                ),
            ));
        }
        if matches!(self.tok(), Some(Tok::Term { .. })) {
            self.pos += 1;
        }
        Ok(ErrorAliasDef {
            name,
            row,
            span: Span::new(start, self.prev_span().end),
        })
    }

    fn parse_struct_def(&mut self, named: bool) -> PResult<StructDef> {
        let anchor = "gram.item.type";
        let start = self.expect_kw("struct", anchor)?.start;
        let name = if named {
            Some(self.expect_ident(anchor)?)
        } else {
            None
        };
        let generics = if named {
            self.parse_generics()?
        } else {
            Vec::new()
        };
        self.expect(&Tok::LBrace, anchor)?;
        let mut fields = Vec::new();
        loop {
            self.skip_terms();
            if self.at(&Tok::RBrace) || self.tok().is_none() {
                break;
            }
            let attrs = self.parse_attributes()?;
            self.skip_terms();
            let field_start = self.span().start;
            let visibility = self.parse_visibility()?;
            let fname = self.expect_ident(anchor)?;
            self.expect(&Tok::Colon, anchor)?;
            let ty = self.with_struct_lit(true, Parser::parse_type)?;
            fields.push(Field {
                attrs,
                visibility,
                name: fname,
                ty,
                span: Span::new(field_start, self.prev_span().end),
            });
            // `field ::= … ','?` — fields are newline-separated declarations,
            // so the comma is optional and a terminator does the same work.
            self.eat(&Tok::Comma);
        }
        let end = self.expect(&Tok::RBrace, anchor)?.end;
        // `[gram.item.attr.cfg]` gates a field as it does an item.
        fields.retain(|field| crate::attrs::cfg_keeps(&field.attrs));
        Ok(StructDef {
            name,
            generics,
            fields,
            span: Span::new(start, end),
        })
    }

    fn parse_enum_def(&mut self, named: bool) -> PResult<EnumDef> {
        let anchor = "gram.item.type";
        let start = self.expect_kw("enum", anchor)?.start;
        let name = if named {
            Some(self.expect_ident(anchor)?)
        } else {
            None
        };
        let generics = if named {
            self.parse_generics()?
        } else {
            Vec::new()
        };
        self.expect(&Tok::LBrace, anchor)?;
        let mut variants = Vec::new();
        loop {
            self.skip_terms();
            if self.at(&Tok::RBrace) || self.tok().is_none() {
                break;
            }
            let vname = self.expect_ident(anchor)?;
            let vstart = vname.span.start;
            let mut payload = Vec::new();
            if self.eat(&Tok::LParen) {
                loop {
                    payload.push(self.with_struct_lit(true, Parser::parse_type)?);
                    if !self.eat(&Tok::Comma) || self.at(&Tok::RParen) {
                        break;
                    }
                }
                self.expect(&Tok::RParen, anchor)?;
            }
            variants.push(Variant {
                name: vname,
                payload,
                span: Span::new(vstart, self.prev_span().end),
            });
            self.skip_terms();
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.skip_terms();
        let end = self.expect(&Tok::RBrace, anchor)?.end;
        Ok(EnumDef {
            name,
            generics,
            variants,
            span: Span::new(start, end),
        })
    }

    fn parse_trait_def(&mut self) -> PResult<TraitDef> {
        let anchor = "gram.item.trait";
        let start = self.expect_kw("trait", anchor)?.start;
        let name = self.expect_ident(anchor)?;
        let generics = self.parse_generics()?;
        // `trait_item ::= 'trait' IDENT generics? ('{' trait_member* '}' |
        // '=' bound TERM?)` — the `=` form is the alias bound (wolf-lang#328,
        // `[type.trait.op.alias]`): `trait Num = Add + Sub + … + Ord`
        // declares no members. Its TERM is optional exactly as a type
        // alias's is (`type_item ::= … TERM?`).
        if self.eat(&Tok::Assign) {
            let mut paths = vec![self.parse_path(anchor)?];
            while self.eat(&Tok::Plus) {
                paths.push(self.parse_path(anchor)?);
            }
            let end = self.prev_span().end;
            if matches!(self.tok(), Some(Tok::Term { .. })) {
                self.pos += 1;
            }
            return Ok(TraitDef {
                name,
                generics,
                members: Vec::new(),
                alias: Some(Bound::Paths(paths)),
                span: Span::new(start, end),
            });
        }
        self.expect(&Tok::LBrace, anchor)?;
        // Trait members may be bodyless — see [`CHOICES`] under `gram.item.fn`.
        let members = self.with_trait_body(true, Parser::parse_members)?;
        let end = self.expect(&Tok::RBrace, anchor)?.end;
        Ok(TraitDef {
            name,
            generics,
            members,
            alias: None,
            span: Span::new(start, end),
        })
    }

    fn parse_impl_def(&mut self) -> PResult<ImplDef> {
        let anchor = "gram.item.trait";
        let start = self.expect_kw("impl", anchor)?.start;
        let generics = self.parse_generics()?;
        // The impl subject is a *type* (`impl[T] List[T] { … }`); with `for`,
        // the first type is the trait applied to its arguments.
        let first = self.with_struct_lit(false, Parser::parse_type)?;
        let subject = if self.eat_kw("for") {
            Some(self.with_struct_lit(false, Parser::parse_type)?)
        } else {
            None
        };
        self.expect(&Tok::LBrace, anchor)?;
        // An `impl` member is a definition: bodies are required there.
        let members = self.with_trait_body(false, Parser::parse_members)?;
        let end = self.expect(&Tok::RBrace, anchor)?.end;
        Ok(ImplDef {
            generics,
            trait_or_subject: first,
            subject,
            members,
            span: Span::new(start, end),
        })
    }

    /// `trait_member`/`impl_member ::= fn_item | type_item | const_item`.
    fn parse_members(&mut self) -> PResult<Vec<Item>> {
        let outer = std::mem::replace(&mut self.in_members, true);
        let members = self.parse_members_inner();
        self.in_members = outer;
        members
    }

    fn parse_members_inner(&mut self) -> PResult<Vec<Item>> {
        let mut members = Vec::new();
        loop {
            // The tail of a comma-grouped binding, in order.
            if let Some(item) = self.pending_items.pop_front() {
                members.push(item);
                continue;
            }
            self.skip_terms();
            if self.at(&Tok::RBrace) || self.tok().is_none() {
                break;
            }
            members.push(self.parse_item()?);
        }
        members.retain(|member| crate::attrs::cfg_keeps(&member.attrs));
        Ok(members)
    }

    fn parse_use_decl(&mut self) -> PResult<UseDecl> {
        let anchor = "gram.item.use";
        let start = self.expect_kw("use", anchor)?.start;
        // `use path ('.' '{' IDENT,* '}')? ('as' IDENT)? TERM`
        let mut segments = vec![self.expect_ident(anchor)?];
        let mut list = Vec::new();
        loop {
            if !self.at(&Tok::Dot) {
                break;
            }
            if self.tok_at(1) == Some(&Tok::LBrace) {
                self.advance();
                self.advance();
                loop {
                    self.skip_inserted_terms();
                    list.push(self.expect_ident(anchor)?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                    self.skip_inserted_terms();
                    if self.at(&Tok::RBrace) {
                        break;
                    }
                }
                self.expect(&Tok::RBrace, anchor)?;
                break;
            }
            self.advance();
            segments.push(self.expect_ident(anchor)?);
        }
        let alias = if self.eat_kw("as") {
            Some(self.expect_ident(anchor)?)
        } else {
            None
        };
        self.expect_term(anchor)?;
        let path_span = Span::new(
            segments[0].span.start,
            segments.last().map_or(start, |s| s.span.end),
        );
        Ok(UseDecl {
            path: Path {
                segments,
                span: path_span,
            },
            list,
            alias,
            span: Span::new(start, self.prev_span().end),
        })
    }

    fn parse_path(&mut self, anchor: &'static str) -> PResult<Path> {
        let first = self.expect_ident(anchor)?;
        let start = first.span.start;
        let mut segments = vec![first];
        while self.at(&Tok::Dot) && matches!(self.tok_at(1), Some(Tok::Ident(_))) {
            self.advance();
            segments.push(self.expect_ident(anchor)?);
        }
        let end = segments.last().map_or(start, |s| s.span.end);
        Ok(Path {
            segments,
            span: Span::new(start, end),
        })
    }

    // -- types -------------------------------------------------------------

    fn parse_ret_type(&mut self) -> PResult<RetType> {
        let ty = self.parse_type()?;
        let start = ty.span.start;
        // `ret_type ::= type ('!' (error_row | path))?` — `-> int ! {Failed,
        // Slow}`, or the bare spelling `-> int ! IoErrors` (`[gram.item.error]`).
        // `-> !int` is the other shape entirely: `type ::= '!' type`.
        let row = if self.at(&Tok::Bang) {
            self.advance();
            Some(self.parse_row_or_bare_path()?)
        } else {
            None
        };
        Ok(RetType {
            ty,
            row,
            span: Span::new(start, self.prev_span().end),
        })
    }

    /// A postfix row position admits a bare `path` (`[gram.item.error]`,
    /// wolf-lang#357): `! IoErrors` is `! {IoErrors}`, the same one-entry row with
    /// the braces off. A path there that names no alias is one tag, exactly
    /// as `{tag}` is — resolution decides, the same way in both spellings.
    fn parse_row_or_bare_path(&mut self) -> PResult<ErrorRow> {
        if self.at(&Tok::LBrace) {
            return self.parse_error_row();
        }
        if !matches!(self.tok(), Some(Tok::Ident(_))) {
            return Err(self.unexpected("gram.type.row", "an error row, `{…}`, or an alias name"));
        }
        let path = self.parse_path("gram.item.error")?;
        let span = path.span;
        Ok(ErrorRow {
            entries: vec![RowEntry {
                path,
                payload: Vec::new(),
                span,
            }],
            open: false,
            open_at: None,
            bare: true,
            span,
        })
    }

    fn parse_error_row(&mut self) -> PResult<ErrorRow> {
        let anchor = "gram.type.row";
        let start = self.expect(&Tok::LBrace, anchor)?.start;
        let mut entries = Vec::new();
        let mut open = false;
        let mut open_at = None;
        loop {
            self.skip_inserted_terms();
            if self.at(&Tok::RBrace) {
                break;
            }
            if self.at(&Tok::DotDot) {
                open_at = Some(self.span());
                self.advance();
                open = true;
                self.eat(&Tok::Comma);
                break;
            }
            // A declaration keyword where a tag should start ends the row:
            // the `{` was never closed — `-> int ! {` meant as "fallible,
            // then the body". E0202 at the `{`, which starts before the
            // keyword (`[proto.record.first]`; wolf-interp#175).
            if matches!(
                self.tok(),
                Some(Tok::Kw(
                    "fn" | "let"
                        | "var"
                        | "const"
                        | "struct"
                        | "enum"
                        | "type"
                        | "trait"
                        | "impl"
                        | "use"
                        | "import"
                        | "pub"
                        | "extern"
                        | "export"
                        | "comptime"
                ))
            ) {
                return Err(Diag::new(
                    diag::E_UNEXPECTED_EOF,
                    Span::new(start, start + 1),
                    anchor,
                    "this error row's `{` is never closed: a declaration keyword cannot name \
                     a tag. A fallible function's row comes before its body — \
                     `-> int ! {e} {` — or is left to inference with `-> !int {`",
                ));
            }
            let path = self.parse_path(anchor)?;
            let estart = path.span.start;
            let mut payload = Vec::new();
            if self.eat(&Tok::LParen) {
                loop {
                    payload.push(self.parse_type()?);
                    if !self.eat(&Tok::Comma) || self.at(&Tok::RParen) {
                        break;
                    }
                }
                self.expect(&Tok::RParen, anchor)?;
            }
            entries.push(RowEntry {
                path,
                payload,
                span: Span::new(estart, self.prev_span().end),
            });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.skip_inserted_terms();
        let end = self.expect(&Tok::RBrace, anchor)?.end;
        Ok(ErrorRow {
            entries,
            open,
            open_at,
            bare: false,
            span: Span::new(start, end),
        })
    }

    fn prefix_type_kw(&self) -> Option<PrefixTypeKw> {
        match self.tok() {
            Some(Tok::Kw("shared")) => Some(PrefixTypeKw::Shared),
            Some(Tok::Kw("handle")) => Some(PrefixTypeKw::Handle),
            Some(Tok::Kw("weak")) => Some(PrefixTypeKw::Weak),
            Some(Tok::Kw("distinct")) => Some(PrefixTypeKw::Distinct),
            _ => None,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn parse_type(&mut self) -> PResult<Type> {
        self.nested(Self::parse_type_inner)
    }

    fn parse_type_inner(&mut self) -> PResult<Type> {
        let anchor = "gram.type";
        let start = self.span().start;

        if let Some(kw) = self.prefix_type_kw() {
            self.advance();
            let ty = self.parse_type()?;
            let span = Span::new(start, ty.span.end);
            return Ok(Type {
                kind: Box::new(TypeKind::Prefixed { kw, ty }),
                span,
                anchor: "gram.type",
            });
        }

        let kind = match self.tok() {
            // `'!' type` — the error-union constructor. `[gram.amb.bang]`: in
            // *type* position `!` never means "not".
            Some(Tok::Bang) => {
                self.advance();
                TypeKind::ErrorUnion(self.parse_type()?)
            }
            Some(Tok::Star) => {
                self.advance();
                TypeKind::RawPointer(self.parse_type()?)
            }
            Some(Tok::Kw("dyn")) => {
                self.advance();
                TypeKind::Dyn(self.parse_path(anchor)?)
            }
            Some(Tok::Kw("type")) => {
                self.advance();
                TypeKind::TypeOfTypes
            }
            Some(Tok::Kw("region")) => {
                self.advance();
                TypeKind::Region
            }
            Some(Tok::Kw("fn")) => {
                self.advance();
                self.expect(&Tok::LParen, anchor)?;
                let mut params = Vec::new();
                if !self.at(&Tok::RParen) {
                    loop {
                        params.push(self.parse_type()?);
                        if !self.eat(&Tok::Comma) || self.at(&Tok::RParen) {
                            break;
                        }
                    }
                }
                self.expect(&Tok::RParen, anchor)?;
                let ret = if self.eat(&Tok::Arrow) {
                    Some(self.parse_ret_type()?)
                } else {
                    None
                };
                TypeKind::Fn { params, ret }
            }
            Some(Tok::LParen) => {
                self.advance();
                let mut types = Vec::new();
                if !self.at(&Tok::RParen) {
                    loop {
                        types.push(self.parse_type()?);
                        if !self.eat(&Tok::Comma) || self.at(&Tok::RParen) {
                            break;
                        }
                    }
                }
                self.expect(&Tok::RParen, anchor)?;
                TypeKind::Tuple(types)
            }
            Some(Tok::Ident(_)) => {
                let path = self.parse_path(anchor)?;
                let args = if self.at(&Tok::LBracket) {
                    self.parse_type_args()?
                } else {
                    Vec::new()
                };
                TypeKind::Path { path, args }
            }
            _ => return Err(self.expected_type(anchor)),
        };

        let mut ty = Type {
            kind: Box::new(kind),
            span: Span::new(start, self.prev_span().end),
            anchor: "gram.type",
        };
        // `type ::= type '!' error_row` — the postfix row, first-class in
        // every type position since the grammar (wolf-lang#3). Two-token
        // lookahead keeps `!` unambiguous: only `! {` continues a type —
        // `!=` lexes as one token, and a bare `!` after a type is the next
        // construct's business (`[gram.amb.bang]`).
        // wolf-lang#357 (`[gram.item.error]`): `! IDENT` continues a type too — the
        // bare spelling of a one-entry row. `!=` still lexes as one token
        // and a bare `!` after a type is still the next construct's.
        while self.at(&Tok::Bang)
            && (self.tok_at(1) == Some(&Tok::LBrace)
                || matches!(self.tok_at(1), Some(Tok::Ident(_))))
        {
            self.advance();
            let row = self.parse_row_or_bare_path()?;
            ty = Type {
                span: Span::new(start, self.prev_span().end),
                kind: Box::new(TypeKind::Fallible { ty, row }),
                anchor: "gram.type",
            };
        }
        Ok(ty)
    }

    /// `type_args ::= '[' type_arg (',' type_arg)* ','? ']'` where
    /// `type_arg ::= type | expr` — const generics are disambiguated in sema,
    /// so the parse only has to decide which production *reads*.
    fn parse_type_args(&mut self) -> PResult<Vec<TypeArg>> {
        let anchor = "gram.type";
        self.expect(&Tok::LBracket, anchor)?;
        let mut args = Vec::new();
        self.with_struct_lit(true, |p| -> PResult<()> {
            loop {
                p.skip_inserted_terms();
                if p.at(&Tok::RBracket) {
                    break;
                }
                // A literal, or *any* argument carrying a binary arithmetic
                // operator, is a const generic; anything else reads as a type.
                if matches!(
                    p.tok(),
                    Some(
                        Tok::Int(_)
                            | Tok::Float(_)
                            | Tok::Char(_)
                            | Tok::StrStart(_)
                            | Tok::Kw("true" | "false")
                    )
                ) || p.type_arg_is_const_expr()
                {
                    args.push(TypeArg::Expr(Box::new(p.parse_expr()?)));
                } else {
                    args.push(TypeArg::Type(p.parse_type()?));
                }
                if !p.eat(&Tok::Comma) {
                    break;
                }
            }
            Ok(())
        })?;
        self.expect(&Tok::RBracket, anchor)?;
        Ok(args)
    }

    /// Does the type argument starting here read as a const-generic
    /// **expression** rather than as a type?
    ///
    /// `[gram.type]` writes `type_arg ::= type | expr` and adds "const
    /// generics; disambiguated in sema" — so the parser's whole job is deciding
    /// which production *reads*, and a leading literal is not enough:
    /// `corpus/comptime/norm_linear.lu` writes `Buf[N + 1]`, whose first token
    /// is an identifier and whose second is an operator no type production has.
    ///
    /// The decision is a bounded scan to this argument's end — the `,` or `]`
    /// at bracket depth zero — looking for a **binary** arithmetic operator. It
    /// is binary exactly when the token before it could end an operand, which
    /// is what keeps `Foo[*u8]`'s prefix `*` a raw-pointer type and makes
    /// `Buf[N *2]`'s a multiplication. No backtracking: `4d9ed236`'s parser has none
    /// and this does not introduce any.
    fn type_arg_is_const_expr(&self) -> bool {
        let mut depth = 0i32;
        let mut offset = 0usize;
        // Whether the previous token can end an operand, so the next operator
        // is binary rather than prefix.
        let mut operand = false;
        loop {
            let Some(tok) = self.tok_at(offset) else {
                return false;
            };
            match tok {
                Tok::LBracket | Tok::LParen | Tok::LBrace => {
                    depth += 1;
                    operand = false;
                }
                Tok::RParen | Tok::RBrace => {
                    depth -= 1;
                    operand = true;
                }
                Tok::RBracket => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                    operand = true;
                }
                Tok::Comma if depth == 0 => return false,
                Tok::Ident(_) | Tok::Int(_) | Tok::Float(_) => operand = true,
                Tok::Plus | Tok::Minus | Tok::Star | Tok::Slash | Tok::Percent => {
                    if depth == 0 && operand {
                        return true;
                    }
                    operand = false;
                }
                _ => operand = false,
            }
            offset += 1;
            // A type argument is short; a runaway scan means the token stream
            // ended without a closing bracket, which the caller reports.
            if offset > self.tokens.len() {
                return false;
            }
        }
    }

    // -- patterns ----------------------------------------------------------

    /// `pattern ::= closed_pattern ('|' closed_pattern)*` (`[gram.pat]`).
    fn parse_pattern(&mut self) -> PResult<Pattern> {
        let first = self.parse_closed_pattern()?;
        if !self.at(&Tok::Pipe) {
            return Ok(first);
        }
        let start = first.span.start;
        let mut alts = vec![first];
        while self.eat(&Tok::Pipe) {
            alts.push(self.parse_closed_pattern()?);
        }
        let end = self.prev_span().end;
        Ok(Pattern {
            kind: Box::new(PatKind::Or(alts)),
            span: Span::new(start, end),
            anchor: "gram.pat",
        })
    }

    /// A pattern with no top-level `|` — what every position followed by a `|`
    /// delimiter takes, so the or-bar and the closing delimiter stay
    /// unambiguous (`[gram.pat]`).
    fn parse_closed_pattern(&mut self) -> PResult<Pattern> {
        self.nested(Self::parse_closed_pattern_inner)
    }

    fn parse_closed_pattern_inner(&mut self) -> PResult<Pattern> {
        let anchor = "gram.pat";
        let start = self.span().start;
        let kind = match self.tok() {
            Some(Tok::Underscore) => {
                self.advance();
                PatKind::Wildcard
            }
            Some(
                Tok::Int(_)
                | Tok::Float(_)
                | Tok::Char(_)
                | Tok::StrStart(_)
                | Tok::Kw("true" | "false"),
            ) => {
                let lo = self.parse_primary()?;
                self.literal_or_range(lo)?
            }
            // `[gram.pat.lit]` (wolf-lang#1058): a literal pattern carries no
            // sign — `literal`'s INT has none — so `-1` in pattern position is
            // refused by name at the signed literal, the compiler's E0207 and
            // its words. This machine read it as the negated literal and ran
            // it (`-1` over an `i8` holding -1 matched).
            Some(Tok::Minus) => return Err(self.signed_literal_pattern()),
            // `..hi` and `lo..` are the slice spellings of
            // `[gram.expr.primary]`, not patterns — the leading form reaches
            // pattern position only as a mistake, and the refusal must say
            // the word "range", which is the papercut `[gram.pat.range]`
            // was written to close. (The missing-high-end half is in
            // `literal_or_range`.)
            Some(Tok::DotDot | Tok::DotDotEq) => {
                return Err(self.error(
                    diag::E_UNEXPECTED_TOKEN,
                    "gram.pat.range",
                    format!(
                        "an open range is not a pattern — a range pattern has a literal at \
                         both ends, `lo..hi` or `lo..=hi`; {RANGE_IS_A_SLICE}"
                    ),
                ));
            }
            Some(Tok::LParen) => {
                self.advance();
                let mut items = Vec::new();
                let mut comma_at = None;
                if !self.at(&Tok::RParen) {
                    loop {
                        items.push(self.parse_pattern()?);
                        let iend = self.prev_span().end;
                        if !self.eat(&Tok::Comma) {
                            comma_at = Some(iend);
                            break;
                        }
                        if self.at(&Tok::RParen) {
                            break;
                        }
                    }
                }
                self.expect_list_close(
                    &Tok::RParen,
                    anchor,
                    "the members of a tuple pattern",
                    comma_at,
                )?;
                PatKind::Tuple(items)
            }
            Some(Tok::Ident(_)) => {
                let path = self.parse_path(anchor)?;
                if self.at(&Tok::LBrace) {
                    // `path '{' field_pat (',' field_pat)* ','? '..'? '}'`
                    // (`[gram.pat.struct]`, s129/#179). `{` was never valid
                    // after a path in pattern position before, so the branch
                    // is unambiguous. `..` must be last; whether the field
                    // SET matches the struct (unknown/duplicate/missing/
                    // empty) is the resolve tier's question, not this one's —
                    // the counterparty parses those shapes too and refuses
                    // them with E0403/E0814.
                    return self.parse_struct_pattern(path, start);
                }
                if self.at(&Tok::LParen) {
                    self.advance();
                    let mut fields = Vec::new();
                    let mut comma_at = None;
                    if !self.at(&Tok::RParen) {
                        loop {
                            fields.push(self.parse_pattern()?);
                            let fend = self.prev_span().end;
                            if !self.eat(&Tok::Comma) {
                                comma_at = Some(fend);
                                break;
                            }
                            if self.at(&Tok::RParen) {
                                break;
                            }
                        }
                    }
                    self.expect_list_close(
                        &Tok::RParen,
                        anchor,
                        "the members of a tuple-struct pattern",
                        comma_at,
                    )?;
                    PatKind::Variant { path, fields }
                } else if path.is_single() && self.at(&Tok::At) {
                    self.advance();
                    let inner = self.parse_closed_pattern()?;
                    PatKind::At {
                        name: path.segments.into_iter().next().expect("single"),
                        pattern: inner,
                    }
                } else if path.is_single() {
                    PatKind::Binding(path.segments.into_iter().next().expect("single"))
                } else {
                    // `[gram.pat.nullary]` (wolf-lang#358, wolf-lang#162): a bare
                    // dotted path is a pattern — a payload-less enum variant
                    // or row tag. Until the v0.2.14 pin the grammar had no
                    // bare `path` production and this parser answered E0201
                    // here, identically to the compiler; the clause gave
                    // `match` over a closed set of names its spelling.
                    PatKind::Path(path)
                }
            }
            _ => return Err(self.expected_pattern(anchor)),
        };
        Ok(Pattern {
            kind: Box::new(kind),
            span: Span::new(start, self.prev_span().end),
            anchor,
        })
    }

    /// `closed_pattern ::= … | literal ('..' | '..=') literal`
    /// (`[gram.pat.range]`, s147/#287).
    ///
    /// Called with the literal already parsed: a `..` or `..=` next makes the
    /// pattern a range and takes a second literal; anything else leaves the
    /// literal pattern exactly as it was. `parse_primary` stops at the
    /// literal, so the cursor sits on the operator and no lookahead is needed.
    ///
    /// A non-literal after the operator is E0201 at the token that should
    /// have closed the range — which is how `10.. =>` is refused, the open
    /// form the book's chapter 3 tripped over.
    fn literal_or_range(&mut self, lo: Expr) -> PResult<PatKind> {
        if !(self.at(&Tok::DotDot) || self.at(&Tok::DotDotEq)) {
            return Ok(PatKind::Literal(Box::new(lo)));
        }
        let inclusive = self.at(&Tok::DotDotEq);
        self.advance();
        let hi = match self.tok() {
            Some(
                Tok::Int(_)
                | Tok::Float(_)
                | Tok::Char(_)
                | Tok::StrStart(_)
                | Tok::Kw("true" | "false"),
            ) => self.parse_primary()?,
            // A range's high end is a literal pattern too (`[gram.pat.lit]`).
            Some(Tok::Minus) => return Err(self.signed_literal_pattern()),
            _ => {
                return Err(self.error(
                    diag::E_UNEXPECTED_TOKEN,
                    "gram.pat.range",
                    format!(
                        "expected a literal to close the range pattern — a range pattern is \
                         `lo..hi` or `lo..=hi` with a literal at both ends (an integer or a \
                         `char`); {RANGE_IS_A_SLICE}"
                    ),
                ));
            }
        };
        Ok(PatKind::Range {
            lo: Box::new(lo),
            hi: Box::new(hi),
            inclusive,
        })
    }

    /// The body of a struct pattern, after its path (`[gram.pat.struct]`).
    fn parse_struct_pattern(&mut self, path: Path, start: usize) -> PResult<Pattern> {
        let anchor = "gram.pat.struct";
        self.expect(&Tok::LBrace, anchor)?;
        let mut fields = Vec::new();
        let mut rest = false;
        let mut comma_at = None;
        loop {
            if self.at(&Tok::RBrace) {
                break;
            }
            if self.at(&Tok::DotDot) {
                // A trailing `..` ignores every field the pattern does not
                // name. It must be last: the production is `','? '..'? '}'`,
                // so nothing follows it but the brace.
                self.advance();
                rest = true;
                break;
            }
            let name = self.expect_ident(anchor)?;
            let pattern = if self.eat(&Tok::Colon) {
                Some(self.parse_pattern()?)
            } else {
                None
            };
            let span_end = self.prev_span().end;
            let span_start = name.span.start;
            fields.push(FieldPat {
                name,
                pattern,
                span: Span::new(span_start, span_end),
            });
            if !self.eat(&Tok::Comma) {
                comma_at = Some(span_end);
                break;
            }
        }
        self.expect_list_close(
            &Tok::RBrace,
            anchor,
            "the members of a struct pattern",
            comma_at,
        )?;
        Ok(Pattern {
            kind: Box::new(PatKind::Struct { path, fields, rest }),
            span: Span::new(start, self.prev_span().end),
            anchor,
        })
    }

    // -- blocks & statements ----------------------------------------------

    fn parse_block(&mut self) -> PResult<Block> {
        self.nested(Self::parse_block_inner)
    }

    fn parse_block_inner(&mut self) -> PResult<Block> {
        let anchor = "gram.expr.block";
        let start = self.expect(&Tok::LBrace, anchor)?.start;
        let mut stmts: Vec<Stmt> = Vec::new();
        let mut tail: Option<Box<Expr>> = None;

        loop {
            // The tail of a comma-grouped binding: the sequence of
            // single bindings, drained in order before anything new.
            if let Some(stmt) = self.pending_stmts.pop_front() {
                stmts.push(stmt);
                continue;
            }
            self.skip_inserted_terms();
            match self.tok() {
                None => break,
                Some(Tok::RBrace) => break,
                Some(Tok::Term { explicit: true }) => return Err(self.empty_statement()),
                Some(tok) if tok.is_binary_only() => return Err(self.leading_operator()),
                _ => {}
            }
            let stmt = self.parse_stmt()?;
            stmts.push(stmt);
        }

        // Go's rule 2 makes the terminator before `}` optional, so a trailing
        // expression statement *is* the block's value — the shape every corpus
        // function ends with (`tally`, `sum`, `0`).
        if stmts
            .last()
            .is_some_and(|last| matches!(last.kind, StmtKind::Expr(_)) && last.attrs.is_empty())
        {
            let Some(Stmt {
                kind: StmtKind::Expr(expr),
                ..
            }) = stmts.pop()
            else {
                unreachable!("just matched")
            };
            tail = Some(Box::new(expr));
        }
        // `[gram.item.attr.cfg]` (wolf-interp#174): a statement another
        // target gates is removed after the tail is decided — an attributed
        // statement is never a block's value, so dropping one never makes
        // the statement before it the tail.
        stmts.retain(|stmt| {
            crate::attrs::cfg_keeps(&stmt.attrs)
                && match &stmt.kind {
                    StmtKind::Item(item) => crate::attrs::cfg_keeps(&item.attrs),
                    _ => true,
                }
        });

        let end = self.expect(&Tok::RBrace, anchor)?.end;
        Ok(Block {
            stmts,
            tail,
            span: Span::new(start, end),
        })
    }

    fn parse_stmt(&mut self) -> PResult<Stmt> {
        let attrs = self.parse_attributes()?;
        // `#[index(n)]` scopes the annotated statement's FULL lexical extent
        // (`[gram.attr.index]`) — nested markers win innermost, so the
        // outer origin is restored when this statement's parse ends.
        let saved = self.origin;
        if let Some(origin) = index_origin_of(&attrs) {
            self.origin = origin;
        }
        let result = self.parse_stmt_inner(attrs);
        self.origin = saved;
        result
    }

    #[allow(clippy::too_many_lines)]
    fn parse_stmt_inner(&mut self, attrs: Vec<Attribute>) -> PResult<Stmt> {
        self.skip_inserted_terms();
        let start = self.span().start;
        if self.at(&Tok::HashBangBracket) {
            return Err(self.inner_attr_misplaced());
        }

        // `assume noalias e, e` is a statement, not an expression
        // (`[gram.expr.unsafe]`).
        if self.at_kw("assume") {
            self.advance();
            if !self.eat_ctx("noalias") {
                return Err(self.unexpected("gram.expr.unsafe", "`noalias`"));
            }
            let mut operands = vec![self.parse_expr()?];
            while self.eat(&Tok::Comma) {
                operands.push(self.parse_expr()?);
            }
            if operands.len() < 2 {
                return Err(Diag::new(
                    diag::E_ASSUME_ARITY,
                    Span::new(start, self.prev_span().end),
                    "gram.expr.unsafe",
                    "`assume noalias` compares pointers, so it needs at least two",
                ));
            }
            self.expect_term("gram.expr.unsafe")?;
            return Ok(Stmt {
                attrs,
                kind: StmtKind::AssumeNoalias(operands),
                span: Span::new(start, self.prev_span().end),
                anchor: "gram.expr.unsafe",
            });
        }

        if self.at_kw("defer") || self.at_kw("errdefer") {
            let on_error = self.at_kw("errdefer");
            self.advance();
            let expr = self.parse_expr()?;
            self.expect_term("gram.expr.block")?;
            return Ok(Stmt {
                attrs,
                kind: StmtKind::Defer { on_error, expr },
                span: Span::new(start, self.prev_span().end),
                anchor: "gram.expr.block",
            });
        }

        if matches!(self.tok(), Some(Tok::Kw("let" | "var" | "const"))) {
            // A comma-grouped binding is the sequence of single
            // bindings: the first is this statement, the rest go to the
            // pending queue the block loop drains next.
            let mut group = self.parse_binding_group()?.into_iter();
            let binding = group.next().expect("a binding group has a binder");
            let span = binding.span;
            for rest in group {
                let span = rest.span;
                self.pending_stmts.push_back(Stmt {
                    attrs: attrs.clone(),
                    kind: StmtKind::Binding(Box::new(rest)),
                    span,
                    anchor: "gram.item.let",
                });
            }
            return Ok(Stmt {
                attrs,
                kind: StmtKind::Binding(Box::new(binding)),
                span,
                anchor: "gram.item.let",
            });
        }

        // `fn` is a closure only when a `(` follows it; with a name it is an
        // item, and items are statements (`stmt_base ::= … | item`).
        let is_item = match self.tok() {
            Some(Tok::Kw("fn")) => matches!(self.tok_at(1), Some(Tok::Ident(_))),
            _ => self.at_item_start(),
        };
        if is_item {
            let item = self.parse_item()?;
            let (span, anchor) = (item.span, item.anchor);
            return Ok(Stmt {
                attrs,
                kind: StmtKind::Item(Box::new(item)),
                span,
                anchor,
            });
        }

        let expr = self.parse_expr()?;

        if let Some(op) = self.assign_op() {
            self.advance();
            // `[gram.expr.assign]` (wolf-lang#438): `index_place '=' 'take'
            // expr` is the one moded store. Only a plain `=` whose place is a
            // single-subscript element takes it; anywhere else `take` is left
            // for `parse_expr`, which refuses it exactly as before (E0201) —
            // `take` is a call-site mode, not an expression.
            let take = op == AssignOp::Assign
                && expr.is_index_place()
                && matches!(self.tok(), Some(Tok::Kw("take")));
            if take {
                self.advance();
            }
            let value = self.parse_expr()?;
            self.expect_term("gram.expr.assign")?;
            return Ok(Stmt {
                attrs,
                kind: StmtKind::Assign {
                    place: expr,
                    op,
                    value,
                    take,
                },
                span: Span::new(start, self.prev_span().end),
                anchor: "gram.expr.assign",
            });
        }

        self.expect_term("gram.expr.block")?;
        Ok(Stmt {
            attrs,
            kind: StmtKind::Expr(expr),
            span: Span::new(start, self.prev_span().end),
            anchor: "gram.expr.block",
        })
    }

    fn assign_op(&self) -> Option<AssignOp> {
        Some(match self.tok()? {
            Tok::Assign => AssignOp::Assign,
            Tok::PlusEq => AssignOp::Add,
            Tok::MinusEq => AssignOp::Sub,
            Tok::StarEq => AssignOp::Mul,
            Tok::SlashEq => AssignOp::Div,
            Tok::PercentEq => AssignOp::Rem,
            Tok::AmpEq => AssignOp::BitAnd,
            Tok::PipeEq => AssignOp::BitOr,
            Tok::CaretEq => AssignOp::BitXor,
            Tok::ShlEq => AssignOp::Shl,
            Tok::ShrEq => AssignOp::Shr,
            _ => return None,
        })
    }

    // -- expressions: the §3.2 climb ---------------------------------------

    /// `expr ::= else_expr | jump_expr` (`[gram.expr.primary]`).
    fn parse_expr(&mut self) -> PResult<Expr> {
        self.nested(Self::parse_expr_inner)
    }

    fn parse_expr_inner(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.flow";
        let start = self.span().start;
        match self.tok() {
            Some(Tok::Kw("return")) => {
                self.advance();
                let value = if self.at_expr_end() {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                Ok(self.expr(ExprKind::Return(value), start, anchor))
            }
            Some(Tok::Kw("break")) => {
                self.advance();
                let value = if self.at_expr_end() {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                Ok(self.expr(ExprKind::Break(value), start, anchor))
            }
            Some(Tok::Kw("continue")) => {
                self.advance();
                Ok(self.expr(ExprKind::Continue, start, anchor))
            }
            _ => self.parse_else_expr(),
        }
    }

    /// Tokens that cannot begin an expression, so `return` and `break` know
    /// their operand is absent.
    fn at_expr_end(&self) -> bool {
        matches!(
            self.tok(),
            None | Some(
                Tok::Term { .. }
                    | Tok::RBrace
                    | Tok::RParen
                    | Tok::RBracket
                    | Tok::Comma
                    | Tok::InterpEnd
                    | Tok::FmtStart
                    | Tok::FatArrow
            )
        )
    }

    fn expr(&self, kind: ExprKind, start: usize, anchor: &'static str) -> Expr {
        Expr {
            kind: Box::new(kind),
            span: Span::new(start, self.prev_span().end),
            anchor,
        }
    }

    /// Tier 15: `else` defaulting, right-associative
    /// (`else_expr ::= range_expr ('else' …)?`).
    fn parse_else_expr(&mut self) -> PResult<Expr> {
        let lhs = self.parse_range_expr()?;
        if !self.at_kw("else") {
            return Ok(lhs);
        }
        let start = lhs.span.start;
        self.advance();
        let handler = if self.at(&Tok::LBrace) {
            ElseHandler::Block(self.with_struct_lit(true, Parser::parse_block)?)
        } else if self.at(&Tok::Pipe) {
            self.advance();
            let pattern = self.parse_closed_pattern()?;
            self.expect(&Tok::Pipe, "gram.expr.primary")?;
            let body = if self.at(&Tok::LBrace) {
                let block = self.with_struct_lit(true, Parser::parse_block)?;
                let span = block.span;
                Expr {
                    kind: Box::new(ExprKind::Block(block)),
                    span,
                    anchor: "gram.expr.block",
                }
            } else {
                self.with_struct_lit(true, Parser::parse_expr)?
            };
            ElseHandler::Handler { pattern, body }
        } else {
            ElseHandler::Expr(self.with_struct_lit(true, Parser::parse_expr)?)
        };
        Ok(self.expr(
            ExprKind::ElseDefault {
                expr: lhs,
                handler: Box::new(handler),
            },
            start,
            "gram.expr.primary",
        ))
    }

    /// Tier 14: ranges, non-associative.
    ///
    /// `range_expr ::= r_end (('..' | '..=') r_end?)? | ('..' | '..=') r_end`
    /// and `r_end ::= or_expr | '^' or_expr` — `^n` is a from-end endpoint,
    /// never an operator, which is why `..^1` needs no `..^` token.
    fn parse_range_expr(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.primary";
        let start = self.span().start;

        if self.at(&Tok::DotDot) || self.at(&Tok::DotDotEq) {
            let inclusive = self.at(&Tok::DotDotEq);
            self.advance();
            let end = self.parse_range_end()?;
            return Ok(self.expr(
                ExprKind::Range {
                    start: None,
                    end: Some(end),
                    inclusive,
                },
                start,
                anchor,
            ));
        }

        let lhs = self.parse_range_end()?;
        if !(self.at(&Tok::DotDot) || self.at(&Tok::DotDotEq)) {
            return Ok(lhs);
        }
        let inclusive = self.at(&Tok::DotDotEq);
        self.advance();
        let end = if self.range_end_follows() {
            Some(self.parse_range_end()?)
        } else {
            None
        };
        if self.at(&Tok::DotDot) || self.at(&Tok::DotDotEq) {
            return Err(self.error(
                diag::E_RANGE_CHAIN,
                "gram.expr.prec",
                "ranges do not chain; tier 14 is non-associative",
            ));
        }
        Ok(self.expr(
            ExprKind::Range {
                start: Some(lhs),
                end,
                inclusive,
            },
            start,
            anchor,
        ))
    }

    fn range_end_follows(&self) -> bool {
        !matches!(
            self.tok(),
            None | Some(
                Tok::Term { .. }
                    | Tok::RBrace
                    | Tok::RParen
                    | Tok::RBracket
                    | Tok::Comma
                    | Tok::InterpEnd
                    | Tok::FmtStart
                    | Tok::FatArrow
                    | Tok::Kw("else")
            )
        )
    }

    fn parse_range_end(&mut self) -> PResult<Expr> {
        if self.at(&Tok::Caret) {
            let start = self.advance().start;
            let inner = self.parse_binary(13)?;
            return Ok(self.expr(ExprKind::FromEnd(inner), start, "gram.expr.primary"));
        }
        self.parse_binary(13)
    }

    /// Tiers 13 down to 5, driven by [`PRECEDENCE`]. Tighter binds first, so
    /// the recursion descends by tier number.
    fn parse_binary(&mut self, tier: u8) -> PResult<Expr> {
        if tier < 5 {
            return self.parse_cast();
        }
        let mut lhs = self.parse_binary(tier - 1)?;
        while let Some(op) = self.binary_op_at_tier(tier) {
            let assoc = tier_assoc(tier);
            self.advance();
            let rhs = self.parse_binary(tier - 1)?;
            let start = lhs.span.start;
            lhs = self.expr(ExprKind::Binary { op, lhs, rhs }, start, "gram.expr.prec");

            if assoc == Assoc::None {
                if self.binary_op_at_tier(tier).is_some() {
                    // `[gram.expr.prec]`: "Comparison operators do not chain
                    // (`a < b < c` is a parse error with a 'did you mean &&'
                    // diagnostic)."
                    return Err(self.error(
                        diag::E_COMPARISON_CHAIN,
                        "gram.expr.prec",
                        "comparisons do not chain; did you mean `&&`?",
                    ));
                }
                break;
            }
        }
        Ok(lhs)
    }

    fn binary_op_at_tier(&self, tier: u8) -> Option<BinOp> {
        let op = match (tier, self.tok()?) {
            (5, Tok::Star) => BinOp::Mul,
            (5, Tok::Slash) => BinOp::Div,
            (5, Tok::Percent) => BinOp::Rem,
            (6, Tok::Plus) => BinOp::Add,
            (6, Tok::Minus) => BinOp::Sub,
            (7, Tok::Shl) => BinOp::Shl,
            (7, Tok::Shr) => BinOp::Shr,
            (8, Tok::Amp) => BinOp::BitAnd,
            (9, Tok::Caret) => BinOp::BitXor,
            (10, Tok::Pipe) => BinOp::BitOr,
            (11, Tok::EqEq) => BinOp::Eq,
            (11, Tok::Ne) => BinOp::Ne,
            (11, Tok::Lt) => BinOp::Lt,
            (11, Tok::Gt) => BinOp::Gt,
            (11, Tok::Le) => BinOp::Le,
            (11, Tok::Ge) => BinOp::Ge,
            (11, Tok::Spaceship) => BinOp::Cmp,
            (12, Tok::AndAnd) => BinOp::And,
            (13, Tok::OrOr) => BinOp::Or,
            _ => return None,
        };
        Some(op)
    }

    /// Tier 4: `as` type cast, left-associative.
    fn parse_cast(&mut self) -> PResult<Expr> {
        let mut expr = self.parse_prefix()?;
        while self.at_kw("as") {
            self.advance();
            let ty = self.parse_type()?;
            let start = expr.span.start;
            expr = self.expr(ExprKind::Cast { expr, ty }, start, "gram.expr.prec");
        }
        Ok(expr)
    }

    /// Tier 3: `!` `-` `&` `&mut` `*` `move` `copy` `shared`.
    ///
    /// Only the *recursive* call is railed: a prefix-free expression must not
    /// spend a nesting level merely for passing through this tier.
    fn parse_prefix(&mut self) -> PResult<Expr> {
        let start = self.span().start;
        let op = match self.tok() {
            Some(Tok::Bang) => UnOp::Not,
            Some(Tok::Minus) => UnOp::Neg,
            Some(Tok::Star) => UnOp::Deref,
            Some(Tok::Amp) => {
                if matches!(self.tok_at(1), Some(Tok::Kw("mut"))) {
                    self.advance();
                    self.advance();
                    let operand = self.nested(Self::parse_prefix)?;
                    return Ok(self.expr(
                        ExprKind::Unary {
                            op: UnOp::BorrowMut,
                            operand,
                        },
                        start,
                        "gram.expr.prec",
                    ));
                }
                UnOp::Borrow
            }
            Some(Tok::Kw("move")) => UnOp::Move,
            Some(Tok::Kw("copy")) => UnOp::Copy,
            // Prefix `shared` creates a Tier-2 RC cell from a value (a compiler
            // finding): `let a = shared (Cfg { limit: 7 })`.
            Some(Tok::Kw("shared")) => UnOp::Shared,
            _ => return self.parse_postfix(),
        };
        self.advance();
        let operand = self.nested(Self::parse_prefix)?;
        Ok(self.expr(ExprKind::Unary { op, operand }, start, "gram.expr.prec"))
    }

    /// Tier 2, left-associative:
    /// `postfix_expr ::= receiver (call_args | index_args | '.' member | '?')*`
    /// with `receiver ::= primary | '(' param_mode expr ')'` — the X1 moded
    /// receiver (§3.3). The moded form is receiver position only: a `.` member
    /// must immediately follow the closing `)`, and anywhere else it is E0210
    /// (spec-pinned by the receiver ruling; detached, the mode marks nothing).
    fn parse_postfix(&mut self) -> PResult<Expr> {
        let mut expr =
            if self.at(&Tok::LParen) && matches!(self.tok_at(1), Some(Tok::Kw("mut" | "take"))) {
                self.parse_moded_receiver()?
            } else {
                self.parse_primary()?
            };
        let start = expr.span.start;
        loop {
            match self.tok() {
                Some(Tok::LParen) => {
                    self.advance();
                    let args = self.parse_call_args()?;
                    expr = self.expr(
                        ExprKind::Call { callee: expr, args },
                        start,
                        "gram.expr.primary",
                    );
                }
                Some(Tok::LBracket) => {
                    self.advance();
                    let args = self.parse_index_args()?;
                    // The subscript origin is a purely lexical fact, so it is
                    // stamped here, at the site (`[gram.expr.index.origin]`).
                    let origin = self.origin;
                    expr = self.expr(
                        ExprKind::BracketApply {
                            base: expr,
                            args,
                            origin,
                        },
                        start,
                        "gram.amb.brackets",
                    );
                }
                Some(Tok::Dot) => {
                    self.advance();
                    let member = self.parse_member()?;
                    expr = self.expr(
                        ExprKind::Member { base: expr, member },
                        start,
                        "gram.expr.primary",
                    );
                }
                Some(Tok::Question) => {
                    self.advance();
                    expr = self.expr(ExprKind::Try(expr), start, "gram.expr.primary");
                }
                _ => break,
            }
        }

        // `struct_lit ::= path '{' …`. The postfix chain has already stopped at
        // the `{`, so this is where the literal is recognised — and where
        // `[gram.amb.structlit]`'s restriction bites.
        if self.at(&Tok::LBrace)
            && let Some(path) = path_of(&expr)
        {
            if self.no_struct_lit {
                let _ = &path;
                if let Some(diag) = self.struct_lit_in_condition() {
                    return Err(diag);
                }
            } else {
                return self.parse_struct_lit_body(path, start);
            }
        }
        Ok(expr)
    }

    /// `receiver ::= '(' param_mode expr ')'`, already known to start with
    /// `( mut` or `( take`. Legal only immediately before a `.` member; the
    /// detached form is E0210, spanning the whole parenthesized receiver.
    fn parse_moded_receiver(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.primary";
        let start = self.expect(&Tok::LParen, anchor)?.start;
        let mode = self
            .parse_param_mode()
            .expect("caller checked the mode keyword");
        let place = self.with_struct_lit(true, Parser::parse_expr)?;
        self.skip_inserted_terms();
        let close = self.expect(&Tok::RParen, anchor)?;
        let span = Span::new(start, close.end);
        if !self.at(&Tok::Dot) {
            let spelled = match mode {
                ParamMode::Mut => "mut",
                ParamMode::Take => "take",
            };
            return Err(Diag::new(
                diag::E_MODED_RECEIVER_DETACHED,
                span,
                anchor,
                format!(
                    "`({spelled} …)` is receiver spelling (X1): legal only immediately \
                     before a `.` member — detached, the mode marks nothing"
                ),
            ));
        }
        Ok(Expr {
            kind: Box::new(ExprKind::ModedReceiver { mode, place }),
            span,
            anchor,
        })
    }

    /// `member ::= IDENT | INT | reserved_kw` — member position is
    /// keyword-transparent, so `.take(n)` and `s.spawn(…)` parse.
    fn parse_member(&mut self) -> PResult<Member> {
        match self.tok() {
            Some(Tok::Ident(name)) => {
                let span = self.advance();
                Ok(Member::Named(Ident {
                    name: name.clone(),
                    span,
                }))
            }
            Some(Tok::Kw(kw)) => {
                let name = (*kw).to_owned();
                let span = self.advance();
                Ok(Member::Named(Ident { name, span }))
            }
            Some(Tok::Int(text)) => {
                let value = text.replace('_', "").parse::<u64>().unwrap_or(0);
                let span = self.advance();
                Ok(Member::Index(value, span))
            }
            _ => Err(self.unexpected("gram.expr.primary", "a member name")),
        }
    }

    /// `call_args ::= '(' (call_arg (',' call_arg)* ','?)? ')'` with
    /// `call_arg ::= ('mut' | 'take')? expr` — call-site modes are grammar (X1).
    fn parse_call_args(&mut self) -> PResult<Vec<Arg>> {
        let anchor = "gram.expr.primary";
        let mut args = Vec::new();
        self.with_struct_lit(true, |p| -> PResult<()> {
            loop {
                p.skip_inserted_terms();
                if p.at(&Tok::RParen) {
                    break;
                }
                let start = p.span().start;
                let mode = p.parse_param_mode();
                let expr = p.parse_expr()?;
                args.push(Arg {
                    mode,
                    expr,
                    span: Span::new(start, p.prev_span().end),
                });
                p.skip_inserted_terms();
                if !p.eat(&Tok::Comma) {
                    break;
                }
            }
            Ok(())
        })?;
        self.skip_inserted_terms();
        self.expect(&Tok::RParen, anchor)?;
        Ok(args)
    }

    /// `index_arg ::= call_arg | prefix_type_kw type | 'region'`.
    ///
    /// The two type forms exist because no *expression* can spell them —
    /// `List[handle Node]()`, `channel[region]` — and keeping them inside the
    /// one `index_args` production is what makes `e[…]` a single postfix shape
    /// (`[gram.amb.brackets]`).
    fn parse_index_args(&mut self) -> PResult<Vec<IndexArg>> {
        let anchor = "gram.amb.brackets";
        let mut args = Vec::new();
        self.with_struct_lit(true, |p| -> PResult<()> {
            loop {
                p.skip_inserted_terms();
                if p.at(&Tok::RBracket) {
                    break;
                }
                if p.prefix_type_kw().is_some() || p.at_kw("region") {
                    args.push(IndexArg::Type(p.parse_type()?));
                } else {
                    let start = p.span().start;
                    let mode = p.parse_param_mode();
                    let expr = p.parse_expr()?;
                    args.push(IndexArg::Value(Arg {
                        mode,
                        expr,
                        span: Span::new(start, p.prev_span().end),
                    }));
                }
                p.skip_inserted_terms();
                if !p.eat(&Tok::Comma) {
                    break;
                }
            }
            Ok(())
        })?;
        self.skip_inserted_terms();
        self.expect(&Tok::RBracket, anchor)?;
        Ok(args)
    }

    /// E0006 — `[gram.amb.structlit]`: "No struct-literal expressions in
    /// condition/scrutinee position; `if x == (Point { x: 0 }) { … }` requires
    /// parens."
    ///
    /// Only fires when the brace body *cannot* be a block: `IDENT :` or
    /// `IDENT ,`. The shorthand `{ x }` is ambiguous with a block and §3.4
    /// resolves it in the block's favour, so it is left alone (see [`CHOICES`]).
    ///
    /// The **primary span is the opening `{`**, per the amended §9 reservation
    /// ("E0006 (struct literal in condition; primary span = the opening `{`)").
    /// `4d9ed236` spanned the whole `Point { x: 0 }` and reported the ambiguity
    /// upward; the amendment picked the brace, because the brace is the token
    /// whose reading is contested — the path before it is a perfectly good
    /// expression under either reading.
    fn struct_lit_in_condition(&self) -> Option<Diag> {
        let looks_like_a_literal = matches!(self.tok_at(1), Some(Tok::Ident(_)))
            && matches!(self.tok_at(2), Some(Tok::Colon | Tok::Comma));
        if !looks_like_a_literal {
            return None;
        }
        Some(Diag::new(
            diag::E_STRUCT_LIT_IN_COND,
            self.span(),
            "gram.amb.structlit",
            "a struct literal here is read as the block that follows the condition; \
             wrap it in parentheses",
        ))
    }

    fn parse_struct_lit_body(&mut self, path: Path, start: usize) -> PResult<Expr> {
        let anchor = "gram.expr.primary";
        self.expect(&Tok::LBrace, anchor)?;
        let mut fields = Vec::new();
        // Where the comma belongs, if the loop stopped for want of one
        // (wolf-interp#56). Captured BEFORE the terminator run is skipped:
        // in the multi-line literal the layout newline sits between the
        // field and the closer, and the comma goes after the FIELD.
        let mut comma_at = None;
        self.with_struct_lit(true, |p| -> PResult<()> {
            loop {
                p.skip_inserted_terms();
                if p.at(&Tok::RBrace) {
                    break;
                }
                let name = p.expect_ident(anchor)?;
                let fstart = name.span.start;
                // `field_init ::= IDENT ':' expr | IDENT` — the shorthand binds
                // the field from the identifier: `x` is `x: x`, the value the
                // path `x` at the name's span (wolf-interp#159).
                let value = if p.eat(&Tok::Colon) {
                    p.parse_expr()?
                } else {
                    Expr {
                        kind: Box::new(ExprKind::Path(Path {
                            segments: vec![name.clone()],
                            span: name.span,
                        })),
                        span: name.span,
                        anchor,
                    }
                };
                let fend = p.prev_span().end;
                fields.push(FieldInit {
                    name,
                    value,
                    span: Span::new(fstart, fend),
                });
                p.skip_inserted_terms();
                if !p.eat(&Tok::Comma) {
                    comma_at = Some(fend);
                    break;
                }
            }
            Ok(())
        })?;
        self.skip_inserted_terms();
        self.expect_list_close(
            &Tok::RBrace,
            anchor,
            "the members of a struct literal",
            comma_at,
        )?;
        Ok(self.expr(ExprKind::StructLit { path, fields }, start, anchor))
    }

    // -- primaries ---------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    fn parse_primary(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.primary";
        let start = self.span().start;
        match self.tok() {
            Some(Tok::Int(text)) => {
                let text = text.clone();
                self.advance();
                Ok(self.expr(ExprKind::Int(text), start, anchor))
            }
            Some(Tok::Float(text)) => {
                let text = text.clone();
                self.advance();
                Ok(self.expr(ExprKind::Float(text), start, anchor))
            }
            Some(Tok::Char(c)) => {
                let c = *c;
                self.advance();
                Ok(self.expr(ExprKind::Char(c), start, "gram.lex.char"))
            }
            Some(Tok::Kw("true")) => {
                self.advance();
                Ok(self.expr(ExprKind::Bool(true), start, anchor))
            }
            Some(Tok::Kw("false")) => {
                self.advance();
                Ok(self.expr(ExprKind::Bool(false), start, anchor))
            }
            Some(Tok::StrStart(_)) => {
                let literal = self.parse_string_literal(anchor)?;
                Ok(self.expr(ExprKind::Str(Box::new(literal)), start, "gram.lex.str"))
            }
            Some(Tok::Underscore) => {
                self.advance();
                Ok(self.expr(ExprKind::Wildcard, start, "gram.lex.ident"))
            }
            Some(Tok::Ident(_)) => {
                let path = self.parse_path(anchor)?;
                Ok(self.expr(ExprKind::Path(path), start, anchor))
            }
            Some(Tok::LParen) => self.parse_paren_or_tuple(),
            Some(Tok::LBrace) => {
                let block = self.with_struct_lit(true, Parser::parse_block)?;
                Ok(self.expr(ExprKind::Block(block), start, "gram.expr.block"))
            }
            Some(Tok::Kw("if")) => self.parse_if(),
            Some(Tok::Kw("match")) => self.parse_match(),
            Some(Tok::Kw("for")) => self.parse_for(),
            Some(Tok::Kw("while")) => self.parse_while(),
            Some(Tok::Kw("loop")) => {
                self.advance();
                let body = self.with_struct_lit(true, Parser::parse_block)?;
                Ok(self.expr(ExprKind::Loop { body }, start, "gram.expr.flow"))
            }
            Some(Tok::Kw("fn")) => self.parse_closure(),
            Some(Tok::Kw("region")) => self.parse_region(),
            Some(Tok::Kw("in")) => {
                self.advance();
                let region = self.with_struct_lit(false, Parser::parse_expr)?;
                let body = self.with_struct_lit(true, Parser::parse_block)?;
                Ok(self.expr(ExprKind::In { region, body }, start, "gram.expr.region"))
            }
            Some(Tok::Kw("freeze")) => {
                self.advance();
                let operand = self.parse_prefix()?;
                Ok(self.expr(ExprKind::Freeze(operand), start, "gram.expr.region"))
            }
            Some(Tok::Kw("scope")) => {
                self.advance();
                let name = if matches!(self.tok(), Some(Tok::Ident(_))) {
                    Some(self.expect_ident("gram.expr.conc")?)
                } else {
                    None
                };
                let body = self.with_struct_lit(true, Parser::parse_block)?;
                Ok(self.expr(ExprKind::Scope { name, body }, start, "gram.expr.conc"))
            }
            Some(Tok::Kw("spawn")) => {
                self.advance();
                self.expect_kw("proc", "gram.expr.conc")?;
                let path = self.parse_path("gram.expr.conc")?;
                self.expect(&Tok::LParen, "gram.expr.conc")?;
                let args = self.parse_call_args()?;
                Ok(self.expr(ExprKind::SpawnProc { path, args }, start, "gram.expr.conc"))
            }
            Some(Tok::Kw("select")) => self.parse_select(),
            Some(Tok::Kw("when")) => self.parse_when(),
            Some(Tok::Kw("unsafe")) => self.parse_unsafe(),
            Some(Tok::Kw("asm")) => self.parse_asm(),
            Some(Tok::Kw("borrow")) => {
                self.advance();
                let place = self.parse_prefix()?;
                if !self.eat_ctx("from") {
                    return Err(self.unexpected("gram.expr.unsafe", "`from`"));
                }
                let from = self.parse_prefix()?;
                Ok(self.expr(ExprKind::Borrow { place, from }, start, "gram.expr.unsafe"))
            }
            Some(Tok::LBracket) => self.parse_list_literal(),
            _ => Err(self.unexpected(anchor, "an expression")),
        }
    }

    /// `list_lit ::= '[' (expr (',' expr)* ','?)? ']'` — `[gram.expr.list]`
    /// (wolf-lang#357, wolf-lang#154; wolf-interp#106).
    ///
    /// **Position settles the clash with indexing, and nothing else does.**
    /// This is reached only from [`Self::parse_primary`], so the `[` here
    /// BEGINS an operand; a `[` after a complete expression never arrives
    /// here — [`Self::parse_postfix`] has already taken it as
    /// `index_args` (`[gram.amb.brackets]`). `[10, 20, 30][1]` is therefore
    /// a literal indexed, with no lookahead deciding between the two. No
    /// program that parsed before the clause changes shape: a leading `[`
    /// was E0201 everywhere it now opens a literal.
    ///
    /// The element list is an argument list's shape (`[gram.fmt.commas]`):
    /// a trailing comma is admitted, and inserted terminators around the
    /// elements are skipped so the multi-line form parses.
    fn parse_list_literal(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.list";
        let start = self.expect(&Tok::LBracket, anchor)?.start;
        let mut items = Vec::new();
        self.with_struct_lit(true, |p| -> PResult<()> {
            loop {
                p.skip_inserted_terms();
                if p.at(&Tok::RBracket) {
                    break;
                }
                items.push(p.parse_expr()?);
                p.skip_inserted_terms();
                if !p.eat(&Tok::Comma) {
                    break;
                }
            }
            Ok(())
        })?;
        self.skip_inserted_terms();
        self.expect(&Tok::RBracket, anchor)?;
        Ok(self.expr(ExprKind::List(items), start, anchor))
    }

    /// `(e)` grouping; `(a, b)` tuple; `(a,)` one-tuple — comma decides.
    fn parse_paren_or_tuple(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.primary";
        let start = self.expect(&Tok::LParen, anchor)?.start;
        let mut items = Vec::new();
        let mut saw_comma = false;
        self.with_struct_lit(true, |p| -> PResult<()> {
            loop {
                p.skip_inserted_terms();
                if p.at(&Tok::RParen) {
                    break;
                }
                items.push(p.parse_expr()?);
                p.skip_inserted_terms();
                if p.eat(&Tok::Comma) {
                    saw_comma = true;
                } else {
                    break;
                }
            }
            Ok(())
        })?;
        self.skip_inserted_terms();
        self.expect(&Tok::RParen, anchor)?;
        let kind = if items.len() == 1 && !saw_comma {
            ExprKind::Group(items.into_iter().next().expect("one"))
        } else {
            ExprKind::Tuple(items)
        };
        Ok(self.expr(kind, start, anchor))
    }

    /// `if_expr ::= 'if' expr 'then'? block ('else' (if_expr | block))?`
    ///          `| 'if' expr 'then' expr  ('else' (if_expr | expr))?`
    ///
    /// The two spellings of `if` (`[gram.expr.if]`, wolf-lang#307, wolf-lang#317;
    /// wolf-interp#90). The braced form is `if c { a } else { b }`; a `then`
    /// before the block is optional and dropped. The bare form is
    /// `if c then a else b`: `then` is required there because it is the token
    /// that closes the condition — the condition parser is greedy, so
    /// `if x -1 else 0` would swallow the `-1` — which is the work the braced
    /// form's `{` does. Each bare branch is ONE expression, parsed one tier
    /// below the defaulting `else` so the `if`'s own `else` binds first
    /// (`[gram.amb.else]`: `if c then f() else 0` is the two-way `if`; a
    /// defaulting `else` inside a bare branch is written in parentheses,
    /// `if c then (f() else 0) else 1`). The two branches of one `if` share a
    /// form — a bare `then` branch followed by a braced `else` is E0201 — and
    /// an `else if` in a chain picks its own. After a braced `if`'s `}`,
    /// `else b` with neither `if` nor `{` following is the defaulting operator
    /// on the `if`, as it always was: the `else` is left for tier 15.
    ///
    /// `then` is **contextual, not reserved**: it is matched by spelling in
    /// this one position after a complete condition, so `if then { … }` with
    /// a bool named `then` reads the identifier as the condition, and
    /// `less.then(greater)` is a member the postfix parser consumed before
    /// this position was reached. §6.2 (`[gram.inv.ctx]`) names it since
    /// wolf-lang#338 (wolf-lang#318), so it sits in [`lex::CONTEXTUAL`] with the other
    /// eleven; `tests/spec_extract.rs` holds that list to §6.2's prose in
    /// both directions.
    ///
    /// A bare branch is a brace-less [`Block`] holding its one expression as
    /// the tail (`Block::stmts` empty, the span the expression's), so every
    /// later rung — sema, lint, the evaluator — sees the shape it already
    /// handles, and the bare `if` costs them nothing.
    fn parse_if(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.flow";
        let start = self.expect_kw("if", anchor)?.start;
        let header = self.parse_binding_header()?;
        // "The condition of `if`/`while` and the scrutinee of `match`/`for` use
        // no-struct-literal expression mode."
        let cond = self.with_struct_lit(false, Parser::parse_expr)?;
        // `then` is the keyword only here, after a complete condition.
        let then_kw = self.eat_ctx("then");
        let bare = !self.at(&Tok::LBrace);
        if header.is_some() && bare {
            return Err(self.header_error("a binding header requires braced branches"));
        }
        let then = if !bare {
            self.with_struct_lit(true, Parser::parse_block)?
        } else if then_kw {
            self.parse_bare_branch("then")?
        } else {
            return Err(self.if_body_missing());
        };
        let otherwise = if !self.at_kw("else") {
            None
        } else if bare {
            self.advance();
            if self.at_kw("if") {
                Some(self.parse_if()?)
            } else if self.at(&Tok::LBrace) {
                return Err(self.if_forms_mixed());
            } else {
                let block = self.parse_bare_branch("else")?;
                let span = block.span;
                Some(Expr {
                    kind: Box::new(ExprKind::Block(block)),
                    span,
                    anchor: "gram.expr.block",
                })
            }
        } else if matches!(self.tok_at(1), Some(Tok::Kw("if") | Tok::LBrace)) {
            self.advance();
            if self.at_kw("if") {
                Some(self.parse_if()?)
            } else {
                let block_start = self.span().start;
                let block = self.with_struct_lit(true, Parser::parse_block)?;
                Some(self.expr(ExprKind::Block(block), block_start, "gram.expr.block"))
            }
        } else {
            // `} else b`: the defaulting operator on the braced `if`
            // (`[gram.amb.else]`), bound by `parse_else_expr`.
            None
        };
        let conditional = self.expr(
            ExprKind::If {
                cond,
                then,
                otherwise,
            },
            start,
            anchor,
        );
        // `[gram.expr.if.head]` defines this block as a normative desugaring.
        // Keep the original spans and a header anchor: later walks see one
        // ordinary declaration and a tail `if`, never a hidden closure.
        Ok(match header {
            None => conditional,
            Some(binding) => {
                let span = conditional.span;
                Expr {
                    kind: Box::new(ExprKind::Block(Block {
                        stmts: vec![Self::header_stmt(binding)],
                        tail: Some(Box::new(conditional)),
                        span,
                    })),
                    span,
                    anchor: "gram.expr.if.head",
                }
            }
        })
    }

    /// One bare branch of an `if` (`[gram.expr.if]`): a single expression at
    /// tier 14, so the tier-15 `else` that follows is the `if`'s own. The
    /// jump forms are admitted the way [`Parser::parse_expr_inner`] admits
    /// them, their operand at the same tier (`if done then return 0 else n`
    /// is the two-way `if` — see [`CHOICES`]); a binding is refused by name,
    /// the braced form offered.
    fn parse_bare_branch(&mut self, which: &str) -> PResult<Block> {
        let anchor = "gram.expr.flow";
        if let Some(Tok::Kw(kw @ ("let" | "var" | "const"))) = self.tok() {
            return Err(self.error(
                diag::E_UNEXPECTED_TOKEN,
                anchor,
                format!(
                    "a bare `{which}` branch holds one expression, and `{kw}` begins a \
                     statement (`[gram.expr.if]`); brace the branch — `if c {{ {kw} … }}` \
                     — to give it a body"
                ),
            ));
        }
        let start = self.span().start;
        let expr = self.with_struct_lit(true, |p| -> PResult<Expr> {
            match p.tok() {
                Some(Tok::Kw(jump @ ("return" | "break"))) => {
                    p.advance();
                    let value = if p.at_expr_end() || p.at_kw("else") {
                        None
                    } else {
                        Some(p.parse_range_expr()?)
                    };
                    let kind = if *jump == "return" {
                        ExprKind::Return(value)
                    } else {
                        ExprKind::Break(value)
                    };
                    Ok(p.expr(kind, start, anchor))
                }
                Some(Tok::Kw("continue")) => {
                    p.advance();
                    Ok(p.expr(ExprKind::Continue, start, anchor))
                }
                _ => p.parse_range_expr(),
            }
        })?;
        let span = expr.span;
        Ok(Block {
            stmts: Vec::new(),
            tail: Some(Box::new(expr)),
            span,
        })
    }

    /// `[gram.expr.if]`: a condition followed by neither `{` nor `then`
    /// (`if c 29 else 28`). One E0201 whose message names both spellings; the
    /// tail folds into it.
    fn if_body_missing(&self) -> Diag {
        let Some(tok) = self.tok() else {
            return self.unexpected("gram.expr.flow", "`{` or `then` after the `if` condition");
        };
        self.error(
            diag::E_UNEXPECTED_TOKEN,
            "gram.expr.flow",
            format!(
                "expected `{{` or `then` after the `if` condition, found {} — an `if` is \
                 spelled braced, `if c {{ a }} else {{ b }}`, or bare, `if c then a else b` \
                 (`[gram.expr.if]`)",
                tok.describe()
            ),
        )
    }

    /// `[gram.expr.if]`: the two branches of one `if` share a form. A bare
    /// `then` branch followed by `else {` is refused at the `{`.
    fn if_forms_mixed(&self) -> Diag {
        self.error(
            diag::E_UNEXPECTED_TOKEN,
            "gram.expr.flow",
            "the two branches of one `if` share a form (`[gram.expr.if]`): this `then` \
             branch is bare and its `else` branch is braced — write both bare, \
             `if c then a else b`, or both braced, `if c { a } else { b }`",
        )
    }

    /// Read precisely one ordinary binder, but not a binding *group* or
    /// an inserted terminator. The initializer has ordinary expression mode;
    /// only the condition following its literal `;` restricts struct literals.
    fn parse_binding_header(&mut self) -> PResult<Option<Binding>> {
        let kind = if self.at_kw("let") {
            BindingKind::Let
        } else if self.at_kw("var") {
            BindingKind::Var
        } else {
            return Ok(None);
        };
        let start = self.advance().start;
        let pattern = self.parse_pattern()?;
        let ty = if self.eat(&Tok::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(&Tok::Assign, "gram.expr.if.head")?;
        let value = self.with_struct_lit(true, Parser::parse_expr)?;
        if self.eat(&Tok::Comma) {
            return Err(self.header_error("a binding header admits only one binder"));
        }
        if !matches!(self.tok(), Some(Tok::Term { explicit: true })) {
            return Err(self.header_error("a binding header requires a literal `;` separator"));
        }
        let end = self.advance().end;
        if self.at_kw("let") || self.at_kw("var") {
            return Err(self.header_error("a binding header admits only one binder"));
        }
        Ok(Some(Binding {
            kind,
            pattern,
            ty,
            value,
            span: Span::new(start, end),
        }))
    }

    fn header_error(&self, reason: &str) -> Diag {
        self.error(
            diag::E_UNEXPECTED_TOKEN,
            "gram.expr.if.head",
            format!(
                "{reason}; write one binder and a bool test with braced bodies: \
                     `if let x = value; test {{ body }}` or \
                     `while var x = value; test {{ body }}`"
            ),
        )
    }

    fn header_stmt(binding: Binding) -> Stmt {
        Stmt {
            span: binding.span,
            kind: StmtKind::Binding(Box::new(binding)),
            attrs: Vec::new(),
            anchor: "gram.expr.if.head",
        }
    }

    fn parse_while(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.flow";
        let start = self.expect_kw("while", anchor)?.start;
        let header = self.parse_binding_header()?;
        let cond = self.with_struct_lit(false, Parser::parse_expr)?;
        if header.is_some() && !self.at(&Tok::LBrace) {
            return Err(self.header_error("a binding header requires a braced body"));
        }
        let body = self.with_struct_lit(true, Parser::parse_block)?;
        let Some(binding) = header else {
            return Ok(self.expr(ExprKind::While { cond, body }, start, anchor));
        };
        let span = Span::new(start, body.span.end);
        let test_span = cond.span;
        let stopped = Expr {
            kind: Box::new(ExprKind::Break(None)),
            span: test_span,
            anchor: "gram.expr.if.head",
        };
        let test = Expr {
            kind: Box::new(ExprKind::If {
                cond: Expr {
                    kind: Box::new(ExprKind::Unary {
                        op: UnOp::Not,
                        operand: cond,
                    }),
                    span: test_span,
                    anchor: "gram.expr.if.head",
                },
                then: Block {
                    stmts: Vec::new(),
                    tail: Some(Box::new(stopped)),
                    span: test_span,
                },
                otherwise: None,
            }),
            span: test_span,
            anchor: "gram.expr.if.head",
        };
        let original = Expr {
            span: body.span,
            kind: Box::new(ExprKind::Block(body)),
            anchor: "gram.expr.block",
        };
        let statement = |expr: Expr| Stmt {
            span: expr.span,
            kind: StmtKind::Expr(expr),
            attrs: Vec::new(),
            anchor: "gram.expr.if.head",
        };
        // A new ordinary iteration scope surrounds binding + false-test +
        // original nested body. The existing loop catches jumps from ALL
        // three, and `continue` therefore retries initialization as specified.
        Ok(Expr {
            kind: Box::new(ExprKind::Loop {
                body: Block {
                    stmts: vec![
                        Self::header_stmt(binding),
                        statement(test),
                        statement(original),
                    ],
                    tail: None,
                    span,
                },
            }),
            span,
            anchor: "gram.expr.if.head",
        })
    }

    fn parse_for(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.flow";
        let start = self.expect_kw("for", anchor)?.start;
        let pattern = self.parse_pattern()?;
        self.expect_kw("in", anchor)?;
        let iter = self.with_struct_lit(false, Parser::parse_expr)?;
        let body = self.with_struct_lit(true, Parser::parse_block)?;
        Ok(self.expr(
            ExprKind::For {
                pattern,
                iter,
                body,
            },
            start,
            anchor,
        ))
    }

    fn parse_match(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.flow";
        let start = self.expect_kw("match", anchor)?.start;
        let scrutinee = self.with_struct_lit(false, Parser::parse_expr)?;
        self.expect(&Tok::LBrace, anchor)?;
        let mut arms: Vec<MatchArm> = Vec::new();
        self.with_struct_lit(true, |p| -> PResult<()> {
            loop {
                p.skip_inserted_terms();
                if p.at(&Tok::RBrace) || p.tok().is_none() {
                    break;
                }
                let astart = p.span().start;
                let pattern = p.parse_pattern()?;
                let guard = if p.eat_kw("if") {
                    Some(p.with_struct_lit(false, Parser::parse_expr)?)
                } else {
                    None
                };
                p.expect(&Tok::FatArrow, anchor)?;
                let (body, block_bodied) = p.parse_arm_body()?;
                arms.push(MatchArm {
                    pattern,
                    guard,
                    body,
                    block_bodied,
                    span: Span::new(astart, p.prev_span().end),
                });
                if !p.consume_arm_separator(block_bodied, anchor)? {
                    break;
                }
            }
            Ok(())
        })?;
        self.skip_inserted_terms();
        self.expect(&Tok::RBrace, anchor)?;
        Ok(self.expr(ExprKind::Match { scrutinee, arms }, start, anchor))
    }

    fn parse_arm_body(&mut self) -> PResult<(Expr, bool)> {
        if self.at(&Tok::LBrace) {
            let start = self.span().start;
            let block = self.with_struct_lit(true, Parser::parse_block)?;
            Ok((
                self.expr(ExprKind::Block(block), start, "gram.expr.block"),
                true,
            ))
        } else {
            Ok((self.parse_expr()?, false))
        }
    }

    /// `arm_sep ::= ',' | TERM`, narrowed by §3.4's prose: the comma is
    /// **required** after an expression-bodied arm that is followed by another
    /// arm, and **optional** after a block-bodied arm (the terminator inserted
    /// after the arm's `}` is the separator).
    ///
    /// Returns whether another arm may follow.
    fn consume_arm_separator(&mut self, block_bodied: bool, anchor: &'static str) -> PResult<bool> {
        if self.eat(&Tok::Comma) {
            return Ok(true);
        }
        if block_bodied {
            if matches!(self.tok(), Some(Tok::Term { .. })) {
                self.skip_terms();
                return Ok(true);
            }
            return Ok(false);
        }
        // Expression-bodied: a bare terminator is not a legal separator when
        // another arm follows.
        if matches!(self.tok(), Some(Tok::Term { .. })) {
            let save = self.pos;
            self.skip_terms();
            if self.at(&Tok::RBrace) || self.tok().is_none() {
                return Ok(false);
            }
            self.pos = save;
            return Err(self.unexpected(anchor, "`,` after an expression-bodied arm"));
        }
        Ok(false)
    }

    fn parse_closure(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.closure";
        let start = self.expect_kw("fn", anchor)?.start;
        self.expect(&Tok::LParen, anchor)?;
        let mut params = Vec::new();
        let mut comma_at = None;
        self.with_struct_lit(true, |p| -> PResult<()> {
            loop {
                p.skip_inserted_terms();
                if p.at(&Tok::RParen) {
                    break;
                }
                let pstart = p.span().start;
                let mode = p.parse_param_mode();
                let name = p.expect_ident(anchor)?;
                let ty = if p.eat(&Tok::Colon) {
                    Some(p.parse_type()?)
                } else {
                    None
                };
                let pend = p.prev_span().end;
                params.push(ClosureParam {
                    mode,
                    name,
                    ty,
                    span: Span::new(pstart, pend),
                });
                if !p.eat(&Tok::Comma) {
                    comma_at = Some(pend);
                    break;
                }
            }
            Ok(())
        })?;
        self.expect_list_close(&Tok::RParen, anchor, "closure parameters", comma_at)?;

        // `[gram.amb.closure]`: an expression body is one `else_expr`. It
        // extends maximally rightward and is terminated only by a token the
        // expression grammar cannot consume (`,` `)` `]` `}` TERM) — which is
        // why `sorted_by(fn(a, b) b.1 <=> a.1)` needs no braces and why a
        // closure passed as a non-final argument cannot swallow the comma.
        let (body, block_bodied) = if self.at(&Tok::LBrace) {
            let bstart = self.span().start;
            let block = self.with_struct_lit(true, Parser::parse_block)?;
            (
                self.expr(ExprKind::Block(block), bstart, "gram.expr.block"),
                true,
            )
        } else {
            (self.with_struct_lit(true, Parser::parse_else_expr)?, false)
        };
        Ok(self.expr(
            ExprKind::Closure {
                params,
                body,
                block_bodied,
            },
            start,
            anchor,
        ))
    }

    /// `[gram.expr.region]`, both locked forms (X4).
    fn parse_region(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.region";
        let start = self.expect_kw("region", anchor)?.start;

        // Value form: `region()`, `region(rc)`, `region(pool(Node))`, and
        // wolf-lang#204's cap arms `region(cap: n)` / `region(rc, cap: n)` —
        // strategy first, cap last (`[mem.region.cap.1]`).
        if self.at(&Tok::LParen) {
            self.advance();
            let (strategy, cap) = if self.at(&Tok::RParen) {
                (None, None)
            } else if self.at_region_cap() {
                (None, Some(self.parse_region_cap()?))
            } else {
                let strategy = Some(self.parse_region_strategy()?);
                let cap = if self.eat(&Tok::Comma) {
                    Some(self.parse_region_cap()?)
                } else {
                    None
                };
                (strategy, cap)
            };
            self.expect(&Tok::RParen, anchor)?;
            return Ok(self.expr(ExprKind::RegionValue { strategy, cap }, start, anchor));
        }

        // Sugar: `region tmp { … }`, `region r: pool(Node) { … }`, and the
        // anonymous `region { … }` that `freeze region { … }` builds on.
        let name = if matches!(self.tok(), Some(Tok::Ident(_))) {
            Some(self.expect_ident(anchor)?)
        } else {
            None
        };
        // `region r(cap: n) { … }`: the cap parenthesis follows the NAME, so
        // an anonymous sugar block can never carry one — `region (cap: n)`
        // took the value arm above. That is the grammar's own disambiguation
        // (`[gram.expr.region]`), not a parser convenience.
        let cap = if name.is_some() && self.at(&Tok::LParen) {
            self.advance();
            let cap = self.parse_region_cap()?;
            self.expect(&Tok::RParen, anchor)?;
            Some(cap)
        } else {
            None
        };
        let strategy = if self.eat(&Tok::Colon) {
            Some(self.parse_region_strategy()?)
        } else {
            None
        };
        let body = self.with_struct_lit(true, Parser::parse_block)?;
        Ok(self.expr(
            ExprKind::RegionSugar {
                name,
                cap,
                strategy,
                body,
            },
            start,
            anchor,
        ))
    }

    /// Is the cursor at `cap :`? `cap` is contextual (`[gram.inv.ctx]`), so a
    /// region named `cap` or a strategy spelled by a variable stays legal:
    /// only the two-token shape `cap` `:` opens the budget clause.
    fn at_region_cap(&self) -> bool {
        self.at_ctx("cap") && self.tok_at(1) == Some(&Tok::Colon)
    }

    /// `region_cap ::= 'cap' ':' expr` (`[mem.region.cap.1]`).
    fn parse_region_cap(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.region";
        if !self.at_region_cap() {
            return Err(self.unexpected(anchor, "`cap:`"));
        }
        self.advance();
        self.expect(&Tok::Colon, anchor)?;
        // The budget expression is fully parenthesised, so struct literals are
        // unambiguous inside it even in the sugar's block-header position.
        self.with_struct_lit(true, Parser::parse_expr)
    }

    /// `region_strategy ::= 'rc' | 'pool' '(' type ')'` — both contextual.
    fn parse_region_strategy(&mut self) -> PResult<RegionStrategy> {
        let anchor = "gram.expr.region";
        if self.at_ctx("rc") {
            return Ok(RegionStrategy::Rc(self.advance()));
        }
        if self.at_ctx("pool") {
            let start = self.advance().start;
            self.expect(&Tok::LParen, anchor)?;
            let ty = self.parse_type()?;
            let end = self.expect(&Tok::RParen, anchor)?.end;
            return Ok(RegionStrategy::Pool {
                ty,
                span: Span::new(start, end),
            });
        }
        Err(self.unexpected(anchor, "`rc` or `pool(T)`"))
    }

    fn parse_select(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.conc";
        let start = self.expect_kw("select", anchor)?.start;
        self.expect(&Tok::LBrace, anchor)?;
        let mut arms: Vec<SelectArm> = Vec::new();
        self.with_struct_lit(true, |p| -> PResult<()> {
            loop {
                p.skip_inserted_terms();
                if p.at(&Tok::RBrace) || p.tok().is_none() {
                    break;
                }
                let astart = p.span().start;
                // `timeout` is contextual and only meaningful here; a pattern
                // could never be `timeout(1.s)` because `1.s` is not a pattern.
                let kind = if p.at_ctx("timeout") && p.tok_at(1) == Some(&Tok::LParen) {
                    p.advance();
                    p.advance();
                    let deadline = p.parse_expr()?;
                    p.expect(&Tok::RParen, anchor)?;
                    SelectArmKind::Timeout(deadline)
                } else {
                    let pattern = p.parse_pattern()?;
                    if !p.eat_ctx("from") {
                        return Err(p.unexpected(anchor, "`from`"));
                    }
                    let channel = p.parse_expr()?;
                    SelectArmKind::Recv { pattern, channel }
                };
                p.expect(&Tok::FatArrow, anchor)?;
                let (body, block_bodied) = p.parse_arm_body()?;
                arms.push(SelectArm {
                    kind,
                    body,
                    block_bodied,
                    span: Span::new(astart, p.prev_span().end),
                });
                if !p.consume_arm_separator(block_bodied, anchor)? {
                    break;
                }
            }
            Ok(())
        })?;
        self.skip_inserted_terms();
        self.expect(&Tok::RBrace, anchor)?;
        Ok(self.expr(ExprKind::Select { arms }, start, anchor))
    }

    /// `when_expr ::= 'when' '(' expr (',' expr)+ ','? ')' block` — the `+` is
    /// the point: `when` acquires its whole set at once, which is what makes
    /// the order it imposes a deadlock-freedom property rather than a
    /// convention, and a one-element set has nothing to order.
    fn parse_when(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.conc";
        let start = self.expect_kw("when", anchor)?.start;
        self.expect(&Tok::LParen, anchor)?;
        let mut operands = Vec::new();
        self.with_struct_lit(true, |p| -> PResult<()> {
            loop {
                p.skip_inserted_terms();
                if p.at(&Tok::RParen) {
                    break;
                }
                operands.push(p.parse_expr()?);
                if !p.eat(&Tok::Comma) {
                    break;
                }
            }
            Ok(())
        })?;
        let paren_end = self.expect(&Tok::RParen, anchor)?.end;
        if operands.len() < 2 {
            return Err(Diag::new(
                diag::E_WHEN_ARITY,
                Span::new(start, paren_end),
                anchor,
                // wolf-lang#158's chapters 12 and 13 row: the hint used to read "for one,
                // call the method on the sync type" and `Mutex` has no such
                // method — the message sent a reader looking for a surface
                // that does not exist. wolfc states the RULE instead
                // ("it acquires its whole set at once, so name every sync
                // object the body touches in one `when` list", measured at
                // v0.2.12), and the divergence was wording-only, so this side
                // says the same thing in its own voice.
                "`when` requires at least two operands — it acquires its whole set at once, \
                 so name every sync object the body touches in one `when` list",
            ));
        }
        let body = self.with_struct_lit(true, Parser::parse_block)?;
        Ok(self.expr(ExprKind::When { operands, body }, start, anchor))
    }

    fn parse_unsafe(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.unsafe";
        let start = self.expect_kw("unsafe", anchor)?.start;

        // `unsafe c [captures] { … }` — inline C. The body is opaque token text
        // to wolf (brace-balanced scan); c10 owns its meaning.
        if self.at_ctx("c") {
            self.advance();
            let mut captures = Vec::new();
            if self.at(&Tok::LBracket) {
                self.advance();
                let mut comma_at = None;
                loop {
                    if self.at(&Tok::RBracket) {
                        break;
                    }
                    let name = self.expect_ident(anchor)?;
                    let cend = name.span.end;
                    captures.push(name);
                    if !self.eat(&Tok::Comma) {
                        comma_at = Some(cend);
                        break;
                    }
                }
                self.expect_list_close(
                    &Tok::RBracket,
                    anchor,
                    "the names in a capture list",
                    comma_at,
                )?;
            }
            let open = self.expect(&Tok::LBrace, anchor)?;
            let mut depth = 1usize;
            while depth > 0 {
                match self.tok() {
                    None => return Err(self.unexpected(anchor, "the `}` closing the C block")),
                    Some(Tok::LBrace) => depth += 1,
                    Some(Tok::RBrace) => depth -= 1,
                    _ => {}
                }
                self.advance();
            }
            let body_span = Span::new(open.end, self.prev_span().start);
            return Ok(self.expr(
                ExprKind::UnsafeC {
                    captures,
                    body_span,
                },
                start,
                anchor,
            ));
        }

        let body = self.with_struct_lit(true, Parser::parse_block)?;
        Ok(self.expr(ExprKind::Unsafe { body }, start, anchor))
    }

    /// `asm_expr ::= 'asm' '{' STRING (',' asm_operand)* ','? '}'`.
    fn parse_asm(&mut self) -> PResult<Expr> {
        let anchor = "gram.expr.unsafe";
        let start = self.expect_kw("asm", anchor)?.start;
        self.expect(&Tok::LBrace, anchor)?;
        self.skip_inserted_terms();
        let template = self.parse_string_literal(anchor)?;
        let mut operands = Vec::new();
        loop {
            self.skip_inserted_terms();
            if !self.eat(&Tok::Comma) {
                break;
            }
            self.skip_inserted_terms();
            if self.at(&Tok::RBrace) {
                break;
            }
            operands.push(self.parse_asm_operand()?);
        }
        self.skip_inserted_terms();
        self.expect(&Tok::RBrace, anchor)?;
        Ok(self.expr(
            ExprKind::Asm {
                template: Box::new(template),
                operands,
            },
            start,
            anchor,
        ))
    }

    fn parse_asm_operand(&mut self) -> PResult<AsmOperand> {
        let anchor = "gram.expr.unsafe";
        let start = self.span().start;
        // `IDENT '=' asm_dir '(' asm_constraint ')' expr` or the unnamed form.
        let name =
            if matches!(self.tok(), Some(Tok::Ident(_))) && self.tok_at(1) == Some(&Tok::Assign) {
                let ident = self.expect_ident(anchor)?;
                self.advance();
                Some(ident)
            } else {
                None
            };
        let direction = if self.eat_kw("in") {
            AsmDir::In
        } else if self.eat_ctx("out") {
            AsmDir::Out
        } else if self.eat_ctx("inout") {
            AsmDir::InOut
        } else if self.eat_ctx("lateout") {
            AsmDir::LateOut
        } else {
            return Err(self.unexpected(anchor, "`in`, `out`, `inout` or `lateout`"));
        };
        self.expect(&Tok::LParen, anchor)?;
        let constraint = self.expect_ident(anchor)?;
        self.expect(&Tok::RParen, anchor)?;
        let value = self.parse_expr()?;
        Ok(AsmOperand {
            name,
            direction,
            constraint,
            value,
            span: Span::new(start, self.prev_span().end),
        })
    }

    // -- string literals ---------------------------------------------------

    /// Reassembles the lexer's mode-stack token run into one literal, parsing
    /// each interpolation as a full expression.
    fn parse_string_literal(&mut self, anchor: &'static str) -> PResult<StrLit> {
        let Some(Tok::StrStart(kind)) = self.tok() else {
            return Err(self.unexpected(anchor, "a string literal"));
        };
        let kind = kind.clone();
        let start = self.advance().start;
        let mut parts = Vec::new();

        loop {
            match self.tok() {
                Some(Tok::StrText(text)) => {
                    parts.push(StrPart::Text(text.clone()));
                    self.advance();
                }
                Some(Tok::InterpStart) => parts.push(StrPart::Interp(self.parse_interpolation()?)),
                Some(Tok::StrEnd) => {
                    let end = self.advance().end;
                    return Ok(StrLit {
                        kind,
                        parts,
                        span: Span::new(start, end),
                    });
                }
                _ => return Err(self.unexpected("gram.lex.str", "the rest of the string literal")),
            }
        }
    }

    fn parse_interpolation(&mut self) -> PResult<Interpolation> {
        let start = self.expect(&Tok::InterpStart, "gram.lex.str")?.start;
        let expr = self.with_struct_lit(true, Parser::parse_expr)?;
        // `[gram.amb.fmtcolon]`: the lexer already decided which `:` was
        // top-level, so the parser only has to read the decision.
        let format = if self.at(&Tok::FmtStart) {
            self.advance();
            let mut fmt = Vec::new();
            loop {
                match self.tok() {
                    Some(Tok::FmtText(text)) => {
                        fmt.push(FmtPart::Text(text.clone()));
                        self.advance();
                    }
                    Some(Tok::InterpStart) => {
                        self.advance();
                        let inner = self.with_struct_lit(true, Parser::parse_expr)?;
                        self.expect(&Tok::InterpEnd, "gram.lex.str")?;
                        fmt.push(FmtPart::Interp(Box::new(inner)));
                    }
                    _ => break,
                }
            }
            Some(fmt)
        } else {
            None
        };
        let end = self.expect(&Tok::InterpEnd, "gram.lex.str")?.end;
        Ok(Interpolation {
            expr: Box::new(expr),
            format,
            span: Span::new(start, end),
        })
    }
}

/// The associativity of a tier, read out of [`PRECEDENCE`].
fn tier_assoc(tier: u8) -> Assoc {
    PRECEDENCE
        .iter()
        .find(|(t, _, _)| *t == tier)
        .map_or(Assoc::Left, |(_, _, assoc)| *assoc)
}

/// The path an expression spells, if it spells one — the test
/// `struct_lit ::= path '{'` needs.
fn path_of(expr: &Expr) -> Option<Path> {
    match expr.kind.as_ref() {
        ExprKind::Path(path) => Some(path.clone()),
        _ => None,
    }
}

/// The number of associativity-bearing tiers §3.2's table defines. Exposed so
/// a spec-extraction test can check the transcription is complete rather than
/// merely consistent.
pub const PRECEDENCE_TIERS: usize = 13;

// ---------------------------------------------------------------------------
// The production trace
// ---------------------------------------------------------------------------

/// A production trace of a parsed unit — **our** dump format.
///
/// One node per line: `span  clause-anchor  node`, indented by tree depth. The
/// clause anchor is the point: every line names the `[gram.…]` production that
/// built it, so a divergence report can be read against the spec document
/// without a decoder ring, and `2db56b73` inherits the citation for free.
#[must_use]
pub fn trace(unit: &Unit) -> String {
    let mut out = String::new();
    line(&mut out, 0, unit.span, "gram.item.unit", "unit");
    for item in &unit.items {
        trace_item(&mut out, 1, item);
    }
    out
}

fn line(out: &mut String, depth: usize, span: Span, anchor: &str, label: &str) {
    out.push_str(&format!(
        "{:>5}..{:<5} [{anchor}] {}{label}\n",
        span.start,
        span.end,
        "  ".repeat(depth)
    ));
}

fn trace_item(out: &mut String, depth: usize, item: &Item) {
    for attr in &item.attrs {
        line(out, depth, attr.span, "gram.item.attr", "attribute");
    }
    let label = match &item.kind {
        ItemKind::Fn(decl) => format!("fn {}", decl.name.name),
        ItemKind::Binding(binding) => format!(
            "{} binding",
            match binding.kind {
                BindingKind::Let => "let",
                BindingKind::Var => "var",
                BindingKind::Const => "const",
            }
        ),
        ItemKind::TypeAlias(alias) => format!("type {}", alias.name.name),
        ItemKind::ErrorAlias(alias) => format!(
            "error {} ({} entr{})",
            alias.name.name,
            alias.row.entries.len(),
            if alias.row.entries.len() == 1 {
                "y"
            } else {
                "ies"
            }
        ),
        ItemKind::Struct(def) => format!(
            "struct {} ({} field(s))",
            def.name.as_ref().map_or("<anon>", |n| n.name.as_str()),
            def.fields.len()
        ),
        ItemKind::Enum(def) => format!(
            "enum {} ({} variant(s))",
            def.name.as_ref().map_or("<anon>", |n| n.name.as_str()),
            def.variants.len()
        ),
        ItemKind::Trait(def) => format!("trait {}", def.name.name),
        ItemKind::Impl(_) => "impl".to_owned(),
        ItemKind::Use(decl) => format!("use {}", join_path(&decl.path)),
        ItemKind::ImportC(_) => "import c".to_owned(),
        ItemKind::ExternLet(def) => format!("extern let {}", def.name.name),
    };
    line(out, depth, item.span, item.anchor, &label);

    match &item.kind {
        ItemKind::Fn(decl) => {
            if let Some(body) = &decl.body {
                trace_block(out, depth + 1, body);
            }
        }
        ItemKind::Binding(binding) => trace_expr(out, depth + 1, &binding.value),
        ItemKind::Trait(def) => {
            for member in &def.members {
                trace_item(out, depth + 1, member);
            }
        }
        ItemKind::Impl(def) => {
            for member in &def.members {
                trace_item(out, depth + 1, member);
            }
        }
        _ => {}
    }
}

fn trace_block(out: &mut String, depth: usize, block: &Block) {
    line(out, depth, block.span, "gram.expr.block", "block");
    for stmt in &block.stmts {
        trace_stmt(out, depth + 1, stmt);
    }
    if let Some(tail) = &block.tail {
        line(out, depth + 1, tail.span, "gram.expr.block", "tail value");
        trace_expr(out, depth + 2, tail);
    }
}

fn trace_stmt(out: &mut String, depth: usize, stmt: &Stmt) {
    let label = match &stmt.kind {
        StmtKind::Binding(_) => "binding",
        StmtKind::Assign { .. } => "assign",
        StmtKind::Defer { on_error: true, .. } => "errdefer",
        StmtKind::Defer { .. } => "defer",
        StmtKind::AssumeNoalias(_) => "assume noalias",
        StmtKind::Expr(_) => "expr statement",
        StmtKind::Item(_) => "nested item",
    };
    line(out, depth, stmt.span, stmt.anchor, label);
    match &stmt.kind {
        StmtKind::Binding(binding) => trace_expr(out, depth + 1, &binding.value),
        StmtKind::Assign { place, value, .. } => {
            trace_expr(out, depth + 1, place);
            trace_expr(out, depth + 1, value);
        }
        StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => trace_expr(out, depth + 1, expr),
        StmtKind::AssumeNoalias(operands) => {
            for operand in operands {
                trace_expr(out, depth + 1, operand);
            }
        }
        StmtKind::Item(item) => trace_item(out, depth + 1, item),
    }
}

#[allow(clippy::too_many_lines)]
fn trace_expr(out: &mut String, depth: usize, expr: &Expr) {
    let label = match expr.kind.as_ref() {
        ExprKind::Int(text) => format!("int {text}"),
        ExprKind::Float(text) => format!("float {text}"),
        ExprKind::Bool(value) => format!("bool {value}"),
        ExprKind::Char(c) => format!("char {c:?}"),
        ExprKind::Str(literal) => format!("string ({} part(s))", literal.parts.len()),
        ExprKind::Path(path) => format!("path {}", join_path(path)),
        ExprKind::Wildcard => "wildcard".to_owned(),
        ExprKind::StructLit { path, fields } => {
            format!(
                "struct literal {} ({} field(s))",
                join_path(path),
                fields.len()
            )
        }
        ExprKind::Tuple(items) => format!("tuple ({})", items.len()),
        ExprKind::List(items) => format!("list ({})", items.len()),
        ExprKind::Group(_) => "group".to_owned(),
        ExprKind::Block(_) => "block expression".to_owned(),
        ExprKind::Unary { op, .. } => format!("unary {op:?}"),
        ExprKind::Binary { op, .. } => format!("binary {op:?}"),
        ExprKind::Cast { .. } => "cast".to_owned(),
        ExprKind::Call { args, .. } => format!("call ({} arg(s))", args.len()),
        ExprKind::BracketApply { args, .. } => format!("bracket-apply ({} arg(s))", args.len()),
        ExprKind::Member { member, .. } => match member {
            Member::Named(ident) => format!("member .{}", ident.name),
            Member::Index(index, _) => format!("member .{index}"),
        },
        ExprKind::ModedReceiver { mode, .. } => format!(
            "moded receiver ({})",
            match mode {
                ParamMode::Mut => "mut",
                ParamMode::Take => "take",
            }
        ),
        ExprKind::Try(_) => "try `?`".to_owned(),
        ExprKind::Range { inclusive, .. } => {
            format!("range {}", if *inclusive { "..=" } else { ".." })
        }
        ExprKind::FromEnd(_) => "from-end `^`".to_owned(),
        ExprKind::ElseDefault { .. } => "else defaulting".to_owned(),
        ExprKind::If { .. } => "if".to_owned(),
        ExprKind::Match { arms, .. } => format!("match ({} arm(s))", arms.len()),
        ExprKind::For { .. } => "for".to_owned(),
        ExprKind::While { .. } => "while".to_owned(),
        ExprKind::Loop { .. } => "loop".to_owned(),
        ExprKind::Return(_) => "return".to_owned(),
        ExprKind::Break(_) => "break".to_owned(),
        ExprKind::Continue => "continue".to_owned(),
        ExprKind::Closure { params, .. } => format!("closure ({} param(s))", params.len()),
        ExprKind::RegionSugar { name, .. } => format!(
            "region sugar {}",
            name.as_ref().map_or("<anon>", |n| n.name.as_str())
        ),
        ExprKind::RegionValue { .. } => "region value".to_owned(),
        ExprKind::In { .. } => "in region".to_owned(),
        ExprKind::Freeze(_) => "freeze".to_owned(),
        ExprKind::Scope { name, .. } => format!(
            "scope {}",
            name.as_ref().map_or("<anon>", |n| n.name.as_str())
        ),
        ExprKind::SpawnProc { path, .. } => format!("spawn proc {}", join_path(path)),
        ExprKind::Select { arms } => format!("select ({} arm(s))", arms.len()),
        ExprKind::When { operands, .. } => format!("when ({} operand(s))", operands.len()),
        ExprKind::Unsafe { .. } => "unsafe".to_owned(),
        ExprKind::UnsafeC { .. } => "unsafe c".to_owned(),
        ExprKind::Asm { operands, .. } => format!("asm ({} operand(s))", operands.len()),
        ExprKind::Borrow { .. } => "borrow".to_owned(),
    };
    line(out, depth, expr.span, expr.anchor, &label);

    let child = depth + 1;
    match expr.kind.as_ref() {
        ExprKind::Str(literal) => {
            for part in &literal.parts {
                if let StrPart::Interp(interp) = part {
                    line(out, child, interp.span, "gram.lex.str", "interpolation");
                    trace_expr(out, child + 1, &interp.expr);
                    if let Some(fmt) = &interp.format {
                        for piece in fmt {
                            if let FmtPart::Interp(inner) = piece {
                                trace_expr(out, child + 1, inner);
                            }
                        }
                    }
                }
            }
        }
        ExprKind::Group(inner)
        | ExprKind::Unary { operand: inner, .. }
        | ExprKind::Cast { expr: inner, .. }
        | ExprKind::Try(inner)
        | ExprKind::FromEnd(inner)
        | ExprKind::Freeze(inner) => trace_expr(out, child, inner),
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            for item in items {
                trace_expr(out, child, item);
            }
        }
        ExprKind::StructLit { fields, .. } => {
            for field in fields {
                trace_expr(out, child, &field.value);
            }
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            trace_expr(out, child, lhs);
            trace_expr(out, child, rhs);
        }
        ExprKind::Block(block)
        | ExprKind::Loop { body: block }
        | ExprKind::Unsafe { body: block }
        | ExprKind::Scope { body: block, .. }
        | ExprKind::RegionSugar { body: block, .. } => trace_block(out, child, block),
        ExprKind::Call { callee, args } => {
            trace_expr(out, child, callee);
            for arg in args {
                trace_expr(out, child, &arg.expr);
            }
        }
        ExprKind::BracketApply { base, args, .. } => {
            trace_expr(out, child, base);
            for arg in args {
                if let IndexArg::Value(value) = arg {
                    trace_expr(out, child, &value.expr);
                }
            }
        }
        ExprKind::Member { base, .. } => trace_expr(out, child, base),
        ExprKind::Range { start, end, .. } => {
            if let Some(start) = start {
                trace_expr(out, child, start);
            }
            if let Some(end) = end {
                trace_expr(out, child, end);
            }
        }
        ExprKind::ElseDefault { expr, handler } => {
            trace_expr(out, child, expr);
            match handler.as_ref() {
                ElseHandler::Block(block) => trace_block(out, child, block),
                ElseHandler::Expr(inner) | ElseHandler::Handler { body: inner, .. } => {
                    trace_expr(out, child, inner);
                }
            }
        }
        ExprKind::If {
            cond,
            then,
            otherwise,
        } => {
            trace_expr(out, child, cond);
            trace_block(out, child, then);
            if let Some(otherwise) = otherwise {
                trace_expr(out, child, otherwise);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            trace_expr(out, child, scrutinee);
            for arm in arms {
                line(out, child, arm.span, "gram.expr.flow", "match arm");
                trace_expr(out, child + 1, &arm.body);
            }
        }
        ExprKind::For { iter, body, .. } => {
            trace_expr(out, child, iter);
            trace_block(out, child, body);
        }
        ExprKind::While { cond, body } => {
            trace_expr(out, child, cond);
            trace_block(out, child, body);
        }
        ExprKind::Return(Some(inner)) | ExprKind::Break(Some(inner)) => {
            trace_expr(out, child, inner);
        }
        ExprKind::Closure { body, .. } => trace_expr(out, child, body),
        ExprKind::In { region, body } => {
            trace_expr(out, child, region);
            trace_block(out, child, body);
        }
        ExprKind::SpawnProc { args, .. } => {
            for arg in args {
                trace_expr(out, child, &arg.expr);
            }
        }
        ExprKind::Select { arms } => {
            for arm in arms {
                line(out, child, arm.span, "gram.expr.conc", "select arm");
                match &arm.kind {
                    SelectArmKind::Recv { channel, .. } => trace_expr(out, child + 1, channel),
                    SelectArmKind::Timeout(deadline) => trace_expr(out, child + 1, deadline),
                }
                trace_expr(out, child + 1, &arm.body);
            }
        }
        ExprKind::When { operands, body } => {
            for operand in operands {
                trace_expr(out, child, operand);
            }
            trace_block(out, child, body);
        }
        ExprKind::Asm { operands, .. } => {
            for operand in operands {
                trace_expr(out, child, &operand.value);
            }
        }
        ExprKind::Borrow { place, from } => {
            trace_expr(out, child, place);
            trace_expr(out, child, from);
        }
        ExprKind::ModedReceiver { place, .. } => trace_expr(out, child, place),
        _ => {}
    }
}

fn join_path(path: &Path) -> String {
    path.segments
        .iter()
        .map(|s| s.name.as_str())
        .collect::<Vec<_>>()
        .join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parses(source: &str) -> Unit {
        match parse_source(source) {
            Ok(parsed) => parsed.unit,
            Err(e) => panic!("expected a parse, got {e}\n--- source ---\n{source}"),
        }
    }

    fn rejects(source: &str) -> Diag {
        match parse_source(source) {
            Ok(_) => panic!("expected a rejection\n--- source ---\n{source}"),
            Err(e) => e,
        }
    }

    #[test]
    fn the_precedence_table_covers_every_tier_once() {
        assert_eq!(PRECEDENCE.len(), PRECEDENCE_TIERS);
        let tiers: Vec<u8> = PRECEDENCE.iter().map(|(t, _, _)| *t).collect();
        let mut sorted = tiers.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(tiers, sorted, "tiers must be listed once, tightest first");
        assert_eq!(tiers.first(), Some(&2));
        assert_eq!(tiers.last(), Some(&15));
    }

    // -- `[gram.item.trait]`'s `=` form: the alias bound (wolf-lang#328, #92) --------

    #[test]
    fn a_trait_alias_parses_as_a_memberless_trait_carrying_its_bound() {
        let unit =
            parses("trait Num = Add + Sub + Mul + Div + Rem + Eq + Ord\nfn main() -> !int { 0 }\n");
        let ItemKind::Trait(def) = &unit.items[0].kind else {
            panic!("a trait item");
        };
        assert_eq!(def.name.name, "Num");
        assert!(def.members.is_empty());
        let Some(Bound::Paths(paths)) = &def.alias else {
            panic!("the alias bound");
        };
        let names: Vec<&str> = paths.iter().map(|p| p.segments[0].name.as_str()).collect();
        assert_eq!(names, ["Add", "Sub", "Mul", "Div", "Rem", "Eq", "Ord"]);
        // The item after the alias is the next item: the TERM closed it.
        assert!(matches!(unit.items[1].kind, ItemKind::Fn(_)));
        // The braced form is unchanged, and carries no alias.
        let unit = parses("trait Add {\n    fn add(self, other: Self) -> Self\n}\n");
        let ItemKind::Trait(def) = &unit.items[0].kind else {
            panic!("a trait item");
        };
        assert!(def.alias.is_none());
        assert_eq!(def.members.len(), 1);
        // A qualified trait in the list, and the explicit `;` terminator.
        let unit = parses("trait Num = ops.Add + cmp.Eq; fn f() -> int { 1 }\n");
        assert_eq!(unit.items.len(), 2);
    }

    #[test]
    fn a_trait_alias_with_no_bound_is_e0201() {
        // The bound is a path: a TERM where its first segment should be is
        // the identifier expectation's own code.
        let diag = rejects("trait Num =\nfn main() -> !int { 0 }\n");
        assert!(matches!(diag.code, "E0201" | "E0008"), "{}", diag.code);
    }

    #[test]
    fn hello_parses() {
        let unit = parses(
            "fn main() -> !int {\n    let who = \"wolf\"\n    print(\"hello, {who}\")\n    0\n}\n",
        );
        assert_eq!(unit.items.len(), 1);
    }

    #[test]
    fn a_bare_dotted_path_is_a_pattern() {
        // `[gram.pat.nullary]` (wolf-lang#358): `closed_pattern ::= … | path`. Through
        // the v0.2.12 pin this was E0201 ("a dotted path in a pattern must
        // carry a payload") on both machines; the clause retired the refusal,
        // in or-patterns and `else |pat|` handlers as much as in arms.
        let unit = parses(
            "enum Color { Red, Green }\n\
             fn f(c: Color) -> int {\n\
             \x20   match c { Color.Red | Color.Green => 1 }\n\
             }\n\
             fn g(n: int) -> int ! {io.Eof} { n }\n\
             fn h() -> int { g(1) else |io.Eof| 0 }\n",
        );
        let text = format!("{:?}", unit.items);
        assert_eq!(text.matches("Pattern { kind: Path(").count(), 3, "{text}");
        assert!(!text.contains("kind: Variant {"), "{text}");
    }

    #[test]
    fn a_range_pattern_parses_over_both_domains_and_every_composition() {
        // `[gram.pat.range]` (s147/#287): `lo..hi` and `lo..=hi` with a
        // literal at both ends, integer or `char`, composing with
        // or-patterns, a guard, and an `@`-binding.
        let unit = parses(
            "fn bucket(n: int) -> str {\n\
             \x20   match n {\n\
             \x20       0..10 => \"low\",\n\
             \x20       10..=19 | 90..=99 => \"teens\",\n\
             \x20       d @ 20..=29 => \"twenties\",\n\
             \x20       b if b % 2 == 0 => \"big even\",\n\
             \x20       _ => \"big odd\",\n\
             \x20   }\n\
             }\n\
             fn kind(c: char) -> str {\n\
             \x20   match c { 'a'..='z' => \"lower\", '0'..='9' => \"digit\", _ => \"other\" }\n\
             }\n",
        );
        assert_eq!(unit.items.len(), 2);
    }

    #[test]
    fn a_range_pattern_records_its_endpoints_and_its_inclusivity() {
        let unit = parses("fn f(n: int) -> int { match n { 1..=9 => 1, _ => 0 } }\n");
        let ItemKind::Fn(decl) = &unit.items[0].kind else {
            panic!("a fn item");
        };
        let body = decl.body.as_ref().expect("a body");
        let ExprKind::Match { arms, .. } = &*body.tail.as_ref().expect("a tail").kind else {
            panic!("a match tail");
        };
        let PatKind::Range { lo, hi, inclusive } = &*arms[0].pattern.kind else {
            panic!("a range pattern, got {:?}", arms[0].pattern.kind);
        };
        assert!(*inclusive, "`..=` includes its high end");
        assert!(matches!(&*lo.kind, ExprKind::Int(text) if text == "1"));
        assert!(matches!(&*hi.kind, ExprKind::Int(text) if text == "9"));
    }

    #[test]
    fn an_open_range_in_pattern_position_is_refused_by_name() {
        // The papercut `[gram.pat.range]` names: "the diagnostic must say the
        // word `range`". Both spellings — the missing high end and the
        // leading operator — say it, and both cite the clause.
        for (source, opening) in [
            (
                "fn f(n: int) -> int { match n { 10.. => 1, _ => 0 } }\n",
                "expected a literal to close the range pattern",
            ),
            (
                "fn f(n: int) -> int { match n { ..10 => 1, _ => 0 } }\n",
                "an open range is not a pattern",
            ),
        ] {
            let d = rejects(source);
            assert_eq!(d.code, diag::E_UNEXPECTED_TOKEN, "{source}");
            assert_eq!(d.anchor, "gram.pat.range", "{source}");
            assert!(d.message.starts_with(opening), "{}", d.message);
            assert!(
                d.message.contains("slice spellings"),
                "the note names where the open forms live: {}",
                d.message
            );
        }
    }

    #[test]
    fn a_range_endpoint_must_be_a_literal() {
        // "No identifiers, no expressions" — an identifier after the
        // operator is the missing-high-end refusal, not a binding.
        let d = rejects("fn f(n: int, k: int) -> int { match n { 1..k => 1, _ => 0 } }\n");
        assert_eq!(d.code, diag::E_UNEXPECTED_TOKEN);
        assert_eq!(d.anchor, "gram.pat.range");
    }

    #[test]
    fn a_struct_pattern_parses_in_binder_positions() {
        // `[gram.pat.struct]` (wolf-lang#186, #179): `path '{' field_pat
        // (',' field_pat)* ','? '..'? '}'` — shorthand, explicit
        // `field: pattern`, nesting, the trailing `..`, and a `for` header.
        let unit = parses(
            "struct Point { x: int, y: int }\n\
             fn main() -> !int {\n\
             \x20   let p = Point { x: 1, y: 2 }\n\
             \x20   let Point { x, y: why } = p\n\
             \x20   let Point { y: _, .. } = p\n\
             \x20   var pts = List[Point]()\n\
             \x20   for Point { x: px, .. } in pts { print(\"{px}\") }\n\
             \x20   x + why\n\
             }\n",
        );
        assert_eq!(unit.items.len(), 2);
    }

    #[test]
    fn a_struct_pattern_rest_must_be_last() {
        // The production is `','? '..'? '}'`: nothing follows `..` but the
        // closing brace, so a field after it is E0201 at the comma.
        let d = rejects(
            "struct P { x: int, y: int }\n\
             fn main() -> int {\n\
             \x20   let P { .., x } = P { x: 1, y: 2 }\n\
             \x20   x\n\
             }\n",
        );
        assert_eq!(d.code, diag::E_UNEXPECTED_TOKEN);
    }

    #[test]
    fn a_struct_pattern_field_is_a_name_not_a_keyword() {
        // `field_pat ::= IDENT (':' pattern)?` — a reserved keyword in
        // field position is E0008, like every other name position.
        let d = rejects(
            "struct P { x: int }\n\
             fn main() -> int {\n\
             \x20   let P { match } = P { x: 1 }\n\
             \x20   0\n\
             }\n",
        );
        assert_eq!(d.code, diag::E_KEYWORD_AS_IDENT);
    }

    #[test]
    fn comparisons_do_not_chain() {
        let d = rejects("fn main() -> int { a < b < c }\n");
        assert_eq!(d.code, diag::E_COMPARISON_CHAIN);
    }

    #[test]
    fn a_leading_operator_is_e0001() {
        let d = rejects("fn main() -> int {\n    let a = 1\n        + 2\n    0\n}\n");
        assert_eq!(d.code, diag::E_LEADING_OPERATOR);
    }

    #[test]
    fn an_empty_statement_is_e0002() {
        let d = rejects("fn main() -> int {\n    ;\n    0\n}\n");
        assert_eq!(d.code, diag::E_EMPTY_STATEMENT);
    }

    #[test]
    fn a_keyword_name_is_e0008() {
        let d = rejects("fn when(a: int) -> int { a }\n");
        assert_eq!(d.code, diag::E_KEYWORD_AS_IDENT);
    }

    /// wolf-lang#276: `[gram.lex.newline]` withholds the terminator before a
    /// leading `else`, so the aligned chain that was E0005 is one statement.
    /// E0005 is retired — §9 keeps the number reserved, this parser never
    /// spells it.
    #[test]
    fn an_else_may_start_a_line() {
        parses("fn main() -> int {\n    if a { 1 }\n    else { 2 }\n}\n");
    }

    /// The other binding of the same lookahead: after a complete expression a
    /// leading `else` is the defaulting operator (`[gram.amb.else]` — the
    /// binding decides, not the line).
    #[test]
    fn a_leading_else_is_the_defaulting_operator() {
        parses("fn main() -> int {\n    let a = f()\n        else 0\n    a\n}\n");
    }

    /// The trivia between the newline and the `else` does not count: blank
    /// lines and `//` comments are skipped by the one-token lookahead.
    #[test]
    fn trivia_between_the_newline_and_the_else_does_not_count() {
        parses("fn main() -> int {\n    if a { 1 }\n\n    // why\n    else { 2 }\n}\n");
    }

    /// `elsewhere` is an identifier, not the keyword: the lookahead must not
    /// swallow the terminator before it.
    #[test]
    fn elsewhere_is_an_identifier_not_the_keyword() {
        parses("fn main() -> int {\n    let elsewhere = 1\n    elsewhere\n}\n");
    }

    #[test]
    fn a_struct_literal_in_a_condition_is_e0006() {
        let d = rejects("fn main() -> int {\n    if p == Point { x: 0 } { return 0 }\n    1\n}\n");
        assert_eq!(d.code, diag::E_STRUCT_LIT_IN_COND);
    }

    /// wolf-interp#159 (wolf-lang#488's reading): `W { xs }` is `W { xs: xs }` — the
    /// shorthand carries the value node the longhand spells, the path `xs` at
    /// the name's span, so no pass can read it as anything else.
    #[test]
    fn the_field_shorthand_is_its_longhand() {
        let source = "fn main() -> int {\n    let w = W { xs, n: n }\n    0\n}\n";
        let unit = parses(source);
        let ItemKind::Fn(decl) = &unit.items[0].kind else {
            panic!("a fn item");
        };
        let body = decl.body.as_ref().expect("a body");
        let StmtKind::Binding(binding) = &body.stmts[0].kind else {
            panic!("a let");
        };
        let ExprKind::StructLit { fields, .. } = &*binding.value.kind else {
            panic!("a struct literal");
        };
        for field in fields {
            let ExprKind::Path(path) = &*field.value.kind else {
                panic!("`{}` carries a path value", field.name.name);
            };
            assert_eq!(path.segments.len(), 1);
            assert_eq!(path.segments[0].name, field.name.name);
        }
        let short = &fields[0];
        assert_eq!(short.value.span, short.name.span);
        assert_eq!(&source[short.value.span.start..short.value.span.end], "xs");
        assert_eq!(&source[short.span.start..short.span.end], "xs");
    }

    #[test]
    fn parenthesising_the_struct_literal_is_the_fix() {
        parses("fn main() -> int {\n    if p == (Point { x: 0 }) { 0 } else { 1 }\n}\n");
    }

    #[test]
    fn when_needs_two_operands() {
        let d = rejects("fn main() -> int {\n    when (a) { b }\n    0\n}\n");
        assert_eq!(d.code, diag::E_WHEN_ARITY);
        // wolf-lang#158's chapters 12 and 13 row: the hint must not send a reader after
        // a method the sync types do not have. It states the rule instead,
        // which is what wolfc's own message does at v0.2.12.
        assert!(
            !d.message.contains("call the method on the sync type"),
            "{}",
            d.message
        );
        assert!(d.message.contains("one `when` list"), "{}", d.message);
    }

    #[test]
    fn a_bodyless_fn_needs_extern() {
        let d = rejects("fn detached() -> int\n");
        assert_eq!(d.code, diag::E_FN_NEEDS_BODY);
        parses("extern \"c\" fn detached() -> int\n");
    }

    /// `fn_body ::= block | TERM /* absent only before the enclosing '}' */`
    /// — wolf-lang#338's amendment to §2.3 (wolf-lang#332), and BOTH of its halves.
    ///
    /// lupin 0.1.32 accepted `trait Add { fn add(self, other: Self) -> Self }`
    /// on one line while wolfc answered E0201 with the caret on the trait's
    /// `}`; the divergence closed from the other end — the grammar moved to
    /// this machine's reading and the compiler followed. The half that did
    /// NOT move is the one this test exists for: the TERM may be omitted only
    /// when the enclosing `}` follows immediately, so a body-less signature
    /// with another declaration after it on the same line is still E0201.
    /// Nothing in this tree pinned that, so a permissive drift on the second
    /// half would have looked exactly like the first half landing
    /// (wolf-interp#100 §2; #101 measured the row matching wolfc at [28,30]).
    #[test]
    fn a_bodyless_trait_member_may_omit_its_term_only_before_the_closing_brace() {
        parses("trait Add {\n    fn add(self, other: Self) -> Self\n}\n");
        parses("trait Add { fn add(self, other: Self) -> Self }\n");
        parses("trait Two { fn a(self) -> int; fn b(self) -> int }\n");

        // E0201, the generic unexpected-token code, at the `fn` that should
        // have been a TERM — the same code wolfc answers on its own reduction
        // (#101 measured it at [28,30]), not E0204 "expected a function body".
        let d = rejects("trait Two { fn a(self) -> int fn b(self) -> int }\n");
        assert_eq!(d.code, diag::E_UNEXPECTED_TOKEN, "{d:?}");
        assert_eq!(d.anchor, "gram.item.fn");
    }

    #[test]
    fn the_bang_positions_are_disjoint() {
        // `!` as the error-union constructor in type position, as unary not in
        // expression position — one line, both readings (`[gram.amb.bang]`).
        parses("fn f() -> !int { if !t { 1 } else { 0 } }\n");
        parses("fn rowy() -> int ! {Failed, Slow} { 7 }\n");
    }

    #[test]
    fn brackets_are_one_postfix_form() {
        parses("fn main() -> int {\n    let a = first[int](xs)\n    let b = xs[0]\n    0\n}\n");
    }

    #[test]
    fn from_end_endpoints_parse() {
        parses(
            "fn main() -> int {\n    let a = s[^1]\n    let b = s[..^1]\n    let c = s[^13..]\n    0\n}\n",
        );
    }

    #[test]
    fn the_nesting_rail_answers_instead_of_meeting_the_stack() {
        // The rail is ours, not the spec's; what matters is that the deep case
        // produces a diagnostic and the shallow case does not.
        let inside = format!(
            "fn f() -> int {{ let v = {}1{}\n0 }}\n",
            "(".repeat(MAX_NESTING - 8),
            ")".repeat(MAX_NESTING - 8)
        );
        parses(&inside);
        let outside = format!(
            "fn f() -> int {{ let v = {}1{}\n0 }}\n",
            "(".repeat(MAX_NESTING + 4),
            ")".repeat(MAX_NESTING + 4)
        );
        assert_eq!(rejects(&outside).code, diag::E_NESTING_RAIL);
    }

    // -- `[gram.item.let]`: comma-grouped binders ---------------------

    #[test]
    fn a_comma_grouped_binding_is_the_sequence_of_single_bindings() {
        // Statement position: the group flattens left-to-right.
        let unit = parses("fn main() -> int {\n    var i = 0, c = 1\n    i + c\n}\n");
        let ItemKind::Fn(decl) = &unit.items[0].kind else {
            panic!("a fn")
        };
        let body = decl.body.as_ref().expect("a body");
        let kinds: Vec<&str> = body
            .stmts
            .iter()
            .map(|s| match &s.kind {
                StmtKind::Binding(_) => "binding",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, vec!["binding", "binding"]);
        // Each binder carries its own pattern, optional type, initializer.
        parses("fn main() -> int {\n    let a: int = 1, (x, y) = pair()\n    a + x + y\n}\n");
        // A later binder may read an earlier one (semantics = sequence).
        parses("fn main() -> int {\n    let a = 1, b = a + 1\n    b\n}\n");
    }

    #[test]
    fn a_comma_grouped_binding_flattens_at_item_level_too() {
        // Item-level and statement-level share the grammar ([gram.item.let]).
        let unit = parses("let A = 1, B = A + 1\nfn main() -> int { A + B }\n");
        assert_eq!(unit.items.len(), 3);
        assert!(matches!(unit.items[0].kind, ItemKind::Binding(_)));
        assert!(matches!(unit.items[1].kind, ItemKind::Binding(_)));
    }

    #[test]
    fn one_initializer_for_several_names_is_refused_with_both_spellings_named() {
        // the comma-group refusals, by name — the teach-note offers the tuple pattern
        // and the one-=-per-binder spellings.
        for source in [
            "fn main() -> int {\n    var i, c = 0\n    0\n}\n",
            "fn main() -> int {\n    var i, c\n    0\n}\n",
            "fn main() -> int {\n    var i: int, c: int\n    0\n}\n",
            "fn main() -> int {\n    let a, b = 1, 2\n    0\n}\n",
        ] {
            let d = rejects(source);
            assert_eq!(d.code, diag::E_UNEXPECTED_TOKEN, "{source}");
            assert_eq!(d.anchor, "gram.item.let", "{source}");
            assert!(
                d.message.contains("(i, c) = (0, 0)"),
                "{source}: {}",
                d.message
            );
            assert!(
                d.message.contains("i = 0, c = 0"),
                "{source}: {}",
                d.message
            );
        }
    }

    #[test]
    fn the_d67_d69_comma_refusals_teach_the_comma_and_point_at_it() {
        // wolf-interp#56. Every one of these was already E0201 at the right
        // token with the right anchor — that half is the differential's and
        // it must not move. What was missing is the half a LEARNER needs:
        // the counterparty grew a machine-applicable "add the comma" in
        // wolf-lang#202 and wolf-lang#204 and the strict implementation, the one that has always
        // demanded the comma, was the one that would not say so.
        //
        // Each row: the source, the anchor, the byte the E0201 sits on (the
        // offending token — UNMOVED), and the byte the comma goes at (the
        // zero-width insertion point, the end of the last member parsed).
        let cases: &[(&str, &str, &str, &str)] = &[
            (
                "struct P { x: int, y: int }\nfn main() -> int {\n    let p = P { x: 1 y: 2 }\n    0\n}\n",
                "gram.expr.primary",
                "the members of a struct literal",
                "y",
            ),
            (
                "struct P { x: int, y: int }\nfn main() -> int {\n    let P { x y } = P { x: 1, y: 2 }\n    0\n}\n",
                "gram.pat.struct",
                "the members of a struct pattern",
                "y",
            ),
            (
                "fn main() -> int {\n    let (a b) = (1, 2)\n    a + b\n}\n",
                "gram.pat",
                "the members of a tuple pattern",
                "b",
            ),
            (
                "fn main() -> int {\n    let f = fn(a b) a + b\n    f(1, 2)\n}\n",
                "gram.expr.closure",
                "closure parameters",
                "b",
            ),
            (
                "fn main() -> int {\n    let a = 1\n    let b = 2\n    unsafe c [a b] { }\n    0\n}\n",
                "gram.expr.unsafe",
                "the names in a capture list",
                "b",
            ),
        ];
        for (source, anchor, members, offender) in cases {
            let d = rejects(source);
            assert_eq!(d.code, diag::E_UNEXPECTED_TOKEN, "{source}");
            assert_eq!(d.anchor, *anchor, "{source}");
            // The primary span still covers the offending token, byte for
            // byte: the teach-note is additive, never a relocation.
            assert_eq!(&source[d.span.start..d.span.end], *offender, "{source}");
            assert!(
                d.message.contains(members) && d.message.contains("add the comma"),
                "{source}: {}",
                d.message
            );
            let help = d.help.as_ref().unwrap_or_else(|| panic!("{source}"));
            assert!(help.span.is_empty(), "an insertion is zero-width");
            assert_eq!(help.note, "the comma goes here");
            // It points at the gap between the two members, never at the
            // offender and never inside the member before it.
            assert!(help.span.start < d.span.start, "{source}");
            assert_eq!(
                &source[help.span.start..d.span.start],
                " ",
                "{source}: only the separator's own whitespace lies between"
            );
        }
    }

    #[test]
    fn the_multiline_literal_points_the_comma_at_the_field_not_the_newline() {
        // the newline-separated form: "a terminator run before `}` is
        // layout, never a separator", and the refusal is reported at the
        // FIELD the missing comma should precede. The comma itself belongs
        // at the end of the PREVIOUS field, one line up — which is why the
        // insertion point is captured before the terminator run is skipped.
        let source = "struct P { x: int, y: int }\n                      fn main() -> int {\n                      \x20   let p = P {\n                      \x20       x: 1\n                      \x20       y: 2\n                      \x20   }\n                      \x20   0\n                      }\n";
        let d = rejects(source);
        assert_eq!(d.code, diag::E_UNEXPECTED_TOKEN);
        assert_eq!(&source[d.span.start..d.span.end], "y");
        let help = d.help.as_ref().expect("the teach-note");
        assert_eq!(&source[help.span.start - 4..help.span.start], "x: 1");
        assert!(
            source[help.span.start..d.span.start].contains('\n'),
            "the insertion is on the previous line"
        );
    }

    #[test]
    fn a_list_that_never_wanted_a_comma_gets_no_comma_note() {
        // The note is not a blanket suffix on E0201. An EMPTY list and a
        // list whose closer is simply missing are refused exactly as before
        // — claiming "add the comma" there would be teaching a lie.
        for source in [
            // Nothing parsed inside the braces: the offender is the first
            // member position, not a separator position.
            "struct P { x: int }\nfn main() -> int {\n    let p = P { 1 }\n    0\n}\n",
            // A trailing comma and then the file ends: E0203, not E0201.
            "fn main() -> int {\n    let f = fn(a,\n",
        ] {
            let d = rejects(source);
            assert!(d.help.is_none(), "{source}: {d}");
            assert!(!d.message.contains("add the comma"), "{source}: {d}");
        }
    }

    #[test]
    fn const_keeps_its_single_binder_production() {
        // `const_item ::= 'const' IDENT (':' type)? '=' expr TERM` — the comma-group rule
        // grouped `let`/`var`; `const` is unchanged.
        let d = rejects("const A = 1, B = 2\nfn main() -> int { A }\n");
        assert_eq!(d.code, diag::E_UNEXPECTED_TOKEN);
    }

    #[test]
    fn an_expression_bodied_closure_extends_maximally() {
        let unit = parses(
            "fn main() -> int {\n    let t = xs.sorted_by(fn(a, b) b.1 <=> a.1).take(1)\n    0\n}\n",
        );
        assert_eq!(unit.items.len(), 1);
    }

    /// `[gram.expr.region]`, wolf-lang#204's amendment: the cap production, both arms.
    #[test]
    fn the_region_cap_production_parses_on_both_creation_forms() {
        for source in [
            // Sugar: the cap parenthesis follows the NAME.
            "fn main() -> int {\n    region r(cap: 4096) { }\n    0\n}\n",
            // Sugar with a strategy after it, in the production's order.
            "fn main() -> int {\n    region r(cap: 4096): rc { }\n    0\n}\n",
            // Value form, cap alone.
            "fn main() -> int {\n    let r = region(cap: 4096)\n    0\n}\n",
            // Value form, strategy first and cap last.
            "fn main() -> int {\n    let r = region(rc, cap: 4096)\n    0\n}\n",
            // The budget is an expression, not a literal.
            "fn main() -> int {\n    let n = 8\n    let r = region(cap: n * 512)\n    0\n}\n",
        ] {
            parses(source);
        }
    }

    /// "An anonymous sugar block takes no cap, by the grammar's own
    /// disambiguation (`region (cap: n)` is the value form); name the region
    /// or use the value form."
    ///
    /// The disambiguation is not a preference this parser expresses — it is
    /// the only reading available, because the value arm claims the
    /// parenthesis whenever no name precedes it. What follows is then a bare
    /// block, and the refusal lands there rather than at `cap`.
    #[test]
    fn an_anonymous_sugar_block_cannot_carry_a_cap() {
        let d = rejects("fn main() -> int {\n    region (cap: 4096) { }\n    0\n}\n");
        assert_eq!(d.code, diag::E_UNEXPECTED_TOKEN);
    }

    /// `cap` is contextual (`[gram.inv.ctx]`): only `cap` `:` opens the
    /// budget clause, so the strategy arms are undisturbed and a region may
    /// still be NAMED `cap`.
    #[test]
    fn cap_stays_a_contextual_keyword() {
        parses("fn main() -> int {\n    let r = region(rc)\n    0\n}\n");
        parses("fn main() -> int {\n    region cap { }\n    0\n}\n");
        // `cap` without its colon inside the parenthesis is not the budget
        // clause, and the strategy arm refuses it by name.
        let d = rejects("fn main() -> int {\n    let r = region(cap)\n    0\n}\n");
        assert_eq!(d.code, diag::E_UNEXPECTED_TOKEN);
    }

    // --- `[gram.expr.if]`: the two spellings of `if` (wolf-lang#317, wolf-interp#90) --

    /// The bare `if` in value position: a brace-less block per branch.
    fn bare_if_shape(source: &str) -> (Block, Option<Expr>) {
        let unit = parses(source);
        let Item {
            kind: ItemKind::Fn(decl),
            ..
        } = &unit.items[0]
        else {
            panic!("a fn item");
        };
        let body = decl.body.as_ref().expect("a body");
        let StmtKind::Binding(binding) = &body.stmts[0].kind else {
            panic!("a binding");
        };
        let ExprKind::If {
            then, otherwise, ..
        } = &*binding.value.kind
        else {
            panic!("an if");
        };
        (then.clone(), otherwise.clone())
    }

    #[test]
    fn the_bare_if_is_a_brace_less_block_per_branch() {
        let source =
            "fn f(leap: bool) -> int {\n    let days = if leap then 29 else 28\n    days\n}\n";
        let (then, otherwise) = bare_if_shape(source);
        assert!(then.stmts.is_empty());
        assert_eq!(&source[then.span.start..then.span.end], "29");
        let tail = then.tail.expect("the branch's one expression");
        assert!(matches!(&*tail.kind, ExprKind::Int(_)));
        let otherwise = otherwise.expect("two-way");
        let ExprKind::Block(block) = &*otherwise.kind else {
            panic!("the else branch is a block too");
        };
        assert!(block.stmts.is_empty());
        assert_eq!(&source[block.span.start..block.span.end], "28");
    }

    #[test]
    fn then_before_a_block_is_optional_and_the_shape_is_the_braced_one() {
        let braced = bare_if_shape(
            "fn f(c: bool) -> int {\n    let d = if c { 29 } else { 28 }\n    d\n}\n",
        );
        let with_then = bare_if_shape(
            "fn f(c: bool) -> int {\n    let d = if c then { 29 } else { 28 }\n    d\n}\n",
        );
        assert_eq!(braced.0.stmts.len(), with_then.0.stmts.len());
        assert_eq!(
            braced.0.tail.map(|t| t.kind),
            with_then.0.tail.map(|t| t.kind)
        );
        assert!(braced.1.is_some() && with_then.1.is_some());
    }

    #[test]
    fn the_ifs_own_else_binds_first_inside_a_bare_branch() {
        // `[gram.amb.else]`: `if c then f() else 0` is the two-way `if` — the
        // `then` branch is the call, and the `else` is the `if`'s.
        let (then, otherwise) =
            bare_if_shape("fn f(c: bool) -> int {\n    let v = if c then g() else 0\n    v\n}\n");
        assert!(matches!(
            &*then.tail.expect("tail").kind,
            ExprKind::Call { .. }
        ));
        assert!(otherwise.is_some());
    }

    #[test]
    fn a_defaulting_else_inside_a_bare_branch_is_written_in_parentheses() {
        let (then, otherwise) = bare_if_shape(
            "fn f(c: bool) -> int {\n    let v = if c then (g() else 0) else (h() else 1)\n    v\n}\n",
        );
        let ExprKind::Group(inner) = &*then.tail.expect("tail").kind else {
            panic!("a parenthesized branch");
        };
        assert!(matches!(&*inner.kind, ExprKind::ElseDefault { .. }));
        let ExprKind::Block(block) = &*otherwise.expect("two-way").kind else {
            panic!("a block");
        };
        assert!(matches!(
            &*block.tail.as_ref().expect("tail").kind,
            ExprKind::Group(_)
        ));
    }

    #[test]
    fn a_bare_chain_picks_its_form_per_link() {
        parses(
            "fn s(n: int) -> str {\n    if n < 0 then \"neg\" else if n == 0 then \"zero\" else \"pos\"\n}\n",
        );
        parses(
            "fn s(n: int) -> str {\n    if n < 0 then \"neg\" else if n == 0 {\n        \"zero\"\n    } else {\n        \"pos\"\n    }\n}\n",
        );
        parses(
            "fn s(n: int) -> str {\n    if n < 0 {\n        \"neg\"\n    } else if n == 0 then \"zero\" else \"pos\"\n}\n",
        );
    }

    #[test]
    fn the_bare_if_in_statement_position_one_armed_and_two_way() {
        parses(
            "fn main() -> !int {\n    var i = 0\n    while i < 4 {\n        if i % 2 == 0 then print(\"even\") else print(\"odd\")\n        if i == 3 then print(\"last\")\n        i += 1\n    }\n    0\n}\n",
        );
        parses(
            "fn f(m: int) -> int {\n    match m {\n        2 => if true then 29 else 28,\n        _ => 31,\n    }\n}\n",
        );
    }

    #[test]
    fn a_bare_else_may_start_the_next_line() {
        // `[gram.lex.newline]` withholds the terminator before a leading
        // `else`, in the bare form too.
        let (_, otherwise) = bare_if_shape(
            "fn f(c: bool) -> int {\n    let v = if c then 1\n        else 2\n    v\n}\n",
        );
        assert!(otherwise.is_some());
    }

    #[test]
    fn a_jump_in_a_bare_branch_stops_at_the_ifs_else() {
        let (then, otherwise) = bare_if_shape(
            "fn f(c: bool) -> int {\n    let v = if c then return 0 else 1\n    v\n}\n",
        );
        assert!(matches!(
            &*then.tail.expect("tail").kind,
            ExprKind::Return(Some(_))
        ));
        assert!(otherwise.is_some());
        parses("fn f(c: bool) -> int {\n    if c then return\n    1\n}\n");
        parses(
            "fn f() -> int {\n    var i = 0\n    while true {\n        if i > 3 then break else i += 1\n    }\n    i\n}\n",
        );
    }

    #[test]
    fn then_is_contextual_not_reserved() {
        // A bool named `then` is the condition of `if then { … }`, and
        // `if then then 1 else 0` reads the identifier first, the keyword
        // second; after a `.` it is a member name.
        parses(
            "fn main() -> !int {\n    let then = true\n    if then { print(\"x\") }\n    let n = if then then 1 else 0\n    n\n}\n",
        );
        parses("fn f(a: int, b: int) -> int {\n    if a.then(b).v < 0 then 1 else 2\n}\n");
        assert!(!lex::is_keyword("then"));
    }

    #[test]
    fn a_condition_followed_by_neither_brace_nor_then_is_e0201_naming_both() {
        let source = "fn main() -> !int {\n    let leap = true\n    let days = if leap 29 else 28\n    days\n}\n";
        let d = rejects(source);
        assert_eq!(d.code, diag::E_UNEXPECTED_TOKEN);
        assert!(
            d.message.contains("expected `{` or `then`"),
            "{}",
            d.message
        );
        assert!(d.message.contains("if c then a else b"), "{}", d.message);
        assert_eq!(&source[d.span.start..d.span.end], "29");
    }

    #[test]
    fn the_two_branches_of_one_if_share_a_form() {
        let source = "fn main() -> !int {\n    let leap = true\n    let days = if leap then 29 else { 28 }\n    days\n}\n";
        let d = rejects(source);
        assert_eq!(d.code, diag::E_UNEXPECTED_TOKEN);
        assert!(d.message.contains("share a form"), "{}", d.message);
        assert_eq!(&source[d.span.start..d.span.end], "{");
    }

    #[test]
    fn a_binding_in_a_bare_branch_is_refused_by_name() {
        let source =
            "fn main() -> !int {\n    let leap = true\n    if leap then let days = 29\n    0\n}\n";
        let d = rejects(source);
        assert_eq!(d.code, diag::E_UNEXPECTED_TOKEN);
        assert!(d.message.contains("brace the branch"), "{}", d.message);
        assert_eq!(&source[d.span.start..d.span.end], "let");
    }

    #[test]
    fn after_a_braced_if_a_bare_else_is_the_defaulting_operator() {
        // `[gram.amb.else]`: "after a braced `if`'s `}` nothing changes" —
        // `else b` with neither `if` nor `{` following is the defaulting
        // operator on the `if`.
        let unit = parses("fn f(c: bool) -> int {\n    let v = if c { g() } else 0\n    v\n}\n");
        let Item {
            kind: ItemKind::Fn(decl),
            ..
        } = &unit.items[0]
        else {
            panic!("a fn item");
        };
        let StmtKind::Binding(binding) = &decl.body.as_ref().expect("body").stmts[0].kind else {
            panic!("a binding");
        };
        let ExprKind::ElseDefault { expr, .. } = &*binding.value.kind else {
            panic!("the defaulting operator, got {:?}", binding.value.kind);
        };
        assert!(matches!(
            &*expr.kind,
            ExprKind::If {
                otherwise: None,
                ..
            }
        ));
    }

    /// wolf-interp#89's second half: a keyword in type position is E0206,
    /// the counterparty's number, at the keyword — `fn f(p: proc)` measured
    /// `[12,16]` on both sides at pin 662b14c.
    #[test]
    fn a_keyword_in_type_position_is_e0206_at_the_keyword() {
        for (source, at) in [
            ("fn f(p: proc) { }\nfn main() -> !int { 0 }\n", "proc"),
            ("fn f(s: scope) { }\nfn main() -> !int { 0 }\n", "scope"),
            ("fn f() -> proc { }\nfn main() -> !int { 0 }\n", "proc"),
            (
                "fn f(xs: List[proc]) { }\nfn main() -> !int { 0 }\n",
                "proc",
            ),
        ] {
            let d = rejects(source);
            assert_eq!(d.code, diag::E_EXPECTED_TYPE, "{source}");
            assert_eq!(d.anchor, "gram.type");
            assert_eq!(&source[d.span.start..d.span.end], at, "{source}");
            assert!(
                d.message.starts_with("expected a type, found keyword"),
                "{}",
                d.message
            );
        }
        // At the end of the file the `(` never closes, and the compiler's
        // E0202 at the opener is the first diagnostic, before the keyword's
        // E0206 (#312, wolf-interp#304: wolf 0.2.36 answers `[4,5]` on both).
        for source in ["fn f(p: proc", "fn f(p: "] {
            let d = rejects(source);
            assert_eq!(d.code, diag::E_UNEXPECTED_EOF, "{source}");
            assert_eq!((d.span.start, d.span.end), (4, 5), "{source}");
        }
    }

    // -- `[gram.expr.list]` (wolf-lang#357, wolf-interp#106) -----------------------

    fn body_tail(unit: &Unit) -> &Expr {
        let ItemKind::Fn(decl) = &unit.items[0].kind else {
            panic!("a fn")
        };
        decl.body
            .as_ref()
            .expect("a body")
            .tail
            .as_deref()
            .expect("a tail")
    }

    #[test]
    fn a_bracket_that_begins_a_primary_opens_a_list_literal() {
        let unit = parses("fn f() -> int { [1, 2, 3] }\n");
        let ExprKind::List(items) = &*body_tail(&unit).kind else {
            panic!("a list literal")
        };
        assert_eq!(items.len(), 3);
        assert_eq!(body_tail(&unit).anchor, "gram.expr.list");
        let unit = parses("fn f() -> int { [] }\n");
        let ExprKind::List(items) = &*body_tail(&unit).kind else {
            panic!("an empty list literal")
        };
        assert!(items.is_empty(), "`[]` is two tokens and no elements");
    }

    #[test]
    fn position_settles_the_bracket_clash_with_indexing() {
        // `[gram.amb.brackets]`: a `[` that FOLLOWS an expression is
        // `index_args`, a `[` that BEGINS one opens a literal — both in a
        // single expression, neither decided by lookahead.
        let unit = parses("fn f() -> int { [10, 20, 30][1] }\n");
        let ExprKind::BracketApply { base, args, .. } = &*body_tail(&unit).kind else {
            panic!("a literal indexed")
        };
        assert_eq!(args.len(), 1);
        assert!(matches!(&*base.kind, ExprKind::List(items) if items.len() == 3));
        // Unchanged: a name indexed is still the postfix form.
        let unit = parses("fn f(xs: List[int]) -> int { xs[1] }\n");
        let ExprKind::BracketApply { base, .. } = &*body_tail(&unit).kind else {
            panic!("an index")
        };
        assert!(matches!(&*base.kind, ExprKind::Path(_)));
    }

    #[test]
    fn a_list_literal_has_an_argument_list_s_shape() {
        // `[gram.fmt.list]`/`[gram.fmt.commas]`: one element per line with a
        // trailing comma parses to the same list as the inline form.
        let inline = parses("fn f() -> int { [\"a\", \"b\"] }\n");
        let broken = parses("fn f() -> int {\n    [\n        \"a\",\n        \"b\",\n    ]\n}\n");
        let (ExprKind::List(a), ExprKind::List(b)) =
            (&*body_tail(&inline).kind, &*body_tail(&broken).kind)
        else {
            panic!("two list literals")
        };
        assert_eq!(a.len(), 2);
        assert_eq!(b.len(), 2);
        // Nesting is ordinary recursion.
        let unit = parses("fn f() -> int { [[1, 2], [3, 4]] }\n");
        let ExprKind::List(rows) = &*body_tail(&unit).kind else {
            panic!("a nested literal")
        };
        assert!(
            rows.iter()
                .all(|r| matches!(&*r.kind, ExprKind::List(c) if c.len() == 2))
        );
    }

    #[test]
    fn a_list_literal_left_open_is_e0202_at_its_opener() {
        // `[proto.record.first]` (wolf-interp#175): a `[` a later `}` leaves
        // open is E0202 at the `[`, which starts before the `}` the parser
        // stops at — the compiler's answer, measured. Until #189, E0201 at
        // the `}`.
        let source = "fn f() -> int { [1, 2 }\n";
        let diag = rejects(source);
        assert_eq!(diag.code, diag::E_UNEXPECTED_EOF);
        assert_eq!(&source[diag.span.start..diag.span.end], "[");
        // A list that closes later keeps E0201 at the token that stops it.
        assert_eq!(
            rejects("fn f() -> int { [1 2] }\n").code,
            diag::E_UNEXPECTED_TOKEN
        );
    }

    // -- `[gram.item.error]` (wolf-lang#357, wolf-interp#106) ----------------------

    #[test]
    fn an_error_item_names_a_set_of_tags_and_error_is_contextual() {
        let unit = parses("error IoErrors = {none, parse}\nfn f() -> int ! IoErrors { 0 }\n");
        let ItemKind::ErrorAlias(alias) = &unit.items[0].kind else {
            panic!("an error-set alias")
        };
        assert_eq!(alias.name.name, "IoErrors");
        assert_eq!(alias.row.entries.len(), 2);
        assert!(!alias.row.bare);
        assert_eq!(unit.items[0].anchor, "gram.item.error");
        // The bare spelling: `! IoErrors` is `! {IoErrors}`, one entry, braces
        // off — and, as `! {…}` always has, it rides the postfix-row type
        // (`TypeKind::Fallible`) rather than `RetType::row`.
        let ItemKind::Fn(decl) = &unit.items[1].kind else {
            panic!("a fn")
        };
        let TypeKind::Fallible { row, .. } = &*decl.ret.as_ref().expect("a return").ty.kind else {
            panic!("a fallible return type")
        };
        assert!(row.bare);
        assert_eq!(row.entries.len(), 1);
        assert_eq!(row.entries[0].path.segments[0].name, "IoErrors");
        // Two tokens of lookahead: `error` stays an identifier everywhere else
        // (`[gram.inv.ctx]`) — a binding, a call, a field, an assignment.
        let unit = parses(
            "type R = struct { error: int }\n\
             fn error(n: int) -> int { n }\n\
             fn main() -> !int {\n\
             \x20   var error = 3\n\
             \x20   error = error(error)\n\
             \x20   let r = R { error: error }\n\
             \x20   r.error\n\
             }\n",
        );
        assert_eq!(unit.items.len(), 3);
        assert!(matches!(&unit.items[1].kind, ItemKind::Fn(d) if d.name.name == "error"));
    }

    #[test]
    fn an_alias_may_not_name_an_open_row_e0201_at_the_dots() {
        let source = "error Loose = { none, ..}\n";
        let diag = rejects(source);
        assert_eq!(diag.code, diag::E_UNEXPECTED_TOKEN);
        assert_eq!(&source[diag.span.start..diag.span.end], "..");
        assert_eq!(diag.anchor, "gram.item.error");
        // `error` with no `=` after the name is not the item — the identifier,
        // which starts no declaration at the top level: E0203 since #189
        // (wolf-interp#175), the compiler's answer at [0,5], measured.
        let diag = rejects("error Loose {none}\n");
        assert_eq!(diag.code, diag::E_EXPECTED_DECLARATION);
        assert_eq!(diag.span, Span::new(0, 5));
    }

    #[test]
    fn a_postfix_row_position_admits_a_bare_path_in_a_type() {
        let unit =
            parses("fn f(cb: fn(int) -> int ! IoErrors) -> int { 0 }\nlet x: int ! IoErrors = 1\n");
        let ItemKind::Binding(binding) = &unit.items[1].kind else {
            panic!("a binding")
        };
        let TypeKind::Fallible { row, .. } = &*binding.ty.as_ref().expect("annotated").kind else {
            panic!("a fallible type")
        };
        assert!(row.bare);
        assert_eq!(row.entries[0].path.segments[0].name, "IoErrors");
    }
}
