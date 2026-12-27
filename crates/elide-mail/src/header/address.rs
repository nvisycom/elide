//! Address lists (RFC 5322 §3.4), read leniently.
//!
//! Each display name, group name, address, and comment is an item.

use std::mem;
use std::ops::Range;

use winnow::Result;
use winnow::combinator::{alt, opt, repeat, separated};
use winnow::error::EmptyError;
use winnow::prelude::*;
use winnow::token::{none_of, take_till};

use super::lex::{self, Delimiter, Token, is, special};
use super::text::{Context, Decoded, decode_word};
use super::{Item, Slot, comments};

/// The specials an address list is lexed with.
const SPECIALS: &[u8] = b"<>,;:@[";

/// The items of the address list `range` of `raw`, in source order.
pub(crate) fn addresses(raw: &[u8], range: Range<usize>) -> Vec<Item> {
    let tokens = lex::tokens(raw, range, SPECIALS);
    let mut items = Vec::new();
    for entry in list(&tokens) {
        if let Some(group) = entry.group {
            items.extend(comments(raw, group.name));
            items.extend(phrase(raw, group.name));
            for member in group.members {
                mailbox(raw, member, &mut items);
            }
        }
        mailbox(raw, entry.mailbox, &mut items);
    }
    items.sort_by_key(|item| item.extent.start);
    items
}

/// One entry of an address list, between its commas: a group, then a
/// mailbox (any tokens a group's `;` leaves before the next comma).
struct Entry<'t> {
    group: Option<Group<'t>>,
    mailbox: &'t [Token],
}

/// A group (RFC 5322 §3.4): its name, and the tokens of each member.
struct Group<'t> {
    name: &'t [Token],
    members: Vec<&'t [Token]>,
}

/// The entries of the address list `tokens`, read leniently: a `,`, `:`, or
/// `;` inside an angle address separates nothing, an angle address or group
/// left open runs on to the list's end, and a `:` inside a group is a word.
fn list(tokens: &[Token]) -> Vec<Entry<'_>> {
    let group = (part(b",:"), special(b":"), members, opt(special(b";")))
        .map(|(name, _, members, _)| Group { name, members });
    let entry = (opt(group), part(b",")).map(|(group, mailbox)| Entry { group, mailbox });
    let mut input = tokens;
    separated(0.., entry, special(b","))
        .parse_next(&mut input)
        .unwrap_or_default()
}

/// The members of a group, up to the `;` closing it.
fn members<'t>(input: &mut &'t [Token]) -> Result<Vec<&'t [Token]>, EmptyError> {
    separated(0.., part(b",;"), special(b",")).parse_next(input)
}

/// The tokens up to the first of the specials `stops` outside an angle
/// address.
fn part<'t>(stops: &'static [u8]) -> impl Parser<&'t [Token], &'t [Token], EmptyError> {
    let angle = (special(b"<"), take_till(0.., is(b">")), opt(special(b">")));
    repeat::<_, _, (), _, _>(0.., alt((angle.void(), none_of(is(stops)).void()))).take()
}

/// The items of the message identifier `range` of `raw` (a `Content-ID`):
/// read as the address it is written as, its address an identifier.
pub(crate) fn identifiers(raw: &[u8], range: Range<usize>) -> Vec<Item> {
    let mut items = addresses(raw, range);
    for item in &mut items {
        if item.slot == Slot::Address {
            item.slot = Slot::Identifier;
        }
    }
    items
}

/// The items of the mailbox `tokens`: its display name, its address, and
/// its comments.
fn mailbox(raw: &[u8], tokens: &[Token], items: &mut Vec<Item>) {
    items.extend(comments(raw, tokens));
    let open = tokens
        .iter()
        .position(|t| matches!(t, Token::Special(b'<', _)));
    let address = match open {
        Some(open) => {
            items.extend(phrase(raw, &tokens[..open]));
            let close = tokens[open..]
                .iter()
                .position(|t| matches!(t, Token::Special(b'>', _)))
                .map_or(tokens.len(), |close| open + close);
            without_route(&tokens[open + 1..close])
        }
        None => tokens,
    };
    items.extend(addr_spec(raw, address));
}

/// The address `tokens` of an angle address without the obsolete route
/// before it (`@relay.example:`), which a reader ignores (RFC 5322 §4.4).
fn without_route(tokens: &[Token]) -> &[Token] {
    let first = tokens.iter().find(|token| !token.is_space());
    if !matches!(first, Some(Token::Special(b'@', _))) {
        return tokens;
    }
    match tokens
        .iter()
        .position(|token| matches!(token, Token::Special(b':', _)))
    {
        Some(colon) => &tokens[colon + 1..],
        None => tokens,
    }
}

/// The display name `tokens` read, written from its first word to its last:
/// quoted strings unquoted, encoded words decoded, and the space between
/// words as one, but for that between two encoded words.
fn phrase(raw: &[u8], tokens: &[Token]) -> Option<Item> {
    let mut decoded = Decoded::default();
    let mut extent: Option<Range<usize>> = None;
    // Whether the last word was an encoded one, and what first separated it
    // from the next: space, or a comment, which reads as one (RFC 5322 §3.2.2)
    // and keeps two encoded words from being adjacent.
    let mut last: Option<bool> = None;
    let (mut gap, mut commented): (Option<Token>, bool) = (None, false);
    for token in tokens {
        let range = token.range();
        let word = match token {
            Token::Space(_) | Token::Comment(_) => {
                gap.get_or_insert_with(|| token.clone());
                commented |= matches!(token, Token::Comment(_));
                continue;
            }
            Token::Word(_) => decode_word(&raw[range.clone()]),
            _ => None,
        };
        let encoded = word.is_some();
        let apart = mem::take(&mut commented) || !(last == Some(true) && encoded);
        match (last, gap.take()) {
            (Some(_), Some(Token::Comment(comment))) => {
                decoded.atomic(" ", comment, Context::Word);
            }
            // A run of space, folded or not, reads as one.
            (Some(_), Some(space)) if apart => {
                let space = space.range();
                if &raw[space.clone()] == b" " {
                    decoded.verbatim(raw, space, Context::Atom);
                } else {
                    decoded.atomic(" ", space, Context::Atom);
                }
            }
            _ => {}
        }
        match (word, token) {
            (Some(word), _) => decoded.encoded(raw, range.clone(), word),
            (None, Token::Quoted(_)) => {
                decoded.delimited(raw, range.clone(), Delimiter::Quoted);
            }
            (None, _) => decoded.verbatim(raw, range.clone(), Context::Atom),
        }
        last = Some(encoded);
        extent.get_or_insert_with(|| range.clone()).end = range.end;
    }
    let extent = extent?;
    let decoded = decoded.finished();
    (!decoded.text.trim().is_empty()).then(|| Item::new(Slot::Name, decoded, extent))
}

/// The address `tokens` read, as written but for the space and comments in
/// it and the line breaks folding a quoted local part, written from its first
/// token to its last.
fn addr_spec(raw: &[u8], tokens: &[Token]) -> Option<Item> {
    let mut decoded = Decoded::default();
    let mut extent: Option<Range<usize>> = None;
    for token in tokens.iter().filter(|token| !token.is_space()) {
        let range = token.range();
        decoded.unfolded(raw, range.clone(), Context::Atom);
        extent.get_or_insert_with(|| range.clone()).end = range.end;
    }
    let extent = extent?;
    (!decoded.text.is_empty()).then(|| Item::new(Slot::Address, decoded, extent))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(raw: &str) -> Vec<(Slot, String, &str)> {
        addresses(raw.as_bytes(), 0..raw.len())
            .into_iter()
            .map(|item| (item.slot, item.decoded.text, &raw[item.extent]))
            .collect()
    }

    #[test]
    fn names_and_addresses_are_read_where_they_stand() {
        assert_eq!(
            read("\"Doe, Jane\" <jane@example.com>, bob@example.com"),
            [
                (Slot::Name, "Doe, Jane".into(), "\"Doe, Jane\""),
                (Slot::Address, "jane@example.com".into(), "jane@example.com"),
                (Slot::Address, "bob@example.com".into(), "bob@example.com"),
            ]
        );
    }

    #[test]
    fn a_group_names_its_members() {
        assert_eq!(
            read("Team: a@x.org, B <b@x.org>;, c@x.org"),
            [
                (Slot::Name, "Team".into(), "Team"),
                (Slot::Address, "a@x.org".into(), "a@x.org"),
                (Slot::Name, "B".into(), "B"),
                (Slot::Address, "b@x.org".into(), "b@x.org"),
                (Slot::Address, "c@x.org".into(), "c@x.org"),
            ]
        );
    }

    #[test]
    fn encoded_words_and_comments_are_read() {
        assert_eq!(
            read("=?UTF-8?B?Sm9zw6k=?= =?UTF-8?Q?_P=C3=A9rez?= <jose@x.org> (Jos\\(e\\))"),
            [
                (
                    Slot::Name,
                    "José Pérez".into(),
                    "=?UTF-8?B?Sm9zw6k=?= =?UTF-8?Q?_P=C3=A9rez?="
                ),
                (Slot::Address, "jose@x.org".into(), "jose@x.org"),
                (Slot::Comment, "Jos(e)".into(), "Jos\\(e\\)"),
            ]
        );
    }

    #[test]
    fn a_comment_between_words_reads_as_a_space() {
        assert_eq!(
            read("Jane(note)Doe <jane@example.com>"),
            [
                (Slot::Name, "Jane Doe".into(), "Jane(note)Doe"),
                (Slot::Comment, "note".into(), "note"),
                (Slot::Address, "jane@example.com".into(), "jane@example.com"),
            ]
        );
        assert_eq!(
            read("=?UTF-8?Q?Jane?=(x)=?UTF-8?Q?Doe?= <j@x.org>")[0].1,
            "Jane Doe"
        );
        assert_eq!(
            read("=?UTF-8?Q?Jane?= (x) =?UTF-8?Q?Doe?= <j@x.org>")[0].1,
            "Jane Doe"
        );
        assert_eq!(
            read("=?UTF-8?Q?Jane?= =?UTF-8?Q?Doe?= <j@x.org>")[0].1,
            "JaneDoe"
        );
    }

    #[test]
    fn an_encoded_word_in_a_comment_is_read() {
        assert_eq!(
            read("a@example.org (=?UTF-8?B?SmFuZSBEb2U=?= =?UTF-8?Q?_P=C3=A9rez?= x)"),
            [
                (Slot::Address, "a@example.org".into(), "a@example.org"),
                (
                    Slot::Comment,
                    "Jane Doe Pérez x".into(),
                    "=?UTF-8?B?SmFuZSBEb2U=?= =?UTF-8?Q?_P=C3=A9rez?= x"
                ),
            ]
        );
    }

    #[test]
    fn an_escaped_bracket_does_not_close_a_domain_literal() {
        assert_eq!(
            read("a@[x\\],y], b@example.org"),
            [
                (Slot::Address, "a@[x\\],y]".into(), "a@[x\\],y]"),
                (Slot::Address, "b@example.org".into(), "b@example.org"),
            ]
        );
        assert_eq!(read("a@[IPv6:2001:db8::1]")[0].1, "a@[IPv6:2001:db8::1]");
    }

    #[test]
    fn an_obsolete_route_is_not_the_address() {
        assert_eq!(
            read("Jane <@relay.example,@b.example:user@example.org>"),
            [
                (Slot::Name, "Jane".into(), "Jane"),
                (Slot::Address, "user@example.org".into(), "user@example.org"),
            ]
        );
    }

    #[test]
    fn a_run_of_space_reads_as_one() {
        assert_eq!(read("Jane  \t Doe <j@x.org>")[0].1, "Jane Doe");
        let raw = "\"Jane\r\n Doe\"@example.org";
        let items = addresses(raw.as_bytes(), 0..raw.len());
        assert_eq!(items[0].decoded.text, "\"Jane Doe\"@example.org");
        assert_eq!(&raw[items[0].extent.clone()], raw);
    }

    #[test]
    fn a_quoted_pair_quotes_a_whole_non_ascii_character() {
        let raw = "\"J\\\u{e9}\" <j@x.org>";
        let items = addresses(raw.as_bytes(), 0..raw.len());
        assert_eq!(items[0].decoded.text, "J\u{e9}");
        assert_eq!(items[0].decoded.offsets().raw_ranges(1..3), vec![2..5]);
    }

    #[test]
    fn a_folded_name_reads_unfolded() {
        let raw = "Jane\r\n Doe <jane@x.org>";
        let items = addresses(raw.as_bytes(), 0..raw.len());
        assert_eq!(items[0].decoded.text, "Jane Doe");
        assert_eq!(items[0].decoded.offsets().raw_ranges(5..8), vec![7..10]);
    }
}
