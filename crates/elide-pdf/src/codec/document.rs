//! [`PdfDocument`]: a decoded PDF, re-serialised with its recorded redactions
//! applied.
//!
//! Encoding applies the redactions its body, properties, outline and
//! scanned-page streams recorded, folds in the redacted and removed image and
//! attachment blobs, and checks the result carries no hidden content its policy
//! strips.

use std::collections::BTreeMap;

use bytes::Bytes;
use elide_codec::content::ContentData;
use elide_codec::extract::typed::FieldKind;
use elide_codec::extract::{Field, FieldStream};
use elide_codec::{Blob, Decoded, EncodeContext, LocalId, Native, StreamMut};
use elide_core::Result;
use elide_core::content::{ContentKind, EffectiveContentPolicy};
use elide_core::modality::text::Text;
#[cfg(feature = "render")]
use elide_image::modality::Image;

use super::blob_id::BlobId;
#[cfg(feature = "render")]
use super::page::PageStream;
use super::plan::Plan;
use super::state::PdfState;
use super::stream::PdfStream;
use super::{BODY_PART_ID, FORMAT_ID, OUTLINE_PART_ID, PROPERTIES_PART_ID};
use crate::content::attachment::AttachmentReplacement;
use crate::content::image::ImageReplacement;
use crate::content::outline::{self, Outline, OutlinePath};
use crate::content::properties::xmp::Packet;
use crate::content::properties::{Property, PropertyKey};
use crate::pdf::Pdf;
use crate::sanitize::{Check, Kept};

/// A decoded PDF: the streams the [codec](super) surfaces over the rebuilt
/// document, with the embedded-image and attachment [`Blob`]s alongside.
///
/// [`Blob`]: elide_codec::Blob
pub(super) struct PdfDocument {
    /// The page-text body.
    pub(super) body: PdfStream,
    /// The document properties, when the policy keeps them.
    pub(super) properties: Option<FieldStream<PropertyKey>>,
    /// The outline titles, when the policy keeps navigation.
    pub(super) outline: Option<FieldStream<OutlinePath>>,
    /// The XMP packet the rebuild wrote, which property redactions edit.
    pub(super) packet: Option<Packet>,
    /// The outline the rebuild wrote, which title redactions edit.
    pub(super) items: Vec<Outline>,
    /// Each scanned page's render, in page order.
    #[cfg(feature = "render")]
    pub(super) pages: Vec<PageStream>,
    /// The rebuilt document, parsed and saved: encode edits a copy of it, and
    /// ships its bytes when nothing is redacted.
    pub(super) pdf: Pdf,
    /// Each blob's bytes as surfaced, by id: a blob that comes back with the
    /// same bytes is left as the document holds it.
    pub(super) surfaced: BTreeMap<String, Bytes>,
    /// The policy it was decoded under, which the output is checked against.
    pub(super) policy: EffectiveContentPolicy,
}

impl PdfDocument {
    /// The document of the rebuilt `pdf` and its decoded page text `state`,
    /// decoded under `policy`, with no hidden content or rendered pages yet.
    pub(super) fn new(pdf: Pdf, state: PdfState, policy: EffectiveContentPolicy) -> Self {
        Self {
            body: PdfStream { state },
            properties: None,
            outline: None,
            packet: None,
            items: Vec::new(),
            #[cfg(feature = "render")]
            pages: Vec::new(),
            pdf,
            surfaced: BTreeMap::new(),
            policy,
        }
    }

    /// This document with its scanned `pages`.
    #[cfg(feature = "render")]
    pub(super) fn with_pages(mut self, pages: Vec<PageStream>) -> Self {
        self.pages = pages;
        self
    }

    /// This document with the hidden content the rebuild `kept`, each
    /// property and outline title a field.
    pub(super) fn with_kept(mut self, kept: Kept) -> Self {
        let Kept {
            properties,
            packet,
            outline,
        } = kept;
        self.properties = properties.map(|properties| {
            let fields = properties.into_iter().map(
                |Property {
                     key,
                     value,
                     label,
                     kind,
                 }| Field {
                    id: key.id().into(),
                    key,
                    value,
                    label,
                    kind,
                },
            );
            FieldStream::new(FORMAT_ID, ContentKind::Properties, fields)
        });
        self.outline = outline.as_deref().map(|items| {
            let fields = outline::titles(items)
                .into_iter()
                .map(|(path, title)| Field {
                    id: path.id().into(),
                    key: path,
                    value: title,
                    label: None,
                    kind: FieldKind::Text,
                });
            FieldStream::new(FORMAT_ID, ContentKind::Navigation, fields)
        });
        self.packet = packet;
        self.items = outline.unwrap_or_default();
        self
    }

    /// This document decoded, with the `blobs` embedded in it.
    pub(super) fn decoded(mut self, blobs: Vec<Blob>) -> Decoded {
        self.surfaced = blobs
            .iter()
            .map(|blob| (blob.id.as_str().to_owned(), blob.content.to_bytes()))
            .collect();
        Decoded::new(self, blobs)
    }
}

impl Native for PdfDocument {
    fn streams(&mut self) -> Vec<(LocalId, StreamMut<'_>)> {
        let fields = [
            (
                PROPERTIES_PART_ID,
                self.properties.as_mut().map(StreamMut::new::<Text, _>),
            ),
            (
                OUTLINE_PART_ID,
                self.outline.as_mut().map(StreamMut::new::<Text, _>),
            ),
        ];
        let mut streams = vec![(
            LocalId::new(BODY_PART_ID),
            StreamMut::new::<Text, _>(&mut self.body),
        )];
        streams.extend(
            fields
                .into_iter()
                .filter_map(|(id, stream)| Some((LocalId::new(id), stream?))),
        );
        #[cfg(feature = "render")]
        streams.extend(
            self.pages
                .iter_mut()
                .map(|page| (page.id(), StreamMut::new::<Image, _>(page))),
        );
        streams
    }

    fn encode(&self, context: EncodeContext<'_>) -> Result<ContentData> {
        let mut plan = Plan {
            properties: self
                .properties
                .iter()
                .flat_map(FieldStream::edits)
                .map(|(key, value)| {
                    let written = value.map(|value| key.written(&value));
                    (key, written)
                })
                .collect(),
            packet: self.packet.as_ref(),
            titles: self
                .outline
                .iter()
                .flat_map(FieldStream::edits)
                .map(|(path, title)| (path, title.map_or_else(String::new, |t| t.to_string())))
                .collect(),
            outline: &self.items,
            ..Plan::default()
        };
        #[cfg(feature = "render")]
        {
            plan.scan_scale = self.body.state.scan_scale();
            for page in &self.pages {
                plan.scanned.extend(page.scanned()?);
            }
        }
        for part in context.blobs {
            let surfaced = self.surfaced.get(part.id.as_str());
            if surfaced.is_some_and(|surfaced| surfaced.as_ref() == part.content.as_bytes()) {
                continue;
            }
            let bytes = part.content.as_bytes().to_vec();
            match BlobId::parse(part.id.as_str())? {
                BlobId::Image(id) => {
                    plan.images.push(ImageReplacement { id, image: bytes });
                }
                BlobId::Attachment(id) => {
                    plan.attachments.push(AttachmentReplacement { id, bytes });
                }
            }
        }
        // A removed blob is content no codec could read: an attachment is
        // dropped and an image removed, so it never ships unredacted.
        for id in context.removed {
            match BlobId::parse(id.as_str())? {
                BlobId::Image(id) => plan.removed_images.push(id),
                BlobId::Attachment(id) => plan.removed_attachments.push(id),
            }
        }

        let bytes = self.body.state.redact(&self.pdf, plan)?;
        Ok(ContentData::new(bytes))
    }

    fn validate(&self, output: &ContentData) -> Result<()> {
        Pdf::open(output.as_bytes())?.read(Check {
            policy: self.policy,
        })
    }
}
