//! [`ImageDocument`]: a decoded image and its streams.
//!
//! Its pixel, `#exif`, and `#thumbnail` streams are encoded as one image, then
//! its metadata is checked.

use elide_codec::content::ContentData;
use elide_codec::{EncodeContext, LocalId, Native, StreamMut};
use elide_core::Result;
use elide_core::modality::text::Text;

use super::image_stream::PixelStream;
use super::properties::PropertiesStream;
use super::{EXIF_PART_ID, PIXEL_PART_ID, THUMBNAIL_PART_ID};
use crate::exif::{Keep, Source};
use crate::modality::{Image, ImageFormat};

/// A decoded image: its pixel stream and, as the decode kept them, its
/// `#exif` properties stream and its `#thumbnail` stream. [`encode`] encodes
/// the pixels with the redacted fields and thumbnail written into their
/// metadata, as one image.
///
/// The decode already removed every metadata the resolved policy strips, so
/// what the source still carries is the structure that renders the image and
/// what these streams surface.
///
/// [`encode`]: Native::encode
pub(super) struct ImageDocument {
    /// The pixels.
    pub(super) pixels: PixelStream,
    /// The surfaced EXIF fields, when the properties are kept.
    pub(super) properties: Option<PropertiesStream>,
    /// The EXIF thumbnail, when it is kept.
    pub(super) thumbnail: Option<PixelStream>,
}

impl Native for ImageDocument {
    fn streams(&mut self) -> Vec<(LocalId, StreamMut<'_>)> {
        let mut streams = vec![(
            LocalId::new(PIXEL_PART_ID),
            StreamMut::new::<Image, _>(&mut self.pixels),
        )];
        if let Some(properties) = self.properties.as_mut() {
            streams.push((
                LocalId::new(EXIF_PART_ID),
                StreamMut::new::<Text, _>(properties),
            ));
        }
        if let Some(thumbnail) = self.thumbnail.as_mut() {
            streams.push((
                LocalId::new(THUMBNAIL_PART_ID),
                StreamMut::new::<Image, _>(thumbnail),
            ));
        }
        streams
    }

    fn encode(&self, _context: EncodeContext<'_>) -> Result<ContentData> {
        let body = &self.pixels.buffer;
        let edits = self
            .properties
            .as_ref()
            .map(PropertiesStream::edits)
            .unwrap_or_default();
        // The thumbnail is a preview of the body: the one the image carries
        // while neither is redacted, else rebuilt from the body's final pixels
        // with its own redactions painted again.
        let thumbnail = self
            .thumbnail
            .as_ref()
            .map(|thumbnail| &thumbnail.buffer)
            .filter(|thumbnail| body.dirty() || thumbnail.dirty())
            .map(|thumbnail| {
                let preview = body.raster().preview(thumbnail.dimensions());
                thumbnail.repaint(preview).encode_as(ImageFormat::Jpeg)
            })
            .transpose()?;
        let bytes = body
            .exif_source()
            .write(&edits, thumbnail.as_deref(), body.reencoded()?)?;
        Ok(ContentData::new(
            bytes.unwrap_or_else(|| body.source_bytes()),
        ))
    }

    fn validate(&self, output: &ContentData) -> Result<()> {
        let keep = Keep {
            fields: self.properties.is_some(),
            thumbnail: self.thumbnail.is_some(),
        };
        Source::new(output.as_bytes(), self.pixels.buffer.format()).check_stripped(keep)
    }
}
