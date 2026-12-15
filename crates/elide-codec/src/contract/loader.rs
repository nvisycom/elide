//! Decoding raw bytes into a [`Document`].
//!
//! - [`Loader`]: per-modality decoder a leaf format implementation writes.
//!   Returns a concrete [`Stream`].
//! - [`DocumentLoader`]: the whole-document decoder the `FormatRegistry` holds
//!   behind `Arc`; it decodes the whole document ([`Decoded`]), which its
//!   [`Format`] makes a document. `LeafLoader` adapts a [`Loader`] into one for
//!   a leaf format.
//!
//! [`Document`]: super::Document
//! [`Format`]: super::Format

use elide_core::Result;
use elide_core::content::EffectiveContentPolicy;
use elide_core::modality::Modality;
use futures::future::BoxFuture;

use super::{Decoded, Encode, Stream};
use crate::content::ContentData;

/// A per-modality loader for a leaf format: decodes bytes into one stream.
///
/// A loader validates and parses raw content for its [`Modality`], producing a
/// single [`Stream`]. Leaf formats with no hidden content (a `.txt`, a JSON or
/// CSV file) implement this; [`Format::new`] turns it into a format whose
/// documents have that one stream as their only part. A multi-part format, or
/// one that carries hidden content to sanitize under a [`EffectiveContentPolicy`],
/// implements [`DocumentLoader`] directly instead.
///
/// # Implementing a third-party leaf format
///
/// 1. Implement [`Stream`] and [`Encode`] for the per-format type that owns the
///    parsed in-memory representation.
/// 2. Implement `Loader` for a stateless type whose [`decode`] validates raw
///    [`ContentData`] and returns the stream.
/// 3. Build a [`Format`] with [`Format::new`], chain extensions / content types
///    as needed, and register it on a `FormatRegistry`.
///
/// [`Modality`]: Self::Modality
/// [`decode`]: Loader::decode
/// [`Format`]: super::Format
/// [`Format::new`]: super::Format::new
pub trait Loader: Send + Sync + 'static {
    /// The modality this loader decodes into.
    type Modality: Modality;

    /// The stream type this loader produces: the whole document, so it
    /// [encodes] itself.
    ///
    /// [encodes]: Encode
    type Stream: Stream<Self::Modality> + Encode;

    /// Validate and parse the content, returning the loaded stream.
    ///
    /// # Errors
    ///
    /// Returns an error when the content is malformed for this format.
    fn decode(&self, content: ContentData) -> impl Future<Output = Result<Self::Stream>> + Send;
}

/// Decodes raw bytes into a whole document, sanitizing hidden content.
///
/// Where a [`Loader`] produces a single [`Stream`], a `DocumentLoader` produces
/// the whole document ([`Decoded`]): the format's [`Native`] document, which
/// owns its streams, and the blobs embedded in it. Its [`Format`] makes that a
/// [`Document`], tied to the bytes it was decoded from.
///
/// Decoding is where a format applies the [`EffectiveContentPolicy`]: the caller's
/// policy, already settled against the classes the [`Format`] says it surfaces
/// ([`with_surfaces`]). Content of a class it strips is gone before any part is
/// built, so detection only sees what the encoded document will carry; content
/// of a class it keeps is surfaced as a stream, or a stream's chunks, of that
/// class. A format reads only the resolved policy, so it never decides policy
/// itself. It records what it stripped on the document ([`with_stripped`]),
/// naming each item by its [`ContentClass`], so the strip is reported and the
/// document is re-encoded even when detection finds nothing.
///
/// [`Native`]: super::Native
/// [`Format`]: super::Format
/// [`Document`]: super::Document
/// [`with_stripped`]: Decoded::with_stripped
/// [`with_surfaces`]: super::Format::with_surfaces
/// [`ContentClass`]: elide_core::content::ContentClass
pub trait DocumentLoader: Send + Sync + 'static {
    /// Validate, sanitize under `policy`, and parse the content into a
    /// [`Decoded`] document.
    ///
    /// # Errors
    ///
    /// Returns an error when the content is malformed for this format, or holds
    /// structure the format does not recognize.
    fn decode(
        &self,
        content: ContentData,
        policy: EffectiveContentPolicy,
    ) -> impl Future<Output = Result<Decoded>> + Send;
}

/// A [`DocumentLoader`] as a trait object: its decode returns a boxed future,
/// which the trait's own cannot behind `dyn`. Implemented for every document
/// loader.
pub(crate) trait DynDocumentLoader: Send + Sync + 'static {
    fn decode(
        &self,
        content: ContentData,
        policy: EffectiveContentPolicy,
    ) -> BoxFuture<'_, Result<Decoded>>;
}

impl<D: DocumentLoader> DynDocumentLoader for D {
    fn decode(
        &self,
        content: ContentData,
        policy: EffectiveContentPolicy,
    ) -> BoxFuture<'_, Result<Decoded>> {
        Box::pin(DocumentLoader::decode(self, content, policy))
    }
}

/// A [`Loader`] wrapped so it produces a leaf document.
///
/// Its one stream becomes a [`LeafDocument`]: the bridge for a leaf format that
/// has only a [`Loader`] and no embedded files. Such a format carries no hidden
/// content, so the [`EffectiveContentPolicy`] has nothing to act on; a format with
/// hidden content implements [`DocumentLoader`] itself.
///
/// [`LeafDocument`]: super::LeafDocument
pub(crate) struct LeafLoader<L>(pub(crate) L);

impl<L: Loader> DocumentLoader for LeafLoader<L> {
    async fn decode(
        &self,
        content: ContentData,
        _policy: EffectiveContentPolicy,
    ) -> Result<Decoded> {
        let stream = Loader::decode(&self.0, content).await?;
        Ok(Decoded::leaf(stream))
    }
}
