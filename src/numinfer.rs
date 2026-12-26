//! `[type.numlit.value]`: infer an unannotated integer binding from
//! later uses before the evaluator defaults it to `i32`. A declared `int`
//! can decide an accumulator, just as a `wrapping[T]` can decide the
//! count of a shift (`[type.int.shift]`). Do not widen the initial literal:
//! it must fit `i32` before the binding can carry another type.
//!
//! This is not a type checker. Follow uniquely bound names in one body,
//! including arithmetic derived from those names. Link counters that must
//! share a type. Read concrete expectations from declarations and casts,
//! not from the observed magnitude or the branch taken at runtime. Do not
//! pick between conflicting declarations or guess an unknown signature.
//! The evaluator annotates only its private program copy, after resolution.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::ast::{
    BinOp, Block, Expr, ExprKind, FnDecl, ItemKind, ParamKind, PatKind, StmtKind, StrPart, Type,
    UnOp,
};
use crate::sema::{Def, Program};

type Integer = (String, Type);

/// Every function body's counters typed where the rule above is certain.
pub(crate) fn type_counters(program: &mut Program) {
    for module in program.modules.values_mut() {
        let items: BTreeMap<String, Name> = module
            .items
            .iter()
            .filter_map(|(name, (def, _))| match def {
                Def::Binding(binding) => {
                    let ty = binding.ty.as_ref()?;
                    let spelling = crate::lint::int_spelling(ty)?;
                    Some((name.clone(), Name::Known(spelling, ty.clone())))
                }
                Def::Fn(decl) if decl.generics.is_empty() && decl.variadic.is_none() => {
                    let args = decl
                        .params
                        .iter()
                        .map(|param| match &param.kind {
                            ParamKind::Named { ty, .. } => integer(ty),
                            _ => None,
                        })
                        .collect();
                    Some((name.clone(), Name::Function(args)))
                }
                _ => None,
            })
            .collect();
        for (def, _) in module.items.values_mut() {
            if let Def::Fn(decl) = def {
                type_fn(Arc::make_mut(decl), &items);
            }
        }
        for by_name in module.methods.values_mut() {
            for methods in by_name.values_mut() {
                for method in methods {
                    type_fn(Arc::make_mut(&mut method.decl), &items);
                }
            }
        }
        for by_name in module.trait_defaults.values_mut() {
            for decl in by_name.values_mut() {
                type_fn(Arc::make_mut(decl), &items);
            }
        }
    }
}

/// One body: decide, then write each decided counter's annotation (and the
/// nested `fn` items' bodies, each its own).
fn type_fn(decl: &mut FnDecl, items: &BTreeMap<String, Name>) {
    let Some(body) = decl.body.as_ref() else {
        return;
    };
    let decided = decide(decl, body, items);
    if let Some(body) = decl.body.as_mut() {
        write_block(body, &decided, items);
    }
}

fn write_block(
    block: &mut Block,
    decided: &BTreeMap<(usize, usize), Type>,
    items: &BTreeMap<String, Name>,
) {
    for stmt in &mut block.stmts {
        match &mut stmt.kind {
            StmtKind::Binding(binding) => {
                if binding.ty.is_none()
                    && let Some(ty) = decided.get(&(binding.span.start, binding.span.end))
                {
                    binding.ty = Some(ty.clone());
                }
                write_expr(&mut binding.value, decided, items);
            }
            StmtKind::Assign { place, value, .. } => {
                write_expr(place, decided, items);
                write_expr(value, decided, items);
            }
            StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => {
                write_expr(expr, decided, items);
            }
            StmtKind::AssumeNoalias(es) => {
                for e in es {
                    write_expr(e, decided, items);
                }
            }
            StmtKind::Item(item) => {
                if let ItemKind::Fn(decl) = &mut item.kind {
                    type_fn(decl, items);
                }
            }
        }
    }
    if let Some(tail) = &mut block.tail {
        write_expr(tail, decided, items);
    }
}

/// The blocks inside an expression, where a counter's binding may sit.
fn write_expr(
    expr: &mut Expr,
    decided: &BTreeMap<(usize, usize), Type>,
    items: &BTreeMap<String, Name>,
) {
    match &mut *expr.kind {
        ExprKind::Block(block)
        | ExprKind::Loop { body: block }
        | ExprKind::Unsafe { body: block } => write_block(block, decided, items),
        ExprKind::While { cond, body } => {
            write_expr(cond, decided, items);
            write_block(body, decided, items);
        }
        ExprKind::If {
            cond,
            then,
            otherwise,
        } => {
            write_expr(cond, decided, items);
            write_block(then, decided, items);
            if let Some(other) = otherwise {
                write_expr(other, decided, items);
            }
        }
        ExprKind::For { iter, body, .. } => {
            write_expr(iter, decided, items);
            write_block(body, decided, items);
        }
        _ => {}
    }
}

/// What an expression is, to this pass.
#[derive(Clone)]
enum Info {
    /// Literals and counters only: their type is still open, and they share
    /// it (the counters listed).
    Open(Vec<usize>),
    /// A value of this declared integer type (its spelling, the type).
    Known(String, Type),
    /// Anything else: not an integer this pass can type.
    Other,
}

/// A name in scope.
#[derive(Clone)]
enum Name {
    Counter(usize),
    Known(String, Type),
    List(Type),
    Function(std::sync::Arc<[Option<Integer>]>),
    Opaque,
}

fn integer(ty: &Type) -> Option<Integer> {
    Some((crate::lint::int_spelling(ty)?, ty.clone()))
}

fn list_element(ty: &Type) -> Option<Type> {
    let crate::ast::TypeKind::Path { path, args } = &*ty.kind else {
        return None;
    };
    let [crate::ast::TypeArg::Type(elem)] = args.as_slice() else {
        return None;
    };
    (path.is_single()
        && path.segments[0].name == "List"
        && crate::lint::int_spelling(elem).as_deref() == Some("int"))
    .then(|| elem.clone())
}

// In particular, `let w = if flag { 1 } else { 0 }` can itself meet an
// int expectation later. An expression with arithmetic at the binding
// must still do that arithmetic in its own context, not the later one.
fn small_literal(expr: &Expr) -> bool {
    match &*expr.kind {
        ExprKind::Int(text) => crate::lint::parse_int_literal(text)
            .is_some_and(|v| (0..=i128::from(i32::MAX)).contains(&v)),
        ExprKind::Block(block) => {
            block.stmts.is_empty() && block.tail.as_deref().is_some_and(small_literal)
        }
        ExprKind::If {
            then,
            otherwise: Some(other),
            ..
        } => {
            then.stmts.is_empty()
                && then.tail.as_deref().is_some_and(small_literal)
                && small_literal(other)
        }
        _ => false,
    }
}

struct Counter {
    key: (usize, usize),
    parent: usize,
    decided: Option<Integer>,
    conflict: bool,
    left_alone: bool,
}

struct Decide<'a> {
    counters: Vec<Counter>,
    result: Option<Integer>,
    scopes: Vec<Vec<(String, Name)>>,
    /// How many binders each name has in the body (any pattern, any depth).
    binders: BTreeMap<String, usize>,
    params: BTreeSet<String>,
    items: &'a BTreeMap<String, Name>,
}

fn decide(
    decl: &FnDecl,
    body: &Block,
    items: &BTreeMap<String, Name>,
) -> BTreeMap<(usize, usize), Type> {
    let binders = crate::lint::bound_name_counts(body);
    let mut walk = Decide {
        counters: Vec::new(),
        result: decl.ret.as_ref().and_then(|ret| integer(&ret.ty)),
        scopes: vec![Vec::new()],
        binders,
        params: BTreeSet::new(),
        items,
    };
    for param in &decl.params {
        if let ParamKind::Named { name, ty } = &param.kind {
            walk.params.insert(name.name.clone());
            let named = match crate::lint::int_spelling(ty) {
                Some(spelling) if !walk.binders.contains_key(&name.name) => {
                    Name::Known(spelling, ty.clone())
                }
                _ if !walk.binders.contains_key(&name.name) => {
                    list_element(ty).map_or(Name::Opaque, Name::List)
                }
                _ => Name::Opaque,
            };
            walk.declare(&name.name, named);
        }
    }
    let tail = walk.block(body);
    if let Some((spelling, ty)) = walk.result.take()
        && let Info::Open(ids) = tail
    {
        walk.settle(&ids, &spelling, &ty);
    }
    let mut out = BTreeMap::new();
    for id in 0..walk.counters.len() {
        let root = walk.root(id);
        let group = &walk.counters[root];
        if let Some((spelling, ty)) = &group.decided
            && !group.conflict
            && !group.left_alone
            && (spelling == "int" || spelling.starts_with("wrapping["))
        {
            out.insert(walk.counters[id].key, ty.clone());
        }
    }
    out
}

impl Decide<'_> {
    fn root(&mut self, mut id: usize) -> usize {
        while self.counters[id].parent != id {
            let up = self.counters[id].parent;
            self.counters[id].parent = self.counters[up].parent;
            id = up;
        }
        id
    }

    fn declare(&mut self, name: &str, named: Name) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.push((name.to_owned(), named));
        }
    }

    fn lookup(&self, name: &str) -> Name {
        for scope in self.scopes.iter().rev() {
            if let Some((_, named)) = scope.iter().rev().find(|(n, _)| n == name) {
                return named.clone();
            }
        }
        match self.items.get(name) {
            Some(named) if !self.binders.contains_key(name) && !self.params.contains(name) => {
                named.clone()
            }
            _ => Name::Opaque,
        }
    }

    /// The counters share one type from here on.
    fn link(&mut self, ids: &[usize]) {
        let Some((&first, rest)) = ids.split_first() else {
            return;
        };
        let a = self.root(first);
        for &id in rest {
            let b = self.root(id);
            if a == b {
                continue;
            }
            self.counters[b].parent = a;
            let moved = self.counters[b].decided.take();
            let (conflict, left_alone) = (self.counters[b].conflict, self.counters[b].left_alone);
            let group = &mut self.counters[a];
            group.conflict |= conflict;
            group.left_alone |= left_alone;
            match (&group.decided, moved) {
                (Some((x, _)), Some((y, _))) if *x != y => group.conflict = true,
                (None, Some(d)) => group.decided = Some(d),
                _ => {}
            }
        }
    }

    /// The counters meet a value of `spelling`'s type.
    fn settle(&mut self, ids: &[usize], spelling: &str, ty: &Type) {
        for &id in ids {
            let root = self.root(id);
            let group = &mut self.counters[root];
            match &group.decided {
                Some((have, _)) if have != spelling => group.conflict = true,
                Some(_) => {}
                None => group.decided = Some((spelling.to_owned(), ty.clone())),
            }
        }
    }

    /// The counters were used where this pass cannot tell what decides them.
    fn leave_alone(&mut self, info: &Info) {
        if let Info::Open(ids) = info {
            for &id in ids {
                let root = self.root(id);
                self.counters[root].left_alone = true;
            }
        }
    }

    /// Two operands of one type (an arithmetic, bitwise, shift or
    /// comparison operator, or an assignment's two sides).
    fn meet(&mut self, left: Info, right: Info) -> Info {
        match (left, right) {
            (Info::Open(mut a), Info::Open(b)) => {
                a.extend(b);
                self.link(&a);
                Info::Open(a)
            }
            (Info::Open(a), Info::Known(spelling, ty))
            | (Info::Known(spelling, ty), Info::Open(a)) => {
                self.settle(&a, &spelling, &ty);
                Info::Known(spelling, ty)
            }
            (Info::Known(spelling, ty), Info::Known(..)) => Info::Known(spelling, ty),
            (open @ Info::Open(_), Info::Other) | (Info::Other, open @ Info::Open(_)) => {
                self.leave_alone(&open);
                Info::Other
            }
            _ => Info::Other,
        }
    }

    fn block(&mut self, block: &Block) -> Info {
        self.scopes.push(Vec::new());
        // A local function can hide an item with a different signature.
        for stmt in &block.stmts {
            if let StmtKind::Item(item) = &stmt.kind
                && let ItemKind::Fn(decl) = &item.kind
            {
                self.declare(&decl.name.name, Name::Opaque);
            }
        }
        for stmt in &block.stmts {
            match &stmt.kind {
                StmtKind::Binding(binding) => {
                    let value = self.expr(&binding.value);
                    let PatKind::Binding(ident) = &*binding.pattern.kind else {
                        self.leave_alone(&value);
                        // The names a destructuring binds are opaque here.
                        let mut names = BTreeSet::new();
                        pattern_names(&binding.pattern, &mut names);
                        for name in names {
                            self.declare(&name, Name::Opaque);
                        }
                        continue;
                    };
                    let once = self.binders.get(&ident.name).copied() == Some(1)
                        && !self.params.contains(&ident.name);
                    let named = match &binding.ty {
                        Some(ty) => match crate::lint::int_spelling(ty) {
                            Some(spelling) => {
                                if let Info::Open(ids) = &value {
                                    let ids = ids.clone();
                                    self.settle(&ids, &spelling, ty);
                                }
                                if once {
                                    Name::Known(spelling, ty.clone())
                                } else {
                                    Name::Opaque
                                }
                            }
                            None => {
                                self.leave_alone(&value);
                                if once {
                                    list_element(ty).map_or(Name::Opaque, Name::List)
                                } else {
                                    Name::Opaque
                                }
                            }
                        },
                        None => match (&*binding.value.kind, &value) {
                            (_, Info::Open(ids))
                                if ids.is_empty() && once && small_literal(&binding.value) =>
                            {
                                let id = self.counters.len();
                                self.counters.push(Counter {
                                    key: (binding.span.start, binding.span.end),
                                    parent: id,
                                    decided: None,
                                    conflict: false,
                                    left_alone: false,
                                });
                                Name::Counter(id)
                            }
                            // The operands of a derived arithmetic expression
                            // are linked already. Typing the first one types
                            // the expression; don't annotate the expression.
                            (_, Info::Open(ids)) if once && !ids.is_empty() => {
                                Name::Counter(ids[0])
                            }
                            (_, Info::Known(spelling, ty)) if once => {
                                Name::Known(spelling.clone(), ty.clone())
                            }
                            _ => {
                                self.leave_alone(&value);
                                Name::Opaque
                            }
                        },
                    };
                    self.declare(&ident.name, named);
                }
                StmtKind::Assign { place, value, .. } => {
                    let place = self.expr(place);
                    let value = self.expr(value);
                    self.meet(place, value);
                }
                StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => {
                    self.expr(expr);
                }
                StmtKind::AssumeNoalias(es) => {
                    for e in es {
                        let info = self.expr(e);
                        self.leave_alone(&info);
                    }
                }
                // A nested `fn` is its own body, typed by its own pass.
                StmtKind::Item(_) => {}
            }
        }
        let tail = match &block.tail {
            Some(tail) => self.expr(tail),
            None => Info::Other,
        };
        self.scopes.pop();
        tail
    }

    fn expr(&mut self, expr: &Expr) -> Info {
        match &*expr.kind {
            ExprKind::Int(_) => Info::Open(Vec::new()),
            ExprKind::Group(inner) => self.expr(inner),
            ExprKind::Path(path) if path.is_single() => match self.lookup(&path.segments[0].name) {
                Name::Counter(id) => Info::Open(vec![id]),
                Name::Known(spelling, ty) => Info::Known(spelling, ty),
                Name::Opaque | Name::Function(_) | Name::List(_) => Info::Other,
            },
            ExprKind::Unary {
                op: UnOp::Neg | UnOp::Not,
                operand,
            } => self.expr(operand),
            ExprKind::Binary { op, lhs, rhs } => {
                let left = self.expr(lhs);
                let right = self.expr(rhs);
                match op {
                    BinOp::And | BinOp::Or => {
                        self.leave_alone(&left);
                        self.leave_alone(&right);
                        Info::Other
                    }
                    BinOp::Eq
                    | BinOp::Ne
                    | BinOp::Lt
                    | BinOp::Gt
                    | BinOp::Le
                    | BinOp::Ge
                    | BinOp::Cmp => {
                        self.meet(left, right);
                        Info::Other
                    }
                    _ => self.meet(left, right),
                }
            }
            // A cast converts from any integer type: it decides nothing about
            // its operand, and its own type is the one it names.
            ExprKind::Cast { expr: inner, ty } => {
                self.expr(inner);
                match crate::lint::int_spelling(ty) {
                    Some(spelling) => Info::Known(spelling, ty.clone()),
                    None => Info::Other,
                }
            }
            // An interpolation hole renders any integer: it decides nothing.
            ExprKind::Str(lit) => {
                for part in &lit.parts {
                    if let StrPart::Interp(interp) = part {
                        self.expr(&interp.expr);
                    }
                }
                Info::Other
            }
            ExprKind::Block(block) => self.block(block),
            ExprKind::If {
                cond,
                then,
                otherwise: Some(other),
            } if small_literal(expr) => {
                self.expr(cond);
                let yes = self.block(then);
                let no = self.expr(other);
                self.meet(yes, no)
            }
            ExprKind::Return(Some(value)) => {
                let info = self.expr(value);
                if let (Info::Open(ids), Some((spelling, ty))) = (&info, self.result.clone()) {
                    self.settle(ids, &spelling, &ty);
                } else {
                    self.leave_alone(&info);
                }
                Info::Other
            }
            ExprKind::Closure { body, .. } => {
                // `return` inside the closure does not return from this fn.
                let result = self.result.take();
                let value = self.expr(body);
                self.leave_alone(&value);
                self.result = result;
                Info::Other
            }
            ExprKind::Call { callee, args } => {
                let params = match &*callee.kind {
                    ExprKind::Path(path) if path.is_single() => {
                        match self.lookup(&path.segments[0].name) {
                            Name::Function(params) if params.len() == args.len() => Some(params),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                if params.is_none() {
                    let target = self.expr(callee);
                    self.leave_alone(&target);
                }
                for (i, arg) in args.iter().enumerate() {
                    let value = self.expr(&arg.expr);
                    let param = params.as_ref().and_then(|p| p[i].as_ref());
                    if let (Info::Open(ids), Some((spelling, ty))) = (&value, param) {
                        self.settle(ids, spelling, ty);
                    } else {
                        self.leave_alone(&value);
                    }
                }
                Info::Other
            }
            ExprKind::For {
                pattern,
                iter,
                body,
            } => {
                let source = self.expr(iter);
                self.leave_alone(&source);
                self.scopes.push(Vec::new());
                if let PatKind::Binding(ident) = &*pattern.kind
                    && let ExprKind::Path(path) = &*iter.kind
                    && path.is_single()
                    && let Name::List(elem) = self.lookup(&path.segments[0].name)
                    && self.binders.get(&ident.name) == Some(&1)
                    && !self.params.contains(&ident.name)
                {
                    self.declare(&ident.name, Name::Known("int".to_owned(), elem));
                }
                let tail = self.block(body);
                self.leave_alone(&tail);
                self.scopes.pop();
                Info::Other
            }
            // Every other shape: its children are read, and an open value
            // reaching one of them is a use this pass cannot type.
            _ => {
                let mut children: Vec<Info> = Vec::new();
                let mut blocks: Vec<&Block> = Vec::new();
                let mut exprs: Vec<&Expr> = Vec::new();
                crate::rowmatch::each_child_with_blocks(expr, &mut |child| match child {
                    crate::rowmatch::Child::Expr(child) => exprs.push(child),
                    crate::rowmatch::Child::Block(block) => blocks.push(block),
                });
                for child in exprs {
                    children.push(self.expr(child));
                }
                for block in blocks {
                    children.push(self.block(block));
                }
                for info in &children {
                    self.leave_alone(info);
                }
                Info::Other
            }
        }
    }
}

/// Every name a pattern binds.
fn pattern_names(pattern: &crate::ast::Pattern, out: &mut BTreeSet<String>) {
    match &*pattern.kind {
        PatKind::Binding(ident) => {
            out.insert(ident.name.clone());
        }
        PatKind::At { name, pattern } => {
            out.insert(name.name.clone());
            pattern_names(pattern, out);
        }
        PatKind::Variant { fields, .. } => fields.iter().for_each(|p| pattern_names(p, out)),
        PatKind::Tuple(parts) | PatKind::Or(parts) => {
            parts.iter().for_each(|p| pattern_names(p, out));
        }
        PatKind::Struct { fields, .. } => {
            for field in fields {
                match &field.pattern {
                    Some(p) => pattern_names(p, out),
                    None => {
                        out.insert(field.name.name.clone());
                    }
                }
            }
        }
        PatKind::Wildcard | PatKind::Literal(_) | PatKind::Range { .. } | PatKind::Path(_) => {}
    }
}
