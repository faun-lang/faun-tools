use faun_frontend::ast::{Arm, BinaryOp, ExprId, ExprKind, Pattern, UnaryOp};

use super::Finding;
use crate::facts::{Facts, Level};

/// `!(a == b)` is `a != b`.
pub(super) fn negated_comparison(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::Unary(UnaryOp::Not, negated) = facts.kind(expr) else {
        return None;
    };
    let ExprKind::Binary { op, left, right } = facts.bare(negated) else {
        return None;
    };
    let (written, opposite) = match op {
        BinaryOp::Equal => ("==", "!="),
        BinaryOp::NotEqual => ("!=", "=="),
        BinaryOp::Less => ("<", ">="),
        BinaryOp::GreaterEqual => (">=", "<"),
        BinaryOp::Greater => (">", "<="),
        BinaryOp::LessEqual => ("<=", ">"),
        _ => return None,
    };
    let text = format!("{} {opposite} {}", facts.text(left), facts.text(right));
    let message = format!("this `!` negates a `{written}`");
    Some(facts.replaced(expr, message, text, Level::Comparison))
}

/// `test == True` is `test`.
pub(super) fn boolean_comparison(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::Binary { op, left, right } = facts.kind(expr) else {
        return None;
    };
    let equal = match op {
        BinaryOp::Equal => true,
        BinaryOp::NotEqual => false,
        _ => return None,
    };
    let (literal, test) = match (facts.boolean(left), facts.boolean(right)) {
        (None, Some(literal)) => (literal, left),
        (Some(literal), None) => (literal, right),
        _ => return None,
    };
    let word = if literal { "True" } else { "False" };
    let message = format!("this test is compared with `{word}`");
    Some(facts.tested(expr, message, test, literal == equal))
}

/// `if test then True else False` is `test`.
pub(super) fn boolean_choice(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    match facts.kind(expr) {
        ExprKind::If { condition, yes, no } => {
            let (yes, no) = (facts.boolean(yes)?, facts.boolean(no)?);
            let message = "this `if` returns what its condition is".to_owned();
            (yes != no).then(|| facts.tested(expr, message, condition, yes))
        }
        ExprKind::Match(value, arms) => {
            let [first, second] = facts.tree()[arms] else {
                return None;
            };
            matched(facts, expr, value, [&first, &second])
        }
        _ => None,
    }
}

/// `value is (pattern then True _ then False)` is `value is pattern`.
fn matched(facts: &Facts<'_>, expr: ExprId, value: ExprId, arms: [&Arm; 2]) -> Option<Finding> {
    let tree = facts.tree();
    let returned = |arm: &Arm| {
        facts
            .boolean(arm.results.otherwise?)
            .filter(|_| arm.results.guarded.is_empty())
    };
    let [first, second] = arms;
    let (yes, no) = (returned(first)?, returned(second)?);
    if yes == no {
        return None;
    }
    let tests_second = no && !matches!(tree[second.pattern], Pattern::Wild(_));
    let pattern = if tests_second {
        second.pattern
    } else {
        first.pattern
    };
    let mut written = tree[pattern].span().text(facts.source).to_owned();
    if matches!(tree[pattern], Pattern::Or { .. }) {
        written = format!("({written})");
    }
    let test = format!("{} is {written}", facts.at_least(value, Level::Comparison));
    let message = "these arms return whether a pattern matches".to_owned();
    Some(if yes || tests_second {
        facts.replaced(expr, message, test, Level::Connective)
    } else {
        facts.replaced(expr, message, format!("!({test})"), Level::Prefix)
    })
}

/// `test.not()` is `!test`, and `a.compare(b).lt()` is `a < b`.
pub(super) fn named_operator(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::Method { receiver, name, .. } = facts.kind(expr) else {
        return None;
    };
    // Only a call reads a section's argument.
    if facts.begins_section(receiver) {
        return None;
    }
    let operator = match facts.called(expr)? {
        "Bool.not" => {
            let message = "this call of `not` has an operator".to_owned();
            return Some(facts.tested(expr, message, receiver, false));
        }
        "Order.lt" => "<",
        "Order.le" => "<=",
        "Order.gt" => ">",
        "Order.ge" => ">=",
        "Order.eq" => "==",
        "Order.ne" => "!=",
        _ => return None,
    };
    let (left, right) = compared(facts, receiver)?;
    let text = format!("{left} {operator} {right}");
    let name = name.text(facts.source);
    let message = format!("this `{name}` of a `compare` has an operator");
    Some(facts.replaced(expr, message, text, Level::Comparison))
}

/// The operands of `a.compare(b)`.
fn compared(facts: &Facts<'_>, expr: ExprId) -> Option<(String, String)> {
    let ExprKind::Method {
        receiver,
        name,
        arguments,
    } = facts.kind(expr)
    else {
        return None;
    };
    let [right] = facts.tree()[arguments] else {
        return None;
    };
    let operand = |side| facts.at_least(side, Level::Arithmetic);
    (name.text(facts.source) == "compare").then(|| (operand(receiver), operand(right)))
}
