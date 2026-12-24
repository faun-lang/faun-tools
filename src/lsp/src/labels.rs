//! Fields of records and tags of unions, in every package that can use them.
//!
//! No declaration names one, so it is known by where it is written. The
//! frontend says which places a package's types make one. Another package can
//! write it too, or make one of two, so each that has a place is asked.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use faun_frontend::ModuleId;
use faun_frontend::ast::Module;
use faun_frontend::modules::LoadedModule;
use faun_frontend::survey::{Label, LabelSurvey};
use faun_syntax::Span;
use faun_syntax::ast::{DataRepresentation, Item, Tree, Type, TypeId};

use crate::analysis::Within;
use crate::text::{bounds, contains};
use crate::workspace::Workspace;

/// The labels of one package.
pub(crate) struct Labels {
    pub(crate) survey: LabelSurvey,
    /// Whether no error can hide that two of them are one.
    pub(crate) is_certain: bool,
}

/// Where a label is written, by file.
pub(crate) type Places = BTreeSet<(PathBuf, Span)>;

impl Labels {
    pub(crate) fn module(&self, path: &Path) -> Option<ModuleId> {
        let mut modules = self.survey.modules().iter();
        Some(modules.find(|module| module.path == path)?.id)
    }

    /// The label at `offset`, or that ends there, and where it is.
    pub(crate) fn at(&self, module: ModuleId, offset: usize) -> Option<(&Label, Span)> {
        self.survey.labels.iter().find_map(|label| {
            let mut places = label.places.iter();
            let place = places.find(|place| {
                let (start, end) = bounds(place.span);
                place.module == module && start <= offset && offset <= end
            })?;
            Some((label, place.span))
        })
    }

    pub(crate) fn places(&self, label: &Label) -> Places {
        let places = label.places.iter();
        places
            .map(|place| (self.survey.module(place.module).path.clone(), place.span))
            .collect()
    }

    /// The labels that have any of `places`.
    pub(crate) fn of(&self, places: &Places) -> Vec<&Label> {
        let written = places.iter().filter_map(|(path, span)| {
            let module = self.module(path)?;
            Some((module, *span))
        });
        let written: BTreeSet<_> = written.collect();
        let labels = self.survey.labels.iter();
        labels
            .filter(|label| {
                let mut places = label.places.iter();
                places.any(|place| written.contains(&(place.module, place.span)))
            })
            .collect()
    }

    /// Where a type's declaration lists `label`, if only one does. A record
    /// that no type is declared for can be written in many signatures.
    pub(crate) fn listed(&self, label: &Label) -> Option<Within<Span>> {
        let mut listed = label.places.iter().filter(|place| {
            let syntax = &self.survey.module(place.module).syntax;
            declared_types(syntax).any(|ty| contains(syntax.tree[ty].span(), place.span))
        });
        let only = listed.next()?;
        let at = Within {
            module: only.module,
            at: only.span,
        };
        listed.next().is_none().then_some(at)
    }

    /// The field or tag that a type's declaration lists at `listed`, with the
    /// types that it writes there.
    pub(crate) fn written(&self, listed: Within<Span>) -> Option<String> {
        let syntax = &self.survey.module(listed.module).syntax;
        let source = self.survey.source(listed.module).text();
        declared_types(syntax).find_map(|ty| written_in(&syntax.tree, ty, listed.at, source))
    }
}

fn written_in(tree: &Tree, ty: TypeId, label: Span, source: &str) -> Option<String> {
    let text = |ty: TypeId| tree[ty].span().text(source);
    let within = match tree[ty] {
        Type::Named { arguments, .. } => tree[arguments].to_vec(),
        Type::Tuple { members, .. } => tree[members].to_vec(),
        Type::Function {
            parameters, result, ..
        } => [&tree[parameters], &[result]].concat(),
        Type::Record { fields, .. } => {
            let fields = &tree[fields];
            if let Some(field) = fields.iter().find(|field| field.name.0 == label) {
                return Some(format!("{} : {}", label.text(source), text(field.ty)));
            }
            fields.iter().map(|field| field.ty).collect()
        }
        Type::Variants { constructors, .. } => {
            let tags = &tree[constructors];
            if let Some(tag) = tags.iter().find(|tag| tag.name.0 == label) {
                let types: Vec<_> = tree[tag.fields].iter().map(|&ty| text(ty)).collect();
                let name = label.text(source);
                return Some(match types.as_slice() {
                    [] => name.to_owned(),
                    types => format!("{name}({})", types.join(", ")),
                });
            }
            let types = tags.iter().flat_map(|tag| &tree[tag.fields]);
            types.copied().collect()
        }
        Type::Hole { .. } => return None,
    };
    let mut within = within.into_iter();
    within.find_map(|ty| written_in(tree, ty, label, source))
}

fn declared_types(syntax: &Module) -> impl Iterator<Item = TypeId> {
    let tree = &syntax.tree;
    syntax.items.iter().flat_map(|item| match item {
        Item::Alias(alias) => vec![alias.ty],
        Item::Data(data) => match data.representation {
            DataRepresentation::Wrapper(wrapped) => vec![wrapped],
            DataRepresentation::Sum(constructors) => (tree[constructors].iter())
                .flat_map(|constructor| &tree[constructor.fields])
                .copied()
                .collect(),
        },
        _ => Vec::new(),
    })
}

/// The tag with its alias's own name that `Bad = [Bad(Nat)]` lists, and that
/// name. The two are one name to whoever reads them.
pub(crate) fn tags_of_aliases(module: &LoadedModule, text: &str) -> Vec<(Span, Span)> {
    let tree = &module.syntax.tree;
    let named = module.syntax.items.iter().filter_map(|item| {
        let Item::Alias(alias) = item else {
            return None;
        };
        let Type::Variants { constructors, .. } = tree[alias.ty] else {
            return None;
        };
        let mut tags = tree[constructors].iter().map(|tag| tag.name);
        let tag = tags.find(|tag| tag.text(text) == alias.name.text(text))?;
        Some((tag.0, alias.name.0))
    });
    named.collect()
}

/// A label, in each package that can use it.
pub(crate) struct SharedLabel {
    pub(crate) places: Places,
    /// Whether the checked standard library has it too, which has no places.
    pub(crate) is_library: bool,
    /// By root module. The first is the one it is asked from.
    pub(crate) packages: Vec<(PathBuf, Option<Labels>)>,
}

impl SharedLabel {
    /// Finds what is written at `start` in the package at `root`.
    pub(crate) fn find(workspace: &mut Workspace, root: PathBuf, start: (PathBuf, Span)) -> Self {
        let mut found = Self {
            places: Places::from([start]),
            is_library: false,
            packages: Vec::new(),
        };
        let mut read = BTreeSet::new();
        found.ask(workspace, root, &mut read);
        // A package can write the label in a module that more packages have.
        let mut searched = BTreeSet::new();
        while let Some(path) = found.unsearched(&searched) {
            // Every package has the standard library's modules.
            if !Workspace::is_standard(&path) {
                let mut sharing = workspace.sharing(&path);
                // The greatest say what the others are made of.
                sharing.sort_by_key(|sharing| Reverse(sharing.modules.len()));
                for sharing in sharing {
                    let is_asked = |(root, _): &(PathBuf, _)| *root == sharing.root;
                    if !sharing.modules.is_subset(&read) && !found.packages.iter().any(is_asked) {
                        found.ask(workspace, sharing.root, &mut read);
                    }
                }
            }
            searched.insert(path);
        }
        found
    }

    /// What each package says.
    pub(crate) fn labels(&self) -> impl Iterator<Item = &Labels> {
        self.packages
            .iter()
            .filter_map(|(_, labels)| labels.as_ref())
    }

    fn unsearched(&self, searched: &BTreeSet<PathBuf>) -> Option<PathBuf> {
        let mut paths = self.places.iter().map(|(path, _)| path);
        paths.find(|path| !searched.contains(*path)).cloned()
    }

    /// Adds what the package at `root` says, and to `read` the modules that no
    /// package can say more of.
    fn ask(&mut self, workspace: &mut Workspace, root: PathBuf, read: &mut BTreeSet<PathBuf>) {
        let labels = workspace.survey_labels(&root);
        if let Some(labels) = &labels
            && labels.is_certain
        {
            let modules = labels.survey.modules().iter();
            read.extend(modules.map(|module| module.path.clone()));
        }
        self.packages.push((root, labels));
        // A package can make one of two labels that an earlier one has.
        let mut known = 0;
        while known != self.places.len() {
            known = self.places.len();
            let found: Vec<_> = (self.labels())
                .flat_map(|labels| {
                    let found = labels.of(&self.places).into_iter();
                    found.map(|label| (labels.places(label), label.is_library))
                })
                .collect();
            for (places, is_library) in found {
                self.places.extend(places);
                self.is_library |= is_library;
            }
        }
    }

    /// The aliases that list the tag and have its name.
    pub(crate) fn aliases(&self) -> BTreeSet<(PathBuf, Span)> {
        let mut found = BTreeSet::new();
        for labels in self.labels() {
            for module in labels.survey.modules() {
                let text = labels.survey.source(module.id).text();
                for (tag, alias) in tags_of_aliases(module, text) {
                    if self.places.contains(&(module.path.clone(), tag)) {
                        found.insert((module.path.clone(), alias));
                    }
                }
            }
        }
        found
    }
}
