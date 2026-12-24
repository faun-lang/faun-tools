//! Hover, and going from a name to what it means and back.

use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use faun_frontend::check::{Surveyed, Ty, View};
use faun_frontend::survey::DeclaredKind;
use faun_frontend::uses::{Meaning, Use};
use faun_frontend::{ModuleId, Symbol};
use faun_syntax::Span;
use faun_syntax::ast::{DataRepresentation, Item, Type};
use serde_json::{Value, json};

use crate::analysis::{Analysis, Within};
use crate::brackets::is_in_name;
use crate::describe;
use crate::sharing::Target;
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

/// Where the name, field or tag at `offset` is declared.
pub(crate) fn definition(workspace: &mut Workspace, path: &Path, offset: usize) -> Option<Value> {
    let opened = workspace.opened(path)?;
    if let Some(found) = name_definition(opened.analysis, opened.module, offset) {
        return opened.location(found);
    }
    label_definition(workspace, path, offset)
}

/// Where the name at `offset` is declared.
fn name_definition(analysis: &Analysis, module: ModuleId, offset: usize) -> Option<Within<Span>> {
    let Use { span, meaning } = analysis.use_at(module, offset)?;
    match meaning {
        Meaning::Field(name) => field(analysis, analysis.receiver(module, span)?, name),
        _ => first_written(analysis, module, meaning),
    }
}

/// Where a type's declaration lists the field or tag at `offset`.
fn label_definition(workspace: &mut Workspace, path: &Path, offset: usize) -> Option<Value> {
    let opened = workspace.opened(path)?;
    let (analysis, module) = (Rc::clone(opened.analysis), opened.module);
    if let Some(found) = analysis.use_at(module, offset) {
        if !matches!(found.meaning, Meaning::Field(_)) {
            return None;
        }
    } else {
        let text = analysis.survey.source(module).text();
        let (before, after) = text.split_at_checked(offset)?;
        if !before.ends_with(is_in_name) && !after.starts_with(is_in_name) {
            return None;
        }
    }
    let labels = workspace.labels(path)?;
    let (label, _) = labels.at(module, offset)?;
    let Within { module, at } = labels.listed(label)?;
    let mut shown = workspace.label_locations(&labels, module, [at]);
    shown.pop()
}

/// Where the declared type `owner` lists its field `name`. The type of a plain
/// record is written wherever it is used, so its fields have no one place.
fn field(analysis: &Analysis, owner: Ty, name: Symbol) -> Option<Within<Span>> {
    let survey = &analysis.survey;
    let declarations = analysis.declarations(Meaning::Type(Surveyed::named(owner)?));
    let Within { module, at } = *declarations.first()?;
    let syntax = survey.syntax(module);
    let data = syntax.items.iter().find_map(|item| match item {
        Item::Data(data) if data.span == at.item => Some(data),
        _ => None,
    })?;
    let tree = &syntax.tree;
    let wrapped = match data.representation {
        DataRepresentation::Wrapper(wrapped) => wrapped,
        DataRepresentation::Sum(constructors) => match tree[constructors] {
            [only] => *tree[only.fields].first()?,
            _ => return None,
        },
    };
    let Type::Record { fields, .. } = tree[wrapped] else {
        return None;
    };
    let source = survey.source(module).text();
    let name = survey.context.symbols.text(name);
    let mut fields = tree[fields].iter();
    let field = fields.find(|field| field.name.text(source) == name)?;
    Some(Within {
        module,
        at: field.name.0,
    })
}

/// Where `meaning` is written first: its signature, if it has one.
fn first_written(analysis: &Analysis, module: ModuleId, meaning: Meaning) -> Option<Within<Span>> {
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
        }) => return first_written(analysis, module, meaning),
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
    first_written(analysis, module, Meaning::Type(Surveyed::named(ty)?))
}

/// Every place that means what is at `offset`, in each package that can use it.
pub(crate) fn references(
    workspace: &mut Workspace,
    path: &Path,
    offset: usize,
    with_declarations: bool,
) -> Option<Value> {
    let Target { names, label } = Target::at(workspace, path, offset)?;
    // Packages share modules, and each says the same of those.
    let mut found = BTreeMap::new();
    if let Some(label) = label {
        for labels in label.labels() {
            for module in labels.survey.modules() {
                let places = label.places.iter().filter(|(path, _)| *path == module.path);
                let places = places.filter(|&place| !found.contains_key(place));
                let places: Vec<_> = places.cloned().collect();
                if !places.is_empty() {
                    let spans = places.iter().map(|&(_, at)| at);
                    let shown = workspace.label_locations(labels, module.id, spans);
                    found.extend(places.into_iter().zip(shown.into_iter().map(Some)));
                }
            }
        }
    }
    let packages = names.into_iter().flatten();
    for named in packages.filter_map(|package| package.named) {
        let analysis = &named.analysis;
        for within in named.places(with_declarations) {
            let path = &analysis.survey.module(within.module).path;
            let place = found.entry((path.clone(), within.at));
            place.or_insert_with(|| workspace.location(analysis, within));
        }
    }
    Some(found.into_values().flatten().collect())
}
