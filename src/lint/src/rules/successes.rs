use faun_frontend::ast::{Clause, ExprId, ExprKind, Item, Pattern, Statement};

use super::Finding;
use crate::facts::Facts;

/// Private functions whose every `Ok` holds one constant that no caller reads.
pub(super) fn unread_success(facts: &Facts<'_>) -> Vec<Finding> {
    let mut clauses = Vec::new();
    for item in &facts.syntax.items {
        if let Item::Clause(clause) = item {
            clauses.push(clause);
        }
    }
    clauses
        .chunk_by(|a, b| a.name.text(facts.source) == b.name.text(facts.source))
        .filter_map(|function| {
            let first = function.first()?.name;
            let name = first.text(facts.source);
            let constant = only_success(facts, name, function)?;
            (!facts.is_exported(name) && is_unread(facts, name)).then(|| Finding {
                span: first.0,
                message: format!("every `Ok` of `{name}` has `{constant}`, which nothing reads"),
                help: "return `Ok({})`, and callers can leave out the `_ =`".to_owned(),
                fix: None,
            })
        })
        .collect()
}

/// What every `Ok` that a function returns holds, where it is one constant.
fn only_success<'a>(facts: &Facts<'a>, name: &str, function: &[&Clause]) -> Option<&'a str> {
    let tree = facts.tree();
    let mut found = Vec::new();
    for clause in function {
        for branch in tree.branches(clause.results) {
            successes(facts, name, branch.result, &mut found)?;
        }
    }
    let (&first, others) = found.split_first()?;
    let is_unit = matches!(facts.kind(first), ExprKind::Record(_));
    let text = facts.text(first);
    let same = others.iter().all(|&other| facts.text(other) == text);
    (same && !is_unit && facts.is_constant(first)).then_some(text)
}

/// Collects what each `Ok` that `expr` can give holds, or returns nothing
/// where it can give what another function does.
fn successes(facts: &Facts<'_>, name: &str, expr: ExprId, found: &mut Vec<ExprId>) -> Option<()> {
    let tree = facts.tree();
    match facts.kind(expr) {
        ExprKind::Paren(inner) => successes(facts, name, inner, found),
        ExprKind::If { yes, no, .. } => {
            successes(facts, name, yes, found)?;
            successes(facts, name, no, found)
        }
        ExprKind::Match(_, arms) => tree[arms]
            .iter()
            .flat_map(|arm| tree.branches(arm.results))
            .try_for_each(|branch| successes(facts, name, branch.result, found)),
        ExprKind::Block(lines) => {
            let (last, before) = tree[lines].split_last()?;
            for line in before {
                if let Statement::If { early_return, .. } | Statement::Else { early_return, .. } =
                    *line
                {
                    successes(facts, name, early_return, found)?;
                }
            }
            match *last {
                Statement::Value(value) => successes(facts, name, value, found),
                _ => None,
            }
        }
        ExprKind::Return(value) => successes(facts, name, value, found),
        ExprKind::Call(head, arguments) if facts.is_name(head, "Ok") => {
            found.extend(tree[arguments].first());
            Some(())
        }
        ExprKind::Call(head, _) => {
            (facts.is_name(head, "Error") || facts.is_name(head, name)).then_some(())
        }
        _ => None,
    }
}

/// Whether each call of `name` but its own is a line `_ = name(…)?`.
fn is_unread(facts: &Facts<'_>, name: &str) -> bool {
    let mut calls = facts
        .names(name)
        .filter(|&read| !facts.is_inside(read, name))
        .peekable();
    calls.peek().is_some() && calls.all(|read| is_ignored(facts, read).unwrap_or(false))
}

fn is_ignored(facts: &Facts<'_>, function: ExprId) -> Option<bool> {
    let tried = facts.parent(facts.parent(function)?)?;
    let (ExprKind::Try(_), ExprKind::Block(lines)) =
        (facts.kind(tried), facts.kind(facts.parent(tried)?))
    else {
        return None;
    };
    let is_wild = |pattern| matches!(facts.tree()[pattern], Pattern::Wild(_));
    Some(facts.tree()[lines].iter().any(|line| {
        matches!(*line, Statement::Binding { pattern, value } if value == tried && is_wild(pattern))
    }))
}
