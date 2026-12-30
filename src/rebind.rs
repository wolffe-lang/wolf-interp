//! One file's spelling of a module, changed to the module's own key.
//!
//! A `use` binds a name for the file that wrote it, and the last segment of a
//! path is only that name: two files may each say `view` and mean two
//! directories (wolf-interp#485). The program keeps its modules under one key
//! each, so a file whose name for a module is another module's key is
//! rewritten, before anything is collected from it, to say the key instead.
//!
//! The rewrite needs no scopes. A local that shares the import's name is
//! renamed with it, at its binding and at every read, and stays the same
//! local. Members, fields and methods are not names in scope and keep their
//! spelling. Spans do not move.

use std::collections::BTreeMap;

use crate::ast::{
    Block, ElseHandler, EnumDef, Expr, ExprKind, FmtPart, FnDecl, FnQual, Ident, IndexArg, Item,
    ItemKind, ParamKind, PatKind, Path, Pattern, RegionStrategy, SelectArmKind, StmtKind, StrLit,
    StrPart, StructDef, Type, TypeArg, TypeDef, TypeKind, Unit, UseDecl,
};

/// Rewrites `unit` so that each name in `keys` reads as its key.
pub(crate) fn rebind(unit: &mut Unit, keys: &BTreeMap<String, String>) {
    let walk = Rebind { keys };
    let mut items = Vec::with_capacity(unit.items.len());
    for mut item in std::mem::take(&mut unit.items) {
        match &mut item.kind {
            ItemKind::Use(decl) => {
                let split = walk.import(decl);
                if split.is_empty() {
                    items.push(item);
                    continue;
                }
                for decl in split {
                    items.push(Item {
                        kind: ItemKind::Use(Box::new(decl)),
                        ..item.clone()
                    });
                }
            }
            _ => {
                walk.item(&mut item);
                items.push(item);
            }
        }
    }
    unit.items = items;
}

struct Rebind<'a> {
    keys: &'a BTreeMap<String, String>,
}

impl Rebind<'_> {
    fn name(&self, name: &mut Ident) {
        if let Some(key) = self.keys.get(&name.name) {
            name.name.clone_from(key);
        }
    }

    /// A path whose first segment names a module: one with a second segment.
    fn head(&self, path: &mut Path) {
        if path.segments.len() > 1 {
            self.name(&mut path.segments[0]);
        }
    }

    /// Gives the import its key as an alias. A `{…}` list has no place for
    /// one: if a name in it has a key, the answer is an import for each name,
    /// in the list's order, to stand for it.
    fn import(&self, decl: &mut UseDecl) -> Vec<UseDecl> {
        let key = |bound: &Ident| {
            self.keys.get(&bound.name).map(|key| Ident {
                name: key.clone(),
                span: bound.span,
            })
        };
        if decl.list.is_empty() {
            let bound = decl.alias.as_ref().or_else(|| decl.path.segments.last());
            if let Some(alias) = bound.and_then(key) {
                decl.alias = Some(alias);
            }
            return Vec::new();
        }
        if decl.list.iter().all(|name| key(name).is_none()) {
            return Vec::new();
        }
        decl.list
            .iter()
            .map(|name| {
                let mut path = decl.path.clone();
                path.segments.push(name.clone());
                UseDecl {
                    path,
                    list: Vec::new(),
                    alias: key(name),
                    span: decl.span,
                }
            })
            .collect()
    }

    fn item(&self, item: &mut Item) {
        match &mut item.kind {
            ItemKind::Fn(decl) => self.function(decl),
            ItemKind::Binding(binding) => self.binding(binding),
            ItemKind::TypeAlias(alias) => {
                self.generics(&mut alias.generics);
                match &mut alias.def {
                    TypeDef::Struct(def) => self.structure(def),
                    TypeDef::Enum(def) => self.enumeration(def),
                    TypeDef::Alias(ty) => self.ty(ty),
                }
            }
            ItemKind::Struct(def) => self.structure(def),
            ItemKind::Enum(def) => self.enumeration(def),
            ItemKind::Trait(def) => {
                self.generics(&mut def.generics);
                if let Some(alias) = &mut def.alias {
                    self.bound(alias);
                }
                self.items(&mut def.members);
            }
            ItemKind::Impl(def) => {
                self.generics(&mut def.generics);
                self.ty(&mut def.trait_or_subject);
                if let Some(subject) = &mut def.subject {
                    self.ty(subject);
                }
                self.items(&mut def.members);
            }
            ItemKind::ErrorAlias(alias) => self.row(&mut alias.row),
            ItemKind::ExternLet(def) => {
                if let Some(ty) = &mut def.ty {
                    self.ty(ty);
                }
                if let Some(value) = &mut def.value {
                    self.expr(value);
                }
            }
            ItemKind::Use(_) | ItemKind::ImportC(_) => {}
        }
    }

    fn items(&self, items: &mut [Item]) {
        for item in items {
            self.item(item);
        }
    }

    fn generics(&self, generics: &mut [crate::ast::GenericParam]) {
        for generic in generics {
            if let Some(bound) = &mut generic.bound {
                self.bound(bound);
            }
        }
    }

    fn bound(&self, bound: &mut crate::ast::Bound) {
        if let crate::ast::Bound::Paths(paths) = bound {
            for path in paths {
                self.head(path);
            }
        }
    }

    fn function(&self, decl: &mut FnDecl) {
        for qual in &mut decl.quals {
            if let FnQual::Extern { abi, .. } = qual {
                self.text(abi);
            }
        }
        self.generics(&mut decl.generics);
        for param in &mut decl.params {
            if let ParamKind::Named { name, ty } = &mut param.kind {
                self.name(name);
                self.ty(ty);
            }
        }
        if let Some(ret) = &mut decl.ret {
            self.ret(ret);
        }
        if let Some(body) = &mut decl.body {
            self.block(body);
        }
    }

    fn ret(&self, ret: &mut crate::ast::RetType) {
        self.ty(&mut ret.ty);
        if let Some(row) = &mut ret.row {
            self.row(row);
        }
    }

    fn row(&self, row: &mut crate::ast::ErrorRow) {
        for entry in &mut row.entries {
            self.head(&mut entry.path);
            self.types(&mut entry.payload);
        }
    }

    fn structure(&self, def: &mut StructDef) {
        self.generics(&mut def.generics);
        for field in &mut def.fields {
            self.ty(&mut field.ty);
        }
    }

    fn enumeration(&self, def: &mut EnumDef) {
        self.generics(&mut def.generics);
        for variant in &mut def.variants {
            self.types(&mut variant.payload);
        }
    }

    fn types(&self, types: &mut [Type]) {
        for ty in types {
            self.ty(ty);
        }
    }

    fn ty(&self, ty: &mut Type) {
        match &mut *ty.kind {
            TypeKind::Path { path, args } => {
                self.head(path);
                for arg in args {
                    match arg {
                        TypeArg::Type(ty) => self.ty(ty),
                        TypeArg::Expr(expr) => self.expr(expr),
                    }
                }
            }
            TypeKind::ErrorUnion(ty) | TypeKind::RawPointer(ty) | TypeKind::Prefixed { ty, .. } => {
                self.ty(ty)
            }
            TypeKind::Fallible { ty, row } => {
                self.ty(ty);
                self.row(row);
            }
            TypeKind::Dyn(path) => self.head(path),
            TypeKind::Tuple(parts) => self.types(parts),
            TypeKind::Fn { params, ret } => {
                self.types(params);
                if let Some(ret) = ret {
                    self.ret(ret);
                }
            }
            TypeKind::TypeOfTypes | TypeKind::Region => {}
        }
    }

    fn pattern(&self, pattern: &mut Pattern) {
        match &mut *pattern.kind {
            PatKind::Wildcard => {}
            PatKind::Literal(value) => self.expr(value),
            PatKind::Binding(name) => self.name(name),
            PatKind::Path(path) => self.head(path),
            PatKind::Variant { path, fields } => {
                self.head(path);
                self.patterns(fields);
            }
            PatKind::Tuple(parts) | PatKind::Or(parts) => self.patterns(parts),
            PatKind::Struct { path, fields, .. } => {
                self.head(path);
                for field in fields {
                    match &mut field.pattern {
                        Some(pattern) => self.pattern(pattern),
                        // `{ view }` names the field and the local at once.
                        None if self.keys.contains_key(&field.name.name) => {
                            let mut local = field.name.clone();
                            self.name(&mut local);
                            field.pattern = Some(Pattern {
                                span: local.span,
                                kind: Box::new(PatKind::Binding(local)),
                                anchor: pattern.anchor,
                            });
                        }
                        None => {}
                    }
                }
            }
            PatKind::At { name, pattern } => {
                self.name(name);
                self.pattern(pattern);
            }
            PatKind::Range { lo, hi, .. } => {
                self.expr(lo);
                self.expr(hi);
            }
        }
    }

    fn patterns(&self, patterns: &mut [Pattern]) {
        for pattern in patterns {
            self.pattern(pattern);
        }
    }

    fn binding(&self, binding: &mut crate::ast::Binding) {
        self.pattern(&mut binding.pattern);
        if let Some(ty) = &mut binding.ty {
            self.ty(ty);
        }
        self.expr(&mut binding.value);
    }

    fn block(&self, block: &mut Block) {
        for stmt in &mut block.stmts {
            match &mut stmt.kind {
                StmtKind::Binding(binding) => self.binding(binding),
                StmtKind::Assign { place, value, .. } => {
                    self.expr(place);
                    self.expr(value);
                }
                StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => self.expr(expr),
                StmtKind::AssumeNoalias(operands) => self.exprs(operands),
                StmtKind::Item(item) => {
                    // A function inside a body is a local.
                    if let ItemKind::Fn(decl) = &mut item.kind {
                        self.name(&mut decl.name);
                    }
                    self.item(item);
                }
            }
        }
        if let Some(tail) = &mut block.tail {
            self.expr(tail);
        }
    }

    fn text(&self, lit: &mut StrLit) {
        for part in &mut lit.parts {
            if let StrPart::Interp(interp) = part {
                self.expr(&mut interp.expr);
                for part in interp.format.iter_mut().flatten() {
                    if let FmtPart::Interp(expr) = part {
                        self.expr(expr);
                    }
                }
            }
        }
    }

    fn exprs(&self, exprs: &mut [Expr]) {
        for expr in exprs {
            self.expr(expr);
        }
    }

    fn maybe(&self, expr: Option<&mut Expr>) {
        if let Some(expr) = expr {
            self.expr(expr);
        }
    }

    fn strategy(&self, strategy: Option<&mut RegionStrategy>) {
        if let Some(RegionStrategy::Pool { ty, .. }) = strategy {
            self.ty(ty);
        }
    }

    fn expr(&self, expr: &mut Expr) {
        match &mut *expr.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Wildcard
            | ExprKind::Continue => {}
            ExprKind::Str(lit) => self.text(lit),
            ExprKind::Path(path) => {
                if let Some(first) = path.segments.first_mut() {
                    self.name(first);
                }
            }
            ExprKind::StructLit { path, fields } => {
                self.head(path);
                for field in fields {
                    self.expr(&mut field.value);
                }
            }
            ExprKind::Tuple(items) | ExprKind::List(items) => self.exprs(items),
            ExprKind::Block(body) | ExprKind::Loop { body } | ExprKind::Unsafe { body } => {
                self.block(body);
            }
            ExprKind::Group(inner)
            | ExprKind::Try(inner)
            | ExprKind::FromEnd(inner)
            | ExprKind::Freeze(inner)
            | ExprKind::Unary { operand: inner, .. }
            | ExprKind::Member { base: inner, .. }
            | ExprKind::ModedReceiver { place: inner, .. } => self.expr(inner),
            ExprKind::Cast { expr: inner, ty } => {
                self.expr(inner);
                self.ty(ty);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                for arg in args {
                    self.expr(&mut arg.expr);
                }
            }
            ExprKind::BracketApply { base, args, .. } => {
                self.expr(base);
                for arg in args {
                    match arg {
                        IndexArg::Value(arg) => self.expr(&mut arg.expr),
                        IndexArg::Type(ty) => self.ty(ty),
                    }
                }
            }
            ExprKind::Range { start, end, .. } => {
                self.maybe(start.as_mut());
                self.maybe(end.as_mut());
            }
            ExprKind::ElseDefault {
                expr: inner,
                handler,
            } => {
                self.expr(inner);
                match &mut **handler {
                    ElseHandler::Block(block) => self.block(block),
                    ElseHandler::Expr(fallback) => self.expr(fallback),
                    ElseHandler::Handler { pattern, body } => {
                        self.pattern(pattern);
                        self.expr(body);
                    }
                }
            }
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                self.expr(cond);
                self.block(then);
                self.maybe(otherwise.as_mut());
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in arms {
                    self.pattern(&mut arm.pattern);
                    self.maybe(arm.guard.as_mut());
                    self.expr(&mut arm.body);
                }
            }
            ExprKind::For {
                pattern,
                iter,
                body,
            } => {
                self.pattern(pattern);
                self.expr(iter);
                self.block(body);
            }
            ExprKind::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            ExprKind::Return(value) | ExprKind::Break(value) => self.maybe(value.as_mut()),
            ExprKind::Closure { params, body, .. } => {
                for param in params {
                    self.name(&mut param.name);
                    if let Some(ty) = &mut param.ty {
                        self.ty(ty);
                    }
                }
                self.expr(body);
            }
            ExprKind::RegionSugar {
                name,
                cap,
                strategy,
                body,
            } => {
                if let Some(name) = name {
                    self.name(name);
                }
                self.maybe(cap.as_mut());
                self.strategy(strategy.as_mut());
                self.block(body);
            }
            ExprKind::RegionValue { strategy, cap } => {
                self.strategy(strategy.as_mut());
                self.maybe(cap.as_mut());
            }
            ExprKind::In { region, body } => {
                self.expr(region);
                self.block(body);
            }
            ExprKind::Scope { name, body } => {
                if let Some(name) = name {
                    self.name(name);
                }
                self.block(body);
            }
            ExprKind::SpawnProc { path, args } => {
                if let Some(first) = path.segments.first_mut() {
                    self.name(first);
                }
                for arg in args {
                    self.expr(&mut arg.expr);
                }
            }
            ExprKind::Select { arms } => {
                for arm in arms {
                    match &mut arm.kind {
                        SelectArmKind::Recv { pattern, channel } => {
                            self.pattern(pattern);
                            self.expr(channel);
                        }
                        SelectArmKind::Timeout(deadline) => self.expr(deadline),
                    }
                    self.expr(&mut arm.body);
                }
            }
            ExprKind::When { operands, body } => {
                self.exprs(operands);
                self.block(body);
            }
            ExprKind::UnsafeC { captures, .. } => {
                for capture in captures {
                    self.name(capture);
                }
            }
            ExprKind::Asm { template, operands } => {
                self.text(template);
                for operand in operands {
                    self.expr(&mut operand.value);
                }
            }
            ExprKind::Borrow { place, from } => {
                self.expr(place);
                self.expr(from);
            }
        }
    }
}
