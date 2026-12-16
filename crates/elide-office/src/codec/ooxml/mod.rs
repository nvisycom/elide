//! The shared OOXML codec layer: helpers common to the docx, pptx, and xlsx
//! adapters.
//!
//! The two text-only OOXML formats decode to the same [`OoxmlPackage`] and
//! build the same [`Document`][elide_codec::Document] the same way; this module
//! holds the pieces that would otherwise be copy-pasted across them: extract
//! element-text blocks addressed by `(part, span, OffsetMap)` into a body
//! [`ExtractStream`] (the [`addresser`] maps decoded↔raw), surface embeddings
//! as blobs and document-property parts as properties streams, and re-pack (the
//! native document, [`document`]). The only per-format differences — the engine
//! format, the codec [`FormatId`], and the extension (also the label used in
//! errors) and MIME type it resolves by — are named by the [`OoxmlCodec`] seam.
//! The sanitize, extraction-issue, blob, and re-pack helpers are shared with
//! the xlsx codec too.
//!
//! [`OoxmlPackage`]: crate::text_package::OoxmlPackage
//! [`ExtractStream`]: elide_codec::extract::ExtractStream
//! [`FormatId`]: elide_codec::FormatId
//! [elide_codec::Document]: elide_codec::Document

mod addresser;
mod document;
mod loader;
pub(crate) mod props;
mod units;

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use bytes::Bytes;
use elide_codec::content::ContentData;
use elide_codec::extract::{ExtractedItem, OffsetMap, Passage};
use elide_codec::{Blob, EncodeContext, Format, StrippedContent};
use elide_core::content::EffectiveContentPolicy;
use elide_core::{Error, Result};

pub(crate) use self::addresser::OoxmlAddresser;
#[cfg(test)]
pub(crate) use self::document::OoxmlDocument;
pub(crate) use self::loader::OoxmlLoader;
#[cfg(test)]
pub(crate) use self::loader::decode_native;
use self::props::DocProps;
use self::units::Removal;
use super::{CodecIdentity, format_of, local_id, part_path};
use crate::opc::package::index::Index;
use crate::opc::sanitize::{Origins, Sanitized, Sanitizer, remove_parts};
use crate::opc::{Block, Embedding, Holds, Issue, PartPath, PartReplacement, Replacement, Unit};
use crate::text_package::OoxmlFormat;

/// The document-local id of the body stream (not a zip entry), shared by every
/// OOXML document.
pub(crate) const BODY_STREAM_ID: &str = "body";

/// Ties a text-only OOXML engine format to its codec identity: the engine
/// format it opens, beside the [`CodecIdentity`] it registers and resolves by.
pub(crate) trait OoxmlCodec: CodecIdentity + Send + Sync + 'static {
    /// The engine format this codec drives.
    type Format: OoxmlFormat;
}

/// The [`Format`] of codec `C`: its loader, resolved by its extension and MIME
/// type.
pub(crate) fn format<C: OoxmlCodec>() -> Format {
    format_of::<C>(OoxmlLoader::<C>::new())
}

/// The address of an OOXML text block: which package part it is in, its byte
/// span within that part's XML, and the decoded-to-raw offset map that maps a
/// range into the decoded value back to its exact raw source range(s).
#[derive(Debug, Clone)]
pub(crate) struct OoxmlAddress {
    /// The part the block belongs to.
    pub(crate) part: PartPath,
    /// The block's byte span within the part's XML.
    pub(crate) span: Range<usize>,
    /// The block's decoded-to-raw offset map.
    pub(crate) offsets: OffsetMap,
    /// What the block holds, when it is not the body.
    pub(crate) holds: Option<Holds>,
}

/// The extracted items of an OOXML text stream: one per block, its value the
/// block's decoded text, addressed by its part, raw span, and offset map, and
/// of the kind and label of what it holds when that is not the body (a
/// comment and its author, a tracked deletion, alternative text).
pub(crate) fn items(blocks: Vec<Block>) -> Vec<ExtractedItem<OoxmlAddress>> {
    blocks
        .into_iter()
        .map(|block| {
            let address = OoxmlAddress {
                part: block.part,
                span: block.span,
                offsets: block.offsets,
                holds: block.holds,
            };
            let mut item = ExtractedItem::new(address, block.text.as_str());
            item.passage = block.passage;
            item.kind = block.holds.and_then(Holds::kind);
            item.label = block.holds.and_then(Holds::label);
            item
        })
        .collect()
}

/// A package sanitized for decoding.
pub(crate) struct SanitizedPackage {
    /// The package bytes that will ship: the source itself when nothing was
    /// stripped.
    pub(crate) archive: Bytes,
    /// What was stripped.
    pub(crate) stripped: StrippedContent,
    /// Where the bytes of each part the sanitizing changed came from.
    pub(crate) origins: Origins,
}

impl SanitizedPackage {
    /// `content` sanitized under `policy` by `sanitizer`.
    ///
    /// # Errors
    ///
    /// [`MalformedInput`] if the bytes are not a package this crate can
    /// sanitize.
    ///
    /// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn new(
        content: &ContentData,
        policy: EffectiveContentPolicy,
        sanitizer: &dyn Sanitizer,
    ) -> Result<Self> {
        let source = content.to_bytes();
        let sanitized = Sanitized::new(&source, policy, sanitizer)?;
        Ok(Self {
            archive: sanitized.bytes.map_or(source, Bytes::from),
            stripped: sanitized.stripped,
            origins: sanitized.origins,
        })
    }
}

/// Refuse a decode whose extraction left `issues`: a text-bearing part that
/// could not be read would ship its text un-redacted. `label` names the format
/// in the error.
///
/// # Errors
///
/// [`MalformedInput`] naming every unread part, if `issues` is not empty.
///
/// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
pub(crate) fn refuse_issues(label: &str, issues: &[Issue]) -> Result<()> {
    if issues.is_empty() {
        return Ok(());
    }
    let parts = issues
        .iter()
        .map(|issue| format!("{} ({:?})", issue.part, issue.kind))
        .collect::<Vec<_>>()
        .join(", ");
    Err(Error::malformed(format!(
        "{label}: text-bearing part(s) could not be extracted: {parts}"
    )))
}

/// One blob per binary embedding (images, media, embedded objects), keyed by
/// its zip entry path and hinted by its extension.
pub(crate) fn blobs(embeddings: Vec<Embedding>) -> Vec<Blob> {
    embeddings
        .into_iter()
        .map(|embedding| {
            let id = local_id(&embedding.part);
            let hint = id.extension().unwrap_or_default().to_owned();
            Blob::new(id, embedding.bytes, hint)
        })
        .collect()
}

/// What a decoded OOXML document keeps beside its text to encode it.
#[derive(Default)]
pub(crate) struct Retained {
    /// The units of hidden content of each part, as extracted.
    pub(crate) units: HashMap<PartPath, Vec<Unit>>,
    /// The document-property parts, when the properties are kept.
    pub(crate) properties: DocProps,
}

impl Retained {
    /// `items` encoded with the property parts and the redacted
    /// `context.blobs`: each item's value written back over its raw span, each
    /// unit the items emptied cut whole in the same splice, by `rewrite` (from
    /// the text replacements and the whole-part ones); then what references a
    /// unit cut, and the blobs `context.removed` names (each id is its zip entry
    /// path) with every relationship and element that references one, removed
    /// in one repack.
    ///
    /// # Errors
    ///
    /// [`MalformedInput`] if the package cannot be read or repacked, or what
    /// `rewrite` fails with.
    ///
    /// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn encode(
        &self,
        items: &[ExtractedItem<OoxmlAddress>],
        context: EncodeContext<'_>,
        rewrite: impl FnOnce(&[Replacement], &[PartReplacement]) -> Result<Vec<u8>>,
    ) -> Result<ContentData> {
        let mut removal = Removal::of(items, &self.units);
        // An unredacted property part's or blob's bytes equal the original, so
        // its replacement is a no-op re-pack.
        let blobs = context
            .blobs
            .iter()
            .map(|blob| PartReplacement::new(part_path(&blob.id), blob.content.to_bytes()));
        let parts: Vec<PartReplacement> = self
            .properties
            .replacements()
            .into_iter()
            .chain(blobs)
            .collect();
        // A separator is never written back.
        let written = items
            .iter()
            .filter(|item| item.passage != Passage::Separator);
        let mut text: Vec<Replacement> = written
            .map(|item| {
                let address = &item.address;
                Replacement::new(
                    address.part.clone(),
                    address.span.clone(),
                    item.value.clone(),
                )
            })
            .collect();
        text.append(&mut removal.cuts);
        let package = rewrite(&text, &parts)?;

        let gone: HashSet<PartPath> = context.removed.iter().map(part_path).collect();
        if gone.is_empty() && removal.references_nothing() {
            return Ok(ContentData::new(Bytes::from(package)));
        }
        let index = Index::read(&package)?;
        let sheets = removal.sheet_cells(&index);
        let edits = removal.edits(&index, &sheets);
        let package = remove_parts(&package, &index, gone, &edits)?.unwrap_or(package);
        Ok(ContentData::new(Bytes::from(package)))
    }
}
