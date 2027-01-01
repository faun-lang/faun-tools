use faun_frontend::ast::{
    BinaryOp, ExprId, ExprKind, Guarded, Name, Pattern, PatternId, Span, UnaryOp,
};
use faun_frontend::check::View;

use super::Finding;
use super::clauses::{Case, mentions, names, pattern_text};
use crate::Edit;
use crate::facts::Facts;

/// `f(b, d) if d == 0 then b` is `f(b, 0) -> b`.
pub(super) fn literal_guard(facts: &Facts<'_>, case: &Case) -> Option<Finding> {
    let tree = facts.tree();
    let (&[guarded], None) = (&tree[case.results.guarded], case.results.otherwise) else {
        return None;
    };
    let guard = tested(facts, guarded.condition)?;
    let word = guard.name.text(facts.source);
    let patterns = case.patterns(facts);
    let written = |pattern: PatternId| tree[pattern].span().text(facts.source);
    let bindings: usize = patterns
        .iter()
        .map(|&pattern| mentions(written(pattern), word))
        .sum();
    let is_bound_twice = guard.binds.iter().any(|name| {
        patterns
            .iter()
            .any(|&other| mentions(written(other), name) > 0)
    });
    if bindings != 1 || is_bound_twice || mentions(facts.text(guarded.result), word) > 0 {
        return None;
    }
    let place = patterns
        .iter()
        .find_map(|&pattern| place(facts, pattern, word))?;
    let field = if place.is_field {
        format!("{word}: ")
    } else {
        String::new()
    };
    let mut edits = vec![Edit {
        span: place.span,
        text: format!("{field}{}", guard.pattern),
    }];
    edits.extend(without_guard(facts, case, guarded)?);
    Some(Finding {
        span: facts.span(guarded.condition),
        message: format!("this guard only tests what `{word}` is"),
        help: format!("write `{}` in the place of `{word}`", guard.pattern),
        fix: Some(edits),
    })
}

/// What removes a case's only guard: an arm keeps its `then`, which is a
/// clause's `->`.
fn without_guard(facts: &Facts<'_>, case: &Case, guarded: Guarded) -> Option<Vec<Edit>> {
    let last = facts.tree()[*case.patterns(facts).last()?].span();
    let condition = facts.span(guarded.condition);
    let end = |start: Span, text: &str, word: &str| {
        let at = u32::try_from(text.find(word)? + word.len()).ok()?;
        Some(start.end + at)
    };
    let start = if case.is_clause() {
        end(last, between(facts, last, condition), ")")?
    } else {
        last.end
    };
    let mut edits = vec![Edit {
        span: Span {
            start,
            end: condition.end,
        },
        text: String::new(),
    }];
    if case.is_clause() {
        let between = between(facts, condition, facts.span(guarded.result));
        let end = end(condition, between, "then")?;
        edits.push(Edit {
            span: Span {
                start: end - 4,
                end,
            },
            text: "->".to_owned(),
        });
    }
    Some(edits)
}

/// A guard that tests one name, and the pattern that says the same.
pub(super) struct Guard<'a> {
    pub(super) name: Name,
    pub(super) pattern: &'a str,
    /// The names the pattern binds.
    binds: Vec<&'a str>,
}

fn tested<'a>(facts: &Facts<'a>, condition: ExprId) -> Option<Guard<'a>> {
    match facts.bare(condition) {
        ExprKind::Is(value, pattern) => {
            let ExprKind::Name(name) = facts.bare(value) else {
                return None;
            };
            let text = pattern_text(facts, pattern);
            // `==other` needs `other` bound before it.
            (!text.contains("==") && !text.contains('\n')).then(|| Guard {
                name,
                pattern: text,
                binds: names(facts, pattern),
            })
        }
        _ => literal(facts, condition),
    }
}

/// The literal in `name == 0`, or the one that `name.is_empty()` tests for.
pub(super) fn literal<'a>(facts: &Facts<'a>, condition: ExprId) -> Option<Guard<'a>> {
    let condition = facts.tree().bare(condition);
    let (value, pattern) = match facts.kind(condition) {
        ExprKind::Binary {
            op: BinaryOp::Equal,
            left,
            right,
        } if is_literal(facts, right) && has_literal_patterns(facts, left) => {
            (left, facts.text(right))
        }
        ExprKind::Method { receiver, .. } => match facts.called(condition)? {
            "List.is_empty" => (receiver, "[]"),
            "Str.is_empty" => (receiver, "\"\""),
            _ => return None,
        },
        _ => return None,
    };
    let ExprKind::Name(name) = facts.bare(value) else {
        return None;
    };
    Some(Guard {
        name,
        pattern,
        binds: Vec::new(),
    })
}

fn is_literal(facts: &Facts<'_>, expr: ExprId) -> bool {
    match facts.kind(expr) {
        ExprKind::Number(_) | ExprKind::String(_) => facts.is_constant(expr),
        ExprKind::Unary(UnaryOp::Negate, inner) => matches!(facts.kind(inner), ExprKind::Number(_)),
        _ => false,
    }
}

/// Whether a literal pattern of `value`'s type matches what `==` finds equal.
fn has_literal_patterns(facts: &Facts<'_>, value: ExprId) -> bool {
    facts.ty(value).is_some_and(|ty| {
        facts.is_integer(ty)
            || matches!(ty.view(), View::Named(name, _) if facts.standard(name) == Some("Str"))
    })
}

struct Place {
    span: Span,
    /// Whether it is a field's name too, as in `{x}`.
    is_field: bool,
}

/// Where `pattern` binds `word` as a name that a pattern can stand for.
fn place(facts: &Facts<'_>, pattern: PatternId, word: &str) -> Option<Place> {
    let tree = facts.tree();
    let inside = |parts: &[PatternId]| parts.iter().find_map(|&part| place(facts, part, word));
    match tree[pattern] {
        Pattern::Bind(name) => (name.text(facts.source) == word).then_some(Place {
            span: name.0,
            is_field: false,
        }),
        Pattern::Constructor { fields: parts, .. }
        | Pattern::Tuple { members: parts, .. }
        | Pattern::List {
            elements: parts, ..
        }
        | Pattern::Ending { last: parts, .. } => inside(&tree[parts]),
        Pattern::Record { fields, .. } => tree[fields].iter().find_map(|field| {
            let place = place(facts, field.pattern, word)?;
            Some(Place {
                is_field: place.is_field || place.span == field.name.0,
                ..place
            })
        }),
        Pattern::As { pattern, .. } | Pattern::Paren { pattern, .. } => place(facts, pattern, word),
        _ => None,
    }
}

fn between<'a>(facts: &Facts<'a>, first: Span, second: Span) -> &'a str {
    Span {
        start: first.end,
        end: second.start,
    }
    .text(facts.source)
}
