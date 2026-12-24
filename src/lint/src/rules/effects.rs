use faun_frontend::ast::{ExprId, ExprKind, Pattern, PatternId, Span, Statement};
use faun_frontend::check::View;

use super::Finding;
use crate::Edit;
use crate::facts::{COLUMNS, Facts};

/// `r = read!(path)` and then `r is …` are `read!(path) is …`.
pub(super) fn named_effect(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let (pattern, after) = bound(facts, expr)?;
    let Pattern::Bind(name) = facts.tree()[pattern] else {
        return None;
    };
    // The name of what several calls give says more than they do.
    if !is_one_call(facts, expr) || !facts.has_effect(expr) {
        return None;
    }
    let word = name.text(facts.source);
    let read = only_read(facts, after, word)?;
    let gap = Span {
        start: facts.span(expr).end,
        end: facts.span(read).start,
    };
    let between = gap.text(facts.source);
    let is_next = between.matches('\n').count() == 1 && !between.contains('#');
    if !is_next || !fits(facts, expr, read) {
        return None;
    }
    let bound = facts.tree()[pattern].span().through(facts.span(expr));
    let margin = between.len() - between.trim_start().len();
    let line = facts.source_before(gap).len() + margin;
    let removed = Edit {
        span: bound.through(Span::new(line, line)),
        text: String::new(),
    };
    let moved = Edit {
        span: facts.span(read),
        text: facts.text(expr).to_owned(),
    };
    Some(Finding {
        span: bound,
        message: format!("`{word}` is read once, where the next line begins"),
        help: "write the call there".to_owned(),
        fix: Some(vec![removed, moved]),
    })
}

/// Whether `expr` calls a function, or a method of a name or of its field, and
/// no more than a `?` reads the result.
fn is_one_call(facts: &Facts<'_>, expr: ExprId) -> bool {
    let mut at = match facts.kind(expr) {
        ExprKind::Try(value) => return is_one_call(facts, value),
        ExprKind::Call(function, _) => function,
        ExprKind::Method { receiver, .. } => receiver,
        _ => return false,
    };
    while let ExprKind::Member(inner, _) = facts.kind(at) {
        at = inner;
    }
    matches!(facts.kind(at), ExprKind::Name(_))
}

/// The pattern that a line binds to `expr`, and the lines after it.
pub(super) fn bound<'a>(facts: &Facts<'a>, expr: ExprId) -> Option<(PatternId, &'a [Statement])> {
    let ExprKind::Block(lines) = facts.kind(facts.parent(expr)?) else {
        return None;
    };
    let lines = &facts.tree()[lines];
    lines.iter().enumerate().find_map(|(at, line)| match *line {
        Statement::Binding { pattern, value } if value == expr => Some((pattern, &lines[at + 1..])),
        _ => None,
    })
}

/// The one read of `word` in `lines`, where the first line begins with it.
fn only_read(facts: &Facts<'_>, lines: &[Statement], word: &str) -> Option<ExprId> {
    let next = lines.first()?;
    let read = head(facts, next).filter(|&read| facts.is_name(read, word))?;
    // A next line that binds the name again hides it from those after it.
    let hidden = matches!(next, Statement::Binding { pattern, .. }
        if matches!(facts.tree()[*pattern], Pattern::Bind(again) if again.text(facts.source) == word));
    let last = if hidden { next } else { lines.last()? };
    let end = facts.span(last.exprs().last()?);
    let rest = facts.span(read).through(end).text(facts.source);
    (count(rest, word) == 1).then_some(read)
}

/// Whether the line of `read` has room for `call` in its place, and all that
/// is called on `read` is on that line. A longer chain has a line for each call.
fn fits(facts: &Facts<'_>, call: ExprId, read: ExprId) -> bool {
    let (before, after) = facts.line(facts.span(read));
    let columns = [before, facts.text(call), after].map(|part| part.chars().count());
    let is_on_one_line = [call, chain(facts, read)]
        .iter()
        .all(|&part| !facts.text(part).contains('\n'));
    is_on_one_line && columns.iter().sum::<usize>() <= COLUMNS
}

/// The calls and fields that begin with `expr`.
fn chain(facts: &Facts<'_>, expr: ExprId) -> ExprId {
    let mut whole = expr;
    while let Some(parent) = facts.parent(whole) {
        match facts.kind(parent) {
            ExprKind::Method { receiver, .. } if receiver == whole => whole = parent,
            ExprKind::Member(..) | ExprKind::Try(_) => whole = parent,
            _ => break,
        }
    }
    whole
}

/// `_ = check(x)?` is `check(x)?` where that is `{}`.
pub(super) fn ignored_unit(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let ignored = tree[bound(facts, expr)?.0];
    let is_unit = matches!(facts.ty(expr)?.view(), View::Record([], None));
    if !matches!(ignored, Pattern::Wild(_)) || !is_unit || !tree.may_stand_alone(expr, facts.source)
    {
        return None;
    }
    let start = ignored.span().start;
    let end = facts.span(expr).start;
    Some(Finding {
        span: ignored.span().through(facts.span(expr)),
        message: "this line ignores a `{}`".to_owned(),
        help: "remove the `_ =`".to_owned(),
        fix: Some(vec![Edit {
            span: Span { start, end },
            text: String::new(),
        }]),
    })
}

/// What a line evaluates first.
fn head(facts: &Facts<'_>, line: &Statement) -> Option<ExprId> {
    let mut at = line.exprs().next()?;
    loop {
        at = match facts.kind(at) {
            ExprKind::Member(inner, _)
            | ExprKind::Try(inner)
            | ExprKind::Is(inner, _)
            | ExprKind::Match(inner, _)
            | ExprKind::Method {
                receiver: inner, ..
            }
            | ExprKind::Binary { left: inner, .. }
            | ExprKind::If {
                condition: inner, ..
            } => inner,
            ExprKind::Name(_) => return Some(at),
            _ => return None,
        }
    }
}

/// How many times `word` is written in `text`.
fn count(text: &str, word: &str) -> usize {
    text.split(|character: char| !character.is_ascii_alphanumeric() && character != '_')
        .filter(|other| *other == word)
        .count()
}
