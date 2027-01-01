//! Lists joined from elements that one list can write out.

use faun_frontend::ast::{ExprId, ExprKind};

use super::Finding;
use super::library::call;
use crate::facts::{Facts, Level};

/// `xs.concat([a, b])` and `xs.append(a).append(b)` are `[*xs, a, b]`, and
/// `[a, b].concat(xs)` is `[a, b, *xs]`.
pub(super) fn written_out(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let joined = joined(facts, expr)?;
    if is_part(facts, expr) || !is_clearer(facts, expr, &joined) {
        return None;
    }
    let Joined {
        front, list, back, ..
    } = joined;
    let rest = format!("*{}", facts.text(list));
    let elements = |elements: Vec<ExprId>| elements.into_iter().map(|each| facts.text(each));
    let parts: Vec<_> = elements(front)
        .map(str::to_owned)
        .chain([rest])
        .chain(elements(back).map(str::to_owned))
        .collect();
    if parts.iter().any(|part| part.contains('\n')) {
        return None;
    }
    let text = facts.laid_out(facts.span(expr), "[", &parts, "]");
    if text.lines().count() > facts.text(expr).lines().count() {
        return None;
    }
    let message = "this list can be written out".to_owned();
    Some(facts.replaced(expr, message, text, Level::Postfix))
}

/// Whether another call joins more to `expr`. A longer chain of joins reads well
/// as it is, and of several calls that add elements the last one is read.
fn is_part(facts: &Facts<'_>, expr: ExprId) -> bool {
    facts.parent(expr).is_some_and(|parent| {
        matches!(facts.kind(parent), ExprKind::Method { receiver, .. } if receiver == expr)
            && (facts.called(parent) == Some("List.concat") || added(facts, parent).is_some())
    })
}

fn is_clearer(facts: &Facts<'_>, expr: ExprId, joined: &Joined) -> bool {
    let may_leave = || {
        let leaves = |inner| {
            matches!(facts.kind(inner), ExprKind::Try(_))
                || facts.tree().is_effect_call(inner, facts.source)
        };
        facts.find(expr, &leaves).is_some()
    };
    let list = joined.list;
    (joined.has_literal || joined.calls > 1)
        // In a list, what `prepend` adds is evaluated before the rest.
        && !(joined.has_prepend && may_leave())
        && facts.called(list) != Some("List.concat")
        && !facts.begins_section(list)
        && facts.level(list) == Level::Postfix
        && !matches!(facts.bare(list), ExprKind::List(..))
}

/// A list, and the elements that calls add at its two ends.
struct Joined {
    front: Vec<ExprId>,
    list: ExprId,
    back: Vec<ExprId>,
    calls: usize,
    has_literal: bool,
    has_prepend: bool,
}

fn joined(facts: &Facts<'_>, expr: ExprId) -> Option<Joined> {
    let tree = facts.tree();
    let mut joined = Joined {
        front: Vec::new(),
        list: expr,
        back: Vec::new(),
        calls: 0,
        has_literal: false,
        has_prepend: false,
    };
    while let Some(added) = added(facts, joined.list) {
        match added {
            Added::Front(element) => {
                joined.front.push(element);
                joined.has_prepend = true;
            }
            Added::Back(element) => joined.back.insert(0, element),
            Added::Literal(elements) => {
                joined.back.splice(0..0, elements.iter().copied());
                // `append` adds one.
                joined.has_literal |= elements.len() > 1;
            }
        }
        joined.calls += 1;
        joined.list = call(facts, joined.list)?.receiver;
    }
    if facts.called(joined.list) == Some("List.concat") {
        let concat = call(facts, joined.list)?;
        let ([list], ExprKind::List(elements, None)) =
            (&tree[concat.arguments], facts.kind(concat.receiver))
        else {
            return None;
        };
        joined.front.extend(&tree[elements]);
        joined.has_literal |= !tree[elements].is_empty();
        joined.list = *list;
    }
    Some(joined)
}

enum Added<'a> {
    Front(ExprId),
    Back(ExprId),
    Literal(&'a [ExprId]),
}

/// What `expr`, one call, adds to the list it is called on.
fn added<'a>(facts: &Facts<'a>, expr: ExprId) -> Option<Added<'a>> {
    let tree = facts.tree();
    let [argument] = tree[call(facts, expr)?.arguments] else {
        return None;
    };
    match (facts.called(expr)?, facts.kind(argument)) {
        ("List.append", _) => Some(Added::Back(argument)),
        ("List.prepend", _) => Some(Added::Front(argument)),
        ("List.concat", ExprKind::List(elements, None)) => Some(Added::Literal(&tree[elements])),
        _ => None,
    }
}
