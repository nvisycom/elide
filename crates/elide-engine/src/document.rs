//! [`NamedDocument`]: the named, decoded document the orchestrator redacts,
//! and [`RegistryDocumentExt`], which decodes raw bytes straight into one.

use std::future::Future;
use std::path::Path;

use elide_codec::content::ContentData;
use elide_codec::{Document, FormatId};
use elide_core::redaction::HiddenContentPolicy;
use elide_core::{Error, Result};
use elide_format::FormatRegistry;

/// The document the engine redacts: its name and its decoded document.
///
/// A report covers one ([`analyze`] / [`anonymize_with`]), and names it by
/// [`name`](Self::name); its parts are keyed by their paths within it.
///
/// The name is the engine's, not the codec's: a [`Document`] is bytes and
/// format, never a filename, so identity is attached here, one layer up.
///
/// [`analyze`]: crate::Orchestrator::analyze
/// [`anonymize_with`]: crate::Orchestrator::anonymize_with
pub struct NamedDocument {
    /// The document's name, which its report carries.
    pub name: String,
    /// The decoded document. Its streams are redacted in place; its blobs fold
    /// back on its `encode`.
    pub document: Document,
}

impl NamedDocument {
    /// A document from a name and an already-decoded [`Document`].
    ///
    /// For the common case of decoding raw bytes into a document in one step,
    /// prefer [`FormatRegistry::document`] / [`FormatRegistry::document_with`]
    /// (the [`RegistryDocumentExt`] methods), which decode and name together.
    ///
    /// [`FormatRegistry::document`]: RegistryDocumentExt::document
    /// [`FormatRegistry::document_with`]: RegistryDocumentExt::document_with
    pub fn new(name: impl Into<String>, document: Document) -> Self {
        Self {
            name: name.into(),
            document,
        }
    }

    /// This document's format id.
    pub fn format_id(&self) -> FormatId {
        self.document.format_id()
    }
}

/// Seals [`RegistryDocumentExt`] so it is no public extension point, the
/// engine owns its whole impl surface.
mod sealed {
    pub trait Sealed {}
}

/// Decodes raw bytes straight into a named [`NamedDocument`] through a registry.
///
/// An extension trait on [`FormatRegistry`].
///
/// The codec stays byte-and-format only (a document carries no filename) while
/// the engine attaches the name it owns. The [`HiddenContentPolicy`] given here
/// governs the whole document: every document embedded in it is decoded under
/// the same policy when the engine walks it. [`document`] infers the format from the
/// name's own extension (a real filename like `report.docx`); [`document_with`]
/// takes the format explicitly, for a name that carries none or a misleading one.
///
/// Both return a `Send` future, so a decode can be spawned onto a
/// multi-threaded runtime. Sealed, implemented only for [`FormatRegistry`].
///
/// [`document`]: Self::document
/// [`document_with`]: Self::document_with
pub trait RegistryDocumentExt: sealed::Sealed {
    /// Decode `bytes` into a [`NamedDocument`] named `name`, its hidden content
    /// handled under `policy`, resolving the format from the extension of
    /// `name` itself (`report.docx` → `docx`).
    ///
    /// # Errors
    ///
    /// Returns [`MalformedInput`] when `name` carries no extension to resolve a
    /// format from, use [`document_with`] with an explicit one. Otherwise
    /// propagates the decode error (e.g. [`CapabilityUnavailable`] for an
    /// unregistered format).
    ///
    /// [`document_with`]: Self::document_with
    /// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
    /// [`CapabilityUnavailable`]: elide_core::ErrorKind::CapabilityUnavailable
    fn document(
        &self,
        name: impl Into<String>,
        bytes: impl Into<ContentData>,
        policy: HiddenContentPolicy,
    ) -> impl Future<Output = Result<NamedDocument>> + Send;

    /// Decode `bytes` into a [`NamedDocument`] named `name`, its hidden content
    /// handled under `policy`, resolving the format from the explicit
    /// `extension` (which always wins, whatever `name` looks like).
    ///
    /// # Errors
    ///
    /// Propagates the decode error (e.g. [`CapabilityUnavailable`] when no format
    /// is registered for `extension`).
    ///
    /// [`CapabilityUnavailable`]: elide_core::ErrorKind::CapabilityUnavailable
    fn document_with(
        &self,
        name: impl Into<String>,
        extension: &str,
        bytes: impl Into<ContentData>,
        policy: HiddenContentPolicy,
    ) -> impl Future<Output = Result<NamedDocument>> + Send;
}

impl sealed::Sealed for FormatRegistry {}

// The arguments are converted before the future is built, so the future holds
// only owned, `Send` values whatever types the caller passes.
impl RegistryDocumentExt for FormatRegistry {
    fn document(
        &self,
        name: impl Into<String>,
        bytes: impl Into<ContentData>,
        policy: HiddenContentPolicy,
    ) -> impl Future<Output = Result<NamedDocument>> + Send {
        let name = name.into();
        let bytes = bytes.into();
        async move {
            // `Path::extension` ignores a leading-dot dotfile like `.rels`; the
            // registry matches the extension case-insensitively.
            let Some(extension) = Path::new(&name).extension().and_then(|e| e.to_str()) else {
                return Err(Error::malformed(format!(
                    "document name `{name}` has no extension to resolve a format from; \
                     use `document_with` with an explicit extension"
                )));
            };
            let document = self.decode(bytes, extension, policy).await?;
            Ok(NamedDocument::new(name, document))
        }
    }

    fn document_with(
        &self,
        name: impl Into<String>,
        extension: &str,
        bytes: impl Into<ContentData>,
        policy: HiddenContentPolicy,
    ) -> impl Future<Output = Result<NamedDocument>> + Send {
        let name = name.into();
        let bytes = bytes.into();
        async move {
            let document = self.decode(bytes, extension, policy).await?;
            Ok(NamedDocument::new(name, document))
        }
    }
}
