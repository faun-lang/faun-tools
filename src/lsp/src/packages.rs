//! Which package a file belongs to.
//!
//! A module does not name its package, whose root module names the imports
//! that reach it. So the root is looked for beside the file and above it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use faun_syntax::ast::Item;
use faun_syntax::parse_lenient;
use rustc_hash::FxHashMap as HashMap;

/// A folder of more modules than this is not searched.
const MOST_MODULES: usize = 500;

/// What the start of a search needs to know of a module.
#[derive(Clone, Debug, Default)]
struct Outline {
    has_header: bool,
    has_main: bool,
    /// Each import's path, from the package's folder, without an extension.
    imports: Vec<PathBuf>,
}

impl Outline {
    fn of(text: &str) -> Self {
        let (module, _) = parse_lenient(text);
        let mut outline = Self::default();
        for item in &module.items {
            match item {
                Item::Header(_) => outline.has_header = true,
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

/// The likelier root is the greater.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Likelihood {
    has_header: bool,
    has_main: bool,
    is_named_main: bool,
    reached: usize,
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
        let mut reached = BTreeSet::from([root.to_owned()]);
        let mut left = vec![root.to_owned()];
        while let Some(module) = left.pop() {
            for import in self.outline(&module).imports {
                let path = folder.join(&import);
                // `a.b` is `a/b.fn` or `a/b/b.fn`.
                let within = path.join(import.file_name().unwrap_or_default());
                for path in [path, within].map(|path| path.with_extension("fn")) {
                    if !reached.contains(&path) && path.is_file() {
                        reached.insert(path.clone());
                        left.push(path);
                    }
                }
            }
        }
        let outline = self.outline(root);
        reached.contains(file).then(|| Likelihood {
            has_header: outline.has_header,
            has_main: outline.has_main,
            is_named_main: root.file_name().is_some_and(|name| name == "main.fn"),
            reached: reached.len(),
        })
    }
}

/// In order, so that a search finds the same root each time.
fn modules_in(folder: &Path) -> Vec<PathBuf> {
    let entries = folder.read_dir().into_iter().flatten().flatten();
    let paths = entries.map(|entry| entry.path());
    let mut modules: Vec<_> = paths
        .filter(|path| path.extension().is_some_and(|extension| extension == "fn"))
        .collect();
    if modules.len() > MOST_MODULES {
        return Vec::new();
    }
    modules.sort_unstable();
    modules
}
