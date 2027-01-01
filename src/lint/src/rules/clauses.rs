//! What a function's clauses, or the arms of a match, say of each other.

use faun_frontend::ast::{
    Arm, Clause, ExprId, ExprKind, Item, MethodItem, Name, Pattern, PatternId, Results, Run, Span,
    Statement,
};
use faun_frontend::check::Ty;
use faun_frontend::typed::ExprKind as TypedKind;

use super::{Finding, cases, equality, guards, walks};
use crate::Edit;
use crate::facts::Facts;

/// The clauses of one function, or one method, in the order written.
pub(super) struct Group<'a> {
    /// The type a method is of.
    pub(super) owner: Option<Name>,
    pub(super) clauses: Vec<&'a Clause>,
}

impl Group<'_> {
    /// Its name with its type's, as in `List.map`.
    pub(super) fn name(&self, facts: &Facts<'_>) -> Option<String> {
        let name = self.clauses.first()?.name.text(facts.source);
        Some(self.owner.map_or_else(
            || name.to_owned(),
            |owner| format!("{}.{name}", owner.text(facts.source)),
        ))
    }
}

/// Checks each function once.
pub(super) fn all(facts: &Facts<'_>) -> Vec<(&'static str, Finding)> {
    let mut found = Vec::new();
    for group in groups(facts) {
        let written: Vec<_> = group
            .clauses
            .iter()
            .map(|clause| Case::of(clause))
            .collect();
        let joined = same_result(facts, &written, "clauses").into_iter();
        found.extend(joined.map(|finding| ("same_result", finding)));
        let guarded = written
            .iter()
            .filter_map(|case| guards::literal_guard(facts, case));
        found.extend(guarded.map(|finding| ("literal_guard", finding)));
        let tested = group
            .clauses
            .iter()
            .filter_map(|clause| cases::literal_branch(facts, clause));
        found.extend(tested.map(|finding| ("literal_guard", finding)));
        found.extend(walks::written_walk(facts, &group).map(|finding| ("written_walk", finding)));
        let equals = equality::written_equals(facts, &group);
        found.extend(equals.map(|finding| ("written_equals", finding)));
    }
    found
}

/// The rules of [`all`] that the arms of a match are read by too.
pub(super) fn arms(facts: &Facts<'_>, expr: ExprId) -> Vec<(&'static str, Finding)> {
    let ExprKind::Match(_, arms) = facts.kind(expr) else {
        return Vec::new();
    };
    let cases: Vec<_> = facts.tree()[arms]
        .iter()
        .map(|arm| Case::of_arm(facts, arm))
        .collect();
    let joined = same_result(facts, &cases, "arms")
        .into_iter()
        .map(|finding| ("same_result", finding));
    let guarded = cases
        .iter()
        .filter_map(|case| guards::literal_guard(facts, case));
    joined
        .chain(guarded.map(|finding| ("literal_guard", finding)))
        .collect()
}

fn groups<'a>(facts: &Facts<'a>) -> Vec<Group<'a>> {
    let mut groups = Vec::new();
    let clauses = facts.syntax.items.iter().map(|item| match item {
        Item::Clause(clause) => Some(clause),
        _ => None,
    });
    collect(facts, None, clauses, &mut groups);
    for item in &facts.syntax.items {
        if let Item::Data(data) = item {
            let methods = facts.tree()[data.methods]
                .iter()
                .map(|method| match method {
                    MethodItem::Clause(clause) => Some(clause),
                    _ => None,
                });
            collect(facts, Some(data.name), methods, &mut groups);
        }
    }
    groups
}

fn collect<'a>(
    facts: &Facts<'_>,
    owner: Option<Name>,
    items: impl Iterator<Item = Option<&'a Clause>>,
    groups: &mut Vec<Group<'a>>,
) {
    let mut last = None;
    for clause in items {
        let name = clause.map(|clause| clause.name.text(facts.source));
        if let Some(clause) = clause {
            match groups.last_mut().filter(|_| last == name) {
                Some(group) => group.clauses.push(clause),
                None => groups.push(Group {
                    owner,
                    clauses: vec![clause],
                }),
            }
        }
        last = name;
    }
}

/// A clause or an arm.
pub(super) struct Case {
    span: Span,
    patterns: Patterns,
    pub(super) results: Results,
}

/// A clause's parameters, or an arm's one pattern.
#[derive(Clone, Copy)]
enum Patterns {
    Parameters(Run<PatternId>),
    Arm(PatternId),
}

impl Case {
    const fn of(clause: &Clause) -> Self {
        Self {
            span: clause.span,
            patterns: Patterns::Parameters(clause.patterns),
            results: clause.results,
        }
    }

    fn of_arm(facts: &Facts<'_>, arm: &Arm) -> Self {
        let span = facts.tree()[arm.pattern].span();
        let last = facts.tree().branches(arm.results).last();
        Self {
            span: last.map_or(span, |branch| span.through(facts.span(branch.result))),
            patterns: Patterns::Arm(arm.pattern),
            results: arm.results,
        }
    }

    pub(super) fn patterns<'a>(&'a self, facts: &Facts<'a>) -> &'a [PatternId] {
        match &self.patterns {
            Patterns::Parameters(parameters) => &facts.tree()[*parameters],
            Patterns::Arm(pattern) => std::slice::from_ref(pattern),
        }
    }

    pub(super) const fn is_clause(&self) -> bool {
        matches!(self.patterns, Patterns::Parameters(_))
    }

    /// What it returns, where it has no guard.
    fn result(&self) -> Option<ExprId> {
        self.results
            .otherwise
            .filter(|_| self.results.guarded.is_empty())
    }
}

/// `f(23) -> Busy`, then `f(24) -> Busy`, is `f(23 | 24) -> Busy`.
fn same_result(facts: &Facts<'_>, cases: &[Case], kind: &str) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut from = 0;
    while from < cases.len() {
        let run = run(facts, &cases[from..]);
        let end = from + run.as_ref().map_or(1, |(_, count)| *count);
        if let Some((path, _)) = run {
            let joined = &cases[from..end];
            // One that has to stay apart leaves its result in two places.
            let mut others = cases[..from].iter().chain(&cases[end..]);
            let is_whole = others.all(|other| {
                joined
                    .iter()
                    .all(|case| difference(facts, case, other).is_none())
            });
            found.extend(is_whole.then(|| join(facts, joined, &path, kind)).flatten());
        }
        from = end;
    }
    found
}

/// How many cases at the start of `cases` differ only in one place, and where.
fn run(facts: &Facts<'_>, cases: &[Case]) -> Option<(Vec<usize>, usize)> {
    let (first, others) = cases.split_first()?;
    let path = difference(facts, first, others.first()?)?;
    let count = others
        .iter()
        .take_while(|other| difference(facts, first, other).as_ref() == Some(&path))
        .count();
    Some((path, count + 1))
}

/// `cases`, which differ in the pattern at `path`, as one.
fn join(facts: &Facts<'_>, cases: &[Case], path: &[usize], kind: &str) -> Option<Finding> {
    let (first, last) = (cases.first()?, cases.last()?);
    let mut alternatives = Vec::new();
    for case in cases {
        alternatives.push(pattern_text(facts, at_path(facts, case, path)?));
    }
    let place = facts.tree()[at_path(facts, first, path)?].span();
    let mut text = alternatives.join(" | ");
    if is_aliased(facts, first, path) {
        text = format!("({text})");
    }
    let span = first.span.through(last.span);
    let has_comment = facts
        .comments
        .iter()
        .any(|comment| span.start <= comment.start && comment.end <= span.end);
    if has_comment || !facts.fits(place, &text) {
        return None;
    }
    Some(Finding {
        span,
        message: format!(
            "these {} {kind} differ in one pattern and return the same",
            cases.len()
        ),
        help: format!("write one, with `{text}`"),
        fix: Some(vec![
            Edit { span: place, text },
            Edit {
                span: Span {
                    start: first.span.end,
                    end: last.span.end,
                },
                text: String::new(),
            },
        ]),
    })
}

/// Whether `pattern` is a literal, a constructor, or several of them. Lists,
/// tuples and records of two shapes are read more easily one to a line.
fn is_word(facts: &Facts<'_>, pattern: PatternId) -> bool {
    let tree = facts.tree();
    match tree[tree.bare_pattern(pattern)] {
        Pattern::Constructor { .. }
        | Pattern::Number { .. }
        | Pattern::Range { .. }
        | Pattern::String { .. } => true,
        Pattern::Or { alternatives, .. } => {
            tree[alternatives].iter().all(|&part| is_word(facts, part))
        }
        _ => false,
    }
}

/// Where the patterns of two cases without a guard differ, if they do in one
/// place and return the same.
fn difference(facts: &Facts<'_>, first: &Case, second: &Case) -> Option<Vec<usize>> {
    let results = (first.result()?, second.result()?);
    if facts.text(results.0) != facts.text(results.1) {
        return None;
    }
    let mut path = Vec::new();
    let (left, right) = differing(
        facts,
        first.patterns(facts),
        second.patterns(facts),
        &mut path,
    )?;
    let [names, others] = [left, right].map(|pattern| {
        let mut names = names(facts, pattern);
        names.sort_unstable();
        names
    });
    let mut types = (Vec::new(), Vec::new());
    read_types(facts, results.0, &names, &mut types.0)?;
    read_types(facts, results.1, &names, &mut types.1)?;
    let is_same = names == others && types.0 == types.1;
    (is_same && is_word(facts, left) && is_word(facts, right)).then_some(path)
}

/// Collects the type of each of `names` where `expr` reads it, or returns
/// nothing where one is not known.
fn read_types(facts: &Facts<'_>, expr: ExprId, names: &[&str], found: &mut Vec<Ty>) -> Option<()> {
    if names.iter().any(|name| facts.is_name(expr, name)) {
        let read = facts.typed(expr)?;
        found.push(match &read.kind {
            TypedKind::Interpolated { value, .. } => value.ty,
            _ => read.ty,
        });
    }
    let mut known = Some(());
    facts.tree().for_each_child(expr, |child| {
        known = known.and_then(|()| read_types(facts, child, names, found));
    });
    known
}

/// The one place where `left` and `right` differ.
fn differing(
    facts: &Facts<'_>,
    left: &[PatternId],
    right: &[PatternId],
    path: &mut Vec<usize>,
) -> Option<(PatternId, PatternId)> {
    let tree = facts.tree();
    let text = |pattern: PatternId| tree[pattern].span().text(facts.source);
    if left.len() != right.len() {
        return None;
    }
    let mut pairs = left
        .iter()
        .zip(right)
        .enumerate()
        .filter(|(_, (left, right))| text(**left) != text(**right));
    let (at, (&left, &right)) = pairs.next()?;
    if pairs.next().is_some() {
        return None;
    }
    path.push(at);
    let depth = path.len();
    if is_same_shape(facts, left, right)
        && let Some(inner) = differing(facts, &parts(facts, left), &parts(facts, right), path)
    {
        return Some(inner);
    }
    path.truncate(depth);
    Some((left, right))
}

/// Whether two patterns differ only in the patterns inside them.
fn is_same_shape(facts: &Facts<'_>, left: PatternId, right: PatternId) -> bool {
    let tree = facts.tree();
    let (left, right) = (tree[left], tree[right]);
    let is_open = |pattern| match pattern {
        Pattern::List { rest, .. } => rest.is_some(),
        Pattern::Record { open, .. } => open,
        _ => false,
    };
    std::mem::discriminant(&left) == std::mem::discriminant(&right)
        && is_open(left) == is_open(right)
        && own_names(facts, left) == own_names(facts, right)
}

/// The names that a pattern has apart from those inside it.
fn own_names<'a>(facts: &Facts<'a>, pattern: Pattern) -> Vec<&'a str> {
    let names = match pattern {
        Pattern::Constructor {
            qualifier, name, ..
        } => qualifier.into_iter().chain([name]).collect(),
        Pattern::As { name, .. } => vec![name],
        Pattern::Record { fields, .. } => {
            let fields = facts.tree()[fields].iter();
            fields.map(|field| field.name).collect()
        }
        _ => Vec::new(),
    };
    names
        .into_iter()
        .map(|name| name.text(facts.source))
        .collect()
}

fn parts(facts: &Facts<'_>, pattern: PatternId) -> Vec<PatternId> {
    let mut parts = Vec::new();
    facts
        .tree()
        .for_each_subpattern(pattern, |part| parts.push(part));
    parts
}

fn at_path(facts: &Facts<'_>, case: &Case, path: &[usize]) -> Option<PatternId> {
    let (&first, rest) = path.split_first()?;
    let mut pattern = *case.patterns(facts).get(first)?;
    for &at in rest {
        pattern = *parts(facts, pattern).get(at)?;
    }
    Some(pattern)
}

/// Whether the pattern at `path` is all that a name is given to, as in
/// `n is 1`, where alternatives need parentheses.
fn is_aliased(facts: &Facts<'_>, case: &Case, path: &[usize]) -> bool {
    path.split_last()
        .and_then(|(_, outer)| at_path(facts, case, outer))
        .is_some_and(|outer| matches!(facts.tree()[outer], Pattern::As { .. }))
}

/// `pattern` as an alternative, or as a parameter.
pub(super) fn pattern_text<'a>(facts: &Facts<'a>, pattern: PatternId) -> &'a str {
    let tree = facts.tree();
    tree[tree.bare_pattern(pattern)].span().text(facts.source)
}

/// The names that `pattern` binds.
pub(super) fn names<'a>(facts: &Facts<'a>, pattern: PatternId) -> Vec<&'a str> {
    let mut found = Vec::new();
    if let Pattern::Bind(name) | Pattern::As { name, .. } = facts.tree()[pattern] {
        found.push(name.text(facts.source));
    }
    if let Pattern::Or { alternatives, .. } = facts.tree()[pattern] {
        let first = facts.tree()[alternatives].first();
        return first.map_or(found, |&first| names(facts, first));
    }
    for part in parts(facts, pattern) {
        found.extend(names(facts, part));
    }
    found
}

/// Collects the names that the tests and the lines in `expr` bind.
pub(super) fn names_within<'a>(facts: &Facts<'a>, expr: ExprId, found: &mut Vec<&'a str>) {
    let tree = facts.tree();
    match tree[expr].kind {
        ExprKind::Is(_, pattern) => found.extend(names(facts, pattern)),
        ExprKind::Block(lines) => {
            for line in &tree[lines] {
                if let Statement::Binding { pattern, .. } = *line {
                    found.extend(names(facts, pattern));
                }
            }
        }
        _ => {}
    }
    tree.for_each_child(expr, |child| names_within(facts, child, found));
}

/// How often `word` is written in `text`, by itself.
pub(super) fn mentions(text: &str, word: &str) -> usize {
    let is_word = |character: char| character.is_ascii_alphanumeric() || character == '_';
    text.split(|character| !is_word(character))
        .filter(|&found| found == word)
        .count()
}

/// What a clause without a guard returns.
pub(super) fn result(clause: &Clause) -> Option<ExprId> {
    let results = clause.results;
    results.otherwise.filter(|_| results.guarded.is_empty())
}
