use faun_frontend::ast::{BinaryOp, ExprId, ExprKind, Field, Pattern, PatternId, Span};

use super::Finding;
use super::booleans::named_operator;
use crate::Edit;
use crate::facts::{Facts, Level};

/// `{x: 1, y: p.y, z: p.z}` is `{x: 1, *p}`.
pub(super) fn copied_fields(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::Record(fields) = facts.kind(expr) else {
        return None;
    };
    let fields = &facts.tree()[fields];
    let base = fields.iter().find_map(|field| copied(facts, field))?;
    let from = facts.text(base);
    let mut kept: Vec<_> = fields
        .iter()
        .filter(|field| copied(facts, field).is_none_or(|other| facts.text(other) != from))
        .map(|field| field_text(facts, field))
        .collect();
    let count = fields.len() - kept.len();
    if count < 2 || count < kept.len() || !same_type(facts, expr, base) {
        return None;
    }
    let message = format!("these fields are copied from `{from}`");
    if kept.is_empty() {
        return (facts.ty(expr) == facts.ty(base))
            .then(|| facts.replaced(expr, message, from.to_owned(), Level::Postfix));
    }
    let rest = format!("*{from}");
    let help = format!("end with `{rest}`");
    kept.push(rest);
    let text = facts.laid_out(facts.span(expr), "{", &kept, "}");
    Some(Finding {
        help,
        ..facts.replaced(expr, message, text, Level::Postfix)
    })
}

/// The `p` of a field `x: p.x`.
fn copied(facts: &Facts<'_>, field: &Field) -> Option<ExprId> {
    let ExprKind::Member(base, name) = facts.kind(field.value) else {
        return None;
    };
    let [written] = facts.tree()[field.path] else {
        return None;
    };
    (written.text(facts.source) == name.text(facts.source) && is_path(facts, base)).then_some(base)
}

/// A name, or a field of one.
fn is_path(facts: &Facts<'_>, expr: ExprId) -> bool {
    match facts.kind(expr) {
        ExprKind::Name(name) => name.text(facts.source) != ".",
        ExprKind::Member(inner, _) => is_path(facts, inner),
        _ => false,
    }
}

fn field_text(facts: &Facts<'_>, field: &Field) -> String {
    let start = facts.tree()[field.path][0].0;
    start
        .through(facts.span(field.value))
        .text(facts.source)
        .to_owned()
}

/// Whether `record`, or the declared type it is wrapped in, is of `base`'s
/// type. Another type's fields may only look alike.
fn same_type(facts: &Facts<'_>, record: ExprId, base: ExprId) -> bool {
    let Some(ty) = facts.ty(base) else {
        return false;
    };
    let wrapped = facts.parent(record).filter(|&parent| {
        matches!(facts.kind(parent), ExprKind::Call(head, _)
            if matches!(facts.kind(head), ExprKind::Name(name) if name.is_capitalised(facts.source)))
    });
    facts.ty(record) == Some(ty) || wrapped.is_some_and(|parent| facts.ty(parent) == Some(ty))
}

/// `{n: m.n.add(1), *m}` is `{n: .add(1), *m}`, and so is `{n: m.n + 1, *m}`.
pub(super) fn old_value(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let (base, field) = updated_field(facts, expr)?;
    let message = format!("`{field}` is the old value of this field");
    if let ExprKind::Binary {
        op: BinaryOp::Add,
        left,
        right,
    } = facts.kind(expr)
    {
        // A formula reads better with its operators.
        let is_plain = facts.level(right) == Level::Postfix
            && !matches!(facts.kind(right), ExprKind::Paren(_))
            && !facts.reads(right, base.split('.').next()?);
        if facts.text(left) != field || !is_plain || !facts.is_number(facts.ty(expr)?) {
            return None;
        }
        let text = format!(".add({})", facts.text(right));
        return Some(facts.replaced(expr, message, text, Level::Postfix));
    }
    let old = chain_start(facts, expr, &field)?;
    let rest = facts.after(old, expr).text(facts.source);
    let members = rest.trim_start();
    if !members.starts_with('.') || named_operator(facts, expr).is_some() {
        return None;
    }
    let start = facts.span(old).start;
    let end = facts.span(expr).end - u32::try_from(members.len()).ok()?;
    let help = if members.contains('\n') {
        format!("leave out `{field}`")
    } else {
        format!("write `{members}`")
    };
    Some(Finding {
        span: facts.span(old),
        message,
        help,
        fix: Some(vec![Edit {
            span: Span { start, end },
            text: String::new(),
        }]),
    })
}

/// The `m` and the `m.n` of `{n: expr, *m}`.
pub(super) fn updated_field<'a>(facts: &Facts<'a>, expr: ExprId) -> Option<(&'a str, String)> {
    let ExprKind::Update(fields, base) = facts.kind(facts.parent(expr)?) else {
        return None;
    };
    let tree = facts.tree();
    let field = tree[fields].iter().find(|field| field.value == expr)?;
    if field.reads_old || !is_path(facts, base) {
        return None;
    }
    let base = facts.text(base);
    let names = tree[field.path].iter().map(|name| name.text(facts.source));
    let path: Vec<_> = std::iter::once(base).chain(names).collect();
    Some((base, path.join(".")))
}

/// Where the chain of members `expr` reads `start`, which begins it.
fn chain_start(facts: &Facts<'_>, expr: ExprId, start: &str) -> Option<ExprId> {
    let (ExprKind::Member(inner, _)
    | ExprKind::Try(inner)
    | ExprKind::Method {
        receiver: inner, ..
    }) = facts.kind(expr)
    else {
        return None;
    };
    if facts.text(inner) == start {
        Some(inner)
    } else {
        chain_start(facts, inner, start)
    }
}

/// `{x, y: _, z: _}` is `{x, *}` where the type has the fields' names.
pub(super) fn ignored_fields(facts: &Facts<'_>, pattern: PatternId) -> Option<Finding> {
    let tree = facts.tree();
    let Pattern::Record { span, fields, .. } = tree[pattern] else {
        return None;
    };
    let fields = &tree[fields];
    let mut kept: Vec<_> = fields
        .iter()
        .filter(|field| !matches!(tree[field.pattern], Pattern::Wild(_)))
        .map(|field| {
            let end = tree[field.pattern].span();
            field.name.0.through(end).text(facts.source).to_owned()
        })
        .collect();
    let count = fields.len() - kept.len();
    if count < 2 || !facts.is_declared(pattern) {
        return None;
    }
    let text = if kept.is_empty() {
        "_".to_owned()
    } else {
        kept.push("*".to_owned());
        facts.laid_out(span, "{", &kept, "}")
    };
    Some(Finding {
        span,
        message: format!("this pattern ignores {count} fields by name"),
        help: format!("write `{}` for them", if text == "_" { "_" } else { "*" }),
        fix: Some(vec![Edit { span, text }]),
    })
}
