//! What a name is in each package that can use it.
//!
//! Each survey numbers what it finds anew. So a name is the same in two of
//! them where it is declared at the same place.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use faun_frontend::ModuleId;
use faun_frontend::survey::DeclaredKind;
use faun_frontend::uses::Meaning;
use faun_syntax::Span;

use crate::analysis::{Analysis, Within};
use crate::packages::Sharing;
use crate::text::Text;
use crate::workspace::{Opened, Workspace};

/// A name in one survey.
#[derive(Clone)]
pub(crate) struct Named {
    pub(crate) analysis: Rc<Analysis>,
    /// The module that declares it. A local's is the one it is in.
    pub(crate) home: ModuleId,
    pub(crate) meaning: Meaning,
}

/// Where a name is declared, and as what.
struct Declaration {
    path: PathBuf,
    at: Span,
    is_public: bool,
}

impl Named {
    pub(crate) fn at(opened: &Opened<'_>, offset: usize) -> Option<Self> {
        let Opened {
            analysis, module, ..
        } = *opened;
        let meaning = analysis.use_at(module, offset)?.meaning;
        let declarations = analysis.declarations(meaning);
        Some(Self {
            analysis: Rc::clone(analysis),
            home: declarations.first().map_or(module, |found| found.module),
            meaning,
        })
    }

    /// Every place that means it, in order.
    pub(crate) fn places(&self, with_declarations: bool) -> Vec<Within<Span>> {
        let Self {
            ref analysis,
            home,
            meaning,
        } = *self;
        let declared: Vec<_> = match meaning {
            Meaning::Local(bound) => vec![bound],
            _ => (analysis.declarations(meaning).iter())
                .map(|declared| declared.at.name)
                .collect(),
        };
        let is_declared =
            |found: &Within<Span>| found.module == home && declared.contains(&found.at);
        let mut found = analysis.uses(home, meaning);
        found.retain(|found| !is_declared(found));
        if with_declarations {
            found.extend(declared.iter().map(|&at| Within { module: home, at }));
        }
        found.sort_unstable_by_key(|found| (found.module, found.at));
        found
    }

    /// What it is written as: its own name, and those that imports give it.
    fn written(&self) -> impl Iterator<Item = String> {
        self.places(true).into_iter().map(|Within { module, at }| {
            let source = self.analysis.survey.source(module);
            at.text(source.text()).to_owned()
        })
    }

    /// None for a local, a module or a field.
    fn declaration(&self) -> Option<Declaration> {
        let declarations = self.analysis.declarations(self.meaning);
        let first = declarations.first()?.at;
        let module = self.analysis.survey.module(self.home);
        let public = &module.public;
        let is_method = first.owner.is_some() && first.kind != DeclaredKind::Constructor;
        let is_exported = match self.meaning {
            Meaning::Value(name) => public.values.values().any(|&value| value == name),
            Meaning::Type(name) => public.types.values().any(|found| found.canonical == name),
            Meaning::Constructor(name) => {
                public.constructors.values().flatten().any(|&of| of == name)
            }
            _ => false,
        };
        Some(Declaration {
            path: module.path.clone(),
            at: first.name,
            // Whoever has a value can call its methods.
            is_public: is_method || is_exported,
        })
    }

    /// Where it is declared, if another package could use it. Every package
    /// can use the standard library, so none is searched for its names.
    fn shared(&self, workspace: &Workspace) -> Option<Declaration> {
        let declared = self.declaration()?;
        let is_shared = declared.is_public
            && !Workspace::is_standard(&declared.path)
            && workspace.is_current(&self.analysis);
        is_shared.then_some(declared)
    }

    /// What is `declared`, in the package at `root`.
    fn in_package(workspace: &mut Workspace, root: &Path, declared: &Declaration) -> Option<Self> {
        let analysis = workspace.survey_open(root)?;
        let home = analysis.module(&declared.path)?;
        let mut uses = analysis.survey.names(home)?.uses.iter();
        let meaning = uses.find(|found| found.span == declared.at)?.meaning;
        Some(Self {
            analysis: Rc::new(analysis),
            home,
            meaning,
        })
    }
}

/// What `named` is in the package of `path`, and in each other that uses it.
pub(crate) fn packages(workspace: &mut Workspace, named: &Named) -> Vec<Named> {
    let mut found = vec![named.clone()];
    let Some(declared) = named.shared(workspace) else {
        return found;
    };
    let mut known = Known {
        names: BTreeSet::new(),
        modules: BTreeSet::new(),
    };
    known.read(named);
    let mut sharing = workspace.sharing(&declared.path);
    // The greatest say what the others are made of, which spares their surveys.
    sharing.sort_by_key(|sharing| Reverse(sharing.modules.len()));
    for Sharing { root, modules } in sharing {
        if known.unread(workspace, modules).is_empty() {
            continue;
        }
        if let Some(named) = Named::in_package(workspace, &root, &declared) {
            known.read(&named);
            found.push(named);
        }
    }
    found
}

/// What the packages surveyed so far say of a name.
struct Known {
    /// Each name it is written as.
    names: BTreeSet<String>,
    modules: BTreeSet<PathBuf>,
}

impl Known {
    fn read(&mut self, named: &Named) {
        self.names.extend(named.written());
        let modules = named.analysis.survey.modules().iter();
        let modules = modules.map(|module| module.path.clone());
        self.modules.extend(modules);
    }

    /// Those of `modules` that could use the name, and are in no package
    /// surveyed yet.
    fn unread(&self, workspace: &Workspace, mut modules: BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
        let is_written = |text: Rc<Text>| {
            let mut names = self.names.iter();
            names.any(|name| text.as_str().contains(name))
        };
        modules.retain(|path| {
            !self.modules.contains(path) && workspace.text(path).is_some_and(is_written)
        });
        modules
    }
}
