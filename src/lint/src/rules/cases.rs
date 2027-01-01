//! A clause whose first branch is for one literal.

use faun_frontend::ast::{
    Clause, ExprId, ExprKind, Name, Pattern, PatternId, Run, Span, Statement,
};

use super::Finding;
use super::branches::dedented;
use super::clauses::mentions;
use super::guards::{Guard, literal};
use super::numbers::boolean_number;
use crate::Edit;
use crate::facts::{COLUMNS, Facts};

/// `f(a, b) -> if b == 0 then a else g(a, b)` is `f(a, 0) -> a` and then
/// `f(a, b) -> g(a, b)`, as is a guard or an early return that comes first.
pub(super) fn literal_branch(facts: &Facts<'_>, clause: &Clause) -> Option<Finding> {
    let first = first(facts, clause)?;
    let guard = literal(facts, first.condition)?;
    let word = guard.name.text(facts.source);
    if !is_parameter(facts, clause, word) || facts.reads(first.result, word) {
        return None;
    }
    let (fix, pattern) = (apart(facts, clause, &first, &guard), guard.pattern);
    Some(Finding {
        span: facts.span(first.condition),
        message: format!("this test only asks whether `{word}` is a literal"),
        help: format!("write a clause before this one, with `{pattern}` in the place of `{word}`"),
        fix: fix.map(|edit| vec![edit]),
    })
}

/// Whether a whole parameter of `clause` is named `word`, and nothing else in
/// its patterns is.
fn is_parameter(facts: &Facts<'_>, clause: &Clause, word: &str) -> bool {
    let tree = facts.tree();
    let patterns = &tree[clause.patterns];
    let written = patterns
        .iter()
        .map(|&pattern| mentions(tree[pattern].span().text(facts.source), word));
    written.sum::<usize>() == 1
        && patterns.iter().any(
            |&pattern| matches!(tree[pattern], Pattern::Bind(name) if name.text(facts.source) == word),
        )
}

/// The two clauses, where each is a clear rewriting.
fn apart(facts: &Facts<'_>, clause: &Clause, first: &First, guard: &Guard<'_>) -> Option<Edit> {
    let margin = facts.before(clause.span);
    let head = Head { facts, clause };
    let result = facts.text(facts.tree().bare(first.result));
    if result.contains('\n') {
        return None;
    }
    let case = head.written(&[first.result], Some(guard))?;
    let case = after_arrow(margin, &case, result);
    let others = head.written(&first.read, None)?;
    let others = match &first.rest {
        Rest::Value(text) => after_arrow(margin, &others, text),
        Rest::Body(text) => format!("{others}{text}"),
    };
    Some(Edit {
        span: clause.span,
        text: format!("{case}\n{margin}{others}"),
    })
}

/// The first branch of a clause, and the clause without it.
struct First {
    condition: ExprId,
    result: ExprId,
    rest: Rest,
    /// What the rest evaluates.
    read: Vec<ExprId>,
}

enum Rest {
    /// The one value that is left.
    Value(String),
    /// What follows the parameters.
    Body(String),
}

fn first(facts: &Facts<'_>, clause: &Clause) -> Option<First> {
    if !facts.tree()[clause.results.guarded].is_empty() {
        return first_guard(facts, clause);
    }
    let whole = clause.results.otherwise?;
    match facts.kind(whole) {
        ExprKind::If { condition, yes, no } => {
            // These are shorter as a test, or as a number.
            let is_test = [yes, no].iter().any(|&each| facts.boolean(each).is_some());
            (!is_test && boolean_number(facts, whole).is_none()).then(|| First {
                condition,
                result: yes,
                rest: value(facts, clause, no),
                read: vec![no],
            })
        }
        ExprKind::Block(lines) => first_line(facts, clause, lines),
        _ => None,
    }
}

fn first_guard(facts: &Facts<'_>, clause: &Clause) -> Option<First> {
    let (guard, others) = facts.tree()[clause.results.guarded].split_first()?;
    let otherwise = clause.results.otherwise;
    let rest = match (others.first(), otherwise) {
        (Some(next), _) => {
            let head = head_end(facts, clause)?;
            let before = text(facts, head, facts.span(next.condition).start);
            let begin = head + u32::try_from(before.rfind("if")?).ok()?;
            let guards = text(facts, begin, clause.span.end);
            Rest::Body(format!("\n{}  {guards}", facts.before(clause.span)))
        }
        (None, Some(otherwise)) => value(facts, clause, otherwise),
        (None, None) => return None,
    };
    let read = others
        .iter()
        .flat_map(|other| [other.condition, other.result])
        .chain(otherwise)
        .collect();
    Some(First {
        condition: guard.condition,
        result: guard.result,
        rest,
        read,
    })
}

/// The early return that a block starts with.
fn first_line(facts: &Facts<'_>, clause: &Clause, lines: Run<Statement>) -> Option<First> {
    let (&line, others) = facts.tree()[lines].split_first()?;
    let Statement::If {
        span,
        condition,
        early_return,
    } = line
    else {
        return None;
    };
    let ExprKind::Return(result) = facts.kind(early_return) else {
        return None;
    };
    let rest = if let [Statement::Value(last)] = others {
        value(facts, clause, *last)
    } else {
        let before = text(facts, head_end(facts, clause)?, span.start);
        let after = text(facts, span.end, clause.span.end);
        Rest::Body(format!("{}{after}", before.trim_end()))
    };
    Some(First {
        condition,
        result,
        rest,
        read: others.iter().flat_map(|line| line.exprs()).collect(),
    })
}

fn text<'a>(facts: &Facts<'a>, start: u32, end: u32) -> &'a str {
    Span { start, end }.text(facts.source)
}

/// Where the `)` after the parameters ends.
fn head_end(facts: &Facts<'_>, clause: &Clause) -> Option<u32> {
    let last = facts.tree()[*facts.tree()[clause.patterns].last()?].span();
    let after = text(facts, last.end, clause.span.end);
    Some(last.end + u32::try_from(after.find(')')?).ok()? + 1)
}

/// `expr` as written, with its lines after the first as far in as `clause` has
/// them.
fn value(facts: &Facts<'_>, clause: &Clause, expr: ExprId) -> Rest {
    let line = facts.before(facts.span(expr));
    let depth = line.len() - line.trim_start().len();
    let is_choice = matches!(facts.kind(expr), ExprKind::If { .. });
    let margin = facts.before(clause.span).len() + if is_choice { 2 } else { 0 };
    Rest::Value(dedented(facts.text(expr), depth.saturating_sub(margin)))
}

/// A clause that returns `value`, on the line of its `head` if that fits.
fn after_arrow(margin: &str, head: &str, value: &str) -> String {
    let first = value.lines().next().unwrap_or_default();
    let is_choice = value.starts_with("if ") && value.contains('\n');
    let width = [margin, head, " -> ", first].map(|part| part.chars().count());
    if is_choice || width.iter().sum::<usize>() > COLUMNS {
        format!("{head} ->\n{margin}  {value}")
    } else {
        format!("{head} -> {value}")
    }
}

/// The name and the parameters of a clause.
struct Head<'a> {
    facts: &'a Facts<'a>,
    clause: &'a Clause,
}

impl Head<'_> {
    /// The head of a clause that evaluates `read`, with the literal of `guard` in
    /// the place of its name.
    fn written(&self, read: &[ExprId], guard: Option<&Guard<'_>>) -> Option<String> {
        let mut edits = Vec::new();
        for &pattern in &self.facts.tree()[self.clause.patterns] {
            self.rename(pattern, read, guard, &mut edits)?;
        }
        let mut at = self.clause.span.start;
        let mut head = String::new();
        for (span, name) in edits {
            head.push_str(text(self.facts, at, span.start));
            head.push_str(name);
            at = span.end;
        }
        head.push_str(text(self.facts, at, head_end(self.facts, self.clause)?));
        (!head.contains('\n')).then_some(head)
    }

    /// Collects what to write in the place of names. Returns nothing where a name
    /// that is not read cannot become `_`.
    fn rename<'b>(
        &self,
        pattern: PatternId,
        read: &[ExprId],
        guard: Option<&Guard<'b>>,
        edits: &mut Vec<(Span, &'b str)>,
    ) -> Option<()> {
        let (facts, tree) = (self.facts, self.facts.tree());
        let is_read = |name: Name| {
            let word = name.text(facts.source);
            read.iter().any(|&expr| facts.reads(expr, word))
        };
        match tree[pattern] {
            Pattern::Bind(name) => match guard {
                Some(guard) if guard.name.text(facts.source) == name.text(facts.source) => {
                    edits.push((name.0, guard.pattern));
                }
                _ if !is_read(name) => edits.push((name.0, "_")),
                _ => {}
            },
            Pattern::As { name, .. } if !is_read(name) => return None,
            // The `x` in `{x}` is the field's name too.
            Pattern::Record { fields, .. } => {
                let is_left = tree[fields].iter().any(|field| {
                    tree[field.pattern].span() == field.name.0 && !is_read(field.name)
                });
                if is_left {
                    return None;
                }
            }
            _ => {}
        }
        let mut done = Some(());
        tree.for_each_subpattern(pattern, |part| {
            done = done.and_then(|()| self.rename(part, read, guard, edits));
        });
        done
    }
}
