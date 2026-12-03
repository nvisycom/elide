//! [`Document`]: a decoded document, its format's [`Native`] document (which
//! owns the streams) plus the [`Blob`]s embedded in it.
//!
//! A leaf (a `.txt`) is one stream; a container (a `.docx`) is a body stream,
//! perhaps others (document properties), and blobs (embedded images and files).
//! A stream is redacted in place through the [`StreamMut`] its native document
//! lends; a blob is re-decoded through the registry into its own child
//! `Document`, redacted, and folded back. [`Document::encode`] writes the
//! (possibly redacted) document into native bytes through its [`Native`]
//! document; the engine re-encodes blob children first (post-order), so a nested
//! container is written before the level above needs its bytes.

mod local_id;
mod native;
mod stripped;

use std::fmt;

use elide_core::audit::AuditHash;
use elide_core::modality::Modality;
use elide_core::redaction::HiddenContentPolicy;
use elide_core::{Error, Result};

pub use self::local_id::LocalId;
pub use self::native::{Encode, EncodeContext, LeafDocument, Native};
pub use self::stripped::{Stripped, StrippedContent};
use super::{FormatId, Stream, StreamMut, TypedStream};
use crate::content::{Charset, ContentData};

/// A decoded document: its format's [`Native`] document and the blobs embedded
/// in it.
pub struct Document {
    format_id: FormatId,
    native: Box<dyn Native>,
    blobs: Vec<Blob>,
    /// Blobs dropped since decode, removed from the output on encode.
    removed: Vec<LocalId>,
    /// What decode stripped from the content.
    stripped: StrippedContent,
    /// The policy the document's hidden content was handled under.
    policy: HiddenContentPolicy,
    /// The digest of the bytes and policy it was decoded from.
    source: Option<AuditHash>,
    /// The charset its text was read in, for a text format.
    charset: Option<Charset>,
}

/// A file embedded in a document, decoded and redacted as one of its own.
///
/// An image in a DOCX, a PDF attachment: it is re-decoded through the registry
/// into its own [`Document`], and its redacted bytes fold back through
/// [`Document::replace_blob`].
#[derive(Clone)]
pub struct Blob {
    /// The blob's document-local id.
    pub id: LocalId,
    /// The blob's current content: the original, or the redacted content
    /// [`Document::replace_blob`] staged. Its content type is the one the
    /// container declares the blob as, when it declares one (a text blob's
    /// `charset` is read from it), and then the one its encoded output
    /// declares.
    pub content: ContentData,
    /// A hint at the blob's format (a filename extension); empty when the
    /// container can't say.
    pub hint: String,
}

impl Blob {
    /// The blob `id` of `content`, hinted to be `hint`.
    pub fn new(id: LocalId, content: impl Into<ContentData>, hint: impl Into<String>) -> Self {
        Self {
            id,
            content: content.into(),
            hint: hint.into(),
        }
    }
}

impl Document {
    /// Build a document from its format id, its `native` document, and the
    /// `blobs` embedded in it.
    pub fn new(format_id: FormatId, native: impl Native + 'static, blobs: Vec<Blob>) -> Self {
        Self {
            format_id,
            native: Box::new(native),
            blobs,
            removed: Vec::new(),
            stripped: StrippedContent::new(),
            policy: HiddenContentPolicy::default(),
            source: None,
            charset: None,
        }
    }

    /// Build a leaf document: one `stream` that [encodes](Encode) itself as
    /// bytes.
    ///
    /// The document is a [`LeafDocument`], for a single-modality format with no
    /// embedded files (TXT, JSON, CSV).
    pub fn leaf<M: Modality, S: Stream<M> + Encode>(format_id: FormatId, stream: S) -> Self {
        Self::new(format_id, LeafDocument::<M, S>::new(stream), Vec::new())
    }

    /// This document with the record of what its decode stripped.
    #[must_use]
    pub fn with_stripped(mut self, stripped: StrippedContent) -> Self {
        self.stripped = stripped;
        self
    }

    /// This document, of a text format, with the charset its text was read
    /// in: its native document writes UTF-8, each character `charset` lacks
    /// escaped as its format escapes it ([`Charset::has`]), and
    /// [`encode`](Self::encode) writes that back in `charset`.
    #[must_use]
    pub fn with_charset(mut self, charset: Charset) -> Self {
        self.charset = Some(charset);
        self
    }

    /// The charset the document's text was read in, for a text format.
    pub fn charset(&self) -> Option<&Charset> {
        self.charset.as_ref()
    }

    /// What decode stripped from the content.
    pub fn stripped(&self) -> &StrippedContent {
        &self.stripped
    }

    /// Whether decode changed the content: it stripped something, so the
    /// document differs from its input bytes. Such a document is re-encoded
    /// even when detection changes nothing in it, so a nested one folds its
    /// stripped bytes back into its parent instead of the original.
    pub fn changed_at_decode(&self) -> bool {
        !self.stripped.is_empty()
    }

    /// The [`HiddenContentPolicy`] this document and its embedded ones decode
    /// under.
    ///
    /// Every document embedded in it is decoded under the same policy, so one
    /// policy governs the whole tree. [`Format::decode`](crate::Format::decode)
    /// records it.
    pub fn hidden_content_policy(&self) -> HiddenContentPolicy {
        self.policy
    }

    /// Record `policy` as the one this document was decoded under, and
    /// `source` as the digest of the bytes and policy it was decoded from.
    pub(crate) fn decoded_from(mut self, source: AuditHash, policy: HiddenContentPolicy) -> Self {
        self.source = Some(source);
        self.policy = policy;
        self
    }

    /// The digest of what the document was decoded from: its bytes and the
    /// [policy](Self::hidden_content_policy) its hidden content was handled
    /// under, which together fix what it holds. A report on it carries the
    /// digest, so a report is applied only to the document it was made from.
    /// [`Format::decode`](crate::Format::decode) records it; `None` for a
    /// document built some other way.
    #[must_use]
    pub fn source(&self) -> Option<AuditHash> {
        self.source
    }

    /// The [`FormatId`] of the producing loader.
    pub fn format_id(&self) -> FormatId {
        self.format_id
    }

    /// The document's streams, each with its document-local id, to read and
    /// redact in place.
    pub fn streams_mut(&mut self) -> Vec<(LocalId, StreamMut<'_>)> {
        self.native.streams()
    }

    /// The stream `id` as a [`TypedStream<M>`], or `None` when the document has
    /// no stream `id` of modality `M`. A leaf document's one stream is `body`.
    pub fn stream_mut<M: Modality>(&mut self, id: &str) -> Option<TypedStream<'_, M>> {
        let (_, stream) = self
            .native
            .streams()
            .into_iter()
            .find(|(part, _)| *part == id)?;
        stream.downcast()
    }

    /// The blobs embedded in the document.
    pub fn blobs(&self) -> &[Blob] {
        &self.blobs
    }

    /// Stage the redacted `content` for the blob `id`, to be folded in on
    /// [`encode`](Self::encode). A content type or filename `content` does not
    /// declare is kept from the blob's.
    ///
    /// The orchestrator decodes a blob into its own child document, redacts it,
    /// re-encodes it, and hands the result back here.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::NotFound`](elide_core::ErrorKind::NotFound) for an id that
    /// names no blob, so a caller can't silently lose a redaction.
    pub fn replace_blob(&mut self, id: &LocalId, content: impl Into<ContentData>) -> Result<()> {
        let blob = self
            .blobs
            .iter_mut()
            .find(|blob| blob.id == *id)
            .ok_or_else(|| Error::not_found(format!("`{id}` is not a blob of this document")))?;
        let mut content = content.into();
        if let (None, Some(content_type)) = (content.content_type(), blob.content.content_type()) {
            content = content.with_content_type(content_type.to_owned());
        }
        if let (None, Some(filename)) = (content.filename(), blob.content.filename()) {
            content = content.with_filename(filename.to_owned());
        }
        blob.content = content;
        Ok(())
    }

    /// Drop the blob `id`, removing it from the output on
    /// [`encode`](Self::encode).
    ///
    /// The orchestrator drops a blob no codec can decode: content it cannot read
    /// it cannot redact, so the embedding is removed rather than shipped as-is.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::NotFound`](elide_core::ErrorKind::NotFound) for an id that
    /// names no blob.
    pub fn remove_blob(&mut self, id: &LocalId) -> Result<()> {
        let index = self
            .blobs
            .iter()
            .position(|blob| blob.id == *id)
            .ok_or_else(|| Error::not_found(format!("`{id}` is not a blob of this document")))?;
        self.blobs.remove(index);
        self.removed.push(id.clone());
        Ok(())
    }

    /// Write the (possibly redacted) document as native bytes, and validate
    /// them.
    ///
    /// The [`Native`] document writes its streams' current content with each
    /// blob's current bytes (its staged redaction if
    /// [`replace_blob`](Self::replace_blob) set one, else the original); each
    /// [removed](Self::remove_blob) blob is dropped. It then
    /// [validates](Native::validate) the output, and for a text format writes
    /// it in the charset its text was read in.
    ///
    /// A blob's *own* redaction is folded in before this is called (the
    /// orchestrator re-encodes each blob's child document first — post-order),
    /// so `encode` never re-decodes: it only writes.
    ///
    /// # Errors
    ///
    /// Propagates the native document's encode error or its validation error.
    pub fn encode(&self) -> Result<ContentData> {
        let utf8 = Charset::utf8();
        let context = EncodeContext {
            blobs: &self.blobs,
            removed: &self.removed,
            charset: self.charset.as_ref().unwrap_or(&utf8),
        };
        let output = self.native.encode(context)?;
        self.native.validate(&output)?;
        match &self.charset {
            Some(charset) => charset.write(&output.decode()?),
            None => Ok(output),
        }
    }
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document")
            .field("format_id", &self.format_id)
            .field("blobs", &self.blobs)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for Blob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Blob")
            .field("id", &self.id)
            .field("bytes", &self.content.as_bytes().len())
            .field("hint", &self.hint)
            .field("content_type", &self.content.content_type())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use elide_core::ErrorKind;
    use elide_core::modality::tabular::Tabular;
    use elide_core::modality::text::Text;

    use super::*;
    use crate::contract::test_support::{JoinBlobs, StrStream};

    fn blob(id: &'static str, bytes: &'static [u8]) -> Blob {
        Blob::new(LocalId::new(id), Bytes::from_static(bytes), "bin")
    }

    #[test]
    fn a_leaf_document_encodes_its_one_stream() {
        let doc = Document::leaf(
            FormatId::new("elide.test.str"),
            StrStream("hello".to_owned()),
        );
        assert_eq!(doc.encode().unwrap().as_bytes(), b"hello");
    }

    #[test]
    fn a_stream_is_found_by_id_and_modality() {
        let mut doc = Document::leaf(FormatId::new("elide.test.str"), StrStream("x".to_owned()));
        assert!(doc.stream_mut::<Text>("body").is_some());
        assert!(doc.stream_mut::<Text>("other").is_none());
        assert!(
            doc.stream_mut::<Tabular>("body").is_none(),
            "a text stream is not found as another modality"
        );
    }

    #[test]
    fn a_lent_stream_recovers_only_its_own_modality() {
        let mut doc = Document::leaf(FormatId::new("elide.test.str"), StrStream("x".to_owned()));
        let mut streams = doc.streams_mut();
        let (id, stream) = &mut streams[0];
        assert_eq!(*id, "body");
        assert!(stream.is::<Text>());
        assert!(stream.downcast_mut::<Text>().is_some());
        assert!(!stream.is::<Tabular>());
        assert!(stream.downcast_mut::<Tabular>().is_none());
    }

    #[test]
    fn a_blob_folds_its_replaced_bytes() {
        let mut doc = Document::new(
            FormatId::new("elide.test.blobs"),
            JoinBlobs,
            vec![blob("a", b"one"), blob("b", b"two")],
        );
        doc.replace_blob(&LocalId::new("a"), Bytes::from_static(b"[REDACTED]"))
            .unwrap();
        assert_eq!(doc.encode().unwrap().as_bytes(), b"[REDACTED]two");
        let missing = doc.replace_blob(&LocalId::new("nope"), Bytes::new());
        assert_eq!(missing.unwrap_err().kind(), ErrorKind::NotFound);
    }

    #[test]
    fn a_removed_blob_is_dropped_on_encode() {
        let mut doc = Document::new(
            FormatId::new("elide.test.blobs"),
            JoinBlobs,
            vec![blob("a", b"one"), blob("b", b"two")],
        );
        doc.remove_blob(&LocalId::new("a")).unwrap();
        assert_eq!(doc.blobs().len(), 1);
        assert_eq!(doc.encode().unwrap().as_bytes(), b"two");
        let missing = doc.remove_blob(&LocalId::new("a"));
        assert_eq!(missing.unwrap_err().kind(), ErrorKind::NotFound);
    }
}
