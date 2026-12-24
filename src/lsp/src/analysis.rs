//! What a survey found, by place in the editor's text.

use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use faun_frontend::ModuleId;
use faun_frontend::check::Ty;
use faun_frontend::survey::{Declared, Survey, Typed};
use faun_frontend::uses::{Meaning, Use};
use faun_syntax::Span;
use rustc_hash::FxHashMap as HashMap;

use crate::text::{Encoding, Text, bounds, contains};

/// A survey, and the text each open file had for it.
pub(crate) struct Analysis {
    pub(crate) survey: Survey,
    modules: HashMap<PathBuf, ModuleId>,
    texts: HashMap<ModuleId, OnceCell<Rc<Text>>>,
    declared: HashMap<ModuleId, OnceCell<Vec<Declared>>>,
    encoding: Encoding,
}

/// Something said of a place in a module.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Within<T> {
    pub(crate) module: ModuleId,
    pub(crate) at: T,
}

impl Analysis {
    pub(crate) fn new(
        survey: Survey,
        open: &HashMap<PathBuf, Rc<Text>>,
        encoding: Encoding,
    ) -> Self {
        let modules = survey.modules();
        let texts = modules.iter().map(|module| {
            let text = open.get(&module.path).cloned();
            (module.id, text.map_or_else(OnceCell::new, OnceCell::from))
        });
        let paths = modules
            .iter()
            .map(|module| (module.path.clone(), module.id));
        Self {
            texts: texts.collect(),
            declared: (modules.iter())
                .map(|module| (module.id, OnceCell::new()))
                .collect(),
            modules: paths.collect(),
            survey,
            encoding,
        }
    }

    pub(crate) fn module(&self, path: &Path) -> Option<ModuleId> {
        self.modules.get(path).copied()
    }

    /// The editor's text of a module, which the survey's may differ from only
    /// in what is blank.
    pub(crate) fn text(&self, module: ModuleId) -> &Rc<Text> {
        self.texts[&module].get_or_init(|| {
            let source = self.survey.source(module).text();
            Rc::new(Text::new(source.to_owned(), self.encoding))
        })
    }

    pub(crate) fn declared(&self, module: ModuleId) -> &[Declared] {
        self.declared[&module].get_or_init(|| self.survey.declared(module))
    }

    /// The name at `offset`, or that ends there.
    pub(crate) fn use_at(&self, module: ModuleId, offset: usize) -> Option<Use> {
        let uses = &self.survey.names(module)?.uses;
        let touching = |found: &&Use| {
            let (start, end) = bounds(found.span);
            start <= offset && offset <= end
        };
        // Of two names that touch, the cursor is on the later.
        uses.iter().rev().find(touching).copied()
    }

    /// The least expression around `span`.
    pub(crate) fn expression_at(&self, module: ModuleId, span: Span) -> Option<Typed> {
        let expressions = self.survey.names(module)?.expressions.iter();
        expressions
            .filter(|typed| contains(typed.span, span))
            .min_by_key(|typed| typed.span.end - typed.span.start)
            .copied()
    }

    /// The type of what is before the `.` of the member `name`.
    pub(crate) fn receiver(&self, module: ModuleId, name: Span) -> Option<Ty> {
        let whole = self.expression_at(module, name)?.span;
        let expressions = self.survey.names(module)?.expressions.iter();
        let before =
            expressions.filter(|typed| contains(whole, typed.span) && typed.span.end < name.start);
        Some(
            before
                .max_by_key(|typed| typed.span.end - typed.span.start)?
                .ty,
        )
    }

    pub(crate) fn local(&self, module: ModuleId, bound: Span) -> Option<Ty> {
        self.survey.names(module)?.locals.get(&bound).copied()
    }

    /// What shares its name with `meaning`. A type and its constructor with the
    /// type's spelling are one name, the type first: `Email : Str` declares
    /// both at once, and an import of `Email` can take both.
    pub(crate) fn one_name(&self, meaning: Meaning) -> Vec<Meaning> {
        let (Meaning::Type(name) | Meaning::Constructor(name)) = meaning else {
            return vec![meaning];
        };
        let home = self.survey.home(name).map(|home| self.survey.module(home));
        let types = home.into_iter().flat_map(|home| &home.scope.types);
        let mut pairs = types.filter_map(|(spelling, binding)| {
            let constructor = *binding.constructors.get(spelling)?;
            Some([
                Meaning::Type(binding.canonical),
                Meaning::Constructor(constructor),
            ])
        });
        let pair = pairs.find(|pair| pair.contains(&meaning));
        pair.map_or_else(|| vec![meaning], Vec::from)
    }

    /// Where `meaning` is declared: each signature and clause, in order. The
    /// type declares the constructor of `Email : Str`.
    pub(crate) fn declarations(&self, meaning: Meaning) -> Vec<Within<Declared>> {
        let own = self.declared_as(meaning);
        if own.is_empty() {
            let one = self.one_name(meaning);
            return self.declared_as(one[0]);
        }
        own
    }

    fn declared_as(&self, meaning: Meaning) -> Vec<Within<Declared>> {
        let (Meaning::Value(name) | Meaning::Type(name) | Meaning::Constructor(name)) = meaning
        else {
            return Vec::new();
        };
        let Some(module) = self.survey.home(name) else {
            return Vec::new();
        };
        let declared = self.declared(module).iter();
        declared
            .filter(|declared| declared.meaning == meaning)
            .map(|&at| Within { module, at })
            .collect()
    }

    /// Every place that means `meaning`, where names are recorded.
    pub(crate) fn uses(&self, module: ModuleId, meaning: Meaning) -> Vec<Within<Span>> {
        let modules = match meaning {
            Meaning::Local(_) => vec![module],
            _ => (self.survey.modules().iter())
                .map(|module| module.id)
                .collect(),
        };
        let mut found = Vec::new();
        for module in modules {
            let uses = self.survey.names(module).map(|names| names.uses.iter());
            let uses = uses.into_iter().flatten();
            let uses = uses.filter(|found| found.meaning == meaning);
            found.extend(uses.map(|found| Within {
                module,
                at: found.span,
            }));
        }
        found
    }
}
