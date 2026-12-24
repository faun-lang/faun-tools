//! Finds functions that two modules of a package each define.

use std::fmt::Write as _;
use std::mem::discriminant;

use faun_frontend::diagnostic::Diagnostic;
use faun_frontend::typed::{Clause, Definition, Expr, ExprKind, Function};
use faun_frontend::{CheckedProgram, Symbol};
use rustc_hash::FxHashMap as HashMap;

use crate::Lint;

/// How many expressions a function has at least for a second one like it to
/// be more than chance.
const SIZE: usize = 12;

pub(crate) fn same_definition(checked: &CheckedProgram) -> Vec<Lint> {
    let mut first: HashMap<String, &Function> = HashMap::default();
    let mut lints = Vec::new();
    for function in &checked.program.functions {
        let Definition::Body(clauses) = &function.definition else {
            continue;
        };
        if !checked.context.package.contains(&function.module) {
            continue;
        }
        let Some(meaning) = meaning(function.name, clauses) else {
            continue;
        };
        let other = *first.entry(meaning).or_insert(function);
        if other.module != function.module {
            lints.push(lint(checked, function, other));
        }
    }
    lints
}

fn lint(checked: &CheckedProgram, function: &Function, other: &Function) -> Lint {
    let name = |function: &Function| checked.context.symbols.spelling(function.name);
    let source = |function: &Function| checked.context.source(function.module);
    let message = format!(
        "`{}` does what `{}` in another module does",
        name(function),
        name(other)
    );
    Lint {
        rule: "same_definition",
        module: function.module,
        span: function.span,
        diagnostic: Diagnostic::new(message)
            .at(source(function), function.span)
            .secondary(source(other), other.span, "the same but for its names")
            .into_warning()
            .help("keep one, and import it in the other module"),
        fix: None,
    }
}

/// What a function does, in which only the names of its own bindings and of
/// itself are left out, or nothing where it does little.
fn meaning(name: Symbol, clauses: &[Clause]) -> Option<String> {
    let mut text = String::new();
    let mut size = 0;
    for clause in clauses {
        write!(text, "{:?}{:?}", clause.signature, clause.patterns).ok()?;
        write!(text, "{}", clause.guard.is_some()).ok()?;
        for expr in clause.exprs() {
            expr.for_each_within(&mut |inner| {
                size += 1;
                write!(text, "{:?}", discriminant(&inner.kind)).ok();
                write_own(name, inner, &mut text).ok();
            });
        }
    }
    (size >= SIZE).then_some(text)
}

/// Writes what `expr` says apart from the expressions in it, of which it
/// writes how many there are where that varies.
fn write_own(function: Symbol, expr: &Expr, text: &mut String) -> std::fmt::Result {
    match &expr.kind {
        ExprKind::Function(name) if *name == function => write!(text, "itself"),
        ExprKind::Local(local) => write!(text, "{local:?}"),
        ExprKind::Function(name) | ExprKind::Constructor(name) | ExprKind::Project(_, name) => {
            write!(text, "{name:?}")
        }
        ExprKind::Construct(name, parts) => write!(text, "{name:?}{}", parts.len()),
        ExprKind::Literal(literal) => write!(text, "{literal:?}"),
        ExprKind::Numeral(numeral) => write!(text, "{numeral:?}"),
        ExprKind::List(parts, rest) => write!(text, "{}{}", parts.len(), rest.is_some()),
        ExprKind::Tuple(parts) | ExprKind::Call(_, parts) => write!(text, "{}", parts.len()),
        ExprKind::Record(fields) | ExprKind::Update(_, fields) => fields
            .iter()
            .try_for_each(|(name, _)| write!(text, "{name:?}")),
        ExprKind::Lambda(patterns, _) => write!(text, "{patterns:?}"),
        ExprKind::Is(_, pattern) => write!(text, "{pattern:?}"),
        ExprKind::Method(target, parts) => write!(text, "{target:?}{}", parts.len()),
        ExprKind::Connective(target, ..) | ExprKind::Interpolated { target, .. } => {
            write!(text, "{target:?}")
        }
        ExprKind::Match(_, arms) => arms
            .iter()
            .try_for_each(|arm| write!(text, "{:?}{}", arm.pattern, arm.guard.is_some())),
        ExprKind::Block(body) => body
            .bindings
            .iter()
            .try_for_each(|line| write!(text, "{:?}", line.pattern)),
        ExprKind::Try(_) | ExprKind::Return(_) | ExprKind::If(..) => Ok(()),
    }
}
