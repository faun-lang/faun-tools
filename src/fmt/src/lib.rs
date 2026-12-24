//! Writes Faun source in one layout.
//!
//! The layout is decided by a Faun program, in `faun`. What it returns is
//! used only where it has the tokens and comments of its input, so a mistake in
//! it cannot change a program.

mod program;

use std::path::Path;

use faun_frontend::ast::Span;
use faun_frontend::{Diagnostic, Source, Sources};
use faun_syntax::lex::{self, Kind};

use program::Failure;

/// Returns the text of the module at `path`, which need not be a file, in the
/// one layout.
///
/// The first call prepares the formatter, in milliseconds, and later ones in the
/// process use it again. Needs the stack that parsing `source` needs.
///
/// # Errors
/// Reports syntax errors, and a `# fmt:` comment that is not between two
/// definitions or elements.
#[expect(clippy::missing_panics_doc, reason = "the source was just added")]
pub fn format(path: &Path, source: &str) -> Result<String, Diagnostic> {
    let mut sources = Sources::default();
    let id = sources.add(path, source);
    let file = sources.get(id).expect("the source was just added");
    faun_frontend::parse_module(file)?;
    let formatted = program::run(source).map_err(|failure| match failure {
        Failure::MisplacedMarker(line) => misplaced_marker(file, line),
        Failure::Other(reason) => broken(path, reason),
    })?;
    if meaningful_text(source) != meaningful_text(&formatted) {
        return Err(broken(path, "it would change the file's tokens"));
    }
    if faun_syntax::parse(&formatted).is_err() {
        return Err(broken(path, "its result has a syntax error"));
    }
    Ok(formatted)
}

fn misplaced_marker(file: &Source, line: usize) -> Diagnostic {
    let before: usize = file
        .text()
        .split_inclusive('\n')
        .take(line - 1)
        .map(str::len)
        .sum();
    let text = file.text()[before..].lines().next().unwrap_or_default();
    let start = before + text.len() - text.trim_start().len();
    Diagnostic::new("`# fmt: off` and `# fmt: on` need to be in the same brackets")
        .at(file, Span::new(start, before + text.trim_end().len()))
        .help("put each on a line between two definitions or two elements")
}

fn broken(path: &Path, reason: impl Into<String>) -> Diagnostic {
    Diagnostic::new(format!(
        "the formatter has a bug, so `{}` is left as it is",
        path.display()
    ))
    .note(reason)
}

/// The tokens and comments of a source in order, without what the formatter may
/// change: the space between them, the space after a comment, and a comma
/// before a closing bracket.
fn meaningful_text(source: &str) -> Option<Vec<(Option<Kind>, &str)>> {
    let tokens = lex::lex(source).ok()?;
    let mut comments = lex::comments(source, &tokens).peekable();
    let mut texts = Vec::with_capacity(tokens.len());
    // Where the last comma is in `texts`, while only comments follow it.
    let mut comma = None;
    for token in &tokens {
        while let Some(comment) = comments.next_if(|comment| comment.start < token.start) {
            texts.push((None, comment.text(source).trim_end()));
        }
        if matches!(token.kind, Kind::RParen | Kind::RBracket | Kind::RBrace)
            && let Some(comma) = comma
        {
            texts.remove(comma);
        }
        comma = (token.kind == Kind::Comma).then_some(texts.len());
        texts.push((Some(token.kind), token.text(source)));
    }
    Some(texts)
}

#[cfg(test)]
mod tests {
    use super::meaningful_text;

    #[test]
    fn only_space_and_last_commas_may_change() {
        let same = |a, b| meaningful_text(a) == meaningful_text(b);
        assert!(same("x=[a,b]", "x = [\n  a,\n  b,\n]\n"));
        assert!(same("x = [a # b \n]", "x = [\n  a,  # b\n]\n"));
        assert!(!same("x = [a, b]", "x = [b, a]"));
        assert!(!same("x = [a, b]", "x = [a b]"));
        assert!(!same("x = f(a)", "x = f (a)"));
        assert!(!same("x = a # b\n", "x = a\n"));
        assert!(!same("# a\nx = 1", "x = 1\n# a\n"));
        assert!(!same("x = \"a  b\"", "x = \"a b\""));
    }
}
