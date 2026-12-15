//! [`Native`]: a format's decoded document, which owns its streams.
//!
//! A native document writes itself back into native bytes with an
//! [`EncodeContext`]. [`Encode`] and [`LeafDocument`] are the native document
//! of a format that is one self-encoding stream.

use std::marker::PhantomData;

use elide_core::Result;
use elide_core::modality::Modality;

use super::{Blob, LocalId};
use crate::content::{Charset, ContentData};
use crate::{Stream, StreamMut};

/// What a document is written back with.
///
/// It carries its blobs' current content, the blobs dropped since decode, and
/// the charset its text is written in.
#[derive(Debug, Clone, Copy)]
pub struct EncodeContext<'a> {
    /// The blobs, each with its current content: redacted as a document of its
    /// own and handed back.
    pub blobs: &'a [Blob],
    /// The blobs dropped since decode (an embedding no codec could read), which
    /// the format removes from the output along with everything that references
    /// it.
    pub removed: &'a [LocalId],
    /// The charset the text is written in: the one it was read in, UTF-8 for a
    /// format read without one. A character it lacks ([`Charset::has`]) is
    /// escaped by the format where it lands, as only the format knows how.
    pub charset: &'a Charset,
}

impl<'a> EncodeContext<'a> {
    /// The context of a leaf document, which has no blobs, written in
    /// `charset`.
    #[must_use]
    pub fn leaf(charset: &'a Charset) -> Self {
        Self {
            blobs: &[],
            removed: &[],
            charset,
        }
    }
}

/// A format's decoded document: owns its streams and writes itself back out.
///
/// The engine reaches the streams through [`streams`], each lent type-erased by
/// modality; detection reads them and redaction edits them in place. [`encode`]
/// then reads the same fields, as the concrete types the format built, to write
/// the container: a DOCX re-zips its parts with its body items spliced back, a
/// PDF rebuilds its object graph. Embedded files are not here: they are the
/// [`Document`]'s blobs, redacted as documents of their own and handed back to
/// `encode`.
///
/// [`streams`]: Self::streams
/// [`encode`]: Self::encode
/// [`Document`]: super::Document
pub trait Native: Send + Sync {
    /// Lend each of the document's streams, with its document-local id, in
    /// document order.
    fn streams(&mut self) -> Vec<(LocalId, StreamMut<'_>)>;

    /// Write the document, with its streams' current content and its blobs'
    /// current content, into native bytes, as `context` has it.
    ///
    /// A text document (one [`with_charset`]) returns its text in UTF-8, each
    /// character `context.charset` lacks already escaped where its format has
    /// an escape for it: [`Document::encode`] then writes it in that charset.
    /// Any other document returns its final bytes.
    ///
    /// # Errors
    ///
    /// The document cannot be written, or a removed blob cannot be dropped.
    ///
    /// [`with_charset`]: super::Decoded::with_charset
    /// [`Document::encode`]: super::Document::encode
    fn encode(&self, context: EncodeContext<'_>) -> Result<ContentData>;

    /// Check the written `output` before it is returned: it holds no hidden
    /// content decode would strip, no structure the format does not recognize,
    /// and no dangling internal reference.
    ///
    /// Required, not defaulted: a format that carries hidden content must say
    /// how its output is checked, and one that carries none says so by
    /// accepting everything.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Sanitization`] if the output fails a check; the document is
    /// refused rather than returned.
    ///
    /// [`ErrorKind::Sanitization`]: elide_core::ErrorKind::Sanitization
    fn validate(&self, output: &ContentData) -> Result<()>;
}

/// A stream that is a whole document by itself, encoding into its bytes.
///
/// A `.txt`, a JSON or CSV file: its redacted content is its output. A leaf
/// [`Loader`] produces one.
///
/// [`Loader`]: crate::Loader
pub trait Encode {
    /// The stream's current content as the document's bytes, as `context` has
    /// it: for text, in UTF-8, each character `context.charset` lacks escaped
    /// where the format has an escape for it, which [`Document::encode`] then
    /// writes in that charset (see [`Native::encode`]).
    ///
    /// # Errors
    ///
    /// The in-memory representation cannot be re-encoded.
    ///
    /// [`Document::encode`]: super::Document::encode
    fn encode(&self, context: EncodeContext<'_>) -> Result<ContentData>;
}

/// The id of a leaf document's one stream.
const LEAF_ID: &str = "body";

/// The native document of a leaf format: one stream that encodes itself.
///
/// Its stream is an `S` of modality `M`. Built by [`Decoded::leaf`].
///
/// [`Decoded::leaf`]: super::Decoded::leaf
pub struct LeafDocument<M, S> {
    stream: S,
    _modality: PhantomData<fn() -> M>,
}

impl<M, S> LeafDocument<M, S> {
    /// The leaf document of `stream`.
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            _modality: PhantomData,
        }
    }
}

impl<M: Modality, S: Stream<M> + Encode> Native for LeafDocument<M, S> {
    fn streams(&mut self) -> Vec<(LocalId, StreamMut<'_>)> {
        vec![(
            LocalId::new(LEAF_ID),
            StreamMut::new::<M, S>(&mut self.stream),
        )]
    }

    fn encode(&self, context: EncodeContext<'_>) -> Result<ContentData> {
        self.stream.encode(context)
    }

    /// A leaf format carries no hidden content, so there is nothing to check.
    fn validate(&self, _output: &ContentData) -> Result<()> {
        Ok(())
    }
}
