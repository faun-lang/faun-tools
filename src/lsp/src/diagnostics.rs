//! What `faun check` and `faun-lint` say, where an editor shows it.

use std::path::{Path, PathBuf};

use faun_frontend::Diagnostic;
use faun_frontend::diagnostic::{Label, Location, Severity};
use faun_frontend::packages::OpenFiles;
use faun_lint::{Fix, Lint};
use rustc_hash::FxHashMap as HashMap;
use serde_json::{Value, json};

use crate::paths::uri_of;
use crate::text::{Encoding, Text, contains};
use crate::workspace::Workspace;

/// What each file was last told, by the package that it was told for.
#[derive(Default)]
pub(crate) struct Published {
    packages: HashMap<PathBuf, HashMap<PathBuf, Found>>,
    /// Files with a diagnostic to clear.
    marked: Vec<PathBuf>,
}

/// What a check of one package found in one file.
#[derive(Default)]
struct Found {
    diagnostics: Vec<Value>,
    fixable: Vec<Fixable>,
}

/// A lint with a fix, and how it is published.
struct Fixable {
    lint: Lint,
    fix: Fix,
    diagnostic: Value,
}

impl Fixable {
    /// The code action that applies the fix to `text`, which is what was
    /// linted.
    fn action(&self, path: &Path, text: &Text) -> Value {
        let edits = self.fix.iter();
        let edits: Value = edits
            .map(|edit| json!({ "range": text.range(edit.span), "newText": edit.text }))
            .collect();
        json!({
            "title": title(&self.lint.diagnostic),
            "kind": QUICK_FIX,
            "diagnostics": [self.diagnostic],
            "edit": { "changes": { uri_of(path): edits } },
        })
    }
}

impl Published {
    /// Checks the package at `root`, and returns what its files have if there
    /// is no error. A compiler that panics leaves what it said before.
    pub(crate) fn check(&mut self, workspace: &mut Workspace, root: &Path) -> Option<OpenFiles> {
        let unsaved = workspace.unsaved();
        let Some(checked) = workspace.check(root, unsaved) else {
            // The fixes are of a text that may have changed.
            let files = self.packages.get_mut(root).into_iter();
            files
                .flat_map(HashMap::values_mut)
                .for_each(|found| found.fixable.clear());
            return None;
        };
        let mut files: HashMap<PathBuf, Found> = HashMap::default();
        for diagnostic in checked.diagnostics.iter().flat_map(with_related) {
            let (file, shown) = shown(diagnostic, root, workspace);
            files.entry(file).or_default().diagnostics.push(shown);
        }
        for mut lint in checked.lints {
            let (file, mut diagnostic) = shown(&lint.diagnostic, root, workspace);
            diagnostic["source"] = json!("faun-lint");
            diagnostic["code"] = json!(lint.rule);
            let found = files.entry(file).or_default();
            found.diagnostics.push(diagnostic.clone());
            if let Some(fix) = lint.fix.take() {
                found.fixable.push(Fixable {
                    lint,
                    fix,
                    diagnostic,
                });
            }
        }
        self.packages.insert(root.to_owned(), files);
        checked.files
    }

    /// The fixes that the last check of the package at `root` found for the
    /// lints in `range` of a file, and one that applies all of the file's.
    pub(crate) fn actions(&self, root: &Path, path: &Path, text: &Text, asked: &Value) -> Value {
        let found = self.packages.get(root).and_then(|files| files.get(path));
        let fixable = found.map_or(&[][..], |found| &found.fixable);
        let range = text.span(&asked["range"]);
        let near = fixable.iter().filter(|found| {
            let span = found.lint.span;
            range.is_some_and(|range| {
                contains(span, range) || (span.start < range.end && range.start < span.end)
            })
        });
        let mut actions: Vec<Value> = near.map(|found| found.action(path, text)).collect();
        let fixed = faun_lint::apply(text.as_str(), fixable.iter().map(|found| &found.fix));
        if let Some(edit) = text.least_edit(&fixed.text) {
            actions.push(json!({
                "title": "Fix every lint in this file",
                "kind": FIX_ALL,
                "edit": { "changes": { uri_of(path): [edit] } },
            }));
        }
        if let Some(only) = asked["context"]["only"].as_array() {
            actions.retain(|action| is_asked_for(&action["kind"], only));
        }
        actions.into()
    }

    pub(crate) fn retain(&mut self, roots: &[PathBuf]) {
        self.packages.retain(|root, _| roots.contains(root));
    }

    /// The parameters of a notification for each file that is open, or that
    /// has or had a diagnostic.
    pub(crate) fn publish(&mut self, workspace: &Workspace) -> Vec<Value> {
        let marked = self.packages.values().flat_map(HashMap::keys).cloned();
        let marked: Vec<PathBuf> = marked.collect();
        let mut files = std::mem::replace(&mut self.marked, marked.clone());
        files.extend(marked);
        files.extend(workspace.documents.keys().cloned());
        files.sort_unstable();
        files.dedup();
        files
            .iter()
            .map(|path| self.of_file(workspace, path))
            .collect()
    }

    fn of_file(&self, workspace: &Workspace, path: &Path) -> Value {
        let mut found: Vec<&Value> = Vec::new();
        let files = self.packages.values().filter_map(|files| files.get(path));
        for diagnostic in files.flat_map(|file| &file.diagnostics) {
            // Two packages can share a module.
            if !found.contains(&diagnostic) {
                found.push(diagnostic);
            }
        }
        let mut published = json!({ "uri": uri_of(path), "diagnostics": found });
        if let Some(document) = workspace.documents.get(path) {
            published["version"] = document.version.clone();
        }
        published
    }
}

const ERROR: u8 = 1;
const WARNING: u8 = 2;

pub(crate) const QUICK_FIX: &str = "quickfix";
pub(crate) const FIX_ALL: &str = "source.fixAll.faun";

/// Whether one of the kinds in `only` is `kind`, or one that it belongs to.
fn is_asked_for(kind: &Value, only: &[Value]) -> bool {
    let kind = kind.as_str().unwrap_or_default();
    only.iter().filter_map(Value::as_str).any(|only| {
        let rest = kind.strip_prefix(only);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    })
}

/// What a lint's help says to write.
fn title(diagnostic: &Diagnostic) -> String {
    let title = diagnostic.help.first().unwrap_or(&diagnostic.message);
    let mut letters = title.chars();
    let first = letters.next().map(|first| first.to_ascii_uppercase());
    first.into_iter().chain(letters).collect()
}

fn with_related(diagnostic: &Diagnostic) -> Vec<&Diagnostic> {
    let also = diagnostic.also.iter().flat_map(with_related);
    std::iter::once(diagnostic).chain(also).collect()
}

/// A diagnostic of the package at `root` as an editor reads it, and the file
/// to show it in.
fn shown(diagnostic: &Diagnostic, root: &Path, workspace: &Workspace) -> (PathBuf, Value) {
    // The user cannot change the built-in standard library, so a label there
    // gives way to one in the user's own code.
    let mut labels = diagnostic.labels.iter();
    let place = labels.find(|label| !Workspace::is_built_in(&label.location.path));
    let file = place.map_or_else(
        || root.to_owned(),
        |label| workspace.shown_file(&label.location.path),
    );
    let encoding = workspace.encoding;
    let others = diagnostic.labels.iter();
    let others = others.filter(|label| place.is_none_or(|place| !std::ptr::eq(*label, place)));
    let related = others.map(|label| {
        let Label { location, text, .. } = label;
        let uri = uri_of(&workspace.shown_file(&location.path));
        // The first label's text is in the message, and may be empty.
        let text = if text.is_empty() {
            &diagnostic.message
        } else {
            text
        };
        json!({
            "location": { "uri": uri, "range": range(location, encoding) },
            "message": text,
        })
    });
    let shown = json!({
        "range": place.map_or_else(start, |place| range(&place.location, encoding)),
        "severity": match diagnostic.severity {
            Severity::Error => ERROR,
            Severity::Warning => WARNING,
        },
        "source": "faun",
        "message": message(diagnostic),
        "relatedInformation": related.collect::<Value>(),
    });
    (file, shown)
}

/// The message, the first label's text, the notes and the help.
fn message(diagnostic: &Diagnostic) -> String {
    let mut message = diagnostic.message.clone();
    let label = diagnostic.labels.first().map(|label| &label.text);
    let label = label.map(|label| ("\n", label)).into_iter();
    let notes = diagnostic.notes.iter().map(|note| ("\nnote: ", note));
    let help = diagnostic.help.iter().map(|help| ("\nhelp: ", help));
    for (before, text) in label.chain(notes).chain(help) {
        if !text.is_empty() {
            message.push_str(before);
            message.push_str(text);
        }
    }
    message
}

fn start() -> Value {
    let start = json!({ "line": 0, "character": 0 });
    json!({ "start": start, "end": start })
}

/// A location counts characters, whatever the editor counts.
fn range(location: &Location, encoding: Encoding) -> Value {
    let position = |characters: usize| {
        let before = location.text.char_indices().nth(characters);
        let end = before.map_or(location.text.len(), |(at, _)| at);
        let character = encoding.width(&location.text[..end]);
        json!({ "line": location.line - 1, "character": character })
    };
    let first = location.column - 1;
    json!({ "start": position(first), "end": position(first + location.width) })
}
