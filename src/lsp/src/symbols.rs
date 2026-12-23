//! The outline of a file, the search over a package's names, and folding.

use faun_frontend::ModuleId;
use faun_frontend::survey::{Declared, DeclaredKind};
use faun_frontend::uses::Meaning;
use faun_syntax::ast::{Item, MethodItem};
use faun_syntax::{Span, parse_lenient};
use serde_json::{Value, json};

use crate::analysis::{Analysis, Within};
use crate::repair;
use crate::text::{Text, bounds};
use crate::workspace::{Opened, Workspace};

/// The protocol's number for each kind of symbol.
mod kind {
    pub(super) const METHOD: u8 = 6;
    pub(super) const FUNCTION: u8 = 12;
    pub(super) const CONSTANT: u8 = 14;
    pub(super) const CONSTRUCTOR: u8 = 22;
    pub(super) const TYPE: u8 = 23;
}

/// A definition's signature and clauses, as one.
struct Definition {
    first: Declared,
    end: u32,
    kind: u8,
}

fn definitions(declared: &[Declared]) -> Vec<Definition> {
    let mut found: Vec<Definition> = Vec::new();
    for &declared in declared {
        let kind = match (declared.kind, declared.owner) {
            (DeclaredKind::Type, _) => kind::TYPE,
            (DeclaredKind::Constructor, _) => kind::CONSTRUCTOR,
            (DeclaredKind::Value, None) => kind::CONSTANT,
            (_, Some(_)) => kind::METHOD,
            (_, None) => kind::FUNCTION,
        };
        let mut earlier = found.iter_mut().rev();
        match earlier.find(|earlier| earlier.first.meaning == declared.meaning) {
            Some(earlier) => {
                earlier.end = declared.item.end;
                earlier.kind = kind;
            }
            None => found.push(Definition {
                first: declared,
                end: declared.item.end,
                kind,
            }),
        }
    }
    found
}

pub(crate) fn document_symbols(opened: &Opened<'_>) -> Value {
    let Opened {
        analysis, module, ..
    } = *opened;
    let found = definitions(analysis.declared(module));
    let text = analysis.survey.source(module).text();
    let symbol = |definition: &Definition, children: Vec<Value>| {
        let Declared { name, item, .. } = definition.first;
        let end = definition.end;
        let whole = Span { end, ..item };
        Some(json!({
            "name": name.text(text),
            "kind": definition.kind,
            "range": opened.range(Within { module, at: whole })?,
            "selectionRange": opened.range(Within { module, at: name })?,
            "children": children,
        }))
    };
    let top = found.iter().filter(|found| found.first.owner.is_none());
    top.filter_map(|outer| {
        let children = found.iter().filter(|inner| {
            let owner = inner.first.owner.map(Meaning::Type);
            owner == Some(outer.first.meaning)
        });
        let children = children.filter_map(|inner| symbol(inner, Vec::new()));
        symbol(outer, children.collect())
    })
    .collect()
}

/// The names that contain the letters of `query` in order.
pub(crate) fn workspace_symbols(workspace: &mut Workspace, query: &str) -> Value {
    let mut found = Vec::new();
    workspace.refresh_all();
    for analysis in workspace.analyses() {
        for &module in &analysis.survey.context.package {
            found.extend(matching(workspace, analysis, module, query));
        }
    }
    // Two open packages can share a module.
    found.sort_by_cached_key(ToString::to_string);
    found.dedup();
    Value::Array(found)
}

fn matching(
    workspace: &Workspace,
    analysis: &Analysis,
    module: ModuleId,
    query: &str,
) -> Vec<Value> {
    let text = analysis.survey.source(module).text();
    let found = definitions(analysis.declared(module));
    let named = |found: &&Definition| is_match(found.first.name.text(text), query);
    let uri = workspace.uri_of(analysis, module);
    (found.iter().filter(named))
        .map(|found| {
            let owner = found.first.owner;
            let symbols = &analysis.survey.context.symbols;
            json!({
                "name": found.first.name.text(text),
                "kind": found.kind,
                "containerName": owner.map(|owner| symbols.spelling(owner)),
                "location": { "uri": uri, "range": analysis.text(module).range(found.first.name) },
            })
        })
        .collect()
}

fn is_match(name: &str, query: &str) -> bool {
    let mut letters = name.chars().flat_map(char::to_lowercase);
    let mut query = query.chars().flat_map(char::to_lowercase);
    query.all(|wanted| letters.any(|letter| letter == wanted))
}

/// The definitions, imports and comments of several lines.
pub(crate) fn folding(text: &Text) -> Value {
    let source = text.as_str();
    let (module, _) = parse_lenient(source);
    let mut spans = Vec::new();
    for item in &module.items {
        if !matches!(item, Item::Error(_)) {
            spans.push(repair::span(item));
        }
        if let Item::Data(data) = item {
            let methods = module.tree[data.methods].iter();
            spans.extend(methods.filter_map(|method| match method {
                MethodItem::Signature(signature) => Some(signature.span),
                MethodItem::Clause(clause) | MethodItem::Expect(clause) => Some(clause.span),
                MethodItem::Error(_) => None,
            }));
        }
    }
    let folds = spans.into_iter().filter_map(|span| {
        let (start, end) = bounds(span);
        let line = |offset| text.position(offset)["line"].as_u64();
        let (first, last) = (line(start)?, line(end)?);
        (first < last).then(|| json!({ "startLine": first, "endLine": last }))
    });
    folds.chain(comment_folds(source)).collect()
}

fn comment_folds(source: &str) -> Vec<Value> {
    let lines: Vec<&str> = source.lines().collect();
    let is_comment = |line: &str| line.trim_start().starts_with('#');
    let mut first = 0;
    let mut folds = Vec::new();
    for run in lines.chunk_by(|a, b| is_comment(a) == is_comment(b)) {
        if run.len() > 1 && is_comment(run[0]) {
            let last = first + run.len() - 1;
            folds.push(json!({ "startLine": first, "endLine": last, "kind": "comment" }));
        }
        first += run.len();
    }
    folds
}
