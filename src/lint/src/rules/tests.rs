use faun_frontend::ast::{BinaryOp, ExprId, ExprKind, Pattern, Span, UnaryOp};

use super::Finding;
use super::clauses::{mentions, names};
use super::collections::{ascii_class, scalar};
use crate::Edit;
use crate::facts::{Facts, Level};

/// `k == 0 | k == 4 | k == 9` is `k is (0 | 4 | 9)`.
pub(super) fn literal_alternatives(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tests = chain(facts, expr, BinaryOp::Or)?;
    let compared: Vec<_> = tests.iter().map(|&test| equal_to(facts, test)).collect();
    let first = (0..tests.len()).find(|&at| run(facts, &compared[at..]) >= 3)?;
    let count = run(facts, &compared[first..]);
    let literals: Vec<_> = compared[first..first + count]
        .iter()
        .flatten()
        .map(|(_, literal)| facts.text(*literal))
        .collect();
    let (value, _) = compared[first]?;
    let text = format!("{} is ({})", facts.text(value), literals.join(" | "));
    let span = facts
        .span(tests[first])
        .through(facts.span(tests[first + count - 1]));
    let message = format!("`{}` is compared {count} times", facts.text(value));
    Some(replaced(span, message, text))
}

/// How many of `compared` in a row have the value of the first.
fn run(facts: &Facts<'_>, compared: &[Option<(ExprId, ExprId)>]) -> usize {
    let Some(&Some((first, _))) = compared.first() else {
        return 0;
    };
    compared
        .iter()
        .take_while(|test| test.is_some_and(|(value, _)| facts.text(value) == facts.text(first)))
        .count()
}

/// `n >= 32 & n <= 64` is `n is 32..64`.
pub(super) fn range_test(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tests = chain(facts, expr, BinaryOp::And)?;
    tests.windows(2).find_map(|pair| {
        let [first, second] = [pair[0], pair[1]].map(|test| bound(facts, test));
        let (first, second) = (first?, second?);
        let (low, high) = match (first.side, second.side) {
            (Side::Low, Side::High) => (first, second),
            (Side::High, Side::Low) => (second, first),
            _ => return None,
        };
        let value = facts.text(low.value);
        let [from, to] = [low, high].map(|bound| facts.text(bound.literal));
        let is_empty =
            matches!((from.parse::<u64>(), to.parse::<u64>()), (Ok(from), Ok(to)) if from > to);
        (value == facts.text(high.value) && !is_empty).then(|| {
            let span = facts.span(pair[0]).through(facts.span(pair[1]));
            let message = format!("these tests ask whether `{value}` is in a range");
            let text = class(facts, low, high).map_or_else(
                || format!("{value} is {from}..{to}"),
                |method| format!("{value}.{method}()"),
            );
            replaced(span, message, text)
        })
    })
}

/// `(a, b) is (Ok(x), Ok(y))` is `a is Ok(x) & b is Ok(y)`.
pub(super) fn tested_tuple(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let ExprKind::Is(value, pattern) = facts.kind(expr) else {
        return None;
    };
    let (ExprKind::Tuple(values), Pattern::Tuple { members, .. }) =
        (facts.bare(value), tree[tree.bare_pattern(pattern)])
    else {
        return None;
    };
    let mut tests = Vec::new();
    let mut bound: Vec<&str> = Vec::new();
    for (&value, &member) in tree[values].iter().zip(&tree[members]) {
        let text = facts.text(value);
        let is_shadowed = bound.iter().any(|name| mentions(text, name) > 0);
        if is_shadowed || facts.has_effect(value) || text.contains('?') {
            return None;
        }
        bound.extend(names(facts, member));
        let tested = facts.at_least(value, Level::Comparison);
        let written = tree[member].span().text(facts.source);
        match tree[member] {
            Pattern::Wild(_) => {}
            // This binds a name, and tests nothing.
            Pattern::Bind(_) | Pattern::As { .. } => return None,
            Pattern::Or { .. } => tests.push(format!("{tested} is ({written})")),
            _ => tests.push(format!("{tested} is {written}")),
        }
    }
    let text = tests.join(" & ");
    // At the start of a line, a `-` subtracts from the one before.
    if tests.is_empty() || text.starts_with('-') || !facts.fits(facts.span(expr), &text) {
        return None;
    }
    let message = "this tuple is built only to be tested".to_owned();
    Some(facts.replaced(expr, message, text, facts.joined_by(expr, BinaryOp::And)))
}

/// The method of a `U8` that tests for the range.
fn class(facts: &Facts<'_>, low: Limit, high: Limit) -> Option<&'static str> {
    let is_byte = |ty| Facts::is_named(ty, facts.checked.context.prelude.u8_);
    let value = |limit: Limit| match facts.kind(limit.literal) {
        ExprKind::Number(numeral) => scalar(facts, numeral),
        _ => None,
    };
    let is_called = facts.level(low.value) == Level::Postfix && is_byte(facts.ty(low.value)?);
    ascii_class(value(low)?, value(high)?).filter(|_| is_called)
}

#[derive(Clone, Copy)]
struct Limit {
    side: Side,
    value: ExprId,
    literal: ExprId,
}

#[derive(Clone, Copy)]
enum Side {
    Low,
    High,
}

fn bound(facts: &Facts<'_>, test: ExprId) -> Option<Limit> {
    let ExprKind::Binary { op, left, right } = facts.kind(test) else {
        return None;
    };
    let (side, value, literal) = match op {
        BinaryOp::GreaterEqual if is_literal(facts, right) => (Side::Low, left, right),
        BinaryOp::LessEqual if is_literal(facts, right) => (Side::High, left, right),
        BinaryOp::LessEqual => (Side::Low, right, left),
        BinaryOp::GreaterEqual => (Side::High, right, left),
        _ => return None,
    };
    (is_literal(facts, literal) && is_whole(facts, value)).then_some(Limit {
        side,
        value,
        literal,
    })
}

/// The value and the literal of `value == literal`.
fn equal_to(facts: &Facts<'_>, test: ExprId) -> Option<(ExprId, ExprId)> {
    let ExprKind::Binary {
        op: BinaryOp::Equal,
        left,
        right,
    } = facts.kind(test)
    else {
        return None;
    };
    (is_literal(facts, right) && is_whole(facts, left)).then_some((left, right))
}

/// Whether `value` has the equality and the order that patterns have.
fn is_whole(facts: &Facts<'_>, value: ExprId) -> bool {
    !is_literal(facts, value) && facts.ty(value).is_some_and(|ty| facts.is_integer(ty))
}

fn is_literal(facts: &Facts<'_>, expr: ExprId) -> bool {
    match facts.kind(expr) {
        ExprKind::Number(_) => true,
        ExprKind::Unary(UnaryOp::Negate, inner) => is_literal(facts, inner),
        _ => false,
    }
}

/// What the outermost `expr` joins with `op`, in order.
fn chain(facts: &Facts<'_>, expr: ExprId, op: BinaryOp) -> Option<Vec<ExprId>> {
    fn collect(facts: &Facts<'_>, expr: ExprId, op: BinaryOp, parts: &mut Vec<ExprId>) {
        match facts.kind(expr) {
            ExprKind::Binary {
                op: found,
                left,
                right,
            } if found == op => {
                collect(facts, left, op, parts);
                collect(facts, right, op, parts);
            }
            _ => parts.push(expr),
        }
    }
    let joins =
        |expr| matches!(facts.kind(expr), ExprKind::Binary { op: found, .. } if found == op);
    if !joins(expr) || facts.parent(expr).is_some_and(joins) {
        return None;
    }
    let mut parts = Vec::new();
    collect(facts, expr, op, &mut parts);
    Some(parts)
}

fn replaced(span: Span, message: String, text: String) -> Finding {
    Finding {
        span,
        message,
        help: format!("write `{text}`"),
        fix: Some(vec![Edit { span, text }]),
    }
}
