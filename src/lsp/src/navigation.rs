//! Going from a name to what it means and back.

use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use faun_frontend::check::{Surveyed, Ty, View};
use faun_frontend::survey::DeclaredKind;
use faun_frontend::uses::{Meaning, Use};
use faun_frontend::{ModuleId, Symbol};
use faun_syntax::Span;
use faun_syntax::ast::{DataRepresentation, Item, Type};
use serde_json::Value;

use crate::analysis::{Analysis, Within};
use crate::brackets::is_in_name;
use crate::labels::Labels;
use crate::sharing::Target;
use crate::workspace::Workspace;

/// Where the name, field or tag at `offset` is declared.
pub(crate) fn definition(workspace: &mut Workspace, path: &Path, offset: usize) -> Option<Value> {
    let opened = workspace.opened(path)?;
    if let Some(found) = name_definition(opened.analysis, opened.module, offset) {
        return opened.location(found);
    }
    let (labels, found) = label(workspace, path, offset)?;
    let Within { module, at } = found.listed;
    let mut shown = workspace.label_locations(&labels, module, [at]);
    shown.pop()
}

/// Where the name at `offset` is declared.
fn name_definition(analysis: &Analysis, module: ModuleId, offset: usize) -> Option<Within<Span>> {
    let Use { span, meaning } = analysis.use_at(module, offset)?;
    match meaning {
        Meaning::Field(name) => field(analysis, analysis.receiver(module, span)?, name),
        _ => first_written(analysis, module, meaning),
    }
}

/// A field or tag that is under the cursor.
pub(crate) struct Labelled {
    pub(crate) at: Span,
    /// Where a type's declaration lists it.
    pub(crate) listed: Within<Span>,
}

/// The field or tag at `offset`, if a type's declaration lists it.
pub(crate) fn label(
    workspace: &mut Workspace,
    path: &Path,
    offset: usize,
) -> Option<(Rc<Labels>, Labelled)> {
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
    let (label, at) = labels.at(module, offset)?;
    let listed = labels.listed(label)?;
    Some((labels, Labelled { at, listed }))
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
