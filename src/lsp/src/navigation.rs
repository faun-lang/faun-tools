//! Hover, and going from a name to what it means and back.

use std::collections::BTreeMap;
use std::path::Path;

use faun_frontend::ModuleId;
use faun_frontend::check::{Surveyed, Ty, View};
use faun_frontend::survey::DeclaredKind;
use faun_frontend::uses::{Meaning, Use};
use faun_syntax::Span;
use serde_json::{Value, json};

use crate::analysis::{Analysis, Within};
use crate::describe;
use crate::sharing::{self, Named};
use crate::workspace::{Opened, Workspace};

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

/// Where `meaning` is written first: its signature, if it has one.
pub(crate) fn definition(
    analysis: &Analysis,
    module: ModuleId,
    meaning: Meaning,
) -> Option<Within<Span>> {
    match meaning {
        Meaning::Local(bound) => Some(Within { module, at: bound }),
        Meaning::Module(module) => Some(Within {
            module,
            at: Span::default(),
        }),
        _ => {
            let declarations = analysis.declarations(meaning);
            let signature =
                (declarations.iter()).find(|declared| declared.at.kind == DeclaredKind::Signature);
            let declared = signature.or_else(|| declarations.first())?;
            Some(Within {
                module: declared.module,
                at: declared.at.name,
            })
        }
    }
}

/// The type of what is at `offset`, or of a function's result.
pub(crate) fn type_definition(
    analysis: &Analysis,
    module: ModuleId,
    offset: usize,
) -> Option<Within<Span>> {
    let found = analysis.use_at(module, offset);
    let ty = match found {
        Some(Use {
            meaning: meaning @ Meaning::Type(_),
            ..
        }) => return definition(analysis, module, meaning),
        Some(Use {
            meaning: Meaning::Local(bound),
            ..
        }) => analysis.local(module, bound)?,
        Some(Use { span, meaning }) => match (analysis.expression_at(module, span), meaning) {
            (Some(typed), _) => typed.ty,
            (None, Meaning::Value(name)) => analysis.survey.types.scheme(name)?.ty,
            (None, _) => return None,
        },
        None => {
            analysis
                .expression_at(module, Span::new(offset, offset))?
                .ty
        }
    };
    let ty = match ty.view() {
        View::Function(_, result) => result,
        _ => ty,
    };
    definition(analysis, module, Meaning::Type(Surveyed::named(ty)?))
}

/// Every place that means what is at `offset`, in each package that can use it.
pub(crate) fn references(
    workspace: &mut Workspace,
    path: &Path,
    offset: usize,
    with_declarations: bool,
) -> Option<Value> {
    let named = Named::at(&workspace.opened(path)?, offset)?;
    let packages = sharing::packages(workspace, path, &named);
    // Packages share modules, and each says the same of those.
    let mut found = BTreeMap::new();
    for named in packages.into_iter().filter_map(|package| package.named) {
        let analysis = &named.analysis;
        for within in named.places(with_declarations) {
            let path = &analysis.survey.module(within.module).path;
            let place = found.entry((path.clone(), within.at));
            place.or_insert_with(|| workspace.location(analysis, within));
        }
    }
    Some(found.into_values().flatten().collect())
}
