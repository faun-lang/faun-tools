use faun_frontend::ast::{BinaryOp, ExprId, ExprKind};
use faun_frontend::check::Ty;
use faun_frontend::typed::ExprKind as TypedKind;

use super::Finding;
use super::library::call;
use crate::facts::{Facts, Level};

/// The methods that the operators call, each with its operator.
const METHODS: &[(&str, &str, BinaryOp)] = &[
    ("equals", "==", BinaryOp::Equal),
    ("add", "+", BinaryOp::Add),
    ("sub", "-", BinaryOp::Subtract),
    ("mul", "*", BinaryOp::Multiply),
    ("div", "/", BinaryOp::Divide),
    ("mod", "%", BinaryOp::Remainder),
    ("shift_left", "<<", BinaryOp::ShiftLeft),
    ("shift_right", ">>", BinaryOp::ShiftRight),
    ("and", "&", BinaryOp::And),
    ("or", "|", BinaryOp::Or),
    ("xor", "^", BinaryOp::Xor),
];

/// `width.mul(height)` is `width * height`, where neither it nor its operands
/// need parentheses. A method may be there to spare them.
pub(super) fn method_of_operator(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let method = call(facts, expr)?;
    let name = method.name.text(facts.source);
    let receiver = method.receiver;
    let TypedKind::Method(_, operands) = &facts.typed(expr)?.kind else {
        return None;
    };
    // A numeral with nothing to say its type is a `Nat`, a section reads its
    // argument with calls, and a type's own method may define the operator.
    if facts.is_type(receiver)
        || facts.begins_section(receiver)
        || matches!(facts.bare(receiver), ExprKind::Number(_))
        || facts.is_inside(expr, name)
        || facts.text(expr).contains('\n')
    {
        return None;
    }
    let message = format!("this call of `{name}` has an operator");
    if name == "neg" && operands.len() == 1 {
        return negated(facts, expr, receiver, message);
    }
    let &(_, sign, op) = METHODS.iter().find(|(method, ..)| *method == name)?;
    let (&[right], [first, second]) = (&facts.tree()[method.arguments], &operands[..]) else {
        return None;
    };
    // The right side of `&` and `|` cannot leave the function.
    let leaves = |inner| matches!(facts.kind(inner), ExprKind::Try(_));
    if !takes(facts, op, first.ty, second.ty)
        || facts.find(right, &leaves).is_some()
        || !fits(facts, op, receiver)
        || !fits(facts, op, right)
    {
        return None;
    }
    let negation = facts.negation(expr).filter(|_| op == BinaryOp::Equal);
    let sign = if negation.is_some() { "!=" } else { sign };
    let place = negation.unwrap_or(expr);
    let [left, right] = [receiver, right].map(|operand| {
        let bare = facts.tree().bare(operand);
        let is_apart = facts.level(bare) >= Level::Prefix && !begins_line(facts, expr);
        facts.text(if is_apart { bare } else { operand })
    });
    let text = format!("{left} {sign} {right}");
    is_apart(facts, place, op).then(|| facts.replaced(place, message, text, Level::of(op)))
}

/// Whether a use of `op` in place of `expr` needs no parentheses.
fn is_apart(facts: &Facts<'_>, expr: ExprId, op: BinaryOp) -> bool {
    let is_beside = facts.parent(expr).is_some_and(|parent| {
        matches!(facts.kind(parent), ExprKind::Binary { op, .. } if Level::of(op) != Level::Comparison)
    });
    Level::of(op) >= facts.needed(expr) && !(is_shift(op) && is_beside)
}

/// `west.neg()` is `-west`.
fn negated(facts: &Facts<'_>, expr: ExprId, receiver: ExprId, message: String) -> Option<Finding> {
    let is_alone = facts.needed(expr) == Level::Whole
        && operator(facts, receiver).is_none()
        && !begins_line(facts, expr);
    let text = format!("-{}", facts.text(receiver));
    is_alone.then(|| facts.replaced(expr, message, text, Level::Prefix))
}

/// Whether `op` has operands of these types: of one type, but for the count of
/// a shift.
fn takes(facts: &Facts<'_>, op: BinaryOp, left: Ty, right: Ty) -> bool {
    if is_shift(op) {
        facts.is_integer(left) && Facts::is_named(right, facts.checked.context.prelude.nat)
    } else {
        left == right
    }
}

const fn is_shift(op: BinaryOp) -> bool {
    matches!(op, BinaryOp::ShiftLeft | BinaryOp::ShiftRight)
}

/// Whether `operand` can stand beside `op` without parentheses, once a method
/// that it calls is an operator too.
fn fits(facts: &Facts<'_>, op: BinaryOp, operand: ExprId) -> bool {
    let written = match facts.kind(operand) {
        ExprKind::Binary { op, .. } => Some(op),
        _ => None,
    };
    let Some(inner) = written.or_else(|| operator(facts, operand)) else {
        return facts.level(operand) >= Level::Prefix
            || (!is_shift(op) && facts.level(operand) > Level::of(op));
    };
    if is_shift(op) || is_shift(inner) {
        return Level::of(op) == Level::Comparison && is_shift(inner);
    }
    let is_product = |op| {
        matches!(
            op,
            BinaryOp::Multiply | BinaryOp::Divide | BinaryOp::Remainder
        )
    };
    Level::of(inner) > Level::of(op)
        || (matches!(op, BinaryOp::Add | BinaryOp::Subtract)
            && written.is_some()
            && is_product(inner))
}

/// The operator whose method `expr` calls.
fn operator(facts: &Facts<'_>, expr: ExprId) -> Option<BinaryOp> {
    let name = call(facts, expr)?.name.text(facts.source);
    let &(.., op) = METHODS.iter().find(|(method, ..)| *method == name)?;
    Some(op)
}

/// Whether a block's line begins with `expr`, where a `-` would go on with the
/// line before.
fn begins_line(facts: &Facts<'_>, expr: ExprId) -> bool {
    let is_line = facts
        .parent(expr)
        .is_some_and(|parent| matches!(facts.kind(parent), ExprKind::Block(_)));
    is_line && facts.before(facts.span(expr)).trim().is_empty()
}
