//! Format identity: what kind of thing a registered codec is.
//!
//! - [`FormatId`]: stable string identifier (e.g. `"elide.text.txt"`). Open
//!   namespace, no central enum.
//! - [`Format`]: descriptor the `FormatRegistry` indexes by id / extension /
//!   content type. Bundles a [`FormatId`], its lookup keys (extensions and
//!   content types), and a loader that decodes bytes into a [`Document`] — an
//!   ordered set of parts, each of its own modality, since one format may
//!   produce several (a container spans modalities).

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use elide_core::Result;
use elide_core::audit::{AuditDigest, AuditHasher};
use elide_core::content::{ContentClass, EffectiveContentPolicy, HiddenContentPolicy};
use hipstr::HipStr;

use super::{Document, DocumentLoader, DynDocumentLoader, LeafLoader, Loader};
use crate::content::{Charset, ContentData};

/// A registered codec format's stable identifier, like `elide.text.txt`.
///
/// Open string namespace: downstream crates ship their own formats by
/// registering a [`Format`] with a unique [`FormatId`].
///
/// Convention: dot-separated namespace. Built-in formats use the `elide.`
/// prefix (e.g. `"elide.text.txt"`). Third-party formats use their own (e.g.
/// `"acme.parquet.v2"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FormatId(&'static str);

impl FormatId {
    /// The format id `id`.
    pub const fn new(id: &'static str) -> Self {
        Self(id)
    }

    /// The id as a string slice.
    pub const fn as_str(&self) -> &'static str {
        self.0
    }
}

impl fmt::Display for FormatId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl From<FormatId> for HipStr<'static> {
    fn from(id: FormatId) -> Self {
        HipStr::borrowed(id.0)
    }
}

impl AsRef<str> for FormatId {
    fn as_ref(&self) -> &str {
        self.0
    }
}

/// The descriptor of one codec format: its id, lookup keys, and loader.
///
/// Indexed by `FormatRegistry` under its [`FormatId`], every extension in
/// `extensions`, and every MIME in `content_types`.
///
/// Construct via [`Format::new`] (a leaf format from its [`Loader`]) or
/// [`Format::with_document_loader`] (a multi-part format from its
/// [`DocumentLoader`]); read the parts via the accessor methods. The fields are
/// crate-private so a constructor stays the only path that produces a
/// [`Format`], and every format decodes into a [`Document`].
#[derive(Clone)]
pub struct Format {
    pub(crate) id: FormatId,
    pub(crate) extensions: Vec<Cow<'static, str>>,
    pub(crate) content_types: Vec<Cow<'static, str>>,
    pub(crate) surfaces: Vec<ContentClass>,
    pub(crate) loader: Arc<dyn DynDocumentLoader>,
}

impl Format {
    /// Build a leaf [`Format`] from a per-modality [`Loader`] of one stream.
    ///
    /// The stream it decodes becomes the single part of a leaf [`Document`].
    ///
    /// Extensions and content types default to empty; chain [`with_extensions`]
    /// / [`with_content_types`] to declare the lookup keys the `FormatRegistry`
    /// indexes this format under.
    ///
    /// [`with_extensions`]: Self::with_extensions
    /// [`with_content_types`]: Self::with_content_types
    pub fn new<L: Loader>(id: FormatId, loader: L) -> Self {
        Self {
            id,
            extensions: Vec::new(),
            content_types: Vec::new(),
            surfaces: vec![ContentClass::Body],
            loader: Arc::new(LeafLoader(loader)),
        }
    }

    /// Build a [`Format`] from a [`DocumentLoader`] that decodes a whole
    /// document.
    ///
    /// For a format whose [`Document`] has several streams, embedded blobs, or
    /// hidden content to sanitize (e.g. a raster format whose pixels and EXIF
    /// metadata are two streams).
    pub fn with_document_loader<D: DocumentLoader>(id: FormatId, loader: D) -> Self {
        Self {
            id,
            extensions: Vec::new(),
            content_types: Vec::new(),
            surfaces: vec![ContentClass::Body],
            loader: Arc::new(loader),
        }
    }

    /// Declare the file extensions that resolve to this format, like `docx`.
    ///
    /// Lowercased, with no leading dot. Extends any previously-declared list.
    #[must_use]
    pub fn with_extensions<I, S>(mut self, extensions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<Cow<'static, str>>,
    {
        self.extensions
            .extend(extensions.into_iter().map(Into::into));
        self
    }

    /// Declare the MIME content types that resolve to this format.
    ///
    /// Matched by essence, case aside: a declared `text/plain; charset=utf-8`
    /// resolves any `text/plain`. Extends any previously-declared list.
    #[must_use]
    pub fn with_content_types<I, S>(mut self, content_types: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<Cow<'static, str>>,
    {
        self.content_types
            .extend(content_types.into_iter().map(Into::into));
        self
    }

    /// Stable identifier of this format.
    pub fn id(&self) -> FormatId {
        self.id
    }

    /// Declare the classes of content this format can surface: keep in a
    /// stream and redact in place. Every format surfaces its
    /// [`Body`](ContentClass::Body); a class it does not declare is stripped
    /// whatever a policy asks, and reported as stripped by the format.
    ///
    /// A class that can never be kept ([`ContentClass::is_never_kept`]) is
    /// stripped even if declared, and declaring one is a bug.
    #[must_use]
    pub fn with_surfaces(mut self, classes: impl IntoIterator<Item = ContentClass>) -> Self {
        for class in classes {
            debug_assert!(
                !class.is_never_kept(),
                "{} declares it surfaces {class}, which is never kept",
                self.id
            );
            if !self.surfaces.contains(&class) {
                self.surfaces.push(class);
            }
        }
        self
    }

    /// The classes of content this format surfaces.
    pub fn surfaces(&self) -> &[ContentClass] {
        &self.surfaces
    }

    /// `policy` resolved against what this format surfaces: what its loader
    /// decodes under.
    #[must_use]
    pub fn resolve(&self, policy: &HiddenContentPolicy) -> EffectiveContentPolicy {
        policy.resolve(|class| self.surfaces.contains(&class))
    }

    /// File extensions (lowercased, no leading dot) that resolve to this
    /// format.
    pub fn extensions(&self) -> &[Cow<'static, str>] {
        &self.extensions
    }

    /// MIME content types that resolve to this format, as declared. The
    /// registry matches them by essence, ignoring case.
    pub fn content_types(&self) -> &[Cow<'static, str>] {
        &self.content_types
    }

    /// Decode raw content into a [`Document`], stripping hidden content under
    /// `policy` as this format resolves it ([`resolve`](Self::resolve)).
    ///
    /// Both policies are recorded on the document: the one asked for, so every
    /// document embedded in it is decoded under the same one, resolved against
    /// its own format ([`Document::hidden_content_policy`]); and the one this
    /// format resolved it to ([`Document::effective_policy`]). So is the digest
    /// of the bytes and the policy asked ([`Document::source`]), which decides
    /// the embedded documents as well as this one. Equivalent
    /// to resolving the format yourself and calling `FormatRegistry::decode`.
    ///
    /// # Errors
    ///
    /// Propagates the loader's decode error.
    pub async fn decode(
        &self,
        content: ContentData,
        policy: &HiddenContentPolicy,
    ) -> Result<Document> {
        let bytes = content.to_bytes();
        let resolved = self.resolve(policy);
        let decoded = self.loader.decode(content, resolved).await?;
        let source = source(&bytes, policy, decoded.charset.as_ref());
        Ok(decoded.into_document(self.id, source, policy.clone(), resolved))
    }
}

/// The digest of what a document is decoded from: its `bytes`, the `policy`
/// asked for it, and the `charset` its text was read in, as the same bytes
/// decode to another document under another policy, or read in another
/// charset.
///
/// The policy as asked, not as this format resolved it: the documents embedded
/// in this one decode under it too, each resolving it against its own format,
/// so two policies this format treats alike can still decode another tree. It
/// counts by what it asks of each class, so two policies written apart that
/// ask the same digest alike.
fn source(bytes: &[u8], policy: &HiddenContentPolicy, charset: Option<&Charset>) -> AuditDigest {
    let mut hasher = AuditHasher::new();
    hasher
        .bytes(bytes)
        .write(&policy)
        .write(&charset.map(Charset::name));
    hasher.finish()
}

impl fmt::Debug for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Format")
            .field("id", &self.id)
            .field("extensions", &self.extensions)
            .field("content_types", &self.content_types)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use elide_core::content::{ContentCategory, ContentDisposition};

    use super::*;

    /// A document read in a charset digests apart from the same bytes read
    /// without one, and from the same bytes under another policy.
    #[test]
    fn the_charset_and_policy_count_toward_the_source() {
        let policy = HiddenContentPolicy::default();
        let other = HiddenContentPolicy::default()
            .with_category(ContentCategory::Metadata, ContentDisposition::Flag);
        let plain = source(b"x", &policy, None);
        assert_ne!(source(b"x", &policy, Some(Charset::utf8())), plain);
        assert_ne!(source(b"x", &other, None), plain);
        let same = HiddenContentPolicy::default()
            .with_class(ContentClass::Properties, ContentDisposition::Flag)
            .with_class(ContentClass::CustomData, ContentDisposition::Flag)
            .with_class(ContentClass::Transport, ContentDisposition::Flag);
        assert_eq!(source(b"x", &same, None), source(b"x", &other, None));
    }
}
