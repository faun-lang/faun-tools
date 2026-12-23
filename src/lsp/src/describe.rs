//! What is shown of a name: its signature or type, and the comment above it.

use faun_frontend::ModuleId;
use faun_frontend::check::{InferredScheme, View, written_scheme};
use faun_frontend::survey::DeclaredKind;
use faun_frontend::uses::Meaning;
use faun_frontend::{Symbol, modules::LoadedModule};
use faun_syntax::Span;

use crate::analysis::Analysis;
use crate::text::bounds;

/// How `meaning` is declared, or its inferred type. None for a field, whose
/// type depends on its record.
pub(crate) fn code(analysis: &Analysis, reader: ModuleId, meaning: Meaning) -> Option<String> {
    let survey = &analysis.survey;
    let symbols = &survey.context.symbols;
    match meaning {
        Meaning::Local(bound) => {
            let name = bound.text(survey.source(reader).text());
            let ty = analysis.local(reader, bound)?;
            Some(format!("{name} : {}", survey.types.written(ty, symbols)))
        }
        Meaning::Value(name) => {
            let declarations = analysis.declarations(meaning);
            let signature =
                (declarations.iter()).find(|declared| declared.at.kind == DeclaredKind::Signature);
            if let Some(signature) = signature {
                let source = survey.source(signature.module).text();
                return Some(signature.at.item.text(source).to_owned());
            }
            typed(analysis, name)
        }
        Meaning::Constructor(name) => typed(analysis, name),
        Meaning::Type(_) => {
            let declarations = analysis.declarations(meaning);
            let declared = declarations.first()?;
            let source = survey.source(declared.module).text();
            let written = declared.at.item.text(source);
            let is_open = declared.module == reader
                || has_public_constructors(survey.module(declared.module), meaning);
            Some(type_code(written, is_open))
        }
        Meaning::Module(id) => {
            let path = &survey.module(id).path;
            Some(format!("import {}", path.file_stem()?.to_string_lossy()))
        }
        Meaning::Field(_) => None,
    }
}

fn typed(analysis: &Analysis, name: Symbol) -> Option<String> {
    let scheme = scheme(analysis, name)?;
    Some(format!("{} : {scheme}", spelling(analysis, name)))
}

pub(crate) fn scheme(analysis: &Analysis, name: Symbol) -> Option<String> {
    let mut scheme: InferredScheme = analysis.survey.types.scheme(name)?;
    // A value is defined as a function of nothing.
    if let View::Function([], value) = scheme.ty.view() {
        scheme.ty = value;
    }
    Some(written_scheme(&scheme, &analysis.survey.context.symbols))
}

/// A method's name without its type's.
pub(crate) fn spelling(analysis: &Analysis, name: Symbol) -> &str {
    let spelling = analysis.survey.context.symbols.spelling(name);
    spelling.rsplit('.').next().unwrap_or(spelling)
}

fn has_public_constructors(module: &LoadedModule, meaning: Meaning) -> bool {
    let types = module.public.types.values();
    let mut own = types.filter(|binding| meaning == Meaning::Type(binding.canonical));
    own.any(|binding| binding.is_alias() || !binding.constructors.is_empty())
}

/// A type's declaration without its methods, or its name alone where its
/// representation is private.
fn type_code(written: &str, is_open: bool) -> String {
    let declaration = written.split(".(").next().unwrap_or(written);
    let shown = if is_open {
        declaration
    } else {
        declaration.split(" :").next().unwrap_or(declaration)
    };
    shown.trim_end().to_owned()
}

/// The comment above the first declaration of `meaning`, or at the top of a
/// module.
pub(crate) fn comment(analysis: &Analysis, meaning: Meaning) -> String {
    if let Meaning::Module(id) = meaning {
        return module_comment(analysis.survey.source(id).text());
    }
    let declarations = analysis.declarations(meaning);
    declarations.first().map_or_else(String::new, |declared| {
        comment_above(
            analysis.survey.source(declared.module).text(),
            declared.at.item,
        )
    })
}

fn comment_above(source: &str, item: Span) -> String {
    let (start, _) = bounds(item);
    let line = source[..start].rfind('\n').map_or(0, |at| at + 1);
    let above: Vec<&str> = source[..line].lines().collect();
    let is_comment = |line: &&&str| line.trim_start().starts_with('#');
    let length = above.iter().rev().take_while(is_comment).count();
    comment_text(&above[above.len() - length..])
}

/// A blank line separates a module's comment from its first item's.
fn module_comment(source: &str) -> String {
    let lines: Vec<&str> = source.lines().collect();
    let is_comment = |line: &&&str| line.trim_start().starts_with('#');
    let length = lines.iter().take_while(is_comment).count();
    if lines.get(length).is_none_or(|line| line.trim().is_empty()) {
        comment_text(&lines[..length])
    } else {
        String::new()
    }
}

fn comment_text(lines: &[&str]) -> String {
    let text: Vec<&str> = (lines.iter())
        .map(|line| {
            let line = line.trim_start().trim_start_matches('#');
            line.strip_prefix(' ').unwrap_or(line)
        })
        .collect();
    text.join("\n")
}
