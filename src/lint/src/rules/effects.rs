use faun_frontend::ast::{ExprId, ExprKind, Pattern, PatternId, Span, Statement};
use faun_frontend::check::View;

use super::Finding;
use crate::Edit;
use crate::facts::{COLUMNS, Facts, Level};

/// `r = read!(path)` and then `r is …` are `read!(path) is …`.
pub(super) fn named_effect(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let (pattern, after) = bound(facts, expr)?;
    let Pattern::Bind(name) = facts.tree()[pattern] else {
        return None;
    };
    if facts.level(expr) != Level::Postfix || !facts.has_effect(expr) {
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

/// Whether the line of `read` has room for `call` in its place.
fn fits(facts: &Facts<'_>, call: ExprId, read: ExprId) -> bool {
    let joined = facts.text(call);
    let (before, after) = facts.line(facts.span(read));
    let columns = [before, joined, after].map(|part| part.chars().count());
    !joined.contains('\n') && columns.iter().sum::<usize>() <= COLUMNS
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
