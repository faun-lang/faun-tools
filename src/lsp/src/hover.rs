//! What an editor shows of what is under the cursor.

use std::path::Path;

use faun_driver::memory::Tag;
use faun_frontend::ModuleId;
use faun_frontend::check::Ty;
use faun_frontend::survey::Typed;
use faun_frontend::uses::{Meaning, Use};
use faun_syntax::Span;
use faun_syntax::ast::{Item, MethodItem};
use serde_json::{Value, json};

use crate::analysis::{Analysis, Within};
use crate::describe;
use crate::memory::{Definition, Tags};
use crate::navigation;
use crate::text::bounds;
use crate::workspace::{Opened, Workspace};

/// The signature or type of what is at `offset`, its memory tags and the
/// comment above it. `tags` are of the text as it is now.
pub(crate) fn hover(
    workspace: &mut Workspace,
    path: &Path,
    offset: usize,
    tags: Option<&Tags>,
) -> Option<Value> {
    let opened = workspace.opened(path)?;
    if let Some(shown) = name(&opened, offset, tags) {
        return Some(shown);
    }
    if let Some((labels, found)) = navigation::label(workspace, path, offset) {
        let code = labels.written(found.listed)?;
        return shown(&workspace.opened(path)?, found.at, &code, [None, None]);
    }
    unnamed(&workspace.opened(path)?, offset, tags)
}

/// What a hover shows of the code at `at`, over any more there is to say.
fn shown(opened: &Opened<'_>, at: Span, code: &str, more: [Option<String>; 2]) -> Option<Value> {
    let mut parts = vec![format!("```faun\n{code}\n```")];
    let more = more.into_iter().flatten();
    parts.extend(more.filter(|part| !part.is_empty()));
    let module = opened.module;
    let range = opened.range(Within { module, at })?;
    Some(json!({
        "contents": { "kind": "markdown", "value": parts.join("\n\n") },
        "range": range,
    }))
}

fn name(opened: &Opened<'_>, offset: usize, tags: Option<&Tags>) -> Option<Value> {
    let (analysis, module) = (opened.analysis, opened.module);
    let Use { span, meaning } = analysis.use_at(module, offset)?;
    let code = describe::code(analysis, module, meaning)
        .or_else(|| member_code(analysis, module, span))?;
    let at = Within { module, at: span };
    let memory = tags.and_then(|tags| memory(analysis, tags, at, Some(meaning)));
    let comment = describe::comment(analysis, meaning);
    shown(opened, span, &code, [memory, Some(comment)])
}

/// A literal or an operator's result. An expression of several lines is under
/// too much that is not its own, such as comments.
fn unnamed(opened: &Opened<'_>, offset: usize, tags: Option<&Tags>) -> Option<Value> {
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
    let at = Within { module, at: span };
    let memory = tags.and_then(|tags| memory(analysis, tags, at, None));
    shown(opened, span, &written(analysis, ty), [memory, None])
}

/// The memory tags of what is at `at`, which means `meaning` if it is a name.
fn memory(
    analysis: &Analysis,
    tags: &Tags,
    at: Within<Span>,
    meaning: Option<Meaning>,
) -> Option<String> {
    let survey = &analysis.survey;
    let file = |module| survey.source(module).name();
    let declared = meaning.map_or_else(Vec::new, |meaning| analysis.declarations(meaning));
    let mut declared = declared
        .iter()
        .map(|declared| (file(declared.module), declared.at.name));
    let is_declared = declared
        .clone()
        .any(|name| name == (file(at.module), at.at));
    let here = || {
        let source = survey.source(at.module).text();
        let found = tags.operation(file(at.module), at.at, source);
        found.filter(|_| !is_declared)
    };
    let shown = match meaning {
        Some(Meaning::Type(_)) => {
            // A type is kept alike in every program.
            return declared
                .find_map(|(file, name)| tags.ty(file, name))
                .map(row);
        }
        Some(Meaning::Local(bound)) => row(parameter(analysis, tags, at.module, bound)?),
        Some(Meaning::Value(_)) => {
            let definition = declared.find_map(|(file, name)| tags.definition(file, name));
            function(here(), definition)?
        }
        _ => operation(here()?),
    };
    if shown.is_empty() || !tags.is_library {
        return Some(shown);
    }
    let line = shown.find("  \n").or_else(|| shown.find('\n'));
    let (first, rest) = shown.split_at(line.unwrap_or(shown.len()));
    Some(format!("{first} {EXPECTATIONS}{rest}"))
}

/// What is said of the tags of a library, which its callers can make false.
const EXPECTATIONS: &str = "*in expectations*";

/// What a call does, and then what the function does at worst in any call, or
/// what the function does and how it takes and gives values.
fn function(here: Option<&[Tag]>, definition: Option<&Definition>) -> Option<String> {
    let Some(here) = here else {
        return Some(whole(definition?));
    };
    let mut shown = operation(here);
    let is_of_storage = |tag: &&Tag| !matches!(tag, Tag::Inlined | Tag::NoCode);
    let all = definition.map_or(&[][..], |definition| &definition.tags);
    let all: Vec<_> = all.iter().filter(is_of_storage).cloned().collect();
    if !all.is_empty() && all != here {
        // Two spaces break a line.
        shown = format!("{shown}  \n{ALL_CALLS} {}", row(&all));
    }
    Some(shown)
}

fn whole(definition: &Definition) -> String {
    let Definition {
        in_package,
        tags,
        parameters,
        result,
    } = definition;
    let mut shown = Vec::new();
    if !tags.is_empty() {
        let label = if *in_package { "" } else { ALL_CALLS };
        shown.push(format!("{label} {}", row(tags)).trim_start().to_owned());
    }
    let parameters = parameters.iter().map(|(name, tags)| (&**name, tags));
    let held = parameters.chain([("result", result)]);
    let held = held.filter(|(_, tags)| !tags.is_empty());
    shown.extend(held.map(|(name, tags)| format!("- {} {}", plain(name), row(tags))));
    shown.join("\n")
}

/// What is said of the tags of a function of another package, whose calls
/// can differ.
const ALL_CALLS: &str = "all calls";

fn operation(tags: &[Tag]) -> String {
    format!("here {}", row(tags))
}

fn row(tags: &[Tag]) -> String {
    let tags: Vec<_> = tags.iter().map(|tag| format!("`{tag}`")).collect();
    tags.join(" ")
}

/// Text that Markdown shows as it is.
fn plain(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for letter in text.chars() {
        if matches!(letter, '*' | '[' | '<' | '`' | '\\') {
            shown.push('\\');
        }
        shown.push(letter);
    }
    shown
}

/// The tags of the parameter that a clause binds at `bound`.
fn parameter<'a>(
    analysis: &Analysis,
    tags: &'a Tags,
    module: ModuleId,
    bound: Span,
) -> Option<&'a [Tag]> {
    let syntax = analysis.survey.syntax(module);
    let tree = &syntax.tree;
    let clauses = syntax.items.iter().flat_map(|item| match item {
        Item::Clause(clause) => vec![clause],
        Item::Data(data) => (tree[data.methods].iter())
            .filter_map(|item| match item {
                MethodItem::Clause(clause) => Some(clause),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    });
    let (name, at) = clauses.into_iter().find_map(|clause| {
        let mut patterns = tree[clause.patterns].iter();
        let at = patterns.position(|&pattern| tree[pattern].span() == bound)?;
        Some((clause.name.0, at))
    })?;
    let declared = analysis.declarations(analysis.use_at(module, bounds(name).0)?.meaning);
    let definition = declared.iter().find_map(|declared| {
        let file = analysis.survey.source(declared.module).name();
        tags.definition(file, declared.at.name)
    })?;
    let (_, tags) = definition.parameters.get(at)?;
    (!tags.is_empty()).then_some(tags)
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
