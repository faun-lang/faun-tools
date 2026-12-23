//! What can be written at the cursor, and the signature of a call there.

use std::path::Path;

use faun_frontend::ModuleId;
use faun_frontend::check::{Ty, View};
use faun_frontend::modules::{Interface, LoadedModule};
use faun_frontend::survey::Typed as TypedExpression;
use faun_frontend::uses::Meaning;
use faun_syntax::Span;
use faun_syntax::ast::Item;
use serde_json::{Value, json};

use crate::analysis::Analysis;
use crate::navigation::written;
use crate::probe::{Probe, Typed, is_within};
use crate::text::{bounds, contains};
use crate::workspace::Workspace;
use crate::{describe, repair};

/// The protocol's number for each kind of item.
mod kind {
    pub(super) const METHOD: u8 = 2;
    pub(super) const FUNCTION: u8 = 3;
    pub(super) const FIELD: u8 = 5;
    pub(super) const VARIABLE: u8 = 6;
    pub(super) const MODULE: u8 = 9;
    pub(super) const CONSTRUCTOR: u8 = 20;
    pub(super) const TYPE: u8 = 22;
}

/// The last list sent. The comments of its items are found when the editor
/// requests them.
#[derive(Default)]
pub(crate) struct Offered {
    analysis: Option<Analysis>,
    meanings: Vec<Option<Meaning>>,
}

struct Offer {
    name: String,
    kind: u8,
    detail: Option<String>,
    meaning: Option<Meaning>,
}

/// The surroundings of a probe's name.
struct Around<'a> {
    analysis: &'a Analysis,
    module: ModuleId,
    name: Span,
}

impl Offered {
    pub(crate) fn complete(
        &mut self,
        workspace: &mut Workspace,
        path: &Path,
        cursor: usize,
    ) -> Option<Value> {
        let text = std::rc::Rc::clone(&workspace.documents.get(path)?.text);
        let typed = Typed::at(text.as_str(), cursor);
        let line = text.as_str()[..cursor].rsplit('\n').next()?;
        let (analysis, items) = if line.starts_with("import ") {
            let root = workspace.root_of(path);
            let opened = workspace.opened(path)?;
            return Some(listed(import_items(opened.analysis, &root, line), |_| {
                Value::Null
            }));
        } else {
            offered(workspace, path, typed)?
        };
        let range = text.range(Span::new(typed.start, cursor));
        self.meanings = items.iter().map(|item| item.meaning).collect();
        self.analysis = Some(analysis);
        Some(listed(items, |_| range.clone()))
    }

    /// Adds the comment of an item in the last list.
    pub(crate) fn resolve(&self, item: &Value) -> Value {
        let mut item = item.clone();
        let index = item["data"]
            .as_u64()
            .and_then(|at| usize::try_from(at).ok());
        let meaning = index.and_then(|at| *self.meanings.get(at)?);
        if let (Some(analysis), Some(meaning)) = (&self.analysis, meaning) {
            let comment = describe::comment(analysis, meaning);
            if !comment.is_empty() {
                item["documentation"] = json!({ "kind": "markdown", "value": comment });
            }
        }
        item
    }
}

fn listed(items: Vec<Offer>, range: impl Fn(&Offer) -> Value) -> Value {
    let written = |(index, item): (usize, Offer)| {
        let mut shown = json!({ "label": item.name, "kind": item.kind, "data": index });
        if let Some(detail) = &item.detail {
            shown["detail"] = json!(detail);
        }
        let range = range(&item);
        if !range.is_null() {
            shown["textEdit"] = json!({ "range": range, "newText": item.name });
        }
        shown
    };
    items.into_iter().enumerate().map(written).collect()
}

fn offered(
    workspace: &mut Workspace,
    path: &Path,
    typed: Typed<'_>,
) -> Option<(Analysis, Vec<Offer>)> {
    let Probe { text, name } = typed.probe()?;
    let (analysis, module) = workspace.survey_with(path, &text)?;
    let around = Around {
        analysis: &analysis,
        module,
        name,
    };
    let mut items = if typed.is_member() {
        around.members()
    } else {
        around.names()
    };
    items.retain(|item| item.name != name.text(&text));
    items.sort_by(|a, b| a.name.cmp(&b.name));
    items.dedup_by(|a, b| (&a.name, a.kind) == (&b.name, b.kind));
    Some((analysis, items))
}

impl Around<'_> {
    fn item(&self, name: &str, kind: u8, meaning: Meaning) -> Offer {
        let detail = match meaning {
            Meaning::Value(name) | Meaning::Constructor(name) => {
                describe::scheme(self.analysis, name)
            }
            Meaning::Local(bound) => {
                let ty = self.analysis.local(self.module, bound);
                ty.map(|ty| written(self.analysis, ty))
            }
            Meaning::Type(_) | Meaning::Module(_) | Meaning::Field(_) => None,
        };
        Offer {
            name: name.to_owned(),
            kind,
            detail,
            meaning: Some(meaning),
        }
    }

    fn members(&self) -> Vec<Offer> {
        let (start, _) = bounds(self.name);
        let base = self.analysis.use_at(self.module, start - 1);
        if let Some(Meaning::Type(name)) = base.map(|base| base.meaning) {
            return self.of_type(name);
        }
        let Some(receiver) = self.receiver() else {
            return Vec::new();
        };
        let symbols = &self.analysis.survey.context.symbols;
        let members = self.analysis.survey.types.members(receiver, self.module);
        (members.into_iter())
            .map(|member| {
                let name = symbols.spelling(member.name);
                member.method.map_or_else(
                    || Offer {
                        name: name.to_owned(),
                        kind: match member.ty.view() {
                            View::Function(..) => kind::METHOD,
                            _ => kind::FIELD,
                        },
                        detail: Some(written(self.analysis, member.ty)),
                        meaning: None,
                    },
                    |method| self.item(name, kind::METHOD, Meaning::Value(method)),
                )
            })
            .collect()
    }

    /// The type of what is before the `.`.
    fn receiver(&self) -> Option<Ty> {
        let whole = self.analysis.expression_at(self.module, self.name)?.span;
        let expressions = &self.analysis.survey.names(self.module)?.expressions;
        let before = |typed: &&TypedExpression| {
            contains(whole, typed.span) && typed.span.end < self.name.start
        };
        let receiver = expressions.iter().filter(before);
        let length = |typed: &&TypedExpression| typed.span.end - typed.span.start;
        Some(receiver.max_by_key(length)?.ty)
    }

    fn of_type(&self, name: faun_frontend::Symbol) -> Vec<Offer> {
        let survey = &self.analysis.survey;
        let scopes = [
            &survey.module(self.module).scope,
            &survey.module(survey.prelude).public,
        ];
        let mut bindings = scopes.iter().flat_map(|scope| scope.types.values());
        let Some(binding) = bindings.find(|binding| binding.canonical == name) else {
            return Vec::new();
        };
        let symbols = &survey.context.symbols;
        let methods = (binding.methods.iter()).map(|(&spelling, &method)| {
            self.item(symbols.text(spelling), kind::METHOD, Meaning::Value(method))
        });
        let constructors = (binding.constructors.iter()).map(|(&spelling, &name)| {
            let meaning = Meaning::Constructor(name);
            self.item(symbols.text(spelling), kind::CONSTRUCTOR, meaning)
        });
        methods.chain(constructors).collect()
    }

    fn names(&self) -> Vec<Offer> {
        let survey = &self.analysis.survey;
        let wanted = if self.is_in_type() {
            Wanted::Types
        } else {
            Wanted::Any
        };
        let mut items = Vec::new();
        let unknown = survey
            .names(self.module)
            .and_then(|names| (names.unknown.iter()).find(|unknown| unknown.span == self.name));
        if let Some(unknown) = unknown {
            items.extend(unknown.locals.iter().filter_map(|local| {
                let name = survey.context.symbols.text(local.name);
                let is_written = name.starts_with(|first: char| first.is_ascii_lowercase());
                is_written.then(|| self.item(name, kind::VARIABLE, Meaning::Local(local.bound)))
            }));
        }
        for scope in [
            &survey.module(self.module).scope,
            &survey.module(survey.prelude).public,
        ] {
            let found = self.of_interface(scope, wanted);
            // A module's own name is meant before the prelude's.
            let is_new = |item: &Offer| items.iter().all(|known| known.name != item.name);
            let found: Vec<_> = found.into_iter().filter(is_new).collect();
            items.extend(found);
        }
        items
    }

    fn is_in_type(&self) -> bool {
        let (at, _) = bounds(self.name);
        let syntax = self.analysis.survey.syntax(self.module);
        let mut items = syntax.items.iter();
        let item = items.find(|item| is_within(repair::span(item), at));
        let is_signature = |span: &Span| is_within(*span, at);
        match item {
            Some(Item::Signature(_) | Item::Alias(_) | Item::Constraints(_)) => true,
            Some(Item::Data(data)) => {
                let methods = syntax.tree[data.methods].iter();
                let mut others = methods.filter_map(|method| match method {
                    faun_syntax::ast::MethodItem::Signature(_) => None,
                    faun_syntax::ast::MethodItem::Clause(clause)
                    | faun_syntax::ast::MethodItem::Expect(clause) => Some(clause.span),
                    faun_syntax::ast::MethodItem::Error(span) => Some(*span),
                });
                !others.any(|span| is_signature(&span))
            }
            _ => false,
        }
    }

    fn of_interface(&self, interface: &Interface, wanted: Wanted) -> Vec<Offer> {
        let symbols = &self.analysis.survey.context.symbols;
        let mut items = Vec::new();
        for (&name, binding) in &interface.types {
            let meaning = Meaning::Type(binding.canonical);
            items.push(self.item(symbols.text(name), kind::TYPE, meaning));
        }
        if matches!(wanted, Wanted::Types) {
            return items;
        }
        for (&name, &value) in &interface.values {
            items.push(self.item(symbols.text(name), kind::FUNCTION, Meaning::Value(value)));
        }
        for (&name, constructors) in &interface.constructors {
            items.extend(constructors.iter().map(|&constructor| {
                let meaning = Meaning::Constructor(constructor);
                self.item(symbols.text(name), kind::CONSTRUCTOR, meaning)
            }));
        }
        items
    }
}

#[derive(Clone, Copy)]
enum Wanted {
    Any,
    Types,
}

/// The modules an import can name after what is written, or what the module
/// it names exports.
fn import_items(analysis: &Analysis, root: &Path, line: &str) -> Vec<Offer> {
    let written = line.trim_start_matches("import ");
    if let Some((path, _)) = written.split_once('{') {
        let modules = analysis.survey.modules().iter();
        let mut sources = modules.flat_map(|module| &module.import_sources);
        let source = sources.find(|source| source.path == path.trim());
        let module = source.map(|source| analysis.survey.module(source.module));
        return module.map_or_else(Vec::new, |module| exported(analysis, module));
    }
    let folder = written.rsplit_once('.').map_or("", |(folder, _)| folder);
    let mut names = known_modules(analysis, folder);
    names.extend(modules_beside(root, folder));
    names.retain(|name| name.starts_with(|first: char| first.is_ascii_lowercase()));
    names.sort_unstable();
    names.dedup();
    let item = |name| Offer {
        name,
        kind: kind::MODULE,
        detail: None,
        meaning: None,
    };
    names.into_iter().map(item).collect()
}

/// What follows `folder` in the paths a module imports from, and the modules
/// that the one at `folder` exports.
fn known_modules(analysis: &Analysis, folder: &str) -> Vec<String> {
    let survey = &analysis.survey;
    let mut names = Vec::new();
    for source in survey
        .modules()
        .iter()
        .flat_map(|module| &module.import_sources)
    {
        if source.path == folder {
            let exported = &survey.module(source.module).public.modules;
            let symbols = &survey.context.symbols;
            names.extend(exported.keys().map(|&name| symbols.text(name).to_owned()));
        }
        let rest = if folder.is_empty() {
            Some(source.path.as_str())
        } else {
            let rest = source.path.strip_prefix(folder);
            rest.and_then(|rest| rest.strip_prefix('.'))
        };
        let next = rest.and_then(|rest| rest.split('.').next());
        names.extend(next.map(str::to_owned));
    }
    names
}

fn modules_beside(root: &Path, folder: &str) -> Vec<String> {
    let beside = root.parent().unwrap_or(root).join(folder.replace('.', "/"));
    let entries = beside.read_dir().into_iter().flatten().flatten();
    let paths = entries.map(|entry| entry.path()).filter(|path| {
        let is_module = path.extension().is_some_and(|extension| extension == "fn");
        (is_module && path != root) || path.is_dir()
    });
    paths
        .filter_map(|path| Some(path.file_stem()?.to_string_lossy().into_owned()))
        .collect()
}

fn exported(analysis: &Analysis, module: &LoadedModule) -> Vec<Offer> {
    let around = Around {
        analysis,
        module: module.id,
        name: Span::default(),
    };
    let mut items = around.of_interface(&module.public, Wanted::Any);
    items.retain(|item| item.kind != kind::CONSTRUCTOR);
    items.sort_by(|a, b| a.name.cmp(&b.name));
    items
}

/// The signature of the function whose arguments the cursor is in.
pub(crate) fn signature(workspace: &mut Workspace, path: &Path, cursor: usize) -> Option<Value> {
    let text = std::rc::Rc::clone(&workspace.documents.get(path)?.text);
    let typed = Typed::at(text.as_str(), cursor);
    let (name, before) = typed.call()?;
    let probe = typed.probe()?;
    let (analysis, module) = workspace.survey_with(path, &probe.text)?;
    let uses = &analysis.survey.names(module)?.uses;
    let meaning = uses.iter().find(|found| found.span == name)?.meaning;
    let code = describe::code(&analysis, module, meaning)?;
    let is_method = text.as_str()[..bounds(name).0].ends_with('.');
    let parameters = parameters(&code);
    // `value.method(…)` gives the first argument before the name.
    let given = before + usize::from(is_method && !is_static(&analysis, module, name));
    let labels = parameters.iter().map(|&(start, end)| {
        let units = |at: usize| code[..at].encode_utf16().count();
        json!({ "label": [units(start), units(end)] })
    });
    Some(json!({
        "signatures": [{
            "label": code,
            "documentation": {
                "kind": "markdown",
                "value": describe::comment(&analysis, meaning),
            },
            "parameters": labels.collect::<Value>(),
        }],
        "activeSignature": 0,
        "activeParameter": given,
    }))
}

/// Whether what is before the name's `.` is a type.
fn is_static(analysis: &Analysis, module: ModuleId, name: Span) -> bool {
    let (start, _) = bounds(name);
    let base = analysis.use_at(module, start - 1);
    base.is_some_and(|base| matches!(base.meaning, Meaning::Type(_)))
}

/// Where each parameter's type is in `name : (A, B) -> C`.
fn parameters(code: &str) -> Vec<(usize, usize)> {
    let Some(start) = code.find(" : ").map(|at| at + 3) else {
        return Vec::new();
    };
    let mut depth = 0_usize;
    let mut arrow = None;
    let mut commas = Vec::new();
    for (at, letter) in code[start..].char_indices() {
        let at = start + at;
        match letter {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 1 => commas.push(at),
            '>' if depth == 0 => {
                arrow = Some(at - 1);
                break;
            }
            _ => {}
        }
    }
    let Some(arrow) = arrow else {
        return Vec::new();
    };
    let written = code[start..arrow].trim_end();
    let end = start + written.len();
    if !written.starts_with('(') {
        return vec![(start, end)];
    }
    let mut found = Vec::new();
    let mut from = start + 1;
    for to in commas.into_iter().filter(|&at| at < arrow).chain([end - 1]) {
        let skipped = code[from..to].len() - code[from..to].trim_start().len();
        found.push((from + skipped, to));
        from = to + 1;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parameters_of_a_signature_are_found() {
        let of = |code: &'static str| {
            let found = parameters(code).into_iter();
            found
                .map(|(start, end)| &code[start..end])
                .collect::<Vec<_>>()
        };
        assert_eq!(
            of("f : (List(a), (a, b) -> c) -> c"),
            ["List(a)", "(a, b) -> c"]
        );
        assert_eq!(of("f! : Str => {}"), ["Str"]);
        assert_eq!(of("f : Nat"), [""; 0]);
    }
}
