//! A file's text, and the positions an editor counts in it.

use faun_syntax::Span;
use serde_json::{Value, json};

/// What a position's `character` counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Encoding {
    #[default]
    Utf16,
    Utf8,
}

impl Encoding {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Utf16 => "utf-16",
            Self::Utf8 => "utf-8",
        }
    }

    pub(crate) fn width(self, text: &str) -> usize {
        match self {
            Self::Utf16 => text.encode_utf16().count(),
            Self::Utf8 => text.len(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Text {
    written: String,
    /// The offset at which each line starts.
    lines: Vec<usize>,
    encoding: Encoding,
}

impl Text {
    pub(crate) fn new(text: String, encoding: Encoding) -> Self {
        let breaks = text.match_indices('\n').map(|(at, _)| at + 1);
        let lines = std::iter::once(0).chain(breaks).collect();
        Self {
            written: text,
            lines,
            encoding,
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.written
    }

    /// A position past the end of its line is at the end, and one within a
    /// character is before it.
    pub(crate) fn offset(&self, position: &Value) -> Option<usize> {
        let field = |name: &str| usize::try_from(position.get(name)?.as_u64()?).ok();
        let (line, character) = (field("line")?, field("character")?);
        let Some(&start) = self.lines.get(line) else {
            return Some(self.written.len());
        };
        let line = self.written[start..].split('\n').next().unwrap_or_default();
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut counted = 0;
        for (at, letter) in line.char_indices() {
            counted += self.encoding.width(letter.encode_utf8(&mut [0; 4]));
            if counted > character {
                return Some(start + at);
            }
        }
        Some(start + line.len())
    }

    /// An offset within a character is counted from before it.
    pub(crate) fn position(&self, offset: usize) -> Value {
        let mut offset = offset.min(self.written.len());
        while !self.written.is_char_boundary(offset) {
            offset -= 1;
        }
        let line = self.lines.partition_point(|&start| start <= offset) - 1;
        let character = self.encoding.width(&self.written[self.lines[line]..offset]);
        json!({ "line": line, "character": character })
    }

    pub(crate) fn range(&self, span: Span) -> Value {
        let (start, end) = bounds(span);
        json!({ "start": self.position(start), "end": self.position(end) })
    }

    pub(crate) fn span(&self, range: &Value) -> Option<Span> {
        let start = self.offset(range.get("start")?)?;
        let end = self.offset(range.get("end")?)?;
        Some(Span::new(start, end.max(start)))
    }

    /// The one edit that makes this text `new`.
    pub(crate) fn least_edit(&self, new: &str) -> Option<Value> {
        let changed = Difference::between(self.as_str(), new)?;
        let range = self.range(Span::new(changed.start, changed.old_end));
        Some(json!({ "range": range, "newText": &new[changed.start..changed.new_end] }))
    }

    /// Applies one of a `didChange`'s edits.
    pub(crate) fn apply(&mut self, change: &Value) -> Option<()> {
        let written = change.get("text")?.as_str()?;
        let text = match change.get("range") {
            None => written.to_owned(),
            Some(range) => {
                let (start, end) = bounds(self.span(range)?);
                [&self.written[..start], written, &self.written[end..]].concat()
            }
        };
        *self = Self::new(text, self.encoding);
        Some(())
    }
}

/// The one stretch that differs between two texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Difference {
    pub(crate) start: usize,
    pub(crate) old_end: usize,
    pub(crate) new_end: usize,
}

impl Difference {
    /// None where the texts are the same.
    pub(crate) fn between(old: &str, new: &str) -> Option<Self> {
        if old == new {
            return None;
        }
        let same = |(old, new): &((usize, char), char)| old.1 == *new;
        let start = (old.char_indices().zip(new.chars()))
            .find(|pair| !same(pair))
            .map_or_else(|| old.len().min(new.len()), |((at, _), _)| at);
        let (old_rest, new_rest) = (&old[start..], &new[start..]);
        let end: usize = (old_rest.chars().rev().zip(new_rest.chars().rev()))
            .take_while(|(old, new)| old == new)
            .map(|(letter, _)| letter.len_utf8())
            .sum();
        Some(Self {
            start,
            old_end: old.len() - end,
            new_end: new.len() - end,
        })
    }

    /// Where an offset into the new text was in the old, unless it is new.
    pub(crate) const fn to_old(self, offset: usize) -> Option<usize> {
        if offset <= self.start {
            Some(offset)
        } else if offset >= self.new_end {
            Some(offset - self.new_end + self.old_end)
        } else {
            None
        }
    }

    /// Where an offset into the old text is in the new, unless it is gone.
    pub(crate) const fn to_new(self, offset: usize) -> Option<usize> {
        if offset <= self.start {
            Some(offset)
        } else if offset >= self.old_end {
            Some(offset - self.old_end + self.new_end)
        } else {
            None
        }
    }
}

pub(crate) fn bounds(span: Span) -> (usize, usize) {
    let index = |at| usize::try_from(at).expect("u32 fits usize");
    (index(span.start), index(span.end))
}

pub(crate) const fn contains(outer: Span, inner: Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

#[cfg(test)]
mod tests {
    use super::*;

    const WRITTEN: &str = "a = 1\nß𝄞x = \"é\"\r\nlast";

    #[test]
    fn each_boundary_survives_a_round_trip() {
        for encoding in [Encoding::Utf8, Encoding::Utf16] {
            let text = Text::new(WRITTEN.to_owned(), encoding);
            for (at, letter) in WRITTEN.char_indices() {
                if letter != '\n' {
                    assert_eq!(text.offset(&text.position(at)), Some(at), "{encoding:?}");
                }
            }
        }
    }

    #[test]
    fn a_character_outside_the_bmp_is_two_units() {
        let at = WRITTEN.find('x').unwrap();
        let utf16 = Text::new(WRITTEN.to_owned(), Encoding::Utf16);
        assert_eq!(utf16.position(at), json!({ "line": 1, "character": 3 }));
        let within = json!({ "line": 1, "character": 2 });
        assert_eq!(utf16.offset(&within), WRITTEN.find('𝄞'));
        let utf8 = Text::new(WRITTEN.to_owned(), Encoding::Utf8);
        assert_eq!(utf8.position(at), json!({ "line": 1, "character": 6 }));
    }

    #[test]
    fn an_offset_moves_with_the_text_around_it() {
        let moved = Difference::between("a = é + b", "a = ê(1) + b").unwrap();
        assert_eq!(moved.to_old(2), Some(2));
        assert_eq!(moved.to_old(6), None);
        assert_eq!(moved.to_old(12), Some(9));
        assert_eq!(moved.to_new(9), Some(12));
        assert_eq!(Difference::between("aa", "aaa").unwrap().new_end, 3);
        assert_eq!(Difference::between("a", "a"), None);
    }

    #[test]
    fn a_position_past_the_end_is_at_the_end() {
        let text = Text::new(WRITTEN.to_owned(), Encoding::Utf16);
        let far = |line| json!({ "line": line, "character": 99 });
        assert_eq!(text.offset(&far(0)), Some(5));
        assert_eq!(text.offset(&far(1)), WRITTEN.find('\r'));
        assert_eq!(text.offset(&far(9)), Some(WRITTEN.len()));
    }
}
