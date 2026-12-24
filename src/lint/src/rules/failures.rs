//! Failures that a method of `Result` passes on in fewer words.

use faun_frontend::ast::{ExprId, ExprKind, Pattern, PatternId, Span, Statement};
use faun_frontend::check::{Ty, View};

use super::Finding;
use super::chains::constructor;
use super::library::call;
use crate::Edit;
use crate::facts::{Facts, Level};

/// `xs.get(i) is Ok(x) else return Error(Missing)` is
/// `x = xs.get(i).set_error(Missing)?`.
pub(super) fn replaced_error(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::Is(value, pattern) = facts.kind(expr) else {
        return None;
    };
    let (span, reason) = returned_error(facts, expr)?;
    let ("Ok", held) = constructor(facts, pattern)? else {
        return None;
    };
    // `set_error` evaluates its argument first, and a line that binds takes no
    // pattern that can fail.
    if !facts.is_constant(reason)
        || matches!(facts.tree()[held], Pattern::Wild(_))
        || !always_matches(facts, held)
    {
        return None;
    }
    let held = facts.tree()[held].span().text(facts.source);
    let result = facts.at_least(value, Level::Postfix);
    let (message, text) = if is_only_error(facts, value, facts.text(reason))? {
        (
            "this `else` returns the error it is given",
            format!("{held} = {result}?"),
        )
    } else {
        (
            "this `else` only replaces the error",
            format!("{held} = {result}.set_error({})?", facts.text(reason)),
        )
    };
    Some(Finding {
        span,
        message: message.to_owned(),
        help: format!("write `{text}`"),
        fix: Some(vec![Edit { span, text }]),
    })
}

/// The line `test else return Error(reason)`, and its `reason`.
fn returned_error(facts: &Facts<'_>, test: ExprId) -> Option<(Span, ExprId)> {
    let tree = facts.tree();
    let ExprKind::Block(lines) = facts.kind(facts.parent(test)?) else {
        return None;
    };
    let (span, early_return) = tree[lines].iter().find_map(|line| match *line {
        Statement::Else {
            span,
            condition,
            early_return,
        } if condition == test => Some((span, early_return)),
        _ => None,
    })?;
    let ExprKind::Return(value) = facts.kind(early_return) else {
        return None;
    };
    let ExprKind::Call(head, arguments) = facts.kind(value) else {
        return None;
    };
    let [reason] = tree[arguments] else {
        return None;
    };
    facts.is_name(head, "Error").then_some((span, reason))
}

/// Whether a line can bind `pattern` to any value.
fn always_matches(facts: &Facts<'_>, pattern: PatternId) -> bool {
    let tree = facts.tree();
    match tree[pattern] {
        Pattern::Wild(_) | Pattern::Bind(_) => true,
        Pattern::Tuple { .. } | Pattern::Record { .. } => {
            let mut all = true;
            tree.for_each_subpattern(pattern, |part| all &= always_matches(facts, part));
            all
        }
        _ => false,
    }
}

/// Whether the one error that `result` can have is the tag `reason`, or
/// nothing where `result` is no `Result`.
fn is_only_error(facts: &Facts<'_>, result: ExprId, reason: &str) -> Option<bool> {
    let only = |error: Ty| match error.view() {
        View::Variants([(tag, values)], rest) => {
            let word = facts.checked.context.symbols.spelling(*tag);
            (values.is_empty() && word == reason).then_some(rest)
        }
        _ => None,
    };
    let is_closed = only(error(facts, facts.ty(result)?)?) == Some(None);
    // What a signature returns has room for more only where a caller joins it
    // to more, unless a parameter has the room too.
    let declared = || {
        let called = facts.callee(result)?;
        let mut functions = facts.checked.program.functions.iter();
        let function = functions.find(|function| function.name == called)?;
        let View::Function(parameters, returned) = function.scheme.ty.view() else {
            return None;
        };
        let rest = only(error(facts, returned)?)?;
        Some(rest.is_none_or(|rest| !parameters.iter().any(|&each| has(each, rest))))
    };
    Some(is_closed || declared() == Some(true))
}

/// Whether `part` is in `ty`.
fn has(ty: Ty, part: Ty) -> bool {
    ty == part || ty.parts().into_iter().any(|inner| has(inner, part))
}

/// The error's type in a `Result`.
fn error(facts: &Facts<'_>, ty: Ty) -> Option<Ty> {
    match ty.view() {
        View::Named(name, &[_, error]) if name == facts.checked.context.prelude.result => {
            Some(error)
        }
        _ => None,
    }
}

/// `Ok(Reads(read(xs)?))` is `read(xs).map(Reads)` where a function returns.
pub(super) fn mapped_success(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let ExprKind::Call(head, arguments) = facts.kind(expr) else {
        return None;
    };
    let [changed] = tree[arguments] else {
        return None;
    };
    if !facts.is_name(head, "Ok") || !facts.returns(expr) {
        return None;
    }
    let (result, change) = change(facts, changed)?;
    // `?` can widen the error's type, and `map` keeps it.
    let [before, after] = [result, expr].map(|expr| error(facts, facts.ty(expr)?));
    if before? != after? || change.contains('\n') {
        return None;
    }
    let text = format!("{}.map({change})", facts.at_least(result, Level::Postfix));
    let message = "this `Ok` wraps a change to what `?` unwraps".to_owned();
    Some(facts.replaced(expr, message, text, Level::Postfix))
}

/// The `Result` that `changed` unwraps, and the function that changes its
/// value: a name, or a section.
fn change<'a>(facts: &Facts<'a>, changed: ExprId) -> Option<(ExprId, &'a str)> {
    let tree = facts.tree();
    let unwrapped = |expr| match facts.kind(expr) {
        ExprKind::Try(result) => Some(result),
        _ => None,
    };
    if tree.is_effect_call(changed, facts.source) {
        return None;
    }
    match facts.kind(changed) {
        ExprKind::Call(function, arguments) => {
            let [argument] = tree[arguments] else {
                return None;
            };
            matches!(facts.kind(function), ExprKind::Name(_))
                .then_some((unwrapped(argument)?, facts.text(function)))
        }
        ExprKind::Method {
            receiver,
            name,
            arguments,
        } if facts.is_type(receiver) => {
            let [argument] = tree[arguments] else {
                return None;
            };
            let function = facts.span(receiver).through(name.0);
            Some((unwrapped(argument)?, function.text(facts.source)))
        }
        _ => section(facts, changed),
    }
}

/// The `Result` and the section in `read(xs)?.first().size()`.
fn section<'a>(facts: &Facts<'a>, changed: ExprId) -> Option<(ExprId, &'a str)> {
    let mut root = changed;
    let result = loop {
        root = match facts.kind(root) {
            ExprKind::Member(inner, _) => inner,
            ExprKind::Method { arguments, .. } => {
                let is_plain = facts.tree()[arguments].iter().all(|&argument| {
                    let found = facts.find(argument, &|inner| is_more(facts, inner));
                    found.is_none()
                });
                call(facts, root).filter(|_| is_plain)?.receiver
            }
            ExprKind::Try(result) => break result,
            _ => return None,
        };
    };
    let section = facts.after(root, changed).text(facts.source);
    section.starts_with('.').then_some((result, section))
}

/// Whether `expr` cannot be in a section, or reads worse there.
fn is_more(facts: &Facts<'_>, expr: ExprId) -> bool {
    matches!(
        facts.kind(expr),
        ExprKind::Lambda(..) | ExprKind::Section(_) | ExprKind::Try(_)
    ) || facts.tree().is_effect_call(expr, facts.source)
}
