//! A `match` over a fallible value, and a `?` under a `defer` — the static
//! readings of the fallible-match and `defer` rulings of 2026-10-02 (#168;
//! wolffe-lang/wolf-lang#497 and #498).
//!
//! **`[type.row.match]`** (the clause wolf-lang#510 writes): the scrutinee
//! has type `T ! {row}`; an arm is a *row arm* (a tag of the row by name,
//! binding its payload when it has one: `none => …`, `Io(e) => …`) or a
//! *value arm* (any pattern over `T`); an identifier that names a tag of the
//! scrutinee's row is a row arm, anything else a value pattern; `_` covers
//! what is left on both halves; the match must cover every tag of the row
//! and the whole of `T`, and E0801 names the missing tag or the uncovered
//! value half; the row is consumed; a tag that is also a constructor name
//! reachable from `T` is **E0816**, refused by name whether or not an arm
//! spells it, never guessed (wolf-lang#510, wolf-lang PR #510); an or-pattern mixing
//! a row arm with a value pattern, or an `@`-binding at the top of an arm,
//! is refused by name.
//!
//! **`[type.row.defer]`** (wolf-lang#509 — wolf-lang PR #509): a `?`
//! inside a `defer` or `errdefer` expression is **E0611** at compile time on
//! every machine; the refusal reads the whole deferred expression (a call
//! argument, an interpolation hole, a binding, a block), and a `?` inside a
//! closure defined under the `defer` is that closure's own propagation.
//!
//! # What this machine can know
//!
//! Sema-lite (`sema`) checks no types, so the one question both rulings turn
//! on — *is this scrutinee a `T ! {row}`?* — is answered from what a
//! signature or a binding spells, and from nothing else: a call to a module
//! `fn` (own or `use`d) by its declared return row, a call to a builtin with
//! a declared row, a `Map` index (`V ! {none}`, `[mem.map.absent]`), a local
//! bound by such an initializer or by a `T ! {row}` annotation, and a
//! parenthesized one. A method call, a closure call, an operator — anything
//! the reader cannot name — is **not** statically fallible, and a `match`
//! over it keeps the behaviour it had before this module existed. The sema
//! boundary's rule: a guess never becomes a verdict.
//!
//! One reader serves three callers, so they cannot drift: the evaluator
//! (`eval::Machine` dispatches a row value to the row arms and a value to the
//! value arms), the lint (a row arm is not a binder; E0802 says nothing about
//! a row match) and the resolve-rung checks here ([`row_match_check`] for
//! E0801 and E0816, and for E0602 at an annotated binding and at a `?` whose
//! operand raises a tag the enclosing function's declared row lacks
//! (wolf-interp#400), [`by_name_refusal`] for the shapes the clause refuses by
//! name, [`defer_try_check`] for E0611).

pub(crate) mod adapter;

use std::collections::BTreeMap;

use crate::ast::{
    Binding, Block, ElseHandler, Expr, ExprKind, FnDecl, IndexArg, Item, ItemKind, MatchArm,
    ParamKind, PatKind, Path, Pattern, RetType, Stmt, StmtKind, StrPart, Type, TypeArg, TypeKind,
};
use crate::diag::{Diag, Span};
use crate::sema::{Def, Module, Program};

/// What a binding or an expression is statically known to hold, as far as
/// this reader can tell from a signature or an annotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Known {
    /// A `T ! {row}`.
    Fallible(RowTy),
    /// A `Map[K, V]`: an index of it is `V ! {none}`.
    Map { value: Type },
}

/// A fallible type, read off a signature: its row and, when spelled, its ok
/// type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowTy {
    /// The row's single-segment tags, in declaration order. A qualified
    /// entry (`io.Eof`) is not a tag this reader names, so a row spelling
    /// one is never judged exhaustive — see [`RowTy::open`].
    pub tags: Vec<String>,
    /// The row needs a `_`: it is open (`..`), or spells an entry this reader
    /// cannot name.
    pub open: bool,
    /// The ok type `T`, when a signature spells it (a builtin's row carries
    /// none).
    pub ok: Option<Type>,
}

impl RowTy {
    /// `{none, stale}` — the row as a diagnostic spells it.
    #[must_use]
    pub fn render(&self) -> String {
        let mut parts = self.tags.clone();
        if self.open {
            parts.push("..".to_owned());
        }
        format!("{{{}}}", parts.join(", "))
    }
}

/// The row a `type ! error_row` spells, with the ok type beside it.
fn row_of(ty: &Type, row: &crate::ast::ErrorRow) -> RowTy {
    let mut tags = Vec::new();
    let mut unnamed = false;
    for entry in &row.entries {
        match entry.path.segments.as_slice() {
            [segment] => tags.push(segment.name.clone()),
            _ => unnamed = true,
        }
    }
    RowTy {
        tags,
        open: row.open || unnamed,
        ok: Some(ty.clone()),
    }
}

/// What an annotation or a parameter type says the binding holds.
#[must_use]
pub fn known_of_type(ty: &Type) -> Option<Known> {
    match &*ty.kind {
        TypeKind::Fallible { ty: inner, row } => Some(Known::Fallible(row_of(inner, row))),
        // `!T`: the error-union constructor with no row spelled — open.
        TypeKind::ErrorUnion(inner) => Some(Known::Fallible(RowTy {
            tags: Vec::new(),
            open: true,
            ok: Some(inner.clone()),
        })),
        TypeKind::Path { path, args } => {
            let [head] = path.segments.as_slice() else {
                return None;
            };
            if head.name != "Map" {
                return None;
            }
            let [_, TypeArg::Type(value)] = args.as_slice() else {
                return None;
            };
            Some(Known::Map {
                value: value.clone(),
            })
        }
        _ => None,
    }
}

/// The row a declared return type spells, in either spelling: `-> T ! {row}`
/// folded into the type, or `ret_type`'s own `'!' error_row`.
#[must_use]
pub fn fallible_of_ret(ret: &RetType) -> Option<RowTy> {
    match (&ret.row, &*ret.ty.kind) {
        (Some(row), _) => Some(row_of(&ret.ty, row)),
        (None, _) => match known_of_type(&ret.ty) {
            Some(Known::Fallible(row)) => Some(row),
            _ => None,
        },
    }
}

/// The row a declared `fn` returns.
#[must_use]
pub fn fallible_of_decl(decl: &FnDecl) -> Option<RowTy> {
    decl.ret.as_ref().and_then(fallible_of_ret)
}

/// The row a module `fn` returns, as a caller reads it: the spelled row, or
/// — for `-> !T` — the private row its body infers (#177,
/// wolffe-lang/wolf-interp#176; `rowinfer`), closed. A body this machine
/// cannot read keeps `{..}`, 0.1.44's reading.
#[must_use]
pub fn fallible_of_fn(program: &Program, module: &str, decl: &FnDecl) -> Option<RowTy> {
    if let Some(ok) = decl.ret.as_ref().and_then(crate::rowinfer::inferred_ok)
        && let Some(tags) = crate::rowinfer::row_of(program, module, &decl.name.name)
    {
        return Some(RowTy {
            tags,
            open: false,
            ok: Some(ok.clone()),
        });
    }
    fallible_of_decl(decl)
}

/// The callee a call's path names, at the resolve rung: the module's own
/// `fn`, a `use`d module's `pub fn`, or an ambient builtin with a declared
/// row. A single-segment name a LOCAL shadows is the caller's question
/// (`locals` is asked first by [`known_of_expr`]'s callers).
#[must_use]
pub fn callee_row(program: &Program, module: &str, path: &Path) -> Option<RowTy> {
    match path.segments.as_slice() {
        [name] => {
            if let Some(Def::Fn(decl)) = program.lookup(module, &name.name, false) {
                return fallible_of_fn(program, module, decl);
            }
            let row = crate::eval::builtin::declared_row(&name.name);
            (!row.is_empty()).then(|| RowTy {
                tags: row.iter().map(|tag| (*tag).to_owned()).collect(),
                open: false,
                ok: None,
            })
        }
        [head, name] => {
            let home = program.modules.get(module)?;
            let target = home
                .use_paths
                .iter()
                .find(|(bound, _)| bound == &head.name)
                .map(|(_, segments)| segments.join("."))
                .or_else(|| {
                    program
                        .modules
                        .contains_key(&head.name)
                        .then(|| head.name.clone())
                })?;
            match program.lookup(&target, &name.name, true) {
                Some(Def::Fn(decl)) => fallible_of_fn(program, &target, decl),
                _ => None,
            }
        }
        _ => None,
    }
}

/// A row as `?`'s width check reads it (wolf-interp#400): every entry by its
/// whole spelling, through every layer, and whether a layer is open.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WidthRow {
    /// The tags, each once, in the order written. An entry that names no
    /// alias is one tag (`[gram.item.error]`'s bare spelling), a qualified
    /// one (`disk.Nope`) by its whole spelling.
    tags: Vec<String>,
    /// Only entries whose payloads have concrete, comparable spellings.
    shapes: BTreeMap<String, String>,
    /// A layer spells `..`.
    open: bool,
}

/// A shared structural tag has one payload. Do not compare unresolved
/// names, aliases, type parameters or computed types by source spelling.
fn scalar_shape(entry: &crate::ast::RowEntry) -> Option<String> {
    if !entry.path.is_single() {
        return None;
    }
    for ty in &entry.payload {
        let TypeKind::Path { path, args } = &*ty.kind else {
            return None;
        };
        if !path.is_single()
            || !args.is_empty()
            || !matches!(
                path.segments[0].name.as_str(),
                "bool"
                    | "byte"
                    | "char"
                    | "str"
                    | "int"
                    | "uint"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "i64"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "f32"
                    | "f64"
            )
        {
            return None;
        }
    }
    Some(crate::sema::tag_spelling(entry))
}

/// `[gram.type.row.flatten]`: read nested result rows from the inside
/// out, blaming the outer entry that disagrees. The tags have already
/// gone through the alias check. Never attribute a rewritten entry's
/// span to the signature if it comes from another declaration.
fn nested_result_conflict(ret: &RetType) -> Option<Diag> {
    let mut rows = Vec::new();
    rows.extend(ret.row.as_ref());
    let mut ty = &ret.ty;
    loop {
        match &*ty.kind {
            TypeKind::Fallible { ty: inner, row } => {
                rows.push(row);
                ty = inner;
            }
            TypeKind::ErrorUnion(inner) => ty = inner,
            _ => break,
        }
    }
    if rows.len() < 2 {
        return None;
    }
    let mut shapes = BTreeMap::new();
    for row in rows.into_iter().rev() {
        for entry in &row.entries {
            if entry.span.start < row.span.start || entry.span.end > row.span.end {
                continue;
            }
            let Some(shape) = scalar_shape(entry) else {
                continue;
            };
            let tag = entry.path.spelling();
            if let Some(earlier) = shapes.insert(tag.clone(), shape.clone())
                && earlier != shape
            {
                return Some(Diag::new(
                    "E0609",
                    entry.span,
                    "gram.type.row.flatten",
                    format!(
                        "the tag `{tag}` has different payloads in this nested row: `{earlier}` and `{shape}`; use distinct tags or a nominal wrapper"
                    ),
                ));
            }
        }
    }
    None
}

/// The row a declared type spells for `?`'s width check, through every
/// layer (`[gram.type.row.flatten]`: `T ! {a} ! {b}` is `T ! {a ∪ b}`, and
/// `!T ! {row}` is `T ! {row}`), with a `ret_type`'s own `! row` beside it.
/// `None` when it spells no row: a plain `T`, or `!T` alone, whose row is
/// inferred and grows with every `?`.
fn width_row_of(ty: &Type, own: Option<&crate::ast::ErrorRow>) -> Option<WidthRow> {
    fn push(row: &crate::ast::ErrorRow, out: &mut WidthRow) {
        out.open |= row.open;
        for entry in &row.entries {
            let tag = entry
                .path
                .segments
                .iter()
                .map(|segment| segment.name.as_str())
                .collect::<Vec<_>>()
                .join(".");
            if out.tags.contains(&tag) {
                // Multiple layers are checked at the declaration, not at `?`.
                out.shapes.remove(&tag);
            } else {
                if let Some(shape) = scalar_shape(entry) {
                    out.shapes.insert(tag.clone(), shape);
                }
                out.tags.push(tag);
            }
        }
    }
    let mut out = WidthRow {
        tags: Vec::new(),
        shapes: BTreeMap::new(),
        open: false,
    };
    let mut spelled = false;
    if let Some(row) = own {
        spelled = true;
        push(row, &mut out);
    }
    let mut layer = ty;
    loop {
        match &*layer.kind {
            TypeKind::Fallible { ty: inner, row } => {
                spelled = true;
                push(row, &mut out);
                layer = inner;
            }
            TypeKind::ErrorUnion(inner) => layer = inner,
            _ => break,
        }
    }
    spelled.then_some(out)
}

/// The module `fn` a call's path names, with the module it lives in: the
/// module's own `fn`, or a `use`d module's `pub fn` ([`callee_row`]'s
/// resolution). A builtin, a nested `fn` or anything else is `None`.
fn callee_decl<'p>(
    program: &'p Program,
    module: &str,
    path: &Path,
) -> Option<(String, &'p FnDecl)> {
    match path.segments.as_slice() {
        [name] => match program.lookup(module, &name.name, false) {
            Some(Def::Fn(decl)) => Some((module.to_owned(), &**decl)),
            _ => None,
        },
        [head, name] => {
            let home = program.modules.get(module)?;
            let target = home
                .use_paths
                .iter()
                .find(|(bound, _)| bound == &head.name)
                .map(|(_, segments)| segments.join("."))
                .or_else(|| {
                    program
                        .modules
                        .contains_key(&head.name)
                        .then(|| head.name.clone())
                })?;
            match program.lookup(&target, &name.name, true) {
                Some(Def::Fn(decl)) => Some((target, &**decl)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// A bracket argument read as a type: `Map[str, int]()` parses its arguments
/// as EXPRESSIONS where a bare name is ambiguous (`[gram.amb.brackets]`), so
/// a single-segment path there is the type it spells.
fn type_of_index_arg(arg: &IndexArg) -> Option<Type> {
    match arg {
        IndexArg::Type(ty) => Some(ty.clone()),
        IndexArg::Value(arg) => match &*arg.expr.kind {
            ExprKind::Path(path) => Some(Type {
                kind: Box::new(TypeKind::Path {
                    path: path.clone(),
                    args: Vec::new(),
                }),
                span: arg.expr.span,
                anchor: "gram.type",
            }),
            _ => None,
        },
    }
}

/// What an expression is statically known to hold: the reader both machines
/// share. `locals` answers for a single-segment name (what its binding
/// recorded), `callee` for a call's path.
#[must_use]
pub fn known_of_expr(
    expr: &Expr,
    locals: &dyn Fn(&str) -> Option<Known>,
    callee: &dyn Fn(&Path) -> Option<RowTy>,
) -> Option<Known> {
    match &*expr.kind {
        ExprKind::Group(inner) => known_of_expr(inner, locals, callee),
        ExprKind::Path(path) if path.is_single() => locals(&path.segments[0].name),
        ExprKind::Call { callee: head, .. } => match &*head.kind {
            ExprKind::Path(path) => {
                // A local shadows an item of the same name.
                if path.is_single() && locals(&path.segments[0].name).is_some() {
                    return None;
                }
                callee(path).map(Known::Fallible)
            }
            // `Map[K, V]()` — the constructor names the map's type.
            ExprKind::BracketApply { base, args, .. } => {
                let ExprKind::Path(path) = &*base.kind else {
                    return None;
                };
                let [head] = path.segments.as_slice() else {
                    return None;
                };
                if head.name != "Map" {
                    return None;
                }
                let [_, value] = args.as_slice() else {
                    return None;
                };
                Some(Known::Map {
                    value: type_of_index_arg(value)?,
                })
            }
            _ => None,
        },
        // `m[k]` on a `Map`: `V ! {none}` (`[mem.map.absent]`).
        ExprKind::BracketApply { base, args, .. } => {
            let [IndexArg::Value(arg)] = args.as_slice() else {
                return None;
            };
            if matches!(&*arg.expr.kind, ExprKind::Range { .. }) {
                return None;
            }
            match known_of_expr(base, locals, callee)? {
                Known::Map { value } => Some(Known::Fallible(RowTy {
                    tags: vec!["none".to_owned()],
                    open: false,
                    ok: Some(value),
                })),
                Known::Fallible(_) => None,
            }
        }
        _ => None,
    }
}

/// The row a `match` scrutinee is statically known to carry — `Some` exactly
/// when the match is a ROW MATCH under `[type.row.match]`.
#[must_use]
pub fn fallible_of_expr(
    expr: &Expr,
    locals: &dyn Fn(&str) -> Option<Known>,
    callee: &dyn Fn(&Path) -> Option<RowTy>,
) -> Option<RowTy> {
    match known_of_expr(expr, locals, callee)? {
        Known::Fallible(row) => Some(row),
        Known::Map { .. } => None,
    }
}

/// What a binding statically records for its name: the annotation first,
/// the initializer's reading otherwise.
#[must_use]
pub fn known_of_binding(
    binding: &Binding,
    locals: &dyn Fn(&str) -> Option<Known>,
    callee: &dyn Fn(&Path) -> Option<RowTy>,
) -> Option<Known> {
    if let Some(ty) = &binding.ty {
        // `let a: !int = f()` — the annotation spells no row, so the binding
        // holds its initializer's where that is known (#177, #176); `{..}`
        // otherwise.
        if let TypeKind::ErrorUnion(ok) = &*ty.kind
            && let Some(Known::Fallible(row)) = known_of_expr(&binding.value, locals, callee)
        {
            return Some(Known::Fallible(RowTy {
                ok: Some(ok.clone()),
                ..row
            }));
        }
        return known_of_type(ty);
    }
    known_of_expr(&binding.value, locals, callee)
}

/// Which half of a row match an arm's pattern belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Half {
    /// A row arm: the tags it names (one, or an or-pattern's several).
    Row(Vec<String>),
    /// `_` — both halves.
    Both,
    /// A value arm: any pattern over `T`.
    Value,
    /// An or-pattern mixing a row arm with a value arm. Tried on both halves
    /// by the evaluator; never judged statically.
    Mixed,
}

/// An identifier that names a tag of the row is a row arm; a payload pattern
/// whose head names one too; `_` is both; anything else is a value pattern.
#[must_use]
pub fn arm_half(pattern: &Pattern, tags: &[String]) -> Half {
    match &*pattern.kind {
        PatKind::Wildcard => Half::Both,
        PatKind::Binding(ident) if tags.contains(&ident.name) => {
            Half::Row(vec![ident.name.clone()])
        }
        PatKind::Variant { path, .. }
            if path.is_single() && tags.iter().any(|tag| *tag == path.segments[0].name) =>
        {
            Half::Row(vec![path.segments[0].name.clone()])
        }
        PatKind::At { pattern, .. } => arm_half(pattern, tags),
        PatKind::Or(alternatives) => {
            let mut rows = Vec::new();
            let mut values = false;
            for alternative in alternatives {
                match arm_half(alternative, tags) {
                    Half::Both => return Half::Both,
                    Half::Row(names) => rows.extend(names),
                    Half::Value => values = true,
                    Half::Mixed => return Half::Mixed,
                }
            }
            match (rows.is_empty(), values) {
                (false, false) => Half::Row(rows),
                (true, _) => Half::Value,
                (false, true) => Half::Mixed,
            }
        }
        _ => Half::Value,
    }
}

/// How one bare name in a `match` arm reads, statically (#356).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmName {
    /// It tests a case and binds nothing (`[gram.pat.nullary.scope]`).
    Tests,
    /// It binds, whatever the scrutinee holds.
    Binds,
    /// This reader cannot tell: the value there may be an error value
    /// whose row this reader does not see, or a case of an enum another
    /// module declares. A check that would refuse on either reading alone
    /// says nothing here.
    Unsure,
}

/// What the value at one position of an arm is statically known to be.
enum Held<'e> {
    /// A fallible value whose row's tags are these.
    Row(Vec<String>),
    /// No error value can stand here: a literal, an operator's result, a
    /// value of a declared type that is not fallible, or anything under a
    /// variant or struct pattern, whose type a declaration fixes.
    Value,
    /// A tuple literal's elements, each read in its own right.
    Tuple(&'e [Expr]),
    /// A declared tuple type's elements.
    Types(Vec<Type>),
    Unknown,
}

/// What [`arm_names`] asks of the walk that calls it.
pub struct ArmReader<'r> {
    /// The row an expression is statically known to carry.
    pub row_of: &'r dyn Fn(&Expr) -> Option<RowTy>,
    /// The type a local's binding declared, for a path naming one.
    pub declared: &'r dyn Fn(&Expr) -> Option<Type>,
    /// Whether a bare name spells a variant of an enum the module declares.
    pub is_variant: &'r dyn Fn(&str) -> bool,
    /// Whether a type name is one no error value can be: a struct or an enum
    /// the module declares ([`value_type`]).
    pub is_value_type: &'r dyn Fn(&str) -> bool,
}

/// Whether `name` is a struct or an enum `module` declares, which no error
/// value can be. A type alias may name a fallible type, so it is not one.
#[must_use]
pub fn value_type(module: &Module, name: &str) -> bool {
    matches!(
        module.items.get(name),
        Some((Def::Struct(_) | Def::Opaque("enum"), _))
    )
}

/// The primitive and container types no error value can be.
const VALUE_TYPES: &[&str] = &[
    "int",
    "uint",
    "i8",
    "i16",
    "i32",
    "i64",
    "u8",
    "u16",
    "u32",
    "u64",
    "f32",
    "f64",
    "bool",
    "char",
    "str",
    "byte",
    "wrapping",
    "saturating",
    "List",
    "Map",
    "Pool",
];

fn held_of_type<'e>(ty: &Type, reader: &ArmReader<'_>) -> Held<'e> {
    match &*ty.kind {
        TypeKind::Fallible { ty: inner, row } => Held::Row(row_of(inner, row).tags),
        TypeKind::ErrorUnion(_) => Held::Unknown,
        TypeKind::Tuple(parts) => Held::Types(parts.clone()),
        TypeKind::Path { path, .. } => match path.segments.as_slice() {
            [head]
                if VALUE_TYPES.contains(&head.name.as_str())
                    || (reader.is_value_type)(&head.name) =>
            {
                Held::Value
            }
            _ => Held::Unknown,
        },
        TypeKind::Prefixed { .. }
        | TypeKind::RawPointer(_)
        | TypeKind::Dyn(_)
        | TypeKind::Fn { .. }
        | TypeKind::TypeOfTypes
        | TypeKind::Region => Held::Value,
    }
}

fn held<'e>(expr: &'e Expr, reader: &ArmReader<'_>) -> Held<'e> {
    if let Some(row) = (reader.row_of)(expr) {
        return Held::Row(row.tags);
    }
    if let Some(ty) = (reader.declared)(expr) {
        return held_of_type(&ty, reader);
    }
    match &*expr.kind {
        ExprKind::Group(inner) => held(inner, reader),
        ExprKind::Tuple(items) => Held::Tuple(items),
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Str(_)
        | ExprKind::List(_)
        | ExprKind::StructLit { .. }
        | ExprKind::Binary { .. }
        | ExprKind::Range { .. }
        | ExprKind::Unary {
            op: crate::ast::UnOp::Not | crate::ast::UnOp::Neg,
            ..
        } => Held::Value,
        _ => Held::Unknown,
    }
}

/// How every bare name of one `match` arm's pattern reads, keyed by the
/// name's span (#356). The evaluator's rule, statically and only as far as
/// it is certain:
///
/// - a name that spells a variant of an enum the module declares tests, at
///   any depth;
/// - where the value's row is statically known (a call to a declared fn, a
///   local bound by one, a declared `T ! {row}`), a tag of that row tests and
///   every other lowercase name binds;
/// - where no error value can stand (a literal, an operator's result, a
///   declared type that is not fallible, a tuple of those, anything under a
///   variant or struct pattern), a lowercase name binds;
/// - a capitalized name that is no variant here, and any name where this
///   reader cannot type the value, is [`ArmName::Unsure`]: it may be a
///   structural tag of a row this reader does not see, or a case of an enum
///   another module declares, and the compiler decides it by the type.
#[must_use]
pub fn arm_names(
    pattern: &Pattern,
    scrutinee: &Expr,
    reader: &ArmReader<'_>,
) -> BTreeMap<(usize, usize), ArmName> {
    fn walk(
        pattern: &Pattern,
        at: &Held<'_>,
        reader: &ArmReader<'_>,
        out: &mut BTreeMap<(usize, usize), ArmName>,
    ) {
        match &*pattern.kind {
            PatKind::Binding(ident) => {
                let name = ident.name.as_str();
                let read = if (reader.is_variant)(name) {
                    ArmName::Tests
                } else if let Held::Row(tags) = at
                    && tags.iter().any(|tag| tag == name)
                {
                    ArmName::Tests
                } else if name.starts_with(char::is_uppercase) {
                    ArmName::Unsure
                } else {
                    match at {
                        Held::Row(_) | Held::Value | Held::Tuple(_) | Held::Types(_) => {
                            ArmName::Binds
                        }
                        Held::Unknown => ArmName::Unsure,
                    }
                };
                out.insert((ident.span.start, ident.span.end), read);
            }
            PatKind::Variant { fields, .. } => {
                for field in fields {
                    walk(field, &Held::Value, reader, out);
                }
            }
            PatKind::Struct { fields, .. } => {
                for field in fields {
                    if let Some(sub) = &field.pattern {
                        walk(sub, &Held::Value, reader, out);
                    }
                }
            }
            PatKind::Tuple(items) => {
                for (index, item) in items.iter().enumerate() {
                    let inner = match at {
                        Held::Tuple(exprs) => exprs
                            .get(index)
                            .map_or(Held::Unknown, |expr| held(expr, reader)),
                        Held::Types(types) => types
                            .get(index)
                            .map_or(Held::Unknown, |ty| held_of_type(ty, reader)),
                        Held::Value => Held::Value,
                        Held::Row(_) | Held::Unknown => Held::Unknown,
                    };
                    walk(item, &inner, reader, out);
                }
            }
            PatKind::At { pattern, .. } => walk(pattern, at, reader, out),
            PatKind::Or(alternatives) => {
                for alternative in alternatives {
                    walk(alternative, at, reader, out);
                }
            }
            PatKind::Wildcard | PatKind::Literal(_) | PatKind::Range { .. } | PatKind::Path(_) => {}
        }
    }
    let mut out = BTreeMap::new();
    walk(pattern, &held(scrutinee, reader), reader, &mut out);
    out
}

/// Whether a value pattern matches every value of its type: a binder, `_`,
/// an `@`, or a product of such. A bare identifier that names an enum
/// variant in scope (`is_variant`) is a variant pattern, not a binder
/// (`[gram.pat.nullary]`'s resolution rule).
#[must_use]
pub fn irrefutable(pattern: &Pattern, is_variant: &dyn Fn(&str) -> bool) -> bool {
    match &*pattern.kind {
        PatKind::Wildcard => true,
        PatKind::Binding(ident) => !is_variant(&ident.name),
        PatKind::At { pattern, .. } => irrefutable(pattern, is_variant),
        PatKind::Tuple(items) => items.iter().all(|item| irrefutable(item, is_variant)),
        PatKind::Struct { fields, .. } => fields.iter().all(|field| {
            field
                .pattern
                .as_ref()
                .is_none_or(|sub| irrefutable(sub, is_variant))
        }),
        PatKind::Or(alternatives) => alternatives
            .iter()
            .any(|alternative| irrefutable(alternative, is_variant)),
        PatKind::Literal(_)
        | PatKind::Range { .. }
        | PatKind::Path(_)
        | PatKind::Variant { .. } => false,
    }
}

/// The last segment of a type's head path, for naming `T`.
fn head_name(ty: &Type) -> Option<String> {
    crate::sema::head_name(ty)
}

// ---------------------------------------------------------------------------
// The resolve-rung checks
// ---------------------------------------------------------------------------

/// One thing the body walk found, in source order.
#[derive(Debug, Clone)]
enum Finding {
    /// A static rejection — `fail(CODE)` at the resolve rung.
    Diag(Diag),
    /// A refusal by name — `[proto.record.unsupported]`'s conservatism
    /// class, before anything runs.
    Unsupported(String),
    /// #356: what a pattern or a parameter list binds — E0827, E0828,
    /// E0401 ([`pattern_names_check`]).
    Pattern(Diag),
}

/// `[type.row.match]`'s two codes, at the resolve rung: E0816 for a row tag
/// that is also a variant of `T`, and E0801 naming the missing tag or the
/// uncovered value half — as E0805 is answered here (`[proto.cmp.rung]`
/// makes a resolve-rung emission of the checker's code agreement). The
/// first finding in source order wins.
#[must_use]
pub fn row_match_check(program: &Program) -> Option<Diag> {
    findings(program)
        .into_iter()
        .find_map(|finding| match finding {
            Finding::Diag(diag) => Some(diag),
            Finding::Unsupported(_) | Finding::Pattern(_) => None,
        })
}

/// The shapes `[type.row.match]` refuses by name — an or-pattern mixing a
/// row arm with a value pattern, an `@`-binding at the top of an arm —
/// before anything runs, as `sema::raise_check` refuses. The checker spends
/// no code on them either (`unsupported`, the conservatism class).
#[must_use]
pub fn by_name_refusal(program: &Program) -> Option<String> {
    findings(program)
        .into_iter()
        .find_map(|finding| match finding {
            Finding::Unsupported(reason) => Some(reason),
            Finding::Diag(_) | Finding::Pattern(_) => None,
        })
}

/// #356: `[gram.pat.names]`'s E0827 and `[gram.pat.or]`'s E0828 and E0401,
/// at every pattern and parameter list the body walk reaches (items, impl
/// methods, nested fns, closures), every one, earliest span first —
/// `crate::patnames` says what each judges. The checker reports them at its
/// typecheck rung, and `[proto.cmp.rung]` makes this rung's emission
/// agreement.
#[must_use]
pub fn pattern_names_check(program: &Program) -> Vec<Diag> {
    let mut diags: Vec<Diag> = findings(program)
        .into_iter()
        .filter_map(|finding| match finding {
            Finding::Pattern(diag) => Some(diag),
            Finding::Diag(_) | Finding::Unsupported(_) => None,
        })
        .collect();
    diags.sort_by_key(|diag| diag.span.start);
    diags
}

/// `[type.row.defer]` (wolf-lang#509, E0611): a `?` anywhere inside a `defer` or
/// `errdefer` expression, outside a closure literal, at the `?` expression's
/// span. Every body is walked — items, impl methods, nested fns, closures.
#[must_use]
pub fn defer_try_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        for unit in &module.units {
            let mut found: Option<Span> = None;
            for item in &unit.unit.items {
                each_defer_in_item(item, &mut |expr| {
                    if found.is_none() {
                        found = first_try(expr);
                    }
                });
                if let Some(span) = found {
                    return Some(
                        Diag::new(
                            "E0611",
                            span,
                            "type.row.defer",
                            "a `?` inside a `defer` or `errdefer` expression is refused \
                             ([type.row.defer]): the deferred expression runs while the \
                             function is already leaving, so an error propagated from inside \
                             it has nowhere to go. Handle the row inside the deferred \
                             expression (`defer close(f) else |e| note(e)`), or move the \
                             fallible call out of the `defer` into the body, where its `?` \
                             has a function to leave",
                        )
                        .in_file(unit.file.clone()),
                    );
                }
            }
        }
    }
    None
}

/// `[err.errdefer]` (wolf-interp#179's second half): `errdefer` runs only
/// when its function leaves by raising, so in a function whose result cannot
/// carry a row it is **E0607** at the `errdefer` keyword — the compiler's
/// code and span on all three lanes (measured at wolf-lang `50830027`:
/// `tests/rulings_is70/errdefer_*`), and the vendored corpus's
/// `rows/negative/errdefer_infallible.lu`. A function can fail when its declared
/// result is `!T`, `T ! {…}` or carries a row; an omitted result is `()`.
///
/// Read where the compiler reads it: the body of every fn item and impl
/// method, down through blocks and expressions, but not into a nested fn or
/// a closure — the compiler's native lanes run an `errdefer` in a nested
/// `-> int` fn inside a fallible one, so that body is not judged here.
#[must_use]
pub fn errdefer_unit_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        for unit in &module.units {
            for item in &unit.unit.items {
                let decls: Vec<&FnDecl> = match &item.kind {
                    ItemKind::Fn(decl) => vec![&**decl],
                    ItemKind::Impl(def) => def
                        .members
                        .iter()
                        .filter_map(|m| match &m.kind {
                            ItemKind::Fn(decl) => Some(&**decl),
                            _ => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                for decl in decls {
                    if can_fail(decl) {
                        continue;
                    }
                    let Some(body) = &decl.body else {
                        continue;
                    };
                    if let Some(at) = first_errdefer_in_block(body) {
                        return Some(
                            Diag::new(
                                "E0607",
                                Span::new(at, at + "errdefer".len()),
                                "err.errdefer",
                                format!(
                                    "`errdefer` only runs in a function that can fail: `{}` \
                                     returns no error row, so this never runs. Use `defer` to \
                                     run it on every exit, or give the function a fallible \
                                     result (`-> !T` or `-> T ! {{…}}`)",
                                    decl.name.name
                                ),
                            )
                            .in_file(unit.file.clone()),
                        );
                    }
                }
            }
        }
    }
    None
}

/// Whether a function's declared result can carry an error row.
pub(crate) fn can_fail(decl: &FnDecl) -> bool {
    let Some(ret) = &decl.ret else {
        return false;
    };
    ret.row.is_some()
        || matches!(
            &*ret.ty.kind,
            TypeKind::ErrorUnion(_) | TypeKind::Fallible { .. }
        )
}

/// The byte offset of the first `errdefer` statement in a body, not looking
/// into nested fns or closures.
fn first_errdefer_in_block(block: &Block) -> Option<usize> {
    for stmt in &block.stmts {
        let found = match &stmt.kind {
            StmtKind::Defer { on_error: true, .. } => Some(stmt.span.start),
            StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => first_errdefer_in_expr(expr),
            StmtKind::Binding(binding) => first_errdefer_in_expr(&binding.value),
            StmtKind::Assign { place, value, .. } => {
                first_errdefer_in_expr(place).or_else(|| first_errdefer_in_expr(value))
            }
            StmtKind::AssumeNoalias(operands) => operands.iter().find_map(first_errdefer_in_expr),
            StmtKind::Item(_) => None,
        };
        if found.is_some() {
            return found;
        }
    }
    block.tail.as_deref().and_then(first_errdefer_in_expr)
}

fn first_errdefer_in_expr(expr: &Expr) -> Option<usize> {
    if let ExprKind::Closure { .. } = &*expr.kind {
        return None;
    }
    let mut found = None;
    each_child_with_blocks(expr, &mut |child| {
        if found.is_none() {
            found = match child {
                Child::Expr(child) => first_errdefer_in_expr(child),
                Child::Block(block) => first_errdefer_in_block(block),
            };
        }
    });
    found
}

/// The first `?` lexically inside `expr`, not counting a closure's body.
fn first_try(expr: &Expr) -> Option<Span> {
    if let ExprKind::Try(_) = &*expr.kind {
        return Some(expr.span);
    }
    if let ExprKind::Closure { .. } = &*expr.kind {
        return None;
    }
    let mut found = None;
    each_child(expr, &mut |child| {
        if found.is_none() {
            found = first_try(child);
        }
    });
    found
}

/// Every `defer`/`errdefer` expression under an item, however deep.
fn each_defer_in_item(item: &Item, on_defer: &mut dyn FnMut(&Expr)) {
    match &item.kind {
        ItemKind::Fn(decl) => {
            if let Some(body) = &decl.body {
                each_defer_in_block(body, on_defer);
            }
        }
        ItemKind::Impl(def) => {
            for member in &def.members {
                each_defer_in_item(member, on_defer);
            }
        }
        ItemKind::Binding(binding) => each_defer_in_expr(&binding.value, on_defer),
        _ => {}
    }
}

fn each_defer_in_block(block: &Block, on_defer: &mut dyn FnMut(&Expr)) {
    for stmt in &block.stmts {
        match &stmt.kind {
            StmtKind::Defer { expr, .. } => {
                on_defer(expr);
                each_defer_in_expr(expr, on_defer);
            }
            StmtKind::Binding(binding) => each_defer_in_expr(&binding.value, on_defer),
            StmtKind::Assign { place, value, .. } => {
                each_defer_in_expr(place, on_defer);
                each_defer_in_expr(value, on_defer);
            }
            StmtKind::AssumeNoalias(operands) => {
                for operand in operands {
                    each_defer_in_expr(operand, on_defer);
                }
            }
            StmtKind::Expr(expr) => each_defer_in_expr(expr, on_defer),
            StmtKind::Item(item) => each_defer_in_item(item, on_defer),
        }
    }
    if let Some(tail) = &block.tail {
        each_defer_in_expr(tail, on_defer);
    }
}

fn each_defer_in_expr(expr: &Expr, on_defer: &mut dyn FnMut(&Expr)) {
    each_child_with_blocks(expr, &mut |child| match child {
        Child::Expr(child) => each_defer_in_expr(child, on_defer),
        Child::Block(block) => each_defer_in_block(block, on_defer),
    });
}

/// One direct child of an expression: a sub-expression, or a block whose
/// statements the visitor owns.
pub(crate) enum Child<'a> {
    Expr(&'a Expr),
    Block(&'a Block),
}

/// Every direct child expression of `expr`, a block's statements and tail
/// included (through `each_child_with_blocks` with the block arm folded in).
fn each_child(expr: &Expr, visit: &mut dyn FnMut(&Expr)) {
    each_child_with_blocks(expr, &mut |child| match child {
        Child::Expr(child) => visit(child),
        Child::Block(block) => {
            for stmt in &block.stmts {
                match &stmt.kind {
                    StmtKind::Binding(binding) => visit(&binding.value),
                    StmtKind::Assign { place, value, .. } => {
                        visit(place);
                        visit(value);
                    }
                    StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => visit(expr),
                    StmtKind::AssumeNoalias(operands) => {
                        for operand in operands {
                            visit(operand);
                        }
                    }
                    StmtKind::Item(_) => {}
                }
            }
            if let Some(tail) = &block.tail {
                visit(tail);
            }
        }
    });
}

/// The generic walk: `v` on every direct child expression and on every
/// directly nested block (whose statements are the visitor's).
pub(crate) fn each_child_with_blocks<'a>(expr: &'a Expr, v: &mut dyn FnMut(Child<'a>)) {
    match &*expr.kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Wildcard
        | ExprKind::Path(_)
        | ExprKind::Continue
        | ExprKind::RegionValue { .. }
        | ExprKind::UnsafeC { .. } => {}
        ExprKind::Str(lit) => {
            for part in &lit.parts {
                if let StrPart::Interp(interp) = part {
                    v(Child::Expr(&interp.expr));
                    if let Some(parts) = &interp.format {
                        for fmt_part in parts {
                            if let crate::ast::FmtPart::Interp(inner) = fmt_part {
                                v(Child::Expr(inner));
                            }
                        }
                    }
                }
            }
        }
        ExprKind::StructLit { fields, .. } => {
            for field in fields {
                v(Child::Expr(&field.value));
            }
        }
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            for item in items {
                v(Child::Expr(item));
            }
        }
        ExprKind::Group(inner)
        | ExprKind::Try(inner)
        | ExprKind::FromEnd(inner)
        | ExprKind::Freeze(inner)
        | ExprKind::Unary { operand: inner, .. }
        | ExprKind::Cast { expr: inner, .. }
        | ExprKind::Member { base: inner, .. }
        | ExprKind::ModedReceiver { place: inner, .. } => v(Child::Expr(inner)),
        ExprKind::Block(block) => v(Child::Block(block)),
        ExprKind::Binary { lhs, rhs, .. } => {
            v(Child::Expr(lhs));
            v(Child::Expr(rhs));
        }
        ExprKind::Call { callee, args } => {
            v(Child::Expr(callee));
            for arg in args {
                v(Child::Expr(&arg.expr));
            }
        }
        ExprKind::BracketApply { base, args, .. } => {
            v(Child::Expr(base));
            for arg in args {
                if let IndexArg::Value(arg) = arg {
                    v(Child::Expr(&arg.expr));
                }
            }
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(start) = start {
                v(Child::Expr(start));
            }
            if let Some(end) = end {
                v(Child::Expr(end));
            }
        }
        ExprKind::ElseDefault {
            expr: inner,
            handler,
        } => {
            v(Child::Expr(inner));
            match &**handler {
                ElseHandler::Block(block) => v(Child::Block(block)),
                ElseHandler::Expr(fallback) => v(Child::Expr(fallback)),
                ElseHandler::Handler { body, .. } => v(Child::Expr(body)),
            }
        }
        ExprKind::If {
            cond,
            then,
            otherwise,
        } => {
            v(Child::Expr(cond));
            v(Child::Block(then));
            if let Some(otherwise) = otherwise {
                v(Child::Expr(otherwise));
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            v(Child::Expr(scrutinee));
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    v(Child::Expr(guard));
                }
                v(Child::Expr(&arm.body));
            }
        }
        ExprKind::For { iter, body, .. } => {
            v(Child::Expr(iter));
            v(Child::Block(body));
        }
        ExprKind::While { cond, body } => {
            v(Child::Expr(cond));
            v(Child::Block(body));
        }
        ExprKind::Loop { body } | ExprKind::Scope { body, .. } | ExprKind::Unsafe { body } => {
            v(Child::Block(body))
        }
        ExprKind::RegionSugar { cap, body, .. } => {
            if let Some(cap) = cap {
                v(Child::Expr(cap));
            }
            v(Child::Block(body));
        }
        ExprKind::In { region, body } => {
            v(Child::Expr(region));
            v(Child::Block(body));
        }
        ExprKind::When { operands, body } => {
            for operand in operands {
                v(Child::Expr(operand));
            }
            v(Child::Block(body));
        }
        ExprKind::Return(value) | ExprKind::Break(value) => {
            if let Some(value) = value {
                v(Child::Expr(value));
            }
        }
        ExprKind::Closure { body, .. } => v(Child::Expr(body)),
        ExprKind::SpawnProc { args, .. } => {
            for arg in args {
                v(Child::Expr(&arg.expr));
            }
        }
        ExprKind::Select { arms } => {
            for arm in arms {
                match &arm.kind {
                    crate::ast::SelectArmKind::Recv { channel, .. } => v(Child::Expr(channel)),
                    crate::ast::SelectArmKind::Timeout(deadline) => v(Child::Expr(deadline)),
                }
                v(Child::Expr(&arm.body));
            }
        }
        ExprKind::Asm { operands, .. } => {
            for operand in operands {
                v(Child::Expr(&operand.value));
            }
        }
        ExprKind::Borrow { place, from } => {
            v(Child::Expr(place));
            v(Child::Expr(from));
        }
    }
}

// ---------------------------------------------------------------------------
// The row-match body walk
// ---------------------------------------------------------------------------

/// One local: its name, what its binding recorded, and the type it
/// declared, when it declared one (#356).
type LocalEntry = (String, Option<Known>, Option<Type>);

/// The innermost named function, only when its declared result is plain.
/// `else` and ordinary blocks never change this target. A closure does.
struct PlainTarget {
    name: String,
    signature: Span,
    nested: bool,
    omitted: bool,
}

/// The walk's view of one module: what resolves a callee and names an enum.
struct Scope<'a> {
    program: &'a Program,
    module: &'a Module,
    /// The enums of this module, each with its variants in declaration
    /// order — `Module::variants` inverted.
    enums: BTreeMap<String, Vec<String>>,
    file: &'a str,
    /// Locals, innermost last; a name maps to what its binding recorded.
    locals: Vec<Vec<LocalEntry>>,
    findings: Vec<Finding>,
    /// #356: the module's type declarations, for what a pattern binds
    /// (`crate::patnames`).
    index: &'a crate::patnames::TypeIndex<'a>,
    /// wolf-interp#400: the row a `?` here propagates into, innermost last —
    /// the enclosing `fn`'s name and its declared, closed row, or `None`
    /// where this reader does not judge one (an inferred or open row, a
    /// closure, an `else`, a `scope`, `when` or `spawn` body).
    receiving: Vec<Option<(String, WidthRow)>>,
    plain_target: Option<PlainTarget>,
    check_adapters: bool,
    adapter_result: Option<adapter::Adapter>,
    /// The generic parameters in scope here — the enclosing `impl`'s and
    /// `fn`s' — innermost last. A row entry that names one is a polymorphic
    /// tail (`-> int ! {TooBig(int), E}`, `generics/two_level_raise.lu`), not
    /// a tag, and a row that spells one is never judged at `?`.
    generic_names: Vec<String>,
}

impl Scope<'_> {
    fn local(&self, name: &str) -> Option<Known> {
        self.locals
            .iter()
            .rev()
            .find_map(|scope| scope.iter().rev().find(|(n, ..)| n == name))
            .and_then(|(_, known, _)| known.clone())
    }

    /// #356: the type a local's binding declared, when it declared one.
    fn declared(&self, expr: &Expr) -> Option<Type> {
        match &*expr.kind {
            ExprKind::Group(inner) => self.declared(inner),
            ExprKind::Path(path) if path.is_single() => self
                .locals
                .iter()
                .rev()
                .find_map(|scope| {
                    scope
                        .iter()
                        .rev()
                        .find(|(n, ..)| *n == path.segments[0].name)
                })
                .and_then(|(_, _, ty)| ty.clone()),
            _ => None,
        }
    }

    fn shadowed(&self, name: &str) -> bool {
        self.locals
            .iter()
            .any(|scope| scope.iter().any(|(n, ..)| n == name))
    }

    fn known_of_expr(&self, expr: &Expr) -> Option<Known> {
        let locals = |name: &str| self.local(name);
        let callee = |path: &Path| {
            if path.is_single() && self.shadowed(&path.segments[0].name) {
                return None;
            }
            callee_row(self.program, &self.module.name, path)
        };
        known_of_expr(expr, &locals, &callee)
    }

    fn fallible_of_expr(&self, expr: &Expr) -> Option<RowTy> {
        match self.known_of_expr(expr)? {
            Known::Fallible(row) => Some(row),
            Known::Map { .. } => None,
        }
    }

    fn declare(&mut self, name: &str, known: Option<Known>) {
        self.declare_typed(name, known, None);
    }

    fn declare_typed(&mut self, name: &str, known: Option<Known>, ty: Option<Type>) {
        if let Some(scope) = self.locals.last_mut() {
            scope.push((name.to_owned(), known, ty));
        }
    }

    /// #356: what a pattern or a parameter list binds (`crate::patnames`),
    /// its refusals kept as findings of their own kind.
    fn names(&mut self, judge: impl FnOnce(&crate::patnames::TypeIndex<'_>, &str, &mut Vec<Diag>)) {
        let mut out = Vec::new();
        judge(self.index, self.file, &mut out);
        self.findings.extend(out.into_iter().map(Finding::Pattern));
    }

    fn declare_pattern(&mut self, pattern: &Pattern) {
        match &*pattern.kind {
            PatKind::Binding(ident) => self.declare(&ident.name, None),
            PatKind::Variant { fields, .. } | PatKind::Tuple(fields) | PatKind::Or(fields) => {
                for field in fields {
                    self.declare_pattern(field);
                }
            }
            PatKind::Struct { fields, .. } => {
                for field in fields {
                    match &field.pattern {
                        Some(sub) => self.declare_pattern(sub),
                        None => self.declare(&field.name.name, None),
                    }
                }
            }
            PatKind::At { name, pattern } => {
                self.declare(&name.name, None);
                self.declare_pattern(pattern);
            }
            PatKind::Wildcard | PatKind::Literal(_) | PatKind::Range { .. } | PatKind::Path(_) => {}
        }
    }

    fn item(&mut self, item: &Item) {
        match &item.kind {
            ItemKind::Fn(decl) => self.fn_decl(decl),
            ItemKind::Impl(def) => {
                let mark = self.generic_names.len();
                self.generic_names
                    .extend(def.generics.iter().map(|g| g.name.name.clone()));
                for member in &def.members {
                    self.item(member);
                }
                self.generic_names.truncate(mark);
            }
            ItemKind::Binding(binding) => {
                self.expr(&binding.value);
                self.names(|index, file, out| {
                    crate::patnames::binder(&binding.pattern, index, file, out);
                });
            }
            _ => {}
        }
    }

    fn fn_decl(&mut self, decl: &FnDecl) {
        if let Some(diag) = decl.ret.as_ref().and_then(nested_result_conflict) {
            self.findings
                .push(Finding::Diag(diag.in_file(self.file.to_owned())));
        }
        self.names(|_, file, out| crate::patnames::params(&decl.params, file, out));
        let Some(body) = &decl.body else {
            return;
        };
        self.locals.push(Vec::new());
        for param in &decl.params {
            match &param.kind {
                ParamKind::Named { name, ty } => {
                    self.declare_typed(&name.name, known_of_type(ty), Some(ty.clone()));
                }
                ParamKind::SelfParam { .. } => self.declare("self", None),
            }
        }
        let mark = self.generic_names.len();
        self.generic_names
            .extend(decl.generics.iter().map(|g| g.name.name.clone()));
        let receiving = decl
            .ret
            .as_ref()
            .and_then(|ret| width_row_of(&ret.ty, ret.row.as_ref()))
            .filter(|row| !row.open && !self.names_a_generic(row))
            .map(|row| (decl.name.name.clone(), row));
        let outer = self.plain_target.take();
        // An opaque alias may stand for an error union. Do not diagnose
        // it as plain solely because no `!` occurs at the use site.
        let may_alias_row = decl.ret.as_ref().is_some_and(|ret| {
            let TypeKind::Path { path, .. } = &*ret.ty.kind else {
                return false;
            };
            match path.segments.as_slice() {
                [item] => {
                    matches!(
                        self.module.items.get(&item.name),
                        Some((Def::Opaque("type"), _))
                    ) || self.module.uses.contains(&item.name)
                }
                [module, item] => !matches!(
                    self.program.lookup(&module.name, &item.name, true),
                    Some(Def::Struct(_) | Def::Opaque("enum"))
                ),
                _ => true,
            }
        });
        if !can_fail(decl) && !may_alias_row {
            self.plain_target = Some(PlainTarget {
                name: decl.name.name.clone(),
                signature: decl.ret.as_ref().map_or(decl.name.span, |ret| ret.span),
                nested: !self.receiving.is_empty(),
                omitted: decl.ret.is_none(),
            });
        }
        let outer_result = self.adapter_result.take();
        if self.check_adapters {
            self.adapter_result = decl.ret.as_ref().and_then(|ret| self.adapter_type(&ret.ty));
        }
        self.receiving.push(receiving);
        self.block(body);
        if let (Some(result), Some(tail)) = (&self.adapter_result, &body.tail)
            && let Some(diag) = result.implicit(tail)
        {
            self.findings
                .push(Finding::Diag(diag.in_file(self.file.to_owned())));
        }
        self.adapter_result = outer_result;
        self.receiving.pop();
        self.plain_target = outer;
        self.generic_names.truncate(mark);
        self.locals.pop();
    }

    fn block(&mut self, block: &Block) {
        self.locals.push(Vec::new());
        for stmt in &block.stmts {
            self.stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.expr(tail);
        }
        self.locals.pop();
    }

    /// `[err.rows]` at an annotated binding (wolf-interp#180): `let a: T !
    /// {row} = e` where `e`'s row is statically known and holds a tag the
    /// declared row cannot is **E0602** at the initializer — the compiler's
    /// code and span on all three lanes (measured at wolf-lang `50830027`,
    /// `tests/rulings_is70/bind_row_*`). A `!T` annotation spells no row and
    /// so admits none: the compiler refuses `let a: !int = half([8])` when
    /// `half` can raise `none`, and runs it when `half`'s row is empty. An
    /// open declared row (`{..}`) admits every tag; an initializer this
    /// reader cannot type, or whose own row is open, is never judged.
    fn binding_row_check(&self, binding: &Binding) -> Option<Diag> {
        let declared = binding.ty.as_ref()?;
        let (declared_tags, open) = match &*declared.kind {
            TypeKind::Fallible { row, .. } => {
                let row = row_of(declared, row);
                (row.tags, row.open)
            }
            TypeKind::ErrorUnion(_) => (Vec::new(), false),
            _ => return None,
        };
        if open {
            return None;
        }
        let locals = |name: &str| self.local(name);
        let callee = |path: &Path| {
            if path.is_single() && self.shadowed(&path.segments[0].name) {
                return None;
            }
            callee_row(self.program, &self.module.name, path)
        };
        let Some(Known::Fallible(init)) = known_of_expr(&binding.value, &locals, &callee) else {
            return None;
        };
        if init.open {
            return None;
        }
        let missing: Vec<&String> = init
            .tags
            .iter()
            .filter(|tag| !declared_tags.contains(tag))
            .collect();
        if missing.is_empty() {
            return None;
        }
        let names = missing
            .iter()
            .map(|tag| format!("`{tag}`"))
            .collect::<Vec<_>>()
            .join(", ");
        Some(
            Diag::new(
                "E0602",
                binding.value.span,
                "err.rows",
                format!(
                    "this initializer can raise {names}, which the binding's declared row \
                     `{}` does not include: the binding cannot hold it. Add {names} to the \
                     annotation's row, or handle the row here (`… else |e| …`)",
                    RowTy {
                        tags: declared_tags.clone(),
                        open: false,
                        ok: None,
                    }
                    .render()
                ),
            )
            .in_file(self.file.to_owned()),
        )
    }

    /// wolf-interp#400, `?`'s width check: `[type.err.alias.transparent]`
    /// ("`?` propagates by width subtyping") with `[conc.select]`'s code — a
    /// `?` whose operand can raise a tag the enclosing function's declared
    /// row does not include is **E0602** at the `?` expression, naming the
    /// missing tags, as the compiler reports it (measured at wolf 0.2.42:
    /// "this can also fail with `io`, `not_found`, which `probe`'s row does
    /// not include", the whole `disk.size(p)?`). A row entry that names no
    /// alias is one tag (`[gram.item.error]`), so `-> int ! disk.Nope`
    /// admits only `disk.Nope`; an operand row left open (`..`) cannot flow
    /// into a closed one either (`rows/negative/open_into_closed.lu`).
    ///
    /// The discipline is [`Scope::binding_row_check`]'s: judged only where
    /// both rows are known here. The receiving row is the function's own,
    /// spelled and closed ([`Scope::receiving`]); the operand is a call of a
    /// module `fn` or a `use`d module's `pub fn` (its spelled row, or the row
    /// its body infers), or a local whose annotation spells a row. A
    /// builtin's row, a method call, anything else is never judged, and
    /// neither is a row that still spells an alias by name.
    fn try_row_check(&self, expr: &Expr, operand: &Expr) -> Option<Diag> {
        if self.plain_operand(operand) {
            return Some(
                Diag::new(
                    "E0603",
                    expr.span,
                    "err.propagate",
                    "`?` needs a fallible operand; this value has no error row. Remove the `?`.",
                )
                .in_file(self.file.to_owned()),
            );
        }
        if let Some(target) = &self.plain_target {
            let row = self.fallible_of_expr(operand)?;
            let name = &target.name;
            let note = if target.nested {
                format!("handle the error inside `{name}` with `else`")
            } else if row.open || row.tags.is_empty() {
                format!("make `{name}` fallible or handle the operation with `else`")
            } else {
                let result = if target.omitted { "-> () " } else { "" };
                format!(
                    "make `{name}` fallible: `{result}! {}` or handle the operation with `else`",
                    row.render()
                )
            };
            return Some(Diag::new("E0604", expr.span, "err.propagate",
                format!("`?` propagates an error, but `{name}` cannot fail: its signature declares no error row"))
                .with_help(crate::diag::Help { span: target.signature, note })
                .in_file(self.file.to_owned()));
        }
        let (function, receiving) = self.receiving.last()?.as_ref()?;
        let raised = self.operand_width_row(operand)?;
        if self.spells_an_alias(receiving) || self.spells_an_alias(&raised) {
            return None;
        }
        let message = if raised.open {
            format!(
                "this can fail with a tag its operand's open row (`..`) leaves unnamed, and \
                 `{function}`'s row is closed: only another open row absorbs the rest. Close the \
                 operand's row, or handle it here (`… else |e| …`)"
            )
        } else {
            let mut missing: Vec<&String> = raised
                .tags
                .iter()
                .filter(|tag| !receiving.tags.contains(tag))
                .collect();
            if missing.is_empty() {
                // Width is necessary, not sufficient: a matching name does
                // not permit `?` to change the payload's type. Both shapes
                // must be explicit. Inferred rows carry only tag names.
                return raised.tags.iter().find_map(|tag| {
                    let from = raised.shapes.get(tag)?;
                    let to = receiving.shapes.get(tag)?;
                    (from != to).then(|| Diag::new(
                        "E0606", expr.span, "err.rows",
                        format!("the tag `{tag}` carries `{from}` here, but the receiving row declares `{to}`; a shared tag must have one payload shape"),
                    ).in_file(self.file.to_owned()))
                });
            }
            missing.sort();
            let names = missing
                .iter()
                .map(|tag| format!("`{tag}`"))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "this can also fail with {names}, which `{function}`'s row does not include: `?` \
                 propagates by width, so the receiving row must hold every tag its operand can \
                 raise. Add {names} to `{function}`'s row, or handle the row here (`… else |e| …`)"
            )
        };
        Some(Diag::new("E0602", expr.span, "err.rows", message).in_file(self.file.to_owned()))
    }

    /// Absence of row information is not proof of a plain operand. In
    /// particular, an unknown call or an alias might carry an error row.
    fn plain_operand(&self, operand: &Expr) -> bool {
        fn plain(ty: &Type) -> bool {
            match &*ty.kind {
                TypeKind::Path { path, .. } => {
                    path.is_single() && VALUE_TYPES.contains(&path.segments[0].name.as_str())
                }
                TypeKind::Fallible { .. } | TypeKind::ErrorUnion(_) => false,
                _ => true,
            }
        }
        match &*operand.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Char(_) => true,
            ExprKind::Group(inner) => self.plain_operand(inner),
            ExprKind::Path(_) => self.declared(operand).as_ref().is_some_and(plain),
            ExprKind::Call { callee, .. } => {
                let ExprKind::Path(path) = &*callee.kind else {
                    return false;
                };
                !self.shadowed(&path.segments[0].name)
                    && callee_decl(self.program, &self.module.name, path).is_some_and(
                        |(_, decl)| {
                            !can_fail(decl) && decl.ret.as_ref().is_none_or(|ret| plain(&ret.ty))
                        },
                    )
            }
            _ => false,
        }
    }

    /// The row `?`'s operand can raise, when this reader knows it
    /// ([`Scope::try_row_check`]).
    fn operand_width_row(&self, operand: &Expr) -> Option<WidthRow> {
        match &*operand.kind {
            ExprKind::Group(inner) => self.operand_width_row(inner),
            ExprKind::Path(path) if path.is_single() => {
                let ty = self.declared(operand)?;
                width_row_of(&ty, None).filter(|row| !self.names_a_generic(row))
            }
            ExprKind::Call { callee, .. } => {
                let ExprKind::Path(path) = &*callee.kind else {
                    return None;
                };
                if path.is_single() && self.shadowed(&path.segments[0].name) {
                    return None;
                }
                let (home, decl) = callee_decl(self.program, &self.module.name, path)?;
                let ret = decl.ret.as_ref()?;
                if let Some(row) = width_row_of(&ret.ty, ret.row.as_ref()) {
                    // A row with a polymorphic tail (`{TooBig(int), E}`)
                    // raises whatever the caller instantiates `E` to, which
                    // this reader does not follow.
                    let tail = row
                        .tags
                        .iter()
                        .any(|tag| decl.generics.iter().any(|g| g.name.name == *tag));
                    return (!tail && !self.names_a_generic(&row)).then_some(row);
                }
                // `-> !T`: the row its body infers, closed (#177's
                // `rowinfer`); a body that reader cannot read is not judged.
                crate::rowinfer::inferred_ok(ret)?;
                let tags = crate::rowinfer::row_of(self.program, &home, &decl.name.name)?;
                Some(WidthRow {
                    tags,
                    shapes: BTreeMap::new(),
                    open: false,
                })
            }
            _ => None,
        }
    }

    /// Whether a row names a generic parameter in scope here, a polymorphic
    /// tail rather than a tag ([`Scope::generic_names`]).
    fn names_a_generic(&self, row: &WidthRow) -> bool {
        row.tags.iter().any(|tag| self.generic_names.contains(tag))
    }

    /// Whether a row spells an entry this reader cannot call a tag: an
    /// error-set alias by name (every row was rewritten through its aliases
    /// when the program loaded, so this holds only where that rewrite did not
    /// reach), a name a `use` binds (`use disk.IoErrors`), or a qualified
    /// entry whose head is no module this program loaded — a file read alone
    /// (`rows/error_alias_qualified/main.lu`, whose `disk.IoErrors` expands
    /// only once `disk/` is loaded). A qualified entry is a tag only when its
    /// head is a loaded module that declares no alias of that name
    /// (`disk.Nope`). Such a row is not judged.
    fn spells_an_alias(&self, row: &WidthRow) -> bool {
        row.tags.iter().any(|tag| match tag.split_once('.') {
            None => {
                self.program
                    .modules
                    .values()
                    .any(|module| module.error_aliases.contains_key(tag))
                    || self.module.use_paths.iter().any(|(bound, _)| bound == tag)
            }
            Some((head, alias)) => self
                .program
                .modules
                .get(head)
                .is_none_or(|module| module.error_aliases.contains_key(alias)),
        })
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Binding(binding) => {
                self.expr(&binding.value);
                if self.check_adapters
                    && let Some(target) = binding.ty.as_ref().and_then(|ty| self.adapter_type(ty))
                    && let Some(diag) = target.implicit(&binding.value)
                {
                    self.findings
                        .push(Finding::Diag(diag.in_file(self.file.to_owned())));
                }
                if let Some(diag) = self.binding_row_check(binding) {
                    self.findings.push(Finding::Diag(diag));
                }
                self.names(|index, file, out| {
                    crate::patnames::binder(&binding.pattern, index, file, out);
                });
                let known = match &*binding.pattern.kind {
                    PatKind::Binding(_) => {
                        let locals = |name: &str| self.local(name);
                        let callee = |path: &Path| {
                            if path.is_single() && self.shadowed(&path.segments[0].name) {
                                return None;
                            }
                            callee_row(self.program, &self.module.name, path)
                        };
                        known_of_binding(binding, &locals, &callee)
                    }
                    _ => None,
                };
                match &*binding.pattern.kind {
                    PatKind::Binding(ident) => {
                        let name = ident.name.clone();
                        let ty = binding.ty.clone().or_else(|| match &*binding.value.kind {
                            ExprKind::Cast { ty, .. }
                                if self.check_adapters && self.adapter_type(ty).is_some() =>
                            {
                                Some(ty.clone())
                            }
                            _ => None,
                        });
                        self.declare_typed(&name, known, ty);
                    }
                    _ => self.declare_pattern(&binding.pattern),
                }
            }
            StmtKind::Assign {
                place, value, op, ..
            } => {
                self.expr(place);
                self.expr(value);
                if self.check_adapters
                    && *op == crate::ast::AssignOp::Assign
                    && let Some(target) = self.adapter_of(place)
                    && let Some(diag) = target.implicit(value)
                {
                    self.findings
                        .push(Finding::Diag(diag.in_file(self.file.to_owned())));
                }
            }
            StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => self.expr(expr),
            StmtKind::AssumeNoalias(operands) => {
                for operand in operands {
                    self.expr(operand);
                }
            }
            StmtKind::Item(item) => self.item(item),
        }
    }

    fn expr(&mut self, expr: &Expr) {
        match &*expr.kind {
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                let row = self.fallible_of_expr(scrutinee);
                if let Some(row) = &row {
                    self.judge(expr, scrutinee, arms, row);
                }
                for arm in arms {
                    let names = arm_names(
                        &arm.pattern,
                        scrutinee,
                        &ArmReader {
                            row_of: &|expr| self.fallible_of_expr(expr),
                            declared: &|expr| self.declared(expr),
                            is_variant: &|name| self.module.variants.contains_key(name),
                            is_value_type: &|name| value_type(self.module, name),
                        },
                    );
                    self.names(|index, file, out| {
                        crate::patnames::arm(&arm.pattern, &names, index, file, out);
                    });
                    self.locals.push(Vec::new());
                    let is_row_arm = row.as_ref().is_some_and(|row| {
                        matches!(arm_half(&arm.pattern, &row.tags), Half::Row(_))
                    });
                    if !is_row_arm {
                        self.declare_pattern(&arm.pattern);
                    }
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    self.expr(&arm.body);
                    self.locals.pop();
                }
            }
            ExprKind::Closure { params, body, .. } => {
                self.names(|_, file, out| crate::patnames::closure_params(params, file, out));
                self.locals.push(Vec::new());
                for param in params {
                    let known = param.ty.as_ref().and_then(known_of_type);
                    self.declare_typed(&param.name.name, known, param.ty.clone());
                }
                let outer = self.plain_target.take();
                let outer_result = self.adapter_result.take();
                self.receiving.push(None);
                self.expr(body);
                self.receiving.pop();
                self.plain_target = outer;
                self.adapter_result = outer_result;
                self.locals.pop();
            }
            ExprKind::For {
                pattern,
                iter,
                body,
            } => {
                self.expr(iter);
                self.names(|index, file, out| crate::patnames::binder(pattern, index, file, out));
                self.locals.push(Vec::new());
                self.declare_pattern(pattern);
                self.block(body);
                self.locals.pop();
            }
            ExprKind::ElseDefault {
                expr: inner,
                handler,
            } => {
                self.receiving.push(None);
                self.expr(inner);
                match &**handler {
                    ElseHandler::Block(block) => self.block(block),
                    ElseHandler::Expr(fallback) => self.expr(fallback),
                    ElseHandler::Handler { pattern, body } => {
                        self.names(|index, file, out| {
                            crate::patnames::binder(pattern, index, file, out);
                        });
                        self.locals.push(Vec::new());
                        self.declare_pattern(pattern);
                        self.expr(body);
                        self.locals.pop();
                    }
                }
                self.receiving.pop();
            }
            ExprKind::Try(operand) => {
                self.expr(operand);
                if let Some(diag) = self.try_row_check(expr, operand) {
                    self.findings.push(Finding::Diag(diag));
                }
            }
            ExprKind::Scope { .. } | ExprKind::When { .. } | ExprKind::SpawnProc { .. } => {
                self.receiving.push(None);
                let mut children: Vec<Child<'_>> = Vec::new();
                each_child_with_blocks(expr, &mut |child| children.push(child));
                for child in children {
                    match child {
                        Child::Expr(child) => self.expr(child),
                        Child::Block(block) => self.block(block),
                    }
                }
                self.receiving.pop();
            }
            ExprKind::Select { arms } => {
                for arm in arms {
                    self.locals.push(Vec::new());
                    match &arm.kind {
                        crate::ast::SelectArmKind::Recv { pattern, channel } => {
                            self.expr(channel);
                            self.names(|index, file, out| {
                                crate::patnames::binder(pattern, index, file, out);
                            });
                            self.declare_pattern(pattern);
                        }
                        crate::ast::SelectArmKind::Timeout(deadline) => self.expr(deadline),
                    }
                    self.expr(&arm.body);
                    self.locals.pop();
                }
            }
            _ => {
                let mut children: Vec<Child<'_>> = Vec::new();
                each_child_with_blocks(expr, &mut |child| children.push(child));
                for child in children {
                    match child {
                        Child::Expr(child) => self.expr(child),
                        Child::Block(block) => self.block(block),
                    }
                }
            }
        }
        // Diagnose an invalid inner cast before checking the result of that cast.
        if self.check_adapters
            && let Some(diag) = self.adapter_check(expr)
        {
            self.findings
                .push(Finding::Diag(diag.in_file(self.file.to_owned())));
        }
    }

    /// `[type.row.match]`'s judgements over one row match: the collision
    /// (E0816), the shapes refused by name, and exhaustiveness (E0801).
    fn judge(&mut self, expr: &Expr, scrutinee: &Expr, arms: &[MatchArm], row: &RowTy) {
        let ok_head = row.ok.as_ref().and_then(head_name);
        // The compiler's primary span: `match` through the scrutinee.
        let span = Span {
            start: expr.span.start,
            end: scrutinee.span.end,
        };
        // The collision first, whether or not an arm spells the name: an
        // arm the checker could not sort is refused before coverage.
        if let Some(head) = &ok_head {
            for tag in &row.tags {
                let Some(enums) = self.module.variants.get(tag) else {
                    continue;
                };
                if enums.iter().any(|owner| owner == head) {
                    self.findings.push(Finding::Diag(
                        Diag::new(
                            "E0816",
                            span,
                            "type.row.match",
                            format!(
                                "the row tag `{tag}` is also a variant of `{head}`: this `match` \
                                 is over `{head} ! {}`, and an arm `{tag}` could be either half. A \
                                 `match` over a fallible value sorts its arms by name and never \
                                 guesses a name both halves own ([type.row.match]); bind the row \
                                 first (`else |e| match e {{ … }}`) and match the value \
                                 separately, or rename the tag",
                                row.render()
                            ),
                        )
                        .in_file(self.file.to_owned()),
                    ));
                    return;
                }
            }
        }
        let halves: Vec<(Half, bool)> = arms
            .iter()
            .map(|arm| (arm_half(&arm.pattern, &row.tags), arm.guard.is_some()))
            .collect();
        // The shapes the clause refuses by name.
        for (arm, (half, _)) in arms.iter().zip(&halves) {
            let what = if *half == Half::Mixed {
                Some("an or-pattern mixing a row arm with a value pattern")
            } else if matches!(&*arm.pattern.kind, PatKind::At { .. }) {
                Some("an `@`-binding at the top of an arm")
            } else {
                None
            };
            if let Some(what) = what {
                self.findings.push(Finding::Unsupported(format!(
                    "{what} in a `match` over `{} ! {}` is refused by name ([type.row.match]): \
                     the clause sorts each arm into one half, and this arm belongs to neither \
                     one alone",
                    ok_head.as_deref().unwrap_or("T"),
                    row.render()
                )));
                return;
            }
        }
        let covered_both = halves
            .iter()
            .any(|(half, guarded)| *half == Half::Both && !guarded);
        if covered_both {
            return;
        }
        let guarded_any = halves.iter().any(|(_, guarded)| *guarded);
        let note = if guarded_any {
            " (arms with `if` guards do not count toward coverage — a guard can be false)"
        } else {
            ""
        };
        // The row half.
        for tag in &row.tags {
            let named = halves.iter().any(|(half, guarded)| {
                !guarded && matches!(half, Half::Row(names) if names.iter().any(|n| n == tag))
            });
            if !named {
                self.findings.push(Finding::Diag(self.e0801(
                    span,
                    format!(
                        "this `match` does not cover `{tag}`: the scrutinee is a `{} ! {}` and \
                         every tag of the row needs an arm, or a `_` to catch the rest \
                         ([type.row.match]){note}",
                        ok_head.as_deref().unwrap_or("T"),
                        row.render()
                    ),
                )));
                return;
            }
        }
        if row.open {
            self.findings.push(Finding::Diag(self.e0801(
                span,
                format!(
                    "this `match` does not cover the rest of an open row: the scrutinee is a \
                     `{} ! {}` and only a `_` arm covers `..` ([type.row.match]){note}",
                    ok_head.as_deref().unwrap_or("T"),
                    row.render()
                ),
            )));
            return;
        }
        // The value half.
        let value_arms: Vec<&MatchArm> = arms
            .iter()
            .zip(&halves)
            .filter(|(_, (half, guarded))| *half == Half::Value && !guarded)
            .map(|(arm, _)| arm)
            .collect();
        let is_variant = |name: &str| self.module.variants.contains_key(name);
        if value_arms
            .iter()
            .any(|arm| irrefutable(&arm.pattern, &is_variant))
        {
            return;
        }
        let Some(head) = ok_head.as_deref() else {
            // A builtin's row: `T` is not spelled, so the value half is judged
            // only when nothing covers it at all.
            if value_arms.is_empty() {
                self.findings.push(Finding::Diag(self.e0801(
                    span,
                    format!(
                        "this `match` does not cover `_` (the value half): the scrutinee is fallible \
                         (`{}`) and only its tags have arms; add a value arm (`v => …`) or a \
                         `_` ([type.row.match]){note}",
                        row.render()
                    ),
                )));
            }
            return;
        };
        let missing = match head {
            "bool" => {
                let has = |want: bool| {
                    value_arms.iter().any(|arm| {
                        matches!(&*arm.pattern.kind, PatKind::Literal(lit)
                            if matches!(&*lit.kind, ExprKind::Bool(b) if *b == want))
                    })
                };
                match (has(true), has(false)) {
                    (true, true) => return,
                    (false, _) => Some("`true`".to_owned()),
                    (true, false) => Some("`false`".to_owned()),
                }
            }
            _ if self.enums.contains_key(head) => {
                let variants = &self.enums[head];
                variants
                    .iter()
                    .find(|variant| {
                        !value_arms
                            .iter()
                            .any(|arm| covers_variant(&arm.pattern, head, variant, &is_variant))
                    })
                    .map(|variant| format!("`{head}.{variant}`"))
            }
            _ if crate::sema::BUILTIN_SCALAR_TYPES.contains(&head) => {
                // Literals and ranges never cover a scalar.
                let only_literals = value_arms.iter().all(|arm| {
                    matches!(
                        &*arm.pattern.kind,
                        PatKind::Literal(_) | PatKind::Range { .. }
                    )
                });
                if only_literals {
                    Some(format!("`_` (the value half, `{head}`)"))
                } else {
                    None
                }
            }
            _ => value_arms
                .is_empty()
                .then(|| format!("`_` (the value half, `{head}`)")),
        };
        if let Some(missing) = missing {
            self.findings.push(Finding::Diag(self.e0801(
                span,
                format!(
                    "this `match` does not cover {missing}: the scrutinee is a `{head} ! {}` and \
                     the value half needs an arm for every value of `{head}`, or a `_` to catch \
                     the rest ([type.row.match]){note}",
                    row.render()
                ),
            )));
        }
    }

    fn e0801(&self, span: Span, message: String) -> Diag {
        Diag::new("E0801", span, "type.row.match", message).in_file(self.file.to_owned())
    }
}

/// Whether a value pattern covers one variant of an enum: the bare name, the
/// qualified path, or the payload form with irrefutable fields.
fn covers_variant(
    pattern: &Pattern,
    owner: &str,
    variant: &str,
    is_variant: &dyn Fn(&str) -> bool,
) -> bool {
    match &*pattern.kind {
        PatKind::Binding(ident) => ident.name == variant,
        PatKind::Path(path) => match path.segments.as_slice() {
            [head, last] => head.name == owner && last.name == variant,
            _ => false,
        },
        PatKind::Variant { path, fields } => {
            let named = match path.segments.as_slice() {
                [last] => last.name == variant,
                [head, last] => head.name == owner && last.name == variant,
                _ => false,
            };
            named && fields.iter().all(|field| irrefutable(field, is_variant))
        }
        PatKind::At { pattern, .. } => covers_variant(pattern, owner, variant, is_variant),
        PatKind::Or(alternatives) => alternatives
            .iter()
            .any(|alternative| covers_variant(alternative, owner, variant, is_variant)),
        _ => false,
    }
}

/// Every finding of the row-match walk over the whole program, in source
/// order within each file.
fn findings(program: &Program) -> Vec<Finding> {
    let check_adapters = program.modules.values().any(|m| !m.distincts.is_empty());
    let mut all = Vec::new();
    for module in program.modules.values() {
        let mut enums: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (variant, owners) in &module.variants {
            for owner in owners {
                enums
                    .entry(owner.clone())
                    .or_default()
                    .push(variant.clone());
            }
        }
        let index = crate::patnames::TypeIndex::of(module);
        for unit in &module.units {
            let mut scope = Scope {
                program,
                module,
                enums: enums.clone(),
                file: &unit.file,
                locals: Vec::new(),
                findings: Vec::new(),
                index: &index,
                receiving: Vec::new(),
                plain_target: None,
                check_adapters,
                adapter_result: None,
                generic_names: Vec::new(),
            };
            for item in &unit.unit.items {
                // [gram.item.fn]: an exported failure set must be declared.
                // A `!T` signature alone is not proof: the body may infer
                // an empty set, or reach a call this reader cannot type.
                if let ItemKind::Fn(decl) = &item.kind
                    && item.visibility.as_ref().is_some_and(|v| !v.package_only)
                    && let Some(ret) = &decl.ret
                    && crate::rowinfer::inferred_ok(ret).is_some()
                    && width_row_of(&ret.ty, ret.row.as_ref()).is_none()
                    && crate::rowinfer::row_of(program, &module.name, &decl.name.name)
                        .is_some_and(|tags| !tags.is_empty())
                {
                    scope.findings.push(Finding::Diag(Diag::new(
                        "E0605", decl.name.span, "gram.item.fn",
                        format!("`{}` is `pub`, so it must state its error row: inferred rows are private-only", decl.name.name),
                    ).in_file(unit.file.clone())));
                }
                scope.item(item);
            }
            all.extend(scope.findings);
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(source: &str) -> Program {
        crate::sema::load_source("main.lu", source).expect("the program loads")
    }

    const LOOK: &str = "fn look(m: Map[str, int], k: str) -> int ! {none} {\n    m[k]\n}\n";

    #[test]
    fn a_call_to_a_declared_fn_is_statically_fallible() {
        let prog = program(&format!(
            "{LOOK}fn main() -> !int {{\n    let r = match look(Map[str, int](), \"a\") {{ none => -1, v => v }}\n    r\n}}\n"
        ));
        assert!(row_match_check(&prog).is_none());
        assert!(by_name_refusal(&prog).is_none());
    }

    #[test]
    fn a_missing_tag_is_e0801_naming_it() {
        let prog = program(&format!(
            "{LOOK}fn main() -> !int {{\n    match look(Map[str, int](), \"a\") {{ v => v }}\n}}\n"
        ));
        let diag = row_match_check(&prog).expect("E0801");
        assert_eq!(diag.code, "E0801");
        assert!(diag.message.contains("`none`"), "{}", diag.message);
    }

    #[test]
    fn an_uncovered_value_half_is_e0801_naming_the_type() {
        let prog = program(&format!(
            "{LOOK}fn main() -> !int {{\n    match look(Map[str, int](), \"a\") {{ none => -1 }}\n}}\n"
        ));
        let diag = row_match_check(&prog).expect("E0801");
        assert!(
            diag.message.contains("`_` (the value half, `int`)"),
            "{}",
            diag.message
        );
    }

    #[test]
    fn a_guarded_arm_counts_for_nothing() {
        let prog = program(&format!(
            "{LOOK}fn main() -> !int {{\n    let f = true\n    match look(Map[str, int](), \"a\") {{ none if f => -1, v => v }}\n}}\n"
        ));
        let diag = row_match_check(&prog).expect("E0801");
        assert!(
            diag.message.contains("`none`") && diag.message.contains("guard"),
            "{}",
            diag.message
        );
    }

    #[test]
    fn a_wildcard_covers_both_halves_and_a_local_carries_its_row() {
        let prog = program(&format!(
            "{LOOK}fn main() -> !int {{\n    let x = look(Map[str, int](), \"a\")\n    match x {{ _ => 1 }}\n}}\n"
        ));
        assert!(row_match_check(&prog).is_none());
        let prog = program(&format!(
            "{LOOK}fn main() -> !int {{\n    let x = look(Map[str, int](), \"a\")\n    match x {{ none => 1 }}\n}}\n"
        ));
        assert!(row_match_check(&prog).is_some());
    }

    #[test]
    fn a_map_index_is_v_bang_none() {
        let prog = program(
            "fn main() -> !int {\n    var m = Map[str, int]()\n    match m[\"a\"] { none => -1 }\n}\n",
        );
        let diag = row_match_check(&prog).expect("E0801");
        assert!(
            diag.message.contains("`_` (the value half, `int`)"),
            "{}",
            diag.message
        );
    }

    #[test]
    fn an_enum_value_half_is_covered_by_every_variant_and_misses_one_by_name() {
        let pick = "enum Color { Red, Green, Rgb(int, int, int) }\nfn pick(n: int) -> Color ! {none} { if n == 0 { return none }\n Color.Red }\n";
        let prog = program(&format!(
            "{pick}fn main() -> !int {{\n    match pick(1) {{ none => 0, Red => 1, Green => 2, Rgb(r, g, b) => r }}\n}}\n"
        ));
        assert!(row_match_check(&prog).is_none());
        let prog = program(&format!(
            "{pick}fn main() -> !int {{\n    match pick(1) {{ none => 0, Red => 1, Rgb(r, g, b) => r }}\n}}\n"
        ));
        let diag = row_match_check(&prog).expect("E0801");
        assert!(diag.message.contains("`Color.Green`"), "{}", diag.message);
    }

    #[test]
    fn a_tag_that_is_also_a_variant_is_e0816_whether_or_not_an_arm_spells_it() {
        let source = "enum Status { Timeout, Fine }\nfn probe(n: int) -> Status ! {Timeout} { Status.Fine }\nfn main() -> !int {\n    match probe(1) { Timeout => 0, s => 1 }\n}\n";
        let diag = row_match_check(&program(source)).expect("E0816");
        assert_eq!(diag.code, "E0816");
        assert!(
            diag.message.contains("`Timeout`") && diag.message.contains("`Status`"),
            "{}",
            diag.message
        );
        assert_eq!(&source[diag.span.start..diag.span.end], "match probe(1)");
        // wolf-lang#510's row: no arm spells `Line`, and the match is still refused.
        let silent = program(
            "enum Shape { Dot, Line(int) }\nfn pick(n: int) -> Shape ! {Line(int)} { Shape.Dot }\nfn main() -> !int {\n    match pick(1) { Dot => 0, _ => 1 }\n}\n",
        );
        assert_eq!(row_match_check(&silent).map(|d| d.code), Some("E0816"));
    }

    #[test]
    fn a_mixed_or_pattern_and_a_top_level_at_are_refused_by_name() {
        let prog = program(&format!(
            "{LOOK}fn main() -> !int {{\n    match look(Map[str, int](), \"a\") {{ none | 0 => -1, v => v }}\n}}\n"
        ));
        assert!(by_name_refusal(&prog).is_some_and(|r| r.contains("or-pattern")));
        let prog = program(&format!(
            "{LOOK}fn main() -> !int {{\n    match look(Map[str, int](), \"a\") {{ none => -1, w @ v => w }}\n}}\n"
        ));
        assert!(by_name_refusal(&prog).is_some_and(|r| r.contains("`@`")));
    }

    #[test]
    fn a_method_call_scrutinee_is_not_judged() {
        let prog = program(&format!(
            "{LOOK}fn main() -> !int {{\n    let xs = [1]\n    match xs.get(0) {{ v => 1 }}\n}}\n"
        ));
        assert!(row_match_check(&prog).is_none());
    }

    #[test]
    fn a_try_under_a_defer_is_e0611_at_the_try() {
        let prog = program(
            "fn key(ok: bool) -> str ! {parse} { if ok { \"a\" } else { return parse } }\nfn under(ok: bool) -> int ! {parse} {\n    defer print(\"d {key(ok)?}\")\n    1\n}\nfn main() -> !int { under(true) else 9 }\n",
        );
        let diag = defer_try_check(&prog).expect("E0611");
        assert_eq!(diag.code, "E0611");
        let source = "fn key(ok: bool) -> str ! {parse} { if ok { \"a\" } else { return parse } }\nfn under(ok: bool) -> int ! {parse} {\n    defer print(\"d {key(ok)?}\")\n    1\n}\nfn main() -> !int { under(true) else 9 }\n";
        assert_eq!(&source[diag.span.start..diag.span.end], "key(ok)?");
    }

    #[test]
    fn a_try_inside_a_closure_under_a_defer_is_the_closures_own() {
        let prog = program(
            "fn key(ok: bool) -> str ! {parse} { if ok { \"a\" } else { return parse } }\nfn under(ok: bool) -> int ! {parse} {\n    defer {\n        let f = fn(o: bool) { key(o)? }\n        print(\"d {f(ok) else \"-\"}\")\n    }\n    1\n}\nfn main() -> !int { under(true) else 9 }\n",
        );
        assert!(defer_try_check(&prog).is_none());
    }

    #[test]
    fn an_errdefer_block_binding_is_read_whole() {
        let prog = program(
            "fn key(ok: bool) -> str ! {parse} { if ok { \"a\" } else { return parse } }\nfn under(ok: bool) -> int ! {parse} {\n    errdefer {\n        let k = key(ok)?\n        print(\"{k}\")\n    }\n    1\n}\nfn main() -> !int { under(true) else 9 }\n",
        );
        assert!(defer_try_check(&prog).is_some());
    }
}
