use faun_frontend::ast::{ExprId, ExprKind, Span};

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
