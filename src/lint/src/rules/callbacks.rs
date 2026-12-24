use faun_frontend::ast::{ExprId, ExprKind, Pattern, PatternId, Span};
use faun_frontend::typed::ExprKind as TypedKind;

use super::Finding;
use crate::Edit;
use crate::facts::Facts;

/// `|x| f(x)` is `f`, and `|x| x.size()` is `.size()`.
pub(super) fn needless_lambda(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let ExprKind::Lambda(parameters, body) = facts.kind(expr) else {
        return None;
    };
    // A lambda bound to a name stays one.
    if !facts.is_argument(expr) {
        return None;
    }
    let names = names(facts, &tree[parameters])?;
    let (message, verb, text) = if let Some(function) = passed_on(facts, body, &names) {
        let same = match &facts.typed(body)?.kind {
            TypedKind::Call(head, _) => Some(head.ty) == facts.ty(expr),
            TypedKind::Construct(..) => true,
            _ => false,
        };
        if !same {
            return None;
        }
        let text = function.text(facts.source);
        (
            format!("this lambda only calls `{text}`"),
            "pass the function",
            text,
        )
    } else {
        let [only] = *names else { return None };
        let message = "this lambda only reads its argument".to_owned();
        (message, "write a section", section(facts, body, only)?)
    };
    let span = facts.span(expr);
    Some(Finding {
        span,
        message,
        help: format!("{verb}: `{text}`"),
        fix: Some(vec![Edit {
            span,
            text: text.to_owned(),
        }]),
    })
}

/// `body`, which reads `parameter`, as a function or a section to pass.
pub(super) fn passable<'a>(facts: &Facts<'a>, body: ExprId, parameter: &str) -> Option<&'a str> {
    if let Some(function) = passed_on(facts, body, &[parameter]) {
        return Some(function.text(facts.source));
    }
    section(facts, body, parameter)
}

/// What to pass for a function of `parameter` that returns `body`.
pub(super) fn lambda(facts: &Facts<'_>, parameter: PatternId, body: ExprId) -> String {
    let named = match facts.tree()[parameter] {
        Pattern::Bind(name) => passable(facts, body, name.text(facts.source)),
        _ => None,
    };
    let parameter = facts.tree()[parameter].span().text(facts.source);
    named.map_or_else(
        || format!("|{parameter}| {}", facts.text(body)),
        str::to_owned,
    )
}

/// The names of parameters that are nothing but names.
fn names<'a>(facts: &Facts<'a>, parameters: &[PatternId]) -> Option<Vec<&'a str>> {
    let name = |&parameter| match facts.tree()[parameter] {
        Pattern::Bind(name) => Some(name.text(facts.source)),
        _ => None,
    };
    parameters.iter().map(name).collect()
}

/// The function that `body` passes exactly `names` to, in order.
fn passed_on(facts: &Facts<'_>, body: ExprId, names: &[&str]) -> Option<Span> {
    let tree = facts.tree();
    let (function, arguments) = match facts.kind(body) {
        ExprKind::Call(head, arguments) => (facts.span(head), arguments),
        // A type's function, as in `Nat.add(a, b)`.
        ExprKind::Method {
            receiver,
            name,
            arguments,
        } if matches!(facts.kind(receiver), ExprKind::Name(ty) if ty.is_capitalised(facts.source)) => {
            (facts.span(receiver).through(name.0), arguments)
        }
        _ => return None,
    };
    let same = tree[arguments].len() == names.len()
        && tree[arguments]
            .iter()
            .zip(names)
            .all(|(&argument, name)| facts.is_name(argument, name));
    let is_plain = function.text(facts.source).split('.').all(|word| {
        !names.contains(&word)
            && word
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    });
    (same && is_plain).then_some(function)
}

fn section<'a>(facts: &Facts<'a>, body: ExprId, parameter: &str) -> Option<&'a str> {
    let root = section_root(facts, body, parameter)?;
    let text = facts.after(root, body).text(facts.source).trim_start();
    // A section with a lambda in it, over lines, or of what an operator says
    // reads worse.
    let reads_worse =
        facts.has_lambda(body) || facts.called(body) == Some("Bool.not") || text.contains('\n');
    (!reads_worse).then_some(text)
}

/// Where `body` is a chain of members read from `parameter`, and nothing
/// else reads it, where the parameter is read.
fn section_root(facts: &Facts<'_>, body: ExprId, parameter: &str) -> Option<ExprId> {
    let mut at = body;
    loop {
        at = match facts.kind(at) {
            ExprKind::Member(inner, _) => inner,
            ExprKind::Method {
                receiver,
                arguments,
                ..
            } => {
                let reads = |&argument: &ExprId| facts.reads(argument, parameter);
                if facts.tree()[arguments].iter().any(reads) {
                    return None;
                }
                receiver
            }
            ExprKind::Name(_) => {
                return (at != body && facts.is_name(at, parameter)).then_some(at);
            }
            _ => return None,
        };
    }
}
