//! `[type.numlit.adopt]`: an integer literal needs a cast to inhabit a
//! distinct integer type. Reuse the signature walk's lexical environment;
//! an unresolved name or a generic parameter is not evidence of an adapter.

use super::Scope;
use crate::ast::{Expr, ExprKind, ParamKind, PatKind, Path, Pattern, Type, TypeKind, UnOp};
use crate::diag::{Diag, Span};
use crate::eval::value::IntTy;
use crate::sema::{Def, Module, Program};

/// Resolve a declaration in the current module or under a bound module
/// name. Two modules may declare the same adapter name with different bases.
fn item<'p>(program: &'p Program, home: &'p Module, path: &Path) -> Option<(&'p Module, &'p Def)> {
    let (module, name, outside) = match path.segments.as_slice() {
        [name] => (home, &name.name, false),
        [prefix, name] if home.uses.contains(&prefix.name) => {
            (program.modules.get(&prefix.name)?, &name.name, true)
        }
        _ => return None,
    };
    Some((module, program.lookup(&module.name, name, outside)?))
}

pub(super) struct Adapter {
    name: String,
    base: String,
    width: IntTy,
}

fn adapter(program: &Program, home: &Module, ty: &Type) -> Option<Adapter> {
    let TypeKind::Path { path, args } = &*ty.kind else {
        return None;
    };
    if !args.is_empty() {
        return None;
    }
    let (module, Def::Opaque("type")) = item(program, home, path)? else {
        return None;
    };
    let base = module.distincts.get(&path.segments.last()?.name)?;
    Some(Adapter {
        name: path.spelling(),
        base: base.clone(),
        width: IntTy::named(base)?,
    })
}

/// A fitting explicit literal gets the base's width before the next read,
/// even for a `u32` or `u64` value that would not fit the `i32` default.
pub(crate) fn literal_base(program: &Program, module: &str, ty: &Type) -> Option<IntTy> {
    adapter(program, program.modules.get(module)?, ty).map(|a| a.width)
}

fn integer(expr: &Expr) -> Option<(Span, i128)> {
    match &*expr.kind {
        ExprKind::Int(text) => Some((expr.span, crate::lint::parse_int_literal(text)?)),
        ExprKind::Group(inner) => integer(inner),
        ExprKind::Unary {
            op: UnOp::Neg,
            operand,
        } => {
            let (_, n) = integer(operand)?;
            Some((expr.span, n.checked_neg()?))
        }
        _ => None,
    }
}

impl Adapter {
    pub(super) fn implicit(&self, expr: &Expr) -> Option<Diag> {
        let (span, n) = integer(expr)?;
        Some(Diag::new(
            "E0401",
            span,
            "type.numlit.adopt",
            format!(
                "an integer literal cannot adopt the distinct type `{}`; write `{n} as {}` for a value, or match on the `{}` base",
                self.name, self.name, self.base
            ),
        ))
    }

    fn pattern(&self, pattern: &Pattern) -> Option<Diag> {
        match &*pattern.kind {
            PatKind::Literal(expr) => self.implicit(expr),
            PatKind::Range { lo, hi, .. } => self.implicit(lo).or_else(|| self.implicit(hi)),
            PatKind::Or(parts) => parts.iter().find_map(|p| self.pattern(p)),
            PatKind::At { pattern, .. } => self.pattern(pattern),
            _ => None,
        }
    }
}

impl Scope<'_> {
    pub(super) fn adapter_type(&self, ty: &Type) -> Option<Adapter> {
        if let TypeKind::Path { path, .. } = &*ty.kind
            && path.is_single()
            && self.generic_names.contains(&path.segments[0].name)
        {
            return None;
        }
        adapter(self.program, self.module, ty)
    }

    pub(super) fn adapter_of(&self, expr: &Expr) -> Option<Adapter> {
        match &*expr.kind {
            ExprKind::Group(inner) => self.adapter_of(inner),
            ExprKind::Cast { ty, .. } => self.adapter_type(ty),
            ExprKind::Path(_) => self.adapter_type(&self.declared(expr)?),
            _ => None,
        }
    }

    pub(super) fn adapter_check(&self, expr: &Expr) -> Option<Diag> {
        match &*expr.kind {
            ExprKind::Return(Some(value)) => self.adapter_result.as_ref()?.implicit(value),
            ExprKind::Match { scrutinee, arms } => {
                let target = self.adapter_of(scrutinee)?;
                arms.iter().find_map(|arm| target.pattern(&arm.pattern))
            }
            ExprKind::Cast { expr: source, ty } => {
                if let Some((span, n)) = integer(source)
                    && let Some(target) = self.adapter_type(ty)
                    && !target.width.holds(n)
                {
                    return Some(Diag::new(
                        "E0415",
                        span,
                        "type.numlit.adopt",
                        format!(
                            "{n} does not fit `{}`, the base of `{}`",
                            target.base, target.name
                        ),
                    ));
                }
                let source = self.adapter_of(source)?;
                let TypeKind::Path { path, args } = &*ty.kind else {
                    return None;
                };
                let [to] = path.segments.as_slice() else {
                    return None;
                };
                if !args.is_empty() || to.name == source.base || IntTy::named(&to.name).is_none() {
                    return None;
                }
                Some(Diag::new(
                    "E0805",
                    expr.span,
                    "ty.cast.closed-set",
                    format!(
                        "`{}` does not cast directly to `{}`; convert through `{}`",
                        source.name, to.name, source.base
                    ),
                ))
            }
            ExprKind::Call { callee, args } => {
                let ExprKind::Path(path) = &*callee.kind else {
                    return None;
                };
                if self.shadowed(&path.segments.first()?.name) {
                    return None;
                }
                let (home, Def::Fn(decl)) = item(self.program, self.module, path)? else {
                    return None;
                };
                if !decl.generics.is_empty() || decl.params.len() != args.len() {
                    return None;
                }
                decl.params.iter().zip(args).find_map(|(param, arg)| {
                    let ParamKind::Named { ty, .. } = &param.kind else {
                        return None;
                    };
                    adapter(self.program, home, ty)?.implicit(&arg.expr)
                })
            }
            ExprKind::StructLit { path, fields } => {
                let (home, Def::Struct(decl)) = item(self.program, self.module, path)? else {
                    return None;
                };
                if !decl.generics.is_empty() {
                    return None;
                }
                fields.iter().find_map(|init| {
                    let field = decl.fields.iter().find(|f| f.name.name == init.name.name)?;
                    adapter(self.program, home, &field.ty)?.implicit(&init.value)
                })
            }
            _ => None,
        }
    }
}
