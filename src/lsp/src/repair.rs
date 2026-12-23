//! Text the parser accepts, from text it does not.
//!
//! What is wrong is overwritten with spaces, so that every offset still
//! names the same place in the editor's text.

use std::ops::Range;

use faun_frontend::diagnostic::Location;
use faun_syntax::ast::{HeaderValue, Imported, Item, MethodItem, Module};
use faun_syntax::{Span, parse_lenient};

use crate::brackets::{Open, scan};
use crate::text::{bounds, contains};

/// Rounds that blank the line of each error. One that is not of its own line
/// alone, such as a missing bracket's, moves to another.
const LINE_ROUNDS: usize = 3;

/// Enough for a file with an error in most of its items.
const ITEM_ROUNDS: usize = 20;

/// `text` with what does not parse blanked.
pub(crate) fn repaired(text: &str) -> String {
    let (_, errors) = parse_lenient(text);
    let mut text = text.to_owned();
    if !errors.is_empty() {
        let closed = without_open_lines(&text);
        if parse_lenient(&closed).1.len() < errors.len() {
            text = closed;
        }
    }
    for round in 0..LINE_ROUNDS + ITEM_ROUNDS {
        let (module, errors) = parse_lenient(&text);
        if errors.is_empty() {
            return text;
        }
        let at = errors.iter().map(|error| error.span);
        let wrong: Vec<_> = if round < LINE_ROUNDS {
            at.map(|span| line_at(&text, span)).collect()
        } else {
            let items = failed_items(&module).into_iter();
            items.chain(at).map(bounds).map(range).collect()
        };
        let mut changed = false;
        for wrong in wrong {
            changed |= blank(&mut text, wrong);
        }
        if !changed && round >= LINE_ROUNDS {
            break;
        }
    }
    " ".repeat(text.len())
}

/// `text` without each line that opens a bracket for lines indented more, and
/// has none. The parser would say that an earlier bracket is not closed.
fn without_open_lines(text: &str) -> String {
    let mut closed = text.to_owned();
    let mut start = 0;
    let mut lines = text.split_inclusive('\n');
    while let Some(line) = lines.next() {
        let end = start + line.len();
        let next = lines.clone().find(|line| !line.trim().is_empty());
        let next = next.unwrap_or_default();
        // The methods in a type's `.(` are not indented.
        let is_block = |open: &Open| line[..open.at].ends_with('.');
        let is_open = scan(line).is_some_and(|open| !open.iter().all(is_block));
        let is_continued =
            indentation(next) > indentation(line) || next.trim_start().starts_with([')', ']', '}']);
        if is_open && !is_continued {
            blank(&mut closed, start..end);
        }
        start = end;
    }
    closed
}

fn indentation(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn failed_items(module: &Module) -> Vec<Span> {
    let mut failed = Vec::new();
    for item in &module.items {
        match item {
            Item::Error(span) => failed.push(*span),
            Item::Data(data) => {
                let methods = module.tree[data.methods].iter();
                failed.extend(methods.filter_map(|method| match method {
                    MethodItem::Error(span) => Some(*span),
                    _ => None,
                }));
            }
            _ => {}
        }
    }
    failed
}

const fn range((start, end): (usize, usize)) -> Range<usize> {
    start..end
}

fn line_at(text: &str, span: Span) -> Range<usize> {
    let (start, _) = bounds(span);
    let start = text.floor_char_boundary(start.min(text.len()));
    let first = text[..start].rfind('\n').map_or(0, |at| at + 1);
    let last = text[start..].find('\n').map_or(text.len(), |at| start + at);
    first..last
}

/// Whether there was anything to blank.
pub(crate) fn blank(text: &mut String, wrong: Range<usize>) -> bool {
    let start = text.floor_char_boundary(wrong.start.min(text.len()));
    let end = text.ceil_char_boundary(wrong.end.min(text.len()));
    let blank: String = (text[start..end].bytes())
        .map(|byte| if byte == b'\n' { '\n' } else { ' ' })
        .collect();
    let changed = blank != text[start..end];
    text.replace_range(start..end, &blank);
    changed
}

/// Blanks the import, the export or the definition at `location`, which keeps
/// the module from loading.
pub(crate) fn blank_at(text: &mut String, location: &Location) -> bool {
    let Some(at) = span_of(text, location) else {
        return false;
    };
    let (module, _) = parse_lenient(text);
    let wrong = part_at(&module, at).unwrap_or(at);
    let (start, mut end) = bounds(wrong);
    let mut from = start;
    let is_listed = module.items.iter().all(|item| span(item) != wrong);
    if is_listed {
        let rest = &text[end..];
        let before = text[..start].trim_end();
        if rest.trim_start().starts_with(',') {
            end += rest.find(',').map_or(0, |comma| comma + 1);
        } else if before.ends_with(',') {
            from = before.len() - 1;
        }
    }
    blank(text, from..end)
}

fn span_of(text: &str, location: &Location) -> Option<Span> {
    let line = text.split_inclusive('\n').take(location.line - 1);
    let start: usize = line.map(str::len).sum();
    let line = text.get(start..)?.split('\n').next()?;
    let mark = usize::from(line.starts_with('\u{feff}'));
    let offset = |character| {
        let mut letters = line.char_indices().map(|(at, _)| at);
        letters.nth(character + mark).unwrap_or(line.len())
    };
    let first = location.column - 1;
    let end = offset(first + location.width);
    Some(Span::new(start + offset(first), start + end))
}

fn part_at(module: &Module, at: Span) -> Option<Span> {
    let tree = &module.tree;
    let item = (module.items.iter()).find(|item| contains(span(item), at))?;
    let part = match item {
        Item::Import(import) => match import.imported {
            Imported::Names(exposures) => (tree[exposures].iter())
                .map(|exposure| exposure.exported.0.through(exposure.local.0))
                .find(|&part| contains(part, at)),
            Imported::Module => None,
        },
        Item::Exports(exports) => (tree[exports.exports].iter())
            .map(|export| export.name.0)
            .find(|&part| contains(part, at)),
        Item::Header(header) => (tree[header.fields].iter())
            .filter_map(|field| match field.value {
                HeaderValue::Packages(packages) => Some(&tree[packages]),
                HeaderValue::Text(_) => None,
            })
            .flatten()
            .map(|dependency| dependency.span)
            .find(|&part| contains(part, at)),
        _ => None,
    };
    Some(part.unwrap_or_else(|| span(item)))
}

pub(crate) const fn span(item: &Item) -> Span {
    match item {
        Item::Header(header) => header.span,
        Item::Import(import) => import.span,
        Item::Exports(exports) => exports.span,
        Item::Data(data) => data.span,
        Item::Alias(alias) => alias.span,
        Item::Constraints(constraints) => constraints.span,
        Item::Signature(signature) => signature.span,
        Item::Clause(clause) | Item::Expect(clause) => clause.span,
        Item::Error(span) => *span,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_in_error_leaves_the_others() {
        let text = "a = 1\nb = é.\nc = 2\n";
        assert_eq!(repaired(text), "a = 1\n       \nc = 2\n");
    }

    #[test]
    fn a_bracket_left_open_is_blamed_on_its_line() {
        let text = "T : U.(\nf(x) -> (\n  y = g(\n  y\n))\n";
        let expected = "T : U.(\nf(x) -> (\n        \n  y\n))\n";
        assert_eq!(repaired(text), expected);
    }

    #[test]
    fn text_that_is_not_faun_is_blank() {
        let text = "}{ ][ \"\n((((\n\u{1}𝄞 = = =";
        let repaired = repaired(text);
        assert_eq!(repaired.len(), text.len());
        assert_eq!(repaired.trim(), "");
    }
}
