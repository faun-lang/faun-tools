//! What a name is in each package that can use it.
//!
//! Each survey numbers what it finds anew. So a name is the same in two of
//! them where it is declared at the same place.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use faun_frontend::ModuleId;
use faun_frontend::survey::{Declared, DeclaredKind};
use faun_frontend::uses::Meaning;
use faun_syntax::Span;

use crate::analysis::{Analysis, Within};
use crate::packages::Sharing;
use crate::text::Text;
use crate::workspace::{Opened, Workspace};

pub(crate) struct Package {
    pub(crate) root: PathBuf,
    /// The modules that write the name, where an error could hide what it
    /// means. Those of the package that declares it are not among them, nor is
    /// one that an earlier package has too.
    pub(crate) modules: BTreeSet<PathBuf>,
    /// None where there are none of those, or the package cannot be surveyed.
    pub(crate) named: Option<Named>,
}

/// A name in one survey.
#[derive(Clone)]
pub(crate) struct Named {
    pub(crate) analysis: Rc<Analysis>,
    /// The module that declares it. A local's is the one it is in.
    pub(crate) home: ModuleId,
    /// Two for a type and its constructor with the type's spelling.
    pub(crate) meanings: Vec<Meaning>,
}

/// Where a name is declared, and as what.
struct Declaration {
    path: PathBuf,
    at: Span,
    is_public: bool,
    /// A bound can need a method, and `Shape.*` bring a constructor, where
    /// neither is written.
    is_member: bool,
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
            meanings: analysis.one_name(meaning),
        })
    }

    fn declarations(&self) -> Vec<Within<Declared>> {
        let meanings = self.meanings.iter();
        meanings
            .flat_map(|&meaning| self.analysis.declarations(meaning))
            .collect()
    }

    /// Every place that means it, in order.
    pub(crate) fn places(&self, with_declarations: bool) -> Vec<Within<Span>> {
        let home = self.home;
        let declared: BTreeSet<_> = match self.meanings[..] {
            [Meaning::Local(bound)] => BTreeSet::from([bound]),
            _ => (self.declarations().iter())
                .map(|declared| declared.at.name)
                .collect(),
        };
        let is_declared =
            |found: &Within<Span>| found.module == home && declared.contains(&found.at);
        let meanings = self.meanings.iter();
        let mut found: Vec<_> = meanings
            .flat_map(|&meaning| self.analysis.uses(home, meaning))
            .collect();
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
        let first = self.declarations().first()?.at;
        let module = self.analysis.survey.module(self.home);
        let public = &module.public;
        let is_method = first.owner.is_some() && first.kind != DeclaredKind::Constructor;
        let is_exported = |&meaning: &Meaning| match meaning {
            Meaning::Value(name) => public.values.values().any(|&value| value == name),
            Meaning::Type(name) => public.types.values().any(|found| found.canonical == name),
            Meaning::Constructor(name) => {
                public.constructors.values().flatten().any(|&of| of == name)
            }
            _ => false,
        };
        let mut exported = self.meanings.iter().copied().filter(is_exported);
        Some(Declaration {
            path: module.path.clone(),
            at: first.name,
            // Whoever has a value can call its methods.
            is_public: is_method || exported.clone().next().is_some(),
            is_member: is_method || exported.any(|of| matches!(of, Meaning::Constructor(_))),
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
            meanings: analysis.one_name(meaning),
            analysis: Rc::new(analysis),
            home,
        })
    }
}

/// The packages that can use what `named` is in the package of `path`, which
/// is the first.
pub(crate) fn packages(workspace: &mut Workspace, path: &Path, named: &Named) -> Vec<Package> {
    let mut own = Package {
        root: workspace.root_of(path),
        modules: BTreeSet::new(),
        named: Some(named.clone()),
    };
    let Some(declared) = named.shared(workspace) else {
        return vec![own];
    };
    let mut sharing = workspace.sharing(&declared.path);
    let home = sharing[0].root.clone();
    let mut known = Known {
        names: named.written().collect(),
        modules: BTreeSet::new(),
    };
    if own.root != home
        && let Some(at) = sharing.iter().position(|sharing| sharing.root == own.root)
    {
        own.modules = known.unread(workspace, sharing.remove(at).modules);
    }
    known.read(named);
    // The greatest say what the others are made of, which spares their surveys.
    sharing.sort_by_key(|Sharing { root, modules }| (*root != home, Reverse(modules.len())));
    let mut packages = vec![own];
    for sharing in sharing {
        if sharing.root != packages[0].root {
            let is_home = sharing.root == home;
            packages.extend(known.package(workspace, sharing, &declared, is_home));
        }
    }
    packages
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

    /// Surveys a package that shares the name's, if it could use the name. None
    /// where nothing it says could depend on what the name is.
    fn package(
        &mut self,
        workspace: &mut Workspace,
        Sharing { root, modules }: Sharing,
        declared: &Declaration,
        is_home: bool,
    ) -> Option<Package> {
        let mut modules = self.unread(workspace, modules);
        if modules.is_empty() {
            let is_affected = is_home || declared.is_member;
            return is_affected.then_some(Package {
                root,
                modules,
                named: None,
            });
        }
        let named = Named::in_package(workspace, &root, declared);
        if let Some(named) = &named {
            self.read(named);
            if is_home {
                modules.clear();
            }
        }
        Some(Package {
            root,
            modules,
            named,
        })
    }
}
