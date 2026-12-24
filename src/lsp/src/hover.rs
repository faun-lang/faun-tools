//! What an editor shows of what is under the cursor.

use faun_frontend::ModuleId;
use faun_frontend::check::Ty;
use faun_frontend::uses::Use;
use faun_syntax::Span;
use serde_json::{Value, json};

use crate::analysis::{Analysis, Within};
use crate::describe;
use crate::workspace::Opened;

pub(crate) fn hover(opened: &Opened<'_>, offset: usize) -> Option<Value> {
    let Opened {
        analysis, module, ..
    } = *opened;
    let found = analysis.use_at(module, offset);
    let (span, code, comment) = match found {
        Some(Use { span, meaning }) => {
            let code = describe::code(analysis, module, meaning)
                .or_else(|| member_code(analysis, module, span))?;
            (span, code, describe::comment(analysis, meaning))
        }
        None => unnamed(analysis, module, offset)?,
    };
    let mut shown = format!("```faun\n{code}\n```");
    if !comment.is_empty() {
        shown.push_str("\n\n");
        shown.push_str(&comment);
    }
    let range = opened.range(Within { module, at: span })?;
    Some(json!({ "contents": { "kind": "markdown", "value": shown }, "range": range }))
}

fn member_code(analysis: &Analysis, module: ModuleId, span: Span) -> Option<String> {
    let name = span.text(analysis.survey.source(module).text());
    let ty = analysis.expression_at(module, span)?.ty;
    Some(format!("{name} : {}", written(analysis, ty)))
}

pub(crate) fn written(analysis: &Analysis, ty: Ty) -> String {
    let symbols = &analysis.survey.context.symbols;
    analysis.survey.types.written(ty, symbols)
}

/// A literal or an operator's result. An expression of several lines is under
/// too much that is not its own, such as comments.
fn unnamed(analysis: &Analysis, module: ModuleId, offset: usize) -> Option<(Span, String, String)> {
    let source = analysis.survey.source(module).text();
    let under = source.get(offset..)?.chars().next()?;
    if under.is_whitespace() {
        return None;
    }
    let at = Span::new(offset, offset + under.len_utf8());
    let typed = analysis.expression_at(module, at)?;
    let is_line = !typed.span.text(source).contains('\n');
    is_line.then(|| (typed.span, written(analysis, typed.ty), String::new()))
}
