//! Renaming what a name means, wherever it is written.
//!
//! The rules of scope do not decide here whether the new name is free. The
//! package is analyzed again as it would be written, and the rename is
//! rejected unless each place still means the one thing, and nothing else does.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use faun_frontend::diagnostic::Severity;
use faun_frontend::packages::OpenFiles;
use faun_frontend::uses::Meaning;
use faun_syntax::Span;
use faun_syntax::ast::{ExprId, ExprKind, Name, Pattern, PatternId, Tree};
use faun_syntax::visit::{Visit, walk_expr, walk_pattern};
use serde_json::{Value, json};

use crate::analysis::{Analysis, Within};
use crate::brackets::{is_in_name, is_in_name_or_effect};
use crate::sharing::Named;
use crate::text::bounds;
use crate::workspace::{Checked, Opened, Workspace};

/// The places to rename in each file, in order.
type Places = BTreeMap<PathBuf, Vec<Place>>;

#[derive(Clone, Copy, Debug)]
struct Place {
    at: Span,
    /// `{name}` in a record or its pattern, which stands for `{name: name}`.
    is_shorthand: bool,
}

/// What is renamed, if it can be: where the name is and its text.
pub(crate) fn prepare(opened: &Opened<'_>, offset: Option<usize>) -> Result<Within<Span>, String> {
    let Opened {
        analysis,
        module,
        workspace,
        ..
    } = *opened;
    if !workspace.is_current(analysis) {
        return Err("the package has errors that keep it from being analyzed".to_owned());
    }
    let found = offset.and_then(|offset| analysis.use_at(module, offset));
    let found = found.ok_or("there is no name to rename here")?;
    let home = match found.meaning {
        Meaning::Local(_) => Some(module),
        Meaning::Value(name) | Meaning::Type(name) | Meaning::Constructor(name) => {
            analysis.survey.home(name)
        }
        Meaning::Module(_) => return Err("a module's name is its file's".to_owned()),
        Meaning::Field(_) => return Err("a record's field cannot be renamed".to_owned()),
    };
    let home = home.ok_or("this name is not declared in any file")?;
    let path = &analysis.survey.module(home).path;
    let is_own = analysis.survey.context.package.contains(&home);
    if Workspace::is_standard(path) && !(is_own && path.is_file()) {
        return Err("this name is declared in the standard library".to_owned());
    }
    if workspace.is_downloaded(path) {
        return Err("this name is declared in a downloaded package".to_owned());
    }
    if !is_own {
        return Err("this name is declared in another package".to_owned());
    }
    let source = analysis.survey.source(module).text();
    if !found.span.text(source).chars().all(is_in_name_or_effect) {
        return Err("there is no name to rename here".to_owned());
    }
    Ok(Within {
        module,
        at: found.span,
    })
}

pub(crate) fn rename(
    workspace: &mut Workspace,
    path: &Path,
    offset: usize,
    new: &str,
) -> Result<Value, String> {
    let opened = workspace.opened(path);
    let opened = opened.ok_or("this file's package cannot be analyzed")?;
    let Within { module, at } = prepare(&opened, Some(offset))?;
    let old = at
        .text(opened.analysis.survey.source(module).text())
        .to_owned();
    check_name(&old, new)?;
    let named = Named::at(&opened, offset);
    let found = named.map_or_else(Vec::new, |named| named.places(true));
    let places = places(opened.analysis, &found, &old);
    let edits = edits(&opened, &places, new)?;
    check_renamed(workspace, path, &places, new, found.len())?;
    Ok(json!({ "changes": edits }))
}

fn check_name(old: &str, new: &str) -> Result<(), String> {
    let spelled = new.strip_suffix('!').unwrap_or(new);
    let whole = |name: &str| Name(Span::new(0, name.len()));
    let is_capitalised = whole(new).is_capitalised(new);
    let is_name = spelled.chars().all(is_in_name)
        && spelled.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
        && (is_capitalised || faun_syntax::parse(&format!("f({spelled}) -> 0\n")).is_ok());
    if !is_name {
        return Err(format!("`{new}` is not a name"));
    }
    if whole(old).is_capitalised(old) != is_capitalised {
        return Err(
            "the names of types and constructors are capitalised, and no others".to_owned(),
        );
    }
    if whole(old).is_effect(old) != whole(new).is_effect(new) {
        return Err("an effect's name ends with `!`, and no other does".to_owned());
    }
    Ok(())
}

/// The places that write `old`. A name that an import gives, as in
/// `{area: cells}`, is another.
fn places(analysis: &Analysis, found: &[Within<Span>], old: &str) -> Places {
    let mut places = Places::new();
    for module in analysis.survey.modules() {
        let within = found.iter().filter(|found| found.module == module.id);
        let mut spans: Vec<Span> = within.map(|found| found.at).collect();
        let source = analysis.survey.source(module.id).text();
        spans.retain(|at| at.text(source) == old);
        if spans.is_empty() {
            continue;
        }
        spans.sort_unstable();
        spans.dedup();
        let mut shorthand = Shorthand::default();
        for item in &module.syntax.items {
            shorthand.item(&module.syntax.tree, item);
        }
        let place = |at| Place {
            at,
            is_shorthand: shorthand.0.contains(&at),
        };
        places.insert(module.path.clone(), spans.into_iter().map(place).collect());
    }
    places
}

/// Where `{name}` is written in a record or its pattern.
#[derive(Default)]
struct Shorthand(Vec<Span>);

impl Visit for Shorthand {
    fn expr(&mut self, tree: &Tree, expr: ExprId) {
        if let ExprKind::Record(fields) | ExprKind::Update(fields, _) = tree[expr].kind {
            for field in &tree[fields] {
                if let [name] = tree[field.path]
                    && name.0 == tree[field.value].span
                {
                    self.0.push(name.0);
                }
            }
        }
        walk_expr(self, tree, expr);
    }

    fn pattern(&mut self, tree: &Tree, pattern: PatternId) {
        if let Pattern::Record { fields, .. } = tree[pattern] {
            for field in &tree[fields] {
                if matches!(tree[field.pattern], Pattern::Bind(name) if name == field.name) {
                    self.0.push(field.name.0);
                }
            }
        }
        walk_pattern(self, tree, pattern);
    }
}

fn edits(opened: &Opened<'_>, places: &Places, new: &str) -> Result<Value, String> {
    let mut changes = serde_json::Map::new();
    for (path, places) in places {
        let analysis = opened.analysis;
        let module = analysis.module(path).ok_or("a file is no longer open")?;
        let source = analysis.survey.source(module).text();
        let mut edits = Vec::new();
        for place in places {
            let at = place.at;
            let range = opened.range(Within { module, at });
            let range = range.ok_or("a file changed while it was analyzed")?;
            let text = place.written(source, new);
            edits.push(json!({ "range": range, "newText": text }));
        }
        let uri = crate::paths::uri_of(path);
        changes.insert(uri, Value::Array(edits));
    }
    Ok(Value::Object(changes))
}

impl Place {
    fn written(self, source: &str, new: &str) -> String {
        if self.is_shorthand {
            format!("{}: {new}", self.at.text(source))
        } else {
            new.to_owned()
        }
    }
}

/// The error of a checked package, or of a compiler that panicked.
fn error(checked: Option<Checked>) -> Option<String> {
    let Some(checked) = checked else {
        return Some("the compiler panicked".to_owned());
    };
    let mut found = checked.diagnostics.into_iter();
    let error = found.find(|found| found.severity == Severity::Error)?;
    Some(error.message)
}

/// Analyzes the package as it would be renamed, where `uses` places mean what
/// is renamed.
fn check_renamed(
    workspace: &mut Workspace,
    path: &Path,
    places: &Places,
    new: &str,
    uses: usize,
) -> Result<(), String> {
    let root = workspace.root_of(path);
    let unsaved = workspace.unsaved();
    let mut renamed = OpenFiles::clone(&unsaved);
    let mut expected = Vec::new();
    for (path, places) in places {
        let text = unsaved.get(path).cloned();
        let text = text.or_else(|| std::fs::read_to_string(path).ok());
        let text = text.ok_or_else(|| format!("cannot read `{}`", path.display()))?;
        let (written, spans) = replaced(&text, places, new);
        expected.extend(spans.into_iter().map(|at| (path.clone(), at)));
        renamed.insert(path.clone(), written);
    }
    let before = error(workspace.check(&root, unsaved));
    if let (None, Some(error)) = (before, error(workspace.check(&root, renamed.clone()))) {
        return Err(format!("`{new}` cannot be used here: {error}"));
    }
    let renamed = workspace.analyze(&root, renamed);
    let renamed = renamed.ok_or_else(|| format!("`{new}` cannot be used here"))?;
    let clash = || format!("`{new}` already means something else here");
    let (first, at) = expected.first().ok_or_else(clash)?;
    let meaning = |path: &Path, at: Span| {
        let names = renamed.survey.names(renamed.module(path)?)?;
        let mut uses = names.uses.iter();
        Some(uses.find(|found| found.span == at)?.meaning)
    };
    let meant = meaning(first, *at).ok_or_else(clash)?;
    let is_same = |(path, at): &(PathBuf, Span)| meaning(path, *at) == Some(meant);
    let module = renamed.module(first).ok_or_else(clash)?;
    if expected.iter().all(is_same) && renamed.uses(module, meant).len() == uses {
        Ok(())
    } else {
        Err(clash())
    }
}

/// `text` with `new` at each place, and where each is then.
fn replaced(text: &str, places: &[Place], new: &str) -> (String, Vec<Span>) {
    let mut written = String::with_capacity(text.len());
    let mut spans = Vec::new();
    let mut from = 0;
    for place in places {
        let (start, end) = bounds(place.at);
        written.push_str(&text[from..start]);
        written.push_str(&place.written(text, new));
        spans.push(Span::new(written.len() - new.len(), written.len()));
        from = end;
    }
    written.push_str(&text[from..]);
    (written, spans)
}
