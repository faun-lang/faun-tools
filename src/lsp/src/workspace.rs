//! The files an editor has open, and what is known of their packages.

use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use faun_frontend::diagnostic::Location;
use faun_frontend::packages::{OpenFiles, Packages, resolve_open};
use faun_frontend::source::{SourceId, Sources};
use faun_frontend::survey::{survey, survey_labels};
use faun_frontend::{
    Diagnostic, ModuleId, Platform, built_in_shown, check_package_using, standard_path,
};
use faun_lint::Lint;
use faun_syntax::Span;
use rustc_hash::FxHashMap as HashMap;
use serde_json::{Value, json};

use crate::analysis::{Analysis, Within};
use crate::labels::Labels;
use crate::packages::{Search, Sharing, modules_under};
use crate::repair::{blank_at, repaired};
use crate::text::{Difference, Encoding, Text, bounds};
use crate::{Options, paths};

/// The standard library's own folder in a compile, where it is built in.
const BUILT_IN: &str = "<faun>";

/// The folder a diagnostic shows the standard library's modules in, wherever
/// they are.
pub(crate) const SHOWN: &str = "faun";

/// A survey blanks this many imports or definitions that keep a package from
/// loading before it gives up.
const LOAD_ROUNDS: usize = 30;

pub(crate) struct Document {
    pub(crate) text: Rc<Text>,
    pub(crate) version: Value,
    repaired: OnceCell<String>,
}

impl Document {
    pub(crate) fn new(text: Text, version: Value) -> Self {
        Self {
            text: Rc::new(text),
            version,
            repaired: OnceCell::new(),
        }
    }

    /// The text as a survey reads it.
    fn repaired(&self) -> &str {
        self.repaired.get_or_init(|| repaired(self.text.as_str()))
    }
}

/// The last survey of a package that succeeded, and the edit after which one
/// was last tried.
struct Known {
    tried: u64,
    analysis: Rc<Analysis>,
    /// Surveyed only once one is asked for.
    labels: OnceCell<Rc<Labels>>,
}

pub(crate) struct Checked {
    /// The error, or else the warnings.
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) lints: Vec<Lint>,
    /// What the package's files have, unless there is an error. The standard
    /// library's are left out.
    pub(crate) files: Option<OpenFiles>,
}

pub(crate) struct Workspace {
    pub(crate) options: Options,
    pub(crate) encoding: Encoding,
    pub(crate) folders: Vec<PathBuf>,
    pub(crate) documents: HashMap<PathBuf, Document>,
    roots: HashMap<PathBuf, PathBuf>,
    known: HashMap<PathBuf, Known>,
    /// The folders of the packages that a URL names.
    downloaded: BTreeSet<PathBuf>,
    /// Counts what could change an analysis.
    pub(crate) edits: u64,
}

/// An open file, in the last survey of its package.
#[derive(Clone, Copy)]
pub(crate) struct Opened<'a> {
    pub(crate) workspace: &'a Workspace,
    pub(crate) document: &'a Document,
    pub(crate) analysis: &'a Rc<Analysis>,
    pub(crate) module: ModuleId,
}

impl Workspace {
    pub(crate) fn new(options: Options) -> Self {
        Self {
            options,
            encoding: Encoding::default(),
            folders: Vec::new(),
            documents: HashMap::default(),
            roots: HashMap::default(),
            known: HashMap::default(),
            downloaded: BTreeSet::new(),
            edits: 0,
        }
    }

    pub(crate) fn open(&mut self, path: PathBuf, text: &str, version: Value) {
        let text = Text::new(text.to_owned(), self.encoding);
        self.documents.insert(path, Document::new(text, version));
        self.changed_on_disk();
    }

    /// Applies a `didChange`'s edits in order.
    pub(crate) fn edit(&mut self, path: &Path, changes: &[Value], version: Value) {
        let Some(document) = self.documents.get_mut(path) else {
            return;
        };
        let mut text = Text::clone(&document.text);
        for change in changes {
            if text.apply(change).is_none() {
                eprintln!("faun-lsp: an edit has no text or range: {change}");
            }
        }
        *document = Document::new(text, version);
        self.edits += 1;
    }

    pub(crate) fn close(&mut self, path: &Path) {
        self.documents.remove(path);
        self.changed_on_disk();
        let roots: Vec<_> = self.open_roots();
        self.known.retain(|root, _| roots.contains(root));
    }

    /// Files not open may have changed, and so which package a file is in.
    pub(crate) fn changed_on_disk(&mut self) {
        self.roots.clear();
        self.edits += 1;
    }

    /// The root modules of the open files' packages, but for the built-in
    /// standard library's, which has no errors to report.
    pub(crate) fn open_roots(&mut self) -> Vec<PathBuf> {
        let mut roots: Vec<_> = (self.documents.keys())
            .filter(|path| !path.starts_with(&self.options.standard))
            .cloned()
            .collect();
        roots = roots.iter().map(|path| self.root_of(path)).collect();
        roots.sort_unstable();
        roots.dedup();
        roots
    }

    pub(crate) fn root_of(&mut self, path: &Path) -> PathBuf {
        if path.starts_with(&self.options.standard) {
            return Path::new(BUILT_IN).join("faun.fn");
        }
        if let Some(root) = self.roots.get(path) {
            return root.clone();
        }
        let folders = self.folders.iter();
        let limit = folders
            .filter(|folder| path.starts_with(folder))
            .max_by_key(|folder| folder.as_os_str().len());
        let limit = limit.map(PathBuf::as_path);
        let root = self.search().root_of(path, limit);
        self.roots.insert(path.to_owned(), root.clone());
        root
    }

    fn search(&self) -> Search<impl Fn(&Path) -> Option<String>> {
        Search::new(|path| self.read(path))
    }

    /// A file's text, open or on disk.
    fn read(&self, path: &Path) -> Option<String> {
        let open = self.documents.get(path);
        let open = open.map(|open| open.text.as_str().to_owned());
        open.or_else(|| fs::read_to_string(path).ok())
    }

    pub(crate) fn text(&self, path: &Path) -> Option<Rc<Text>> {
        if let Some(open) = self.documents.get(path) {
            return Some(Rc::clone(&open.text));
        }
        let text = fs::read_to_string(path).ok()?;
        Some(Rc::new(Text::new(text, self.encoding)))
    }

    /// The package of the module at `path`, then the others that have it, of
    /// those with a root module in the editor's folders or an open file. A
    /// package with an open file is one of them.
    pub(crate) fn sharing(&mut self, path: &Path) -> Vec<Sharing> {
        let own = self.root_of(path);
        let mut files: BTreeSet<_> = self.open_roots().into_iter().collect();
        files.extend(self.folders.iter().flat_map(|folder| modules_under(folder)));
        files.remove(&own);
        self.search().sharing(path, &own, &files)
    }

    /// Whether a compile reads the module at `path` as the standard library's.
    pub(crate) fn is_standard(path: &Path) -> bool {
        path.starts_with(paths::canonical(&standard_path().with_file_name("")))
    }

    pub(crate) fn is_downloaded(&self, path: &Path) -> bool {
        self.downloaded
            .iter()
            .any(|folder| path.starts_with(folder))
    }

    /// `path` from the editor's folder that it is in.
    pub(crate) fn shortened<'a>(&self, path: &'a Path) -> &'a Path {
        let shorter = self
            .folders
            .iter()
            .filter_map(|folder| path.strip_prefix(folder).ok());
        let shortest = shorter.min_by_key(|path| path.as_os_str().len());
        shortest.unwrap_or(path)
    }

    /// The path a compile gives the file at `path`.
    fn module_path(&self, path: &Path) -> PathBuf {
        path.strip_prefix(&self.options.standard)
            .map_or_else(|_| path.to_owned(), |name| Path::new(BUILT_IN).join(name))
    }

    /// The file an editor can open for the module at `path`, written first
    /// where the module is built in.
    fn file_of(&self, path: &Path, text: &str) -> PathBuf {
        let Ok(name) = path.strip_prefix(BUILT_IN) else {
            return path.to_owned();
        };
        let file = self.options.standard.join(name);
        if fs::read_to_string(&file).is_ok_and(|written| written == text) {
            return file;
        }
        let folder = file.parent().unwrap_or(&self.options.standard);
        let written = fs::create_dir_all(folder).and_then(|()| fs::write(&file, text));
        if let Err(error) = written {
            eprintln!("faun-lsp: cannot write {}: {error}", file.display());
        }
        file
    }

    /// Whether a diagnostic shows a module as `path` that is in no file.
    pub(crate) fn is_built_in(path: &Path) -> bool {
        path.starts_with(SHOWN) && standard_path().starts_with(BUILT_IN)
    }

    /// The file an editor can open for the one a diagnostic shows as `path`.
    pub(crate) fn shown_file(&self, path: &Path) -> PathBuf {
        let Ok(name) = path.strip_prefix(SHOWN) else {
            return path.to_owned();
        };
        let path = standard_path().with_file_name("").join(name);
        let text = built_in_shown(&Path::new(SHOWN).join(name));
        let file = self.file_of(&path, text.unwrap_or_default());
        paths::canonical(&file)
    }

    pub(crate) fn uri_of(&self, analysis: &Analysis, module: ModuleId) -> String {
        let path = &analysis.survey.module(module).path;
        paths::uri_of(&self.file_of(path, analysis.survey.source(module).text()))
    }

    /// Where surveyed text is in the editor's.
    pub(crate) fn range(&self, analysis: &Analysis, within: Within<Span>) -> Option<Value> {
        let Within { module, at } = within;
        let surveyed = analysis.text(module);
        let path = &analysis.survey.module(module).path;
        let Some(open) = self.documents.get(path) else {
            return Some(surveyed.range(at));
        };
        let moved = if Rc::ptr_eq(surveyed, &open.text) {
            None
        } else {
            Difference::between(surveyed.as_str(), open.text.as_str())
        };
        let Some(moved) = moved else {
            return Some(surveyed.range(at));
        };
        let (start, end) = bounds(at);
        let at = Span::new(moved.to_new(start)?, moved.to_new(end)?);
        Some(open.text.range(at))
    }

    pub(crate) fn location(&self, analysis: &Analysis, within: Within<Span>) -> Option<Value> {
        let uri = self.uri_of(analysis, within.module);
        Some(json!({ "uri": uri, "range": self.range(analysis, within)? }))
    }

    /// Where `places` of `module` are, in the text that the label survey read.
    pub(crate) fn label_locations(
        &self,
        labels: &Labels,
        module: ModuleId,
        places: impl IntoIterator<Item = Span>,
    ) -> Vec<Value> {
        let path = &labels.survey.module(module).path;
        let text = labels.survey.source(module).text();
        let uri = paths::uri_of(&self.file_of(path, text));
        let text = Text::new(text.to_owned(), self.encoding);
        let places = places.into_iter();
        places
            .map(|at| json!({ "uri": uri, "range": text.range(at) }))
            .collect()
    }

    /// Whether a survey is of the texts the editor has.
    pub(crate) fn is_current(&self, analysis: &Analysis) -> bool {
        let mut documents = self.documents.iter();
        documents.all(|(path, document)| {
            let module = analysis.module(&self.module_path(path));
            module.is_none_or(|module| Rc::ptr_eq(analysis.text(module), &document.text))
        })
    }

    /// The files a compile reads in place of those on disk.
    pub(crate) fn unsaved(&self) -> OpenFiles {
        self.read_with(|document| document.text.as_str())
    }

    fn read_with(&self, text: impl Fn(&Document) -> &str) -> OpenFiles {
        let documents = self.documents.iter();
        documents
            .filter(|(path, _)| !path.starts_with(&self.options.standard))
            .map(|(path, document)| (path.clone(), text(document).to_owned()))
            .collect()
    }

    pub(crate) fn opened(&mut self, path: &Path) -> Option<Opened<'_>> {
        self.documents.get(path)?;
        let root = self.root_of(path);
        self.refresh(&root);
        let analysis = &self.known.get(&root)?.analysis;
        Some(Opened {
            workspace: self,
            document: &self.documents[path],
            analysis,
            module: analysis.module(&self.module_path(path))?,
        })
    }

    /// Surveys each open package again if an edit could have changed it.
    pub(crate) fn refresh_all(&mut self) {
        for root in self.open_roots() {
            self.refresh(&root);
        }
    }

    pub(crate) fn analyses(&self) -> impl Iterator<Item = &Analysis> {
        self.known.values().map(|known| &*known.analysis)
    }

    fn refresh(&mut self, root: &Path) {
        let is_current = |known: &Known| known.tried == self.edits;
        if self.known.get(root).is_some_and(is_current) {
            return;
        }
        let analysis = self.survey_open(root);
        let tried = self.edits;
        if let Some(analysis) = analysis {
            let known = Known {
                tried,
                analysis: Rc::new(analysis),
                labels: OnceCell::new(),
            };
            self.known.insert(root.to_owned(), known);
        } else if let Some(known) = self.known.get_mut(root) {
            known.tried = tried;
        }
    }

    /// Surveys the package at `root` as the editor has it.
    pub(crate) fn survey_open(&mut self, root: &Path) -> Option<Analysis> {
        let open = self.read_with(Document::repaired);
        let (survey, _) = self.survey(root, open, survey)?;
        Some(Analysis::new(survey, &self.texts(), self.encoding))
    }

    /// The labels of the package that the open file at `path` is in.
    pub(crate) fn labels(&mut self, path: &Path) -> Option<Rc<Labels>> {
        let root = self.root_of(path);
        self.refresh(&root);
        if let Some(labels) = self.known.get(&root)?.labels.get() {
            return Some(Rc::clone(labels));
        }
        let labels = Rc::new(self.survey_labels(&root)?);
        Some(Rc::clone(self.known[&root].labels.get_or_init(|| labels)))
    }

    /// Finds the labels of the package at `root` as the editor has it.
    pub(crate) fn survey_labels(&mut self, root: &Path) -> Option<Labels> {
        let open = self.read_with(Document::repaired);
        let mut labels = self.analyze_labels(root, open)?;
        labels.is_certain &= labels.survey.modules().iter().all(|module| {
            let open = self.documents.get(&module.path);
            open.is_none_or(|open| open.repaired() == open.text.as_str())
        });
        Some(labels)
    }

    /// Finds the labels of the package at `root` with `open` in place of the
    /// files the editor has.
    pub(crate) fn analyze_labels(&mut self, root: &Path, open: OpenFiles) -> Option<Labels> {
        let before = open.clone();
        let (survey, after) = self.survey(root, open, survey_labels)?;
        Some(Labels {
            is_certain: survey.is_certain && before == after,
            survey,
        })
    }

    fn texts(&self) -> HashMap<PathBuf, Rc<Text>> {
        let documents = self.documents.iter();
        documents
            .map(|(path, document)| (self.module_path(path), Rc::clone(&document.text)))
            .collect()
    }

    /// Surveys the package of `path` as if its text were `text`, which
    /// parses.
    pub(crate) fn survey_with(&mut self, path: &Path, text: &str) -> Option<(Analysis, ModuleId)> {
        let root = self.root_of(path);
        let mut open = self.read_with(Document::repaired);
        let module = self.module_path(path);
        if module == path {
            open.insert(module.clone(), text.to_owned());
        }
        let analysis = self.analyze(&root, open)?;
        let module = analysis.module(&module)?;
        Some((analysis, module))
    }

    /// Surveys the package at `root` with `open` in place of the files the
    /// editor has.
    pub(crate) fn analyze(&mut self, root: &Path, open: OpenFiles) -> Option<Analysis> {
        let (survey, _) = self.survey(root, open, survey)?;
        Some(Analysis::new(survey, &HashMap::default(), self.encoding))
    }

    /// Surveys with `survey`, and returns the texts it read, some of them
    /// blanked where they keep the package from loading.
    fn survey<T>(
        &mut self,
        root: &Path,
        mut open: OpenFiles,
        survey: impl Fn(&Path, &Platform, Packages) -> Result<T, Diagnostic>,
    ) -> Option<(T, OpenFiles)> {
        for _ in 0..LOAD_ROUNDS {
            let attempt = caught(|| {
                let packages = if root.starts_with(BUILT_IN) {
                    Packages::default()
                } else {
                    self.resolve(root, open.clone())?
                };
                survey(root, &self.options.platform, packages)
            })?;
            let error = match attempt {
                Ok(survey) => return Some((survey, open)),
                Err(error) => error,
            };
            if !blank_error(&mut open, error.location()?) {
                eprintln!(
                    "faun-lsp: cannot analyze {}: {}",
                    root.display(),
                    error.message
                );
                return None;
            }
        }
        None
    }

    pub(crate) fn resolve(&mut self, root: &Path, open: OpenFiles) -> Result<Packages, Diagnostic> {
        let packages = resolve_open(root, &mut *self.options.fetch, open)?;
        let urls = packages.tree.iter();
        let roots = urls.filter_map(|used| packages.root(&used.written)?.parent());
        self.downloaded.extend(roots.map(paths::canonical));
        Ok(packages)
    }

    /// The error that keeps the package at `root` from compiling, with `open`
    /// in place of the files the editor has.
    pub(crate) fn error(&mut self, root: &Path, open: OpenFiles) -> Option<Diagnostic> {
        let checked = caught(|| {
            let packages = self.resolve(root, open)?;
            check_package_using(root, &self.options.platform, packages)
        });
        let panicked = || Err(Diagnostic::new("the compiler panicked"));
        checked.unwrap_or_else(panicked).err()
    }

    /// What `faun check` and `faun-lint` say of the package at `root`. None
    /// where the compiler panicked.
    pub(crate) fn check(&mut self, root: &Path, open: OpenFiles) -> Option<Checked> {
        let mut lints = Vec::new();
        let checked = caught(|| {
            let packages = self.resolve(root, open)?;
            check(root, &self.options.platform, packages, &mut lints)
        })?;
        let (diagnostics, files) = match checked {
            Ok((warnings, files)) => (warnings, Some(files)),
            Err(error) => (vec![error], None),
        };
        Some(Checked {
            diagnostics,
            lints,
            files,
        })
    }
}

impl Opened<'_> {
    /// The offset in the surveyed text of a position in the editor's.
    pub(crate) fn offset(&self, position: &Value) -> Option<usize> {
        let offset = self.document.text.offset(position)?;
        let surveyed = self.analysis.text(self.module);
        if Rc::ptr_eq(surveyed, &self.document.text) {
            return Some(offset);
        }
        let moved = Difference::between(surveyed.as_str(), self.document.text.as_str());
        moved.map_or(Some(offset), |moved| moved.to_old(offset))
    }

    /// Where surveyed text is in the editor's.
    pub(crate) fn range(&self, within: Within<Span>) -> Option<Value> {
        self.workspace.range(self.analysis, within)
    }

    pub(crate) fn location(&self, within: Within<Span>) -> Option<Value> {
        self.workspace.location(self.analysis, within)
    }
}

/// Does what `faun check` does, and lints the package if its types are right.
/// Returns its warnings, and what its files have.
fn check(
    root: &Path,
    platform: &Platform,
    packages: Packages,
    lints: &mut Vec<Lint>,
) -> Result<(Vec<Diagnostic>, OpenFiles), Diagnostic> {
    let resolved = faun_frontend::resolve_package(root, platform, packages)?;
    let files = files_of(&resolved.context().sources);
    let checked = faun_frontend::check_resolved(resolved)?;
    *lints = caught(|| faun_lint::lint(&checked)).unwrap_or_default();
    let lowered = faun_frontend::lower_checked(checked, platform)?;
    Ok((lowered.warnings, files))
}

fn files_of(sources: &Sources) -> OpenFiles {
    let sources = (0..).map_while(|index| sources.get(SourceId::new(index)));
    sources
        .filter(|source| !source.name().starts_with(SHOWN))
        .map(|source| (paths::canonical(source.name()), source.text().to_owned()))
        .collect()
}

fn blank_error(open: &mut OpenFiles, location: &Location) -> bool {
    let path = paths::canonical(&location.path);
    if !open.contains_key(&path) {
        let Ok(text) = fs::read_to_string(&path) else {
            return false;
        };
        open.insert(path.clone(), text);
    }
    open.get_mut(&path).is_some_and(|text| {
        let fixed = repaired(text);
        let is_syntax = fixed != *text;
        *text = fixed;
        is_syntax || blank_at(text, location)
    })
}

/// A panic is a bug of the compiler's, which prints it. The server goes on
/// with what it last knew.
fn caught<T>(analyze: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(analyze)).ok()
}
