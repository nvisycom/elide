//! [`Loaded`]: what a loader reads a document into.

use elide_codec::content::Charset;
#[cfg(any(feature = "txt", feature = "json"))]
use elide_codec::content::ContentData;
#[cfg(any(feature = "txt", feature = "json"))]
use elide_codec::extract::OffsetMap;
use elide_codec::{Document, Encode, FormatId, Stream, StrippedContent};
#[cfg(any(feature = "txt", feature = "json"))]
use elide_core::Result;
use elide_core::modality::Modality;
use elide_core::redaction::HiddenContent;

/// `handler`'s content as its leaf document encodes it, in UTF-8.
#[cfg(test)]
pub(crate) fn encode(
    handler: &impl Encode,
) -> elide_core::Result<elide_codec::content::ContentData> {
    handler.encode(elide_codec::EncodeContext::leaf(Charset::utf8()))
}

/// A text format's content read as text: the text, the charset it was read
/// in, and the map from the text onto the bytes it was read from, which
/// every source reference addresses.
#[cfg(any(feature = "txt", feature = "json"))]
pub(crate) struct ReadText {
    /// The text.
    pub(crate) text: String,
    /// The charset it was read in.
    pub(crate) charset: Charset,
    /// Where each stretch of it was in the bytes.
    pub(crate) offsets: OffsetMap,
}

#[cfg(any(feature = "txt", feature = "json"))]
impl ReadText {
    /// `content` read in its charset ([`Charset::read`]).
    ///
    /// # Errors
    ///
    /// As [`Charset::read`].
    pub(crate) fn of(content: &ContentData) -> Result<Self> {
        let (text, charset) = Charset::read(content, None)?;
        let offsets = charset.offsets(content.as_bytes());
        Ok(Self {
            text,
            charset,
            offsets,
        })
    }
}

/// The handler a loader read, the charset it read it in, and what it
/// stripped: the runs of terminal control sequences
/// ([`control`](crate::control)), recorded as
/// [`Undisplayed`](HiddenContent::Undisplayed) content.
#[derive(Debug)]
pub(crate) struct Loaded<H> {
    /// The handler over what stayed.
    pub(crate) handler: H,
    /// What was stripped.
    pub(crate) stripped: StrippedContent,
    /// The charset the content was read in.
    pub(crate) charset: Charset,
}

impl<H> Loaded<H> {
    /// `handler`, read in `charset`, its loader having stripped `removed`
    /// runs of control sequences.
    pub(crate) fn new(handler: H, removed: usize, charset: Charset) -> Self {
        let mut stripped = StrippedContent::new();
        stripped.record(HiddenContent::Undisplayed, None, removed);
        Self {
            handler,
            stripped,
            charset,
        }
    }

    /// The leaf [`Document`] of `format` over the handler, recording what was
    /// stripped, and written back in its charset.
    pub(crate) fn into_document<M: Modality>(self, format: FormatId) -> Document
    where
        H: Stream<M> + Encode,
    {
        Document::leaf(format, self.handler)
            .with_stripped(self.stripped)
            .with_charset(self.charset)
    }
}
