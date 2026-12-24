//! Numbers made in more steps than they need.

use faun_frontend::ast::{ExprId, ExprKind};
use faun_frontend::check::View;
use faun_frontend::typed::ExprKind as TypedKind;

use super::Finding;
use super::chains::chain;
use super::library::{Call, call};
use crate::Edit;
use crate::facts::{Facts, Level};

/// `if test then 1 else 0` is `test.to_nat()`.
pub(super) fn boolean_number(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let (test, one, zero) = match facts.kind(expr) {
        ExprKind::If { condition, yes, no } => (condition, yes, no),
        ExprKind::Method {
            receiver,
            arguments,
            ..
        } if facts.called(expr) == Some("Bool.select") && !facts.begins_section(receiver) => {
            let [one, zero] = facts.tree()[arguments] else {
                return None;
            };
            (receiver, one, zero)
        }
        _ => return None,
    };
    let method = match named(facts, expr)? {
        "Nat" => "to_nat",
        "Int" => "to_int",
        // An exit status is a `U8`.
        _ => return None,
    };
    if (facts.text(one), facts.text(zero)) != ("1", "0")
        || facts.text(test).contains('\n')
        || is_last_of_several(facts, expr)
        || is_counted(facts, expr)
    {
        return None;
    }
    let number = format!("{}.{method}()", facts.at_least(test, Level::Postfix));
    let message = "this choice is a `Bool` as a number".to_owned();
    Some(facts.replaced(expr, message, number, Level::Postfix))
}

/// Whether `expr` ends a choice of more than two.
fn is_last_of_several(facts: &Facts<'_>, expr: ExprId) -> bool {
    facts
        .parent(expr)
        .is_some_and(|parent| matches!(facts.kind(parent), ExprKind::If { no, .. } if no == expr))
}

/// Whether `expr` is in a `map` and a `sum` that one method replaces.
fn is_counted(facts: &Facts<'_>, expr: ExprId) -> bool {
    let sum = || {
        let change = facts.parent(expr)?;
        chain(facts, facts.parent(facts.parent(change)?)?)
    };
    sum().is_some()
}

/// The standard library's name for the type of `expr`.
fn named<'a>(facts: &Facts<'a>, expr: ExprId) -> Option<&'a str> {
    match facts.ty(expr)?.view() {
        View::Named(name, _) => facts.standard(name),
        _ => None,
    }
}

/// Finds a conversion that one with less between does.
pub(super) fn direct_conversion(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    passed(facts, expr)
        .or_else(|| twice_converted(facts, expr))
        .or_else(|| converted(facts, expr))
}

/// `bytes.map(U32.wrap)` is `bytes.map(U32.of_u8)`.
fn passed(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let (ExprKind::Member(_, name), TypedKind::Function(function)) =
        (facts.kind(expr), &facts.typed(expr)?.kind)
    else {
        return None;
    };
    let View::Function(&[from], _) = facts.ty(expr)?.view() else {
        return None;
    };
    let View::Named(from, _) = from.view() else {
        return None;
    };
    let (_, "wrap") = facts.standard(*function)?.split_once('.')? else {
        return None;
    };
    let text = exact(facts, expr, *function, facts.standard(from)?)?;
    Some(Finding {
        span: facts.span(expr),
        message: "this `wrap` has nothing to wrap".to_owned(),
        help: format!("pass `{text}`"),
        fix: Some(vec![Edit { span: name.0, text }]),
    })
}

/// `byte.to_nat().to_int()` is `byte.to_int()`.
fn twice_converted(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let outer = call(facts, expr)?;
    if facts.called(expr)? != "Nat.to_int" {
        return None;
    }
    through(facts, outer.receiver)?;
    let inner = call(facts, outer.receiver)?;
    Some(Finding {
        span: inner.name.0.through(facts.span(expr)),
        message: "this conversion goes through a `Nat`".to_owned(),
        help: "call only `to_int`".to_owned(),
        fix: Some(vec![Edit {
            span: inner.name.0.through(facts.span(expr)),
            text: "to_int()".to_owned(),
        }]),
    })
}

/// `Int.of_nat(byte.to_nat())` is `byte.to_int()`, and `U32.wrap(byte)` is
/// `U32.of_u8(byte)`.
fn converted(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let Call {
        receiver,
        arguments,
        ..
    } = call(facts, expr)?;
    let [argument] = facts.tree()[arguments] else {
        return None;
    };
    let function = facts.callee(expr).filter(|_| facts.is_type(receiver))?;
    let (to, method) = facts.standard(function)?.split_once('.')?;
    let ty = facts.text(receiver);
    let step = through(facts, argument);
    let (value, from) = match step {
        Some(step) => step,
        None if method == "wrap" => (argument, named(facts, argument)?),
        None => return None,
    };
    let text = facts.text(facts.tree().bare(value));
    let is_same = method == "wrap" && to == from;
    let message = match step {
        Some(_) if named(facts, argument)? == "Int" => "this conversion goes through an `Int`",
        Some(_) => "this conversion goes through a `Nat`",
        None if is_same => "this value has the type already",
        None => "this `wrap` has nothing to wrap",
    };
    let (text, level) = match method {
        _ if is_same => (text.to_owned(), facts.level(value)),
        "of_nat" if to == "Int" && !facts.is_inside(expr, "to_int") => {
            let value = facts.at_least(value, Level::Postfix);
            (format!("{value}.to_int()"), Level::Postfix)
        }
        "wrap" | "round_of_nat" | "round_of_int" => {
            let shorter = (method == "wrap" && step.is_some()).then(|| method.to_owned());
            let method = exact(facts, expr, function, from).or(shorter)?;
            (format!("{ty}.{method}({text})"), Level::Postfix)
        }
        _ => return None,
    };
    Some(facts.replaced(expr, message.to_owned(), text, level))
}

/// What `expr` converts to a `Nat` or an `Int`, and its type.
fn through<'a>(facts: &Facts<'a>, expr: ExprId) -> Option<(ExprId, &'a str)> {
    let (from, "to_nat" | "to_int") = facts.called(expr)?.split_once('.')? else {
        return None;
    };
    let value = call(facts, expr)?.receiver;
    Some((value, from))
}

/// The method beside `function` that converts from the type `from` and keeps
/// more of the value, where there is one.
fn exact(
    facts: &Facts<'_>,
    expr: ExprId,
    function: faun_frontend::Symbol,
    from: &str,
) -> Option<String> {
    let from = from.to_ascii_lowercase();
    ["of", "round_of"]
        .iter()
        .map(|way| format!("{way}_{from}"))
        .find(|method| facts.has_beside(function, method))
        .filter(|method| !facts.is_inside(expr, method))
}
