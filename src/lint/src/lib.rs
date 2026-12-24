//! Finds spellings and names that have a plainly better one.

mod copies;
mod facts;
mod literals;
mod rules;

use faun_frontend::ast::Span;
use faun_frontend::diagnostic::Diagnostic;
use faun_frontend::{CheckedProgram, ModuleId};

use facts::{Facts, Typed};
pub use literals::plain_literals;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lint {
    /// The rule's name.
    pub rule: &'static str,
    pub module: ModuleId,
    pub span: Span,
    /// A warning, which a tool shows as a lint.
    pub diagnostic: Diagnostic,
    pub fix: Option<Fix>,
}

/// Replaces the text at `span` with `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub span: Span,
    pub text: String,
}

/// Edits to one module, which belong together and do not overlap.
pub type Fix = Vec<Edit>;

/// A module's text after its fixes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fixed {
    pub text: String,
    pub applied: usize,
}

/// Applies each of a module's fixes that touches no earlier one.
pub fn apply<'a>(source: &str, fixes: impl IntoIterator<Item = &'a Fix>) -> Fixed {
    let mut edits: Vec<&Edit> = Vec::new();
    let mut taken: Vec<Span> = Vec::new();
    let mut applied = 0;
    for fix in fixes {
        let Some(whole) = extent(fix) else { continue };
        if taken
            .iter()
            .any(|other| whole.start <= other.end && other.start <= whole.end)
        {
            continue;
        }
        taken.push(whole);
        edits.extend(fix);
        applied += 1;
    }
    edits.sort_by_key(|edit| edit.span);
    let mut text = String::with_capacity(source.len());
    let mut kept = Span::default();
    for edit in edits {
        kept.end = edit.span.start;
        text.push_str(kept.text(source));
        text.push_str(&edit.text);
        kept.start = edit.span.end;
    }
    kept.end = Span::new(0, source.len()).end;
    text.push_str(kept.text(source));
    Fixed { text, applied }
}

/// From the first edit's start to the last one's end.
fn extent(fix: &Fix) -> Option<Span> {
    Some(Span {
        start: fix.iter().map(|edit| edit.span.start).min()?,
        end: fix.iter().map(|edit| edit.span.end).max()?,
    })
}

/// The lints of the package's own modules, in source order.
#[must_use]
pub fn lint(checked: &CheckedProgram) -> Vec<Lint> {
    let typed = Typed::of(checked);
    let mut lints = copies::same_definition(checked);
    for &module in &checked.context.package {
        let source = checked.context.source(module);
        let Ok(file) = faun_syntax::parse_file(source.text()) else {
            continue;
        };
        let facts = Facts::new(checked, module, &file, &typed);
        lints.extend(rules::all(&facts));
    }
    lints
}

#[cfg(test)]
mod tests {
    use super::{Edit, Fixed, Span, apply};

    #[test]
    fn a_fix_that_touches_an_earlier_one_waits() {
        let edit = |start, end, text: &str| Edit {
            span: Span::new(start, end),
            text: text.to_owned(),
        };
        let fixes = [
            vec![edit(8, 9, "C")],
            vec![edit(0, 1, "A"), edit(4, 5, "B")],
            vec![edit(2, 3, "inside the last")],
            vec![edit(9, 10, "")],
        ];
        let expected = Fixed {
            text: "A b B d C".to_owned(),
            applied: 2,
        };
        assert_eq!(apply("a b c d e", &fixes), expected);
    }
}
