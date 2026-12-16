//! [`PixelStream`]: an image part, its pixels.
//!
//! It reads the frame as one chunk and redacts regions in place.

use elide_codec::{FormatId, Stream};
use elide_core::content::ContentKind;
use elide_core::modality::{Chunk, DataReader, DataWriter};
use elide_core::redaction::Redactions;
use elide_core::{Component, Result};

use crate::ImageBuffer;
use crate::modality::{Image, ImageData, ImageLocation};

/// A pixel stream: yields the whole frame as one chunk and redacts regions in
/// place on its [`ImageBuffer`], which the image's document encodes. The
/// image's body, or its embedded thumbnail.
#[derive(Component)]
pub(super) struct PixelStream {
    /// The decoded image.
    pub(super) buffer: ImageBuffer,
    #[component(name)]
    format_id: FormatId,
    /// What the pixels are.
    kind: ContentKind,
}

impl PixelStream {
    /// The stream over `buffer`, the pixels of `kind`.
    pub(super) fn new(buffer: ImageBuffer, format_id: FormatId, kind: ContentKind) -> Self {
        Self {
            buffer,
            format_id,
            kind,
        }
    }
}

impl Stream<Image> for PixelStream {
    fn chunks(&self) -> Result<Vec<Chunk<Image>>> {
        Ok(vec![Chunk::new(self.buffer.frame(), self.buffer.data()?)])
    }

    fn kind(&self) -> ContentKind {
        self.kind
    }
}

impl DataReader<Image> for PixelStream {
    async fn read_at(&self, location: &ImageLocation) -> Result<ImageData> {
        self.buffer.read_at(location)
    }
}

impl DataWriter<Image> for PixelStream {
    async fn write_at(&mut self, redactions: Redactions<Image>) -> Result<()> {
        self.buffer.redact_all(redactions).map(drop)
    }
}
