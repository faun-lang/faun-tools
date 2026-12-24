use faun_frontend::ast::{ExprId, ExprKind, Name, Pattern, PatternId, StringPart};
use faun_frontend::check::{Ty, View};
use faun_frontend::typed::{Expr, ExprKind as TypedKind};

use super::Finding;
use crate::Edit;
use crate::facts::{Facts, Level};

/// `{x: x}` is `{x}`.
pub(super) fn repeated_field(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let (ExprKind::Record(fields) | ExprKind::Update(fields, _)) = facts.kind(expr) else {
        return None;
    };
    let fields = tree[fields].iter().filter_map(|field| {
        let ([name], ExprKind::Name(value)) = (&tree[field.path], facts.kind(field.value)) else {
            return None;
        };
        Some((*name, value))
    });
    named_twice(facts, fields)
}

/// Fixes all of a record's fields at once.
pub(super) fn named_twice(
    facts: &Facts<'_>,
    fields: impl Iterator<Item = (Name, Name)>,
) -> Option<Finding> {
    let edits: Vec<Edit> = fields
        .filter(|(field, value)| {
            field != value && field.text(facts.source) == value.text(facts.source)
        })
        .map(|(field, value)| Edit {
            span: field.0.through(value.0),
            text: field.text(facts.source).to_owned(),
        })
        .collect();
    let first = edits.first()?;
    Some(Finding {
        span: first.span,
        message: format!("this field names `{}` twice", first.text),
        help: format!("write `{}`", first.text),
        fix: Some(edits),
    })
}

/// `"${text}"` is `text`, and a splice calls `inspect` itself.
pub(super) fn needless_splice(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let ExprKind::String(parts) = facts.kind(expr) else {
        return None;
    };
    if let [StringPart::Splice(only)] = tree[parts]
        && is_text(facts, spliced(facts, only)?.ty)
    {
        let message = "this string only splices a `Str`".to_owned();
        let text = facts.text(only).to_owned();
        return Some(facts.replaced(expr, message, text, facts.level(only)));
    }
    tree[parts].iter().find_map(|part| match *part {
        StringPart::Splice(value) => needless_inspect(facts, value),
        StringPart::Text(_) => None,
    })
}

fn spliced<'a>(facts: &Facts<'a>, value: ExprId) -> Option<&'a Expr> {
    match &facts.typed(value)?.kind {
        TypedKind::Spliced { value, .. } => Some(value),
        _ => None,
    }
}

fn is_text(facts: &Facts<'_>, ty: Ty) -> bool {
    Facts::is_named(ty, facts.checked.context.prelude.str_)
}

/// A splice shows a `Str` as it is, and a type not known here may be one.
pub(super) fn may_be_text(facts: &Facts<'_>, ty: Ty) -> bool {
    is_text(facts, ty) || matches!(ty.view(), View::Var(_) | View::Rigid(_))
}

fn needless_inspect(facts: &Facts<'_>, value: ExprId) -> Option<Finding> {
    let ExprKind::Method { receiver, name, .. } = facts.kind(value) else {
        return None;
    };
    let TypedKind::Method(_, parts) = &spliced(facts, value)?.kind else {
        return None;
    };
    let [inspected] = &parts[..] else {
        return None;
    };
    (name.text(facts.source) == "inspect" && !may_be_text(facts, inspected.ty)).then(|| Finding {
        span: name.0,
        message: "this splice calls `inspect` itself".to_owned(),
        help: "remove the call".to_owned(),
        fix: Some(vec![Edit {
            span: facts.after(receiver, value),
            text: String::new(),
        }]),
    })
}

/// Parentheses around what is already one operand, or around the whole of an
/// argument or a value.
pub(super) fn needless_parentheses(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    if !matches!(facts.kind(expr), ExprKind::Paren(_)) {
        return None;
    }
    let inner = tree.bare(expr);
    let level = facts.level(inner);
    // How a value is broken over lines is its layout. An `if` or a lambda ends
    // where its parentheses do.
    if facts.text(expr).contains('\n') || level == Level::Whole {
        return None;
    }
    if let Some(parent) = facts.parent(expr) {
        match facts.kind(parent) {
            // `(r.f)(x)` calls a field, and `r.f(x)` a method.
            ExprKind::Call(head, _) if head == expr => return None,
            // `-(-r).floor()` hides which `-` comes first.
            ExprKind::Unary(..) | ExprKind::Paren(_) => return None,
            _ => {}
        }
    }
    let text = facts.text(inner);
    if text.starts_with(['-', '='])
        || (level != Level::Postfix && facts.needed(expr) != Level::Whole)
    {
        return None;
    }
    let message = "these parentheses group nothing".to_owned();
    Some(facts.replaced(expr, message, text.to_owned(), Level::Postfix))
}

/// `[x, *_]` is `[x, *]`.
pub(super) fn needless_rest(facts: &Facts<'_>, pattern: PatternId) -> Option<Finding> {
    let tree = facts.tree();
    let (Pattern::List {
        rest: Some(rest), ..
    }
    | Pattern::Ending { front: rest, .. }) = tree[pattern]
    else {
        return None;
    };
    let span = tree[rest].span();
    (matches!(tree[rest], Pattern::Wild(_)) && span.text(facts.source) == "_").then(|| Finding {
        span,
        message: "this `_` names nothing".to_owned(),
        help: "write `*` alone".to_owned(),
        fix: Some(vec![Edit {
            span,
            text: String::new(),
        }]),
    })
}
