//! `[mem.tier0.mode.read]`'s static rule, at this machine's resolve rung
//! (wolf-interp#402 and #404).
//!
//! A `read` parameter is lent for the call: "a value reached by a move out
//! of a `read` parameter is lent", and a lent value whose type can reach
//! shared storage "may not outlive the activation: returned, sent, stored
//! into module state or into a `mut` parameter, or carried inside a
//! temporary into a `take` argument is E1002". "**Cost:** none at runtime —
//! the rule is static." This machine copies at the crossing, so the program
//! ran clean here where the compiler refuses it; the refusal is the
//! language's answer, and the README's "Scope" and CONTRIBUTING's "The sema
//! boundary" name this check as one of the few static memory-tier refusals
//! this machine makes.
//!
//! **Scope discipline, `move_check`'s:** a guess never becomes a verdict.
//! Only what this rung can see with certainty is judged:
//!
//! - a parameter spelled with no mode, named, whose DECLARED type can reach
//!   shared storage: a `List`, `Map` or `Pool`; a tuple holding one; a
//!   struct this module declares with a field that does. Anything else (a
//!   bare type parameter, an enum, an alias, another module's type, `str`, a
//!   scalar) is never judged;
//! - a parameter no binding in the body re-spells and no statement assigns;
//! - the value carried: the parameter itself, a `let`/`var` binding moved
//!   straight from it that nothing assigns or re-spells, a struct, tuple or
//!   list literal holding one, an element of the parameter whose element
//!   type is a type parameter or can reach shared storage, and any branch of
//!   an `if` or block that ends in one; `copy` hands on an independent
//!   value and is never a carrier;
//! - where it escapes: the function's tail and a `return` operand, outside
//!   any closure (#402), and a plain `=` into a `mut` parameter, the whole
//!   parameter or a field of it (#404). An index store copies
//!   (`memory/index_store_read_param.lu`), and a method call is not a store.
//!   A closure's or a nested function's own body is not the enclosing
//!   function's return; a nested function is judged as a function of its
//!   own.
//!
//! The span is the compiler's: for a return, the name, the whole struct or
//! list literal, the tuple's element, the index; for a store, the assigned
//! place.

use std::collections::{BTreeMap, BTreeSet};

use crate::ast::{
    AssignOp, Block, Expr, ExprKind, FnDecl, IndexArg, Item, ItemKind, ParamKind, ParamMode,
    PatKind, Stmt, StmtKind, Type, TypeArg, TypeKind,
};
use crate::diag::{Diag, Span};
use crate::sema::{Def, Module, Program};

/// Marks, in the assigned set, a body that holds a closure.
const CLOSURE: &str = "\u{0}closure";

/// The first read-parameter escape in the program, as E1002.
#[must_use]
pub fn read_param_escape_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        for unit in &module.units {
            let mut found: Option<Diag> = None;
            for item in &unit.unit.items {
                walk_item(module, item, &[], &mut found);
            }
            if let Some(diag) = found {
                return Some(diag.in_file(unit.file.clone()));
            }
        }
    }
    None
}

/// Keep the earliest finding of a file.
fn keep(found: &mut Option<Diag>, diag: Diag) {
    if found
        .as_ref()
        .is_none_or(|held| diag.span.start < held.span.start)
    {
        *found = Some(diag);
    }
}

fn walk_item(module: &Module, item: &Item, outer_generics: &[String], found: &mut Option<Diag>) {
    match &item.kind {
        ItemKind::Fn(decl) => walk_fn(module, decl, outer_generics, found),
        ItemKind::Impl(def) => {
            let mut generics = outer_generics.to_vec();
            generics.extend(def.generics.iter().map(|g| g.name.name.clone()));
            for member in &def.members {
                walk_item(module, member, &generics, found);
            }
        }
        _ => {}
    }
}

/// One function: its own lent parameters, then every nested function in its
/// body as a function of its own.
fn walk_fn(module: &Module, decl: &FnDecl, outer_generics: &[String], found: &mut Option<Diag>) {
    let Some(body) = &decl.body else {
        return;
    };
    let mut generics: Vec<String> = outer_generics.to_vec();
    generics.extend(decl.generics.iter().map(|g| g.name.name.clone()));

    let mut nested: Vec<&FnDecl> = Vec::new();
    nested_fns_of_block(body, &mut nested);
    for inner in nested {
        walk_fn(module, inner, &generics, found);
    }

    // What the body re-spells or assigns, by name: a parameter or a local
    // either is out of this check's certainty.
    let mut spelled: BTreeMap<String, usize> = BTreeMap::new();
    let mut assigned: BTreeSet<String> = BTreeSet::new();
    names_of_block(body, &mut spelled, &mut assigned);

    let mut lent: BTreeMap<String, Type> = BTreeMap::new();
    let mut muts: BTreeSet<String> = BTreeSet::new();
    for param in &decl.params {
        let ParamKind::Named { name, ty } = &param.kind else {
            continue;
        };
        match param.mode {
            None if reaches(module, ty, &generics, &mut BTreeSet::new())
                && !spelled.contains_key(&name.name)
                && !assigned.contains(&name.name) =>
            {
                lent.insert(name.name.clone(), ty.clone());
            }
            Some(ParamMode::Mut) => {
                muts.insert(name.name.clone());
            }
            _ => {}
        }
    }
    if lent.is_empty() {
        return;
    }
    let mut walk = Walk {
        module,
        generics: &generics,
        lent: &lent,
        locals: BTreeMap::new(),
        spelled: &spelled,
        assigned: &assigned,
        muts: &muts,
        found: None,
    };
    walk.block(body, true);
    if let Some(diag) = walk.found {
        keep(found, diag);
    }
}

struct Walk<'a> {
    module: &'a Module,
    generics: &'a [String],
    /// The lent parameters, with their declared types.
    lent: &'a BTreeMap<String, Type>,
    /// A `let`/`var` bound once, straight from a carrier, and never assigned:
    /// the local's name, and the parameter it carries.
    locals: BTreeMap<String, String>,
    spelled: &'a BTreeMap<String, usize>,
    assigned: &'a BTreeSet<String>,
    /// The `mut` parameters, by name: a store into one outlives the call.
    muts: &'a BTreeSet<String>,
    found: Option<Diag>,
}

impl Walk<'_> {
    fn report(&mut self, diag: Diag) {
        keep(&mut self.found, diag);
    }

    /// A block; `tail_escapes` when its tail is the function's value.
    fn block(&mut self, block: &Block, tail_escapes: bool) {
        for stmt in &block.stmts {
            self.stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            if tail_escapes {
                self.returned(tail);
            }
            self.expr(tail);
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Binding(binding) => {
                self.expr(&binding.value);
                if let PatKind::Binding(ident) = &*binding.pattern.kind
                    && !self.assigned.contains(CLOSURE)
                    && self.spelled.get(&ident.name) == Some(&1)
                    && !self.assigned.contains(&ident.name)
                    && !self.lent.contains_key(&ident.name)
                    && let Some((param, _)) = self.carried(&binding.value)
                {
                    self.locals.insert(ident.name.clone(), param);
                }
            }
            StmtKind::Assign {
                place, op, value, ..
            } => {
                // #404: a plain store into a `mut` parameter, whole or through
                // its fields (an index store copies, and is not this check's).
                if *op == AssignOp::Assign
                    && let Some(target) = mut_root(place)
                    && self.muts.contains(&target)
                    && let Some((param, _)) = self.carried(value)
                {
                    let message = format!(
                        "`{param}` is the caller's value, and it is stored into the `mut` \
                         parameter `{target}` here while the caller still holds it: a `read` \
                         parameter is lent, never given, and this would be a second live path \
                         to the value it was lent. Hand on an independent value with `copy \
                         {param}`, or declare the parameter `take`"
                    );
                    self.report(Diag::new(
                        "E1002",
                        place.span,
                        "mem.tier0.mode.read",
                        message,
                    ));
                }
                self.expr(place);
                self.expr(value);
            }
            StmtKind::Defer { expr, .. } => self.expr(expr),
            StmtKind::AssumeNoalias(operands) => {
                for operand in operands {
                    self.expr(operand);
                }
            }
            StmtKind::Expr(expr) => self.expr(expr),
            // A nested function is judged as a function of its own.
            StmtKind::Item(_) => {}
        }
    }

    /// #402: `expr` is the function's value.
    fn returned(&mut self, expr: &Expr) {
        if let Some((param, span)) = self.carried(expr) {
            let message = format!(
                "`{param}` is the caller's value, returned here while the caller still holds \
                 it: a `read` parameter is lent, never given, and what comes back would be a \
                 second live path to it. Hand back an independent value with `copy {param}`, \
                 or declare the parameter `take`"
            );
            self.report(Diag::new("E1002", span, "mem.tier0.mode.read", message));
        }
    }

    /// Which lent parameter `expr` carries out, if this rung can see it, with
    /// the span of the carrying name.
    fn carried(&self, expr: &Expr) -> Option<(String, Span)> {
        match &*expr.kind {
            ExprKind::Path(path) => {
                let [only] = path.segments.as_slice() else {
                    return None;
                };
                if self.lent.contains_key(&only.name) {
                    return Some((only.name.clone(), expr.span));
                }
                self.locals
                    .get(&only.name)
                    .map(|param| (param.clone(), expr.span))
            }
            ExprKind::Group(inner)
            | ExprKind::Unary {
                op: crate::ast::UnOp::Move,
                operand: inner,
            } => self.carried(inner),
            // The compiler's spans: a struct or list literal holding one is
            // the whole literal; a tuple is the element.
            ExprKind::StructLit { fields, .. } => fields
                .iter()
                .find_map(|field| self.carried(&field.value))
                .map(|(param, _)| (param, expr.span)),
            ExprKind::List(items) => items
                .iter()
                .find_map(|item| self.carried(item))
                .map(|(param, _)| (param, expr.span)),
            ExprKind::Tuple(items) => items.iter().find_map(|item| self.carried(item)),
            ExprKind::BracketApply { base, args, .. } => {
                // An element of the parameter: `xs[0]`, one value argument.
                let [IndexArg::Value(arg)] = args.as_slice() else {
                    return None;
                };
                if arg.mode.is_some() || matches!(&*arg.expr.kind, ExprKind::Range { .. }) {
                    return None;
                }
                let ExprKind::Path(path) = &*base.kind else {
                    return None;
                };
                let [only] = path.segments.as_slice() else {
                    return None;
                };
                let ty = self.lent.get(&only.name)?;
                let element = element_type(ty)?;
                (self.is_generic(element)
                    || reaches(self.module, element, self.generics, &mut BTreeSet::new()))
                .then(|| (only.name.clone(), expr.span))
            }
            ExprKind::Block(block) => block.tail.as_deref().and_then(|tail| self.carried(tail)),
            ExprKind::If {
                then, otherwise, ..
            } => then
                .tail
                .as_deref()
                .and_then(|tail| self.carried(tail))
                .or_else(|| otherwise.as_ref().and_then(|other| self.carried(other))),
            _ => None,
        }
    }

    fn is_generic(&self, ty: &Type) -> bool {
        matches!(&*ty.kind, TypeKind::Path { path, args }
            if args.is_empty()
                && path.segments.len() == 1
                && self.generics.iter().any(|g| *g == path.segments[0].name))
    }

    /// The walk: `return` operands anywhere outside a closure, and the
    /// statements of every nested block.
    fn expr(&mut self, expr: &Expr) {
        match &*expr.kind {
            ExprKind::Return(Some(operand)) => {
                self.returned(operand);
                self.expr(operand);
            }
            // A closure's body returns from the closure, not from this
            // function, and is not walked.
            ExprKind::Closure { .. } => {}
            ExprKind::Block(block) => self.block(block, false),
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                self.expr(cond);
                self.block(then, false);
                if let Some(other) = otherwise {
                    self.expr(other);
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    self.expr(&arm.body);
                }
            }
            ExprKind::For { iter, body, .. } => {
                self.expr(iter);
                self.block(body, false);
            }
            ExprKind::While { cond, body } => {
                self.expr(cond);
                self.block(body, false);
            }
            ExprKind::Loop { body } => self.block(body, false),
            ExprKind::Group(inner)
            | ExprKind::Try(inner)
            | ExprKind::FromEnd(inner)
            | ExprKind::Break(Some(inner)) => self.expr(inner),
            ExprKind::Unary { operand, .. } => self.expr(operand),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::Cast { expr: inner, .. } => self.expr(inner),
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                for arg in args {
                    self.expr(&arg.expr);
                }
            }
            ExprKind::BracketApply { base, args, .. } => {
                self.expr(base);
                for arg in args {
                    if let IndexArg::Value(arg) = arg {
                        self.expr(&arg.expr);
                    }
                }
            }
            ExprKind::Member { base, .. } => self.expr(base),
            ExprKind::ModedReceiver { place, .. } => self.expr(place),
            ExprKind::StructLit { fields, .. } => {
                for field in fields {
                    self.expr(&field.value);
                }
            }
            ExprKind::Tuple(items) | ExprKind::List(items) => {
                for item in items {
                    self.expr(item);
                }
            }
            ExprKind::Range { start, end, .. } => {
                if let Some(start) = start {
                    self.expr(start);
                }
                if let Some(end) = end {
                    self.expr(end);
                }
            }
            ExprKind::ElseDefault { expr: inner, .. } => self.expr(inner),
            _ => {}
        }
    }
}

/// The parameter a store's place is rooted at: the name itself, or a chain of
/// field reads from it (`out`, `out.items`). An index anywhere in the chain
/// is a copying store, and has no root here.
fn mut_root(place: &Expr) -> Option<String> {
    match &*place.kind {
        ExprKind::Path(path) => path.segments.first().map(|head| head.name.clone()),
        ExprKind::Member { base, .. } => mut_root(base),
        _ => None,
    }
}

/// The element type of a declared `List[E]`, `Pool[E]` or `Map[K, E]`.
fn element_type(ty: &Type) -> Option<&Type> {
    let TypeKind::Path { path, args } = &*ty.kind else {
        return None;
    };
    let [only] = path.segments.as_slice() else {
        return None;
    };
    let index = match (only.name.as_str(), args.len()) {
        ("List" | "Pool", 1) => 0,
        ("Map", 2) => 1,
        _ => return None,
    };
    match &args[index] {
        TypeArg::Type(element) => Some(element),
        TypeArg::Expr(_) => None,
    }
}

/// Whether a value of the declared type `ty` can reach shared storage, as far
/// as this rung can read it: a container, a tuple holding one, or a struct
/// this module declares with a field that does. A bare type parameter is not
/// judged (below).
fn reaches(module: &Module, ty: &Type, generics: &[String], seen: &mut BTreeSet<String>) -> bool {
    match &*ty.kind {
        TypeKind::Path { path, .. } => {
            let [only] = path.segments.as_slice() else {
                return false;
            };
            let name = only.name.as_str();
            if matches!(name, "List" | "Map" | "Pool") {
                return true;
            }
            // A bare type parameter is not judged. The clause says one
            // always can reach shared storage, and the compiler refuses
            // `fn id[T](x: T) -> T { x }`; but a call that binds `T` is
            // checked first, at an earlier rung this machine does not
            // perform (`[type.generic.bind]`'s E0401), so a refusal here
            // could report a code the compiler does not report first
            // (`typecheck/generic_bind_scalar.lu`). An element of a
            // container whose element type is a parameter is judged (see
            // `carried`): the container itself already reaches.
            if generics.iter().any(|g| g == name) {
                return false;
            }
            if !seen.insert(name.to_owned()) {
                return false;
            }
            match module.items.get(name) {
                Some((Def::Struct(def), _)) if def.generics.is_empty() => def
                    .fields
                    .iter()
                    .any(|field| reaches(module, &field.ty, generics, seen)),
                _ => false,
            }
        }
        TypeKind::Tuple(items) => items
            .iter()
            .any(|item| reaches(module, item, generics, seen)),
        _ => false,
    }
}

/// Every name a `let`/`var` (or a `for`, `match` or closure pattern) binds in
/// the block, with how many times, and every name a statement assigns.
fn names_of_block(
    block: &Block,
    spelled: &mut BTreeMap<String, usize>,
    assigned: &mut BTreeSet<String>,
) {
    for stmt in &block.stmts {
        match &stmt.kind {
            StmtKind::Binding(binding) => {
                names_of_pattern(&binding.pattern, spelled);
                names_of_expr(&binding.value, spelled, assigned);
            }
            StmtKind::Assign { place, value, .. } => {
                if let ExprKind::Path(path) = &*place.kind
                    && let Some(head) = path.segments.first()
                {
                    assigned.insert(head.name.clone());
                }
                names_of_expr(place, spelled, assigned);
                names_of_expr(value, spelled, assigned);
            }
            StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => {
                names_of_expr(expr, spelled, assigned);
            }
            StmtKind::AssumeNoalias(operands) => {
                for operand in operands {
                    names_of_expr(operand, spelled, assigned);
                }
            }
            StmtKind::Item(_) => {}
        }
    }
    if let Some(tail) = &block.tail {
        names_of_expr(tail, spelled, assigned);
    }
}

fn names_of_pattern(pattern: &crate::ast::Pattern, spelled: &mut BTreeMap<String, usize>) {
    match &*pattern.kind {
        PatKind::Binding(ident) => *spelled.entry(ident.name.clone()).or_insert(0) += 1,
        PatKind::Variant { fields, .. } => {
            for field in fields {
                names_of_pattern(field, spelled);
            }
        }
        PatKind::Tuple(items) => {
            for item in items {
                names_of_pattern(item, spelled);
            }
        }
        PatKind::Struct { fields, .. } => {
            for field in fields {
                match &field.pattern {
                    Some(sub) => names_of_pattern(sub, spelled),
                    None => *spelled.entry(field.name.name.clone()).or_insert(0) += 1,
                }
            }
        }
        PatKind::At { name, pattern } => {
            *spelled.entry(name.name.clone()).or_insert(0) += 1;
            names_of_pattern(pattern, spelled);
        }
        PatKind::Or(alternatives) => {
            for alternative in alternatives {
                names_of_pattern(alternative, spelled);
            }
        }
        _ => {}
    }
}

fn names_of_expr(
    expr: &Expr,
    spelled: &mut BTreeMap<String, usize>,
    assigned: &mut BTreeSet<String>,
) {
    match &*expr.kind {
        ExprKind::Block(block) | ExprKind::Loop { body: block } => {
            names_of_block(block, spelled, assigned);
        }
        ExprKind::If {
            cond,
            then,
            otherwise,
        } => {
            names_of_expr(cond, spelled, assigned);
            names_of_block(then, spelled, assigned);
            if let Some(other) = otherwise {
                names_of_expr(other, spelled, assigned);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            names_of_expr(scrutinee, spelled, assigned);
            for arm in arms {
                names_of_pattern(&arm.pattern, spelled);
                if let Some(guard) = &arm.guard {
                    names_of_expr(guard, spelled, assigned);
                }
                names_of_expr(&arm.body, spelled, assigned);
            }
        }
        ExprKind::For {
            pattern,
            iter,
            body,
        } => {
            names_of_pattern(pattern, spelled);
            names_of_expr(iter, spelled, assigned);
            names_of_block(body, spelled, assigned);
        }
        ExprKind::While { cond, body } => {
            names_of_expr(cond, spelled, assigned);
            names_of_block(body, spelled, assigned);
        }
        // A closure may assign a local it captured: with one in the body, no
        // local is a certain carrier (the parameters themselves still are).
        ExprKind::Closure { .. } => {
            assigned.insert(CLOSURE.to_owned());
        }
        ExprKind::Group(inner)
        | ExprKind::Try(inner)
        | ExprKind::FromEnd(inner)
        | ExprKind::Return(Some(inner))
        | ExprKind::Break(Some(inner)) => names_of_expr(inner, spelled, assigned),
        ExprKind::Unary { operand, .. } => names_of_expr(operand, spelled, assigned),
        ExprKind::Binary { lhs, rhs, .. } => {
            names_of_expr(lhs, spelled, assigned);
            names_of_expr(rhs, spelled, assigned);
        }
        ExprKind::Cast { expr: inner, .. } | ExprKind::ElseDefault { expr: inner, .. } => {
            names_of_expr(inner, spelled, assigned);
        }
        ExprKind::Call { callee, args } => {
            names_of_expr(callee, spelled, assigned);
            for arg in args {
                names_of_expr(&arg.expr, spelled, assigned);
            }
        }
        ExprKind::BracketApply { base, args, .. } => {
            names_of_expr(base, spelled, assigned);
            for arg in args {
                if let IndexArg::Value(arg) = arg {
                    names_of_expr(&arg.expr, spelled, assigned);
                }
            }
        }
        ExprKind::Member { base, .. } => names_of_expr(base, spelled, assigned),
        ExprKind::ModedReceiver { place, .. } => names_of_expr(place, spelled, assigned),
        ExprKind::StructLit { fields, .. } => {
            for field in fields {
                names_of_expr(&field.value, spelled, assigned);
            }
        }
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            for item in items {
                names_of_expr(item, spelled, assigned);
            }
        }
        ExprKind::Range { start, end, .. } => {
            if let Some(start) = start {
                names_of_expr(start, spelled, assigned);
            }
            if let Some(end) = end {
                names_of_expr(end, spelled, assigned);
            }
        }
        _ => {}
    }
}

/// Every function item a block declares, at any depth outside closures.
fn nested_fns_of_block<'a>(block: &'a Block, out: &mut Vec<&'a FnDecl>) {
    for stmt in &block.stmts {
        if let StmtKind::Item(item) = &stmt.kind
            && let ItemKind::Fn(decl) = &item.kind
        {
            out.push(decl);
        }
    }
}
