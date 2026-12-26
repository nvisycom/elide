//! Shared text-extract-and-splice engine for structured formats.
//!
//! Many formats, markup (HTML, XML) and rich documents (DOCX, PPTX), differ in
//! their *parser* and *serializer* but share the same redactable shape: a
//! sequence of text-valued units, each carrying an address, redacted as text
//! and spliced back into the native container. This module is that neutral
//! core:
//!
//! - [`ExtractedItem<A>`]: one addressable unit (its `value` plus an address
//!   `A`), parser-agnostic.
//! - [`ExtractStream`]: the [`Stream`] machinery over the item stream it owns:
//!   cumulative offsets, `chunks`, random read, batch redact, and `lift`. It
//!   never inspects the address, only yields and edits `value`. The format's
//!   [`Native`] document reads the redacted items through
//!   [`ExtractStream::items`] and re-serialises the native container.
//! - [`SourceAddresser<A>`]: the address-specific decoded↔raw mapping
//!   ([`source_span`] / [`locate_source`]); the default addresses nothing, as
//!   [`Unaddressed`] does.
//!
//! A format's named fields (document properties, EXIF tags) are items too:
//! one item per field, named by its key ([`ExtractedItem::id`]) and labelled
//! by what it is, in a stream of the fields' kind: a [`FieldStream`].
//!
//! A concrete format supplies a parser that produces the item stream, a
//! `SourceAddresser` for its address type, and a `Native` document that splices
//! the (mutated) values back into its native bytes; everything between is
//! shared. The item value is always [`Text`], so a recognizer or operator
//! written for text serves every format built on this engine unchanged.
//!
//! [`Stream`]: crate::Stream
//! [`Text`]: elide_core::modality::text::Text
//! [`Native`]: crate::Native
//! [`source_span`]: SourceAddresser::source_span
//! [`locate_source`]: SourceAddresser::locate_source

mod addresser;
mod fields;
mod offset;
mod splice;
mod state;
mod stream;
pub mod typed;

use std::ops::Range;

use elide_core::content::ContentKind;
use elide_core::entity::LabelRef;
use elide_core::modality::ResolvedHint;
use elide_core::modality::text::Text;
use hipstr::HipStr;

pub use self::addresser::{ReadFrom, SourceAddresser, Unaddressed};
pub use self::fields::{Field, FieldIds, FieldStream};
pub use self::offset::{OffsetMap, OffsetRun, Rewrite, RunKind};
pub use self::splice::{Splice, splice, splice_mapped};
use self::state::SpliceState;
pub use self::stream::ExtractStream;

/// One redactable unit of a structured document: its text and its address.
///
/// `value` is the text a recognizer scans and that redaction mutates in place;
/// `address` is the "where": how the format's [`Native`] document re-finds this
/// unit to splice the mutated value back in. The stream machinery never
/// inspects `address`; it only streams and edits `value`, so each format
/// chooses the addressing scheme its re-pack needs (source byte spans for
/// in-place patching, `(part, span, OffsetMap)` for an OOXML block, …).
///
/// [`Native`]: crate::Native
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedItem<A> {
    /// The location of this item in the document. It describes the value as
    /// read, and stays as it was when a redaction rewrites `value`, so source
    /// references keep addressing the source as read.
    pub address: A,
    /// Text-node text, comment body, attribute value, or element text.
    pub value: String,
    /// Out-of-band located context surfaced from the item's structural
    /// neighbours (e.g. a column header, a sibling element's text), each
    /// pairing the source span where its text sits with that text (for keyword
    /// matching). Empty when there's no useful surrounding context.
    pub hints: Vec<ResolvedHint<Text>>,
    /// How this item joins the passage of the item before it.
    pub passage: Passage,
    /// The id its format names the item by (a field's key), when it is a
    /// segment of its own. An item with an id is always a passage alone.
    pub id: Option<HipStr<'static>>,
    /// What the whole item is, when its format knows (a comment's author is a
    /// person).
    pub label: Option<LabelRef>,
    /// What kind of content the item is, when it differs from its stream's (a
    /// comment, a tracked deletion in a body).
    pub kind: Option<ContentKind>,
}

impl<A> ExtractedItem<A> {
    /// An item reading `value` at `address`, starting a passage, with no
    /// context, id, label, or kind of its own.
    pub fn new(address: A, value: impl Into<String>) -> Self {
        Self {
            address,
            value: value.into(),
            hints: Vec::new(),
            passage: Passage::Start,
            id: None,
            label: None,
            kind: None,
        }
    }

    /// Whether this item joins the passage before it: it continues it, and
    /// is what the item before it is (`before`'s label and kind, a kind
    /// left unset being the stream's, `stream`), neither being a segment of
    /// its own. Never asked of a separator, which joins whatever is before it.
    pub(crate) fn joins(&self, before: &Self, stream: ContentKind) -> bool {
        debug_assert!(
            self.passage != Passage::Separator,
            "a separator joins whatever is before it"
        );
        self.passage == Passage::Continue
            && self.id.is_none()
            && before.id.is_none()
            && self.label == before.label
            && self.kind.unwrap_or(stream) == before.kind.unwrap_or(stream)
    }
}

/// How an [`ExtractedItem`] joins the items before it into a passage.
///
/// A passage is the text a reader takes in as one, which detection scans as one
/// chunk.
///
/// A document often stores one passage across several items (a Word paragraph
/// in runs split by formatting or editing sessions, an HTML paragraph across
/// inline elements), and an entity split between two items is found only when
/// detection reads them together. The first item always starts a passage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Passage {
    /// The item begins a new passage.
    #[default]
    Start,
    /// The item reads on from the item before it.
    Continue,
    /// A separator inside the passage that the format stores as markup, not
    /// text (a tab, a line break): it reads on from the item before it, and
    /// redaction never edits it.
    Separator,
}

/// A resolved redaction target: which item to edit, and which of its bytes.
///
/// The byte range is within that item's decoded value. It is the common
/// currency of the stream's own resolution step and
/// [`SourceAddresser::locate_source`], which both answer "which item, and where
/// in its value".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemEdit {
    /// Index of the target item in the stream's item sequence.
    pub item: usize,
    /// The byte range to replace within that item's decoded value.
    pub local: Range<usize>,
}
