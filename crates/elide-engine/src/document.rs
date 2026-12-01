//! [`NamedDocument`]: one named, decoded document the orchestrator redacts, plus the
//! traits that shape how it is passed and built.
//!
//! - [`AsDocuments`] lets the orchestrator's methods accept a single
//!   `&mut NamedDocument` or a `&mut [NamedDocument]` interchangeably.
//! - [`RegistryDocumentExt`] decodes raw bytes straight into a named `NamedDocument`.

use std::future::Future;
use std::path::Path;
use std::slice;

use elide_codec::content::ContentData;
use elide_codec::{Document, FormatId};
use elide_core::redaction::HiddenContentPolicy;
use elide_core::{Error, Result};
use elide_format::FormatRegistry;

use crate::PartId;

/// One document the engine redacts: its name and its decoded document.
///
/// A report describes a slice of these, analyzed and redacted as one logical
/// unit ([`analyze`] / [`anonymize_with`]); a single document is a one-element
/// slice. The name keys the document's own content (a depth-1 part) and prefixes
/// its parts' paths, so two documents that share a local part id (two scans,
/// each `page-1.png`) stay distinct, the collision a flat id would hit.
///
/// The name is the engine's, not the codec's: a [`Document`] is bytes and
/// format, never a filename, so identity is attached here, one layer up.
///
/// [`analyze`]: crate::Orchestrator::analyze
/// [`anonymize_with`]: crate::Orchestrator::anonymize_with
pub struct NamedDocument {
    /// The document's name, the first path segment of every part beneath it,
    /// and the key of its own content in the report. Must be unique within the
    /// slice.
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

    /// The [`PartId`] of this document's own content in a [`Report`] or
    /// [`Artifacts`]: its name, as a one-segment path. Its container parts
    /// key beneath it.
    ///
    /// [`Report`]: crate::report::Report
    /// [`Artifacts`]: crate::report::Artifacts
    #[must_use]
    pub fn id(&self) -> PartId {
        PartId::leaf(self.name.clone())
    }
}

/// Seals [`AsDocuments`] and [`RegistryDocumentExt`] so neither is a public
/// extension point, the engine owns their whole impl surface.
mod sealed {
    pub trait Sealed {}
}

/// One or many [`NamedDocument`]s, accepted interchangeably by the pipeline methods.
///
/// So [`analyze`], [`re_analyze`], [`anonymize_with`], and [`anonymize`] take a
/// single `&mut NamedDocument` or a `&mut [NamedDocument]` alike: a single document is a
/// one-element slice.
///
/// Sealed, implemented only for [`NamedDocument`] and `[NamedDocument]`.
///
/// [`analyze`]: crate::Orchestrator::analyze
/// [`re_analyze`]: crate::Orchestrator::re_analyze
/// [`anonymize_with`]: crate::Orchestrator::anonymize_with
/// [`anonymize`]: crate::Orchestrator::anonymize
pub trait AsDocuments: sealed::Sealed {
    /// The documents as a mutable slice, one element for a single document,
    /// the slice itself for many.
    fn as_documents_mut(&mut self) -> &mut [NamedDocument];
}

impl sealed::Sealed for NamedDocument {}
impl sealed::Sealed for [NamedDocument] {}
impl<const N: usize> sealed::Sealed for [NamedDocument; N] {}
impl<T: sealed::Sealed + ?Sized> sealed::Sealed for &mut T {}

impl AsDocuments for NamedDocument {
    fn as_documents_mut(&mut self) -> &mut [NamedDocument] {
        slice::from_mut(self)
    }
}

impl AsDocuments for [NamedDocument] {
    fn as_documents_mut(&mut self) -> &mut [NamedDocument] {
        self
    }
}

impl<const N: usize> AsDocuments for [NamedDocument; N] {
    fn as_documents_mut(&mut self) -> &mut [NamedDocument] {
        self
    }
}

/// A `&mut` to anything that is [`AsDocuments`] is too, so a caller holding a
/// `&mut NamedDocument` or `&mut [NamedDocument]` (as the two-phase [`anonymize`] does
/// internally) passes it straight through.
///
/// [`anonymize`]: crate::Orchestrator::anonymize
impl<T: AsDocuments + ?Sized> AsDocuments for &mut T {
    fn as_documents_mut(&mut self) -> &mut [NamedDocument] {
        (**self).as_documents_mut()
    }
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
