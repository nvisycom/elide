//! MIME values (`Content-Type`, `Content-Disposition`; RFC 2045, RFC 2231).
//!
//! The parameters that name the part and the comments are each an item, and the
//! `charset` is written where it goes.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::ops::Range;
use std::{iter, mem, str};

use encoding_rs::Encoding;
use winnow::combinator::{preceded, repeat};
use winnow::prelude::*;
use winnow::token::take_till;

use super::lex::{self, Delimiter, Token, is, special};
use super::text::{Context, Decoded};
use super::{Item, Slot, comments};
use crate::edit::{self, Edit};
use crate::encoding::{self, Form};

/// The specials a MIME value is lexed with.
const SPECIALS: &[u8] = b";=/";

/// The parameters that name the part, which are read.
const NAMING: [&str; 2] = ["name", "filename"];

/// A MIME value read: its naming parameters and comments, each an item, and
/// where the parameters written over are.
#[derive(Debug, Default)]
pub(crate) struct Mime {
    /// An item for each naming parameter and comment, in source order.
    pub(crate) items: Vec<Item>,
    /// Where its parameters are written.
    pub(crate) params: Params,
}

/// Where a field value's parameters are written, which an encode writes
/// over or after. A value that is no MIME value has none but its end.
#[derive(Debug, Clone, Default)]
pub(crate) struct Params {
    /// The raw bytes of the `charset` parameter's value, if it has one.
    pub(crate) charset: Option<Range<usize>>,
    /// The `start` parameter, if it has one: the `Content-ID` of a
    /// `multipart/related`'s root.
    pub(crate) start: Option<Param>,
    /// The `type` parameter, if it has one: the media type of a
    /// `multipart/related`'s root.
    pub(crate) root_type: Option<Range<usize>>,
    /// Where the value's last token ends, where a parameter is added.
    pub(crate) end: usize,
}

/// One parameter as written: plain, or in RFC 2231 sections, which a reader
/// joins into one value.
#[derive(Debug, Clone)]
pub(crate) struct Param {
    /// The raw bytes a new value is written over: a plain parameter's value,
    /// or all of a sectioned one's first section in the source, its name too.
    pub(crate) value: Range<usize>,
    /// Whether it is written in sections, so a new value is written with
    /// its name, the rest of the sections removed.
    pub(crate) sectioned: bool,
    /// The raw bytes of each of its sections, from the `;` before it, which
    /// removing it takes out.
    pub(crate) whole: Vec<Range<usize>>,
}

impl Param {
    /// The edits taking it out, every section of it.
    pub(crate) fn removed(&self) -> impl Iterator<Item = Edit> + '_ {
        self.whole.iter().cloned().map(Edit::remove)
    }

    /// The edits writing it, named `name`, as `value`, a value as written.
    pub(crate) fn rewritten(&self, name: &str, value: String) -> Vec<Edit> {
        if !self.sectioned {
            return vec![Edit::new(self.value.clone(), value)];
        }
        let first = Edit::new(self.value.clone(), format!("{name}={value}"));
        let rest = self
            .whole
            .iter()
            .filter(|whole| !edit::covers(whole, &self.value))
            .cloned()
            .map(Edit::remove);
        iter::once(first).chain(rest).collect()
    }
}

impl Params {
    /// Those of a value with no parameters, ending at `end`.
    pub(crate) fn none(end: usize) -> Self {
        Self {
            end,
            ..Self::default()
        }
    }
}

/// One section of a parameter: the whole of a plain one, or one of an RFC
/// 2231 continued one's.
struct Section {
    /// The `;` before it.
    separator: usize,
    /// Its name's first byte.
    start: usize,
    /// Its value.
    value: Token,
    /// Whether its value is extended (`name*=`): charset-tagged and
    /// percent-encoded.
    extended: bool,
}

/// The charset a parameter's extended sections are in.
#[derive(Debug, Clone, Copy)]
enum SectionCharset {
    /// No extended section has named one yet: UTF-8.
    Unnamed,
    /// The one the first extended section names.
    Named(&'static Encoding),
    /// A label no decoder reads.
    Unknown,
}

impl SectionCharset {
    /// The charset the sections are read in, `None` for one no decoder
    /// reads.
    fn encoding(self) -> Option<&'static Encoding> {
        match self {
            Self::Unnamed => Some(encoding_rs::UTF_8),
            Self::Named(encoding) => Some(encoding),
            Self::Unknown => None,
        }
    }
}

/// The MIME value `range` of `raw`.
pub(crate) fn mime(raw: &[u8], range: Range<usize>) -> Mime {
    let tokens = lex::tokens(raw, range.clone(), SPECIALS);
    let end = tokens
        .iter()
        .rfind(|token| !token.is_space())
        .map_or(range.start, |token| token.range().end);
    let mut params = Params::none(end);
    // Each naming parameter's sections by index, keyed by its name and form,
    // as `name`, `name*`, and `name*0` are three parameters. A section
    // repeating one already read is a parameter of its own, so it is read too.
    let mut named: BTreeMap<(String, Form), BTreeMap<u32, Section>> = BTreeMap::new();
    let mut repeats: Vec<(String, Form, Section)> = Vec::new();
    // A sectioned `start`'s sections by index: each whole, and its name to
    // its value's end.
    let mut start: BTreeMap<u32, (Range<usize>, Range<usize>)> = BTreeMap::new();
    for (separator, segment) in parameters(&tokens) {
        let solid: Vec<&Token> = segment.iter().filter(|token| !token.is_space()).collect();
        let [Token::Word(name), Token::Special(b'=', _), first, rest @ ..] = solid.as_slice()
        else {
            continue;
        };
        // An unquoted value runs to the segment's last token, as a mailer may
        // leave spaces or specials in it unquoted.
        let value = match (first, rest.last()) {
            (Token::Quoted(_), _) | (_, None) => (*first).clone(),
            (_, Some(last)) => Token::Word(first.range().start..last.range().end),
        };
        let Ok(attribute) = str::from_utf8(&raw[name.clone()]) else {
            continue;
        };
        let attribute = attribute.to_ascii_lowercase();
        // `charset`, `start`, and `type` are read as plain names only:
        // `start*x` is another parameter, which must not stand for `start`.
        // The first of each is the one a reader reads.
        match attribute.as_str() {
            "charset" if params.charset.is_none() => params.charset = Some(value.range()),
            "start" if params.start.is_none() => {
                params.start = Some(Param {
                    value: value.range(),
                    sectioned: false,
                    whole: iter::once(separator..value.range().end).collect(),
                });
            }
            "type" if params.root_type.is_none() => params.root_type = Some(value.range()),
            _ => {}
        }
        let (attribute, extended) = match attribute.strip_suffix('*') {
            Some(base) => (base.to_owned(), true),
            None => (attribute, false),
        };
        // A suffix but a section's number (`filename*backup`) makes another
        // parameter, which a reader does not read as its base.
        let (base, index) = match attribute.split_once('*') {
            Some((base, index)) => {
                let Some(index) = index
                    .bytes()
                    .all(|b| b.is_ascii_digit())
                    .then(|| index.parse::<u32>().ok())
                    .flatten()
                else {
                    continue;
                };
                (base.to_owned(), Some(index))
            }
            None => (attribute, None),
        };
        // A reader joins `start*0`, `start*1`, ... (or reads `start*`) into
        // the root's identifier, as it reads a plain one.
        if base == "start" && (index.is_some() || extended) {
            let end = value.range().end;
            start
                .entry(index.unwrap_or(0))
                .or_insert((separator..end, name.start..end));
        }
        if NAMING.contains(&base.as_str()) {
            let form = match (index, extended) {
                (Some(_), _) => Form::Continued,
                (None, true) => Form::Extended,
                (None, false) => Form::Plain,
            };
            let section = Section {
                separator,
                start: name.start,
                value,
                extended,
            };
            let sections = named.entry((base.clone(), form)).or_default();
            match sections.entry(index.unwrap_or(0)) {
                Entry::Vacant(entry) => {
                    entry.insert(section);
                }
                Entry::Occupied(_) => repeats.push((base, form, section)),
            }
        }
    }
    if params.start.is_none() {
        params.start = sectioned(start.into_values());
    }
    let mut items: Vec<(Item, Form)> = named
        .into_iter()
        .map(|((name, form), sections)| (name, form, sections.into_values().collect()))
        .chain(
            repeats
                .into_iter()
                .map(|(name, form, section)| (name, form, vec![section])),
        )
        .filter_map(|(name, form, sections)| Some((parameter(raw, name, &sections)?, form)))
        .collect();
    items.sort_by_key(|(item, _)| item.extent.start);
    allot_forms(&mut items);
    let mut items: Vec<Item> = items.into_iter().map(|(item, _)| item).collect();
    // A comment inside an unquoted value is read as part of it; one beside
    // the value (between the name and `=`) is not, so is an item of its own.
    // The stretches the parameters are written in never overlap, so the one
    // that may hold a comment is the last to start before it.
    let notes: Vec<Item> = {
        let held: Vec<_> = items.iter().map(Item::holds_comments).collect();
        let mut stretches: Vec<(&Range<usize>, usize)> = items
            .iter()
            .enumerate()
            .flat_map(|(at, item)| item.stretches().map(move |stretch| (stretch, at)))
            .collect();
        stretches.sort_by_key(|(stretch, _)| stretch.start);
        comments(raw, &tokens)
            .filter(|note| {
                let before =
                    stretches.partition_point(|(stretch, _)| stretch.start <= note.extent.start);
                !before
                    .checked_sub(1)
                    .is_some_and(|at| held[stretches[at].1](&note.extent))
            })
            .collect()
    };
    items.extend(notes);
    items.sort_by_key(|item| item.extent.start);
    Mime { items, params }
}

/// The parameter of `sections` (each whole, and its name to its value's
/// end), if any: written over the first in the source.
fn sectioned(sections: impl Iterator<Item = (Range<usize>, Range<usize>)>) -> Option<Param> {
    let (whole, named): (Vec<_>, Vec<_>) = sections.unzip();
    let value = named.into_iter().min_by_key(|named| named.start)?;
    Some(Param {
        value,
        sectioned: true,
        whole,
    })
}

/// Sets the forms each of `params` (each with the form it is written in, in
/// source order) must not be written again whole in: any but its own and
/// those no parameter of its name is in that are shared out to it, so two
/// written again whole never take one form and read as one.
///
/// A sectioned one holds any value in its own form, so is shared out to
/// after the rest; one repeating the sections of one before it gives up its
/// own form instead, as a section it added, numbered past the other's, would
/// join the other.
fn allot_forms(params: &mut [(Item, Form)]) {
    const FORMS: [Form; 3] = [Form::Extended, Form::Continued, Form::Plain];
    let mut kin: BTreeMap<Option<String>, Vec<usize>> = BTreeMap::new();
    for (at, (item, _)) in params.iter().enumerate() {
        kin.entry(item.param.clone()).or_default().push(at);
    }
    for kin in kin.into_values() {
        let free: Vec<Form> = FORMS
            .into_iter()
            .filter(|form| kin.iter().all(|&other| params[other].1 != *form))
            .collect();
        // Each with whether it keeps its own form, those needing others
        // first, so they are shared out to first.
        let mut order: Vec<(usize, bool)> = kin
            .iter()
            .enumerate()
            .map(|(rank, &at)| {
                let own = params[at].1;
                let repeat = kin[..rank].iter().any(|&before| params[before].1 == own);
                (at, !(own == Form::Continued && repeat))
            })
            .collect();
        order.sort_by_key(|&(at, keeps)| keeps && params[at].1 == Form::Continued);
        for (rank, &(at, keeps)) in order.iter().enumerate() {
            let own = params[at].1;
            let allotted: Vec<Form> = free
                .iter()
                .copied()
                .enumerate()
                .filter(|(index, _)| index % order.len() == rank)
                .map(|(_, form)| form)
                .collect();
            params[at].0.taken = FORMS
                .into_iter()
                .filter(|form| !(keeps && *form == own) && !allotted.contains(form))
                .collect();
        }
    }
}

/// Each parameter of `tokens` (those after the first `;`), with where the
/// `;` before it is.
fn parameters(tokens: &[Token]) -> Vec<(usize, &[Token])> {
    let parameter = (special(b";"), take_till(0.., is(b";")))
        .map(|(separator, segment)| (separator.range().start, segment));
    let mut input = tokens;
    preceded(take_till(0.., is(b";")), repeat(0.., parameter))
        .parse_next(&mut input)
        .unwrap_or_default()
}

/// The item of the parameter `name`, read from its `sections` in index
/// order: the bytes of adjacent extended sections decoded together, as a
/// character may be split between them. It is written over its first section
/// in the source, the rest removed.
fn parameter(raw: &[u8], name: String, sections: &[Section]) -> Option<Item> {
    let mut decoded = Decoded::default();
    // The charset the first extended section names, which the rest are in.
    let mut charset = SectionCharset::Unnamed;
    let mut escaped = Escaped::default();
    for section in sections {
        let range = section.value.range();
        match (&section.value, section.extended) {
            (Token::Word(_), true) => {
                let mut start = range.start;
                if matches!(charset, SectionCharset::Unnamed) {
                    // `charset'language'` opens the first extended section.
                    let quotes: Vec<usize> = range
                        .clone()
                        .filter(|&at| raw[at] == b'\'')
                        .take(2)
                        .collect();
                    if let [_, second] = quotes[..] {
                        let label = &raw[range.start..quotes[0]];
                        charset = if label.is_empty() {
                            SectionCharset::Named(encoding_rs::UTF_8)
                        } else {
                            Encoding::for_label(label)
                                .map_or(SectionCharset::Unknown, SectionCharset::Named)
                        };
                        start = second + 1;
                    }
                }
                escaped.read(raw, start..range.end);
            }
            // A charset that does not read ASCII as ASCII (ISO-2022-JP shifts
            // in and out of it) reads every later section's bytes, plain ones
            // too, in one run.
            (value, _) if charset.encoding().is_some_and(|e| !e.is_ascii_compatible()) => {
                escaped.literal(raw, range, matches!(value, Token::Quoted(_)));
            }
            (Token::Quoted(_), _) => {
                escaped.finish(charset, &mut decoded);
                decoded.delimited(raw, range.clone(), Delimiter::QuotedWords);
            }
            // A fold in an unquoted value reads as the space after it,
            // which keeps the line a continuation.
            _ => {
                escaped.finish(charset, &mut decoded);
                decoded.unfolded(raw, range.clone(), Context::Token);
            }
        }
    }
    escaped.finish(charset, &mut decoded);
    let first = sections.iter().min_by_key(|section| section.start)?;
    Some(Item {
        slot: Slot::Param,
        decoded: decoded.finished(),
        extent: first.start..first.value.range().end,
        sections: sections
            .iter()
            .filter(|section| section.start != first.start)
            .map(|section| section.separator..section.value.range().end)
            .collect(),
        param: Some(name),
        taken: Vec::new(),
    })
}

/// The bytes of a run of percent-encoded values, each with the raw bytes it
/// was read from: three for an escape, one for anything else (a literal, a
/// `%` with no escape after it).
#[derive(Default)]
struct Escaped {
    bytes: Vec<u8>,
    raws: Vec<Range<usize>>,
}

impl Escaped {
    /// The value `range` of `raw`, added to the run.
    fn read(&mut self, raw: &[u8], range: Range<usize>) {
        let mut at = range.start;
        while at < range.end {
            let escaped = (raw[at] == b'%')
                .then(|| raw.get(at + 1..(at + 3).min(range.end)))
                .flatten()
                .and_then(encoding::unhex);
            if let Some(byte) = escaped {
                self.bytes.push(byte);
                self.raws.push(at..at + 3);
                at += 3;
            } else {
                self.bytes.push(raw[at]);
                self.raws.push(at..at + 1);
                at += 1;
            }
        }
    }

    /// The plain value `range` of `raw`, added to the run as written: a
    /// `quoted` one without its quotes or the line breaks folding it, each
    /// quoted pair as the byte it quotes.
    fn literal(&mut self, raw: &[u8], range: Range<usize>, quoted: bool) {
        let (mut at, end) = if quoted {
            (
                range.start + 1,
                range.end - usize::from(lex::is_closed(raw, range)),
            )
        } else {
            (range.start, range.end)
        };
        while at < end {
            let len = if quoted && raw[at] == b'\\' && at + 1 < end && lex::is_quotable(raw[at + 1])
            {
                2
            } else {
                1
            };
            if !matches!(raw[at], b'\r' | b'\n') {
                self.bytes.push(raw[at + len - 1]);
                self.raws.push(at..at + len);
            }
            at += len;
        }
    }

    /// The run read into `out` in `charset`, and emptied. In UTF-8, or ASCII
    /// in a charset where it reads as ASCII, each character maps onto the
    /// raw bytes of its own bytes; in any other charset (ISO-2022-JP writes
    /// its characters in ASCII bytes), the run is read as a whole, and in one
    /// no decoder reads, as UTF-8, so it still reaches detection.
    fn finish(&mut self, charset: SectionCharset, out: &mut Decoded) {
        if self.bytes.is_empty() {
            return;
        }
        let bytes = mem::take(&mut self.bytes);
        let raws = mem::take(&mut self.raws);
        let whole = || fragments(&raws);
        match charset.encoding() {
            Some(charset)
                if charset == encoding_rs::UTF_8
                    || (charset.is_ascii_compatible() && bytes.is_ascii()) =>
            {
                let context = if charset == encoding_rs::UTF_8 {
                    Context::Extended
                } else {
                    Context::ExtendedAscii
                };
                let mut at = 0;
                for chunk in bytes.utf8_chunks() {
                    for c in chunk.valid().chars() {
                        let len = c.len_utf8();
                        let mut buf = [0; 4];
                        out.split(
                            c.encode_utf8(&mut buf),
                            &fragments(&raws[at..at + len]),
                            context,
                        );
                        at += len;
                    }
                    for _ in chunk.invalid() {
                        out.atomic("\u{FFFD}", raws[at].clone(), context);
                        at += 1;
                    }
                }
            }
            Some(charset) => {
                let (text, _) = charset.decode_without_bom_handling(&bytes);
                out.split(&text, &whole(), Context::Word);
            }
            None => out.split(&String::from_utf8_lossy(&bytes), &whole(), Context::Word),
        }
    }
}

/// The raw bytes of `ranges`, in source order, those that touch joined: a
/// run read from sections out of order, or with others between them, maps
/// onto its own bytes and none of theirs.
fn fragments(ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut sorted = ranges.to_vec();
    sorted.sort_by_key(|range| range.start);
    let mut out: Vec<Range<usize>> = Vec::with_capacity(sorted.len());
    for range in sorted {
        match out.last_mut() {
            Some(last) if last.end >= range.start => last.end = last.end.max(range.end),
            _ => out.push(range),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit;
    use crate::encoding::LineEnding;
    use crate::header::column;

    #[test]
    fn the_first_of_a_repeated_parameter_is_the_one_read() {
        let raw = "multipart/related; charset=a; charset=b; start=x; start=y; type=c; type=d";
        let params = mime(raw.as_bytes(), 0..raw.len()).params;
        let at = |range: Range<usize>| &raw[range];
        assert_eq!(at(params.charset.unwrap()), "a");
        assert_eq!(at(params.start.unwrap().value), "x");
        assert_eq!(at(params.root_type.unwrap()), "c");
    }

    /// Each item's text, and the raw bytes from its extent to its last
    /// section.
    fn read(raw: &str) -> (Mime, Vec<(String, &str)>) {
        let mime = mime(raw.as_bytes(), 0..raw.len());
        let items = mime
            .items
            .iter()
            .map(|item| {
                let end = item.sections.iter().map(|s| s.end).max();
                let end = end.unwrap_or(item.extent.end).max(item.extent.end);
                (item.decoded.text.clone(), &raw[item.extent.start..end])
            })
            .collect();
        (mime, items)
    }

    #[test]
    fn a_naming_parameter_is_read_and_the_charset_found() {
        let raw = "text/plain; charset=\"us-ascii\"; name=\"Jane Doe.txt\"; size=3 ";
        let (mime, items) = read(raw);
        assert_eq!(items, [("Jane Doe.txt".into(), "name=\"Jane Doe.txt\"")]);
        assert_eq!(&raw[mime.params.charset.unwrap()], "\"us-ascii\"");
        assert_eq!(mime.params.end, raw.len() - 1);
    }

    #[test]
    fn an_extended_value_decodes_each_character_onto_its_escapes() {
        let raw = "attachment; filename*=utf-8''Jos%C3%A9.pdf";
        let (mime, items) = read(raw);
        assert_eq!(
            items,
            [("José.pdf".into(), "filename*=utf-8''Jos%C3%A9.pdf")]
        );
        let e = "Jos".len();
        let offsets = mime.items[0].decoded.offsets();
        assert_eq!(offsets.raw_ranges(e..e + 2), vec![32..38]);
    }

    #[test]
    fn continuations_join_into_one_parameter() {
        let raw = "attachment; filename*0*=utf-8''Jane%20; filename*1=\"Doe.pdf\"; filename=x.pdf";
        let (_, items) = read(raw);
        assert_eq!(
            items,
            [
                (
                    "Jane Doe.pdf".into(),
                    "filename*0*=utf-8''Jane%20; filename*1=\"Doe.pdf\""
                ),
                ("x.pdf".into(), "filename=x.pdf"),
            ]
        );
    }

    #[test]
    fn a_plain_and_an_extended_name_are_two_items() {
        let raw = "attachment; filename=\"resume.pdf\"; filename*=UTF-8''r%C3%A9sum%C3%A9.pdf";
        let (_, items) = read(raw);
        let texts: Vec<_> = items.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(texts, ["resume.pdf", "résumé.pdf"]);
    }

    #[test]
    fn an_unquoted_value_runs_to_its_last_token() {
        let (_, items) = read("attachment; filename=Jane Doe/2024.pdf");
        assert_eq!(
            items,
            [("Jane Doe/2024.pdf".into(), "filename=Jane Doe/2024.pdf")]
        );
    }

    #[test]
    fn an_unknown_charset_is_still_read() {
        let raw = "attachment; filename*=X-UNKNOWN''dana.reed%40example.com.pdf";
        let (mime, items) = read(raw);
        assert_eq!(items[0].0, "dana.reed@example.com.pdf");
        assert_eq!(mime.items[0].decoded.pieces[0].context, Context::Word);
    }

    #[test]
    fn sections_out_of_order_span_all_of_them() {
        let raw = "attachment; filename*1=\"b\"; filename*0=\"a\"";
        let (mime, items) = read(raw);
        assert_eq!(items, [("ab".into(), "filename*1=\"b\"; filename*0=\"a\"")]);
        assert_eq!(&raw[mime.items[0].extent.clone()], "filename*1=\"b\"");
        assert_eq!(
            &raw[mime.items[0].sections[0].clone()],
            "; filename*0=\"a\""
        );
    }

    #[test]
    fn words_in_sections_out_of_order_read_in_index_order() {
        let raw = "attachment; filename*1=\"=?UTF-8?Q?Doe?=\"; filename*0=\"=?UTF-8?Q?Jane?=\"";
        let (mime, items) = read(raw);
        assert_eq!(items[0].0, "JaneDoe");
        // Each word maps onto its own bytes, in source order.
        let raws: Vec<_> = mime.items[0]
            .decoded
            .pieces
            .iter()
            .map(|piece| &raw[piece.raw.clone()])
            .collect();
        assert_eq!(raws, ["=?UTF-8?Q?Doe?=", "=?UTF-8?Q?Jane?="]);
    }

    #[test]
    fn a_parameter_between_sections_is_its_own() {
        let raw = "text/plain; name*0=\"Jane\"; charset=iso-8859-1; name*1=\".txt\"";
        let (mime, _) = read(raw);
        let item = &mime.items[0];
        assert_eq!(item.decoded.text, "Jane.txt");
        assert_eq!(&raw[item.extent.clone()], "name*0=\"Jane\"");
        assert_eq!(&raw[item.sections[0].clone()], "; name*1=\".txt\"");
        assert_eq!(&raw[mime.params.charset.unwrap()], "iso-8859-1");
        // Written again whole, the charset between its sections stays.
        let column = column(raw.as_bytes(), item.extent.start);
        let edits = item
            .rewritten(column, "Jo\u{e9}.txt", LineEnding::Crlf)
            .unwrap();
        let out = edit::apply(raw.as_bytes(), edits).unwrap();
        assert_eq!(
            str::from_utf8(&out).unwrap(),
            "text/plain; name*=utf-8''Jo%C3%A9.txt; charset=iso-8859-1"
        );
    }

    #[test]
    fn a_repeated_parameter_is_read_each_time() {
        let raw = "attachment; filename=private@example.org.pdf; filename=public.pdf";
        let (_, items) = read(raw);
        assert_eq!(
            items,
            [
                (
                    "private@example.org.pdf".into(),
                    "filename=private@example.org.pdf"
                ),
                ("public.pdf".into(), "filename=public.pdf"),
            ]
        );
    }

    #[test]
    fn a_character_split_between_sections_reads_whole() {
        let raw = "attachment; filename*0*=utf-8''Jos%C3; filename*1*=%A9.pdf";
        let (_, items) = read(raw);
        assert_eq!(items[0].0, "José.pdf");
    }

    #[test]
    fn a_split_character_maps_only_onto_its_own_bytes() {
        let raw = "attachment; filename*1*=%A9x; filename*0*=utf-8''%C3";
        let (mime, items) = read(raw);
        assert_eq!(items[0].0, "éx");
        let offsets = mime.items[0].decoded.offsets();
        let (a9, c3, x) = (
            raw.find("%A9").unwrap(),
            raw.find("%C3").unwrap(),
            raw.find('x').unwrap(),
        );
        assert_eq!(offsets.raw_ranges(0..2), vec![a9..a9 + 3, c3..c3 + 3]);
        assert_eq!(offsets.decoded_ranges(x..x + 1), vec![2..3]);
        // A change to `x` alone is written over it alone.
        let rewrite = offsets.rewrite("éx", "éy").unwrap();
        assert_eq!(rewrite.raw, x..x + 1);
        // One to the split character spans both sections, so the parameter
        // is written again whole.
        let rewrite = offsets.rewrite("éx", "ex").unwrap();
        assert!(!mime.items[0].holds(&rewrite.raw));
    }

    #[test]
    fn an_encoded_word_in_a_quoted_value_is_decoded() {
        let raw = "attachment; filename=\"=?UTF-8?B?SmFuZS5wZGY=?=\"";
        let (mime, items) = read(raw);
        assert_eq!(items[0].0, "Jane.pdf");
        let word = raw.find("=?").unwrap();
        let offsets = mime.items[0].decoded.offsets();
        assert_eq!(offsets.raw_ranges(0..4), vec![word..raw.len() - 1]);
        // Written again, it replaces the encoded word's bytes.
        let column = column(raw.as_bytes(), mime.items[0].extent.start);
        let edits = mime.items[0]
            .rewritten(column, "[NAME].pdf", LineEnding::Crlf)
            .unwrap();
        let out = edit::apply(raw.as_bytes(), edits).unwrap();
        assert_eq!(
            str::from_utf8(&out).unwrap(),
            "attachment; filename=\"[NAME].pdf\""
        );
    }

    #[test]
    fn encoded_words_in_two_sections_map_onto_each_alone() {
        let raw = "x; name*0=\"=?UTF-8?Q?Jane?=\"; charset=iso-8859-1; name*1=\"=?UTF-8?Q?Doe?=\"";
        let (mime, items) = read(raw);
        assert_eq!(items[0].0, "JaneDoe");
        let word = |w: &str| {
            let at = raw.find(w).unwrap();
            at..at + w.len()
        };
        assert_eq!(
            mime.items[0].decoded.offsets().raw_ranges(0..7),
            vec![word("=?UTF-8?Q?Jane?="), word("=?UTF-8?Q?Doe?=")]
        );
    }

    #[test]
    fn only_plain_names_are_the_charset_and_the_start() {
        let raw = "multipart/related; start=\"<a@x>\"; start*typo=b; charset=x; charset*1=y";
        let params = mime(raw.as_bytes(), 0..raw.len()).params;
        let start = params.start.unwrap();
        assert_eq!(&raw[start.value], "\"<a@x>\"");
        let [whole] = start.whole.as_slice() else {
            panic!("one section");
        };
        assert_eq!(&raw[whole.clone()], "; start=\"<a@x>\"");
        assert_eq!(&raw[params.charset.unwrap()], "x");
    }

    #[test]
    fn a_suffix_but_a_sections_number_is_another_parameter() {
        let raw = "attachment; filename*backup=private; filename*+1=x; filename=public.pdf";
        let (_, items) = read(raw);
        assert_eq!(items, [("public.pdf".into(), "filename=public.pdf")]);
        let raw = "multipart/related; start*backup*=x; start*+0=y";
        assert!(mime(raw.as_bytes(), 0..raw.len()).params.start.is_none());
    }

    #[test]
    fn a_comment_is_an_item_unless_a_value_holds_it() {
        let (_, items) = read("attachment (by Jane); filename=Jane (x) Doe.pdf");
        let texts: Vec<_> = items.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(texts, ["by Jane", "Jane (x) Doe.pdf"]);
        // One beside the value is not in it.
        let (_, items) = read("attachment; filename (jane@example.com)=\"public.pdf\"");
        let texts: Vec<_> = items.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(texts, ["public.pdf", "jane@example.com"]);
    }

    #[test]
    fn a_malformed_escape_maps_onto_its_own_bytes() {
        let raw = "attachment; filename*=utf-8''%GGx";
        let (mime, items) = read(raw);
        assert_eq!(items[0].0, "%GGx");
        let offsets = mime.items[0].decoded.offsets();
        let value = raw.find("%GG").unwrap();
        assert_eq!(offsets.raw_ranges(0..1), vec![value..value + 1]);
        assert_eq!(offsets.raw_ranges(3..4), vec![value + 3..value + 4]);
        assert!(mime.items[0].extent.end <= raw.len());
    }

    #[test]
    fn a_charset_writing_ascii_bytes_is_still_decoded() {
        // `日本` in ISO-2022-JP, every byte in the ASCII range.
        let raw = "attachment; filename*=iso-2022-jp''%1B%24B%46%7C%4B%5C%1B%28B.pdf";
        let (_, items) = read(raw);
        assert_eq!(items[0].0, "日本.pdf");
    }

    #[test]
    fn a_shifting_charset_reads_its_plain_sections_in_one_run() {
        // `日.pdf` in ISO-2022-JP, its character's bytes in a plain section.
        for raw in [
            "attachment; filename*0*=iso-2022-jp''%1B%24B; filename*1=\"F|\"; filename*2*=%1B%28B.pdf",
            "attachment; filename*0*=iso-2022-jp''%1B%24B; filename*1=F|; filename*2*=%1B%28B.pdf",
        ] {
            let (_, items) = read(raw);
            assert_eq!(items[0].0, "日.pdf", "{raw}");
        }
    }

    #[test]
    fn a_legacy_charset_is_read_as_a_whole() {
        let raw = "attachment; filename*=iso-8859-1''M%FCller.pdf";
        let (mime, items) = read(raw);
        assert_eq!(items[0].0, "Müller.pdf");
        assert_eq!(mime.items[0].decoded.pieces[0].context, Context::Word);
    }
}
