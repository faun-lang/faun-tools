use faun_frontend::ast::{ExprId, ExprKind, Span, StringPart};

use super::Finding;
use super::library::call;
use crate::Edit;
use crate::facts::Facts;

/// `host.print!("a\n")` is `host.println!("a")`.
pub(super) fn printed_newline(facts: &Facts<'_>, expr: ExprId) -> Option<Finding> {
    let print = call(facts, expr)?;
    let [text] = facts.tree()[print.arguments] else {
        return None;
    };
    let ExprKind::String(parts) = facts.kind(text) else {
        return None;
    };
    let function = facts.callee(expr)?;
    let (_, "print!") = facts.standard(function)?.split_once('.')? else {
        return None;
    };
    let Some(StringPart::Text(last)) = facts.tree()[parts].last() else {
        return None;
    };
    if !is_line(facts.text(text), last.text(facts.source))
        || !facts.has_beside(function, "println!")
        || facts.is_inside(expr, "println!")
    {
        return None;
    }
    let end = facts.span(text).end - 1;
    Some(Finding {
        span: print.name.0,
        message: "this `print!` ends the line itself".to_owned(),
        help: "call `println!`, without the `\\n`".to_owned(),
        fix: Some(vec![
            Edit {
                span: print.name.0,
                text: "println!".to_owned(),
            },
            Edit {
                span: Span {
                    start: end - 2,
                    end,
                },
                text: String::new(),
            },
        ]),
    })
}

/// Whether the string `written`, which ends with the text `last`, is one line
/// with its end. Text of more lines reads as it will look, and an escaped
/// backslash before an `n` is no line break.
fn is_line(written: &str, last: &str) -> bool {
    written.matches("\\n").count() == 1
        && !written.contains('\n')
        && written != "\"\\n\""
        && last.ends_with("\\n")
        && !last.ends_with("\\\\n")
}
