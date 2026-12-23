//! The brackets open in code that need not parse.

pub(crate) const fn is_in_name(letter: char) -> bool {
    letter.is_ascii_alphanumeric() || letter == '_'
}

pub(crate) const fn is_in_name_or_effect(letter: char) -> bool {
    is_in_name(letter) || letter == '!'
}

const fn closer(open: char) -> char {
    match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        other => other,
    }
}

/// A bracket or a quote without its other half.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Open {
    pub(crate) bracket: char,
    pub(crate) at: usize,
    pub(crate) is_call: bool,
    /// Commas directly within it.
    pub(crate) commas: usize,
}

/// What closes `open`, the last first.
pub(crate) fn closers(open: &[Open]) -> String {
    open.iter().rev().map(|open| closer(open.bracket)).collect()
}

/// The brackets open at the end of `code`. None in a string or a comment.
pub(crate) fn scan(code: &str) -> Option<Vec<Open>> {
    let mut open: Vec<Open> = Vec::new();
    let mut letters = code.char_indices().peekable();
    while let Some((at, letter)) = letters.next() {
        let bracket = |bracket, at| Open {
            bracket,
            at,
            is_call: bracket == '(' && code[..at].ends_with(is_in_name_or_effect),
            commas: 0,
        };
        if is_in_string(&open) {
            match letter {
                '\\' => drop(letters.next()),
                '"' => drop(open.pop()),
                '$' => {
                    let splice = letters.next_if(|&(_, next)| next == '{');
                    open.extend(splice.map(|(at, brace)| bracket(brace, at)));
                }
                _ => {}
            }
            continue;
        }
        match letter {
            '#' => letters.find(|&(_, letter)| letter == '\n').map(drop)?,
            '"' | '(' | '[' | '{' => open.push(bracket(letter, at)),
            ')' | ']' | '}' => drop(open.pop()),
            ',' => {
                if let Some(open) = open.last_mut() {
                    open.commas += 1;
                }
            }
            '\'' => {
                let end = character_end(code, at);
                while letters.next_if(|&(next, _)| next <= end).is_some() {}
            }
            _ => {}
        }
    }
    (!is_in_string(&open)).then_some(open)
}

fn is_in_string(open: &[Open]) -> bool {
    open.last().is_some_and(|open| open.bracket == '"')
}

/// Where the character literal that opens at `start` closes, or `start`.
fn character_end(code: &str, start: usize) -> usize {
    let rest = &code[start + 1..];
    let escaped = 1 + usize::from(rest.starts_with('\\'));
    let mut letters = rest.char_indices().skip(escaped);
    let end = letters.find(|&(_, letter)| letter == '\'');
    end.map_or(start, |(length, _)| start + 1 + length)
}
