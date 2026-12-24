use faun_frontend::ast::{ExprId, ExprKind, Pattern, Span, Statement};
use faun_frontend::check::View;

use super::Finding;
use crate::Edit;
use crate::facts::{COLUMNS, Facts, Level};

/// `r = read!(path)` and then `r is …` are `read!(path) is …`.
pub(super) fn named_effect(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let block = facts.parent(expr)?;
    let ExprKind::Block(lines) = facts.kind(block) else {
        return None;
    };
    let lines = &tree[lines];
    let at = lines
        .iter()
        .position(|line| matches!(line, Statement::Binding { value, .. } if *value == expr))?;
    let Statement::Binding { pattern, .. } = lines[at] else {
        return None;
    };
    let Pattern::Bind(name) = tree[pattern] else {
        return None;
    };
    if facts.level(expr) != Level::Postfix || !facts.has_effect(expr) {
        return None;
    }
    let word = name.text(facts.source);
    let next = lines.get(at + 1)?;
    let read = head(facts, next).filter(|&read| facts.is_name(read, word))?;
    // A next line that binds the name again hides it from those after it.
    let hidden = matches!(next, Statement::Binding { pattern, .. }
        if matches!(tree[*pattern], Pattern::Bind(again) if again.text(facts.source) == word));
    let last = if hidden { next } else { lines.last()? };
    let end = facts.span(last.exprs().last()?);
    if count(facts.span(read).through(end).text(facts.source), word) != 1 {
        return None;
    }
    let gap = Span {
        start: facts.span(expr).end,
        end: facts.span(read).start,
    };
    let joined = facts.text(expr);
    let (before, after) = facts.line(facts.span(read));
    let columns = [before, joined, after].map(|part| part.chars().count());
    let between = gap.text(facts.source);
    let is_next = between.matches('\n').count() == 1 && !between.contains('#');
    if !is_next || joined.contains('\n') || columns.iter().sum::<usize>() > COLUMNS {
        return None;
    }
    let bound = tree[pattern].span().through(facts.span(expr));
    let margin = between.len() - between.trim_start().len();
    let line = facts.source_before(gap).len() + margin;
    Some(Finding {
        span: bound,
        message: format!("`{word}` is read once, where the next line begins"),
        help: "write the call there".to_owned(),
        fix: Some(vec![
            Edit {
                span: bound.through(Span::new(line, line)),
                text: String::new(),
            },
            Edit {
                span: facts.span(read),
                text: joined.to_owned(),
            },
        ]),
    })
}

/// `_ = check(x)?` is `check(x)?` where that is `{}`.
pub(super) fn ignored_unit(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let tree = facts.tree();
    let ExprKind::Block(lines) = facts.kind(facts.parent(expr)?) else {
        return None;
    };
    let ignored = tree[lines].iter().find_map(|line| match *line {
        Statement::Binding { pattern, value } if value == expr => Some(tree[pattern]),
        _ => None,
    })?;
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
