//! Calls in a row, and tests of what they return, that one method replaces.

use faun_frontend::ast::{
    BinaryOp, ExprId, ExprKind, Pattern, PatternId, Span, Statement, UnaryOp,
};
use faun_frontend::check::{Ty, View};

use super::Finding;
use super::callbacks::lambda;
use super::effects::bound;
use super::library::{Call, call, compared, is_zero};
use crate::Edit;
use crate::facts::{Facts, Level};

/// When a pair of calls is the same as one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum When {
    Always,
    /// The one method returns the opposite.
    Negated,
    /// The two fail with different errors.
    ErrorIsDropped,
    /// The two return different ones of equal elements.
    EqualsAreAlike,
}

/// Two calls in a row, and the one method that does the work of both.
const PAIRS: &[(&str, &str, &str, When)] = &[
    ("List.map", "List.flatten", "flat_map", When::Always),
    ("List.keep_if", "List.size", "count", When::Always),
    ("List.keep_if", "List.is_empty", "any", When::Negated),
    ("List.drop_if", "List.is_empty", "all", When::Always),
    ("List.keep_if", "List.first", "find", When::ErrorIsDropped),
    ("List.find", "Result.is_ok", "any", When::Always),
    ("List.find", "Result.is_error", "any", When::Negated),
    ("List.find_index", "Result.is_ok", "any", When::Always),
    ("List.find_index", "Result.is_error", "any", When::Negated),
    ("List.sort", "List.first", "min", When::Always),
    ("List.sort", "List.last", "max", When::EqualsAreAlike),
    ("List.sort_on", "List.first", "min_on", When::Always),
    ("List.reverse", "List.first", "last", When::Always),
    ("List.reverse", "List.last", "first", When::Always),
    ("List.drop", "List.first", "get", When::ErrorIsDropped),
    ("Map.get", "Result.is_ok", "contains", When::Always),
    ("Map.get", "Result.is_error", "contains", When::Negated),
    ("SortedMap.get", "Result.is_ok", "contains", When::Always),
    (
        "SortedMap.get",
        "Result.is_error",
        "contains",
        When::Negated,
    ),
    ("Str.from_utf8", "Result.is_ok", "is_utf8", When::Always),
];

/// Calls that one method of the standard library replaces.
pub(super) fn chain(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    pair(facts, expr)
        .or_else(|| mapped(facts, expr))
        .or_else(|| zipped(facts, expr))
        .or_else(|| found(facts, expr))
        .or_else(|| counted(facts, expr))
        .or_else(|| absent(facts, expr))
        .or_else(|| twice_negated(facts, expr))
        .or_else(|| end(facts, expr))
        .or_else(|| copied(facts, expr))
        .or_else(|| collected(facts, expr))
        .or_else(|| two_parts(facts, expr))
}

fn pair(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let outer = call(facts, expr)?;
    let inner = call(facts, outer.receiver)?;
    let (first, second) = (facts.called(outer.receiver)?, facts.called(expr)?);
    let &(_, _, combined, when) = PAIRS
        .iter()
        .find(|(before, after, ..)| *before == first && *after == second)?;
    let holds = match when {
        When::Always | When::Negated => true,
        When::ErrorIsDropped => drops_error(facts, expr),
        When::EqualsAreAlike => facts.ty(expr).is_some_and(
            |ty| matches!(ty.view(), View::Named(_, &[value, _]) if facts.is_integer(value)),
        ),
    };
    if !holds || facts.defines(expr, second, combined) {
        return None;
    }
    let message = one_method(facts, &inner, &outer);
    if when == When::Negated {
        return asked(facts, expr, message, (outer.receiver, combined), false);
    }
    Some(Finding {
        span: inner.name.0.through(facts.span(expr)),
        message,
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

fn one_method(facts: &Facts<'_>, first: &Call, second: &Call) -> String {
    let [first, second] = [first, second].map(|call| call.name.text(facts.source));
    format!("this `{first}` then `{second}` is one method")
}

/// A finding that `expr` tests what `method`, with the receiver and arguments
/// of the call `inner`, returns, or the opposite.
fn asked(
    facts: &Facts<'_>,
    expr: ExprId,
    message: String,
    (inner, method): (ExprId, &str),
    positive: bool,
) -> Option<Finding> {
    let name = call(facts, inner)?.name.0;
    let list = facts.until(facts.span(inner), name);
    let arguments = Span {
        start: name.end,
        end: facts.span(inner).end,
    };
    let text = format!("{list}{method}{}", arguments.text(facts.source));
    tested(facts, expr, message, text, positive)
}

/// A finding that `expr` tests what the call `text` returns, or the opposite.
/// A `!` before `expr` and one that it would need cancel out. No `!` can be
/// written before a section.
pub(super) fn tested(
    facts: &Facts<'_>,
    expr: ExprId,
    message: String,
    text: String,
    positive: bool,
) -> Option<Finding> {
    if positive {
        return Some(facts.replaced(expr, message, text, Level::Postfix));
    }
    match facts.negation(expr) {
        Some(negation) => Some(facts.replaced(negation, message, text, Level::Postfix)),
        None if facts.begins_section(expr) => None,
        None => Some(facts.replaced(expr, message, format!("!{text}"), Level::Prefix)),
    }
}

/// Whether nothing can tell which error `expr`, a `Result`, has.
fn drops_error(facts: &Facts<'_>, expr: ExprId) -> bool {
    let Some(parent) = facts.parent(expr) else {
        return false;
    };
    match facts.kind(parent) {
        ExprKind::Method { receiver, .. } if receiver == expr => matches!(
            facts.called(parent),
            Some("Result.ok_or" | "Result.is_ok" | "Result.is_error" | "Result.set_error")
        ),
        ExprKind::Binary {
            op: BinaryOp::Equal | BinaryOp::NotEqual,
            left,
            right,
        } => {
            let other = if left == expr { right } else { left };
            matches!(facts.kind(other), ExprKind::Call(head, _) if facts.is_name(head, "Ok"))
        }
        ExprKind::Is(_, pattern) => constructor(facts, pattern).is_some_and(|(name, held)| {
            name == "Ok" || matches!(facts.tree()[held], Pattern::Wild(_))
        }),
        _ => false,
    }
}

/// A constructor of one field that a pattern matches, and the field.
pub(super) fn constructor<'a>(
    facts: &Facts<'a>,
    pattern: PatternId,
) -> Option<(&'a str, PatternId)> {
    let tree = facts.tree();
    let Pattern::Constructor { name, fields, .. } = tree[pattern] else {
        return None;
    };
    let [field] = tree[fields] else { return None };
    Some((name.text(facts.source), field))
}

/// `xs.map(p).contains(True)` is `xs.any(p)`, and
/// `xs.map(|x| if p(x) then 1 else 0).sum()` is `xs.count(p)`.
fn mapped(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let outer = call(facts, expr)?;
    if facts.called(outer.receiver)? != "List.map" {
        return None;
    }
    let inner = call(facts, outer.receiver)?;
    let message = one_method(facts, &inner, &outer);
    match (facts.called(expr)?, &tree[outer.arguments]) {
        ("List.contains", &[wanted]) => {
            let wanted = facts.boolean(wanted)?;
            let method = if wanted { "any" } else { "all" };
            asked(facts, expr, message, (outer.receiver, method), wanted)
        }
        ("List.sum", []) => {
            let [change] = tree[inner.arguments] else {
                return None;
            };
            let (element, body) = of_one(facts, change)?;
            let ExprKind::If { condition, yes, no } = facts.kind(body) else {
                return None;
            };
            let is_count = facts.text(yes) == "1" && facts.text(no) == "0" && is_nat(facts, expr);
            is_count.then(|| {
                let text = format!("count({})", lambda(facts, element, condition));
                rewritten(facts, expr, &inner, message, text)
            })
        }
        _ => None,
    }
}

/// `xs.zip(ys).map(|(x, y)| f(x) + y)` is `xs.map2(ys, |x, y| f(x) + y)`.
fn zipped(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let outer = call(facts, expr)?;
    let inner = call(facts, outer.receiver)?;
    let calls = (facts.called(outer.receiver)?, facts.called(expr)?);
    let ([other], [change]) = (&tree[inner.arguments], &tree[outer.arguments]) else {
        return None;
    };
    let (pair, body) = of_one(facts, *change)?;
    let Pattern::Tuple { members, .. } = tree[pair] else {
        return None;
    };
    let [first, second] = tree[members] else {
        return None;
    };
    if calls != ("List.zip", "List.map") || facts.defines(expr, "List.map", "map2") {
        return None;
    }
    let [first, second] = [first, second].map(|part| tree[part].span().text(facts.source));
    let (other, body) = (facts.text(*other), facts.text(body));
    let text = format!("map2({other}, |{first}, {second}| {body})");
    let message = one_method(facts, &inner, &outer);
    Some(rewritten(facts, expr, &inner, message, text))
}

/// A finding that `text` can be written from the name of the call `from` to
/// the end of `expr`.
fn rewritten(
    facts: &Facts<'_>,
    expr: ExprId,
    from: &Call,
    message: String,
    text: String,
) -> Finding {
    let span = from.name.0.through(facts.span(expr));
    Finding {
        span,
        message,
        help: format!("write `{text}`"),
        fix: Some(vec![Edit { span, text }]),
    }
}

/// The parameter and the body of a lambda of one parameter.
pub(super) fn of_one(facts: &Facts<'_>, lambda: ExprId) -> Option<(PatternId, ExprId)> {
    let ExprKind::Lambda(parameters, body) = facts.kind(lambda) else {
        return None;
    };
    let [parameter] = facts.tree()[parameters] else {
        return None;
    };
    Some((parameter, body))
}

/// `xs.find(p) is Ok(_)` is `xs.any(p)`.
fn found(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::Is(value, pattern) = facts.kind(expr) else {
        return None;
    };
    let method = match facts.called(value)? {
        "List.find" | "List.find_index" => "any",
        "Map.get" | "SortedMap.get" => "contains",
        _ => return None,
    };
    let (name, held) = constructor(facts, pattern)?;
    if !matches!(facts.tree()[held], Pattern::Wild(_)) {
        return None;
    }
    let message = "this pattern tests only whether there is one".to_owned();
    asked(facts, expr, message, (value, method), name == "Ok")
}

/// `xs.count(p) == 0` is `!xs.any(p)`, and `xs.count(p) == xs.size()` is
/// `xs.all(p)`.
fn counted(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::Binary { op, left, right } = facts.kind(expr) else {
        return None;
    };
    if facts.called(left)? != "List.count" {
        return None;
    }
    let list = facts.text(call(facts, left)?.receiver);
    let is_size = facts.text(right) == format!("{list}.size()");
    let (method, positive) = match op {
        BinaryOp::Greater | BinaryOp::NotEqual if is_zero(facts, right) => ("any", true),
        BinaryOp::Equal if is_zero(facts, right) => ("any", false),
        BinaryOp::Equal if is_size => ("all", true),
        BinaryOp::Less | BinaryOp::NotEqual if is_size => ("all", false),
        _ => return None,
    };
    let message = "this comparison needs no count".to_owned();
    asked(facts, expr, message, (left, method), positive)
}

/// `xs.all(|x| x != y)` is `!xs.contains(y)`.
fn absent(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let all = call(facts, expr)?;
    let [test] = facts.tree()[all.arguments] else {
        return None;
    };
    if facts.called(expr)? != "List.all" {
        return None;
    }
    let element = facts.text(compared(facts, test, BinaryOp::NotEqual)?);
    let list = facts.until(facts.span(expr), all.name.0);
    let message = "this `all` has a method of its own".to_owned();
    let contains = format!("{list}contains({element})");
    tested(facts, expr, message, contains, false)
}

/// `!xs.any(|x| !p(x))` is `xs.all(p)`.
fn twice_negated(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let ExprKind::Unary(UnaryOp::Not, negated) = facts.kind(expr) else {
        return None;
    };
    let (method, opposite) = match facts.called(negated)? {
        "List.any" => ("any", "all"),
        "List.all" => ("all", "any"),
        _ => return None,
    };
    let inner = call(facts, negated)?;
    let [test] = tree[inner.arguments] else {
        return None;
    };
    let (element, body) = of_one(facts, test)?;
    let ExprKind::Unary(UnaryOp::Not, test) = facts.kind(body) else {
        return None;
    };
    let list = facts.until(facts.span(negated), inner.name.0);
    let test = lambda(facts, element, tree.bare(test));
    let message = format!("this `{method}` is negated, and so is its test");
    let written = format!("{list}{opposite}({test})");
    Some(facts.replaced(expr, message, written, Level::Postfix))
}

/// `xs.get(0)` is `xs.first()`, and `xs.get(xs.size() - 1)` is `xs.last()`,
/// where nothing reads the error.
fn end(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    if facts.called(expr)? != "List.get" || !drops_error(facts, expr) {
        return None;
    }
    let get = call(facts, expr)?;
    let [index] = facts.tree()[get.arguments] else {
        return None;
    };
    let last = format!("{}.size() - 1", facts.text(get.receiver));
    let method = match facts.text(index) {
        "0" => "first",
        text if text == last => "last",
        _ => return None,
    };
    let message = format!("this `get` reads the {method} element");
    Some(rewritten(facts, expr, &get, message, format!("{method}()")))
}

/// `[a, b].concat(xs)` is `[a, b, *xs]`.
fn copied(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let concat = call(facts, expr)?;
    let [added] = tree[concat.arguments] else {
        return None;
    };
    let ExprKind::List(elements, None) = facts.kind(concat.receiver) else {
        return None;
    };
    // A longer chain of joins reads well as it is.
    let goes_on = facts.parent(expr).is_some_and(
        |parent| matches!(facts.kind(parent), ExprKind::Method { receiver, .. } if receiver == expr),
    );
    let list = facts.text(concat.receiver);
    if facts.called(expr)? != "List.concat"
        || elements.is_empty()
        || goes_on
        || list.contains('\n')
        || facts.level(added) != Level::Postfix
        || matches!(facts.kind(added), ExprKind::List(..))
    {
        return None;
    }
    let text = format!("{}, *{}]", list.strip_suffix(']')?, facts.text(added));
    let message = "this `concat` adds to a list written out".to_owned();
    Some(facts.replaced(expr, message, text, Level::Postfix))
}

/// `xs.fold(Set.empty, |set, x| set.insert(x))` is `Set.of_list(xs)`.
fn collected(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let fold = call(facts, expr)?;
    let [start, step] = tree[fold.arguments] else {
        return None;
    };
    let ExprKind::Lambda(parameters, body) = facts.kind(step) else {
        return None;
    };
    let [set, element] = tree[parameters] else {
        return None;
    };
    let (Pattern::Bind(set), Some(ty)) = (tree[set], facts.text(start).strip_suffix(".empty"))
    else {
        return None;
    };
    let set = set.text(facts.source);
    let list = facts.text(fold.receiver);
    let value = added(facts, body, set, "Set.insert")
        .or_else(|| added(facts, body, set, "SortedSet.insert"))?;
    if facts.called(expr)? != "List.fold"
        || facts.begins_section(expr)
        || facts.reads(value, set)
        || list.contains('\n')
    {
        return None;
    }
    let text = if facts.text(value) == tree[element].span().text(facts.source) {
        format!("{ty}.of_list({list})")
    } else {
        format!(
            "{ty}.of_list({list}.map({}))",
            lambda(facts, element, value)
        )
    };
    let message = "this `fold` makes a set of a list".to_owned();
    Some(facts.replaced(expr, message, text, Level::Postfix))
}

/// `kept = xs.keep_if(p)` and then `left = xs.drop_if(p)` are
/// `(kept, left) = xs.partition(p)`.
fn two_parts(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let combined = match facts.called(expr)? {
        "List.keep_if" => "partition",
        "List.keep" => "split_at",
        _ => return None,
    };
    let (pattern, after) = bound(facts, expr)?;
    let Statement::Binding {
        pattern: next,
        value,
    } = *after.first()?
    else {
        return None;
    };
    let (Pattern::Bind(front), Pattern::Bind(back)) = (tree[pattern], tree[next]) else {
        return None;
    };
    let [front, back] = [front, back].map(|name| name.text(facts.source));
    let (kept, dropped) = (call(facts, expr)?, call(facts, value)?);
    let arguments = |call: &Call| tree[call.arguments].iter().map(|&each| facts.text(each));
    let same = facts.text(kept.receiver) == facts.text(dropped.receiver)
        && arguments(&kept).eq(arguments(&dropped))
        && matches!(facts.called(value)?, "List.drop_if" | "List.drop");
    if !same || facts.reads(value, front) {
        return None;
    }
    let list = facts.until(facts.span(expr), kept.name.0);
    let argument = arguments(&kept).next()?;
    let text = format!("({front}, {back}) = {list}{combined}({argument})");
    let span = tree[pattern].span().through(facts.span(value));
    Some(Finding {
        span,
        message: "these lines take the two parts of one list".to_owned(),
        help: format!("call `{combined}`"),
        fix: Some(vec![Edit { span, text }]),
    })
}

fn is_nat(facts: &Facts<'_>, expr: ExprId) -> bool {
    matches!(facts.ty(expr).map(Ty::view), Some(View::Named(name, _)) if facts.standard(name) == Some("Nat"))
}

/// The method that a `fold` from `start` by `step` writes out, and its
/// argument.
pub(super) fn folded(
    facts: &Facts<'_>,
    start: ExprId,
    step: ExprId,
) -> Option<(&'static str, String)> {
    let tree = facts.tree();
    let ExprKind::Lambda(parameters, body) = facts.kind(step) else {
        return None;
    };
    let [state, element] = tree[parameters] else {
        return None;
    };
    let Pattern::Bind(state) = tree[state] else {
        return None;
    };
    let state = state.text(facts.source);
    let (method, body) = match facts.kind(body) {
        ExprKind::Binary { op, left, right } => {
            let test = beside(facts, state, left, right)?;
            match (facts.boolean(start)?, op) {
                (true, BinaryOp::And) => ("all", test),
                (false, BinaryOp::Or) => ("any", test),
                _ => return None,
            }
        }
        ExprKind::If { condition, yes, no } if facts.is_name(no, state) => {
            (chosen(facts, start, state, element, yes)?, condition)
        }
        _ if is_empty(facts, start) => added(facts, body, state, "List.append")
            .map(|value| ("map", value))
            .or_else(|| Some(("flat_map", added(facts, body, state, "List.concat")?)))?,
        _ => return None,
    };
    (!facts.reads(body, state)).then(|| (method, lambda(facts, element, body)))
}

/// The method of a `fold` that goes on with `yes` for the elements that pass
/// a test.
fn chosen(
    facts: &Facts<'_>,
    start: ExprId,
    state: &str,
    element: PatternId,
    yes: ExprId,
) -> Option<&'static str> {
    if is_empty(facts, start) {
        let kept = added(facts, yes, state, "List.append")?;
        let element = facts.tree()[element].span().text(facts.source);
        return (facts.text(kept) == element).then_some("keep_if");
    }
    let ExprKind::Binary {
        op: BinaryOp::Add,
        left,
        right,
    } = facts.kind(yes)
    else {
        return None;
    };
    let is_count = is_zero(facts, start)
        && is_nat(facts, start)
        && facts.text(beside(facts, state, left, right)?) == "1";
    is_count.then_some("count")
}

/// The side of an operator that `state` is not on.
fn beside(facts: &Facts<'_>, state: &str, left: ExprId, right: ExprId) -> Option<ExprId> {
    if facts.is_name(left, state) {
        Some(right)
    } else {
        facts.is_name(right, state).then_some(left)
    }
}

fn is_empty(facts: &Facts<'_>, list: ExprId) -> bool {
    matches!(facts.kind(list), ExprKind::List(elements, None) if elements.is_empty())
}

/// The `x` of `state.append(x)`, or of another `method`.
fn added(facts: &Facts<'_>, expr: ExprId, state: &str, method: &str) -> Option<ExprId> {
    let add = call(facts, expr)?;
    let [value] = facts.tree()[add.arguments] else {
        return None;
    };
    (facts.called(expr)? == method && facts.is_name(add.receiver, state)).then_some(value)
}
