//! [`Document`]: a decoded document, its [`Native`] document and [`Blob`]s.
//!
//! The format's [`Native`] document owns the streams; the [`Blob`]s are
//! embedded in it. A leaf (a `.txt`) is one stream; a container (a `.docx`) is
//! a body stream, perhaps others (document properties), and blobs (embedded
//! images and files). A stream is redacted in place through the [`StreamMut`]
//! its native document lends; a blob is re-decoded through the registry into
//! its own child `Document`, redacted, and folded back. [`Document::encode`]
//! writes the (possibly redacted) document into native bytes through its
//! [`Native`] document; the engine re-encodes blob children first (post-order),
//! so a nested container is written before the level above needs its bytes.

mod decoded;
mod local_id;
mod native;
mod stripped;

use std::fmt;

use elide_core::audit::AuditDigest;
use elide_core::content::{EffectiveContentPolicy, HiddenContentPolicy};
use elide_core::modality::Modality;
use elide_core::{Error, Result};

pub use self::decoded::Decoded;
pub use self::local_id::LocalId;
pub use self::native::{Encode, EncodeContext, LeafDocument, Native};
pub use self::stripped::{Stripped, StrippedContent};
use super::{FormatId, StreamMut, TypedStream};
use crate::content::{Charset, ContentData};

/// A decoded document, tied to the bytes it was decoded from.
///
/// It holds its format's [`Native`] document and the blobs embedded in it.
/// Only [`Format::decode`] makes one, from what its loader [decoded], so every
/// document has a [source].
///
/// [`Format::decode`]: crate::Format::decode
/// [decoded]: Decoded
/// [source]: Self::source
pub struct Document {
    format_id: FormatId,
    native: Box<dyn Native>,
    blobs: Vec<Blob>,
    /// Blobs dropped since decode, removed from the output on encode.
    removed: Vec<LocalId>,
    /// What decode stripped from the content.
    stripped: StrippedContent,
    /// The policy asked for, which documents embedded in it decode under.
    policy: HiddenContentPolicy,
    /// The policy as its format resolved it, which it was decoded under.
    resolved: EffectiveContentPolicy,
    /// The digest of the bytes and policy it was decoded from.
    source: AuditDigest,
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
    /// [`Document::replace_blob`] staged.
    ///
    /// Decoded, its content type is the one the container declares the blob as,
    /// if any, which a text blob's `charset` is read from. Replaced, it is the
    /// one the redacted output declares, or the blob's own where the output
    /// declares none.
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

    /// The [`HiddenContentPolicy`] asked for this document, which the
    /// documents embedded in it decode under too.
    ///
    /// One policy governs the whole tree, each document resolving it against
    /// its own format. [`Format::decode`] records it.
    ///
    /// [`Format::decode`]: crate::Format::decode
    pub fn hidden_content_policy(&self) -> &HiddenContentPolicy {
        &self.policy
    }

    /// The policy as this document's format resolved it: what was done with
    /// each class of its content, and why what was stripped was.
    pub fn effective_policy(&self) -> EffectiveContentPolicy {
        self.resolved
    }

    /// The digest of what the document was decoded from.
    ///
    /// It covers its bytes and the [policy] asked for it, which together fix
    /// what it and the documents embedded in it hold. A report on it carries
    /// the digest, so a report is applied only to the document it was made
    /// from.
    ///
    /// [policy]: Self::hidden_content_policy
    #[must_use]
    pub fn source(&self) -> AuditDigest {
        self.source
    }

    /// The [`FormatId`] of the format it was decoded as.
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
    /// [`encode`]. A content type or filename `content` does not declare is
    /// kept from the blob's.
    ///
    /// The orchestrator decodes a blob into its own child document, redacts it,
    /// re-encodes it, and hands the result back here.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::NotFound`] for an id that names no blob, so a caller can't
    /// silently lose a redaction.
    ///
    /// [`encode`]: Self::encode
    /// [`ErrorKind::NotFound`]: elide_core::ErrorKind::NotFound
    pub fn replace_blob(&mut self, id: &LocalId, content: impl Into<ContentData>) -> Result<()> {
        let blob = self
            .blobs
            .iter_mut()
            .find(|blob| blob.id == *id)
            .ok_or_else(|| Error::not_found(format!("`{id}` is not a blob of this document")))?;
        blob.content = content.into().or_declared_as(&blob.content);
        Ok(())
    }

    /// Drop the blob `id`, removing it from the output on [`encode`].
    ///
    /// The orchestrator drops a blob no codec can decode: content it cannot
    /// read it cannot redact, so the embedding is removed rather than shipped
    /// as-is.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::NotFound`] for an id that names no blob.
    ///
    /// [`encode`]: Self::encode
    /// [`ErrorKind::NotFound`]: elide_core::ErrorKind::NotFound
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
    /// blob's current bytes (its staged redaction if [`replace_blob`] set one,
    /// else the original); each [removed] blob is dropped. It then [validates]
    /// the output, and for a text format writes it in the charset its text was
    /// read in.
    ///
    /// A blob's *own* redaction is folded in before this is called (the
    /// orchestrator re-encodes each blob's child document first — post-order),
    /// so `encode` never re-decodes: it only writes.
    ///
    /// # Errors
    ///
    /// Propagates the native document's encode error or its validation error.
    ///
    /// [`replace_blob`]: Self::replace_blob
    /// [removed]: Self::remove_blob
    /// [validates]: Native::validate
    pub fn encode(&self) -> Result<ContentData> {
        let context = EncodeContext {
            blobs: &self.blobs,
            removed: &self.removed,
            charset: self.charset.as_ref().unwrap_or(Charset::utf8()),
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
    use elide_core::audit::AuditHash;
    use elide_core::modality::tabular::Tabular;
    use elide_core::modality::text::Text;

    use super::*;
    use crate::contract::test_support::{JoinBlobs, StrStream};

    fn blob(id: &'static str, bytes: &'static [u8]) -> Blob {
        Blob::new(LocalId::new(id), Bytes::from_static(bytes), "bin")
    }

    /// The document of `decoded`, as a format would make it.
    fn document(decoded: Decoded) -> Document {
        let source = "test".digest();
        decoded.into_document(
            FormatId::new("elide.test"),
            source,
            HiddenContentPolicy::default(),
            EffectiveContentPolicy::strip_all(),
        )
    }

    #[test]
    fn a_leaf_document_encodes_its_one_stream() {
        let doc = document(Decoded::leaf(StrStream("hello".to_owned())));
        assert_eq!(doc.encode().unwrap().as_bytes(), b"hello");
    }

    #[test]
    fn a_stream_is_found_by_id_and_modality() {
        let mut doc = document(Decoded::leaf(StrStream("x".to_owned())));
        assert!(doc.stream_mut::<Text>("body").is_some());
        assert!(doc.stream_mut::<Text>("other").is_none());
        assert!(
            doc.stream_mut::<Tabular>("body").is_none(),
            "a text stream is not found as another modality"
        );
    }

    #[test]
    fn a_lent_stream_recovers_only_its_own_modality() {
        let mut doc = document(Decoded::leaf(StrStream("x".to_owned())));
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
        let mut doc = document(Decoded::new(
            JoinBlobs,
            vec![blob("a", b"one"), blob("b", b"two")],
        ));
        doc.replace_blob(&LocalId::new("a"), Bytes::from_static(b"[REDACTED]"))
            .unwrap();
        assert_eq!(doc.encode().unwrap().as_bytes(), b"[REDACTED]two");
        let missing = doc.replace_blob(&LocalId::new("nope"), Bytes::new());
        assert_eq!(missing.unwrap_err().kind(), ErrorKind::NotFound);
    }

    #[test]
    fn a_removed_blob_is_dropped_on_encode() {
        let mut doc = document(Decoded::new(
            JoinBlobs,
            vec![blob("a", b"one"), blob("b", b"two")],
        ));
        doc.remove_blob(&LocalId::new("a")).unwrap();
        assert_eq!(doc.blobs().len(), 1);
        assert_eq!(doc.encode().unwrap().as_bytes(), b"two");
        let missing = doc.remove_blob(&LocalId::new("a"));
        assert_eq!(missing.unwrap_err().kind(), ErrorKind::NotFound);
    }
}
