//! Renaming what a name means, wherever it is written.
//!
//! The rules of scope do not decide here whether the new name is free. Each
//! package that has the name is analyzed again as it would be written, and the
//! rename is rejected unless each place still means what it did, and nothing else
//! does.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use faun_frontend::modules::LoadedModule;
use faun_frontend::packages::OpenFiles;
use faun_frontend::uses::Meaning;
use faun_frontend::{Diagnostic, ModuleId};
use faun_syntax::Span;
use faun_syntax::ast::{ExprId, ExprKind, Name, Pattern, PatternId, Tree};
use faun_syntax::lex::lex;
use faun_syntax::visit::{Visit, walk_expr, walk_pattern};
use serde_json::{Value, json};

use crate::analysis::{Analysis, Within};
use crate::brackets::{is_in_name, is_in_name_or_effect};
use crate::labels::{Labels, Places, SharedLabel};
use crate::paths::{canonical, uri_of};
use crate::sharing::{Named, Package, Target};
use crate::text::{Text, bounds};
use crate::workspace::{Opened, Workspace};

/// Where the name at `offset` is, if it can be renamed.
pub(crate) fn prepare(
    workspace: &mut Workspace,
    path: &Path,
    offset: usize,
) -> Result<Value, String> {
    let (at, _) = named(workspace, path, offset)?;
    Ok(workspace.documents[path].text.range(at))
}

/// Where the name at `offset` is, and its text.
fn named(workspace: &mut Workspace, path: &Path, offset: usize) -> Result<(Span, String), String> {
    let opened = workspace.opened(path);
    let opened = opened.ok_or("this file's package cannot be analyzed")?;
    let Opened {
        analysis, module, ..
    } = opened;
    if !opened.workspace.is_current(analysis) {
        return Err("the package has errors that keep it from being analyzed".to_owned());
    }
    let survey = &analysis.survey;
    let home = match analysis.use_at(module, offset) {
        None => None,
        Some(found) => match found.meaning {
            Meaning::Field(_) => None,
            Meaning::Local(_) => Some((found.span, Some(module))),
            Meaning::Value(name) | Meaning::Type(name) | Meaning::Constructor(name) => {
                Some((found.span, survey.home(name)))
            }
            Meaning::Module(_) => return Err("a module's name is its file's".to_owned()),
        },
    };
    let at = if let Some((at, home)) = home {
        let home = home.ok_or("this name is not declared in any file")?;
        let owner = Owner::of(opened.workspace, &survey.module(home).path, || {
            survey.context.package.contains(&home)
        });
        if let Some(owner) = owner {
            return Err(format!("this name is declared in {}", owner.shown()));
        }
        at
    } else {
        named_label(workspace, path, module, offset)?
    };
    let text = at.text(workspace.documents[path].text.as_str());
    if !text.chars().all(is_in_name_or_effect) {
        return Err("there is no name to rename here".to_owned());
    }
    Ok((at, text.to_owned()))
}

/// Where the field or tag at `offset` is.
fn named_label(
    workspace: &mut Workspace,
    path: &Path,
    module: ModuleId,
    offset: usize,
) -> Result<Span, String> {
    let labels = workspace.labels(path);
    let found = labels.as_ref().and_then(|labels| labels.at(module, offset));
    let (Some(labels), Some((label, at))) = (&labels, found) else {
        return Err("there is no name to rename here".to_owned());
    };
    let root = workspace.root_of(path);
    check_owner(workspace, &root, &labels.places(label), label.is_library)?;
    Ok(at)
}

/// Whose code the user does not edit.
#[derive(Clone, Copy)]
enum Owner {
    Standard,
    Download,
}

impl Owner {
    /// None for the user. Whoever sets `FAUN_LIBRARY` edits the standard
    /// library as a package.
    fn of(workspace: &Workspace, path: &Path, is_own: impl FnOnce() -> bool) -> Option<Self> {
        if Workspace::is_standard(path) && !(is_own() && path.is_file()) {
            Some(Self::Standard)
        } else if workspace.is_downloaded(path) {
            Some(Self::Download)
        } else {
            None
        }
    }

    const fn shown(self) -> &'static str {
        match self {
            Self::Standard => "the standard library",
            Self::Download => "a downloaded package",
        }
    }
}

/// Checks that only the user's own code has the label at `places`.
fn check_owner(
    workspace: &Workspace,
    root: &Path,
    places: &Places,
    is_library: bool,
) -> Result<(), String> {
    let is_own = || Workspace::is_standard(root);
    let mut owners = places
        .iter()
        .filter_map(|(path, _)| Owner::of(workspace, path, is_own));
    let library = is_library.then_some(Owner::Standard);
    let owner = library.or_else(|| owners.next());
    owner.map_or(Ok(()), |owner| {
        Err(format!("{} has this name too", owner.shown()))
    })
}

pub(crate) fn rename(
    workspace: &mut Workspace,
    path: &Path,
    offset: usize,
    new: &str,
) -> Result<Value, String> {
    let (_, old) = named(workspace, path, offset)?;
    check_name(&old, new)?;
    let target = Target::at(workspace, path, offset).ok_or("there is no name to rename here")?;
    rename_target(workspace, path, &target, [&old, new])
}

fn rename_target(
    workspace: &mut Workspace,
    path: &Path,
    target: &Target,
    [old, new]: [&str; 2],
) -> Result<Value, String> {
    if let Some(label) = &target.label {
        let root = &label.packages[0].0;
        check_owner(workspace, root, &label.places, label.is_library)?;
    }
    let files = Files::of(workspace, target, old)?;
    let before = workspace.unsaved();
    let mut renamed = Renamed {
        workspace,
        asked: path,
        old,
        new,
        after: before.clone(),
        before,
        names: BTreeMap::new(),
        labels: BTreeMap::new(),
        broken: BTreeMap::new(),
    };
    for (path, file) in &files.0 {
        let Written {
            text,
            names,
            labels,
        } = file.renamed(new);
        renamed.after.insert(path.clone(), text);
        renamed.names.insert(path.clone(), names);
        renamed.labels.insert(path.clone(), labels);
    }
    for package in target.names.iter().flatten() {
        renamed.check(package)?;
    }
    if let Some(label) = &target.label {
        renamed.check_label(label)?;
    }
    let edits = files.0.iter().map(|(path, file)| {
        let edits = file
            .edits(new)
            .map(|Edit { at, text, .. }| json!({ "range": file.text.range(at), "newText": text }));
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
            "the names of types, constructors and tags are capitalised, and no others".to_owned(),
        );
    }
    if whole(old).is_effect(old) != whole(new).is_effect(new) {
        return Err("an effect's name ends with `!`, and no other does".to_owned());
    }
    Ok(())
}

/// The files where some package writes `old`, and means what is renamed.
#[derive(Default)]
struct Files(BTreeMap<PathBuf, File>);

impl Files {
    fn of(workspace: &Workspace, target: &Target, old: &str) -> Result<Self, String> {
        let mut files = Self::default();
        let packages = target.names.iter().flatten();
        for named in packages.filter_map(|package| package.named.as_ref()) {
            let survey = &named.analysis.survey;
            for Within { module, at } in named.places(true) {
                // A name that an import gives it, as in `{area: cells}`, is
                // another.
                if at.text(survey.source(module).text()) == old {
                    let file = files.at(workspace, survey.module(module), at, old)?;
                    file.names.insert(at);
                }
            }
        }
        if let Some(label) = &target.label {
            files.add_label(workspace, label, old)?;
        }
        Ok(files)
    }

    fn add_label(
        &mut self,
        workspace: &Workspace,
        label: &SharedLabel,
        old: &str,
    ) -> Result<(), String> {
        for labels in label.labels() {
            for (path, at) in &label.places {
                if let Some(module) = labels.module(path) {
                    let module = labels.survey.module(module);
                    self.at(workspace, module, *at, old)?.labels.insert(*at);
                }
            }
        }
        Ok(())
    }

    /// The file of `module`, which has `old` at `at`.
    fn at(
        &mut self,
        workspace: &Workspace,
        module: &LoadedModule,
        at: Span,
        old: &str,
    ) -> Result<&mut File, String> {
        let changed = || changed(workspace, &module.path);
        let file = match self.0.entry(module.path.clone()) {
            Entry::Occupied(file) => file.into_mut(),
            Entry::Vacant(file) => file.insert(File::of(workspace, module).ok_or_else(changed)?),
        };
        let (start, end) = bounds(at);
        // An editor may not say that a file on disk has changed.
        if file.text.as_str().get(start..end) == Some(old) {
            Ok(file)
        } else {
            Err(changed())
        }
    }
}

fn changed(workspace: &Workspace, path: &Path) -> String {
    let path = workspace.shortened(path).display();
    format!("`{path}` changed while it was analyzed")
}

/// A file to edit.
struct File {
    text: Rc<Text>,
    /// Where the name is written, but for fields and tags.
    names: BTreeSet<Span>,
    labels: BTreeSet<Span>,
    shorthand: Shorthand,
}

/// What replaces the name at `at`.
struct Edit {
    at: Span,
    text: String,
    /// How much of the text is before the new name.
    before: usize,
    is_label: bool,
}

/// A renamed file.
struct Written {
    text: String,
    names: Vec<Moved>,
    labels: Vec<Moved>,
}

impl File {
    fn of(workspace: &Workspace, module: &LoadedModule) -> Option<Self> {
        let mut shorthand = Shorthand::default();
        for item in &module.syntax.items {
            shorthand.item(&module.syntax.tree, item);
        }
        Some(Self {
            text: workspace.text(&module.path)?,
            names: BTreeSet::new(),
            labels: BTreeSet::new(),
            shorthand,
        })
    }

    /// The edits in order. `{old}` is a field and another name, and only one of
    /// the two is renamed.
    fn edits(&self, new: &str) -> impl Iterator<Item = Edit> {
        self.names.union(&self.labels).map(move |&at| {
            let old = at.text(self.text.as_str());
            let is_label = self.labels.contains(&at);
            let (text, before) = match (self.shorthand.0.contains(&at), is_label) {
                (false, _) => (new.to_owned(), 0),
                (true, true) => (format!("{new}: {old}"), 0),
                (true, false) => (format!("{old}: {new}"), old.len() + 2),
            };
            Edit {
                at,
                text,
                before,
                is_label,
            }
        })
    }

    fn renamed(&self, new: &str) -> Written {
        let old = self.text.as_str();
        let mut written = Written {
            text: String::with_capacity(old.len()),
            names: Vec::new(),
            labels: Vec::new(),
        };
        let mut from = 0;
        for edit in self.edits(new) {
            let (start, end) = bounds(edit.at);
            written.text.push_str(&old[from..start]);
            let start = written.text.len() + edit.before;
            written.text.push_str(&edit.text);
            let moved = Moved {
                before: edit.at,
                after: Span::new(start, start + new.len()),
            };
            if edit.is_label {
                written.labels.push(moved);
            } else {
                written.names.push(moved);
            }
            from = end;
        }
        written.text.push_str(&old[from..]);
        written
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
    names: BTreeMap<PathBuf, Vec<Moved>>,
    labels: BTreeMap<PathBuf, Vec<Moved>>,
    /// Why each package checked so far cannot be, if it has an error that the
    /// rename does not make.
    broken: BTreeMap<PathBuf, Option<String>>,
}

impl Renamed<'_> {
    /// Checks one package as it would be renamed.
    fn check(&mut self, package: &Package) -> Result<(), String> {
        if let Some(reason) = self.broken(&package.root)?
            && !self.is_known(package)
        {
            return Err(reason);
        }
        package
            .named
            .as_ref()
            .map_or(Ok(()), |named| self.check_meaning(&package.root, named))
    }

    /// Why the package at `root` cannot be checked, if it has an error already.
    /// An error that the rename makes rejects it.
    fn broken(&mut self, root: &Path) -> Result<Option<String>, String> {
        if let Some(known) = self.broken.get(root) {
            return Ok(known.clone());
        }
        let Self { old, new, .. } = *self;
        let broken = match self.workspace.error(root, self.after.clone()) {
            None => None,
            Some(after) => {
                let before = self.workspace.error(root, self.before.clone());
                let Some(before) = before else {
                    let (path, line) = place_of(&after, root);
                    let place = self.place(&path, line);
                    let message = after.message;
                    return Err(format!("`{new}` cannot be used {place}: {message}"));
                };
                let (path, line) = place_of(&before, root);
                let place = self.shown(&path, line);
                let message = before.message;
                Some(format!(
                    "`{old}` cannot be renamed while `{place}` has an error: {message}"
                ))
            }
        };
        self.broken.insert(root.to_owned(), broken.clone());
        Ok(broken)
    }

    /// Checks each package that could write the label.
    fn check_label(&mut self, label: &SharedLabel) -> Result<(), String> {
        for (root, labels) in &label.packages {
            let broken = self.broken(root)?;
            let labels = labels.as_ref();
            let is_certain = labels.is_some_and(|labels| labels.is_certain);
            if (broken.is_some() || !is_certain) && self.could_hide(root, labels, &label.places) {
                return Err(broken.unwrap_or_else(|| {
                    let (old, root) = (self.old, self.shown(root, None));
                    format!("nothing says where else `{root}` has `{old}`")
                }));
            }
            if let Some(labels) = labels {
                self.check_places(root, labels, &label.places)?;
            }
        }
        Ok(())
    }

    /// Whether an error in the package at `root` could hide a place of the
    /// label, or that it is one with another.
    fn could_hide(&mut self, root: &Path, labels: Option<&Labels>, places: &Places) -> bool {
        let Some(labels) = labels else {
            return true;
        };
        let Some(analysis) = self.workspace.survey_open(root) else {
            return true;
        };
        let modules = labels.survey.modules().iter();
        let mut modules = modules.filter(|module| !Workspace::is_standard(&module.path));
        modules.any(|module| {
            let Some(file) = File::of(self.workspace, module) else {
                return true;
            };
            let text = file.text.as_str();
            let Ok(tokens) = lex(text) else {
                return true;
            };
            let uses = analysis.module(&module.path);
            let uses = uses.and_then(|module| analysis.survey.names(module));
            let is_other = |at| {
                let mut uses = uses.iter().flat_map(|names| &names.uses);
                !file.shorthand.0.contains(&at)
                    && uses.any(|found| {
                        found.span == at && !matches!(found.meaning, Meaning::Field(_))
                    })
            };
            let mut written = tokens.iter().filter(|token| token.text(text) == self.old);
            written.any(|token| {
                let at = token.span();
                !places.contains(&(module.path.clone(), at)) && !is_other(at)
            })
        })
    }

    /// Checks that the package at `root` makes the same places one as it did,
    /// and no others.
    fn check_places(
        &mut self,
        root: &Path,
        labels: &Labels,
        places: &Places,
    ) -> Result<(), String> {
        let after = self.workspace.analyze_labels(root, self.after.clone());
        let after = after.filter(|after| after.is_certain == labels.is_certain);
        let after = after.ok_or_else(|| self.clash(root))?;
        let expected: BTreeSet<Places> = (labels.of(places).into_iter())
            .map(|label| self.moved(&labels.places(label)))
            .collect();
        let found = after.of(&self.moved(places)).into_iter();
        let found: BTreeSet<Places> = found.map(|label| after.places(label)).collect();
        let mut odd = expected.symmetric_difference(&found).flatten();
        odd.next().map_or(Ok(()), |(path, _)| Err(self.clash(path)))
    }

    /// Where `places` of the label are once it is renamed.
    fn moved(&self, places: &Places) -> Places {
        let places = places.iter().map(|(path, at)| {
            // In order, as many places can be.
            let moved = self.labels.get(path).and_then(|moved| {
                let found = moved.binary_search_by_key(at, |moved| moved.before);
                Some(moved[found.ok()?].after)
            });
            (path.clone(), moved.unwrap_or(*at))
        });
        places.collect()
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
        for (path, places) in &self.names {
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

#[cfg(test)]
mod tests {
    use faun_frontend::Platform;
    use faun_frontend::packages::{Fetch, PackageUrl};

    use super::*;
    use crate::Options;

    struct Offline;

    impl Fetch for Offline {
        fn fetch(&mut self, _: &PackageUrl) -> Result<PathBuf, Diagnostic> {
            Err(Diagnostic::new("not downloaded"))
        }
    }

    const PROGRAM: &str = "export {read, near, seen, wide}
Problem = [Long({at: Nat}), Empty]
read : Str -> Result(Nat, Problem)
read(text) -> (
  if text.is_empty() then Error(Empty)
  if text.size() > 9 then Error(Long({at: 9}))
  else Ok(text.size())
)
near(found) -> if found.at > 1 then {at: 1} else found
seen(text) -> read(text) is (
  Error(Long({at})) then near({at}).at
  Error(Empty) then 0
  Ok(size) then size
)
wide : {at: a, *} -> a
wide(it) -> it.at
expect wide({at: 1, by: 2}) == 1 & seen(\"\") == 0
";

    /// The same rename as if no survey had said that one place is the label's.
    #[test]
    fn a_place_that_is_missed_rejects_the_rename() {
        faun_driver::load_standard();
        let folder = std::env::temp_dir().canonicalize().unwrap();
        let folder = folder.join(format!("faun lsp-missed-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("lib.fn");
        std::fs::write(&path, PROGRAM).unwrap();
        let mut workspace = Workspace::new(Options {
            platform: Platform::new("x86_64-linux"),
            fetch: Box::new(Offline),
            standard: folder.join("standard"),
        });
        workspace.open(path.clone(), PROGRAM, Value::Null);
        for (old, new) in [("at", "place"), ("Long", "Great"), ("Empty", "Nothing")] {
            let offset = PROGRAM.find(old).unwrap();
            let target = |workspace: &mut Workspace| Target::at(workspace, &path, offset).unwrap();
            let whole = target(&mut workspace);
            let renamed = rename_target(&mut workspace, &path, &whole, [old, new]);
            assert!(renamed.is_ok(), "{renamed:?}");
            for missed in whole.label.unwrap().places {
                let mut partial = target(&mut workspace);
                forget(partial.label.as_mut().unwrap(), &missed);
                let renamed = rename_target(&mut workspace, &path, &partial, [old, new]);
                assert!(renamed.is_err(), "{old} without {missed:?}");
            }
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    fn forget(label: &mut SharedLabel, missed: &(PathBuf, Span)) {
        label.places.remove(missed);
        for labels in label
            .packages
            .iter_mut()
            .filter_map(|(_, labels)| labels.as_mut())
        {
            for label in &mut labels.survey.labels {
                label.places.retain(|place| place.span != missed.1);
            }
        }
    }
}
