//! The tokens of a structured header value (an address list, a MIME type):
//! space, comments, quoted strings, domain literals, words, and the specials
//! that separate them, each by its raw bytes.

use std::ops::Range;

use super::text::{Context, Decoded, decode_word};

/// One token of a structured header value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Token {
    /// Space, folding line breaks included.
    Space(Range<usize>),
    /// A comment, its parentheses included.
    Comment(Range<usize>),
    /// A quoted string, its quotes included.
    Quoted(Range<usize>),
    /// A domain literal, its brackets included.
    Literal(Range<usize>),
    /// A run of anything else.
    Word(Range<usize>),
    /// One of the specials the value is lexed with, and where it is.
    Special(u8, usize),
}

impl Token {
    /// The token's raw bytes.
    pub(super) fn range(&self) -> Range<usize> {
        match self {
            Self::Space(range)
            | Self::Comment(range)
            | Self::Quoted(range)
            | Self::Literal(range)
            | Self::Word(range) => range.clone(),
            Self::Special(_, at) => *at..*at + 1,
        }
    }

    /// Whether the token is space or a comment, which separates others.
    pub(super) fn is_space(&self) -> bool {
        matches!(self, Self::Space(_) | Self::Comment(_))
    }
}

/// The tokens of the value `range` of `raw`, with `specials` separating
/// words. A `[` among them opens a domain literal.
pub(super) fn tokens(raw: &[u8], range: Range<usize>, specials: &[u8]) -> Vec<Token> {
    let space = super::is_space;
    let end = range.end;
    let mut out = Vec::new();
    let mut at = range.start;
    while at < end {
        let start = at;
        let byte = raw[at];
        if space(byte) {
            while at < end && space(raw[at]) {
                at += 1;
            }
            out.push(Token::Space(start..at));
        } else if byte == b'(' {
            let mut depth = 0;
            while at < end {
                match raw[at] {
                    b'\\' => at += 1,
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            at += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                at += 1;
            }
            at = open_end(raw, start, at.min(end));
            out.push(Token::Comment(start..at));
        } else if byte == b'"' {
            at = open_end(raw, start, closing(raw, at + 1..end, b'"'));
            out.push(Token::Quoted(start..at));
        } else if byte == b'[' && specials.contains(&b'[') {
            // A domain literal may hold quoted pairs (RFC 5322 §4.4), so an
            // escaped `]` does not close it.
            at = open_end(raw, start, closing(raw, at + 1..end, b']'));
            out.push(Token::Literal(start..at));
        } else if specials.contains(&byte) {
            out.push(Token::Special(byte, at));
            at += 1;
        } else {
            while at < end
                && !space(raw[at])
                && !b"(\"".contains(&raw[at])
                && !specials.contains(&raw[at])
            {
                at += 1;
            }
            out.push(Token::Word(start..at));
        }
    }
    out
}

/// Where the token whose content is `range` of `raw` ends: past the first
/// `close` no backslash quotes, or at the range's end.
fn closing(raw: &[u8], range: Range<usize>, close: u8) -> usize {
    let mut at = range.start;
    while at < range.end && raw[at] != close {
        at += 1 + usize::from(raw[at] == b'\\');
    }
    (at + 1).min(range.end)
}

/// Where a delimited token from `start` to `end` ends: at `end`, unless it
/// was left open and ran on to the value's end, when it ends before the space
/// and line break it ran over there, so writing it again keeps them. A closed
/// one ends with its delimiter, never space.
fn open_end(raw: &[u8], start: usize, end: usize) -> usize {
    let mut at = end;
    while at > start + 1 && super::is_space(raw[at - 1]) {
        at -= 1;
    }
    at
}

/// Whether the delimited token `range` of `raw` (a quoted string or a
/// comment, as [`tokens`] read it) was closed, rather than left open to run
/// on to the value's end: its last byte is the delimiter that closes it, not
/// one a backslash quotes or one closing a comment nested in it.
pub(super) fn is_closed(raw: &[u8], range: Range<usize>) -> bool {
    let Some(&open) = raw.get(range.start) else {
        return false;
    };
    let mut depth = 0usize;
    let mut at = range.start;
    while at < range.end {
        match raw[at] {
            b'\\' => at += 1,
            b'"' if open == b'"' && at > range.start => return at + 1 == range.end,
            b'(' if open == b'(' => depth += 1,
            b')' if open == b'(' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return at + 1 == range.end;
                }
            }
            _ => {}
        }
        at += 1;
    }
    false
}

/// How a delimited token is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Delimiter {
    /// A quoted string: each quoted pair as the character it quotes.
    Quoted,
    /// A quoted string read as mail readers read a quoted MIME parameter
    /// value (`filename="=?UTF-8?B?…?="`): each encoded word in it as the
    /// text it encodes too.
    QuotedWords,
    /// A comment: each encoded word in it as the text it encodes (RFC 2047
    /// §5).
    Comment,
}

impl Delimiter {
    /// The syntax its inside is written in.
    fn context(self) -> Context {
        match self {
            Self::Quoted | Self::QuotedWords => Context::Quoted,
            Self::Comment => Context::Comment,
        }
    }

    /// Whether the encoded words in it are read as the text they encode.
    fn reads_words(self) -> bool {
        self != Self::Quoted
    }
}

impl Decoded {
    /// The delimited token `range` of `raw` (its delimiters included), read
    /// as `delimiter` says: folding line breaks left out, and each quoted
    /// pair as the character it quotes.
    pub(super) fn delimited(&mut self, raw: &[u8], range: Range<usize>, delimiter: Delimiter) {
        let context = delimiter.context();
        let start = range.start + 1;
        let end = range.end - usize::from(is_closed(raw, range));
        let text = |out: &mut Self, range: Range<usize>| {
            if delimiter.reads_words() {
                out.worded(raw, range, context);
            } else {
                out.unfolded(raw, range, context);
            }
        };
        let mut run = start;
        let mut at = start;
        while at < end {
            if raw[at] == b'\\' && at + 1 < end {
                text(self, run..at);
                // A pair quotes a whole character, however many bytes it is
                // in UTF-8 (RFC 6532), so at most four bytes are read.
                let quoted = &raw[at + 1..end.min(at + 5)];
                let len = quoted
                    .utf8_chunks()
                    .next()
                    .and_then(|chunk| chunk.valid().chars().next())
                    .map_or(1, char::len_utf8);
                self.atomic(
                    &String::from_utf8_lossy(&quoted[..len]),
                    at..at + 1 + len,
                    context,
                );
                at += 1 + len;
                run = at;
            } else {
                at += 1;
            }
        }
        text(self, run..end);
    }

    /// The text `range` of `raw`: each encoded word as the text it encodes,
    /// the space between two of them left out, and the rest as written in
    /// `context`.
    fn worded(&mut self, raw: &[u8], range: Range<usize>, context: Context) {
        let separates = |b: u8| super::is_space(b) || b == b'(' || b == b')';
        let mut run = range.start;
        let mut after_word = false;
        let mut at = range.start;
        while at < range.end {
            if separates(raw[at]) {
                at += 1;
                continue;
            }
            let word = at..(at..range.end)
                .find(|&i| separates(raw[i]))
                .unwrap_or(range.end);
            at = word.end;
            let Some(bytes) = decode_word(&raw[word.clone()]) else {
                after_word = false;
                continue;
            };
            let gap = run..word.start;
            if !(after_word && raw[gap.clone()].iter().all(|&b| b.is_ascii_whitespace())) {
                self.unfolded(raw, gap, context);
            }
            self.encoded(raw, word.clone(), bytes);
            run = word.end;
            after_word = true;
        }
        self.unfolded(raw, run..range.end, context);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_split_into_their_tokens() {
        let raw = b"\"J \\\"D\\\"\" (x (y)) <a@b>";
        let tokens = tokens(raw, 0..raw.len(), b"<>@");
        assert_eq!(
            tokens,
            [
                Token::Quoted(0..9),
                Token::Space(9..10),
                Token::Comment(10..17),
                Token::Space(17..18),
                Token::Special(b'<', 18),
                Token::Word(19..20),
                Token::Special(b'@', 20),
                Token::Word(21..22),
                Token::Special(b'>', 22),
            ]
        );
    }

    #[test]
    fn an_unclosed_quote_ends_before_the_closing_line_break() {
        let raw = b"\"a\r\n b\r\n";
        assert_eq!(
            tokens(raw, 0..raw.len(), b""),
            [Token::Quoted(0..6), Token::Space(6..8)]
        );
    }

    #[test]
    fn an_escaped_last_quote_leaves_a_quoted_string_open() {
        let raw = b"\"a\\\"";
        let token = tokens(raw, 0..raw.len(), b"");
        assert_eq!(token, [Token::Quoted(0..raw.len())]);
        assert!(!is_closed(raw, 0..raw.len()));
        let mut out = Decoded::default();
        out.delimited(raw, 0..raw.len(), Delimiter::Quoted);
        assert_eq!(out.text, "a\"");
        assert!(is_closed(b"\"a\\\"\"", 0..5));
        assert!(is_closed(b"(a (b))", 0..7));
        assert!(!is_closed(b"(a \\)", 0..5));
        assert!(!is_closed(b"(a (b)", 0..6));
    }

    #[test]
    fn a_quoted_pair_reads_as_what_it_quotes() {
        let raw = b"\"a\\\"b\r\n c\"";
        let mut out = Decoded::default();
        out.delimited(raw, 0..raw.len(), Delimiter::Quoted);
        assert_eq!(out.text, "a\"b c");
        assert_eq!(out.offsets().raw_ranges(1..2), vec![2..4]);
    }
}
