use faun_frontend::ast::{Arm, BinaryOp, ExprId, ExprKind, Pattern, PatternId, UnaryOp};

use super::Finding;
use super::library::call;
use super::operators::method_of_operator;
use super::records::updated_field;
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
            let (Some(yes), Some(no)) = (facts.boolean(yes), facts.boolean(no)) else {
                return joined(facts, expr);
            };
            let message = "this `if` returns what its condition is".to_owned();
            let finding = facts.tested(expr, message, condition, yes);
            (yes != no).then(|| after_others(facts, expr, finding))
        }
        ExprKind::Match(value, arms) => {
            let [first, second] = facts.tree()[arms] else {
                return None;
            };
            matched(facts, expr, value, [&first, &second])
                .or_else(|| tested_within(facts, expr, value, [&first, &second]))
        }
        _ => None,
    }
}

/// Whether `expr` is a further `if`, tried where the one before it fails.
fn is_further(facts: &Facts<'_>, expr: ExprId) -> bool {
    facts
        .parent(expr)
        .is_some_and(|parent| matches!(facts.kind(parent), ExprKind::If { no, .. } if no == expr))
}

/// What replaces a further `if` needs an `else`.
fn after_others(facts: &Facts<'_>, expr: ExprId, finding: Finding) -> Finding {
    if !is_further(facts, expr) {
        return finding;
    }
    let mut edits = finding.fix.unwrap_or_default();
    for edit in &mut edits {
        edit.text.insert_str(0, "else ");
    }
    Finding {
        help: edits
            .first()
            .map_or(finding.help, |edit| format!("write `{}`", edit.text)),
        fix: Some(edits),
        ..finding
    }
}

/// `if test then other else False` is `test & other`, and
/// `if test then True else other` is `test | other`.
fn joined(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::If { condition, yes, no } = facts.kind(expr) else {
        return None;
    };
    let (op, sign, right, word) = if facts.boolean(no) == Some(false) {
        (BinaryOp::And, "&", yes, "False")
    } else if facts.boolean(yes) == Some(true) {
        (BinaryOp::Or, "|", no, "True")
    } else {
        return None;
    };
    // Beside `&` or `|`, only the same one needs no parentheses.
    let is_plain = |side| {
        !facts.has_effect(side)
            && match facts.kind(side) {
                ExprKind::Binary { op: found, .. } if Level::of(found) == Level::Connective => {
                    found == op
                }
                _ => facts.level(side) != Level::Whole,
            }
    };
    let text = format!("{} {sign} {}", facts.text(condition), facts.text(right));
    if is_further(facts, expr)
        || !is_plain(condition)
        || !is_plain(right)
        || text.contains('?')
        || text.starts_with('-')
        || !facts.fits(facts.span(expr), &text)
    {
        return None;
    }
    let message = format!("one branch of this `if` is only `{word}`");
    Some(facts.replaced(expr, message, text, facts.joined_by(expr, op)))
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
        facts.replaced(expr, message, test, Level::Test)
    } else {
        facts.replaced(expr, message, format!("!({test})"), Level::Prefix)
    })
}

/// `value is (Ok(x) then x > 1 Error(_) then False)` is
/// `value is Ok(x) & x > 1`.
fn tested_within(
    facts: &Facts<'_>,
    expr: ExprId,
    value: ExprId,
    arms: [&Arm; 2],
) -> Option<Finding> {
    let (arm, test) = other_than_false(facts, arms)?;
    let is_plain = !facts.has_effect(test)
        && !facts.text(expr).contains('?')
        && facts.level(test) != Level::Whole
        && !facts.text(test).contains('\n');
    if !is_plain || matches!(facts.tree()[arm.pattern], Pattern::Or { .. }) {
        return None;
    }
    let mut right = facts.text(test).to_owned();
    if matches!(
        facts.kind(test),
        ExprKind::Binary {
            op: BinaryOp::Or | BinaryOp::Xor,
            ..
        }
    ) {
        right = format!("({right})");
    }
    let pattern = facts.tree()[arm.pattern].span().text(facts.source);
    let left = facts.at_least(value, Level::Comparison);
    let message = "one of these arms only returns `False`".to_owned();
    Some(facts.replaced(
        expr,
        message,
        format!("{left} is {pattern} & {right}"),
        Level::Connective,
    ))
}

/// The arm that returns more than `False`, and what it returns, where the
/// other arm returns `False` for all else.
fn other_than_false<'a>(facts: &Facts<'_>, arms: [&'a Arm; 2]) -> Option<(&'a Arm, ExprId)> {
    let result = |arm: &Arm| {
        arm.results
            .otherwise
            .filter(|_| arm.results.guarded.is_empty())
    };
    let returns_false = |arm| facts.boolean(result(arm)?).map(|value| !value);
    let [first, second] = arms;
    let arm = if returns_false(second) == Some(true) {
        first
    } else if returns_false(first) == Some(true) && excludes(facts, first.pattern, second.pattern) {
        second
    } else {
        return None;
    };
    Some((arm, result(arm)?))
}

/// Whether nothing matches both of two patterns.
fn excludes(facts: &Facts<'_>, first: PatternId, second: PatternId) -> bool {
    let name = |pattern| match facts.tree()[pattern] {
        Pattern::Constructor { name, .. } => Some(name.text(facts.source)),
        _ => None,
    };
    name(first)
        .zip(name(second))
        .is_some_and(|(first, second)| first != second)
}

/// `test.not()` is `!test`, `a.compare(b).lt()` is `a < b`, and
/// `Nat.shift_left(1, n)` is `1 << n`.
pub(super) fn named_operator(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    named_by_type(facts, expr)
        .or_else(|| named_by_method(facts, expr))
        // `{n: m.n.add(1), *m}` is for a section.
        .or_else(|| {
            let is_added = call(facts, expr)?.name.text(facts.source) == "add";
            let is_section = is_added && updated_field(facts, expr).is_some();
            (!is_section).then(|| method_of_operator(facts, expr))?
        })
}

const OPERATORS: &[(&str, &str, Level)] = &[
    ("add", "+", Level::Arithmetic),
    ("sub", "-", Level::Arithmetic),
    ("mul", "*", Level::Arithmetic),
    ("div", "/", Level::Arithmetic),
    ("mod", "%", Level::Arithmetic),
    ("shift_left", "<<", Level::Arithmetic),
    ("shift_right", ">>", Level::Arithmetic),
    ("and", "&", Level::Connective),
    ("or", "|", Level::Connective),
    ("xor", "^", Level::Connective),
];

/// A method call, `n.shift_left(2)`, may be there to spare parentheses, and
/// one by the type's name is not.
fn named_by_type(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::Method {
        receiver,
        name,
        arguments,
    } = facts.kind(expr)
    else {
        return None;
    };
    let is_type =
        matches!(facts.kind(receiver), ExprKind::Name(ty) if ty.is_capitalised(facts.source));
    let called = facts.called(expr).filter(|_| is_type)?;
    let (ty, method) = called.split_once('.')?;
    let &(_, operator, level) = OPERATORS.iter().find(|(word, ..)| *word == method)?;
    let [left, right] = facts.tree()[arguments] else {
        return None;
    };
    // A numeral with nothing to say its type is a `Nat`.
    let is_untyped = ty != "Nat" && matches!(facts.bare(left), ExprKind::Number(_));
    if is_untyped || facts.defines(expr, called, method) {
        return None;
    }
    let operand = |side| facts.at_least(side, Level::Prefix);
    let mut text = format!("{} {operator} {}", operand(left), operand(right));
    let shares_operand = facts.parent(expr).is_some_and(|parent| {
        matches!(facts.kind(parent), ExprKind::Binary { op, .. } if Level::of(op) != Level::Comparison)
    });
    let level = if shares_operand {
        Level::Postfix
    } else {
        level
    };
    if shares_operand {
        text = format!("({text})");
    }
    let name = name.text(facts.source);
    if text.contains('\n') {
        return None;
    }
    let message = format!("this call of `{name}` has an operator");
    Some(facts.replaced(expr, message, text, level))
}

fn named_by_method(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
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
