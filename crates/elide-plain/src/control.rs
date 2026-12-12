//! Terminal control sequences in plain text: what a terminal obeys rather
//! than shows.
//!
//! A terminal printing text acts on its control characters and escape
//! sequences: it moves the cursor, erases, recolours, conceals, retitles the
//! window. What a person sees is then not the text detection reads: a
//! sequence inside a name (`Ja\e[mne`) shows as `Jane` but splits it for
//! detection, and a cursor move or a concealing style hides what was printed.
//! [`strip_owned`] and [`strip_mapped`] remove every such sequence and
//! character, so what ships is the
//! text as both read it.
//!
//! A terminal's own parser decides what a sequence takes: stripping reads the
//! text with [`anstream`]'s, the VT500 state machine terminals follow, and
//! keeps what it prints. Removed:
//!
//! - an escape sequence: a control sequence (`ESC [`, CSI), a command string
//!   (`ESC ]` OSC, `ESC P` DCS, `ESC X` SOS, `ESC ^` PM, `ESC _` APC), or any
//!   other escape, read as a terminal reads it: a control inside one takes
//!   effect, CAN or SUB cancels it, and an `ESC` starts the next;
//! - every other C0 control but tab, line feed, form feed, and carriage
//!   return, which a terminal shows as space and line breaks; DEL; and each C1
//!   control (U+0080–U+009F).
//!
//! Each run of removed characters counts once.
//!
//! The parser starts afresh on each line, and a line break always stays: a
//! terminal would let an unterminated command string swallow on, but text
//! detection reads and no one sees costs at most a redaction, where a stray
//! `ESC ]` taking the rest of a file loses it. A C1 control goes alone, never
//! starting a sequence: a terminal reading UTF-8 does not start one there, and
//! one is what Windows-1252 text read as Latin-1 leaves for `ž` or `Ÿ`.

#[cfg(test)]
use std::borrow::Cow;
use std::ops::Range;

use anstream::adapter::strip_str;
#[cfg(feature = "txt")]
use elide_codec::extract::{OffsetMap, OffsetRun};

/// What stayed once terminal control sequences were stripped, and how many
/// runs of them went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stripped<T> {
    /// What stayed: a text, or a handler over one.
    pub(crate) kept: T,
    /// How many runs of control sequences and characters were removed.
    pub(crate) removed: usize,
}

/// A text stripped of its terminal control sequences, and the map from it
/// back onto the text as it was: each kept stretch one-for-one onto where it
/// was.
#[cfg(feature = "txt")]
pub(crate) struct Mapped {
    /// The text kept.
    pub(crate) text: String,
    /// Where each stretch of it was.
    pub(crate) offsets: OffsetMap,
}

/// `text` without its terminal control sequences and control characters;
/// borrowed when there are none.
#[cfg(test)]
pub(crate) fn strip(text: &str) -> Stripped<Cow<'_, str>> {
    match kept(text) {
        Some(kept) => Stripped {
            kept: Cow::Owned(kept.text(text)),
            removed: kept.removed,
        },
        None => Stripped {
            kept: Cow::Borrowed(text),
            removed: 0,
        },
    }
}

/// `text` without its terminal control sequences and control characters;
/// handed back unchanged when it holds none.
#[cfg(feature = "csv")]
pub(crate) fn strip_owned(text: String) -> Stripped<String> {
    match kept(&text) {
        Some(kept) => Stripped {
            kept: kept.text(&text),
            removed: kept.removed,
        },
        None => Stripped {
            kept: text,
            removed: 0,
        },
    }
}

/// `text` without its terminal control sequences and control characters,
/// with the map from what stayed back onto it.
#[cfg(feature = "txt")]
pub(crate) fn strip_mapped(text: String) -> Stripped<Mapped> {
    match kept(&text) {
        Some(kept) => Stripped {
            kept: Mapped {
                text: kept.text(&text),
                offsets: kept.offsets(),
            },
            removed: kept.removed,
        },
        None => Stripped {
            kept: Mapped {
                offsets: OffsetMap::identity(0, text.len()),
                text,
            },
            removed: 0,
        },
    }
}

/// The stretches of a text a terminal obeys rather than prints.
#[cfg(feature = "json")]
pub(crate) struct Controls {
    /// The stretches, in order.
    pub(crate) ranges: Vec<Range<usize>>,
    /// How many runs of control sequences and characters they hold.
    pub(crate) runs: usize,
}

/// The [`Controls`] of `text`: none when it holds no control.
#[cfg(feature = "json")]
pub(crate) fn controls(text: &str) -> Controls {
    let Some(kept) = kept(text) else {
        return Controls {
            ranges: Vec::new(),
            runs: 0,
        };
    };
    let mut at = 0;
    let mut ranges = Vec::new();
    for range in kept.ranges.iter().chain([&(text.len()..text.len())]) {
        if at < range.start {
            ranges.push(at..range.start);
        }
        at = range.end;
    }
    Controls {
        ranges,
        runs: kept.removed,
    }
}

/// The stretches of a text a terminal prints, and how many runs of control
/// sequences and characters it obeys instead.
struct Kept {
    /// The stretches kept, in order.
    ranges: Vec<Range<usize>>,
    /// How many runs went.
    removed: usize,
}

impl Kept {
    /// The stretches of `text` kept, joined.
    #[cfg(any(feature = "csv", feature = "txt", test))]
    fn text(&self, text: &str) -> String {
        self.ranges
            .iter()
            .map(|range| &text[range.clone()])
            .collect()
    }

    /// The map from the text kept back onto the text it was kept from.
    #[cfg(feature = "txt")]
    fn offsets(&self) -> OffsetMap {
        let mut at = 0;
        OffsetMap::new(
            self.ranges
                .iter()
                .map(|range| {
                    let run = OffsetRun::identity(at..at + range.len(), range.clone());
                    at += range.len();
                    run
                })
                .collect(),
        )
    }
}

/// What of `text` a terminal prints, read line by line; `None` when it
/// holds no control, so all of it is kept.
fn kept(text: &str) -> Option<Kept> {
    if !text.chars().any(is_control) {
        return None;
    }
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut keep = |range: Range<usize>| match ranges.last_mut() {
        Some(last) if last.end == range.start => last.end = range.end,
        _ if range.is_empty() => {}
        _ => ranges.push(range),
    };
    let mut removed = 0;
    let mut start = 0;
    for line in text.split_inclusive(['\n', '\r']) {
        let body = line.trim_end_matches(['\n', '\r']);
        // Where the last kept piece ended, in `body`.
        let mut kept = 0;
        for piece in strip_str(body) {
            let at = piece.as_ptr() as usize - body.as_ptr() as usize;
            removed += usize::from(at > kept);
            kept = at + piece.len();
            for (offset, c) in piece.char_indices() {
                let from = start + at + offset;
                if is_c1(c) {
                    removed += 1;
                } else {
                    keep(from..from + c.len_utf8());
                }
            }
        }
        removed += usize::from(kept < body.len());
        keep(start + body.len()..start + line.len());
        start += line.len();
    }
    Some(Kept { ranges, removed })
}

/// Whether `c` is a control a terminal obeys: a C0 control but tab, line
/// feed, form feed, and carriage return, DEL, or a C1 control.
fn is_control(c: char) -> bool {
    c.is_control() && !matches!(c, '\t' | '\n' | '\x0c' | '\r')
}

/// Whether `c` is a C1 control, which the parser, reading UTF-8, prints.
fn is_c1(c: char) -> bool {
    matches!(c, '\u{80}'..='\u{9f}')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` stripped, and how many runs went.
    fn stripped(text: &str) -> (String, usize) {
        let Stripped { kept, removed } = strip(text);
        (kept.into_owned(), removed)
    }

    #[test]
    fn plain_text_is_borrowed() {
        let Stripped { kept, removed } = strip("Jane Roe\tjane@example.com\r\n");
        assert!(matches!(kept, Cow::Borrowed(_)));
        assert_eq!(removed, 0);
    }

    #[test]
    fn a_sequence_inside_a_name_goes() {
        assert_eq!(stripped("Ja\u{1b}[mne Roe"), ("Jane Roe".into(), 1));
        assert_eq!(
            stripped("\u{1b}[1;31mJane\u{1b}[0m Roe"),
            ("Jane Roe".into(), 2)
        );
    }

    #[test]
    fn cursor_moves_and_concealment_go() {
        assert_eq!(stripped("Jane\u{1b}[4Dxxxx"), ("Janexxxx".into(), 1));
        assert_eq!(stripped("\u{1b}[8mJane Roe"), ("Jane Roe".into(), 1));
        assert_eq!(stripped("\u{1b}[?25l"), (String::new(), 1));
    }

    /// A control inside a sequence takes effect and the sequence reads on;
    /// CAN cancels it, an `ESC` starts the next, and a line break ends it.
    #[test]
    fn controls_inside_a_sequence_act() {
        assert_eq!(stripped("Ja\u{1b}[\0mne"), ("Jane".into(), 1));
        assert_eq!(stripped("Ja\u{1b}(\u{7}Bne"), ("Jane".into(), 1));
        assert_eq!(stripped("Ja\u{1b}[1\u{18}mne"), ("Jamne".into(), 1));
        assert_eq!(stripped("Ja\u{1b}[1\u{1b}[mne"), ("Jane".into(), 1));
        assert_eq!(stripped("Ja\u{1b}[1\n;2mne"), ("Ja\n;2mne".into(), 1));
    }

    #[test]
    fn command_strings_go_through_their_terminator() {
        // A window title, ended by BEL; a hyperlink, ended by ST.
        assert_eq!(stripped("\u{1b}]0;title\u{7}Jane"), ("Jane".into(), 1));
        assert_eq!(
            stripped("\u{1b}]8;;https://example.com\u{1b}\\Jane\u{1b}]8;;\u{1b}\\"),
            ("Jane".into(), 2)
        );
        // CAN cancels one, and another escape ends it and goes too.
        assert_eq!(
            stripped("before\u{1b}]0;title\u{18}after\n"),
            ("beforeafter\n".into(), 1)
        );
        assert_eq!(stripped("\u{1b}]0;title\u{1b}[mJane"), ("Jane".into(), 1));
        // Unterminated, it ends with its line.
        assert_eq!(stripped("Jane\u{1b}]0;Roe"), ("Jane".into(), 1));
        assert_eq!(
            stripped("Jane\u{1b}]0;x\r\nRoe\nDoe"),
            ("Jane\r\nRoe\nDoe".into(), 1)
        );
    }

    #[test]
    fn other_escapes_and_controls_go() {
        // A character-set designation, a reset, a backspace, and a bell and
        // DEL, one run.
        assert_eq!(stripped("\u{1b}(BJane"), ("Jane".into(), 1));
        assert_eq!(stripped("\u{1b}cJane"), ("Jane".into(), 1));
        assert_eq!(stripped("Janx\u{8}e\u{7}\u{7f}"), ("Janxe".into(), 2));
        // A lone ESC at the end, and one before a control.
        assert_eq!(stripped("Jane\u{1b}"), ("Jane".into(), 1));
        assert_eq!(stripped("Jane\u{1b}\u{1b}[m"), ("Jane".into(), 1));
    }

    /// A C1 control goes alone: a terminal reading UTF-8 starts no sequence
    /// at one, and Windows-1252 text misread leaves them for letters.
    #[test]
    fn c1_controls_go_alone() {
        assert_eq!(stripped("Ja\u{85}ne"), ("Jane".into(), 1));
        assert_eq!(stripped("\u{9b}31mJane"), ("31mJane".into(), 1));
        assert_eq!(
            stripped("Ja\u{9e}ne Roe\nJohn Doe"),
            ("Jane Roe\nJohn Doe".into(), 1)
        );
    }

    #[test]
    fn tab_line_endings_and_form_feed_stay() {
        assert_eq!(
            stripped("a\tb\r\nc\n\u{c}d"),
            ("a\tb\r\nc\n\u{c}d".into(), 0)
        );
    }

    /// What stayed maps back onto where it was, the sequences between
    /// mapping onto nothing.
    #[cfg(feature = "txt")]
    #[test]
    fn what_stays_maps_onto_where_it_was() {
        let Stripped { kept, removed } = strip_mapped("Ja\u{1b}[mne".to_owned());
        assert_eq!((kept.text.as_str(), removed), ("Jane", 1));
        assert_eq!(kept.offsets.raw_ranges(0..4), vec![0..2, 5..7]);
        let Stripped { kept, .. } = strip_mapped("Jane".to_owned());
        assert_eq!(kept.offsets.raw_ranges(0..4), vec![0..4]);
    }
}
