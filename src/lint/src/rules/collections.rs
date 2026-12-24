//! Lists, maps and tests of bytes that a method makes or asks in one call.

use faun_frontend::ast::{
    BinaryOp, Bound, ExprId, ExprKind, Numeral, NumeralKind, Pattern, PatternId, UnaryOp,
};

use faun_frontend::check::{Ty, View};

use super::Finding;
use super::callbacks::lambda;
use super::chains::{of_one, tested};
use super::library::{Call, call};
use crate::Edit;
use crate::facts::{Facts, Level};

pub(super) fn collection(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    copies(facts, expr)
        .or_else(|| entries(facts, expr))
        .or_else(|| walked(facts, expr))
        .or_else(|| alternatives(facts, expr))
        .or_else(|| empty_literal(facts, expr))
        .or_else(|| ascii_range(facts, expr))
}

/// `List.range(n).map(|_| x)` is `List.repeat(x, n)`.
fn copies(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let map = call(facts, expr)?;
    if facts.called(expr)? != "List.map" || facts.called(map.receiver)? != "List.range" {
        return None;
    }
    let range = call(facts, map.receiver)?;
    let ([count], [change]) = (&tree[range.arguments], &tree[map.arguments]) else {
        return None;
    };
    let (index, value) = of_one(facts, *change)?;
    if !matches!(tree[index], Pattern::Wild(_)) || !is_value(facts, value) {
        return None;
    }
    // A resource can only be made anew: `repeat` cannot copy it.
    let is_bound =
        matches!(facts.kind(value), ExprKind::Name(name) if !name.is_capitalised(facts.source));
    if !is_bound && !has_no_resource(facts, facts.ty(value)?) {
        return None;
    }
    let [list, value, count] = [range.receiver, value, *count].map(|part| facts.text(part));
    let message = "this `map` gives the same value each time".to_owned();
    let text = format!("{list}.repeat({value}, {count})");
    Some(facts.replaced(expr, message, text, Level::Postfix))
}

/// Whether `ty` is made only of types that no resource is one of.
fn has_no_resource(facts: &Facts<'_>, ty: Ty) -> bool {
    let is_known = match ty.view() {
        View::Named(name, _) => facts.standard(name).is_some_and(|name| {
            facts.is_integer(ty)
                || matches!(
                    name,
                    "F32" | "F64" | "Str" | "Bool" | "List" | "Map" | "Set"
                )
        }),
        View::Tuple(_) => true,
        _ => false,
    };
    is_known
        && ty
            .parts()
            .into_iter()
            .all(|part| has_no_resource(facts, part))
}

/// Whether evaluating `expr` is no work: a constant, `[]`, or a type's own,
/// as in `Map.empty`.
pub(super) fn is_value(facts: &Facts<'_>, expr: ExprId) -> bool {
    match facts.kind(expr) {
        ExprKind::List(elements, None) => elements.is_empty(),
        ExprKind::Member(ty, name) => {
            facts.is_type(ty) && matches!(name.text(facts.source), "empty" | "zero" | "one")
        }
        _ => facts.is_constant(expr),
    }
}

/// `xs.fold(Map.empty, |m, x| m.insert(x.id, x))` is
/// `Map.of_list(xs.map(|x| (x.id, x)))`.
fn entries(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let fold = call(facts, expr)?;
    let [start, step] = tree[fold.arguments] else {
        return None;
    };
    let ExprKind::Lambda(parameters, body) = facts.kind(step) else {
        return None;
    };
    let [map, element] = tree[parameters] else {
        return None;
    };
    let (key, value) = inserted(facts, start, map, body)?;
    if facts.called(expr)? != "List.fold"
        || facts.begins_section(expr)
        || facts.is_inside(expr, "of_list")
    {
        return None;
    }
    let list = facts.text(fold.receiver);
    let ty = facts.text(start).strip_suffix(".empty")?;
    let message = "this `fold` makes a map of a list".to_owned();
    if [list, facts.text(body)]
        .iter()
        .any(|text| text.contains('\n'))
    {
        return Some(Finding {
            span: fold.name.0,
            message,
            help: format!("pass the keys and values to `{ty}.of_list`"),
            fix: None,
        });
    }
    let element = tree[element].span().text(facts.source);
    let pair = format!("({}, {})", facts.text(key), facts.text(value));
    let text = if pair == element {
        format!("{ty}.of_list({list})")
    } else {
        format!("{ty}.of_list({list}.map(|{element}| {pair}))")
    };
    Some(facts.replaced(expr, message, text, Level::Postfix))
}

/// The key and the value that `body` inserts into the `map` that starts as
/// `Map.empty`, and does nothing else with.
fn inserted(
    facts: &Facts<'_>,
    start: ExprId,
    map: PatternId,
    body: ExprId,
) -> Option<(ExprId, ExprId)> {
    let tree = facts.tree();
    let insert = call(facts, body)?;
    let (Pattern::Bind(map), &[key, value]) = (tree[map], &tree[insert.arguments]) else {
        return None;
    };
    let map = map.text(facts.source);
    let is_built = matches!(
        (facts.called(start)?, facts.called(body)?),
        ("Map.empty", "Map.insert") | ("SortedMap.empty", "SortedMap.insert")
    );
    let is_read = [key, value].iter().any(|&part| facts.reads(part, map));
    (is_built && !is_read && facts.is_name(insert.receiver, map)).then_some((key, value))
}

/// `m.to_list().fold(0, |n, (k, v)| n + k * v)` is
/// `m.fold(0, |n, k, v| n + k * v)`.
fn walked(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let fold = call(facts, expr)?;
    if facts.called(expr)? != "List.fold" || facts.is_inside(expr, "fold") {
        return None;
    }
    let listed = call(facts, fold.receiver)?;
    let span = listed.name.0.through(fold.name.0);
    let calls = Edit {
        span,
        text: "fold".to_owned(),
    };
    let (help, fix) = match facts.called(fold.receiver)? {
        "Set.to_list" => ("call its own `fold`", vec![calls]),
        "Map.to_list" | "SortedMap.to_list" => (
            "call its own `fold`, which passes the key and the value apart",
            vec![calls, entry_apart(facts, &fold)?],
        ),
        _ => return None,
    };
    Some(Finding {
        span,
        message: "this `to_list` is only folded".to_owned(),
        help: help.to_owned(),
        fix: Some(fix),
    })
}

/// Makes the `(k, v)` of `|n, (k, v)| n + k * v` two parameters.
fn entry_apart(facts: &Facts<'_>, fold: &Call) -> Option<Edit> {
    let tree = facts.tree();
    let [_, step] = tree[fold.arguments] else {
        return None;
    };
    let ExprKind::Lambda(parameters, _) = facts.kind(step) else {
        return None;
    };
    let [_, entry] = tree[parameters] else {
        return None;
    };
    let Pattern::Tuple { span, .. } = tree[entry] else {
        return None;
    };
    let members = span.text(facts.source);
    let members = members.strip_prefix('(')?.strip_suffix(')')?;
    let text = members.trim().trim_end_matches(',').to_owned();
    Some(Edit { span, text })
}

/// `['a', 'e'].contains(c)` is `c is ('a' | 'e')`.
fn alternatives(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let Call {
        receiver,
        arguments,
        ..
    } = call(facts, expr)?;
    let (ExprKind::List(elements, None), [value]) = (facts.kind(receiver), &tree[arguments]) else {
        return None;
    };
    let elements = &tree[elements];
    let ty = facts.ty(*value)?;
    let is_text = Facts::is_named(ty, facts.checked.context.prelude.str_);
    let is_literal = |&element: &ExprId| match facts.kind(element) {
        ExprKind::Number(_) => true,
        ExprKind::String(_) => facts.is_constant(element),
        _ => false,
    };
    if facts.called(expr)? != "List.contains"
        || elements.len() < 2
        || !(is_text || facts.is_integer(ty))
        || !elements.iter().all(is_literal)
        || facts.text(expr).contains('\n')
    {
        return None;
    }
    let literals: Vec<_> = elements.iter().map(|&each| facts.text(each)).collect();
    let value = facts.at_least(*value, Level::Comparison);
    let text = format!("{value} is ({})", literals.join(" | "));
    let message = "this list is only of literals to compare with".to_owned();
    Some(facts.replaced(expr, message, text, Level::Test))
}

/// `name == ""` is `name.is_empty()`.
fn empty_literal(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::Binary { op, left, right } = facts.kind(expr) else {
        return None;
    };
    let positive = match op {
        BinaryOp::Equal => true,
        BinaryOp::NotEqual => false,
        _ => return None,
    };
    let is_empty = |side| match facts.kind(side) {
        ExprKind::String(_) => facts.text(side) == "\"\"",
        ExprKind::List(elements, None) => elements.is_empty(),
        _ => false,
    };
    let value = match (is_empty(left), is_empty(right)) {
        (false, true) => left,
        (true, false) => right,
        _ => return None,
    };
    if facts.is_inside(expr, "is_empty") || is_one_of_several(facts, expr, value) {
        return None;
    }
    let test = format!("{}.is_empty()", facts.at_least(value, Level::Postfix));
    let message = "this comparison is with an empty literal".to_owned();
    tested(facts, expr, message, test, positive)
}

/// Whether `value` is compared beside `expr` too, as in `x == "" | x == "."`.
fn is_one_of_several(facts: &Facts<'_>, expr: ExprId, value: ExprId) -> bool {
    let compares = |other| {
        matches!(facts.kind(other), ExprKind::Binary { op: BinaryOp::Equal | BinaryOp::NotEqual, left, .. }
            if other != expr && facts.text(left) == facts.text(value))
    };
    let mut whole = expr;
    while let Some(parent) = facts.parent(whole)
        && matches!(facts.kind(parent), ExprKind::Binary { op, .. } if Level::of(op) == Level::Connective)
    {
        whole = parent;
    }
    facts.find(whole, &compares).is_some()
}

/// `byte is '0'..'9'` is `byte.is_ascii_digit()`.
fn ascii_range(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let ExprKind::Is(value, pattern) = facts.kind(expr) else {
        return None;
    };
    let ty = facts.ty(value)?;
    if !Facts::is_named(ty, facts.checked.context.prelude.u8_) {
        return None;
    }
    let range = |pattern| match tree[pattern] {
        Pattern::Range {
            start: Some(start),
            end: Some(end),
            ..
        } => ascii_class(literal(facts, start)?, literal(facts, end)?),
        _ => None,
    };
    let method = match tree[tree.bare_pattern(pattern)] {
        Pattern::Or { alternatives, .. } => {
            let [first, second] = tree[alternatives] else {
                return None;
            };
            match (range(first)?, range(second)?) {
                ("is_ascii_lower", "is_ascii_upper") | ("is_ascii_upper", "is_ascii_lower") => {
                    "is_ascii_letter"
                }
                _ => return None,
            }
        }
        _ => range(tree.bare_pattern(pattern))?,
    };
    if facts.is_inside(expr, method) {
        return None;
    }
    let text = format!("{}.{method}()", facts.at_least(value, Level::Postfix));
    let message = "this range has a name".to_owned();
    Some(facts.replaced(expr, message, text, Level::Postfix))
}

fn literal(facts: &Facts<'_>, bound: Bound) -> Option<u32> {
    (!bound.negative).then(|| scalar(facts, bound.numeral))?
}

/// The value of a whole number, or of a character written as itself.
pub(super) fn scalar(facts: &Facts<'_>, numeral: Numeral) -> Option<u32> {
    if numeral.kind == NumeralKind::Character {
        let mut characters = numeral.text(facts.source).trim_matches('\'').chars();
        let only = characters.next()?;
        return characters.next().is_none().then_some(u32::from(only));
    }
    u32::from_str_radix(numeral.digits(facts.source), numeral.radix(facts.source)).ok()
}

/// The method of a `U8` that tests whether it is from `start` to `end`.
pub(super) fn ascii_class(start: u32, end: u32) -> Option<&'static str> {
    match (char::from_u32(start)?, char::from_u32(end)?) {
        ('0', '9') => Some("is_ascii_digit"),
        ('a', 'z') => Some("is_ascii_lower"),
        ('A', 'Z') => Some("is_ascii_upper"),
        _ => None,
    }
}

/// The method that keeps what a `keep_if` or a `drop_if` does not, and its
/// test, for a `test` that is negated.
pub(super) fn negated(facts: &Facts<'_>, test: ExprId) -> Option<String> {
    let (element, body) = of_one(facts, test)?;
    let ExprKind::Unary(UnaryOp::Not, passed) = facts.kind(body) else {
        return None;
    };
    let passed = facts.tree().bare(passed);
    // A comparison has an opposite, which `negated_comparison` writes.
    (facts.level(passed) != Level::Comparison).then(|| lambda(facts, element, passed))
}
