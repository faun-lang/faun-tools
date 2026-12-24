use faun_frontend::ast::{BinaryOp, ExprId, ExprKind, Name, NumeralKind, Pattern, Run, Span};
use faun_frontend::check::View;

use super::Finding;
use super::callbacks::passable;
use super::chains::{chain, folded, tested};
use crate::Edit;
use crate::facts::{Facts, Level};

/// A combination of calls that one method of the standard library replaces.
pub(super) fn library_method(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    chain(facts, expr)
        .or_else(|| single(facts, expr))
        .or_else(|| mapped_sum(facts, expr))
        .or_else(|| edited(facts, expr))
        .or_else(|| emptiness(facts, expr))
        .or_else(|| prefix(facts, expr))
        .or_else(|| repeated(facts, expr))
}

pub(super) struct Call {
    pub(super) receiver: ExprId,
    pub(super) name: Name,
    pub(super) arguments: Run<ExprId>,
}

pub(super) fn call(facts: &Facts<'_>, expr: ExprId) -> Option<Call> {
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
fn built_in(
    facts: &Facts<'_>,
    called: &str,
    arguments: &[ExprId],
) -> Option<(&'static str, String)> {
    let tree = facts.tree();
    match (called, arguments) {
        ("List.any", &[test]) => Some((
            "contains",
            facts
                .text(compared(facts, test, BinaryOp::Equal)?)
                .to_owned(),
        )),
        ("List.fold", &[start, add]) if is_sum(facts, start, add) => Some(("sum", String::new())),
        ("List.fold", &[start, step]) => folded(facts, start, step),
        ("List.flat_map", &[change]) => {
            is_itself(facts, change).then(|| ("flatten", String::new()))
        }
        ("List.concat", &[list]) => {
            let ExprKind::List(elements, None) = facts.kind(list) else {
                return None;
            };
            let [element] = tree[elements] else {
                return None;
            };
            Some(("append", facts.text(element).to_owned()))
        }
        ("Result.map_error", &[change]) => {
            let ExprKind::Lambda(parameters, reason) = facts.kind(change) else {
                return None;
            };
            let ignores = tree[parameters]
                .iter()
                .all(|&parameter| matches!(tree[parameter], Pattern::Wild(_)));
            (ignores && facts.is_constant(reason))
                .then(|| ("set_error", facts.text(reason).to_owned()))
        }
        _ => None,
    }
}

/// Whether `change` is `|x| x`.
fn is_itself(facts: &Facts<'_>, change: ExprId) -> bool {
    let ExprKind::Lambda(parameters, body) = facts.kind(change) else {
        return false;
    };
    matches!(facts.tree()[parameters], [only]
        if matches!(facts.tree()[only], Pattern::Bind(name) if facts.is_name(body, name.text(facts.source))))
}

/// `xs.fold(0, |all, x| all + x.size())` is `xs.map(.size()).sum()`.
fn mapped_sum(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let Call {
        name, arguments, ..
    } = call(facts, expr)?;
    let [start, add] = tree[arguments] else {
        return None;
    };
    let ExprKind::Lambda(parameters, body) = facts.kind(add) else {
        return None;
    };
    let (
        [total, value],
        ExprKind::Binary {
            op: BinaryOp::Add,
            left,
            right,
        },
    ) = (&tree[parameters], facts.kind(body))
    else {
        return None;
    };
    let (Pattern::Bind(total), Pattern::Bind(value)) = (tree[*total], tree[*value]) else {
        return None;
    };
    let total = total.text(facts.source);
    let adds = facts.is_name(left, total) && !facts.reads(right, total);
    if facts.called(expr)? != "List.fold" || !is_zero(facts, start) || !adds {
        return None;
    }
    let text = format!(
        "map({}).sum()",
        passable(facts, right, value.text(facts.source))?
    );
    let span = name.0.through(facts.span(expr));
    Some(Finding {
        span,
        message: "this `fold` adds up what a `map` gives".to_owned(),
        help: format!("write `{text}`"),
        fix: Some(vec![Edit { span, text }]),
    })
}

/// `xs.set(i, xs.get(i).ok_or(0) + 1)` is `xs.update(i, |n| n + 1)`: neither
/// changes a list that ends before the index.
fn edited(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let Call {
        receiver,
        name,
        arguments,
    } = call(facts, expr)?;
    let [index, value] = tree[arguments] else {
        return None;
    };
    if facts.called(expr)? != "List.set" || facts.has_effect(index) {
        return None;
    }
    let read = facts.find(value, &|inner| is_read(facts, inner, receiver, index))?;
    let list = facts.text(receiver);
    let (before, after) = facts.around(read, value);
    let is_read_again = [before, after].iter().any(|part| part.contains(list));
    if is_read_again || facts.text(value).contains('\n') {
        return None;
    }
    let argument =
        if before.is_empty() && after.starts_with('.') && facts.level(value) == Level::Postfix {
            after.to_owned()
        } else {
            let is_number = facts.ty(read).is_some_and(|ty| facts.is_integer(ty));
            let word = if is_number { "n" } else { "value" };
            if facts.reads(value, word) {
                return None;
            }
            format!("|{word}| {before}{word}{after}")
        };
    let span = name.0.through(facts.span(expr));
    let text = format!("update({}, {argument})", facts.text(index));
    Some(Finding {
        span,
        message: "this `set` changes what a `get` reads".to_owned(),
        help: format!("write `{text}`"),
        fix: Some(vec![Edit { span, text }]),
    })
}

/// Whether `expr` is `list.get(index).ok_or(…)`.
fn is_read(facts: &Facts<'_>, expr: ExprId, list: ExprId, index: ExprId) -> bool {
    let read = || {
        let or = call(facts, expr)?;
        let get = call(facts, or.receiver)?;
        let ([default], [at]) = (&facts.tree()[or.arguments], &facts.tree()[get.arguments]) else {
            return None;
        };
        let same =
            facts.text(get.receiver) == facts.text(list) && facts.text(*at) == facts.text(index);
        let calls =
            facts.called(expr)? == "Result.ok_or" && facts.called(or.receiver)? == "List.get";
        let is_empty =
            matches!(facts.kind(*default), ExprKind::List(elements, None) if elements.is_empty());
        Some(same && calls && (is_empty || facts.is_constant(*default)))
    };
    read().unwrap_or(false)
}

/// `xs.keep(2) == [1, 2]` is `xs is [1, 2, *]`.
fn prefix(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let ExprKind::Binary { op, left, right } = facts.kind(expr) else {
        return None;
    };
    let (BinaryOp::Equal, ExprKind::List(elements, None)) = (op, facts.kind(right)) else {
        return None;
    };
    let Call {
        receiver,
        arguments,
        ..
    } = call(facts, left)?;
    let [count] = tree[arguments] else {
        return None;
    };
    let is_literal = |&element: &ExprId| matches!(facts.kind(element), ExprKind::Number(_));
    let same = facts.text(count) == elements.len().to_string();
    if elements.is_empty()
        || !same
        || facts.called(left)? != "List.keep"
        || !tree[elements].iter().all(is_literal)
    {
        return None;
    }
    let elements = facts.text(right).strip_suffix(']')?;
    let test = format!("{} is {elements}, *]", facts.text(receiver));
    let message = "this comparison tests how a list begins".to_owned();
    Some(facts.replaced(expr, message, test, Level::Test))
}

/// `List.range(n).fold(start, |state, _| step(state))` is
/// `n.times(start, |state| step(state))`.
fn repeated(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let fold = call(facts, expr)?;
    if facts.called(expr)? != "List.fold"
        || facts.called(fold.receiver)? != "List.range"
        || facts.defines(expr, "Nat.times", "times")
    {
        return None;
    }
    let range = call(facts, fold.receiver)?;
    let ([count], [_, step]) = (&tree[range.arguments], &tree[fold.arguments]) else {
        return None;
    };
    let ExprKind::Lambda(parameters, _) = facts.kind(*step) else {
        return None;
    };
    let [state, index] = tree[parameters] else {
        return None;
    };
    if !matches!(tree[index], Pattern::Wild(_)) {
        return None;
    }
    let text = format!("{}.times", facts.at_least(*count, Level::Postfix));
    Some(Finding {
        span: facts.span(fold.receiver).through(fold.name.0),
        message: "this range only counts how often to repeat".to_owned(),
        help: format!("write `{text}`, without the `_`"),
        fix: Some(vec![
            Edit {
                span: facts.span(fold.receiver).through(fold.name.0),
                text,
            },
            Edit {
                span: Span {
                    start: tree[state].span().end,
                    end: tree[index].span().end,
                },
                text: String::new(),
            },
        ]),
    })
}

/// The `y` of `|x| x == y`, or of another operator.
pub(super) fn compared(facts: &Facts<'_>, test: ExprId, by: BinaryOp) -> Option<ExprId> {
    let tree = facts.tree();
    let ExprKind::Lambda(parameters, body) = facts.kind(test) else {
        return None;
    };
    let ExprKind::Binary { op, left, right } = facts.kind(body) else {
        return None;
    };
    let [parameter] = tree[parameters] else {
        return None;
    };
    let Pattern::Bind(name) = tree[parameter] else {
        return None;
    };
    let name = name.text(facts.source);
    (op == by && facts.is_name(left, name) && !facts.reads(right, name)).then_some(right)
}

/// Whether `xs.fold(start, add)` is `xs.sum()`.
fn is_sum(facts: &Facts<'_>, start: ExprId, add: ExprId) -> bool {
    let tree = facts.tree();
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
    is_zero(facts, start) && adds && same
}

pub(super) fn is_zero(facts: &Facts<'_>, expr: ExprId) -> bool {
    matches!(facts.kind(expr), ExprKind::Number(numeral)
        if numeral.kind != NumeralKind::Character
            && numeral.text(facts.source).bytes().all(|byte| matches!(byte, b'0' | b'.')))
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
    Some(tested(facts, expr, message, test, is_empty))
}
