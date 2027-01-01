//! What the rules read of a module: its syntax, and what the checker found.

use faun_frontend::ast::{
    BinaryOp, Clause, ExprId, ExprKind, Item, MethodItem, Name, Pattern, PatternId, Span,
    Statement, Tree, UnaryOp,
};
use faun_frontend::check::{Ty, View};
use faun_frontend::typed::{
    Clause as TypedClause, Definition, Expr, ExprKind as TypedKind, Function, Target,
};
use faun_frontend::{CheckedProgram, ModuleId, Symbol};
use faun_syntax::ParsedFile;
use rustc_hash::FxHashMap as HashMap;

use crate::Edit;
use crate::rules::Finding;

/// The checked expressions and definitions of the package, by where each is
/// written.
pub(crate) struct Typed<'a> {
    exprs: HashMap<(ModuleId, Span), &'a Expr>,
    /// By name, a method's with its type's, as in `List.map`.
    functions: HashMap<(ModuleId, &'a str), &'a Function>,
}

impl<'a> Typed<'a> {
    pub(crate) fn of(checked: &'a CheckedProgram) -> Self {
        let mut typed = Self {
            exprs: HashMap::default(),
            functions: HashMap::default(),
        };
        for function in &checked.program.functions {
            let module = function.module;
            let Definition::Body(clauses) = &function.definition else {
                continue;
            };
            if !checked.context.package.contains(&module) {
                continue;
            }
            let name = checked.context.symbols.spelling(function.name);
            typed.functions.insert((module, name), function);
            for expr in clauses.iter().flat_map(TypedClause::exprs) {
                // Of expressions at one place, the outermost is what is
                // written there, and the others are what it means.
                expr.for_each_within(&mut |inner| {
                    typed.exprs.entry((module, inner.span)).or_insert(inner);
                });
            }
        }
        typed
    }

    /// A definition of the package by its name, as [`Facts::function`] is.
    pub(crate) fn function(&self, module: ModuleId, name: &str) -> Option<&'a Function> {
        self.functions.get(&(module, name)).copied()
    }

    /// The type of what is written at `span`.
    pub(crate) fn ty(&self, module: ModuleId, span: Span) -> Option<Ty> {
        Some(self.exprs.get(&(module, span))?.ty)
    }
}

pub(crate) struct Facts<'a> {
    pub(crate) checked: &'a CheckedProgram,
    pub(crate) module: ModuleId,
    pub(crate) source: &'a str,
    pub(crate) syntax: &'a faun_syntax::Module,
    pub(crate) comments: Vec<Span>,
    typed: &'a Typed<'a>,
    outline: Outline,
}

/// How long the formatter lets a line be.
pub(crate) const COLUMNS: usize = 88;

/// How tightly an expression's parts are bound, loosest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Level {
    /// An `if` or a lambda.
    Whole,
    /// `|`, `&` or `^`.
    Connective,
    /// `is`.
    Test,
    Comparison,
    /// A shift or arithmetic.
    Arithmetic,
    Prefix,
    Postfix,
}

impl Level {
    pub(crate) const fn of(op: BinaryOp) -> Self {
        match op {
            BinaryOp::Or | BinaryOp::Xor | BinaryOp::And => Self::Connective,
            BinaryOp::Equal
            | BinaryOp::NotEqual
            | BinaryOp::Less
            | BinaryOp::LessEqual
            | BinaryOp::Greater
            | BinaryOp::GreaterEqual => Self::Comparison,
            BinaryOp::ShiftLeft
            | BinaryOp::ShiftRight
            | BinaryOp::Add
            | BinaryOp::Subtract
            | BinaryOp::Multiply
            | BinaryOp::Divide
            | BinaryOp::Remainder => Self::Arithmetic,
        }
    }
}

impl<'a> Facts<'a> {
    pub(crate) fn new(
        checked: &'a CheckedProgram,
        module: ModuleId,
        file: &'a ParsedFile<'a>,
        typed: &'a Typed<'a>,
    ) -> Self {
        let mut outline = Outline::default();
        faun_syntax::visit::walk_module(&mut outline, &file.module);
        Self {
            checked,
            module,
            source: file.source(),
            syntax: &file.module,
            comments: file.comments().collect(),
            typed,
            outline,
        }
    }

    pub(crate) const fn tree(&self) -> &'a Tree {
        &self.syntax.tree
    }

    pub(crate) fn kind(&self, expr: ExprId) -> ExprKind {
        self.tree()[expr].kind
    }

    pub(crate) fn bare(&self, expr: ExprId) -> ExprKind {
        self.kind(self.tree().bare(expr))
    }

    pub(crate) fn span(&self, expr: ExprId) -> Span {
        self.tree()[expr].span
    }

    pub(crate) fn text(&self, expr: ExprId) -> &'a str {
        self.span(expr).text(self.source)
    }

    /// What `whole` has after `part`, which begins it.
    pub(crate) fn after(&self, part: ExprId, whole: ExprId) -> Span {
        Span {
            start: self.span(part).end,
            end: self.span(whole).end,
        }
    }

    /// What is written from `start` until `end`.
    pub(crate) fn until(&self, start: Span, end: Span) -> &'a str {
        let (start, end) = (start.start, end.start);
        Span { start, end }.text(self.source)
    }

    /// The `!` that `expr` is written after.
    pub(crate) fn negation(&self, expr: ExprId) -> Option<ExprId> {
        let parent = self.parent(expr)?;
        match self.kind(parent) {
            ExprKind::Unary(UnaryOp::Not, _) => Some(parent),
            ExprKind::Paren(_) => self.negation(parent),
            _ => None,
        }
    }

    pub(crate) fn parent(&self, expr: ExprId) -> Option<ExprId> {
        self.outline.parents.get(&expr).copied()
    }

    /// The checker keeps the place of the parentheses around a value.
    pub(crate) fn typed(&self, mut expr: ExprId) -> Option<&'a Expr> {
        while let Some(parent) = self.parent(expr)
            && matches!(self.kind(parent), ExprKind::Paren(_))
        {
            expr = parent;
        }
        let found = *self.typed.exprs.get(&(self.module, self.span(expr)))?;
        // What an interpolation shows is at its place, and what a section
        // returns at the section's.
        match &found.kind {
            TypedKind::Interpolated { value, .. } => Some(value),
            TypedKind::Lambda(_, body)
                if body.span == found.span && !matches!(self.kind(expr), ExprKind::Section(_)) =>
            {
                Some(body)
            }
            _ => Some(found),
        }
    }

    /// A definition of this module, a method by a name such as `List.map`.
    pub(crate) fn function(&self, name: &str) -> Option<&'a Function> {
        self.typed.functions.get(&(self.module, name)).copied()
    }

    /// Whether a signature or a declared type says what `pattern` matches, so
    /// that the pattern itself does not have to.
    pub(crate) fn is_declared(&self, mut pattern: PatternId) -> bool {
        while let Some(&parent) = self.outline.pattern_parents.get(&pattern) {
            if let Pattern::Constructor { name, .. } = self.tree()[parent] {
                return self.is_constructor(name.text(self.source));
            }
            pattern = parent;
        }
        let function = self.outline.parameters.get(&pattern);
        function.is_some_and(|name| self.is_signed(name.text(self.source)))
    }

    /// `Ok` and `Error` are of whatever type is in them, as a tag is.
    fn is_constructor(&self, word: &str) -> bool {
        let symbols = &self.checked.context.symbols;
        let types = self.checked.program.data.values();
        !matches!(word, "Ok" | "Error")
            && types
                .flat_map(|data| &data.constructors)
                .any(|constructor| {
                    symbols.spelling(constructor.name).rsplit('.').next() == Some(word)
                })
    }

    pub(crate) fn is_exported(&self, word: &str) -> bool {
        self.syntax.items.iter().any(|item| {
            matches!(item, Item::Exports(exports) if self.tree()[exports.exports]
                .iter()
                .any(|export| export.name.text(self.source) == word))
        })
    }

    fn is_signed(&self, word: &str) -> bool {
        let is_named = |name: Name| name.text(self.source) == word;
        self.syntax.items.iter().any(|item| {
            match item {
            Item::Signature(signature) => is_named(signature.name),
            Item::Data(data) => self.tree()[data.methods].iter().any(|method| {
                matches!(method, MethodItem::Signature(signature) if is_named(signature.name))
            }),
            _ => false,
        }
        })
    }

    /// Whether `expr`, a call of `called`, is where the same type defines
    /// `method`, which cannot call itself.
    pub(crate) fn defines(&self, expr: ExprId, called: &str, method: &str) -> bool {
        self.function(called).is_some() && self.is_inside(expr, method)
    }

    pub(crate) fn is_name(&self, expr: ExprId, word: &str) -> bool {
        matches!(self.kind(expr), ExprKind::Name(name) if name.text(self.source) == word)
    }

    fn any_within(&self, expr: ExprId, test: &dyn Fn(ExprId) -> bool) -> bool {
        let inside = |child| {
            if self.any_within(child, test) {
                Err(())
            } else {
                Ok(())
            }
        };
        test(expr) || self.tree().try_for_each_child(expr, inside).is_err()
    }

    /// Whether `expr` names a type, as before the dot in `Nat.add`.
    pub(crate) fn is_type(&self, expr: ExprId) -> bool {
        matches!(self.kind(expr), ExprKind::Name(name) if name.is_capitalised(self.source))
    }

    pub(crate) fn is_constant(&self, expr: ExprId) -> bool {
        match self.kind(expr) {
            ExprKind::Name(_) | ExprKind::Number(_) => true,
            ExprKind::Paren(inner) => self.is_constant(inner),
            ExprKind::Call(head, arguments) => {
                matches!(self.kind(head), ExprKind::Name(name) if name.is_capitalised(self.source))
                    && self.tree()[arguments]
                        .iter()
                        .all(|&argument| self.is_constant(argument))
            }
            ExprKind::Record(fields) => self.tree()[fields]
                .iter()
                .all(|field| self.is_constant(field.value)),
            ExprKind::String(_) => {
                let mut constant = true;
                self.tree().for_each_child(expr, |_| constant = false);
                constant
            }
            _ => false,
        }
    }

    /// Where `word` is read.
    pub(crate) fn names(&self, word: &str) -> impl Iterator<Item = ExprId> {
        let names = self.outline.names.iter().copied();
        names.filter(move |&name| self.is_name(name, word))
    }

    /// Whether `expr` is in a clause named `word`.
    pub(crate) fn is_inside(&self, expr: ExprId, word: &str) -> bool {
        let at = self.span(expr).start;
        self.outline
            .clauses
            .iter()
            .rev()
            .find(|clause| clause.0.start <= at)
            .is_some_and(|clause| clause.text(self.source) == word)
    }

    /// The first expression in `expr` that passes `test`.
    pub(crate) fn find(&self, expr: ExprId, test: &dyn Fn(ExprId) -> bool) -> Option<ExprId> {
        if test(expr) {
            return Some(expr);
        }
        let mut found = None;
        self.tree().for_each_child(expr, |child| {
            found = found.or_else(|| self.find(child, test));
        });
        found
    }

    /// What `whole` has before `part` and after it.
    pub(crate) fn around(&self, part: ExprId, whole: ExprId) -> (&'a str, &'a str) {
        let (part, whole) = (self.span(part), self.span(whole));
        let before = Span {
            start: whole.start,
            end: part.start,
        };
        let after = Span {
            start: part.end,
            end: whole.end,
        };
        (before.text(self.source), after.text(self.source))
    }

    /// Whether `word` is written anywhere in `expr`.
    pub(crate) fn reads(&self, expr: ExprId, word: &str) -> bool {
        self.any_within(expr, &|inner| self.is_name(inner, word))
    }

    /// Whether evaluating `expr` performs an effect.
    pub(crate) fn has_effect(&self, expr: ExprId) -> bool {
        self.any_within(expr, &|inner| {
            self.tree().is_effect_call(inner, self.source)
        })
    }

    pub(crate) fn has_lambda(&self, expr: ExprId) -> bool {
        self.any_within(expr, &|inner| {
            matches!(self.kind(inner), ExprKind::Lambda(..))
        })
    }

    pub(crate) fn is_argument(&self, expr: ExprId) -> bool {
        self.parent(expr).is_some_and(|parent| {
            matches!(
                self.kind(parent),
                ExprKind::Call(..) | ExprKind::Method { .. }
            )
        })
    }

    /// Whether a chain of members starts at a section's dot.
    pub(crate) fn begins_section(&self, mut expr: ExprId) -> bool {
        loop {
            expr = match self.kind(expr) {
                ExprKind::Member(inner, _)
                | ExprKind::Try(inner)
                | ExprKind::Method {
                    receiver: inner, ..
                } => inner,
                ExprKind::Name(name) => return name.text(self.source) == ".",
                _ => return false,
            }
        }
    }

    /// Whether `expr` is what its clause or lambda returns.
    pub(crate) fn returns(&self, expr: ExprId) -> bool {
        let Some(parent) = self.parent(expr) else {
            return true;
        };
        match self.kind(parent) {
            ExprKind::Lambda(..) | ExprKind::Return(_) => true,
            ExprKind::Paren(_) => self.returns(parent),
            ExprKind::If { condition, .. } => condition != expr && self.returns(parent),
            ExprKind::Match(value, _) => value != expr && self.returns(parent),
            ExprKind::Block(lines) => {
                matches!(self.tree()[lines].last(), Some(&Statement::Value(last)) if last == expr)
                    && self.returns(parent)
            }
            _ => false,
        }
    }

    pub(crate) fn source_before(&self, at: Span) -> &'a str {
        let start = Span::default().start;
        let end = at.start;
        Span { start, end }.text(self.source)
    }

    /// What the line of `at` has before it.
    pub(crate) fn before(&self, at: Span) -> &'a str {
        let before = self.source_before(at);
        before.rsplit_once('\n').map_or(before, |(_, line)| line)
    }

    /// What the line of `at` has before it and after it.
    pub(crate) fn line(&self, at: Span) -> (&'a str, &'a str) {
        let before = self.before(at);
        let start = self.source_before(at).len() + at.text(self.source).len();
        let after = self.source[start..].split('\n').next();
        (before, after.unwrap_or_default())
    }

    /// Whether `text`, in the place of `at`, is on one line that is not too
    /// long.
    pub(crate) fn fits(&self, at: Span, text: &str) -> bool {
        let (before, after) = self.line(at);
        let width = [before, text, after].map(|part| part.chars().count());
        !text.contains('\n') && width.iter().sum::<usize>() <= COLUMNS
    }

    /// `parts` in brackets at `at`, on one line if they fit.
    pub(crate) fn laid_out(&self, at: Span, open: &str, parts: &[String], close: &str) -> String {
        let before = self.before(at);
        let line = format!("{open}{}{close}", parts.join(", "));
        if !line.contains('\n') && before.chars().count() + line.chars().count() <= COLUMNS {
            return line;
        }
        let indent = &before[..before.len() - before.trim_start().len()];
        let separator = format!(",\n{indent}  ");
        format!(
            "{open}\n{indent}  {}\n{indent}{close}",
            parts.join(&separator)
        )
    }

    /// A finding that `text` can be written in the place of `expr`.
    pub(crate) fn replaced(
        &self,
        expr: ExprId,
        message: String,
        text: String,
        level: Level,
    ) -> Finding {
        let text = self.in_place(expr, text, level);
        let span = self.span(expr);
        Finding {
            span,
            message,
            help: format!("write `{text}`"),
            fix: Some(vec![Edit { span, text }]),
        }
    }

    /// A finding that `test`, or its opposite, can be written in the place of
    /// `expr`.
    pub(crate) fn tested(
        &self,
        expr: ExprId,
        message: String,
        test: ExprId,
        positive: bool,
    ) -> Finding {
        if positive {
            let written = self.text(test).to_owned();
            self.replaced(expr, message, written, self.level(test))
        } else {
            let written = format!("!{}", self.at_least(test, Level::Postfix));
            self.replaced(expr, message, written, Level::Prefix)
        }
    }

    pub(crate) fn ty(&self, expr: ExprId) -> Option<Ty> {
        Some(self.typed(expr)?.ty)
    }

    pub(crate) fn is_named(ty: Ty, name: Symbol) -> bool {
        matches!(ty.view(), View::Named(named, _) if named == name)
    }

    /// Whether values of `ty` are whole numbers.
    pub(crate) fn is_integer(&self, ty: Ty) -> bool {
        let View::Named(name, _) = ty.view() else {
            return false;
        };
        let types = ["Nat", "Int", "U8", "U16", "U32", "U64"];
        self.standard(name)
            .is_some_and(|name| types.contains(&name))
    }

    pub(crate) fn is_number(&self, ty: Ty) -> bool {
        let is_float = matches!(ty.view(), View::Named(name, _)
            if matches!(self.standard(name), Some("F32" | "F64")));
        is_float || self.is_integer(ty)
    }

    pub(crate) fn is_natural(&self, expr: ExprId) -> bool {
        matches!(self.ty(expr).map(Ty::view), Some(View::Named(name, _)) if self.standard(name) == Some("Nat"))
    }

    /// The standard library's name for what `expr` calls, such as `List.map`.
    pub(crate) fn called(&self, expr: ExprId) -> Option<&'a str> {
        self.standard(self.callee(expr)?)
    }

    /// The function that `expr` calls.
    pub(crate) fn callee(&self, expr: ExprId) -> Option<Symbol> {
        match &self.typed(expr)?.kind {
            TypedKind::Method(Target::Direct(symbol), _) => Some(*symbol),
            TypedKind::Call(head, _) => match head.kind {
                TypedKind::Function(symbol) => Some(symbol),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether the type that has `method` has one named `other` as well.
    pub(crate) fn has_beside(&self, method: Symbol, other: &str) -> bool {
        let symbols = &self.checked.context.symbols;
        let named = symbols.text(method).rsplit_once('.');
        named.is_some_and(|(ty, _)| symbols.find(&format!("{ty}.{other}")).is_some())
    }

    pub(crate) fn standard(&self, symbol: Symbol) -> Option<&'a str> {
        let symbols = &self.checked.context.symbols;
        symbols
            .text(symbol)
            .starts_with("Mfaun_")
            .then(|| symbols.spelling(symbol))
    }

    /// The `True` or `False` that `expr` is.
    pub(crate) fn boolean(&self, expr: ExprId) -> Option<bool> {
        let TypedKind::Constructor(name) = self.typed(expr)?.kind else {
            return None;
        };
        let prelude = &self.checked.context.prelude;
        if name == prelude.bool_true {
            Some(true)
        } else {
            (name == prelude.bool_false).then_some(false)
        }
    }

    pub(crate) fn level(&self, expr: ExprId) -> Level {
        match self.kind(expr) {
            ExprKind::If { .. } | ExprKind::Lambda(..) => Level::Whole,
            ExprKind::Is(..) | ExprKind::Match(..) => Level::Test,
            ExprKind::Binary { op, .. } => Level::of(op),
            ExprKind::Unary(..) => Level::Prefix,
            _ => Level::Postfix,
        }
    }

    /// `expr` as written, in parentheses if it binds more loosely than
    /// `level`.
    pub(crate) fn at_least(&self, expr: ExprId, level: Level) -> String {
        let text = self.text(expr);
        if self.level(expr) < level {
            format!("({text})")
        } else {
            text.to_owned()
        }
    }

    /// The loosest an expression can be in the place of `expr`.
    pub(crate) fn needed(&self, expr: ExprId) -> Level {
        let Some(parent) = self.parent(expr) else {
            return Level::Whole;
        };
        match self.kind(parent) {
            ExprKind::Binary {
                op: BinaryOp::And | BinaryOp::Or,
                ..
            } => Level::Test,
            ExprKind::Binary { op, .. } => match Level::of(op) {
                Level::Connective => Level::Comparison,
                Level::Comparison => Level::Arithmetic,
                _ => Level::Prefix,
            },
            ExprKind::Is(..) => Level::Comparison,
            ExprKind::Match(value, _) if value == expr => Level::Comparison,
            ExprKind::Unary(..)
            | ExprKind::Try(_)
            | ExprKind::Member(..)
            | ExprKind::Build { .. } => Level::Postfix,
            ExprKind::Method { receiver, .. } if receiver == expr => Level::Postfix,
            ExprKind::Call(head, _) if head == expr => Level::Postfix,
            _ => Level::Whole,
        }
    }

    /// How tightly tests joined with `op` in the place of `expr` are bound,
    /// which need no parentheses beside another `op`.
    pub(crate) fn joined_by(&self, expr: ExprId, op: BinaryOp) -> Level {
        let is_beside = self.parent(expr).is_some_and(
            |parent| matches!(self.kind(parent), ExprKind::Binary { op: found, .. } if found == op),
        );
        if is_beside {
            Level::Test
        } else {
            Level::Connective
        }
    }

    /// `text`, which binds as tightly as `level`, written in the place of
    /// `expr`.
    pub(crate) fn in_place(&self, expr: ExprId, text: String, level: Level) -> String {
        if level < self.needed(expr) {
            format!("({text})")
        } else {
            text
        }
    }
}

#[derive(Default)]
struct Outline {
    parents: HashMap<ExprId, ExprId>,
    /// In the order written.
    clauses: Vec<Name>,
    names: Vec<ExprId>,
    pattern_parents: HashMap<PatternId, PatternId>,
    /// What each parameter is one of.
    parameters: HashMap<PatternId, Name>,
}

impl faun_syntax::visit::Visit for Outline {
    fn clause(&mut self, tree: &Tree, clause: &Clause) {
        self.clauses.push(clause.name);
        let parameters = tree[clause.patterns].iter();
        self.parameters
            .extend(parameters.map(|&parameter| (parameter, clause.name)));
        faun_syntax::visit::walk_clause(self, tree, clause);
    }

    fn expr(&mut self, tree: &Tree, expr: ExprId) {
        if matches!(tree[expr].kind, ExprKind::Name(_)) {
            self.names.push(expr);
        }
        tree.for_each_child(expr, |child| {
            self.parents.insert(child, expr);
        });
        faun_syntax::visit::walk_expr(self, tree, expr);
    }

    fn pattern(&mut self, tree: &Tree, pattern: PatternId) {
        tree.for_each_subpattern(pattern, |part| {
            self.pattern_parents.insert(part, pattern);
        });
        faun_syntax::visit::walk_pattern(self, tree, pattern);
    }
}
