use faun_frontend::ast::{ExprId, ExprKind, Span, Statement, UnaryOp};

use super::Finding;
use super::clauses::names_within;
use crate::Edit;
use crate::facts::{Facts, Level};

/// `else (if a then b else c)` is a further `if`, and a body that is one `if`
/// needs no parentheses.
pub(super) fn block_of_one_if(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::Paren(inner) = facts.kind(expr) else {
        return None;
    };
    let is_operand = facts.needed(expr) != Level::Whole;
    if is_operand || !matches!(facts.kind(inner), ExprKind::If { .. }) {
        return None;
    }
    let span = facts.span(expr);
    let head = facts.source_before(span).trim_end();
    let word = ["else", "->", "=", "then"]
        .into_iter()
        .find(|word| head.ends_with(word))?;
    if (word == "then" && !is_arm(facts, expr)) || (word != "=" && asks_effect(facts, inner)) {
        return None;
    }
    let begin = head.len() - word.len();
    let block = facts.text(inner);
    let is_broken = facts.before(facts.span(inner)).trim().is_empty();
    let (start, text) = match word {
        "else" => after_else(facts, inner, begin),
        "->" | "then" if is_broken => {
            let line = facts.before(facts.span(inner));
            let start = head[..begin].trim_end().len();
            (start, format!("\n{}{block}", indent(line)))
        }
        "->" | "=" => (facts.source_before(span).len(), block.to_owned()),
        _ => (begin, block.to_owned()),
    };
    let help = match word {
        "else" => "write its conditions after the others: they are tried in order",
        _ => "remove them",
    };
    let whole = Span::new(start, start).through(span);
    Some(Finding {
        span,
        message: "these parentheses hold only an `if`".to_owned(),
        help: help.to_owned(),
        fix: Some(vec![Edit { span: whole, text }]),
    })
}

/// Where the lines of `inner` go in place of the `else` at `begin`, and the
/// lines.
fn after_else(facts: &Facts<'_>, inner: ExprId, begin: usize) -> (usize, String) {
    let depth = indent(facts.before(facts.span(inner))).len();
    let line = facts.before(Span::new(begin, begin));
    let margin = indent(line).len();
    let block = |margin| dedented(facts.text(inner), depth.saturating_sub(margin));
    if line.trim().is_empty() {
        return (begin, block(margin));
    }
    let starts_if = line.trim_start().starts_with("if ");
    let margin = if starts_if { margin } else { margin + 2 };
    let start = facts.source[..begin].trim_end().len();
    (start, format!("\n{}{}", " ".repeat(margin), block(margin)))
}

fn indent(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// `if bad then Error(E) else ( … )`, the last line of a body, is
/// `if bad return Error(E)` and the block's lines after it.
pub(super) fn early_return(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::If { condition, yes, no } = facts.kind(expr) else {
        return None;
    };
    let line = facts.before(facts.span(expr));
    let ends_body = facts.parent(expr).is_some_and(|parent| {
        matches!(facts.kind(parent), ExprKind::Block(_)) && facts.returns(parent)
    });
    if !ends_body || !line.trim().is_empty() {
        return None;
    }
    let (mut written, block) = if is_error(facts, no) {
        let text = facts.text(condition);
        let line = format!("{text} else return {}", facts.text(no));
        (vec![line], yes)
    } else {
        returned_errors(facts, expr)?
    };
    written.push(lines_of(facts, block, line.len())?);
    let text = written.join(&format!("\n{line}"));
    if text.starts_with(['-', '=']) {
        return None;
    }
    let span = facts.span(expr);
    Some(Finding {
        span,
        message: "this `if` returns an `Error` or runs a block".to_owned(),
        help: "return the `Error` early, on a line of its own".to_owned(),
        fix: Some(vec![Edit { span, text }]),
    })
}

/// `if !test return value` is `test else return value`.
pub(super) fn negated_return(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let ExprKind::Unary(UnaryOp::Not, negated) = facts.kind(expr) else {
        return None;
    };
    let (line, returned) = returned_if(facts, expr)?;
    let test = facts.tree().bare(negated);
    // What a test binds would be in scope for the lines after it, and a
    // comparison has an opposite.
    let mut bound = Vec::new();
    names_within(facts, test, &mut bound);
    let is_other = !bound.is_empty()
        || matches!(facts.kind(test), ExprKind::Binary { op, .. } if Level::of(op) != Level::Connective)
        || facts.text(test).contains('\n')
        || facts.text(test).starts_with(['-', '=']);
    if is_other {
        return None;
    }
    let (test, returned) = (facts.text(test), facts.text(returned));
    let returned = if returned.contains('\n') {
        "return …"
    } else {
        returned
    };
    let whole = Span {
        start: line.start,
        end: facts.span(expr).end,
    };
    Some(Finding {
        span: facts.span(expr),
        message: "this early return negates its test".to_owned(),
        help: format!("write `{test} else {returned}`"),
        fix: Some(vec![Edit {
            span: whole,
            text: format!("{test} else"),
        }]),
    })
}

/// Where the line `if condition return value` is, and what it returns.
fn returned_if(facts: &Facts<'_>, test: ExprId) -> Option<(Span, ExprId)> {
    let ExprKind::Block(lines) = facts.kind(facts.parent(test)?) else {
        return None;
    };
    facts.tree()[lines].iter().find_map(|line| match *line {
        Statement::If {
            span,
            condition,
            early_return,
        } if condition == test => Some((span, early_return)),
        _ => None,
    })
}

/// The lines that return each `Error` of a choice between them and a block,
/// and that block.
fn returned_errors(facts: &Facts<'_>, mut choice: ExprId) -> Option<(Vec<String>, ExprId)> {
    let mut lines = Vec::new();
    while let ExprKind::If { condition, yes, no } = facts.kind(choice) {
        if !is_error(facts, yes) {
            return None;
        }
        lines.push(format!(
            "if {} return {}",
            facts.text(condition),
            facts.text(yes)
        ));
        choice = no;
    }
    Some((lines, choice))
}

fn is_error(facts: &Facts<'_>, expr: ExprId) -> bool {
    matches!(facts.kind(expr), ExprKind::Call(head, _) if facts.is_name(head, "Error"))
}

/// The lines of a block that binds a name, moved to `indent`.
fn lines_of(facts: &Facts<'_>, block: ExprId, indent: usize) -> Option<String> {
    let ExprKind::Block(lines) = facts.kind(block) else {
        return None;
    };
    let binds = facts.tree()[lines]
        .iter()
        .any(|line| matches!(line, Statement::Binding { .. }));
    let text = facts.text(block).strip_prefix('(')?.strip_suffix(')')?;
    let text = text.trim_start_matches(' ').strip_prefix('\n')?.trim_end();
    let depth = text.len() - text.trim_start().len();
    binds.then(|| dedented(text.trim_start(), depth.saturating_sub(indent)))
}

/// Whether a condition of `choice` performs an effect, which a guard cannot.
fn asks_effect(facts: &Facts<'_>, choice: ExprId) -> bool {
    match facts.kind(choice) {
        ExprKind::If { condition, no, .. } => facts.has_effect(condition) || asks_effect(facts, no),
        _ => false,
    }
}

/// Whether `expr` is what an arm without a condition returns.
fn is_arm(facts: &Facts<'_>, expr: ExprId) -> bool {
    let Some(ExprKind::Match(_, arms)) = facts.parent(expr).map(|parent| facts.kind(parent)) else {
        return false;
    };
    facts.tree()[arms]
        .iter()
        .any(|arm| arm.results.otherwise == Some(expr) && arm.results.guarded.is_empty())
}

/// `text` with each line after the first moved `columns` to the left.
pub(super) fn dedented(text: &str, columns: usize) -> String {
    let spaces = " ".repeat(columns);
    let mut lines = text.split('\n');
    let mut moved = lines.next().unwrap_or_default().to_owned();
    for line in lines {
        moved.push('\n');
        moved.push_str(
            line.strip_prefix(&spaces)
                .unwrap_or_else(|| line.trim_start()),
        );
    }
    moved
}
