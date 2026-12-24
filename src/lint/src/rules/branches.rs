use faun_frontend::ast::{ExprId, ExprKind, Span, Statement};

use super::Finding;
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
    let is_broken = facts
        .text(expr)
        .trim_start_matches('(')
        .starts_with(['\n', '\r']);
    let block = facts.text(inner);
    let line = facts.before(facts.span(inner));
    let depth = line.len() - line.trim_start().len();
    let (start, text) = match word {
        "else" => {
            let line = facts.before(Span::new(begin, begin));
            let mut indent = line.len() - line.trim_start().len();
            if line.trim().is_empty() {
                (begin, dedented(block, depth.saturating_sub(indent)))
            } else {
                if !line.trim_start().starts_with("if ") {
                    indent += 2;
                }
                let block = dedented(block, depth.saturating_sub(indent));
                let start = head[..begin].trim_end().len();
                (start, format!("\n{}{block}", " ".repeat(indent)))
            }
        }
        "->" | "then" if is_broken => (
            head[..begin].trim_end().len(),
            format!("\n{}{block}", &line[..depth]),
        ),
        "->" | "=" => (facts.source_before(span).len(), block.to_owned()),
        _ => (begin, block.to_owned()),
    };
    let whole = Span::new(start, start).through(span);
    Some(Finding {
        span,
        message: "these parentheses hold only an `if`".to_owned(),
        help: if word == "else" {
            "write its conditions after the others: they are tried in order".to_owned()
        } else {
            "remove them".to_owned()
        },
        fix: Some(vec![Edit { span: whole, text }]),
    })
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
fn dedented(text: &str, columns: usize) -> String {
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
