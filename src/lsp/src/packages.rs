//! Which package a file belongs to.
//!
//! A module does not name its package, whose root module names the imports
//! that reach it. So the root is looked for beside the file and above it.
//!
//! Nor does a package name those that depend on it, whose headers name it. So
//! they are looked for in the folders the editor has.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use faun_syntax::ast::{HeaderDecl, HeaderValue, Item, Module};
use faun_syntax::literal::decode_text;
use faun_syntax::parse_lenient;
use rustc_hash::FxHashMap as HashMap;

use crate::paths::canonical;

/// A folder of more modules than this is not searched.
const MOST_MODULES: usize = 500;

/// What the start of a search needs to know of a module.
#[derive(Clone, Debug, Default)]
struct Outline {
    has_header: bool,
    has_main: bool,
    /// Each import's path, from the package's folder, without an extension.
    imports: Vec<PathBuf>,
    /// The path of each package its header names, from the same folder.
    dependencies: Vec<PathBuf>,
}

impl Outline {
    fn of(text: &str) -> Self {
        let (module, _) = parse_lenient(text);
        let mut outline = Self::default();
        for item in &module.items {
            match item {
                Item::Header(header) => {
                    outline.has_header = true;
                    outline.dependencies = dependencies(&module, header, text);
                }
                Item::Signature(signature) if signature.name.text(text) == "main!" => {
                    outline.has_main = true;
                }
                Item::Clause(clause) if clause.name.text(text) == "main!" => {
                    outline.has_main = true;
                }
                Item::Import(import) => {
                    let path = module.tree[import.path].iter();
                    let path: PathBuf = path.map(|name| name.text(text)).collect();
                    outline.imports.push(path);
                }
                _ => {}
            }
        }
        outline
    }
}

/// A URL is among them, and is the path of no file.
fn dependencies(module: &Module, header: &HeaderDecl, text: &str) -> Vec<PathBuf> {
    let fields = module.tree[header.fields].iter();
    let packages = fields.filter_map(|field| match field.value {
        HeaderValue::Packages(packages) => Some(&module.tree[packages]),
        HeaderValue::Text(_) => None,
    });
    let paths = packages.flatten().map(|package| &module.tree[package.path]);
    paths
        .map(|parts| {
            let parts = parts.iter().map(|part| decode_text(part.text(text)));
            PathBuf::from(parts.flatten().collect::<String>())
        })
        .collect()
}

/// The likelier root is the greater.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Likelihood {
    has_header: bool,
    has_main: bool,
    is_named_main: bool,
    reached: usize,
}

/// A package that has some module, or depends on the package that does.
#[derive(Debug)]
pub(crate) struct Sharing {
    pub(crate) root: PathBuf,
    /// The modules it is made of, its dependencies' with them, but for those
    /// of the package it shares.
    pub(crate) modules: BTreeSet<PathBuf>,
}

pub(crate) struct Search<R> {
    /// A file's text, open or on disk.
    read: R,
    outlines: HashMap<PathBuf, Outline>,
}

impl<R: Fn(&Path) -> Option<String>> Search<R> {
    pub(crate) fn new(read: R) -> Self {
        Self {
            read,
            outlines: HashMap::default(),
        }
    }

    /// The root module of the package that `file` is in: itself, where no
    /// module up to `limit` imports it.
    pub(crate) fn root_of(&mut self, file: &Path, limit: Option<&Path>) -> PathBuf {
        let own = self.outline(file);
        if own.has_header || own.has_main {
            return file.to_owned();
        }
        let mut best: Option<(Likelihood, PathBuf)> = None;
        for folder in file.ancestors().skip(1) {
            for module in modules_in(folder) {
                if module == file {
                    continue;
                }
                let found = self.likelihood(&module, folder, file);
                if let Some(found) = found
                    && best.as_ref().is_none_or(|(best, _)| found > *best)
                {
                    best = Some((found, module));
                }
            }
            if limit.is_none_or(|limit| !folder.starts_with(limit) || folder == limit) {
                break;
            }
        }
        best.map_or_else(|| file.to_owned(), |(_, root)| root)
    }

    fn outline(&mut self, module: &Path) -> Outline {
        if let Some(outline) = self.outlines.get(module) {
            return outline.clone();
        }
        let text = (self.read)(module).unwrap_or_default();
        let outline = Outline::of(&text);
        self.outlines.insert(module.to_owned(), outline.clone());
        outline
    }

    /// None where `root`'s imports do not reach `file`.
    fn likelihood(&mut self, root: &Path, folder: &Path, file: &Path) -> Option<Likelihood> {
        let reached = self.imported(root, folder);
        let outline = self.outline(root);
        reached.contains(file).then(|| Likelihood {
            has_header: outline.has_header,
            has_main: outline.has_main,
            is_named_main: root.file_name().is_some_and(|name| name == "main.fn"),
            reached: reached.len(),
        })
    }

    /// `root` and what its imports reach in `folder`.
    fn imported(&mut self, root: &Path, folder: &Path) -> BTreeSet<PathBuf> {
        let mut reached = BTreeSet::from([root.to_owned()]);
        let mut left = vec![root.to_owned()];
        while let Some(module) = left.pop() {
            for import in self.outline(&module).imports {
                for path in module_files(&folder.join(import)) {
                    if !reached.contains(&path) && path.is_file() {
                        reached.insert(path.clone());
                        left.push(path);
                    }
                }
            }
        }
        reached
    }

    /// Every module of the package at `root`, its dependencies' with them.
    fn modules(&mut self, root: &Path) -> BTreeSet<PathBuf> {
        let mut modules = BTreeSet::new();
        let mut roots = BTreeSet::from([root.to_owned()]);
        let mut left = vec![root.to_owned()];
        while let Some(root) = left.pop() {
            let folder = root.parent().unwrap_or(&root);
            modules.append(&mut self.imported(&root, folder));
            for dependency in self.outline(&root).dependencies {
                let files = module_files(&folder.join(dependency)).into_iter();
                for path in files.filter(|path| path.is_file()) {
                    let path = canonical(&path);
                    if roots.insert(path.clone()) {
                        left.push(path);
                    }
                }
            }
        }
        modules
    }

    /// The package at `own`, which `module` is in, then each with a root module
    /// among `files` that has `module` too.
    pub(crate) fn sharing<'a>(
        &mut self,
        module: &Path,
        own: &Path,
        files: impl IntoIterator<Item = &'a PathBuf>,
    ) -> Vec<Sharing> {
        let own = Sharing {
            root: own.to_owned(),
            modules: self.modules(own),
        };
        let mut found = Vec::new();
        for root in files {
            if !self.can_share(root, module) {
                continue;
            }
            let mut modules = self.modules(root);
            if modules.contains(module) {
                modules.retain(|module| !own.modules.contains(module));
                let root = root.clone();
                found.push(Sharing { root, modules });
            }
        }
        found.insert(0, own);
        found
    }

    /// Whether a file is a root module that could reach `module`: its header
    /// names dependencies, or it is in a folder above.
    fn can_share(&mut self, file: &Path, module: &Path) -> bool {
        let is_above = file
            .parent()
            .is_some_and(|folder| module.starts_with(folder));
        // Most files are neither, and need not be parsed.
        let names_any = || (self.read)(file).is_some_and(|text| text.contains("uses"));
        if !is_above && !names_any() {
            return false;
        }
        let outline = self.outline(file);
        let is_root = outline.has_header || outline.has_main;
        !outline.dependencies.is_empty() || (is_above && is_root)
    }
}

/// The files that the module at `path`, which has no extension, can be in:
/// `a/b.fn` or `a/b/b.fn`.
fn module_files(path: &Path) -> [PathBuf; 2] {
    let within = path.join(path.file_name().unwrap_or_default());
    [path, &within].map(|path| path.with_extension("fn"))
}

/// The modules in `folder` and those below it, but for hidden folders and those
/// that a build or a package manager fills.
pub(crate) fn modules_under(folder: &Path) -> Vec<PathBuf> {
    let mut modules = Vec::new();
    let mut left = vec![folder.to_owned()];
    while let Some(folder) = left.pop() {
        for entry in folder.read_dir().into_iter().flatten().flatten() {
            let path = entry.path();
            // A link's own type, so none is followed out of the folder or
            // round in it.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && !is_skipped(&path) {
                left.push(path);
            } else if kind.is_file() && is_module(&path) {
                modules.push(path);
            }
        }
    }
    modules
}

fn is_skipped(folder: &Path) -> bool {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    name.starts_with('.') || ["target", "node_modules"].contains(&&*name)
}

fn is_module(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "fn")
}

/// In order, so that a search finds the same root each time.
fn modules_in(folder: &Path) -> Vec<PathBuf> {
    let entries = folder.read_dir().into_iter().flatten().flatten();
    let paths = entries.map(|entry| entry.path());
    let mut modules: Vec<_> = paths.filter(|path| is_module(path)).collect();
    if modules.len() > MOST_MODULES {
        return Vec::new();
    }
    modules.sort_unstable();
    modules
}
