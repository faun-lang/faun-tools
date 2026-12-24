use faun_frontend::ast::{BinaryOp, ExprId, ExprKind, Span, UnaryOp};

use super::Finding;
use crate::Edit;
use crate::facts::Facts;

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
