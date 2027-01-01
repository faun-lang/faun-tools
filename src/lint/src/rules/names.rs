use faun_frontend::ast::{Clause, Item, MethodItem, Name, SignatureDecl};
use faun_frontend::check::{Ty, View};

use super::Finding;
use crate::facts::Facts;

/// Checks each definition once, where it is first written.
pub(super) fn all(facts: &Facts<'_>) -> Vec<(&'static str, Finding)> {
    let mut found = Vec::new();
    let mut last = "";
    for definition in definitions(facts) {
        let word = definition.name.text(facts.source);
        if word != last {
            last = word;
            found.extend(definition.check(facts));
        }
    }
    found
}

fn definitions(facts: &Facts<'_>) -> Vec<Definition> {
    let mut definitions = Vec::new();
    for item in &facts.syntax.items {
        match item {
            Item::Signature(signature) => definitions.push(Definition::signed(signature, None)),
            Item::Clause(clause) => definitions.push(Definition::clause(clause, None)),
            Item::Data(data) => {
                let owner = Some(data.name);
                let methods = facts.tree()[data.methods].iter();
                definitions.extend(methods.filter_map(|method| match method {
                    MethodItem::Signature(signature) => Some(Definition::signed(signature, owner)),
                    MethodItem::Clause(clause) => Some(Definition::clause(clause, owner)),
                    MethodItem::Expect(_) | MethodItem::Error(_) => None,
                }));
            }
            _ => {}
        }
    }
    definitions
}

struct Definition {
    name: Name,
    parameters: usize,
    /// The type a method is of.
    owner: Option<Name>,
}

impl Definition {
    fn signed(signature: &SignatureDecl, owner: Option<Name>) -> Self {
        Self {
            name: signature.name,
            parameters: signature.ty.parameters.len(),
            owner,
        }
    }

    fn clause(clause: &Clause, owner: Option<Name>) -> Self {
        Self {
            name: clause.name,
            parameters: clause.patterns.len(),
            owner,
        }
    }

    fn check(&self, facts: &Facts<'_>) -> Option<(&'static str, Finding)> {
        let (prefix, rest) = self.name.text(facts.source).split_once('_')?;
        if matches!(prefix, "is" | "has" | "can") {
            return self.check_test(facts, prefix);
        }
        self.owner?;
        let result = self.result(facts)?;
        let returns_result = Facts::is_named(result, facts.checked.context.prelude.result);
        let (rule, message, better) = match prefix {
            "as" | "into" => (
                "needless_prefix",
                format!("this conversion is named `{prefix}_`"),
                format!("to_{rest}"),
            ),
            "get" if self.parameters == 1 => (
                "needless_prefix",
                "this property is named `get_`".to_owned(),
                rest.to_owned(),
            ),
            "from" if !returns_result => (
                "prefix_and_type",
                "a name with `from_` returns a `Result`".to_owned(),
                format!("of_{rest}"),
            ),
            "of" if returns_result => (
                "prefix_and_type",
                "a name with `of_` returns no `Result`".to_owned(),
                format!("from_{rest}"),
            ),
            _ => return None,
        };
        // The better name may be that of another definition.
        let is_free = facts.function(&self.qualified(facts, &better)).is_none();
        is_free.then(|| (rule, self.finding(message, format!("name it `{better}`"))))
    }

    /// A test that may fail is still a test.
    fn check_test(&self, facts: &Facts<'_>, prefix: &str) -> Option<(&'static str, Finding)> {
        let prelude = &facts.checked.context.prelude;
        let result = self.result(facts)?;
        let tested = match result.view() {
            View::Named(name, &[value, _]) if name == prelude.result => value,
            _ => result,
        };
        (!Facts::is_named(tested, prelude.bool_)).then(|| {
            let message = format!("a name with `{prefix}_` returns a `Bool`");
            let help = "name it for what it returns".to_owned();
            ("prefix_and_type", self.finding(message, help))
        })
    }

    fn qualified(&self, facts: &Facts<'_>, word: &str) -> String {
        self.owner.map_or_else(
            || word.to_owned(),
            |owner| format!("{}.{word}", owner.text(facts.source)),
        )
    }

    fn result(&self, facts: &Facts<'_>) -> Option<Ty> {
        let word = self.name.text(facts.source);
        let ty = facts.function(&self.qualified(facts, word))?.scheme.ty;
        Some(match ty.view() {
            View::Function(_, result) => result,
            _ => ty,
        })
    }

    const fn finding(&self, message: String, help: String) -> Finding {
        Finding {
            span: self.name.0,
            message,
            help,
            fix: None,
        }
    }
}
