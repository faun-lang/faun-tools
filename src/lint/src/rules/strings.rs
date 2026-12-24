use faun_frontend::ast::{ExprId, ExprKind, StringPart};

use super::Finding;
use super::callbacks::needless_lambda;
use super::needless::may_be_text;
use crate::facts::{COLUMNS, Facts, Level};

/// `name.concat(": ").concat(n.inspect())` is `"${name}: ${n}"`.
pub(super) fn interpolated_text(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let is_part = facts
        .parent(expr)
        .is_some_and(|parent| joined(facts, parent).is_some());
    // A section says `|name| name.concat("s")` in fewer words.
    let has_section = facts
        .parent(expr)
        .is_some_and(|parent| needless_lambda(facts, parent).is_some());
    if is_part || has_section {
        return None;
    }
    let (first, second) = joined(facts, expr)?;
    if facts.begins_section(first) {
        return None;
    }
    let mut parts = Vec::new();
    collect(facts, first, &mut parts);
    collect(facts, second, &mut parts);
    let is_literal = |part: &ExprId| matches!(facts.kind(*part), ExprKind::String(_));
    // Text joined to text is most likely laid out over lines.
    if parts.iter().all(|part| !is_literal(part))
        || parts.windows(2).any(|pair| pair.iter().all(is_literal))
    {
        return None;
    }
    let mut text = String::new();
    for part in parts {
        text.push_str(&written(facts, part)?);
    }
    let text = format!("\"{text}\"");
    let columns = facts.before(facts.span(expr)).chars().count() + text.chars().count();
    (columns <= COLUMNS).then(|| {
        let message = "these joins are one string with interpolations".to_owned();
        facts.replaced(expr, message, text, Level::Postfix)
    })
}

/// The two strings that `expr` joins.
fn joined(facts: &Facts<'_>, expr: ExprId) -> Option<(ExprId, ExprId)> {
    let ExprKind::Method {
        receiver,
        arguments,
        ..
    } = facts.kind(expr)
    else {
        return None;
    };
    let [other] = facts.tree()[arguments] else {
        return None;
    };
    (facts.called(expr) == Some("Str.concat")).then_some((receiver, other))
}

fn collect(facts: &Facts<'_>, expr: ExprId, parts: &mut Vec<ExprId>) {
    if let Some((first, second)) = joined(facts, expr) {
        collect(facts, first, parts);
        collect(facts, second, parts);
    } else {
        parts.push(expr);
    }
}

/// `part` as it is written in a string, or nothing where it cannot be.
fn written(facts: &Facts<'_>, part: ExprId) -> Option<String> {
    let text = facts.text(part);
    if let ExprKind::String(parts) = facts.kind(part) {
        let is_text = |part: &StringPart| matches!(part, StringPart::Text(_));
        if !facts.tree()[parts].iter().all(is_text) {
            return None;
        }
        return Some(text.strip_prefix('"')?.strip_suffix('"')?.to_owned());
    }
    let shown = facts.tree().bare(inspected(facts, part).unwrap_or(part));
    let text = facts.text(shown);
    // A string cannot be in an interpolation, and calls within calls are hard to read
    // there.
    let fits = !text.contains(['"', '{', '}', '\n', '#'])
        && facts.level(shown) != Level::Whole
        && depth(text) <= 1;
    fits.then(|| format!("${{{text}}}"))
}

/// The value that an interpolation would call `inspect` on itself.
fn inspected(facts: &Facts<'_>, expr: ExprId) -> Option<ExprId> {
    let ExprKind::Method { receiver, name, .. } = facts.kind(expr) else {
        return None;
    };
    let ty = facts.ty(receiver)?;
    (name.text(facts.source) == "inspect" && !may_be_text(facts, ty)).then_some(receiver)
}

/// How many parentheses are in one another.
fn depth(text: &str) -> usize {
    let mut open = 0;
    let mut most = 0;
    for byte in text.bytes() {
        match byte {
            b'(' => open += 1,
            b')' => open -= 1,
            _ => {}
        }
        most = most.max(open);
    }
    most
}
