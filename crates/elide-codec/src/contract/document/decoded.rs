//! [`Decoded`]: what a [`DocumentLoader`] reads from a document's bytes.
//!
//! Its format then makes it a [`Document`].
//!
//! [`DocumentLoader`]: crate::DocumentLoader

use std::fmt;

use elide_core::audit::AuditDigest;
use elide_core::content::{EffectiveContentPolicy, HiddenContentPolicy};
use elide_core::modality::Modality;

use super::{Blob, Document, Encode, LeafDocument, Native, StrippedContent};
use crate::content::Charset;
use crate::contract::{FormatId, Stream};

/// What a [`DocumentLoader`] decoded from a document's bytes.
///
/// It holds the format's [`Native`] document, the blobs embedded in it, what
/// decode stripped from it, and for text the charset it was read in.
///
/// [`Format::decode`] makes it a [`Document`], recording the format, the policy
/// it was decoded under, and its source, so every [`Document`] is tied to the
/// bytes it was decoded from.
///
/// [`DocumentLoader`]: crate::DocumentLoader
/// [`Format::decode`]: crate::Format::decode
pub struct Decoded {
    native: Box<dyn Native>,
    blobs: Vec<Blob>,
    stripped: StrippedContent,
    pub(crate) charset: Option<Charset>,
}

impl Decoded {
    /// The `native` document, with the `blobs` embedded in it.
    pub fn new(native: impl Native + 'static, blobs: Vec<Blob>) -> Self {
        Self {
            native: Box::new(native),
            blobs,
            stripped: StrippedContent::new(),
            charset: None,
        }
    }

    /// A leaf document: one `stream` that [encodes] itself as bytes.
    ///
    /// Its native document is a [`LeafDocument`], for a single-modality format
    /// with no embedded files (TXT, JSON, CSV).
    ///
    /// [encodes]: Encode
    pub fn leaf<M: Modality, S: Stream<M> + Encode>(stream: S) -> Self {
        Self::new(LeafDocument::<M, S>::new(stream), Vec::new())
    }

    /// This document with the record of what its decode stripped.
    #[must_use]
    pub fn with_stripped(mut self, stripped: StrippedContent) -> Self {
        self.stripped = stripped;
        self
    }

    /// This document, of a text format, with the charset its text was read in:
    /// its native document writes UTF-8, each character `charset` lacks escaped
    /// as its format escapes it ([`Charset::has`]), and [`Document::encode`]
    /// writes that back in `charset`.
    #[must_use]
    pub fn with_charset(mut self, charset: Charset) -> Self {
        self.charset = Some(charset);
        self
    }

    /// The [`Document`] of format `format_id`, decoded under `resolved` (what
    /// its format made of `policy`) from what `source` digests.
    pub(crate) fn into_document(
        self,
        format_id: FormatId,
        source: AuditDigest,
        policy: HiddenContentPolicy,
        resolved: EffectiveContentPolicy,
    ) -> Document {
        Document {
            format_id,
            native: self.native,
            blobs: self.blobs,
            removed: Vec::new(),
            stripped: self.stripped,
            policy,
            resolved,
            source,
            charset: self.charset,
        }
    }
}

impl fmt::Debug for Decoded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoded")
            .field("blobs", &self.blobs)
            .field("charset", &self.charset)
            .finish_non_exhaustive()
    }
}
