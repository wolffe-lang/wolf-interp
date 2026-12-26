//! The syntax tree.
//!
//! **Our design, for `2db56b73`'s tree-walker** — deliberately not a mirror of the
//! compiler's `wolf_ast`: no lossless trivia, no error nodes, no red/green
//! machinery. Nothing here needs to reprint source or survive an edit; it needs
//! to be walked once, fast, by an evaluator that cites spec clauses in its
//! faults.
//!
//! Two invariants make that cheap:
//!
//! - **every node carries its byte-exact span**, so a fault can point at source
//!   without a side table (`[proto.record.diag]`);
//! - **every node carries the clause anchor of the production that built it**,
//!   so the tree is self-citing and `2db56b73`'s "every rule cites a clause"
//!   discipline costs a field read rather than a lookup table.

use crate::diag::Span;
use crate::lex::StrKind;

/// A name, with the span of the token it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

/// `path ::= IDENT ('.' IDENT)*` (`[gram.item.use]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    pub segments: Vec<Ident>,
    pub span: Span,
}

impl Path {
    #[must_use]
    pub fn is_single(&self) -> bool {
        self.segments.len() == 1
    }
}

/// `visibility ::= 'pub' ('(' 'pkg' ')')?` (`[gram.item.unit]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visibility {
    pub package_only: bool,
    pub span: Span,
}

// ---------------------------------------------------------------------------
// Literals
// ---------------------------------------------------------------------------

/// A string literal, already through the mode stack: text is decoded, `{{`/`}}`
/// are collapsed, `"""` is dedented, and interpolations are parsed expressions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrLit {
    pub kind: StrKind,
    pub parts: Vec<StrPart>,
    pub span: Span,
}

impl StrLit {
    /// The literal text, when the literal has no interpolations — the shape
    /// `import c "…"` and `asm { "…" }` require.
    #[must_use]
    pub fn as_plain_text(&self) -> Option<String> {
        let mut out = String::new();
        for part in &self.parts {
            match part {
                StrPart::Text(text) => out.push_str(text),
                StrPart::Interp(_) => return None,
            }
        }
        Some(out)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StrPart {
    Text(String),
    Interp(Interpolation),
}

/// `INTERP ::= '{' expr FORMAT_SPEC? '}'` (`[gram.lex.str]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interpolation {
    pub expr: Box<Expr>,
    /// Present iff a top-level `:` opened a format spec
    /// (`[gram.amb.fmtcolon]`). Its own parts may interpolate: `"{x:>{w}}"`.
    pub format: Option<Vec<FmtPart>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FmtPart {
    Text(String),
    Interp(Box<Expr>),
}

// ---------------------------------------------------------------------------
// Items
// ---------------------------------------------------------------------------

/// A compilation unit: `unit ::= inner_doc* item*` (`[gram.item.unit]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    /// File-wide `#![…]` attributes (`[gram.attr.index]`) — legal only
    /// as the file's first non-trivia construct, so at most one group sits
    /// here; a later `#![` is E0211 and never reaches the tree.
    pub inner_attrs: Vec<Attribute>,
    pub items: Vec<Item>,
    pub span: Span,
}

/// `attribute ::= '#[' attr (',' attr)* ']'` (`[gram.item.attr]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub attrs: Vec<Attr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attr {
    pub path: Path,
    pub input: Option<AttrInput>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrInput {
    /// `(a, b = "c")`
    Args(Vec<AttrArg>),
    /// `= "value"`
    Literal(Box<Expr>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrArg {
    Nested(Attr),
    Literal(Box<Expr>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub attrs: Vec<Attribute>,
    pub visibility: Option<Visibility>,
    pub kind: ItemKind,
    pub span: Span,
    pub anchor: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    Fn(Box<FnDecl>),
    /// `let` / `var` / `const` — one production shape, three binding forms
    /// (`[gram.item.let]`).
    Binding(Box<Binding>),
    TypeAlias(Box<TypeAlias>),
    Struct(Box<StructDef>),
    Enum(Box<EnumDef>),
    Trait(Box<TraitDef>),
    Impl(Box<ImplDef>),
    Use(Box<UseDecl>),
    /// `import c "stdlib.h"` — the string is a header name, opaque to wolf
    /// (`[gram.item.use]`).
    ImportC(Box<StrLit>),
    /// `error IoErrors = {none, parse}` — an error-set alias
    /// (`[gram.item.error]`, wolf-lang#357): a spelling for a set of tags, never a
    /// type (`[type.err.alias]`). `error` is contextual: the keyword only
    /// here, before an `IDENT` and an `=`.
    ErrorAlias(Box<ErrorAliasDef>),
    /// `extern "c" let NAME: *T` — a symbol the link defines, its value the
    /// symbol's address (`[abi.link.extern]`, wolf-lang#576; wolf-interp#190). The
    /// parser also reads `var`/`const`, a missing type and an initializer
    /// here, so the checker can refuse each by name (E0821).
    ExternLet(Box<ExternLet>),
}

/// `extern_let_item ::= 'extern' STRING 'let' IDENT ':' type TERM`
/// (`[gram.item.let]`), read wider than the production so every misuse
/// reaches E0821 rather than a parse error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternLet {
    pub abi: StrLit,
    /// The keyword written after the ABI string: only `let` is the form.
    pub kind: BindingKind,
    pub kind_span: Span,
    pub name: Ident,
    pub ty: Option<Type>,
    pub value: Option<Expr>,
    pub span: Span,
}

/// `error_item ::= 'error' IDENT '=' error_row TERM?` (`[gram.item.error]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorAliasDef {
    pub name: Ident,
    pub row: ErrorRow,
    pub span: Span,
}

/// `fn_qual ::= 'comptime' | 'extern' STRING | 'export'` (`[gram.item.fn]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FnQual {
    Comptime(Span),
    Extern { abi: StrLit, span: Span },
    Export(Span),
}

/// A test build counts its copies, in `copies`.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(test), derive(Clone))]
pub struct FnDecl {
    pub quals: Vec<FnQual>,
    pub name: Ident,
    pub generics: Vec<GenericParam>,
    pub params: Vec<Param>,
    /// The unnamed C tail is not a parameter or a function-value arity.
    pub variadic: Option<Span>,
    pub ret: Option<RetType>,
    /// Absent only under `extern` (`[gram.item.fn]`: "Bodyless form (TERM) only
    /// under `extern`").
    pub body: Option<Block>,
    pub span: Span,
}

/// `generic_param ::= IDENT (':' bound)? | IDENT ':' 'type'` (`[gram.item.fn]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenericParam {
    pub name: Ident,
    pub bound: Option<Bound>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bound {
    /// `bound ::= path ('+' path)*`
    Paths(Vec<Path>),
    /// `IDENT ':' 'type'` — a comptime type parameter.
    TypeOfTypes(Span),
}

/// `param_mode ::= 'mut' | 'take'` (Tier 0; the *absence* is `read`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamMode {
    Mut,
    Take,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub mode: Option<ParamMode>,
    pub kind: ParamKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamKind {
    Named {
        name: Ident,
        ty: Type,
    },
    /// `self`, with an optional field-granular view set:
    /// `fn norm(mut self.{x, y})` (`[gram.item.fn]`).
    SelfParam {
        view_set: Vec<Ident>,
    },
}

/// `ret_type ::= type ('!' error_row)?` (`[gram.item.fn]`, `[gram.type.row]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetType {
    pub ty: Type,
    pub row: Option<ErrorRow>,
    pub span: Span,
}

/// `error_row ::= '{' row_entry (',' row_entry)* (',' '..')? ','? '}'`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorRow {
    pub entries: Vec<RowEntry>,
    /// A trailing `..` — the row is open.
    pub open: bool,
    /// Where the `..` was written, when the row is open — the locus
    /// `[gram.item.error]` refuses it at inside an alias.
    pub open_at: Option<Span>,
    /// The bare spelling (`[gram.item.error]`, wolf-lang#357): `-> T ! IoErrors` is
    /// `-> T ! {IoErrors}`, the same one-entry row with the braces off. The
    /// shape is identical; the flag records what the author wrote.
    pub bare: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowEntry {
    pub path: Path,
    pub payload: Vec<Type>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingKind {
    Let,
    Var,
    Const,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub kind: BindingKind,
    pub pattern: Pattern,
    pub ty: Option<Type>,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeAlias {
    pub name: Ident,
    pub generics: Vec<GenericParam>,
    pub def: TypeDef,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeDef {
    Struct(Box<StructDef>),
    Enum(Box<EnumDef>),
    Alias(Type),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructDef {
    /// Absent for the anonymous `type N = struct { … }` form.
    pub name: Option<Ident>,
    pub generics: Vec<GenericParam>,
    pub fields: Vec<Field>,
    pub span: Span,
}

/// `field ::= attribute* visibility? IDENT ':' type ','?` — fields are
/// newline-separated declarations, unlike comma-punctuated variants and rows
/// (`[gram.item.trait]`'s "punctuation asymmetry, intentional").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub attrs: Vec<Attribute>,
    pub visibility: Option<Visibility>,
    pub name: Ident,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumDef {
    pub name: Option<Ident>,
    pub generics: Vec<GenericParam>,
    pub variants: Vec<Variant>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    pub name: Ident,
    pub payload: Vec<Type>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitDef {
    pub name: Ident,
    pub generics: Vec<GenericParam>,
    pub members: Vec<Item>,
    /// The `=` form — `trait Num = Add + Sub + Mul + Div + Rem + Eq + Ord`
    /// (`[gram.item.trait]`, `[type.trait.op.alias]`, wolf-lang#328): an alias bound
    /// declaring no members; a bound naming it means every trait in its
    /// list. `members` is empty when this is `Some`.
    pub alias: Option<Bound>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplDef {
    pub generics: Vec<GenericParam>,
    /// The impl subject is a *type* — `impl[T] List[T] { … }`
    /// (`[gram.item.trait]`). With `for`, this is the trait applied to its
    /// arguments and `subject` below is the implementing type.
    pub trait_or_subject: Type,
    pub subject: Option<Type>,
    pub members: Vec<Item>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UseDecl {
    pub path: Path,
    /// `use std.{fs, net}`
    pub list: Vec<Ident>,
    pub alias: Option<Ident>,
    pub span: Span,
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Type {
    pub kind: Box<TypeKind>,
    pub span: Span,
    pub anchor: &'static str,
}

impl Path {
    /// The path as written, segments joined by `.`, with no spans.
    #[must_use]
    pub fn spelling(&self) -> String {
        self.segments
            .iter()
            .map(|segment| segment.name.as_str())
            .collect::<Vec<_>>()
            .join(".")
    }
}

impl ErrorRow {
    /// The row as written (`{Io(str), none, ..}`), with no spans.
    #[must_use]
    pub fn spelling(&self) -> String {
        let mut parts: Vec<String> = self
            .entries
            .iter()
            .map(|entry| {
                if entry.payload.is_empty() {
                    entry.path.spelling()
                } else {
                    format!("{}({})", entry.path.spelling(), Type::list(&entry.payload))
                }
            })
            .collect();
        if self.open {
            parts.push("..".to_owned());
        }
        format!("{{{}}}", parts.join(", "))
    }
}

impl Type {
    /// The type as written, with no spans: two types that spell the same
    /// compare equal here wherever they were written (`List[(int, L)]`,
    /// `int ! {Bad(str)}`). A const argument, which this reader does not
    /// evaluate, spells `…`.
    #[must_use]
    pub fn spelling(&self) -> String {
        match &*self.kind {
            TypeKind::Path { path, args } if args.is_empty() => path.spelling(),
            TypeKind::Path { path, args } => {
                let args: Vec<String> = args
                    .iter()
                    .map(|arg| match arg {
                        TypeArg::Type(ty) => ty.spelling(),
                        TypeArg::Expr(_) => "…".to_owned(),
                    })
                    .collect();
                format!("{}[{}]", path.spelling(), args.join(", "))
            }
            TypeKind::ErrorUnion(ty) => format!("!{}", ty.spelling()),
            TypeKind::Fallible { ty, row } => format!("{} ! {}", ty.spelling(), row.spelling()),
            TypeKind::Prefixed { kw, ty } => {
                let kw = match kw {
                    PrefixTypeKw::Shared => "shared",
                    PrefixTypeKw::Handle => "handle",
                    PrefixTypeKw::Weak => "weak",
                    PrefixTypeKw::Distinct => "distinct",
                };
                format!("{kw} {}", ty.spelling())
            }
            TypeKind::RawPointer(ty) => format!("*{}", ty.spelling()),
            TypeKind::Dyn(path) => format!("dyn {}", path.spelling()),
            TypeKind::Tuple(parts) => format!("({})", Type::list(parts)),
            TypeKind::Fn { params, ret } => {
                let head = format!("fn({})", Type::list(params));
                match ret {
                    None => head,
                    Some(ret) => match &ret.row {
                        None => format!("{head} -> {}", ret.ty.spelling()),
                        Some(row) => {
                            format!("{head} -> {} ! {}", ret.ty.spelling(), row.spelling())
                        }
                    },
                }
            }
            TypeKind::TypeOfTypes => "type".to_owned(),
            TypeKind::Region => "region".to_owned(),
        }
    }

    fn list(types: &[Type]) -> String {
        types
            .iter()
            .map(Type::spelling)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// `prefix_type_kw ::= 'shared' | 'handle' | 'weak' | 'distinct'`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefixTypeKw {
    Shared,
    Handle,
    Weak,
    Distinct,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeKind {
    /// `path type_args?` — `Map[str, int]`, `wrapping[u32]`.
    Path {
        path: Path,
        args: Vec<TypeArg>,
    },
    /// `'!' type` — the error-union constructor (`[gram.amb.bang]`).
    ErrorUnion(Type),
    /// `type '!' error_row` — the postfix row, first-class in **every** type
    /// position since the grammar (`[gram.type]`, adopted from wolf-std
    /// F-0002 / wolf-lang#3): `fn or(v: int ! {none}, d: int)`,
    /// `let a: int ! {none} = miss()`.
    Fallible {
        ty: Type,
        row: ErrorRow,
    },
    Prefixed {
        kw: PrefixTypeKw,
        ty: Type,
    },
    /// `'*' type`, raw pointer, unsafe tier.
    RawPointer(Type),
    Dyn(Path),
    Tuple(Vec<Type>),
    Fn {
        params: Vec<Type>,
        ret: Option<RetType>,
    },
    /// `type`, the type of types (comptime).
    TypeOfTypes,
    /// `region`, the type of first-class regions (X4).
    Region,
}

/// `type_arg ::= type | expr` — const generics, disambiguated in sema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeArg {
    Type(Type),
    Expr(Box<Expr>),
}

// ---------------------------------------------------------------------------
// Patterns
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    pub kind: Box<PatKind>,
    pub span: Span,
    pub anchor: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatKind {
    Wildcard,
    Literal(Box<Expr>),
    Binding(Ident),
    /// A bare dotted `path` — `Color.Green`, `io.Eof` — matching a
    /// constructor that carries nothing (`[gram.pat.nullary]`, wolf-lang#358,
    /// wolf-interp#107). Always two or more segments: a single identifier is
    /// [`PatKind::Binding`], whose own resolution rule already reads an
    /// in-scope variant or a declared tag. Arity is the checker's question
    /// (E0808 for a payload variant written bare); this machine answers it
    /// when a value meets the arm.
    Path(Path),
    /// `path '(' pattern,* ')'` — payload binding, `BadDigit(e)`.
    Variant {
        path: Path,
        fields: Vec<Pattern>,
    },
    Tuple(Vec<Pattern>),
    /// `path '{' field_pat (',' field_pat)* ','? '..'? '}'` — a struct
    /// pattern (`[gram.pat.struct]`, s129/#179): takes a struct apart by
    /// field name. `rest` is the trailing `..`, which ignores every field
    /// the pattern does not name; without it the pattern must name every
    /// field of the struct (the same loud default a struct literal lives
    /// under).
    Struct {
        path: Path,
        fields: Vec<FieldPat>,
        rest: bool,
    },
    /// `IDENT '@' closed_pattern`
    At {
        name: Ident,
        pattern: Pattern,
    },
    /// `closed_pattern ('|' closed_pattern)*` — never nested inside an
    /// or-pattern, which is what "closed" buys (`[gram.pat]`).
    Or(Vec<Pattern>),
    /// `literal ('..' | '..=') literal` — a range pattern
    /// (`[gram.pat.range]`, s147/#287). `lo..hi` matches every value from
    /// `lo` up to but not including `hi`; `lo..=hi` includes `hi`.
    ///
    /// Both endpoints are literals of one type: an integer literal, on every
    /// integer primitive a literal pattern may already be written against, or
    /// a `char` literal ordered by scalar value (`[type.char.order]`). There
    /// are **no open ends** — `..hi` and `lo..` are the slice spellings of
    /// `[gram.expr.primary]`, not patterns, and the parser refuses them here
    /// by name. A range is a test, never a binding: it binds nothing, which
    /// is why every binding walk treats it exactly as it treats a literal.
    Range {
        lo: Box<Expr>,
        hi: Box<Expr>,
        /// `..=` — the high end is included.
        inclusive: bool,
    },
}

/// `field_pat ::= IDENT (':' pattern)?` (`[gram.pat.struct]`).
///
/// The shorthand (`pattern: None`) binds the field's value under the field's
/// own name — `x` is `x: x`; `IDENT ':' pattern` matches the field against
/// any pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldPat {
    pub name: Ident,
    pub pattern: Option<Pattern>,
    pub span: Span,
}

// ---------------------------------------------------------------------------
// Statements & blocks
// ---------------------------------------------------------------------------

/// `block ::= '{' stmt* expr? '}'` (`[gram.expr.block]`).
///
/// The tail expression is the block's value. A trailing statement that is an
/// expression *is* the tail: `[gram.lex.newline]` inserts a terminator after
/// the last line of a block, and Go's rule 2 ("a terminator may be omitted
/// before a closing `}`") makes that terminator meaningless — so the corpus's
/// `tally\n}` and `sum\n}` are values, not discarded statements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stmt {
    pub attrs: Vec<Attribute>,
    pub kind: StmtKind,
    pub span: Span,
    pub anchor: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StmtKind {
    Binding(Box<Binding>),
    /// `place assign_op expr TERM`. Assignment is a **statement**, not an
    /// expression (`[gram.expr.assign]`); "place" is checked in sema, not here.
    ///
    /// `take` is the one mode an assignment may spell, and only as
    /// `index_place '=' 'take' expr` (wolf-lang#438, ruled 2026-09-24): the
    /// stored value MOVES, where a plain index store COPIES it
    /// (`[mem.region.edge.elem]`). `take` is `true` for exactly that form.
    Assign {
        place: Expr,
        op: AssignOp,
        value: Expr,
        take: bool,
    },
    Defer {
        on_error: bool,
        expr: Expr,
    },
    /// `assume noalias e, e (, e)*` (`[gram.expr.unsafe]`).
    AssumeNoalias(Vec<Expr>),
    Expr(Expr),
    Item(Box<Item>),
}

// ---------------------------------------------------------------------------
// Expressions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expr {
    pub kind: Box<ExprKind>,
    pub span: Span,
    pub anchor: &'static str,
}

impl Expr {
    /// Parentheses do not change a declaration-backed callee's identity.
    pub(crate) fn ungrouped(&self) -> &Expr {
        match &*self.kind {
            ExprKind::Group(inner) => inner.ungrouped(),
            _ => self,
        }
    }

    /// Classify the source if-chain through its normative header block,
    /// without treating an ordinary author's block as another chain arm.
    pub(crate) fn if_chain_branch(&self) -> &Expr {
        if self.anchor == "gram.expr.if.head"
            && let ExprKind::Block(block) = &*self.kind
            && let Some(tail) = block.tail.as_deref()
        {
            return tail.if_chain_branch();
        }
        self
    }

    /// The written condition retained in a source-backed while desugaring.
    pub(crate) fn while_header_condition(&self) -> Option<&Expr> {
        if self.anchor != "gram.expr.if.head" {
            return None;
        }
        let ExprKind::Loop { body } = &*self.kind else {
            return None;
        };
        let StmtKind::Expr(test) = &body.stmts.get(1)?.kind else {
            return None;
        };
        let ExprKind::If { cond, .. } = &*test.kind else {
            return None;
        };
        match &*cond.kind {
            ExprKind::Unary {
                op: UnOp::Not,
                operand,
            } => Some(operand),
            _ => None,
        }
    }

    /// `index_place ::= expr '[' expr ']'` (`[gram.expr.assign]`): a
    /// container element named by one plain subscript — the only place a
    /// store may spell `take` at, and the place a plain store COPIES into
    /// (`[mem.region.edge.elem]`, wolf-lang#438). A generic application or a
    /// moded subscript is not one.
    #[must_use]
    pub fn is_index_place(&self) -> bool {
        matches!(
            &*self.kind,
            ExprKind::BracketApply { args, .. }
                if matches!(args.as_slice(), [IndexArg::Value(arg)] if arg.mode.is_none())
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    /// `!` — unary not (`[gram.amb.bang]`, expression position).
    Not,
    Neg,
    /// `&` — a Tier-0 local borrow, second-class at function boundaries.
    Borrow,
    /// `&mut`
    BorrowMut,
    /// `*` — raw-pointer deref, unsafe tier.
    Deref,
    Move,
    Copy,
    /// `shared` — creates a Tier-2 RC cell from a value.
    Shared,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Mul,
    Div,
    Rem,
    Add,
    Sub,
    Shl,
    Shr,
    BitAnd,
    BitXor,
    BitOr,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    /// `<=>`
    Cmp,
    And,
    Or,
}

/// `call_arg ::= ('mut' | 'take')? expr` — call-site modes are grammar (X1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arg {
    pub mode: Option<ParamMode>,
    pub expr: Expr,
    pub span: Span,
}

/// `index_arg ::= call_arg | prefix_type_kw type | 'region'`.
///
/// `e[…]` is **one** postfix form (`[gram.amb.brackets]`): index or generic
/// application is sema's call, so the tree records the shape and nothing
/// more. The `Type` arm exists only for the two forms no expression can spell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexArg {
    Value(Arg),
    Type(Type),
}

/// `member ::= IDENT | INT | reserved_kw` — member position is
/// keyword-transparent (`[gram.expr.primary]`): `.take(n)` and `s.spawn(…)`
/// parse because member names live in their own namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Member {
    Named(Ident),
    /// Tuple access: `pair.0`.
    Index(u64, Span),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldInit {
    pub name: Ident,
    /// The field's value. The `Point { x }` shorthand is parsed as its
    /// longhand `Point { x: x }` — the value is the one-segment path `x`,
    /// spanning the name — so every pass reads it exactly as it reads the
    /// longhand (wolf-interp#159; wolf-lang#488's reading, wolffe-lang/wolf-lang#486).
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosureParam {
    pub mode: Option<ParamMode>,
    pub name: Ident,
    pub ty: Option<Type>,
    pub span: Span,
}

/// `region_strategy ::= 'rc' | 'pool' '(' type ')'` — contextual keywords
/// (`[gram.inv.ctx]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegionStrategy {
    Rc(Span),
    Pool { ty: Type, span: Span },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
    /// Whether the body was written as a block — the arm-separator rule turns
    /// on it (`[gram.expr.flow]`).
    pub block_bodied: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectArm {
    pub kind: SelectArmKind,
    pub body: Expr,
    pub block_bodied: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectArmKind {
    /// `pattern 'from' expr`
    Recv { pattern: Pattern, channel: Expr },
    /// `'timeout' '(' expr ')'`
    Timeout(Expr),
}

/// `asm_operand ::= IDENT '=' asm_dir '(' asm_constraint ')' expr
///                | asm_dir '(' asm_constraint ')' expr`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsmOperand {
    pub name: Option<Ident>,
    pub direction: AsmDir,
    pub constraint: Ident,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsmDir {
    In,
    Out,
    InOut,
    LateOut,
}

/// The `else` defaulting operator's right-hand side (`[gram.expr.primary]`,
/// tier 15).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElseHandler {
    /// `expr else block`
    Block(Block),
    /// `expr else expr`
    Expr(Expr),
    /// `expr else |pat| (expr | block)` — `closed_pattern`, so the or-bar and
    /// the closing delimiter stay unambiguous (`[gram.pat]`).
    Handler { pattern: Pattern, body: Expr },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExprKind {
    Int(String),
    Float(String),
    Bool(bool),
    /// A `char` literal, already decoded by the lexer (`[gram.lex.char]`):
    /// one Unicode scalar value, whatever its source spelling.
    Char(char),
    Str(Box<StrLit>),
    Path(Path),
    /// `_` — the wildcard, legal in patterns and as an asm/discard position.
    Wildcard,

    StructLit {
        path: Path,
        fields: Vec<FieldInit>,
    },
    Tuple(Vec<Expr>),
    /// `(e)` grouping. Kept distinct from a 1-tuple: `(a,)` is the one-tuple,
    /// `(a)` is `a` in parentheses — and the difference is what makes
    /// `if x == (Point { x: 0 })` legal where the bare literal is not
    /// (`[gram.amb.structlit]`).
    Group(Expr),
    Block(Block),

    Unary {
        op: UnOp,
        operand: Expr,
    },
    Binary {
        op: BinOp,
        lhs: Expr,
        rhs: Expr,
    },
    Cast {
        expr: Expr,
        ty: Type,
    },

    Call {
        callee: Expr,
        args: Vec<Arg>,
    },
    /// `e[…]` — index or generic application, one shape
    /// (`[gram.amb.brackets]`).
    BracketApply {
        base: Expr,
        args: Vec<IndexArg>,
        /// The subscript origin in lexical force at this site — 0 or 1
        /// (`[gram.expr.index.origin]`). Stamped by the parser, which
        /// is the only tier that knows the marker scopes; 0 is today's
        /// language and the absent-marker default.
        origin: u8,
    },
    Member {
        base: Expr,
        member: Member,
    },
    /// `'(' param_mode expr ')'` — the X1 moded receiver (§3.3, 131da77):
    /// `(mut p).norm()`, `(take conn).close()`. Receiver position **only**:
    /// the parser admits it solely where a `.` member follows the closing
    /// `)`; detached it is E0210, so this node always sits under a
    /// [`ExprKind::Member`] base.
    ModedReceiver {
        mode: ParamMode,
        place: Expr,
    },
    /// Postfix `?` — error propagation.
    Try(Expr),

    /// `[e, …]` — a list literal (`[gram.expr.list]`, wolf-lang#357). A `[` that
    /// BEGINS a primary opens one; a `[` that follows an expression is
    /// [`ExprKind::BracketApply`]. Position decides, never lookahead.
    List(Vec<Expr>),

    Range {
        start: Option<Expr>,
        end: Option<Expr>,
        inclusive: bool,
    },
    /// `^n` — a from-end endpoint: `s[^1]`, `s[..^1]`. There is no `..^`
    /// operator.
    FromEnd(Expr),

    ElseDefault {
        expr: Expr,
        handler: Box<ElseHandler>,
    },

    If {
        cond: Expr,
        then: Block,
        otherwise: Option<Expr>,
    },
    Match {
        scrutinee: Expr,
        arms: Vec<MatchArm>,
    },
    For {
        pattern: Pattern,
        iter: Expr,
        body: Block,
    },
    While {
        cond: Expr,
        body: Block,
    },
    Loop {
        body: Block,
    },
    /// `break`/`continue` target the innermost loop — there are no labels at v1
    /// (`[gram.expr.flow]`).
    Return(Option<Expr>),
    Break(Option<Expr>),
    Continue,

    Closure {
        params: Vec<ClosureParam>,
        body: Expr,
        block_bodied: bool,
    },

    /// `region tmp { … }` — create, scope, free at `}`; the name is optional so
    /// `freeze region { … }` builds anonymously and promotes (X4).
    RegionSugar {
        name: Option<Ident>,
        /// `region r(cap: n) { … }` (`[mem.region.cap.1]`): the creation-time
        /// byte budget. The cap parenthesis follows the NAME, which is what
        /// keeps the anonymous sugar unambiguous — `region (cap: n)` with no
        /// name is the value form, by the grammar's own disambiguation.
        cap: Option<Expr>,
        strategy: Option<RegionStrategy>,
        body: Block,
    },
    /// `region()`, `region(rc)`, `region(cap: n)`, `region(rc, cap: n)` — the
    /// first-class value form (X4). Strategy first, cap last.
    RegionValue {
        strategy: Option<RegionStrategy>,
        cap: Option<Expr>,
    },
    /// `in r { … }` — allocations in the block land in `r`.
    In {
        region: Expr,
        body: Block,
    },
    /// `freeze r` — promote to deep-immutable.
    Freeze(Expr),

    Scope {
        name: Option<Ident>,
        body: Block,
    },
    /// `spawn proc worker(args)`. Task spawning is a *method* on a scope
    /// handle; only procs have a keyword (`[gram.expr.conc]`).
    SpawnProc {
        path: Path,
        args: Vec<Arg>,
    },
    Select {
        arms: Vec<SelectArm>,
    },
    /// `when (a, b) { … }` — ≥2 operands by grammar.
    When {
        operands: Vec<Expr>,
        body: Block,
    },

    Unsafe {
        body: Block,
    },
    /// `unsafe c [captures] { … }` — the body is opaque token text to wolf
    /// (`[gram.expr.unsafe]`); its meaning is c10's.
    UnsafeC {
        captures: Vec<Ident>,
        body_span: Span,
    },
    Asm {
        template: Box<StrLit>,
        operands: Vec<AsmOperand>,
    },
    /// `borrow r from ptr`
    Borrow {
        place: Expr,
        from: Expr,
    },
}

#[cfg(test)]
impl Clone for FnDecl {
    fn clone(&self) -> FnDecl {
        copies::count();
        FnDecl {
            quals: self.quals.clone(),
            name: self.name.clone(),
            generics: self.generics.clone(),
            params: self.params.clone(),
            variadic: self.variadic,
            ret: self.ret.clone(),
            body: self.body.clone(),
            span: self.span,
        }
    }
}

/// How often a function's body was copied on this thread: a declaration, or
/// a closure's own (wolf-interp#466).
#[cfg(test)]
pub(crate) mod copies {
    use std::cell::Cell;

    thread_local! {
        static BODIES: Cell<usize> = const { Cell::new(0) };
    }

    pub fn count() {
        BODIES.set(BODIES.get() + 1);
    }

    /// The count so far, which starts again from nothing.
    pub fn take() -> usize {
        BODIES.replace(0)
    }
}
