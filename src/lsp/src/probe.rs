//! Asking what can be written at the cursor, in a line that need not parse.
//!
//! A name no program has is put at the cursor, and what the survey says of
//! that name is what can be written there. Each [`Probe`] completes the
//! line differently, and the first whose name survives
//! [repairs](crate::repair::repaired) is surveyed.

use faun_syntax::Span;

use crate::brackets::{closers, is_in_name, is_in_name_or_effect, scan};
use crate::repair::repaired;
use crate::text::bounds;

/// Names for the places a name of either case is written.
const LOWERCASE: &str = "faun_probe";
const CAPITALISED: &str = "FaunProbe";

/// The name being written, up to the cursor.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Typed<'a> {
    text: &'a str,
    pub(crate) start: usize,
    cursor: usize,
    /// Where the name ends, which can be after the cursor.
    end: usize,
}

#[derive(Debug)]
pub(crate) struct Probe {
    pub(crate) text: String,
    pub(crate) name: Span,
}

impl<'a> Typed<'a> {
    pub(crate) fn at(text: &'a str, cursor: usize) -> Self {
        let before = text[..cursor].trim_end_matches(is_in_name);
        let after = text[cursor..].trim_start_matches(is_in_name);
        let after = after.strip_prefix('!').unwrap_or(after);
        Self {
            text,
            start: before.len(),
            cursor,
            end: text.len() - after.len(),
        }
    }

    pub(crate) fn prefix(self) -> &'a str {
        &self.text[self.start..self.cursor]
    }

    pub(crate) fn is_member(self) -> bool {
        self.text[..self.start].ends_with('.')
    }

    /// The first completed line that parses.
    pub(crate) fn probe(self) -> Option<Probe> {
        let open = scan(self.item_before())?;
        let name = if self
            .prefix()
            .starts_with(|letter: char| letter.is_ascii_uppercase())
        {
            CAPITALISED
        } else {
            LOWERCASE
        };
        let (before, after) = (&self.text[..self.start], &self.text[self.end..]);
        let line = before.rfind('\n').map_or(0, |at| at + 1);
        let next_line = after.find('\n').map_or("", |at| &after[at..]);
        let next_item = &after[next_item(after)..];
        let on_line = line.saturating_sub(self.start - self.item_before().len());
        let first = open.partition_point(|open| open.at < on_line);
        let inner = closers(&open[first..]);
        let (earlier, written) = before.split_at(line);
        let indent = &written[..written.len() - written.trim_start().len()];
        let chain = &before[chain_start(before).max(line)..];
        let alone = format!("{earlier}{indent}{chain}");
        let bound = format!("{earlier}{indent}_ = {chain}");
        let outer = closers(&open[..first]);
        let all = closers(&open);
        let candidates = [
            (before, "", after),
            (before, inner.as_str(), next_line),
            (before, "", next_line),
            (alone.as_str(), "", next_line),
            (bound.as_str(), "", next_line),
            (before, all.as_str(), next_item),
            (alone.as_str(), outer.as_str(), next_item),
        ];
        candidates.into_iter().find_map(|(before, closers, after)| {
            let text = repaired(&[before, name, closers, after].concat());
            let name = Span::new(before.len(), before.len() + name.len());
            let is_kept = [LOWERCASE, CAPITALISED].contains(&name.text(&text));
            is_kept.then_some(Probe { text, name })
        })
    }

    /// What is written of the item the name is in.
    fn item_before(self) -> &'a str {
        let before = &self.text[..self.start];
        &before[last_item(before)..]
    }

    /// The call whose arguments the cursor is in: where the function's name
    /// is, and how many arguments are before the cursor.
    pub(crate) fn call(self) -> Option<(Span, usize)> {
        let start = last_item(&self.text[..self.start]);
        let open = scan(self.item_before())?;
        let last = open
            .iter()
            .rev()
            .find(|open| open.bracket == '(' && open.is_call)?;
        let end = start + last.at;
        let name = self.text[..end].trim_end_matches(is_in_name_or_effect);
        Some((Span::new(name.len(), end), last.commas))
    }
}

/// Where the last item before the end of `text` starts. An item starts a line
/// with no space before it.
fn last_item(text: &str) -> usize {
    let starts = |line: &str| line.starts_with(|first: char| first.is_ascii_alphabetic());
    let mut end = text.len();
    loop {
        let start = text[..end].rfind('\n').map_or(0, |at| at + 1);
        if start == 0 || starts(&text[start..]) {
            return start;
        }
        end = start - 1;
    }
}

/// Where the item after the one at the start of `text` starts.
fn next_item(text: &str) -> usize {
    let mut lines = text.match_indices('\n').map(|(at, _)| at);
    let next = lines.find(|at| {
        let line = &text[at + 1..];
        line.starts_with(|first: char| first.is_ascii_alphabetic())
    });
    next.unwrap_or(text.len())
}

/// Where `a.b(c).` starts, at the end of `before`: `before`'s end, where it
/// does not end in a `.`.
fn chain_start(before: &str) -> usize {
    let mut start = before.len();
    loop {
        let Some(receiver) = before[..start].strip_suffix('.') else {
            return start;
        };
        let mut left = receiver;
        loop {
            let last = left.chars().next_back();
            let shorter = match last {
                Some(')' | ']' | '}') => &left[..opening(left)],
                Some('"') => {
                    let text = &left[..left.len() - 1];
                    &text[..text.rfind('"').unwrap_or(text.len())]
                }
                Some(letter) if is_in_name_or_effect(letter) || letter == '?' => {
                    &left[..left.len() - 1]
                }
                _ => break,
            };
            left = shorter;
        }
        if left.len() == receiver.len() {
            return start;
        }
        start = left.len();
    }
}

/// Where the bracket that ends `text` opens.
fn opening(text: &str) -> usize {
    let mut depth = 0;
    for (at, letter) in text.char_indices().rev() {
        match letter {
            ')' | ']' | '}' => depth += 1,
            '(' | '[' | '{' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return at;
        }
    }
    text.len() - 1
}

/// Whether `offset` is in the part of `span` that is written before it.
pub(crate) fn is_within(span: Span, offset: usize) -> bool {
    let (start, end) = bounds(span);
    start <= offset && offset <= end
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The line the probe wrote in place of the one with the cursor, `|`.
    fn probed(marked: &str) -> Option<String> {
        let cursor = marked.find('§').unwrap();
        let text = marked.replace('§', "");
        let probe = Typed::at(&text, cursor).probe()?;
        let line = probe
            .text
            .lines()
            .find(|line| line.contains(LOWERCASE) || line.contains(CAPITALISED));
        Some(line?.trim().to_owned())
    }

    #[test]
    fn a_line_that_does_not_parse_is_mended() {
        let body = |line: &str| probed(&format!("f(x) -> (\n  y = 1\n  {line}\n  y\n)\n"));
        assert_eq!(body("z = x.§").as_deref(), Some("z = x.faun_probe"));
        assert_eq!(
            body("z = g(x, y.§").as_deref(),
            Some("z = g(x, y.faun_probe)")
        );
        assert_eq!(
            body("if x.a(1).si§").as_deref(),
            Some("_ = x.a(1).faun_probe")
        );
        assert_eq!(body("fo§").as_deref(), Some("_ = faun_probe"));
        assert_eq!(
            body("z = \"${x.§").as_deref(),
            Some("z = \"${x.faun_probe}\"")
        );
        assert_eq!(body("z = So§me!(1)").as_deref(), Some("z = FaunProbe(1)"));
        assert_eq!(body("z = \"x.§"), None);
        assert_eq!(body("# x.§"), None);
    }

    #[test]
    fn a_call_is_found_from_its_arguments() {
        let call = |marked: &str| {
            let cursor = marked.find('§').unwrap();
            let text = marked.replace('§', "");
            let (name, before) = Typed::at(&text, cursor).call()?;
            Some((name.text(&text).to_owned(), before))
        };
        assert_eq!(call("a = f!(1, (2, 3), §"), Some(("f!".to_owned(), 2)));
        assert_eq!(call("a = x.g(',', [1, §])"), Some(("g".to_owned(), 1)));
        assert_eq!(call("a = (1, §)"), None);
    }
}
