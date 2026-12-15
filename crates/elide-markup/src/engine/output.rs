//! [`Output`]: what a rebuild writes, and what it records of it.

use std::ops::Range;

use elide_codec::StrippedContent;
use elide_codec::extract::{OffsetMap, OffsetRun, RunKind};
use elide_core::Error;
use elide_core::content::ContentClass;

use super::markup::Markup;

/// The byte-order mark a document may open with, copied ahead of it.
pub(crate) const BOM: char = '\u{feff}';

/// How much a rebuild records besides the text it writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// What was left out, what was written, and where it was read from.
    Full,
    /// Nothing: the text alone, as a check compares it.
    Text,
}

/// What a rebuild writes: the text, and, in [`Mode::Full`], what was left out,
/// where each stretch written was read from, and the [`Markup`] written.
#[derive(Debug)]
pub(crate) struct Output {
    /// The text written.
    pub(crate) text: String,
    /// What was left out.
    pub(crate) stripped: StrippedContent,
    /// What was written, as the item builder reads it.
    pub(crate) markup: Vec<Markup>,
    /// Where each stretch of `text` was read from in the source: each stretch
    /// read from it onto where it was, and what the rebuild wrote of its own
    /// (a tag, an escape) onto nothing.
    runs: Vec<OffsetRun>,
    mode: Mode,
}

impl Output {
    /// An empty output recording what `mode` says, with room for `capacity`
    /// bytes of text.
    pub(crate) fn new(mode: Mode, capacity: usize) -> Self {
        Self {
            text: String::with_capacity(capacity),
            stripped: StrippedContent::new(),
            markup: Vec::new(),
            runs: Vec::new(),
            mode,
        }
    }

    /// Whether it records more than the text.
    pub(crate) fn is_full(&self) -> bool {
        self.mode == Mode::Full
    }

    /// The map from the text onto the source it was rebuilt from.
    pub(crate) fn offsets(&self) -> OffsetMap {
        OffsetMap::new(self.runs.clone())
    }

    /// Record content of `class` left out.
    pub(crate) fn record(&mut self, class: ContentClass) {
        if self.is_full() {
            self.stripped.record(class, None, 1);
        }
    }

    /// Record what was written.
    pub(crate) fn mark(&mut self, record: Markup) {
        if self.is_full() {
            self.markup.push(record);
        }
    }

    /// Record what `record` makes, made only when it is recorded.
    #[cfg(feature = "html")]
    pub(crate) fn mark_with(&mut self, record: impl FnOnce() -> Markup) {
        if self.is_full() {
            self.markup.push(record());
        }
    }

    /// Map `out` of the text onto `from` of the source, which it was copied
    /// from: the identity run before it extended where both follow on from it.
    pub(crate) fn map_copied(&mut self, out: Range<usize>, from: Range<usize>) {
        if !self.is_full() {
            return;
        }
        match self.runs.last_mut() {
            Some(last)
                if last.kind == RunKind::Identity
                    && last.decoded.end == out.start
                    && last.raw.end == from.start =>
            {
                last.decoded.end = out.end;
                last.raw.end = from.end;
            }
            _ => self.runs.push(OffsetRun::identity(out, from)),
        }
    }

    /// Map `out` of the text onto all of `from` of the source, which it stands
    /// for (an escape for a character it held).
    pub(crate) fn map_entity(&mut self, out: Range<usize>, from: Range<usize>) {
        if self.is_full() {
            self.runs.push(OffsetRun::entity(out, from));
        }
    }

    /// Write `text`, copied from `from` of the source, returning where it was
    /// written.
    pub(crate) fn copy(&mut self, text: &str, from: Range<usize>) -> Range<usize> {
        let at = self.text.len();
        self.text.push_str(text);
        if !text.is_empty() {
            self.map_copied(at..self.text.len(), from);
        }
        at..self.text.len()
    }

    /// Write `text` in place of `from` of the source, mapped onto all of it.
    #[cfg(feature = "xml")]
    pub(crate) fn write_entity(&mut self, text: &str, from: Range<usize>) {
        let at = self.text.len();
        self.text.push_str(text);
        self.map_entity(at..self.text.len(), from);
    }
}

/// The refusal of `raw`, which a rebuild writes as `out`, leaving out
/// `stripped`.
pub(super) fn not_rebuilt(raw: &str, out: &str, stripped: &StrippedContent) -> Error {
    let what = stripped
        .iter()
        .next()
        .map_or_else(String::new, |entry| format!(" ({})", entry.class));
    Error::sanitization(format!(
        "encoded markup is not what a rebuild writes: it differs at byte {}{what}",
        differs_at(raw, out)
    ))
}

/// The first byte `a` and `b` differ at.
pub(crate) fn differs_at(a: &str, b: &str) -> usize {
    a.bytes()
        .zip(b.bytes())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| a.len().min(b.len()))
}
