use faun_frontend::ast::{BinaryOp, ExprId, ExprKind, Name, NumeralKind, Pattern, Run};
use faun_frontend::check::View;

use super::Finding;
use crate::Edit;
use crate::facts::{Facts, Level};

/// Two calls in a row, and the one method that does the work of both.
const PAIRS: &[[&str; 3]] = &[
    ["List.map", "List.flatten", "flat_map"],
    ["List.keep_if", "List.size", "count"],
    ["List.find", "Result.is_ok", "any"],
    ["List.find_index", "Result.is_ok", "any"],
    ["List.sort", "List.first", "min"],
    ["List.reverse", "List.first", "last"],
];

/// A combination of calls that one method of the standard library replaces.
pub(super) fn library_method(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    pair(facts, expr)
        .or_else(|| single(facts, expr))
        .or_else(|| emptiness(facts, expr))
}

struct Call {
    receiver: ExprId,
    name: Name,
    arguments: Run<ExprId>,
}

fn call(facts: &Facts<'_>, expr: ExprId) -> Option<Call> {
    match facts.kind(expr) {
        ExprKind::Method {
            receiver,
            name,
            arguments,
        } => Some(Call {
            receiver,
            name,
            arguments,
        }),
        _ => None,
    }
}

fn pair(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let outer = call(facts, expr)?;
    let inner = call(facts, outer.receiver)?;
    let (first, second) = (facts.called(outer.receiver)?, facts.called(expr)?);
    let &[_, _, combined] = PAIRS
        .iter()
        .find(|[before, after, _]| *before == first && *after == second)?;
    if facts.defines(expr, second, combined) {
        return None;
    }
    let written = [inner.name, outer.name].map(|name| name.text(facts.source));
    Some(Finding {
        span: inner.name.0.through(facts.span(expr)),
        message: format!("this `{}` then `{}` is one method", written[0], written[1]),
        help: format!("call `{combined}`"),
        fix: Some(vec![
            Edit {
                span: inner.name.0,
                text: combined.to_owned(),
            },
            Edit {
                span: facts.after(outer.receiver, expr),
                text: String::new(),
            },
        ]),
    })
}

/// A method with an argument that another method builds in.
fn single(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let Call {
        name, arguments, ..
    } = call(facts, expr)?;
    let called = facts.called(expr)?;
    let (method, argument) = built_in(facts, called, &facts.tree()[arguments])?;
    if facts.defines(expr, called, method) {
        return None;
    }
    let span = name.0.through(facts.span(expr));
    let text = format!("{method}({argument})");
    Some(Finding {
        span,
        message: format!("this `{}` has a method of its own", name.text(facts.source)),
        help: format!("write `{text}`"),
        fix: Some(vec![Edit { span, text }]),
    })
}

/// The method that has the work of `called`'s arguments built in, and the
/// argument left to pass.
fn built_in<'a>(
    facts: &Facts<'a>,
    called: &str,
    arguments: &[ExprId],
) -> Option<(&'static str, &'a str)> {
    let tree = facts.tree();
    match (called, arguments) {
        ("List.any", &[test]) => Some(("contains", facts.text(compared(facts, test)?))),
        ("List.fold", &[start, add]) => is_sum(facts, start, add).then_some(("sum", "")),
        ("List.concat", &[list]) => {
            let ExprKind::List(elements, None) = facts.kind(list) else {
                return None;
            };
            let [element] = tree[elements] else {
                return None;
            };
            Some(("append", facts.text(element)))
        }
        ("Result.map_error", &[change]) => {
            let ExprKind::Lambda(parameters, reason) = facts.kind(change) else {
                return None;
            };
            let ignores = tree[parameters]
                .iter()
                .all(|&parameter| matches!(tree[parameter], Pattern::Wild(_)));
            (ignores && is_constant(facts, reason)).then(|| ("set_error", facts.text(reason)))
        }
        _ => None,
    }
}

/// The `y` of `|x| x == y`.
fn compared(facts: &Facts<'_>, test: ExprId) -> Option<ExprId> {
    let tree = facts.tree();
    let ExprKind::Lambda(parameters, body) = facts.kind(test) else {
        return None;
    };
    let ExprKind::Binary {
        op: BinaryOp::Equal,
        left,
        right,
    } = facts.kind(body)
    else {
        return None;
    };
    let [parameter] = tree[parameters] else {
        return None;
    };
    let Pattern::Bind(name) = tree[parameter] else {
        return None;
    };
    let name = name.text(facts.source);
    (facts.is_name(left, name) && !facts.reads(right, name)).then_some(right)
}

/// Whether `xs.fold(start, add)` is `xs.sum()`.
fn is_sum(facts: &Facts<'_>, start: ExprId, add: ExprId) -> bool {
    let tree = facts.tree();
    let is_zero = matches!(facts.kind(start), ExprKind::Number(numeral)
        if numeral.kind != NumeralKind::Character
            && numeral.text(facts.source).bytes().all(|byte| matches!(byte, b'0' | b'.')));
    let adds = match facts.kind(add) {
        ExprKind::Member(_, name) => name.text(facts.source) == "add",
        ExprKind::Lambda(parameters, body) => match (&tree[parameters], facts.kind(body)) {
            (
                &[total, value],
                ExprKind::Binary {
                    op: BinaryOp::Add,
                    left,
                    right,
                },
            ) => [(total, left), (value, right)]
                .into_iter()
                .all(|(pattern, read)| match tree[pattern] {
                    Pattern::Bind(name) => facts.is_name(read, name.text(facts.source)),
                    _ => false,
                }),
            _ => false,
        },
        _ => false,
    };
    // Both parameters of the addition have the type of the sum.
    let same = facts.ty(add).is_some_and(|ty| match ty.view() {
        View::Function(&[total, value], _) => total == value,
        _ => false,
    });
    is_zero && adds && same
}

fn is_constant(facts: &Facts<'_>, expr: ExprId) -> bool {
    match facts.kind(expr) {
        ExprKind::Name(_) | ExprKind::Number(_) => true,
        ExprKind::Paren(inner) => is_constant(facts, inner),
        ExprKind::Call(head, arguments) => {
            matches!(facts.kind(head), ExprKind::Name(name) if name.is_capitalised(facts.source))
                && facts.tree()[arguments]
                    .iter()
                    .all(|&argument| is_constant(facts, argument))
        }
        ExprKind::Record(fields) => facts.tree()[fields]
            .iter()
            .all(|field| is_constant(facts, field.value)),
        ExprKind::String(_) => {
            let mut constant = true;
            facts.tree().for_each_child(expr, |_| constant = false);
            constant
        }
        _ => false,
    }
}

/// `xs.size() == 0` is `xs.is_empty()`.
fn emptiness(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::Binary { op, left, right } = facts.kind(expr) else {
        return None;
    };
    let is_zero = |side| matches!(facts.kind(side), ExprKind::Number(numeral) if numeral.text(facts.source) == "0");
    let (size, is_empty) = match op {
        BinaryOp::Equal if is_zero(right) => (left, true),
        BinaryOp::NotEqual | BinaryOp::Greater if is_zero(right) => (left, false),
        BinaryOp::Equal if is_zero(left) => (right, true),
        BinaryOp::NotEqual | BinaryOp::Less if is_zero(left) => (right, false),
        _ => return None,
    };
    let Call { receiver, .. } = call(facts, size)?;
    let called = facts.called(size)?;
    if called
        .split_once('.')
        .is_none_or(|(_, method)| method != "size")
        || facts.defines(expr, called, "is_empty")
    {
        return None;
    }
    let test = format!("{}.is_empty()", facts.text(receiver));
    let message = "this size is compared with 0".to_owned();
    Some(if is_empty {
        facts.replaced(expr, message, test, Level::Postfix)
    } else {
        facts.replaced(expr, message, format!("!{test}"), Level::Prefix)
    })
}
