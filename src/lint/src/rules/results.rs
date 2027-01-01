use faun_frontend::ast::{Arm, ExprId, ExprKind, Pattern, PatternId, Span, Statement};
use faun_frontend::check::{Ty, View};

use super::Finding;
use crate::Edit;
use crate::facts::{Facts, Level};

/// `Ok(x?)` where a function returns, in one line or in two, and a match whose
/// arms are their patterns, are the value itself.
pub(super) fn rebuilt_value(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    match facts.kind(expr) {
        ExprKind::Call(head, arguments) => {
            let [argument] = tree[arguments] else {
                return None;
            };
            let ExprKind::Try(value) = facts.kind(argument) else {
                return None;
            };
            (facts.is_name(head, "Ok") && facts.returns(expr) && is_same(facts, expr, value)).then(
                || {
                    let message = "this `Ok` wraps what `?` unwraps".to_owned();
                    facts.replaced(expr, message, facts.text(value).to_owned(), Level::Postfix)
                },
            )
        }
        ExprKind::Match(value, arms) => {
            let rebuilds = tree[arms].iter().all(|arm| is_rebuilt(facts, arm));
            (rebuilds && is_same(facts, expr, value)).then(|| {
                let message = "each arm returns the value it matches".to_owned();
                facts.replaced(
                    expr,
                    message,
                    facts.text(value).to_owned(),
                    facts.level(value),
                )
            })
        }
        ExprKind::Block(lines) => unwrapped(facts, expr, &tree[lines]),
        _ => None,
    }
}

/// `n = read(text)?` and then `Ok(n)` are `read(text)`, as are `check(n)?` and
/// then `Ok({})`.
fn unwrapped(facts: &Facts<'_>, block: ExprId, lines: &[Statement]) -> Option<Finding> {
    let [others @ .., line, Statement::Value(last)] = lines else {
        return None;
    };
    let (start, result) = wrapped_again(facts, *line, *last)?;
    let text = facts.text(result);
    if !facts.returns(block)
        || !is_same(facts, *last, result)
        // Such a line would go on from the one before.
        || text.starts_with(['(', '[', '-', '='])
    {
        return None;
    }
    let message = "this `Ok` wraps what the line before unwraps".to_owned();
    if others.is_empty() && !text.contains('\n') {
        return Some(facts.replaced(block, message, text.to_owned(), Level::Postfix));
    }
    let span = start.through(facts.span(*last));
    Some(Finding {
        span,
        message,
        help: "end with the `Result` itself".to_owned(),
        fix: Some(vec![Edit {
            span,
            text: text.to_owned(),
        }]),
    })
}

/// Where `line` starts, and the `Result` that it unwraps, if `last` is an `Ok` of
/// the same value.
fn wrapped_again(facts: &Facts<'_>, line: Statement, last: ExprId) -> Option<(Span, ExprId)> {
    let tree = facts.tree();
    let ExprKind::Call(head, arguments) = facts.kind(last) else {
        return None;
    };
    let [wrapped] = tree[arguments] else {
        return None;
    };
    let wrapped = facts.text(wrapped);
    let (start, value, is_rebuilt) = match line {
        Statement::Binding { pattern, value } => {
            let span = tree[pattern].span();
            let is_read = span.text(facts.source) == wrapped;
            (span, value, is_read && builds(facts, pattern))
        }
        Statement::Value(value) => (facts.span(value), value, wrapped == "{}"),
        _ => return None,
    };
    match facts.kind(value) {
        ExprKind::Try(result) if is_rebuilt && facts.is_name(head, "Ok") => Some((start, result)),
        _ => None,
    }
}

/// Whether `value` can stand in the place of `expr`, which has its parts. What a
/// function returns may have fewer errors than its type lists.
fn is_same(facts: &Facts<'_>, expr: ExprId, value: ExprId) -> bool {
    let [ty, given] = [expr, value].map(|expr| facts.ty(expr));
    ty == given || (facts.returns(expr) && is_narrower(facts, ty, given) == Some(true))
}

fn is_narrower(facts: &Facts<'_>, ty: Option<Ty>, given: Option<Ty>) -> Option<bool> {
    let ((ok, error), (given_ok, given_error)) = (parts(facts, ty?)?, parts(facts, given?)?);
    let is_row = |ty: Ty| matches!(ty.view(), View::Variants(..));
    Some(ok == given_ok && (error == given_error || (is_row(error) && is_row(given_error))))
}

/// The types in a `Result`, of its value and of its error.
pub(super) fn parts(facts: &Facts<'_>, ty: Ty) -> Option<(Ty, Ty)> {
    match ty.view() {
        View::Named(name, &[ok, error]) if name == facts.checked.context.prelude.result => {
            Some((ok, error))
        }
        _ => None,
    }
}

/// Whether an arm builds what its pattern matches.
fn is_rebuilt(facts: &Facts<'_>, arm: &Arm) -> bool {
    let Some(result) = arm.results.otherwise else {
        return false;
    };
    arm.results.guarded.is_empty()
        && builds(facts, arm.pattern)
        && facts.tree()[arm.pattern].span().text(facts.source) == facts.text(result)
}

fn builds(facts: &Facts<'_>, pattern: PatternId) -> bool {
    let tree = facts.tree();
    match tree[pattern] {
        Pattern::Bind(_) | Pattern::Constructor { .. } | Pattern::Tuple { .. } => {
            let mut all = true;
            tree.for_each_subpattern(pattern, |part| all &= builds(facts, part));
            all
        }
        _ => false,
    }
}

/// An arm that returns the `Error` it matched does what `?` and `map` do.
pub(super) fn passed_error(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let ExprKind::Match(value, arms) = facts.kind(expr) else {
        return None;
    };
    if !Facts::is_named(facts.ty(value)?, facts.checked.context.prelude.result) {
        return None;
    }
    let [first, second] = tree[arms] else {
        return None;
    };
    let (ok, error) = if matches(facts, &first, "Ok") {
        (first, second)
    } else {
        (second, first)
    };
    if !matches(facts, &ok, "Ok")
        || !matches(facts, &error, "Error")
        || !is_rebuilt(facts, &error)
        || is_rebuilt(facts, &ok)
    {
        return None;
    }
    let returned = ok.results.otherwise?;
    let wraps = ok.results.guarded.is_empty()
        && matches!(facts.kind(returned), ExprKind::Call(head, _) if facts.is_name(head, "Ok"));
    // Only a pure function can be passed to `map`.
    let help = if wraps && !facts.has_effect(returned) {
        "call `map`"
    } else if facts.returns(expr) {
        "leave with `?`"
    } else {
        return None;
    };
    Some(Finding {
        span: tree[error.pattern]
            .span()
            .through(facts.span(error.results.otherwise?)),
        message: "this arm returns the error it matches".to_owned(),
        help: help.to_owned(),
        fix: None,
    })
}

fn matches(facts: &Facts<'_>, arm: &Arm, word: &str) -> bool {
    matches!(
        facts.tree()[arm.pattern],
        Pattern::Constructor { name, .. } if name.text(facts.source) == word
    )
}
