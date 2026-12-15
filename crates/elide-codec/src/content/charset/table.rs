//! What a charset writes: each character it writes as itself, and the rest.
//!
//! What only its decoder reads is written back as the bytes it was read from.

use std::collections::HashMap;
use std::sync::OnceLock;

use encoding_rs::{
    BIG5_INIT, EUC_JP, EUC_JP_INIT, EUC_KR_INIT, Encoding, GBK_INIT, ISO_2022_JP, SHIFT_JIS_INIT,
};

/// Whether `encoding` writes `c` as itself: every ASCII character but the
/// escape and the shifts ISO-2022-JP switches its runs with, and past ASCII
/// what [round-trips] or its decoder alone [reads].
///
/// [round-trips]: text_round_trips
/// [reads]: ReadOnly
pub(super) fn writes(encoding: &'static Encoding, c: char) -> bool {
    if encoding == ISO_2022_JP && matches!(c, '\x0E' | '\x0F' | '\x1B') {
        return false;
    }
    c.is_ascii()
        || text_round_trips(encoding, c.encode_utf8(&mut [0; 4]))
        || ReadOnly::of(encoding).is_some_and(|table| table.singles.contains_key(&c))
}

/// The multi-byte charsets whose decoders read what their encoders do not
/// write: each stateless (ISO-2022-JP, which shifts, is not).
const MULTI_BYTE: [&Encoding; 5] = [
    &SHIFT_JIS_INIT,
    &BIG5_INIT,
    &EUC_JP_INIT,
    &EUC_KR_INIT,
    &GBK_INIT,
];

/// What a multi-byte charset's decoder reads that its encoder does not write
/// back as read, and the bytes it was read from: Shift_JIS's user-defined area,
/// Big5's HKSCS characters and the pairs it reads a letter and a combining mark
/// as, EUC-JP's JIS X 0212. Text read from them is written back as it came,
/// though no encoder would write it.
///
/// Built once a charset, by decoding every sequence of its multi-byte forms.
#[derive(Debug, Default)]
pub(super) struct ReadOnly {
    /// Each character, and the bytes it was read from.
    pub(super) singles: HashMap<char, Vec<u8>>,
    /// Each pair one sequence reads as, and the bytes it was read from.
    pairs: HashMap<(char, char), Vec<u8>>,
}

/// A stretch of text as a charset writes it.
pub(super) enum Piece<'a> {
    /// Text its encoder writes.
    Encoded(&'a str),
    /// A character, or a pair, only its decoder reads: the bytes it was read
    /// from.
    Read(&'a [u8]),
}

impl ReadOnly {
    /// The table of `encoding`, if it is one of the [multi-byte] charsets.
    ///
    /// [multi-byte]: MULTI_BYTE
    pub(super) fn of(encoding: &'static Encoding) -> Option<&'static Self> {
        static TABLES: [OnceLock<ReadOnly>; MULTI_BYTE.len()] =
            [const { OnceLock::new() }; MULTI_BYTE.len()];
        let index = MULTI_BYTE.iter().position(|&e| e == encoding)?;
        Some(TABLES[index].get_or_init(|| Self::build(encoding)))
    }

    /// The table of `encoding`, built by decoding every sequence of its
    /// multi-byte forms: two bytes, and EUC-JP's three for JIS X 0212.
    fn build(encoding: &'static Encoding) -> Self {
        let mut table = Self::default();
        let two = (0x81..=0xFE_u8)
            .flat_map(|lead| (0x40..=0xFE_u8).map(move |trail| ([lead, trail, 0], 2)));
        let three = (encoding == EUC_JP)
            .then(|| {
                (0xA1..=0xFE_u8).flat_map(|first| {
                    (0xA1..=0xFE_u8).map(move |second| ([0x8F, first, second], 3))
                })
            })
            .into_iter()
            .flatten();
        for (sequence, len) in two.chain(three) {
            let bytes = &sequence[..len];
            let Some(text) = encoding.decode_without_bom_handling_and_without_replacement(bytes)
            else {
                continue;
            };
            if text.is_ascii() || text_round_trips(encoding, &text) {
                continue;
            }
            // One character, or a pair one sequence reads as; a lead byte
            // that is a character of its own reads as two that round-trip.
            let mut chars = text.chars();
            match (chars.next(), chars.next(), chars.next()) {
                (Some(c), None, _) => {
                    table.singles.entry(c).or_insert_with(|| bytes.to_vec());
                }
                (Some(c), Some(next), None) => {
                    table
                        .pairs
                        .entry((c, next))
                        .or_insert_with(|| bytes.to_vec());
                }
                _ => {}
            }
        }
        table
    }

    /// `text` split into what the encoder writes and what only the decoder
    /// reads, a pair before either of its characters alone.
    pub(super) fn pieces<'a>(&'a self, text: &'a str) -> Vec<Piece<'a>> {
        let mut pieces = Vec::new();
        let mut from = 0;
        let mut chars = text.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            let pair = chars
                .peek()
                .and_then(|&(_, next)| Some((self.pairs.get(&(c, next))?, next)));
            let (bytes, len) = match pair {
                Some((bytes, next)) => {
                    chars.next();
                    (bytes, c.len_utf8() + next.len_utf8())
                }
                None => match self.singles.get(&c) {
                    Some(bytes) => (bytes, c.len_utf8()),
                    None => continue,
                },
            };
            if from < at {
                pieces.push(Piece::Encoded(&text[from..at]));
            }
            pieces.push(Piece::Read(bytes));
            from = at + len;
        }
        if from < text.len() {
            pieces.push(Piece::Encoded(&text[from..]));
        }
        pieces
    }
}

/// Whether `encoding` writes `text` and reads it back as `text`.
pub(super) fn text_round_trips(encoding: &'static Encoding, text: &str) -> bool {
    let (bytes, _, unmappable) = encoding.encode(text);
    if unmappable {
        return false;
    }
    let (read, malformed) = encoding.decode_without_bom_handling(&bytes);
    !malformed && read == text
}
