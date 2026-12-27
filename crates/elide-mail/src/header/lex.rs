//! The tokens of a structured header value (an address list, a MIME type).
//!
//! Space, comments, quoted strings, domain literals, words, and the specials
//! that separate them, each by its raw bytes.

use std::iter;
use std::ops::Range;

use winnow::combinator::{alt, eof, not, opt, repeat};
use winnow::error::EmptyError;
use winnow::prelude::*;
use winnow::token::{any, none_of, one_of, take_till, take_while};
use winnow::{LocatingSlice, Result};

use super::is_space;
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
///
/// Lexing never fails: every byte is in a token, and a quoted string, comment,
/// or domain literal left open runs on to the value's end.
pub(super) fn tokens(raw: &[u8], range: Range<usize>, specials: &[u8]) -> Vec<Token> {
    let mut input = Input::new(&raw[..range.end]);
    input.next_slice(range.start);
    let literals = specials.contains(&b'[');
    // Checked before scanning, so where `[` opens no literal it is read as a
    // word without a scan to the value's end per `[`.
    let literal = move |input: &mut Input<'_>| -> Result<Range<usize>, EmptyError> {
        if !literals {
            return Err(EmptyError);
        }
        delimited_by(b'[', b']').span().parse_next(input)
    };
    let mut token = alt((
        take_while(1.., is_space).span().map(Token::Space),
        comment.span().map(Token::Comment),
        delimited_by(b'"', b'"').span().map(Token::Quoted),
        literal.map(Token::Literal),
        one_of(|b| specials.contains(&b))
            .with_span()
            .map(|(byte, span)| Token::Special(byte, span.start)),
        take_till(1.., |b| {
            is_space(b) || b == b'(' || b == b'"' || specials.contains(&b)
        })
        .span()
        .map(Token::Word),
    ));
    iter::from_fn(|| token.parse_next(&mut input).ok()).collect()
}

/// One of the specials `set`, in a run of tokens.
pub(super) fn special<'t>(set: &'static [u8]) -> impl Parser<&'t [Token], Token, EmptyError> {
    one_of(is(set))
}

/// Whether a token is one of the specials `set`.
pub(super) fn is(set: &'static [u8]) -> impl Fn(Token) -> bool + Copy {
    move |token| matches!(token, Token::Special(byte, _) if set.contains(&byte))
}

/// The raw bytes of a structured header value, each token by where it is.
type Input<'a> = LocatingSlice<&'a [u8]>;

/// A comment: its parentheses, the comments nested in it, and quoted pairs.
///
/// Read by counting the comments open rather than by recursion, as how
/// deep they nest is the sender's to choose. Space a comment left open runs
/// on to at the value's end stays its own, as [`inner_space`] keeps it.
fn comment(input: &mut Input<'_>) -> Result<(), EmptyError> {
    let rest = input.peek_finish();
    if rest.first() != Some(&b'(') {
        return Err(EmptyError);
    }
    let mut depth = 0usize;
    let mut at = 0;
    // Where the comment ends if it is left open: after its last byte that
    // is not space.
    let mut solid = 0;
    let len = loop {
        let Some(&byte) = rest.get(at) else {
            break solid;
        };
        at += 1;
        match byte {
            b'\\' if rest.get(at).copied().is_some_and(is_quotable) => at += 1,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    break at;
                }
            }
            byte if is_space(byte) => continue,
            _ => {}
        }
        solid = at;
    };
    input.next_slice(len);
    Ok(())
}

/// A token opened by `open` and closed by the first `close` no backslash
/// quotes: a quoted string, a domain literal (RFC 5322 §4.4 lets one hold
/// quoted pairs, so an escaped `]` does not close it).
fn delimited_by<'a>(open: u8, close: u8) -> impl Parser<Input<'a>, (), EmptyError> {
    (
        open,
        repeat::<_, _, (), _, _>(
            0..,
            alt((
                quoted_pair,
                inner_space,
                none_of(move |b| b == close || is_space(b)).void(),
            )),
        ),
        opt(close),
    )
        .void()
}

/// A backslash and the byte it quotes.
fn quoted_pair(input: &mut Input<'_>) -> Result<(), EmptyError> {
    (b'\\', any.verify(|&b| is_quotable(b)))
        .void()
        .parse_next(input)
}

/// Whether a backslash before `b` quotes it: anything but a line break,
/// which stays the field's own (one ending it is never taken into a value).
pub(super) fn is_quotable(b: u8) -> bool {
    !matches!(b, b'\r' | b'\n')
}

/// Space inside a delimited token: not the space a token left open runs on
/// to at the value's end, which stays its own, so writing the token again
/// keeps it.
fn inner_space(input: &mut Input<'_>) -> Result<(), EmptyError> {
    (take_while(1.., is_space), not(eof))
        .void()
        .parse_next(input)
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
            b'\\' if raw.get(at + 1).copied().is_some_and(is_quotable) => at += 1,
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
            if raw[at] == b'\\' && at + 1 < end && is_quotable(raw[at + 1]) {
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
        // In a comment, a parenthesis ends a word too.
        let separates =
            |b: u8| super::is_space(b) || (context == Context::Comment && matches!(b, b'(' | b')'));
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
    use std::time::{Duration, Instant};

    use super::*;

    /// Where specials hold no `[`, one opens no literal: it is read as a word,
    /// with no scan to the value's end for each one. The bound catches a
    /// quadratic blowup, not a slow run.
    #[test]
    fn an_unopened_literal_is_a_word_read_in_linear_time() {
        // Spaced apart, each `[` is a candidate of its own.
        let raw = "[ ".repeat(100_000);
        let started = Instant::now();
        let read = tokens(raw.as_bytes(), 0..raw.len(), b";=");
        assert!(started.elapsed() < Duration::from_secs(60));
        let expected: Vec<_> = (0..raw.len())
            .step_by(2)
            .flat_map(|i| [Token::Word(i..i + 1), Token::Space(i + 1..i + 2)])
            .collect();
        assert_eq!(read, expected);
    }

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
    fn deeply_nested_comments_are_read_without_recursion() {
        let raw = "(".repeat(1_000_000);
        let tokens = tokens(raw.as_bytes(), 0..raw.len(), b"");
        assert_eq!(tokens, [Token::Comment(0..raw.len())]);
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
