//! [`ImageDocumentLoader`]: decode image bytes into an image document.

use elide_codec::content::ContentData;
use elide_codec::{Decoded, DocumentLoader, FormatId, StrippedContent};
use elide_core::Result;
use elide_core::content::{ContentClass, EffectiveContentPolicy};

use super::JPEG_FORMAT_ID;
use super::image_document::ImageDocument;
use super::image_stream::PixelStream;
use super::properties::PropertiesStream;
use crate::modality::ImageFormat;
use crate::{ImageBuffer, StrippedMetadata};

/// A loader that decodes image bytes into a document.
///
/// The document holds the pixel stream, plus the `#exif` properties stream and
/// the `#thumbnail` stream when the [`EffectiveContentPolicy`] keeps the
/// [`Properties`] and the [`Thumbnail`].
///
/// The policy is applied here, before any part exists: the source container
/// is reduced to what renders the image and what the kept streams surface.
/// Everything else (the EXIF tags no field reads, XMP, IPTC, comments, text
/// chunks, every other preview) is removed and recorded, under the class it
/// is. A kept thumbnail's own metadata is removed whatever the policy keeps,
/// and recorded the same way.
///
/// [`Properties`]: ContentClass::Properties
/// [`Thumbnail`]: ContentClass::Thumbnail
pub struct ImageDocumentLoader {
    format_id: FormatId,
    format: ImageFormat,
}

impl ImageDocumentLoader {
    /// A loader for `format_id` / `format`.
    pub fn new(format_id: FormatId, format: ImageFormat) -> Self {
        Self { format_id, format }
    }

    /// The document `content` decodes to under `policy`, and what its decode
    /// stripped.
    fn document(
        &self,
        content: ContentData,
        policy: &EffectiveContentPolicy,
    ) -> Result<(ImageDocument, StrippedContent)> {
        // The registry routed to this loader for its one format; decode the
        // bytes as exactly that, no re-detection.
        let mut buffer = ImageBuffer::from_bytes(content.into_bytes(), self.format)?;
        let fields = policy.keeps(ContentClass::Properties);
        let keeps_thumbnail = policy.keeps(ContentClass::Thumbnail);
        // A kept thumbnail is surfaced only when it opens as a JPEG of its own
        // whose metadata strips; one that does not goes with the other
        // previews, and never fails the image. Stripped, it is the thumbnail
        // the image carries from now on.
        let mut thumbnail = None;
        let (scrubbed, exif) = buffer.exif_source().reduce(fields, |jpeg| {
            let (opened, removed) = keeps_thumbnail.then(|| open_thumbnail(jpeg)).flatten()?;
            let stripped = opened.source_bytes().to_vec();
            thumbnail = Some((opened, removed));
            Some(stripped)
        })?;
        let mut stripped = StrippedContent::new();
        record(&mut stripped, buffer.replace_source(scrubbed));
        // The thumbnail's own metadata always went, whatever the policy keeps
        // of the image's: a preview's fields are never surfaced, so none can
        // stay. What went is recorded as the image's is, its tags and blocks as
        // stripped properties and its own previews as stripped thumbnails.
        let thumbnail = thumbnail.map(|(thumbnail, removed)| {
            record(&mut stripped, removed);
            // A JPEG whatever its host's format, named as one.
            PixelStream::new(
                thumbnail,
                FormatId::new(JPEG_FORMAT_ID),
                ContentClass::Thumbnail,
            )
        });
        let properties = fields.then(|| PropertiesStream::new(exif.as_ref(), self.format_id));
        let document = ImageDocument {
            pixels: PixelStream::new(buffer, self.format_id, ContentClass::Body),
            properties,
            thumbnail,
        };
        Ok((document, stripped))
    }
}

impl DocumentLoader for ImageDocumentLoader {
    async fn decode(
        &self,
        content: ContentData,
        policy: EffectiveContentPolicy,
    ) -> Result<Decoded> {
        let (document, stripped) = self.document(content, &policy)?;
        Ok(Decoded::new(document, Vec::new()).with_stripped(stripped))
    }
}

/// The EXIF thumbnail `jpeg` opened, with its own metadata stripped, and what
/// the strip removed; `None` when it does not open or its metadata cannot be
/// stripped, so it cannot be surfaced.
fn open_thumbnail(jpeg: &[u8]) -> Option<(ImageBuffer, StrippedMetadata)> {
    let mut thumbnail = ImageBuffer::open(jpeg, ImageFormat::Jpeg).ok()?;
    let removed = thumbnail.strip_metadata().ok()?;
    Some((thumbnail, removed))
}

/// Record what a metadata strip `removed` in `stripped`.
fn record(stripped: &mut StrippedContent, removed: StrippedMetadata) {
    stripped.record(ContentClass::Properties, None, removed.properties);
    stripped.record(ContentClass::Thumbnail, None, removed.thumbnails);
}

// `test-util` provides the sample data below and implies `exif`, `jpeg`, and `png`,
// the decoders these tests exercise; without it (e.g. `--features codec` alone)
// the module would not compile.
#[cfg(all(test, feature = "test-util"))]
mod tests {
    use bytes::Bytes;
    use elide_codec::content::Charset;
    use elide_codec::{Document, EncodeContext, Format, Native as _, TypedStream};
    use elide_core::content::HiddenContentPolicy;
    use elide_core::entity::{LabelRef, builtins};
    use elide_core::modality::text::{Text, TextReplacement};
    use elide_core::modality::{Chunk, ChunkReader as _, DataReader as _, DataWriter as _};
    use elide_core::redaction::Redactions;
    use exifkit::tag::{self, Orientation};
    use exifkit::{Exif, ExifWriter};
    use image::GenericImageView;

    use super::*;
    use crate::codec::{EXIF_PART_ID, THUMBNAIL_PART_ID, jpeg_format, png_format};
    use crate::exif::testing::{bare_jpeg, jpeg_with, set_gps, with_unreferenced};
    use crate::exif::{Keep, Source};
    use crate::modality::{Image, ImageLocation, ImageReplacement};
    use crate::primitive::{BoundingBox, Color, Dimensions, Point};
    use crate::test_util;

    fn bbox(x: f64, y: f64, w: f64, h: f64) -> ImageLocation {
        ImageLocation::new(BoundingBox::from_origin(
            Point::new(x, y),
            Dimensions::new(w, h),
        ))
    }

    /// The default policy: every hidden class stripped.
    fn strip_all() -> HiddenContentPolicy {
        HiddenContentPolicy::default()
    }

    /// Decode `bytes` into an image [`Document`] as the format their container
    /// is, under `policy`.
    async fn decode(policy: &HiddenContentPolicy, bytes: impl Into<Bytes>) -> Document {
        let bytes = bytes.into();
        let format: Format = match ImageFormat::detect(&bytes).expect("fixture is a valid image") {
            ImageFormat::Jpeg => jpeg_format(),
            ImageFormat::Png => png_format(),
            other => panic!("no format for {other:?} in these tests"),
        };
        format
            .decode(ContentData::new(bytes), policy)
            .await
            .expect("decode")
    }

    /// The document's pixel stream, as `Image`.
    fn pixels(doc: &mut Document) -> TypedStream<'_, Image> {
        let (_, stream) = doc.streams_mut().into_iter().next().expect("pixels");
        stream.downcast::<Image>().expect("pixel stream")
    }

    /// The document's `#exif` properties stream, as `Text`.
    fn properties(doc: &mut Document) -> TypedStream<'_, Text> {
        doc.stream_mut::<Text>(EXIF_PART_ID).expect("#exif stream")
    }

    /// The document's `#thumbnail` stream, as `Image`.
    fn thumbnail(doc: &mut Document) -> TypedStream<'_, Image> {
        doc.stream_mut::<Image>(THUMBNAIL_PART_ID)
            .expect("#thumbnail stream")
    }

    /// The ids of the document's streams.
    fn stream_ids(doc: &mut Document) -> Vec<String> {
        doc.streams_mut()
            .into_iter()
            .map(|(id, _)| id.as_str().to_owned())
            .collect()
    }

    /// How many items of `class` the decode recorded as stripped.
    fn stripped(doc: &Document, class: ContentClass) -> usize {
        doc.stripped()
            .iter()
            .filter(|entry| entry.class == class)
            .map(|entry| entry.count)
            .sum()
    }

    /// The segment of the document's properties named `key`.
    fn segment(doc: &mut Document, key: &str) -> Chunk<Text> {
        properties(doc)
            .chunks()
            .unwrap()
            .into_iter()
            .find(|chunk| chunk.id.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("no {key} segment"))
    }

    /// Redact the top-left 2x2 block of `stream` to black.
    async fn cover_top_left(mut stream: TypedStream<'_, Image>) {
        stream
            .write_at(Redactions::from([(
                bbox(0.0, 0.0, 2.0, 2.0),
                ImageReplacement::Covered {
                    color: Color::BLACK,
                },
            )]))
            .await
            .unwrap();
    }

    /// Apply `replacement` to the whole field `key` of the document's
    /// properties.
    async fn edit_field(doc: &mut Document, key: &str, replacement: TextReplacement) {
        let location = segment(doc, key).location;
        properties(doc)
            .write_at(Redactions::from([(location, replacement)]))
            .await
            .unwrap();
    }

    /// The EXIF thumbnail the JPEG `bytes` carries.
    fn thumbnail_of(bytes: &[u8]) -> Option<Vec<u8>> {
        Source::new(bytes, ImageFormat::Jpeg)
            .thumbnail()
            .expect("thumbnail")
    }

    /// A 2x2 JPEG whose EXIF carries an artist and a thumbnail of `preview`.
    fn thumbnailed(preview: Vec<u8>) -> Vec<u8> {
        jpeg_with(|exif| {
            exif.set(tag::ARTIST, "Jane Roe").unwrap();
            exif.set_thumbnail(Some(preview));
        })
    }

    /// An image document over a blank JPEG that checks its output against
    /// `keep`, for the output check alone.
    fn checking(keep: Keep) -> ImageDocument {
        let format_id = jpeg_format().id();
        let pixels = |class| {
            let buffer = ImageBuffer::open(&bare_jpeg(), ImageFormat::Jpeg).unwrap();
            PixelStream::new(buffer, format_id, class)
        };
        ImageDocument {
            pixels: pixels(ContentClass::Body),
            properties: keep.fields.then(|| PropertiesStream::new(None, format_id)),
            thumbnail: keep.thumbnail.then(|| pixels(ContentClass::Thumbnail)),
        }
    }

    #[test]
    fn every_format_declares_what_it_surfaces() {
        let both = [
            ContentClass::Body,
            ContentClass::Properties,
            ContentClass::Thumbnail,
        ];
        assert_eq!(jpeg_format().surfaces(), both);
        assert_eq!(png_format().surfaces(), both);
        #[cfg(feature = "tiff")]
        assert_eq!(
            crate::codec::tiff_format().surfaces(),
            [ContentClass::Body, ContentClass::Properties]
        );
    }

    #[tokio::test]
    async fn decode_stream_reports_full_frame() {
        let mut doc = decode(&strip_all(), test_util::png(4, 4)).await;
        assert_eq!(stream_ids(&mut doc), ["pixels"]);
        let stream = pixels(&mut doc);
        assert_eq!(stream.id().name, "elide.image.png");
        let chunks = stream.chunks().unwrap();
        // The stream yields exactly one full-frame chunk, of the body.
        assert_eq!(chunks.len(), 1);
        let dims = chunks[0].data.dimensions();
        assert_eq!((dims.width, dims.height), (4, 4));
        assert_eq!(stream.class(), ContentClass::Body);
    }

    #[tokio::test]
    async fn read_at_crops_region() {
        let mut doc = decode(&strip_all(), test_util::png(4, 4)).await;
        let stream = pixels(&mut doc);
        let data = stream.read_at(&bbox(1.0, 1.0, 2.0, 2.0)).await.unwrap();
        let dims = data.dimensions();
        assert_eq!((dims.width, dims.height), (2, 2));
        // An off-image region is an error, not an empty read.
        assert!(stream.read_at(&bbox(99.0, 99.0, 2.0, 2.0)).await.is_err());
    }

    #[tokio::test]
    async fn redact_block_paints_region_and_reencodes() {
        let mut doc = decode(&strip_all(), test_util::png(4, 4)).await;
        cover_top_left(pixels(&mut doc)).await;
        let out = doc.encode().unwrap();
        let painted = image::load_from_memory(out.as_bytes()).unwrap();
        // Top-left corner is now black; an untouched corner keeps its color.
        assert_eq!(painted.get_pixel(0, 0), image::Rgba([0, 0, 0, 255]));
        assert_ne!(painted.get_pixel(3, 3), image::Rgba([0, 0, 0, 255]));
    }

    /// Under the default policy the properties go at decode, recorded, and the
    /// output carries no GPS even when nothing is redacted.
    #[tokio::test]
    async fn the_default_policy_strips_and_records_the_properties() {
        let mut doc = decode(&strip_all(), test_util::png_with_gps()).await;
        assert_eq!(stream_ids(&mut doc), ["pixels"]);
        assert!(doc.changed_at_decode());
        assert!(stripped(&doc, ContentClass::Properties) > 0);
        let out = doc.encode().unwrap();
        assert!(!test_util::has_gps_png(out.as_bytes()), "GPS survived");
    }

    /// Kept, the properties are a stream of their class, a segment per field
    /// named by its key and labelled with what it is.
    #[tokio::test]
    async fn kept_properties_are_a_segment_per_labelled_field() {
        let jpeg = test_util::jpeg_with_tags(true, &[("Artist", "Jane Roe")]);
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Properties]),
            jpeg,
        )
        .await;
        assert_eq!(stream_ids(&mut doc), ["pixels", EXIF_PART_ID]);
        assert_eq!(stripped(&doc, ContentClass::Properties), 0);
        assert_eq!(properties(&mut doc).class(), ContentClass::Properties);

        let gps = segment(&mut doc, "GPSLatitude");
        assert_eq!(
            gps.label,
            Some(LabelRef::from(&*builtins::GEOLOCATION_METADATA))
        );
        let artist = segment(&mut doc, "Artist");
        assert_eq!(artist.data.text, "Jane Roe");
        assert_eq!(artist.label, Some(LabelRef::from(&*builtins::PERSON_NAME)));
        // The class is the stream's: no segment says otherwise.
        assert_eq!(artist.class, None);
    }

    /// The pixel and properties streams encode as one image carrying both
    /// edits.
    #[tokio::test]
    async fn a_pixel_redaction_and_a_field_removal_land_in_one_image() {
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Properties]),
            test_util::jpeg_with_gps(),
        )
        .await;
        cover_top_left(pixels(&mut doc)).await;
        edit_field(&mut doc, "GPSLatitude", TextReplacement::Removed).await;
        let out = doc.encode().unwrap();

        let painted = image::load_from_memory(out.as_bytes()).unwrap();
        let redacted = painted.get_pixel(0, 0);
        assert!(is_dark(redacted), "pixel redaction lost: {redacted:?}");
        assert!(!test_util::has_gps(out.as_bytes()), "GPS survived");
    }

    /// A field redacted to nothing is removed from the image, not left blank,
    /// and the rest of its group goes with it; a field another value replaces
    /// is written back.
    #[tokio::test]
    async fn a_field_removed_whole_drops_its_tag() {
        let jpeg = test_util::jpeg_with_tags(
            false,
            &[
                ("Make", "Nvisy"),
                ("Model", "Lens 1"),
                ("Artist", "Jane Roe"),
            ],
        );
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Properties]),
            jpeg,
        )
        .await;
        edit_field(&mut doc, "Make", TextReplacement::Removed).await;
        edit_field(
            &mut doc,
            "Artist",
            TextReplacement::Replaced("[NAME]".to_owned()),
        )
        .await;
        let out = doc.encode().unwrap();
        assert_eq!(test_util::text_tag(out.as_bytes(), "Make"), None);
        assert_eq!(test_util::text_tag(out.as_bytes(), "Model"), None);
        assert_eq!(
            test_util::text_tag(out.as_bytes(), "Artist").as_deref(),
            Some("[NAME]")
        );

        // Decoded again, the removed fields have no segment, and the others
        // keep their ids.
        let mut again = decode(
            &HiddenContentPolicy::scanning([ContentClass::Properties]),
            out.to_bytes(),
        )
        .await;
        let ids: Vec<_> = properties(&mut again)
            .chunks()
            .unwrap()
            .into_iter()
            .filter_map(|chunk| chunk.id)
            .collect();
        assert_eq!(ids, ["Artist"]);
    }

    /// A kept field nothing redacts stays.
    #[tokio::test]
    async fn a_kept_field_nothing_redacts_stays() {
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Properties]),
            test_util::png_with_gps(),
        )
        .await;
        cover_top_left(pixels(&mut doc)).await;
        let out = doc.encode().unwrap();
        assert!(
            test_util::has_gps_png(out.as_bytes()),
            "an unredacted GPS dropped"
        );
    }

    /// An unredacted image whose EXIF holds bytes no tag references is returned
    /// without them, and passes the output check.
    #[tokio::test]
    async fn an_unredacted_image_drops_unreferenced_exif_bytes() {
        // Only the orientation, which a strip keeps, so it removes no tag; then
        // bytes no tag references, grown into the segment.
        let jpeg = jpeg_with(|exif| {
            exif.set(tag::ORIENTATION, Orientation::Rotate90).unwrap();
        });
        let bytes = with_unreferenced(&jpeg, b"hidden note of Jane");
        let doc = decode(&strip_all(), bytes).await;
        let out = doc.encode().expect("encode passes the output check");
        assert!(!out.as_bytes().windows(6).any(|w| w == b"hidden"));
    }

    /// Under the default policy the thumbnail goes at decode, recorded.
    #[tokio::test]
    async fn the_default_policy_strips_and_records_the_thumbnail() {
        let mut doc = decode(&strip_all(), test_util::jpeg_with_thumbnail()).await;
        assert_eq!(stream_ids(&mut doc), ["pixels"]);
        assert_eq!(stripped(&doc, ContentClass::Thumbnail), 1);
        let out = doc.encode().unwrap();
        assert_eq!(thumbnail_of(out.as_bytes()), None);
    }

    /// Kept, the thumbnail is an image stream of its class, and the output
    /// carries it, with the properties stripped.
    #[tokio::test]
    async fn a_kept_thumbnail_is_an_image_stream() {
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Thumbnail]),
            thumbnailed(bare_jpeg()),
        )
        .await;
        assert_eq!(stream_ids(&mut doc), ["pixels", THUMBNAIL_PART_ID]);
        assert_eq!(stripped(&doc, ContentClass::Thumbnail), 0);
        assert!(stripped(&doc, ContentClass::Properties) > 0);
        let stream = thumbnail(&mut doc);
        assert_eq!(stream.class(), ContentClass::Thumbnail);
        let chunks = stream.chunks().unwrap();
        let dims = chunks[0].data.dimensions();
        assert_eq!((dims.width, dims.height), (2, 2));

        // The pixels redacted, the thumbnail is still carried, rebuilt from
        // them.
        cover_top_left(pixels(&mut doc)).await;
        let out = doc.encode().unwrap();
        let preview = thumbnail_of(out.as_bytes()).expect("a thumbnail");
        let preview = image::load_from_memory(&preview).unwrap();
        assert_eq!(preview.dimensions(), (2, 2));
        assert!(is_dark(preview.get_pixel(1, 1)), "the thumbnail shows red");
        assert_eq!(test_util::text_tag(out.as_bytes(), "Artist"), None);
    }

    /// Whether `pixel` is near black.
    fn is_dark(pixel: image::Rgba<u8>) -> bool {
        pixel[0] < 60 && pixel[1] < 60 && pixel[2] < 60
    }

    /// A `size`x`size` white JPEG with a red square over its top-left quarter.
    fn red_corner(size: u32) -> Vec<u8> {
        let image = image::RgbImage::from_fn(size, size, |x, y| {
            if x < size / 2 && y < size / 2 {
                image::Rgb([220, 20, 20])
            } else {
                image::Rgb([255, 255, 255])
            }
        });
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        bytes
    }

    /// A thumbnail never shows what the pixels' redactions cover: once they
    /// are redacted it is rebuilt from them, even where nothing was found in
    /// the thumbnail itself.
    #[tokio::test]
    async fn a_body_redaction_covers_the_thumbnail_too() {
        let mut exif = Exif::new();
        exif.set_thumbnail(Some(red_corner(8)));
        let jpeg = ExifWriter::new().write(&exif, &red_corner(32)).unwrap();
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Thumbnail]),
            jpeg,
        )
        .await;
        pixels(&mut doc)
            .write_at(Redactions::from([(
                bbox(0.0, 0.0, 16.0, 16.0),
                ImageReplacement::Covered {
                    color: Color::BLACK,
                },
            )]))
            .await
            .unwrap();
        let out = doc.encode().unwrap();
        let preview = thumbnail_of(out.as_bytes()).expect("a thumbnail");
        let preview = image::load_from_memory(&preview).unwrap();
        assert_eq!(preview.dimensions(), (8, 8));
        assert!(
            is_dark(preview.get_pixel(1, 1)),
            "the covered region shows in the thumbnail: {:?}",
            preview.get_pixel(1, 1)
        );
        let corner = preview.get_pixel(6, 6);
        assert!(corner[0] > 200 && corner[1] > 200, "the rest is lost");
    }

    /// Rebuilt from the redacted pixels, the thumbnail keeps its own
    /// redactions too.
    #[tokio::test]
    async fn a_rebuilt_thumbnail_keeps_its_own_redactions() {
        let mut exif = Exif::new();
        exif.set_thumbnail(Some(red_corner(8)));
        let jpeg = ExifWriter::new().write(&exif, &red_corner(32)).unwrap();
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Thumbnail]),
            jpeg,
        )
        .await;
        // The pixels' redaction misses the bottom right, which the thumbnail's
        // covers.
        cover_top_left(pixels(&mut doc)).await;
        thumbnail(&mut doc)
            .write_at(Redactions::from([(
                bbox(4.0, 4.0, 4.0, 4.0),
                ImageReplacement::Covered {
                    color: Color::BLACK,
                },
            )]))
            .await
            .unwrap();
        let out = doc.encode().unwrap();
        let preview = thumbnail_of(out.as_bytes()).expect("a thumbnail");
        let preview = image::load_from_memory(&preview).unwrap();
        assert!(is_dark(preview.get_pixel(6, 6)), "the thumbnail's own lost");
    }

    /// A redaction of the thumbnail is written into the image's EXIF.
    #[tokio::test]
    async fn a_thumbnail_redaction_lands_in_the_image() {
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Thumbnail]),
            test_util::jpeg_with_thumbnail(),
        )
        .await;
        cover_top_left(thumbnail(&mut doc)).await;
        let out = doc.encode().unwrap();
        let preview = thumbnail_of(out.as_bytes()).expect("a thumbnail");
        let painted = image::load_from_memory(&preview).unwrap();
        let corner = painted.get_pixel(0, 0);
        assert!(is_dark(corner), "thumbnail redaction lost: {corner:?}");
    }

    /// A thumbnail redacted on its own is rebuilt from the body's pixels too,
    /// so it shows the body, not what it showed before.
    #[tokio::test]
    async fn a_redacted_thumbnail_is_rebuilt_from_the_body() {
        let white = image::RgbImage::from_pixel(8, 8, image::Rgb([255, 255, 255]));
        let mut preview = Vec::new();
        image::DynamicImage::ImageRgb8(white)
            .write_to(
                &mut std::io::Cursor::new(&mut preview),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        let mut exif = Exif::new();
        exif.set_thumbnail(Some(preview));
        let jpeg = ExifWriter::new().write(&exif, &red_corner(32)).unwrap();
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Thumbnail]),
            jpeg,
        )
        .await;
        thumbnail(&mut doc)
            .write_at(Redactions::from([(
                bbox(4.0, 4.0, 4.0, 4.0),
                ImageReplacement::Covered {
                    color: Color::BLACK,
                },
            )]))
            .await
            .unwrap();
        let out = doc.encode().unwrap();
        let preview = thumbnail_of(out.as_bytes()).expect("a thumbnail");
        let preview = image::load_from_memory(&preview).unwrap();
        let body = preview.get_pixel(1, 1);
        assert!(body[0] > 150 && body[1] < 100, "not the body's: {body:?}");
        assert!(is_dark(preview.get_pixel(6, 6)), "the thumbnail's own lost");
    }

    /// An unredacted image whose kept thumbnail carried metadata of its own
    /// encodes as the decode left it: the decode already wrote the stripped
    /// thumbnail back, so the encode rewrites nothing.
    #[tokio::test]
    async fn an_unredacted_image_with_a_kept_thumbnail_is_not_rewritten() {
        let policy =
            jpeg_format().resolve(&HiddenContentPolicy::scanning([ContentClass::Thumbnail]));
        let loader = ImageDocumentLoader::new(jpeg_format().id(), ImageFormat::Jpeg);
        let content = ContentData::new(Bytes::from(thumbnailed(jpeg_with(set_gps))));
        let (doc, _) = loader.document(content, &policy).unwrap();
        let source = doc.pixels.buffer.source_bytes();
        let embedded = thumbnail_of(&source).expect("a thumbnail");
        assert_eq!(
            embedded,
            doc.thumbnail.as_ref().unwrap().buffer.source_bytes()
        );
        assert!(
            !test_util::has_gps(&embedded),
            "the thumbnail's GPS survived"
        );
        let out = doc.encode(EncodeContext::leaf(Charset::utf8())).unwrap();
        assert_eq!(out.as_bytes(), source);
        assert_eq!(out.as_bytes().as_ptr(), source.as_ptr(), "copied");
    }

    /// The thumbnail is a JPEG of its own: its metadata goes as the image's
    /// does, recorded.
    #[tokio::test]
    async fn a_kept_thumbnail_loses_its_own_metadata() {
        let jpeg = thumbnailed(jpeg_with(set_gps));
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Thumbnail]),
            jpeg,
        )
        .await;
        let out = doc.encode().unwrap();
        let preview = thumbnail_of(out.as_bytes()).expect("a thumbnail");
        assert!(
            !test_util::has_gps(&preview),
            "the thumbnail's GPS survived"
        );
        assert!(stream_ids(&mut doc).contains(&THUMBNAIL_PART_ID.to_owned()));
    }

    /// A thumbnail that does not decode cannot be surfaced: it is stripped and
    /// recorded even when kept.
    #[tokio::test]
    async fn an_undecodable_thumbnail_is_stripped_when_kept() {
        let jpeg = thumbnailed(b"\xFF\xD8 not a picture of Jane \xFF\xD9".to_vec());
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Thumbnail]),
            jpeg,
        )
        .await;
        assert_eq!(stream_ids(&mut doc), ["pixels"]);
        assert_eq!(stripped(&doc, ContentClass::Thumbnail), 1);
        let out = doc.encode().unwrap();
        assert_eq!(thumbnail_of(out.as_bytes()), None);
    }

    /// A thumbnail that opens but whose own metadata cannot be stripped is
    /// not surfaced: it is stripped and recorded, and the image decodes.
    #[tokio::test]
    async fn a_thumbnail_whose_metadata_cannot_strip_is_stripped_when_kept() {
        // Bytes between the SOI and the first segment: a decoder skips them,
        // but the container cannot be listed.
        let jpeg = bare_jpeg();
        let mut preview = jpeg[..2].to_vec();
        preview.extend_from_slice(&[0, 0]);
        preview.extend_from_slice(&jpeg[2..]);
        assert!(ImageBuffer::open(&preview, ImageFormat::Jpeg).is_ok());
        assert!(
            ImageBuffer::open(&preview, ImageFormat::Jpeg)
                .unwrap()
                .strip_metadata()
                .is_err()
        );

        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Thumbnail]),
            thumbnailed(preview),
        )
        .await;
        assert_eq!(stream_ids(&mut doc), ["pixels"]);
        assert_eq!(stripped(&doc, ContentClass::Thumbnail), 1);
        let out = doc.encode().unwrap();
        assert_eq!(thumbnail_of(out.as_bytes()), None);
    }

    /// A kept thumbnail's own metadata goes even when the image's properties
    /// are kept: it is recorded as stripped properties, while every field of
    /// the image stays.
    #[tokio::test]
    async fn a_kept_thumbnails_metadata_goes_with_the_properties_kept() {
        let jpeg = thumbnailed(jpeg_with(set_gps));
        let policy =
            HiddenContentPolicy::scanning([ContentClass::Properties, ContentClass::Thumbnail]);
        let mut doc = decode(&policy, jpeg).await;
        assert_eq!(
            stream_ids(&mut doc),
            ["pixels", EXIF_PART_ID, THUMBNAIL_PART_ID]
        );
        // The image's own fields are all kept: only the thumbnail's went.
        assert_eq!(segment(&mut doc, "Artist").data.text, "Jane Roe");
        assert!(stripped(&doc, ContentClass::Properties) > 0);
        let out = doc.encode().unwrap();
        let preview = thumbnail_of(out.as_bytes()).expect("a thumbnail");
        assert!(
            !test_util::has_gps(&preview),
            "the thumbnail's GPS survived"
        );
    }

    /// A thumbnail is a JPEG whatever its host: its stream is named so.
    #[tokio::test]
    async fn a_pngs_thumbnail_stream_is_named_as_a_jpeg() {
        let mut exif = Exif::new();
        exif.set_thumbnail(Some(bare_jpeg()));
        let png = ExifWriter::new()
            .write(&exif, &test_util::png(4, 4))
            .unwrap();
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Thumbnail]),
            png,
        )
        .await;
        assert_eq!(pixels(&mut doc).id().name, "elide.image.png");
        assert_eq!(thumbnail(&mut doc).id().name, "elide.image.jpeg");
    }

    /// A field removed with its group takes the group's other fields out of
    /// the stream too, as it does out of the image.
    #[tokio::test]
    async fn a_group_cleared_by_a_removal_leaves_the_stream() {
        let jpeg = test_util::jpeg_with_tags(
            true,
            &[
                ("Make", "Nvisy"),
                ("Model", "Lens 1"),
                ("Artist", "Jane Roe"),
            ],
        );
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Properties]),
            jpeg,
        )
        .await;
        edit_field(&mut doc, "Make", TextReplacement::Removed).await;
        edit_field(&mut doc, "GPSLatitude", TextReplacement::Removed).await;
        let ids: Vec<_> = properties(&mut doc)
            .chunks()
            .unwrap()
            .into_iter()
            .filter_map(|chunk| chunk.id)
            .collect();
        assert_eq!(ids, ["Artist"]);
        let out = doc.encode().unwrap();
        assert_eq!(test_util::text_tag(out.as_bytes(), "Model"), None);
        assert!(!test_util::has_gps(out.as_bytes()));
        assert_eq!(
            test_util::text_tag(out.as_bytes(), "Artist").as_deref(),
            Some("Jane Roe")
        );
    }

    /// A coordinate takes no replacement: it is removed whatever replaces it,
    /// and reads as removed, with the rest of its group.
    #[tokio::test]
    async fn a_replaced_coordinate_reads_as_removed() {
        let mut doc = decode(
            &HiddenContentPolicy::scanning([ContentClass::Properties]),
            test_util::jpeg_with_tags(true, &[("Artist", "Jane Roe")]),
        )
        .await;
        edit_field(
            &mut doc,
            "GPSLatitude",
            TextReplacement::Replaced("[LOCATION]".to_owned()),
        )
        .await;
        let ids: Vec<_> = properties(&mut doc)
            .chunks()
            .unwrap()
            .into_iter()
            .filter_map(|chunk| chunk.id)
            .collect();
        assert_eq!(ids, ["Artist"]);
        let out = doc.encode().unwrap();
        assert!(!test_util::has_gps(out.as_bytes()));
    }

    /// The output check refuses a field, a thumbnail, or a thumbnail's own
    /// metadata that the decode would have stripped.
    #[test]
    fn the_output_check_rejects_what_the_policy_strips() {
        let check = |keep: Keep, bytes: Vec<u8>| {
            checking(keep).validate(&ContentData::new(Bytes::from(bytes)))
        };
        let fields = Keep {
            fields: true,
            thumbnail: false,
        };
        let thumbnail = Keep {
            fields: false,
            thumbnail: true,
        };

        let gps = jpeg_with(set_gps);
        assert!(check(Keep::default(), gps.clone()).is_err());
        check(fields, gps).expect("a kept field passes");

        let preview = jpeg_with(|exif| exif.set_thumbnail(Some(bare_jpeg())));
        assert!(check(Keep::default(), preview.clone()).is_err());
        check(thumbnail, preview).expect("a kept thumbnail passes");

        let tagged = jpeg_with(|exif| exif.set_thumbnail(Some(jpeg_with(set_gps))));
        assert!(check(thumbnail, tagged).is_err());
    }
}
