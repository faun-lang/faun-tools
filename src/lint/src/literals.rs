//! Finds literals that name a type the program fixes already.
//!
//! Only the checker knows whether it does, so this rule has it check the
//! package again without the type, and compares every type in the package.

use std::collections::BTreeMap;

use faun_frontend::ast::{Clause as WrittenClause, ExprId, ExprKind, Item, Run, Span, Tree};
use faun_frontend::check::{InferredScheme, Ty, View};
use faun_frontend::typed::{Clause, Definition, Function};
use faun_frontend::{CheckedProgram, Diagnostic, ModuleId, Symbol, Symbols};
use faun_syntax::visit::{Visit, walk_clause, walk_expr, walk_item, walk_module};
use rustc_hash::FxHashMap as HashMap;

use crate::facts::{Facts, Typed};
use crate::{Edit, Lint, apply};

/// The lints of literals such as `U64.wrap(1)` that can be plain, all of them
/// together. `check` checks the package with other text for some modules.
///
/// Usually it is called once if there is such a literal, and never if not.
#[must_use]
pub fn plain_literals(
    checked: &CheckedProgram,
    check: impl FnMut(BTreeMap<ModuleId, String>) -> Result<CheckedProgram, Diagnostic>,
) -> Vec<Lint> {
    let typed = Typed::of(checked);
    let mut literals = Vec::new();
    for &module in &checked.context.package {
        let source = checked.context.source(module);
        let Ok(file) = faun_syntax::parse_file(source.text()) else {
            continue;
        };
        let facts = Facts::new(checked, module, &file, &typed);
        let mut found = Literals {
            facts: &facts,
            literals,
        };
        walk_module(&mut found, facts.syntax);
        literals = found.literals;
    }
    if literals.is_empty() {
        return Vec::new();
    }
    let literals = Search::new(checked, typed, literals).run(check);
    literals.iter().map(|found| found.lint(checked)).collect()
}

/// A literal with its type.
struct Literal {
    module: ModuleId,
    edit: Edit,
}

impl Literal {
    fn lint(&self, checked: &CheckedProgram) -> Lint {
        let Self { module, edit } = self;
        let source = checked.context.source(*module);
        Lint {
            rule: "plain_literal",
            module: *module,
            span: edit.span,
            diagnostic: Diagnostic::new("this literal's type is fixed without naming it")
                .at(source, edit.span)
                .into_warning()
                .help(format!("write `{}`", edit.text)),
            fix: Some(vec![edit.clone()]),
        }
    }
}

struct Literals<'a> {
    facts: &'a Facts<'a>,
    literals: Vec<Literal>,
}

impl Visit for Literals<'_> {
    /// An `expect` may show on purpose what a spelling gives.
    fn item(&mut self, tree: &Tree, item: &Item) {
        if !matches!(item, Item::Expect(_)) {
            walk_item(self, tree, item);
        }
    }

    fn clause(&mut self, tree: &Tree, clause: &WrittenClause) {
        if clause.name.text(self.facts.source) != "expect" {
            walk_clause(self, tree, clause);
        }
    }

    fn expr(&mut self, tree: &Tree, expr: ExprId) {
        self.literals.extend(literal(self.facts, expr));
        walk_expr(self, tree, expr);
    }
}

/// `U64.wrap(1)`, `Int.of_nat(1)` or `U64.zero`.
fn literal(facts: &Facts<'_>, expr: ExprId) -> Option<Literal> {
    let text = match facts.kind(expr) {
        ExprKind::Member(ty, _) if facts.is_type(ty) => match facts.called(expr)? {
            "Nat.zero" | "Int.zero" | "U8.zero" | "U16.zero" | "U32.zero" | "U64.zero" => "0",
            "F32.zero" | "F64.zero" => "0.0",
            _ => return None,
        },
        ExprKind::Method {
            receiver,
            arguments,
            ..
        } if facts.is_type(receiver) => kept(facts, facts.called(expr)?, arguments)?,
        _ => return None,
    };
    // A method is found by its receiver's type, which has to be known first.
    let is_receiver = facts.parent(expr).is_some_and(|parent| {
        matches!(facts.kind(parent), ExprKind::Member(inner, _) | ExprKind::Method { receiver: inner, .. }
            if inner == expr)
    });
    (!is_receiver).then(|| Literal {
        module: facts.module,
        edit: Edit {
            span: facts.span(expr),
            text: text.to_owned(),
        },
    })
}

/// The one numeral of `arguments`, if `function` gives the number it writes.
fn kept<'a>(facts: &Facts<'a>, function: &str, arguments: Run<ExprId>) -> Option<&'a str> {
    let [value] = facts.tree()[arguments] else {
        return None;
    };
    let ExprKind::Number(numeral) = facts.kind(value) else {
        return None;
    };
    let magnitude = faun_syntax::literal::magnitude(numeral, facts.source).ok()?;
    let width = match function {
        "Nat.wrap" | "Nat.of_nat" | "Int.wrap" | "Int.of_nat" => u64::MAX,
        "U8.wrap" => 8,
        "U16.wrap" => 16,
        "U32.wrap" => 32,
        "U64.wrap" => 64,
        _ => return None,
    };
    (magnitude.bits() <= width).then(|| numeral.text(facts.source))
}

/// Looks for the literals that can all be plain at once.
///
/// Each round tries some of the literals of each definition. A definition
/// whose types change then tries fewer.
struct Search<'a> {
    checked: &'a CheckedProgram,
    typed: Typed<'a>,
    literals: Vec<Literal>,
    accepted: Vec<usize>,
    /// By definition, what to try in turn, the next one last.
    waiting: BTreeMap<usize, Vec<Vec<usize>>>,
    /// Whether to try one definition at a time, where it is not clear whose
    /// literals changed a type.
    is_alone: bool,
}

/// What another check says of the literals tried.
enum Outcome {
    Same,
    /// The definitions, and the literals, whose types changed.
    Changed(Vec<usize>, Vec<usize>),
    /// It cannot be told which literal was the cause.
    Unclear,
}

impl<'a> Search<'a> {
    fn new(checked: &'a CheckedProgram, typed: Typed<'a>, literals: Vec<Literal>) -> Self {
        let mut at: HashMap<(ModuleId, Span), usize> = HashMap::default();
        for (index, literal) in literals.iter().enumerate() {
            at.insert((literal.module, literal.edit.span), index);
        }
        let mut waiting = BTreeMap::new();
        for (definition, function) in checked.program.functions.iter().enumerate() {
            let mut inside = Vec::new();
            for (span, _) in types_in(function) {
                inside.extend(at.remove(&(function.module, span)));
            }
            if !inside.is_empty() {
                inside.sort_unstable();
                waiting.insert(definition, vec![inside]);
            }
        }
        Self {
            checked,
            typed,
            literals,
            accepted: Vec::new(),
            waiting,
            is_alone: false,
        }
    }

    fn run(
        mut self,
        mut check: impl FnMut(BTreeMap<ModuleId, String>) -> Result<CheckedProgram, Diagnostic>,
    ) -> Vec<Literal> {
        while !self.waiting.is_empty() {
            let count = if self.is_alone { 1 } else { self.waiting.len() };
            let tried: Vec<usize> = self.waiting.keys().copied().take(count).collect();
            let mut plain = self.accepted.clone();
            for definition in &tried {
                plain.extend(self.waiting[definition].last().into_iter().flatten());
            }
            plain.sort_unstable();
            let outcome = check(self.texts(&plain))
                .map_or(Outcome::Unclear, |after| self.compare(&after, &plain));
            match outcome {
                Outcome::Same => {
                    self.accepted = plain;
                    for definition in tried {
                        self.drop_next(definition);
                    }
                }
                Outcome::Changed(definitions, changed)
                    if definitions.iter().any(|one| tried.contains(one)) =>
                {
                    for definition in definitions {
                        self.split(definition, &changed);
                    }
                }
                _ if tried.len() == 1 => self.split(tried[0], &[]),
                _ => self.is_alone = true,
            }
        }
        let accepted = self.accepted;
        let literals = self.literals.into_iter().enumerate();
        literals
            .filter(|(index, _)| accepted.contains(index))
            .map(|(_, literal)| literal)
            .collect()
    }

    /// Takes what `definition` tried last from what it has yet to try.
    fn drop_next(&mut self, definition: usize) -> Option<Vec<usize>> {
        let waiting = self.waiting.get_mut(&definition)?;
        let next = waiting.pop();
        if waiting.is_empty() {
            self.waiting.remove(&definition);
        }
        next
    }

    /// Tries what `definition` tried last in two parts. One literal alone
    /// keeps its type.
    fn split(&mut self, definition: usize, changed: &[usize]) {
        let Some(tried) = self.drop_next(definition) else {
            return;
        };
        if tried.len() < 2 {
            return;
        }
        let is_changed = |index: &usize| changed.contains(index);
        let (mut later, mut first): (Vec<_>, Vec<_>) = tried.iter().partition(|it| is_changed(it));
        if first.is_empty() || later.is_empty() {
            let (left, right) = tried.split_at(tried.len() / 2);
            // The type reads best on the first of those that share one.
            (later, first) = (left.to_vec(), right.to_vec());
        }
        self.waiting
            .entry(definition)
            .or_default()
            .extend([later, first]);
    }

    /// The modules' texts with the literals `plain` so.
    fn texts(&self, plain: &[usize]) -> BTreeMap<ModuleId, String> {
        let mut fixes: BTreeMap<ModuleId, Vec<_>> = BTreeMap::new();
        for &index in plain {
            let Literal { module, edit } = &self.literals[index];
            fixes.entry(*module).or_default().push(vec![edit.clone()]);
        }
        let text = |module| self.checked.context.source(module).text();
        fixes
            .into_iter()
            .map(|(module, fixes)| (module, apply(text(module), &fixes).text))
            .collect()
    }

    fn compare(&self, after: &CheckedProgram, plain: &[usize]) -> Outcome {
        let mut edits: HashMap<ModuleId, Vec<(usize, &Edit)>> = HashMap::default();
        for &index in plain {
            let Literal { module, edit } = &self.literals[index];
            edits.entry(*module).or_default().push((index, edit));
        }
        let typed = Typed::of(after);
        let symbols = (&self.checked.context.symbols, &after.context.symbols);
        let (mut bodies, mut schemes, mut literals) = (Vec::new(), Vec::new(), Vec::new());
        for (definition, function) in self.checked.program.functions.iter().enumerate() {
            let name = symbols.0.spelling(function.name);
            if self.typed.function(function.module, name).is_none() {
                continue;
            }
            let Some(other) = typed.function(function.module, name) else {
                return Outcome::Unclear;
            };
            let mut comparison = Types {
                symbols,
                variables: HashMap::default(),
            };
            if !comparison.are_same_schemes(&function.scheme, &other.scheme) {
                schemes.push(definition);
            }
            let edits = edits.get(&function.module).map_or(&[][..], Vec::as_slice);
            let mut changed = comparison.changed(function, edits, &typed).peekable();
            if changed.peek().is_some() {
                bodies.push(definition);
            }
            literals.extend(changed.flatten());
        }
        // A definition's literals change another's types only through its
        // own scheme.
        match (schemes.is_empty(), bodies.is_empty()) {
            (true, true) => Outcome::Same,
            (true, false) => Outcome::Changed(bodies, literals),
            (false, _) => Outcome::Changed(schemes, literals),
        }
    }
}

/// The type of what is written at each place in `function`.
fn types_in(function: &Function) -> Vec<(Span, Ty)> {
    let mut types: Vec<(Span, Ty)> = Vec::new();
    if let Definition::Body(clauses) = &function.definition {
        for expr in clauses.iter().flat_map(Clause::exprs) {
            expr.for_each_within(&mut |inner| types.push((inner.span, inner.ty)));
        }
    }
    // The outermost of those at one place comes first.
    types.sort_by_key(|&(span, _)| span);
    types.dedup_by_key(|&mut (span, _)| span);
    types
}

/// Where `span` is after `edits`, and the literal it is if it is one of them,
/// or nothing if it is within one.
fn moved(span: Span, edits: &[(usize, &Edit)]) -> Option<(Span, Option<usize>)> {
    let mut place = span;
    let mut literal = None;
    for (index, Edit { span: typed, text }) in edits {
        if *typed == span {
            literal = Some(*index);
        } else if typed.start <= span.start && span.end <= typed.end {
            return None;
        }
        // The plain literal is always the shorter one.
        let saved = typed.end - typed.start - u32::try_from(text.len()).ok()?;
        if typed.end <= span.start {
            place.start -= saved;
        }
        if typed.end <= span.end {
            place.end -= saved;
        }
    }
    Some((place, literal))
}

/// Compares the types of one check with those of another, which may number
/// variables in another way.
struct Types<'a> {
    symbols: (&'a Symbols, &'a Symbols),
    variables: HashMap<Ty, Ty>,
}

impl Types<'_> {
    /// For each expression of `function` that has another type in `after`,
    /// the literal it is, if it is one.
    fn changed(
        &mut self,
        function: &Function,
        edits: &[(usize, &Edit)],
        after: &Typed<'_>,
    ) -> impl Iterator<Item = Option<usize>> {
        types_in(function)
            .into_iter()
            .filter_map(move |(span, ty)| {
                let (place, literal) = moved(span, edits)?;
                let now = after.ty(function.module, place);
                let is_same = now.is_some_and(|now| self.are_same(ty, now));
                (!is_same).then_some(literal)
            })
    }

    fn are_same_schemes(&mut self, old: &InferredScheme, new: &InferredScheme) -> bool {
        old.variables.len() == new.variables.len()
            && old.bounds.len() == new.bounds.len()
            && self.are_same(old.ty, new.ty)
            && old.bounds.iter().zip(&new.bounds).all(|(old, new)| {
                self.are_same_symbols(old.member, new.member)
                    && self.are_same(old.owner, new.owner)
                    && self.are_same(old.ty, new.ty)
            })
    }

    fn are_same_symbols(&self, old: Symbol, new: Symbol) -> bool {
        self.symbols.0.text(old) == self.symbols.1.text(new)
    }

    fn are_same(&mut self, old: Ty, new: Ty) -> bool {
        match (old.view(), new.view()) {
            (View::Var(_), View::Var(_)) | (View::Rigid(_), View::Rigid(_)) => {
                *self.variables.entry(old).or_insert(new) == new
            }
            (View::Named(old, inside), View::Named(new, others)) => {
                self.are_same_symbols(old, new) && self.are_all_same(inside, others)
            }
            (View::Function(old, result), View::Function(new, other)) => {
                self.are_all_same(old, new) && self.are_same(result, other)
            }
            (View::Variants(old, rest), View::Variants(new, other)) => {
                old.len() == new.len()
                    && old.iter().zip(new).all(|(old, new)| {
                        self.are_same_symbols(old.0, new.0) && self.are_all_same(&old.1, &new.1)
                    })
                    && self.are_same_rests(rest, other)
            }
            (View::Record(old, rest), View::Record(new, other)) => {
                old.len() == new.len()
                    && old.iter().zip(new).all(|(old, new)| {
                        self.are_same_symbols(old.0, new.0) && self.are_same(old.1, new.1)
                    })
                    && self.are_same_rests(rest, other)
            }
            (View::Tuple(old), View::Tuple(new)) => self.are_all_same(old, new),
            _ => false,
        }
    }

    fn are_all_same(&mut self, old: &[Ty], new: &[Ty]) -> bool {
        old.len() == new.len() && (old.iter().zip(new)).all(|(&old, &new)| self.are_same(old, new))
    }

    fn are_same_rests(&mut self, old: Option<Ty>, new: Option<Ty>) -> bool {
        match (old, new) {
            (Some(old), Some(new)) => self.are_same(old, new),
            (None, None) => true,
            _ => false,
        }
    }
}
