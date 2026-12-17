//! [`Decoded`]: a header value as a reader reads it, mapped onto its raw bytes.
//!
//! Each stretch is mapped back onto the raw bytes it came from and the syntax
//! it sits in there. Also the decoding of RFC 2047 encoded words, and
//! unstructured values.

use std::borrow::Cow;
use std::ops::Range;

use elide_codec::extract::{OffsetMap, OffsetRun};
use encodify::rfc2047::EncodedWord;
use encoding_rs::Encoding;

use super::{Item, Slot};
use crate::encoding;

/// The syntax a stretch of raw header bytes sits in, which says what can be
/// written over it as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Context {
    /// Unstructured text, as a subject is.
    Text,
    /// An atom of a phrase or an address, or the space between a phrase's
    /// words.
    Atom,
    /// The inside of a quoted string.
    Quoted,
    /// The inside of a comment.
    Comment,
    /// A MIME parameter value written as a token.
    Token,
    /// An RFC 2231 extended parameter value in UTF-8, percent-encoded.
    Extended,
    /// An RFC 2231 extended parameter value in another charset that reads
    /// ASCII as ASCII: only ASCII can be written over it, as its label stays.
    ExtendedAscii,
    /// An encoded word, or a value in a charset no stretch of can be written
    /// again alone.
    Word,
    /// The space or tab that continues a folded line: what a reader reads as
    /// a space, but which keeps the line a continuation, so is never written
    /// over alone.
    Fold,
    /// A parenthesis of a comment nested in another: read as written, but
    /// what holds the comments together, so never written over alone.
    Nested,
}

/// One stretch of a [`Decoded`] text, and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Piece {
    /// Its bytes in the decoded text.
    pub(crate) decoded: Range<usize>,
    /// The raw bytes of the message it was read from.
    pub(crate) raw: Range<usize>,
    /// Whether the decoded bytes are the raw ones, so a stretch of them
    /// maps onto the same stretch of raw; else it maps onto all of them.
    pub(crate) verbatim: bool,
    /// The syntax the raw bytes sit in.
    pub(crate) context: Context,
}

/// A header value as a reader reads it, and where each stretch of it came
/// from. Raw bytes it leaves out (a line break folding the field, the space
/// between encoded words, a quote) are covered by no piece.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Decoded {
    /// The text.
    pub(crate) text: String,
    /// Its stretches, in order.
    pub(crate) pieces: Vec<Piece>,
    /// The run of encoded words read last, decoded once it ends.
    words: Option<WordRun>,
}

/// A run of encoded words in one charset, their bytes decoded together once
/// the run ends: a character an encoder split between two words reads whole.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WordRun {
    /// The charset the words are in.
    encoding: &'static Encoding,
    /// Their bytes, joined.
    bytes: Vec<u8>,
    /// The raw bytes they were read from: one stretch over words with only
    /// space between them, another for each past other syntax (a word in a
    /// parameter's next section, after the parameters between).
    raw: Vec<Range<usize>>,
}

impl Decoded {
    /// The raw bytes `range` of `raw`, read as written, in `context`. Bytes
    /// that are not UTF-8 are read as a whole.
    pub(crate) fn verbatim(&mut self, raw: &[u8], range: Range<usize>, context: Context) {
        if range.is_empty() {
            return;
        }
        match String::from_utf8_lossy(&raw[range.clone()]) {
            Cow::Borrowed(text) => {
                self.finish_words();
                self.append_verbatim(text, range, context);
            }
            Cow::Owned(text) => self.atomic(&text, range, context),
        }
    }

    /// `text`, read from all of the raw bytes `range`, in `context`.
    pub(crate) fn atomic(&mut self, text: &str, range: Range<usize>, context: Context) {
        self.split(text, &[range], context);
    }

    /// `text`, read from all of the raw bytes `fragments`, sorted and apart,
    /// in `context`: a character split between a parameter's sections maps
    /// onto the bytes of each, and none between them.
    pub(crate) fn split(&mut self, text: &str, fragments: &[Range<usize>], context: Context) {
        self.finish_words();
        self.append_split(text, fragments, context);
    }

    /// `text`, read from all of `fragments`, after what is read so far.
    fn append_split(&mut self, text: &str, fragments: &[Range<usize>], context: Context) {
        if text.is_empty() || fragments.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        let decoded = start..self.text.len();
        self.pieces.extend(fragments.iter().map(|raw| Piece {
            decoded: decoded.clone(),
            raw: raw.clone(),
            verbatim: false,
            context,
        }));
    }

    /// The raw bytes `range` of `raw`, read as written in `context`, but for
    /// the line breaks folding them, which a reader leaves out, the space or
    /// tab after each, which it reads in [`Context::Fold`], and in a comment
    /// each parenthesis (one a backslash quotes is read before), which it
    /// reads in [`Context::Nested`].
    pub(crate) fn unfolded(&mut self, raw: &[u8], range: Range<usize>, context: Context) {
        let mut start = range.start;
        for at in range.clone() {
            if matches!(raw[at], b'\r' | b'\n') {
                self.verbatim(raw, start..at, context);
                start = at + 1;
            } else if at == start
                && at > 0
                && matches!(raw[at - 1], b'\r' | b'\n')
                && matches!(raw[at], b' ' | b'\t')
            {
                self.verbatim(raw, at..at + 1, Context::Fold);
                start = at + 1;
            } else if context == Context::Comment && matches!(raw[at], b'(' | b')') {
                self.verbatim(raw, start..at, context);
                self.verbatim(raw, at..at + 1, Context::Nested);
                start = at + 1;
            }
        }
        self.verbatim(raw, start..range.end, context);
    }

    /// The encoded word at the raw bytes `range` of `raw`, if it is one in a
    /// charset that can be read, as [`decode_word`] decoded it to `word`:
    /// joined to the run before it when that is in its charset, and read
    /// with it as a whole.
    ///
    /// A word in ISO-2022-JP is read alone: each opens and closes its own
    /// shift state, and two joined read as a repeated escape, which decodes
    /// to a replacement character between them.
    pub(crate) fn encoded(&mut self, raw: &[u8], range: Range<usize>, word: WordBytes) {
        let WordBytes { encoding, bytes } = word;
        match &mut self.words {
            Some(run) if run.encoding == encoding && encoding != encoding_rs::ISO_2022_JP => {
                run.bytes.extend(bytes);
                match run.raw.last_mut() {
                    Some(last)
                        if raw
                            .get(last.end..range.start)
                            .is_some_and(|gap| gap.iter().all(u8::is_ascii_whitespace)) =>
                    {
                        last.end = range.end;
                    }
                    // A parameter's sections are read by index, so a word
                    // may be written before the one read last: its bytes
                    // stay apart, and in source order.
                    _ => {
                        let at = run
                            .raw
                            .partition_point(|fragment| fragment.start < range.start);
                        run.raw.insert(at, range);
                    }
                }
            }
            _ => {
                self.finish_words();
                self.words = Some(WordRun {
                    encoding,
                    bytes,
                    raw: vec![range],
                });
            }
        }
    }

    /// This text with its last run of encoded words read.
    #[must_use]
    pub(crate) fn finished(mut self) -> Self {
        self.finish_words();
        self
    }

    fn finish_words(&mut self) {
        if let Some(run) = self.words.take() {
            let (text, _) = run.encoding.decode_without_bom_handling(&run.bytes);
            self.append_split(&text, &run.raw, Context::Word);
        }
    }

    /// `text`, the raw bytes `raw` as written, after what is read so far:
    /// joined to the piece before it when that runs on to it as written in
    /// the same `context`.
    fn append_verbatim(&mut self, text: &str, raw: Range<usize>, context: Context) {
        let start = self.text.len();
        self.text.push_str(text);
        let decoded = start..self.text.len();
        if let Some(last) = self.pieces.last_mut()
            && last.verbatim
            && last.context == context
            && last.raw.end == raw.start
        {
            last.decoded.end = decoded.end;
            last.raw.end = raw.end;
            return;
        }
        self.pieces.push(Piece {
            decoded,
            raw,
            verbatim: true,
            context,
        });
    }

    /// The map from the text back onto the raw bytes.
    pub(crate) fn offsets(&self) -> OffsetMap {
        OffsetMap::new(
            self.pieces
                .iter()
                .map(|piece| {
                    if piece.verbatim {
                        OffsetRun::identity(piece.decoded.clone(), piece.raw.clone())
                    } else {
                        OffsetRun::entity(piece.decoded.clone(), piece.raw.clone())
                    }
                })
                .collect(),
        )
    }

    /// Whether writing over the raw bytes `raw` of this value could make an
    /// escape of a literal `%` of an extended parameter value just before
    /// them (`%G1` read as written, made `%41`), which would then read as
    /// the byte it escapes.
    pub(crate) fn escapes_across(&self, raw: &Range<usize>) -> bool {
        self.pieces.iter().any(|piece| {
            matches!(piece.context, Context::Extended | Context::ExtendedAscii)
                && piece.raw.len() == 1
                && &self.text[piece.decoded.clone()] == "%"
                && piece.raw.start < raw.start
                && raw.start - piece.raw.start <= 2
        })
    }

    /// Whether the raw bytes `raw` of this value stand beside an encoded
    /// word, with nothing but space between: writing over them could join
    /// the word to what follows it (`=?…?=Doe`), which then reads as
    /// written, or leave only space between two words, which a reader drops.
    pub(crate) fn borders_word(&self, raw: &Range<usize>) -> bool {
        // Only space lies between a word and `raw` when nothing else reaches
        // past the word towards it: of what starts before `raw`, the last
        // end, and of what ends after it, the first start. Pieces need not
        // be in source order (a parameter's sections are read by index).
        let solid = self
            .pieces
            .iter()
            .filter(|piece| !self.text[piece.decoded.clone()].trim().is_empty());
        let before = solid
            .clone()
            .filter(|piece| piece.raw.start < raw.start)
            .map(|piece| piece.raw.end)
            .max();
        let after = solid
            .filter(|piece| piece.raw.end > raw.end)
            .map(|piece| piece.raw.start)
            .min();
        let mut words = self
            .pieces
            .iter()
            .filter(|piece| piece.context == Context::Word);
        words.any(|word| {
            if word.raw.end <= raw.start {
                word.raw.end == raw.start || before.is_none_or(|end| end <= word.raw.end)
            } else {
                word.raw.start <= raw.end || after.is_none_or(|start| word.raw.start <= start)
            }
        })
    }

    /// `text` written over the raw bytes `raw` of this value, escaped for the
    /// one context every piece there sits in, if that context can hold it.
    /// `address` says the value is an address, whose atoms take `@` and no
    /// space.
    pub(crate) fn fit(&self, raw: &Range<usize>, text: &str, address: bool) -> Option<String> {
        let mut contexts = self
            .pieces
            .iter()
            .filter(|piece| piece.raw.start < raw.end && raw.start < piece.raw.end)
            .map(|piece| piece.context);
        let context = contexts.next()?;
        if contexts.any(|other| other != context) {
            return None;
        }
        escape(context, text, address)
    }
}

/// `text` as written in `context`, if it can be.
fn escape(context: Context, text: &str, address: bool) -> Option<String> {
    let printable = |c: char| c == ' ' || c == '\t' || c.is_ascii_graphic();
    let escaped = |specials: &[char]| {
        text.chars()
            .all(printable)
            .then(|| encoding::backslashed(text, specials))
    };
    // Text that forms an encoded word would be decoded as one.
    if encoding::may_form_encoded_word(text) {
        return None;
    }
    match context {
        Context::Text => text.chars().all(printable).then(|| text.to_owned()),
        Context::Atom => text
            .chars()
            .all(|c| encoding::is_atext(c) || c == '.' || if address { c == '@' } else { c == ' ' })
            .then(|| text.to_owned()),
        Context::Quoted => escaped(encoding::QUOTED_SPECIALS),
        Context::Comment => escaped(encoding::COMMENT_SPECIALS),
        // An empty token is no value: written whole, it is quoted (`""`).
        Context::Token => (!text.is_empty() && text.chars().all(is_token)).then(|| text.to_owned()),
        Context::Extended => Some(encoding::percent_encoded(text)),
        Context::ExtendedAscii => text.is_ascii().then(|| encoding::percent_encoded(text)),
        Context::Word | Context::Fold | Context::Nested => None,
    }
}

/// Whether `c` may stand in a MIME token.
pub(crate) fn is_token(c: char) -> bool {
    c.is_ascii_graphic() && !"()<>@,;:\\\"/[]?=".contains(c)
}

/// An encoded word's bytes, its transfer encoding taken off, and the charset
/// they are in.
pub(crate) struct WordBytes {
    encoding: &'static Encoding,
    bytes: Vec<u8>,
}

/// The bytes of `word` if it is an encoded word (`=?charset?B?…?=`), whole,
/// in a charset that can be read, so it is read as the text it encodes.
pub(crate) fn decode_word(word: &[u8]) -> Option<WordBytes> {
    let (read, len) = EncodedWord::parse(word)?;
    if len != word.len() {
        return None;
    }
    let encoding = Encoding::for_label(read.charset)?;
    Some(WordBytes {
        encoding,
        bytes: read.decode().ok()?,
    })
}

/// The unstructured value `range` of `raw` (a subject, a metadata field's
/// value): its words, encoded ones decoded, and the space between them but
/// where it only separates two encoded words.
pub(crate) fn unstructured(raw: &[u8], range: Range<usize>) -> Option<Item> {
    let space = super::is_space;
    let start = range.clone().find(|&at| !space(raw[at]))?;
    let end = (start..range.end).rev().find(|&at| !space(raw[at]))? + 1;
    let mut decoded = Decoded::default();
    let mut at = start;
    // Whether the last word read was an encoded one, and the space after it.
    let mut last: Option<(bool, Range<usize>)> = None;
    while at < end {
        let word_end = (at..end).find(|&i| space(raw[i])).unwrap_or(end);
        let word = decode_word(&raw[at..word_end]);
        let encoded = word.is_some();
        if let Some((last, gap)) = last.take()
            && !(last && encoded)
        {
            decoded.unfolded(raw, gap, Context::Text);
        }
        match word {
            Some(word) => decoded.encoded(raw, at..word_end, word),
            None => decoded.verbatim(raw, at..word_end, Context::Text),
        }
        let gap_end = (word_end..end).find(|&i| !space(raw[i])).unwrap_or(end);
        last = Some((encoded, word_end..gap_end));
        at = gap_end;
    }
    Some(Item::new(Slot::Text, decoded.finished(), start..end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header;

    fn read(raw: &str) -> Item {
        unstructured(raw.as_bytes(), 0..raw.len()).unwrap()
    }

    #[test]
    fn plain_text_maps_onto_itself() {
        let item = read("  Hello  Jane ");
        assert_eq!(item.decoded.text, "Hello  Jane");
        assert_eq!(item.extent, 2..13);
        assert_eq!(item.decoded.offsets().raw_ranges(7..11), vec![9..13]);
    }

    #[test]
    fn a_fold_is_left_out() {
        let item = read("Hello\r\n Jane");
        assert_eq!(item.decoded.text, "Hello Jane");
        assert_eq!(item.decoded.offsets().raw_ranges(6..10), vec![8..12]);
    }

    #[test]
    fn encoded_words_decode_and_join() {
        let item = read("Re: =?UTF-8?B?Sm9zw6k=?= =?iso-8859-1?Q?_M=FCller?= now");
        assert_eq!(item.decoded.text, "Re: José Müller now");
        let jose = item.decoded.text.find("José").unwrap();
        // An encoded word is read as a whole.
        assert_eq!(
            item.decoded.offsets().raw_ranges(jose..jose + 1),
            vec![4..24]
        );
    }

    #[test]
    fn a_character_split_between_words_reads_whole() {
        let item = read("Re: =?utf-8?q?caf=C3?= =?utf-8?q?=A9?= menu");
        assert_eq!(item.decoded.text, "Re: café menu");
    }

    #[test]
    fn adjacent_iso_2022_jp_words_read_each_whole() {
        let item = read("=?ISO-2022-JP?Q?=1B$B;3=1B(B?= =?ISO-2022-JP?Q?=1B$BED=1B(B?=");
        assert_eq!(item.decoded.text, "山田");
    }

    #[test]
    fn an_unreadable_word_stays_as_written() {
        assert_eq!(read("=?x-nope?B?YQ==?=").decoded.text, "=?x-nope?B?YQ==?=");
    }

    #[test]
    fn a_word_borders_what_only_space_parts_it_from() {
        // Every word checked against every piece between it and the bytes.
        fn by_scan(decoded: &Decoded, raw: &Range<usize>) -> bool {
            let mut words = decoded
                .pieces
                .iter()
                .filter(|piece| piece.context == Context::Word);
            words.any(|word| {
                let between = if word.raw.end <= raw.start {
                    word.raw.end..raw.start
                } else {
                    raw.end.min(word.raw.start)..word.raw.start
                };
                decoded
                    .pieces
                    .iter()
                    .filter(|piece| piece.raw.start < between.end && between.start < piece.raw.end)
                    .all(|piece| decoded.text[piece.decoded.clone()].trim().is_empty())
            })
        }
        let mut values: Vec<(String, Decoded)> = [
            "Jane =?UTF-8?Q?Doe?= x",
            "=?UTF-8?Q?A?= \r\n =?UTF-8?Q?_?=  b =?ISO-2022-JP?Q?=1B$B;3=1B(B?=",
            "Re: =?UTF-8?B?Sm9zw6k=?= =?iso-8859-1?Q?_M=FCller?= now",
            "plain text only",
        ]
        .into_iter()
        .map(|raw| (raw.to_owned(), read(raw).decoded))
        .collect();
        // A parameter's sections are read by index, not in source order.
        let raw = "text/plain; name*1=\"=?UTF-8?Q?B?= c\"; name*0=\"a =?UTF-8?Q?A?=\"";
        for item in header::mime(raw.as_bytes(), 0..raw.len()).items {
            values.push((raw.to_owned(), item.decoded));
        }
        for (raw, decoded) in &values {
            for start in 0..=raw.len() {
                for end in start..=raw.len() {
                    assert_eq!(
                        decoded.borders_word(&(start..end)),
                        by_scan(decoded, &(start..end)),
                        "{raw:?} at {start}..{end}"
                    );
                }
            }
        }
    }

    #[test]
    fn text_fits_only_where_its_context_holds_it() {
        let item = read("Hello Jane =?UTF-8?B?Sm9zw6k=?=");
        let decoded = &item.decoded;
        assert_eq!(
            decoded.fit(&(6..10), "[NAME]", false).as_deref(),
            Some("[NAME]")
        );
        assert_eq!(decoded.fit(&(6..10), "Zoë", false), None);
        assert_eq!(decoded.fit(&(11..31), "[NAME]", false), None);
        assert_eq!(decoded.fit(&(6..10), "=?a?B?x?=", false), None);
    }
}
