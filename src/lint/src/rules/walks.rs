use faun_frontend::Symbol;
use faun_frontend::ast::{BinaryOp, Clause, ExprId, ExprKind, Pattern, PatternId, Statement};
use faun_frontend::typed::{ExprKind as TypedKind, Target};

use super::Finding;
use super::clauses::{Group, mentions, names_within, result};
use crate::facts::Facts;

/// `f([], s) -> s` and `f([x, *rest], s) -> f(rest, s + x)` are a `fold`, and
/// so on for each method that only calls itself with the rest.
pub(super) fn written_walk(facts: &Facts<'_>, group: &Group<'_>) -> Option<Finding> {
    let function = facts.function(&group.name(facts)?)?;
    let (first, last) = (group.clauses.first()?, group.clauses.last()?);
    // The library's own are what the methods are made of, and no method takes
    // an effect.
    if facts.standard(function.name).is_some() || first.name.is_effect(facts.source) {
        return None;
    }
    let function = Recursive {
        facts,
        symbol: function.name,
        word: first.name.text(facts.source),
    };
    let method = match *group.clauses {
        [first, last] => function
            .folded(first, last)
            .or_else(|| function.folded(last, first))
            .or_else(|| function.dropped(first, last)),
        [empty, step, last] => function.tested_all(empty, step, last).or_else(|| {
            function
                .dropped(step, last)
                .filter(|_| function.keeps_empty(empty))
        }),
        _ => None,
    }?;
    Some(Finding {
        span: first.span.through(last.span),
        message: format!("these clauses are a `{method}` written out"),
        help: format!("call `{method}` in one clause"),
        fix: None,
    })
}

struct Recursive<'a> {
    facts: &'a Facts<'a>,
    symbol: Symbol,
    word: &'a str,
}

/// How a clause calls its own function again.
struct Step<'a> {
    /// Which parameter gets shorter.
    at: usize,
    walked: Walked,
    /// The parameters that are not only passed on, and what is passed.
    changed: Vec<(usize, ExprId)>,
    /// The first element, of a list.
    element: Option<&'a Pattern>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Walked {
    List,
    Count,
}

impl<'a> Recursive<'a> {
    /// The method that a clause for the end and one for each step are.
    fn folded(&self, end: &Clause, step: &Clause) -> Option<&'static str> {
        let facts = self.facts;
        let returned = result(end)?;
        let body = result(step)?;
        if let Some(is_all) = self.tested(step, body) {
            let is_end = self.is_end(end, &is_all.1);
            return (is_end && facts.boolean(returned) == Some(is_all.0)).then_some(if is_all.0 {
                "List.all"
            } else {
                "List.any"
            });
        }
        let taken = self.step(step, self.last_line(body)?, body)?;
        let [(state, next)] = *taken.changed else {
            return None;
        };
        if !self.is_end(end, &taken) {
            return None;
        }
        let Pattern::Bind(state) = facts.tree()[facts.tree()[end.patterns][state]] else {
            return None;
        };
        let state = state.text(facts.source);
        let tries = facts.text(body).matches('?').count();
        if facts.is_name(returned, state) && tries == 0 {
            return Some(match taken.walked {
                Walked::List => "List.fold",
                Walked::Count => "Nat.times",
            });
        }
        let ExprKind::Call(head, arguments) = facts.kind(returned) else {
            return None;
        };
        let is_ok = facts.is_name(head, "Ok")
            && matches!(facts.tree()[arguments], [value] if facts.is_name(value, state));
        let is_tried = tries == 1 && matches!(facts.bare(next), ExprKind::Try(_));
        (is_ok && is_tried && taken.walked == Walked::List).then_some("List.try_fold")
    }

    /// `test(x) & f(rest)`, or the same with `|` or an `if`, and whether it is
    /// for every element.
    fn tested(&self, step: &Clause, body: ExprId) -> Option<(bool, Step<'a>)> {
        let facts = self.facts;
        let (is_all, call) = match facts.bare(body) {
            ExprKind::Binary {
                op: BinaryOp::And,
                right,
                ..
            } => (true, right),
            ExprKind::Binary {
                op: BinaryOp::Or,
                right,
                ..
            } => (false, right),
            ExprKind::If { yes, no, .. } if facts.boolean(no) == Some(false) => (true, yes),
            ExprKind::If { yes, no, .. } if facts.boolean(yes) == Some(true) => (false, no),
            _ => return None,
        };
        let taken = self.step(step, call, body)?;
        (taken.changed.is_empty() && taken.walked == Walked::List).then_some((is_all, taken))
    }

    /// `f([]) -> True`, `f([x, *rest]) if test(x) then f(rest)`, `f(_) -> False`.
    fn tested_all(&self, end: &Clause, step: &Clause, last: &Clause) -> Option<&'static str> {
        let facts = self.facts;
        let taken = self.passing(step)?;
        let is_all = self.is_end(end, &taken)
            && facts.boolean(result(end)?) == Some(true)
            && facts.boolean(result(last)?) == Some(false)
            && facts.tree()[last.patterns]
                .iter()
                .all(|&pattern| matches!(facts.tree()[pattern], Pattern::Wild(_)));
        is_all.then_some("List.all")
    }

    /// `f([x, *rest]) if test(x) then f(rest)`, `f(xs) -> xs`.
    fn dropped(&self, step: &Clause, last: &Clause) -> Option<&'static str> {
        let facts = self.facts;
        let taken = self.passing(step)?;
        let tests = !step.results.guarded.is_empty()
            || !matches!(taken.element?, Pattern::Bind(_) | Pattern::Wild(_));
        let returned = result(last)?;
        let patterns = &facts.tree()[last.patterns];
        let is_rest =
            patterns
                .iter()
                .enumerate()
                .all(|(at, &pattern)| match facts.tree()[pattern] {
                    Pattern::Bind(name) => {
                        at != taken.at || facts.is_name(returned, name.text(facts.source))
                    }
                    Pattern::Wild(_) => at != taken.at,
                    _ => false,
                });
        (tests && is_rest).then_some("List.drop_while")
    }

    /// A clause that skips an element where its test passes.
    fn passing(&self, step: &Clause) -> Option<Step<'a>> {
        let facts = self.facts;
        let body = match (&facts.tree()[step.results.guarded], step.results.otherwise) {
            ([], Some(body)) => body,
            ([guarded], None) => guarded.result,
            _ => return None,
        };
        let taken = self.step(step, body, body)?;
        (taken.changed.is_empty() && taken.walked == Walked::List).then_some(taken)
    }

    /// Whether `clause` is `f([]) -> []`.
    fn keeps_empty(&self, clause: &Clause) -> bool {
        let tree = self.facts.tree();
        let patterns = &tree[clause.patterns];
        let returns_empty = result(clause).is_some_and(|result| {
            matches!(self.facts.kind(result), ExprKind::List(elements, None) if elements.is_empty())
        });
        let mut others = patterns.iter().filter(|&&pattern| !self.is_empty(pattern));
        returns_empty
            && patterns.iter().any(|&pattern| self.is_empty(pattern))
            && others.all(|&pattern| matches!(tree[pattern], Pattern::Wild(_) | Pattern::Bind(_)))
    }

    fn is_empty(&self, pattern: PatternId) -> bool {
        matches!(self.facts.tree()[pattern], Pattern::List { elements, rest: None, .. } if elements.is_empty())
    }

    /// Whether `end` is the clause for a list or a count with nothing left.
    fn is_end(&self, end: &Clause, step: &Step<'_>) -> bool {
        let tree = self.facts.tree();
        let mut patterns = tree[end.patterns].iter().enumerate();
        patterns.all(|(at, &pattern)| match tree[pattern] {
            Pattern::Number { span, .. } => {
                at == step.at && step.walked == Walked::Count && span.text(self.facts.source) == "0"
            }
            Pattern::List { .. } => at == step.at && self.is_empty(pattern),
            Pattern::Bind(_) | Pattern::Wild(_) => at != step.at,
            _ => false,
        })
    }

    /// The step that `call` in `body` takes, if it is the only one, and only
    /// it reads the rest.
    fn step(&self, clause: &Clause, call: ExprId, body: ExprId) -> Option<Step<'a>> {
        let facts = self.facts;
        let patterns = &facts.tree()[clause.patterns];
        let arguments = self.arguments(call)?;
        let mut rebound = Vec::new();
        for branch in facts.tree().branches(clause.results) {
            branch
                .exprs()
                .for_each(|expr| names_within(facts, expr, &mut rebound));
        }
        if arguments.len() != patterns.len() || mentions(facts.text(body), self.word) != 1 {
            return None;
        }
        let mut walked = None;
        let mut changed = Vec::new();
        for (at, (&pattern, &argument)) in patterns.iter().zip(&arguments).enumerate() {
            if let Pattern::Bind(name) = facts.tree()[pattern]
                && facts.is_name(argument, name.text(facts.source))
                && !rebound.contains(&name.text(facts.source))
            {
                continue;
            }
            match self.shorter(pattern, argument, body) {
                Some((kind, element)) if walked.is_none() => walked = Some((at, kind, element)),
                _ => changed.push((at, argument)),
            }
        }
        let (at, walked, element) = walked?;
        Some(Step {
            at,
            walked,
            changed,
            element,
        })
    }

    /// Whether `argument` is `pattern`'s value with one element or one count
    /// less, where `body` reads the rest only for that.
    fn shorter(
        &self,
        pattern: PatternId,
        argument: ExprId,
        body: ExprId,
    ) -> Option<(Walked, Option<&'a Pattern>)> {
        let facts = self.facts;
        let tree = facts.tree();
        let is_rest = |pattern: PatternId, argument| match tree[pattern] {
            Pattern::Bind(name) => {
                let word = name.text(facts.source);
                facts.is_name(argument, word) && mentions(facts.text(body), word) == 1
            }
            _ => false,
        };
        match tree[pattern] {
            Pattern::List {
                elements,
                rest: Some(rest),
                ..
            } => {
                let [element] = tree[elements] else {
                    return None;
                };
                is_rest(rest, argument).then_some((Walked::List, Some(&tree[element])))
            }
            Pattern::Constructor { name, fields, .. } if name.text(facts.source) == "Succ" => {
                let [rest] = tree[fields] else { return None };
                is_rest(rest, argument).then_some((Walked::Count, None))
            }
            Pattern::Bind(_) => {
                let ExprKind::Binary {
                    op: BinaryOp::Subtract,
                    left,
                    right,
                } = facts.kind(argument)
                else {
                    return None;
                };
                let is_count = facts.text(right) == "1" && facts.is_natural(left);
                (is_count && is_rest(pattern, left)).then_some((Walked::Count, None))
            }
            _ => None,
        }
    }

    /// What `call` passes, if it calls this function.
    fn arguments(&self, call: ExprId) -> Option<Vec<ExprId>> {
        let facts = self.facts;
        let symbol = match &facts.typed(call)?.kind {
            TypedKind::Method(Target::Direct(symbol), _) => *symbol,
            TypedKind::Call(head, _) => match head.kind {
                TypedKind::Function(symbol) => symbol,
                _ => return None,
            },
            _ => return None,
        };
        if symbol != self.symbol {
            return None;
        }
        match facts.bare(call) {
            ExprKind::Call(_, arguments) => Some(facts.tree()[arguments].to_vec()),
            ExprKind::Method {
                receiver,
                arguments,
                ..
            } => Some([&[receiver], &facts.tree()[arguments]].concat()),
            _ => None,
        }
    }

    /// The value of a block whose other lines only bind names.
    fn last_line(&self, body: ExprId) -> Option<ExprId> {
        let ExprKind::Block(lines) = self.facts.bare(body) else {
            return Some(body);
        };
        let (last, before) = self.facts.tree()[lines].split_last()?;
        let binds = before
            .iter()
            .all(|line| matches!(line, Statement::Binding { .. }));
        match *last {
            Statement::Value(value) if binds => Some(value),
            _ => None,
        }
    }
}
