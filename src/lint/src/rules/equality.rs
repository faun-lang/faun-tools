use faun_frontend::ast::{
    BinaryOp, Clause, DataDecl, DataRepresentation, ExprId, ExprKind, Item, MethodItem, Name,
    Pattern, PatternId, SignatureDecl, Span, Type,
};

use super::Finding;
use super::clauses::{self, Group};
use crate::Edit;
use crate::facts::Facts;

/// The `equals` that compares every field of every constructor is the one the
/// compiler writes for a signature alone.
pub(super) fn written_equals(facts: &Facts<'_>, group: &Group<'_>) -> Option<Finding> {
    let owner = group.owner?;
    let (first, last) = (group.clauses.first()?, group.clauses.last()?);
    let is_equals = |name: Name| name.text(facts.source) == "equals";
    let data = facts.syntax.items.iter().find_map(|item| match item {
        Item::Data(data) if data.name == owner => Some(data),
        _ => None,
    })?;
    if !is_equals(first.name) || !compares_all(facts, data, &group.clauses)? {
        return None;
    }
    let mut methods = facts.tree()[data.methods].iter();
    let signature = methods.find_map(|method| match method {
        MethodItem::Signature(signature) if is_equals(signature.name) => Some(signature),
        _ => None,
    })?;
    if !is_derivable(facts, signature, data) || signature.span.end > first.span.start {
        return None;
    }
    Some(Finding {
        span: first.span.through(last.span),
        message: "these clauses compare each field, as a derived `equals` does".to_owned(),
        help: "keep only the signature".to_owned(),
        fix: Some(vec![Edit {
            span: Span {
                start: signature.span.end,
                end: last.span.end,
            },
            text: String::new(),
        }]),
    })
}

/// Whether each constructor has one clause that compares all its fields, and
/// one after them says `False` of two constructors.
fn compares_all(facts: &Facts<'_>, data: &DataDecl, clauses: &[&Clause]) -> Option<bool> {
    let mut left = constructors(facts, data);
    let mut clauses = clauses;
    if left.len() > 1 {
        let (other, before) = clauses.split_last()?;
        if !is_otherwise_false(facts, other) {
            return None;
        }
        clauses = before;
    }
    for clause in clauses {
        let compared = compared_fields(facts, clause)?;
        let at = left
            .iter()
            .position(|constructor| *constructor == compared)?;
        left.swap_remove(at);
    }
    Some(left.is_empty())
}

/// Whether both parameters are written as the type itself.
fn is_derivable(facts: &Facts<'_>, signature: &SignatureDecl, data: &DataDecl) -> bool {
    let word = data.name.text(facts.source);
    facts.tree()[signature.ty.parameters].iter().all(|&parameter| {
        matches!(facts.tree()[parameter], Type::Named { name, .. } if name.text(facts.source) == word)
    })
}

/// A constructor's name and how many fields it has.
type Shape<'a> = (&'a str, usize);

fn constructors<'a>(facts: &Facts<'a>, data: &DataDecl) -> Vec<Shape<'a>> {
    match data.representation {
        DataRepresentation::Sum(constructors) => facts.tree()[constructors]
            .iter()
            .map(|constructor| {
                (
                    constructor.name.text(facts.source),
                    constructor.fields.len(),
                )
            })
            .collect(),
        DataRepresentation::Wrapper(_) => vec![(data.name.text(facts.source), 1)],
    }
}

/// Whether `clause` is `equals(_, _) -> False`.
fn is_otherwise_false(facts: &Facts<'_>, clause: &Clause) -> bool {
    let tree = facts.tree();
    let mut patterns = tree[clause.patterns].iter();
    patterns.all(|&pattern| matches!(tree[pattern], Pattern::Wild(_)))
        && clauses::result(clause).and_then(|result| facts.boolean(result)) == Some(false)
}

/// The constructor whose every field `clause` compares with the same field of
/// another, in order.
fn compared_fields<'a>(facts: &Facts<'a>, clause: &Clause) -> Option<Shape<'a>> {
    let tree = facts.tree();
    let [left, right] = tree[clause.patterns] else {
        return None;
    };
    let (name, left) = fields(facts, left)?;
    let (other, right) = fields(facts, right)?;
    if name != other || left.len() != right.len() {
        return None;
    }
    let result = clauses::result(clause)?;
    let is_compared = if left.is_empty() {
        facts.boolean(result) == Some(true)
    } else {
        let mut compared = Vec::new();
        comparisons(facts, result, &mut compared)?;
        let pairs = left.iter().copied().zip(right.iter().copied());
        compared.into_iter().eq(pairs)
    };
    is_compared.then_some((name, left.len()))
}

/// The names in `Constructor(a, b)`, which each bind a field.
fn fields<'a>(facts: &Facts<'a>, pattern: PatternId) -> Option<(&'a str, Vec<&'a str>)> {
    let tree = facts.tree();
    let Pattern::Constructor { name, fields, .. } = tree[pattern] else {
        return None;
    };
    let bound = tree[fields].iter().map(|&field| match tree[field] {
        Pattern::Bind(name) => Some(name.text(facts.source)),
        _ => None,
    });
    Some((name.text(facts.source), bound.collect::<Option<_>>()?))
}

/// Collects the names that `a == b & c == d` compares, or returns nothing for
/// any other test.
fn comparisons<'a>(
    facts: &Facts<'a>,
    test: ExprId,
    found: &mut Vec<(&'a str, &'a str)>,
) -> Option<()> {
    let ExprKind::Binary { op, left, right } = facts.bare(test) else {
        return None;
    };
    match op {
        BinaryOp::And => {
            comparisons(facts, left, found)?;
            comparisons(facts, right, found)
        }
        BinaryOp::Equal => {
            let name = |side| match facts.bare(side) {
                ExprKind::Name(name) => Some(name.text(facts.source)),
                _ => None,
            };
            found.push((name(left)?, name(right)?));
            Some(())
        }
        _ => None,
    }
}
