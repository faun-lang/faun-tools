use faun_frontend::ast::{BinaryOp, ExprId, ExprKind, Name, NumeralKind, Pattern, Run, Span};
use faun_frontend::check::View;

use super::Finding;
use super::callbacks::passable;
use super::chains::{chain, folded, tested};
use super::collections::{collection, is_value, negated};
use super::lists::written_out;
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
        .or_else(|| collection(facts, expr))
        .or_else(|| written_out(facts, expr))
        .or_else(|| slice(facts, expr))
        .or_else(|| distance(facts, expr))
}

/// `xs.drop(at).keep(n)` is `xs.slice(at, n)`.
fn slice(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let kept = call(facts, expr)?;
    let dropped = call(facts, kept.receiver)?;
    let is_cut =
        facts.called(expr) == Some("List.keep") && facts.called(kept.receiver) == Some("List.drop");
    if !is_cut || facts.defines(expr, "List.keep", "slice") {
        return None;
    }
    let argument = |call: &Call| match facts.tree()[call.arguments] {
        [only] => Some(facts.text(only)),
        _ => None,
    };
    let text = format!("slice({}, {})", argument(&dropped)?, argument(&kept)?);
    let span = dropped.name.0.through(facts.span(expr));
    Some(Finding {
        span,
        message: "this `drop` then `keep` is one method".to_owned(),
        help: format!("write `{text}`"),
        fix: Some(vec![Edit { span, text }]),
    })
}

/// `if a > b then a - b else b - a` is `a.distance(b)`, as is
/// `(a - b) + (b - a)` on a `Nat`, whose difference stops at zero.
fn distance(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let (a, b) = apart(facts, expr)?;
    // The distance of two `Int`s is a `Nat`.
    let ty = facts.ty(expr)?;
    let View::Named(name, _) = ty.view() else {
        return None;
    };
    let name = facts.standard(name)?;
    if !facts.is_integer(ty)
        || name == "Int"
        || facts.has_effect(expr)
        || facts.defines(expr, &format!("{name}.distance"), "distance")
        || matches!(facts.bare(a), ExprKind::Number(_))
    {
        return None;
    }
    let receiver = facts.at_least(a, Level::Postfix);
    let text = format!("{receiver}.distance({})", facts.text(b));
    let message = "this is how far apart two numbers are".to_owned();
    Some(facts.replaced(expr, message, text, Level::Postfix))
}

/// The two numbers whose difference `expr` takes in either order.
fn apart(facts: &Facts<'_>, expr: ExprId) -> Option<(ExprId, ExprId)> {
    let difference = |expr| match facts.bare(expr) {
        ExprKind::Binary {
            op: BinaryOp::Subtract,
            left,
            right,
        } => Some((left, right)),
        _ => None,
    };
    let is_swapped = |(a, b), (c, d)| {
        let same = |a, b| facts.text(a) == facts.text(b);
        same(a, d) && same(b, c)
    };
    match facts.kind(expr) {
        ExprKind::If { condition, yes, no } => {
            let ExprKind::Binary { op, left, right } = facts.bare(condition) else {
                return None;
            };
            let (yes, no) = (difference(yes)?, difference(no)?);
            let less = match op {
                BinaryOp::Greater | BinaryOp::GreaterEqual => no,
                BinaryOp::Less | BinaryOp::LessEqual => yes,
                _ => return None,
            };
            (is_swapped(yes, no) && is_swapped(less, (left, right))).then_some((left, right))
        }
        ExprKind::Binary {
            op: BinaryOp::Add,
            left,
            right,
        } if facts.is_natural(expr) => {
            let (one, other) = (difference(left)?, difference(right)?);
            is_swapped(one, other).then_some(one)
        }
        _ => None,
    }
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
        ("List.keep_if", &[test]) => Some(("drop_if", negated(facts, test)?)),
        ("List.drop_if", &[test]) => Some(("keep_if", negated(facts, test)?)),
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
/// changes a list that ends before the index. For a map,
/// `m.insert(k, m.get(k).ok_or(0) + 1)` is `m.update_or(k, 0, |n| n + 1)`.
fn edited(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let Call {
        receiver,
        name,
        arguments,
    } = call(facts, expr)?;
    let [index, value] = facts.tree()[arguments] else {
        return None;
    };
    let get = match facts.called(expr)? {
        "List.set" => "List.get",
        "Map.insert" => "Map.get",
        "SortedMap.insert" => "SortedMap.get",
        _ => return None,
    };
    // A lambda cannot leave the function, or perform its effects.
    let leaves = |inner| matches!(facts.kind(inner), ExprKind::Try(_));
    if [index, value].iter().any(|&part| facts.has_effect(part))
        || facts.find(value, &leaves).is_some()
    {
        return None;
    }
    let missing = |inner| read(facts, inner, get, receiver, index);
    let read = facts.find(value, &|inner| missing(inner).is_some())?;
    let argument = change(facts, receiver, read, value)?;
    let span = name.0.through(facts.span(expr));
    let index = facts.text(index);
    let text = if get == "List.get" {
        format!("update({index}, {argument})")
    } else {
        let missing = facts.text(missing(read)?);
        format!("update_or({index}, {missing}, {argument})")
    };
    let name = name.text(facts.source);
    Some(Finding {
        span,
        message: format!("this `{name}` changes what a `get` reads"),
        help: format!("write `{text}`"),
        fix: Some(vec![Edit { span, text }]),
    })
}

/// The function that gives `value`, given what `read` reads of `list`, if that
/// is all that it reads of it, and it changes anything.
fn change(facts: &Facts<'_>, list: ExprId, read: ExprId, value: ExprId) -> Option<String> {
    let (before, after) = facts.around(read, value);
    let is_read_again = if let ExprKind::Name(list) = facts.kind(list) {
        let list = list.text(facts.source);
        reads(facts, value, list) > reads(facts, read, list)
    } else {
        let list = facts.text(list);
        before.contains(list) || after.contains(list)
    };
    let is_unchanged = before.is_empty() && after.is_empty();
    if is_read_again || is_unchanged || facts.text(value).contains('\n') {
        return None;
    }
    if before.is_empty() && after.starts_with('.') && facts.level(value) == Level::Postfix {
        return Some(after.to_owned());
    }
    let is_number = facts.ty(read).is_some_and(|ty| facts.is_integer(ty));
    let word = if is_number { "n" } else { "value" };
    (!facts.reads(value, word)).then(|| format!("|{word}| {before}{word}{after}"))
}

/// How many times `expr` reads `word`.
fn reads(facts: &Facts<'_>, expr: ExprId, word: &str) -> usize {
    let mut count = usize::from(facts.is_name(expr, word));
    facts
        .tree()
        .for_each_child(expr, |child| count += reads(facts, child, word));
    count
}

/// The `0` of `list.get(index).ok_or(0)`.
fn read(
    facts: &Facts<'_>,
    expr: ExprId,
    method: &str,
    list: ExprId,
    index: ExprId,
) -> Option<ExprId> {
    let or = call(facts, expr)?;
    let get = call(facts, or.receiver)?;
    let ([default], [at]) = (&facts.tree()[or.arguments], &facts.tree()[get.arguments]) else {
        return None;
    };
    let same = facts.text(get.receiver) == facts.text(list) && facts.text(*at) == facts.text(index);
    let calls = facts.called(expr)? == "Result.ok_or" && facts.called(or.receiver)? == method;
    (same && calls && is_value(facts, *default)).then_some(*default)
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
    tested(facts, expr, message, test, is_empty)
}
