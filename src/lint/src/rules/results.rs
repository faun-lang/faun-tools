use faun_frontend::ast::{Arm, ExprId, ExprKind, Pattern, PatternId};

use super::Finding;
use crate::facts::{Facts, Level};

/// `Ok(x?)` where a function returns, and a match whose arms are their
/// patterns, are the value itself.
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
            let same_type = facts.ty(expr) == facts.ty(value);
            (facts.is_name(head, "Ok") && facts.returns(expr) && same_type).then(|| {
                let message = "this `Ok` wraps what `?` unwraps".to_owned();
                facts.replaced(expr, message, facts.text(value).to_owned(), Level::Postfix)
            })
        }
        ExprKind::Match(value, arms) => {
            let rebuilds = tree[arms].iter().all(|arm| is_rebuilt(facts, arm));
            (rebuilds && facts.ty(expr) == facts.ty(value)).then(|| {
                let message = "each arm returns the value it matches".to_owned();
                facts.replaced(
                    expr,
                    message,
                    facts.text(value).to_owned(),
                    facts.level(value),
                )
            })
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
