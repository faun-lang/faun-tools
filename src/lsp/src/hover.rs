//! What an editor shows of what is under the cursor.

use std::path::Path;

use faun_frontend::ModuleId;
use faun_frontend::check::Ty;
use faun_frontend::survey::Typed;
use faun_frontend::uses::Use;
use faun_syntax::Span;
use serde_json::{Value, json};

use crate::analysis::{Analysis, Within};
use crate::describe;
use crate::navigation;
use crate::workspace::{Opened, Workspace};

/// The signature or type of what is at `offset`, and the comment above it.
pub(crate) fn hover(workspace: &mut Workspace, path: &Path, offset: usize) -> Option<Value> {
    let opened = workspace.opened(path)?;
    if let Some(shown) = name(&opened, offset) {
        return Some(shown);
    }
    if let Some((labels, found)) = navigation::label(workspace, path, offset) {
        let code = labels.written(found.listed)?;
        return shown(&workspace.opened(path)?, found.at, &code, "");
    }
    unnamed(&workspace.opened(path)?, offset)
}

/// What a hover shows of the code at `at`, over any `comment`.
fn shown(opened: &Opened<'_>, at: Span, code: &str, comment: &str) -> Option<Value> {
    let mut value = format!("```faun\n{code}\n```");
    if !comment.is_empty() {
        value = format!("{value}\n\n{comment}");
    }
    let module = opened.module;
    let range = opened.range(Within { module, at })?;
    Some(json!({
        "contents": { "kind": "markdown", "value": value },
        "range": range,
    }))
}

fn name(opened: &Opened<'_>, offset: usize) -> Option<Value> {
    let (analysis, module) = (opened.analysis, opened.module);
    let Use { span, meaning } = analysis.use_at(module, offset)?;
    let code = describe::code(analysis, module, meaning)
        .or_else(|| member_code(analysis, module, span))?;
    let comment = describe::comment(analysis, meaning);
    shown(opened, span, &code, &comment)
}

/// A literal or an operator's result. An expression of several lines is under
/// too much that is not its own, such as comments.
fn unnamed(opened: &Opened<'_>, offset: usize) -> Option<Value> {
    let (analysis, module) = (opened.analysis, opened.module);
    let source = analysis.survey.source(module).text();
    let under = source.get(offset..)?.chars().next()?;
    if under.is_whitespace() {
        return None;
    }
    let at = Span::new(offset, offset + under.len_utf8());
    let Typed { span, ty } = analysis.expression_at(module, at)?;
    if span.text(source).contains('\n') {
        return None;
    }
    shown(opened, span, &written(analysis, ty), "")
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
