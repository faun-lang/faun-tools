//! Runs every rule over a module.

mod booleans;
mod branches;
mod callbacks;
mod cases;
mod chains;
mod clauses;
mod collections;
mod effects;
mod equality;
mod failures;
mod guards;
mod library;
mod lists;
mod names;
mod needless;
mod numbers;
mod operators;
mod printing;
mod records;
mod results;
mod strings;
mod successes;
mod tests;
mod walks;

use faun_frontend::ast::{Clause, ExprId, Item, Pattern, PatternId, Span, Tree};
use faun_syntax::visit::{Visit, walk_clause, walk_expr, walk_item, walk_module, walk_pattern};

use crate::facts::Facts;
use crate::{Edit, Fix, Lint};

/// What a rule says of one place.
pub(crate) struct Finding {
    pub(crate) span: Span,
    pub(crate) message: String,
    pub(crate) help: String,
    pub(crate) fix: Option<Fix>,
}

type ExprRule = fn(&Facts<'_>, ExprId) -> Option<Finding>;

const EXPR_RULES: &[(&str, ExprRule)] = &[
    ("negated_comparison", booleans::negated_comparison),
    ("boolean_comparison", booleans::boolean_comparison),
    ("boolean_choice", booleans::boolean_choice),
    ("named_operator", booleans::named_operator),
    ("boolean_number", numbers::boolean_number),
    ("direct_conversion", numbers::direct_conversion),
    ("printed_newline", printing::printed_newline),
    ("literal_alternatives", tests::literal_alternatives),
    ("range_test", tests::range_test),
    ("tested_tuple", tests::tested_tuple),
    ("needless_lambda", callbacks::needless_lambda),
    ("library_method", library::library_method),
    ("rebuilt_value", results::rebuilt_value),
    ("passed_error", results::passed_error),
    ("replaced_error", failures::replaced_error),
    ("mapped_success", failures::mapped_success),
    ("block_of_one_if", branches::block_of_one_if),
    ("early_return", branches::early_return),
    ("negated_return", branches::negated_return),
    ("named_effect", effects::named_effect),
    ("ignored_unit", effects::ignored_unit),
    ("copied_fields", records::copied_fields),
    ("old_value", records::old_value),
    ("repeated_field", needless::repeated_field),
    ("interpolated_text", strings::interpolated_text),
    ("needless_interpolation", needless::needless_interpolation),
    ("needless_parentheses", needless::needless_parentheses),
];

pub(crate) fn all(facts: &Facts<'_>) -> Vec<Lint> {
    let mut rules = Rules {
        facts,
        lints: Vec::new(),
    };
    for (rule, finding) in names::all(facts) {
        rules.add(rule, finding);
    }
    for (rule, finding) in clauses::all(facts) {
        rules.add(rule, finding);
    }
    for finding in successes::unread_success(facts) {
        rules.add("unread_success", finding);
    }
    walk_module(&mut rules, facts.syntax);
    let mut lints = rules.lints;
    lints.sort_by_key(|lint| lint.span);
    lints
}

struct Rules<'a> {
    facts: &'a Facts<'a>,
    lints: Vec<Lint>,
}

impl Rules<'_> {
    fn add(&mut self, rule: &'static str, finding: Finding) {
        let Finding {
            span,
            message,
            help,
            fix,
        } = finding;
        let module = self.facts.module;
        let source = self.facts.checked.context.source(module);
        let diagnostic = faun_frontend::Diagnostic::new(message)
            .at(source, span)
            .into_warning()
            .help(help);
        self.lints.push(Lint {
            rule,
            module,
            span,
            diagnostic,
            fix: fix
                .filter(|edits| !self.drops_comment(edits))
                .map(|edits| edits.into_iter().map(|edit| self.apart(edit)).collect()),
        });
    }

    /// `if(a)` without its parentheses is `if a`.
    fn apart(&self, mut edit: Edit) -> Edit {
        let is_word = |character: char| character.is_ascii_alphanumeric() || character == '_';
        let before = Span {
            start: 0,
            end: edit.span.start,
        }
        .text(self.facts.source);
        if before.ends_with(is_word) && edit.text.starts_with(is_word) {
            edit.text.insert(0, ' ');
        }
        edit
    }

    fn drops_comment(&self, edits: &[Edit]) -> bool {
        self.facts.comments.iter().any(|comment| {
            edits.iter().any(|edit| {
                edit.span.start <= comment.start
                    && comment.end <= edit.span.end
                    && !edit.text.contains(comment.text(self.facts.source))
            })
        })
    }
}

impl Visit for Rules<'_> {
    /// An `expect` may show on purpose what a spelling gives.
    fn item(&mut self, tree: &Tree, item: &Item) {
        if !matches!(item, Item::Expect(_)) {
            walk_item(self, tree, item);
        }
    }

    fn clause(&mut self, tree: &Tree, clause: &Clause) {
        if clause.name.text(self.facts.source) != "expect" {
            walk_clause(self, tree, clause);
        }
    }

    fn expr(&mut self, tree: &Tree, expr: ExprId) {
        for &(name, rule) in EXPR_RULES {
            if let Some(finding) = rule(self.facts, expr) {
                self.add(name, finding);
            }
        }
        for (rule, finding) in clauses::arms(self.facts, expr) {
            self.add(rule, finding);
        }
        walk_expr(self, tree, expr);
    }

    fn pattern(&mut self, tree: &Tree, pattern: PatternId) {
        if let Some(finding) = records::ignored_fields(self.facts, pattern) {
            self.add("ignored_fields", finding);
        }
        if let Some(finding) = needless::needless_rest(self.facts, pattern) {
            self.add("needless_rest", finding);
        }
        if let Pattern::Record { fields, .. } = tree[pattern] {
            let fields = tree[fields].iter().filter_map(|field| {
                let Pattern::Bind(name) = tree[field.pattern] else {
                    return None;
                };
                Some((field.name, name))
            });
            if let Some(finding) = needless::named_twice(self.facts, fields) {
                self.add("repeated_field", finding);
            }
        }
        walk_pattern(self, tree, pattern);
    }
}
