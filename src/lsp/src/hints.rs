//! Inferred types shown beside the names a body binds.

use faun_frontend::ModuleId;
use faun_frontend::check::View;
use faun_syntax::Span;
use faun_syntax::ast::{ExprId, ExprKind, Name, Pattern, PatternId, Statement, Tree};
use faun_syntax::visit::{Visit, walk_expr};
use serde_json::{Value, json};

use crate::analysis::Within;
use crate::navigation::written;
use crate::text::contains;
use crate::workspace::Opened;

/// A longer type takes more of the line than it is worth.
const WIDEST: usize = 40;

/// The names whose types the code beside them does not say.
#[derive(Default)]
struct Untyped(Vec<Name>);

impl Untyped {
    fn bound(&mut self, tree: &Tree, pattern: PatternId) {
        if let Pattern::Bind(name) = tree[pattern] {
            self.0.push(name);
        }
    }
}

impl Visit for Untyped {
    fn expr(&mut self, tree: &Tree, expr: ExprId) {
        match tree[expr].kind {
            ExprKind::Lambda(parameters, _) => {
                for &parameter in &tree[parameters] {
                    self.bound(tree, parameter);
                }
            }
            ExprKind::Block(lines) => {
                for line in &tree[lines] {
                    if let Statement::Binding { pattern, value } = *line
                        && !is_plain(tree, value)
                    {
                        self.bound(tree, pattern);
                    }
                }
            }
            _ => {}
        }
        walk_expr(self, tree, expr);
    }
}

/// Whether a value's type is plain from how it is written.
fn is_plain(tree: &Tree, value: ExprId) -> bool {
    matches!(
        tree[tree.bare(value)].kind,
        ExprKind::Number(_)
            | ExprKind::String(_)
            | ExprKind::Record(_)
            | ExprKind::Lambda(..)
            | ExprKind::Name(_)
    )
}

pub(crate) fn hints(opened: &Opened<'_>, wanted: Span) -> Value {
    let syntax = opened.analysis.survey.syntax(opened.module);
    let mut untyped = Untyped::default();
    for item in &syntax.items {
        untyped.item(&syntax.tree, item);
    }
    let names = untyped
        .0
        .into_iter()
        .filter(|name| contains(wanted, name.0));
    names
        .filter_map(|name| hint(opened, opened.module, name.0))
        .collect()
}

fn hint(opened: &Opened<'_>, module: ModuleId, name: Span) -> Option<Value> {
    let ty = opened.analysis.local(module, name)?;
    if matches!(ty.view(), View::Var(_)) {
        return None;
    }
    let shown = written(opened.analysis, ty);
    if shown.chars().count() > WIDEST {
        return None;
    }
    let range = opened.range(Within { module, at: name })?;
    Some(json!({ "position": range["end"], "label": format!(" : {shown}"), "kind": 1 }))
}
