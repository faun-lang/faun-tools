//! Renaming what a name means, wherever it is written.
//!
//! The rules of scope do not decide here whether the new name is free. Each
//! package that has the name is analyzed again as it would be written, and the
//! rename is rejected unless each place still means what it did, and nothing else
//! does.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use faun_frontend::Diagnostic;
use faun_frontend::modules::LoadedModule;
use faun_frontend::packages::OpenFiles;
use faun_frontend::uses::Meaning;
use faun_syntax::Span;
use faun_syntax::ast::{ExprId, ExprKind, Name, Pattern, PatternId, Tree};
use faun_syntax::lex::lex;
use faun_syntax::visit::{Visit, walk_expr, walk_pattern};
use serde_json::{Value, json};

use crate::analysis::{Analysis, Within};
use crate::brackets::{is_in_name, is_in_name_or_effect};
use crate::paths::{canonical, uri_of};
use crate::sharing::{self, Named, Package};
use crate::text::{Text, bounds};
use crate::workspace::{Opened, Workspace};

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
    let old = at.text(opened.analysis.survey.source(module).text());
    let old = old.to_owned();
    check_name(&old, new)?;
    let named = Named::at(&opened, offset).ok_or("there is no name to rename here")?;
    let packages = sharing::packages(workspace, path, &named);
    let files = files(workspace, &packages, &old)?;
    let before = workspace.unsaved();
    let mut renamed = Renamed {
        workspace,
        asked: path,
        old: &old,
        new,
        after: before.clone(),
        before,
        places: BTreeMap::new(),
    };
    for (path, file) in &files {
        let (text, places) = file.renamed(new);
        renamed.after.insert(path.clone(), text);
        renamed.places.insert(path.clone(), places);
    }
    for package in &packages {
        renamed.check(package)?;
    }
    let edits = files.iter().map(|(path, file)| {
        let edits = file.places.iter();
        let edits = edits
            .map(|&at| json!({ "range": file.text.range(at), "newText": file.written(at, new) }));
        (uri_of(path), edits.collect())
    });
    Ok(json!({ "changes": edits.collect::<serde_json::Map<_, Value>>() }))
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

type Files = BTreeMap<PathBuf, File>;

/// The files where some package writes `old`, and means what is renamed. A name
/// that an import gives it, as in `{area: cells}`, is another.
fn files(workspace: &Workspace, packages: &[Package], old: &str) -> Result<Files, String> {
    let mut files = Files::new();
    for named in packages.iter().filter_map(|package| package.named.as_ref()) {
        for Within { module, at } in named.places(true) {
            if at.text(named.analysis.survey.source(module).text()) != old {
                continue;
            }
            let module = named.analysis.survey.module(module);
            if !files.contains_key(&module.path) {
                let file = File::of(workspace, module);
                let file = file.ok_or_else(|| changed(workspace, &module.path))?;
                files.insert(module.path.clone(), file);
            }
            let file = files.get_mut(&module.path).expect("it was just added");
            let (start, end) = bounds(at);
            // An editor may not say that a file on disk has changed.
            if file.text.as_str().get(start..end) != Some(old) {
                return Err(changed(workspace, &module.path));
            }
            file.places.insert(at);
        }
    }
    Ok(files)
}

fn changed(workspace: &Workspace, path: &Path) -> String {
    let path = workspace.shortened(path).display();
    format!("`{path}` changed while it was analyzed")
}

/// A file to edit.
struct File {
    text: Rc<Text>,
    /// Where the name is written.
    places: BTreeSet<Span>,
    shorthand: Shorthand,
}

impl File {
    fn of(workspace: &Workspace, module: &LoadedModule) -> Option<Self> {
        let mut shorthand = Shorthand::default();
        for item in &module.syntax.items {
            shorthand.item(&module.syntax.tree, item);
        }
        Some(Self {
            text: workspace.text(&module.path)?,
            places: BTreeSet::new(),
            shorthand,
        })
    }

    /// What replaces the name at `at`.
    fn written(&self, at: Span, new: &str) -> String {
        if self.shorthand.0.contains(&at) {
            format!("{}: {new}", at.text(self.text.as_str()))
        } else {
            new.to_owned()
        }
    }

    /// The text with `new` at each place.
    fn renamed(&self, new: &str) -> (String, Vec<Moved>) {
        let text = self.text.as_str();
        let mut written = String::with_capacity(text.len());
        let mut places = Vec::new();
        let mut from = 0;
        for &at in &self.places {
            let (start, end) = bounds(at);
            written.push_str(&text[from..start]);
            written.push_str(&self.written(at, new));
            let after = Span::new(written.len() - new.len(), written.len());
            places.push(Moved { before: at, after });
            from = end;
        }
        written.push_str(&text[from..]);
        (written, places)
    }
}

/// Where a name is in a text, and once it is renamed.
struct Moved {
    before: Span,
    after: Span,
}

/// Where `{name}` is written in a record or its pattern, which stands for
/// `{name: name}`.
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

/// The editor's files as they would be renamed.
struct Renamed<'a> {
    workspace: &'a mut Workspace,
    /// The file that the editor asks from.
    asked: &'a Path,
    old: &'a str,
    new: &'a str,
    before: OpenFiles,
    after: OpenFiles,
    places: BTreeMap<PathBuf, Vec<Moved>>,
}

impl Renamed<'_> {
    /// Checks one package as it would be renamed.
    fn check(&mut self, package: &Package) -> Result<(), String> {
        let Self { old, new, .. } = *self;
        let after = self.workspace.error(&package.root, self.after.clone());
        if let Some(after) = after {
            let before = self.workspace.error(&package.root, self.before.clone());
            let Some(before) = before else {
                let (path, line) = place_of(&after, &package.root);
                let place = self.place(&path, line);
                let message = after.message;
                return Err(format!("`{new}` cannot be used {place}: {message}"));
            };
            if !self.is_known(package) {
                let (path, line) = place_of(&before, &package.root);
                let place = self.shown(&path, line);
                let message = before.message;
                return Err(format!(
                    "`{old}` cannot be renamed while `{place}` has an error: {message}"
                ));
            }
        }
        package
            .named
            .as_ref()
            .map_or(Ok(()), |named| self.check_meaning(&package.root, named))
    }

    /// Whether the package's survey says what each use of the old name means,
    /// though the package has an error.
    fn is_known(&self, package: &Package) -> bool {
        package.modules.iter().all(|path| {
            let Some(text) = self.workspace.text(path) else {
                return false;
            };
            let text = text.as_str();
            let Ok(tokens) = lex(text) else {
                return false;
            };
            let mut written = tokens.iter().filter(|token| token.text(text) == self.old);
            let uses = package.named.as_ref().and_then(|named| {
                let module = named.analysis.module(path)?;
                Some(&named.analysis.survey.names(module)?.uses)
            });
            written.all(|token| {
                uses.is_some_and(|uses| uses.iter().any(|found| found.span == token.span()))
            })
        })
    }

    /// Checks that each place means what it did, and nothing else does.
    fn check_meaning(&mut self, root: &Path, named: &Named) -> Result<(), String> {
        let after = self.workspace.analyze(root, self.after.clone());
        let after = after.ok_or_else(|| self.clash(root))?;
        let meant = self.meant(named, &after)?;
        let home = &named.analysis.survey.module(named.home).path;
        let home = after.module(home).ok_or_else(|| self.clash(home))?;
        let counted = |analysis: &Analysis, home, meaning| {
            let mut count = BTreeMap::<PathBuf, usize>::new();
            for found in analysis.uses(home, meaning) {
                let path = analysis.survey.module(found.module).path.clone();
                *count.entry(path).or_default() += 1;
            }
            count
        };
        for (was, is) in meant {
            let before = counted(&named.analysis, named.home, was);
            let after = counted(&after, home, is);
            let more = after
                .iter()
                .find(|&(path, count)| before.get(path) != Some(count));
            if let Some((path, _)) = more {
                return Err(self.clash(path));
            }
        }
        Ok(())
    }

    /// What the survey `after` calls each thing that the renamed places mean.
    fn meant(&self, named: &Named, after: &Analysis) -> Result<BTreeMap<Meaning, Meaning>, String> {
        let meaning = |analysis: &Analysis, path: &Path, span| {
            let uses = &analysis.survey.names(analysis.module(path)?)?.uses;
            let found = uses.iter().find(|found| found.span == span)?;
            Some(found.meaning)
        };
        let mut meant = BTreeMap::new();
        for (path, places) in &self.places {
            // Not every package has every file.
            if named.analysis.module(path).is_none() {
                continue;
            }
            for place in places {
                let was = meaning(&named.analysis, path, place.before);
                let is = meaning(after, path, place.after);
                let (Some(was), Some(is)) = (was, is) else {
                    return Err(self.clash(path));
                };
                if *meant.entry(was).or_insert(is) != is {
                    return Err(self.clash(path));
                }
            }
        }
        Ok(meant)
    }

    fn clash(&self, path: &Path) -> String {
        let place = self.place(path, None);
        format!("`{}` already means something else {place}", self.new)
    }

    /// `here` for the file that the editor asks from.
    fn place(&self, path: &Path, line: Option<usize>) -> String {
        if path == self.asked {
            "here".to_owned()
        } else {
            format!("in `{}`", self.shown(path, line))
        }
    }

    fn shown(&self, path: &Path, line: Option<usize>) -> String {
        let path = self.workspace.shortened(path).display();
        line.map_or_else(|| path.to_string(), |line| format!("{path}:{line}"))
    }
}

/// The file and line of an error of the package at `root`.
fn place_of(error: &Diagnostic, root: &Path) -> (PathBuf, Option<usize>) {
    error.location().map_or_else(
        || (root.to_owned(), None),
        |location| (canonical(&location.path), Some(location.line)),
    )
}
