//! [`Source`]: a borrowed image container plus its format, the receiver for the
//! EXIF read / strip / field-edit / transfer operations.

use elide_core::{Error, Result};
#[cfg(feature = "codec")]
use exifkit::container::blocks;
use exifkit::container::{BlockKind, retain_blocks};
use exifkit::ifd::IfdKind;
use exifkit::tag::{Category, Tag};
use exifkit::{Exif, ExifReader, ExifWriter, MakerNotePolicy};

use super::tags::{FIELD_KEYS, clear, keeps, written_tag};
use super::value::render;
use crate::modality::ImageFormat;

/// A container with metadata dropped: the remaining bytes, how many metadata
/// blocks or tags (JPEG segments, PNG chunks, EXIF and TIFF tags) were dropped,
/// and how many embedded thumbnails.
#[derive(Debug)]
pub(crate) struct Scrubbed {
    pub(crate) bytes: Vec<u8>,
    pub(crate) removed: usize,
    pub(crate) thumbnails: usize,
}

/// A borrowed image container with its format, the receiver for the metadata
/// operations.
///
/// A thin lifetime wrapper over `&[u8]` so the bytes and the format that
/// interprets them travel together, and the read/strip/transfer operations read
/// as methods on the source rather than free functions taking a loose pair.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Source<'a> {
    bytes: &'a [u8],
    format: ImageFormat,
}

impl<'a> Source<'a> {
    /// Wrap `bytes` interpreted as `format`.
    pub(crate) fn new(bytes: &'a [u8], format: ImageFormat) -> Self {
        Self { bytes, format }
    }

    /// Whether the container is a TIFF, whose EXIF is its own IFD structure
    /// rather than a block beside the pixels.
    fn is_tiff(&self) -> bool {
        self.format == ImageFormat::Tiff
    }

    /// Parse the source's EXIF, or `None` when it carries none.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`](elide_core::ErrorKind::MalformedInput) if
    /// the container cannot be read.
    fn parse(&self) -> Result<Option<Exif>> {
        match ExifReader::new().read(self.bytes) {
            Ok((exif, _)) => Ok(Some(exif)),
            Err(exifkit::Error::NoExif) => Ok(None),
            Err(error) => Err(exif_error(&error)),
        }
    }

    /// The value of every surfaced field the image carries, as `(key, value)`
    /// in [`FIELD_KEYS`] order, each rendered as the text a reader would see.
    /// Empty when the image carries no EXIF (the common case for PNG).
    pub(crate) fn values(&self) -> Result<Vec<(&'static str, String)>> {
        let Some(exif) = self.parse()? else {
            return Ok(Vec::new());
        };
        Ok(FIELD_KEYS
            .into_iter()
            .filter_map(|key| Some((key, render(key, &exif)?)))
            .collect())
    }

    /// Remove every metadata block but what a viewer needs to render the image
    /// (its orientation, colour, and pixel layout), returning the resulting
    /// container and what was removed.
    ///
    /// The whole container is scrubbed, not only its EXIF: XMP, IPTC, comments,
    /// text chunks, and appended images go too, so nothing the field table does
    /// not name can survive.
    pub(crate) fn strip(&self) -> Result<Scrubbed> {
        self.reduce(false)
    }

    /// Reduce the metadata to what [`ScanAsContent`] can stand behind: every
    /// EXIF tag a field the image surfaces reads, what the image needs to
    /// render, and the structure. Every other EXIF tag (one no surfaced field
    /// stands for, an embedded thumbnail, a maker note, a vendor tag) and every
    /// block outside EXIF is removed, since none of it can reach detection.
    /// Returns the resulting container and what was removed.
    ///
    /// [`ScanAsContent`]: elide_core::redaction::Disposition::ScanAsContent
    pub(crate) fn reduce_to_surfaced(&self) -> Result<Scrubbed> {
        self.reduce(true)
    }

    /// The reduction behind [`strip`](Self::strip) and
    /// [`reduce_to_surfaced`](Self::reduce_to_surfaced): keep only the tags
    /// [`keeps`] names, with the surfaced fields when `keep_fields`.
    fn reduce(&self, keep_fields: bool) -> Result<Scrubbed> {
        let mut exif = self.parse()?;
        let mut removed = 0;
        let mut thumbnails = 0;
        if let Some(exif) = exif.as_mut() {
            let surfaced = if keep_fields {
                surfaced(exif)
            } else {
                Vec::new()
            };
            if !self.is_tiff() {
                thumbnails = remove_other_images(exif);
            }
            removed = exif.retain(|_, entry| keeps(entry.tag(), &surfaced));
        }
        self.rewrite(exif.as_ref(), false, removed, thumbnails)
    }

    /// Write each field's new value (keyed by an EXIF field key such as
    /// `"GPSLatitude"`), a blank value removing the field, leaving all other
    /// EXIF fields intact, then scrub every metadata block outside EXIF,
    /// returning the resulting container and how many blocks outside EXIF were
    /// removed.
    ///
    /// Unlike [`strip`](Self::strip), which drops everything but the render
    /// tags, this edits only the caller's chosen keys, so a per-field
    /// redaction decision (from picked entities) maps straight to the byte edit.
    /// A field is cleared with its whole logical group (the GPS IFD for a
    /// coordinate, every time tag for a capture time, the camera and lens tags
    /// for a device), and a new value is then written back alone; a field that
    /// cannot hold text is only cleared. A field not edited goes with its group
    /// when another field of the group is: clearing the group is what makes the
    /// redaction hold. A key not present, or not one this crate maps to a tag,
    /// is skipped. The blocks outside EXIF (XMP, IPTC, comments, text chunks,
    /// and a TIFF's XMP, IPTC and Photoshop tags) cannot be addressed as
    /// fields, so they are always removed, even when nothing is edited. The
    /// maker note is dropped with any edit, as its vendor offsets cannot be
    /// kept valid.
    pub(crate) fn edit(&self, fields: &[(&str, &str)]) -> Result<Scrubbed> {
        let mut exif = self.parse()?;
        let mut removed = 0;
        if let Some(exif) = exif.as_mut() {
            for (key, _) in fields {
                clear(exif, key);
            }
            for (key, value) in fields {
                // A value the tag cannot hold (a fixed-length ID of another
                // length) is refused, and the field stays removed.
                if let Some((tag, value)) = written_tag(key, value) {
                    exif.set(tag, value).ok();
                }
            }
            removed = exif.retain(|_, entry| entry.tag().category() != Some(Category::Embedded));
        }
        let mut scrubbed = self.rewrite(exif.as_ref(), !fields.is_empty(), removed, 0)?;
        scrubbed.thumbnails = 0;
        Ok(scrubbed)
    }

    /// Write `exif`, as an operation left it, back into the container, and cut
    /// every block outside EXIF but what renders the image. `dirty` says the
    /// model changed even when nothing was counted as `removed`; with neither,
    /// and no thumbnail, the source is returned as it is.
    ///
    /// A TIFF's metadata is its IFDs, so the model is written back in place.
    /// Any other container keeps the EXIF block a reader takes, rewritten from
    /// the model, or none when the model is empty; a duplicate EXIF block is
    /// cut.
    fn rewrite(
        &self,
        exif: Option<&Exif>,
        dirty: bool,
        mut removed: usize,
        mut thumbnails: usize,
    ) -> Result<Scrubbed> {
        if self.is_tiff() {
            let bytes = match exif {
                Some(exif) if dirty || removed > 0 => write(exif, self.bytes)?,
                _ => self.bytes.to_vec(),
            };
            return Ok(Scrubbed {
                bytes,
                removed,
                thumbnails,
            });
        }
        let keep_exif = exif.is_some_and(|exif| exif.entries().next().is_some());
        let (base, cut) = retain_blocks(self.bytes, |block| {
            block.kind.is_rendering() || (block.kind == BlockKind::Exif && keep_exif)
        })
        .map_err(|error| exif_error(&error))?;
        // An emptied model's own block is counted by its tags.
        let mut emptied = exif.is_some() && !keep_exif;
        for block in &cut {
            match block.kind {
                BlockKind::JfifThumbnail | BlockKind::Jfxx => thumbnails += 1,
                BlockKind::Exif if std::mem::take(&mut emptied) => {}
                _ => removed += 1,
            }
        }
        if !dirty && removed == 0 && thumbnails == 0 {
            return Ok(Scrubbed {
                bytes: self.bytes.to_vec(),
                removed,
                thumbnails,
            });
        }
        let bytes = match exif {
            Some(exif) if keep_exif => write(exif, &base)?,
            _ => base,
        };
        Ok(Scrubbed {
            bytes,
            removed,
            thumbnails,
        })
    }

    /// Check that this container carries no metadata a decode-time strip would
    /// remove: no block outside EXIF (a duplicate EXIF block included), no embedded
    /// thumbnail, and no EXIF tag beyond what the image needs to render and,
    /// when `fields_allowed`, what its surfaced fields read. The check run on
    /// an encoded image before it is returned.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Sanitization`](elide_core::ErrorKind::Sanitization) if metadata survived, or
    /// [`ErrorKind::MalformedInput`](elide_core::ErrorKind::MalformedInput) if the container cannot be read.
    #[cfg(feature = "codec")]
    pub(crate) fn check_stripped(&self, fields_allowed: bool) -> Result<()> {
        let listed = blocks(self.bytes).map_err(|error| exif_error(&error))?;
        if let Some(block) = listed
            .iter()
            .find(|block| !block.kind.is_rendering() && block.kind != BlockKind::Exif)
        {
            return Err(survived(&format!("a {:?} block outside EXIF", block.kind)));
        }
        let Some(exif) = self.parse()? else {
            return Ok(());
        };
        if !self.is_tiff() && has_other_images(&exif) {
            return Err(survived("an embedded thumbnail"));
        }
        let surfaced = if fields_allowed {
            surfaced(&exif)
        } else {
            Vec::new()
        };
        match exif
            .entries()
            .find(|(_, entry)| !keeps(entry.tag(), &surfaced))
        {
            Some((ifd, entry)) => Err(survived(&format!("EXIF tag {} in {ifd}", entry.tag()))),
            None => Ok(()),
        }
    }

    /// Copy this source's metadata onto `dest` (freshly re-encoded pixels), so
    /// the metadata a decode kept survives a pixel edit.
    ///
    /// The source's metadata is merged into `dest`'s own: `dest` keeps its
    /// pixel layout, so a source whose layout differs from the encoder's (a
    /// tiled TIFF against the strip-based re-encode) can never point the output
    /// at the wrong pixels. A maker note, a thumbnail, and unknown IFD0 tags
    /// belong to the source file and are not carried.
    pub(crate) fn transfer(&self, dest: Vec<u8>) -> Result<Vec<u8>> {
        let Some(source) = self.parse()? else {
            return Ok(dest);
        };
        let mut target = Source::new(&dest, self.format)
            .parse()?
            .unwrap_or_else(Exif::new);
        if target.merge(&source, |_, _| true) == 0 {
            return Ok(dest);
        }
        write(&target, &dest)
    }
}

/// The fields `exif` surfaces.
fn surfaced(exif: &Exif) -> Vec<&'static str> {
    FIELD_KEYS
        .into_iter()
        .filter(|key| render(key, exif).is_some())
        .collect()
}

/// Whether `ifd` holds an image other than the main one: the IFD1 thumbnail,
/// a later image of the IFD0 chain, or a SubIFD. In a JPEG or PNG every one is
/// a preview of the unredacted pixels.
fn is_other_image(ifd: IfdKind) -> bool {
    matches!(
        ifd,
        IfdKind::Thumbnail | IfdKind::Chain(_) | IfdKind::SubIfd(_)
    )
}

/// Whether `exif` embeds an image other than the main one.
#[cfg(feature = "codec")]
fn has_other_images(exif: &Exif) -> bool {
    exif.thumbnail().is_some() || exif.ifds().iter().any(|ifd| is_other_image(ifd.kind()))
}

/// Remove every image `exif` embeds besides the main one, returning how many
/// there were. The writer zeroes their data, extracted or not.
fn remove_other_images(exif: &mut Exif) -> usize {
    let had_thumbnail = exif.thumbnail().is_some()
        || exif.ifd(IfdKind::Thumbnail).is_some_and(|ifd| {
            ifd.entry(Tag::JPEG_INTERCHANGE_FORMAT).is_some()
                || ifd.entry(Tag::STRIP_OFFSETS).is_some()
        });
    exif.set_thumbnail(None);
    let others: Vec<IfdKind> = exif
        .ifds()
        .iter()
        .map(|ifd| ifd.kind())
        .filter(|&kind| is_other_image(kind) && kind != IfdKind::Thumbnail)
        .collect();
    exif.remove_ifd(IfdKind::Thumbnail);
    for kind in &others {
        exif.remove_ifd(*kind);
    }
    usize::from(had_thumbnail) + others.len()
}

/// Write `exif` into `container`, keeping nothing of its old EXIF block the
/// model does not hold: bytes no tag references (data an earlier tool unlinked
/// but left behind) are zeroed, and so is the maker note, whose vendor offsets
/// reach data the model cannot see.
fn write(exif: &Exif, container: &[u8]) -> Result<Vec<u8>> {
    ExifWriter::new()
        .preserve_unreferenced(false)
        .maker_note(MakerNotePolicy::Drop)
        .write(exif, container)
        .map_err(|error| exif_error(&error))
}

/// The error for an EXIF read or write `error`: a capability error for what
/// the backend does not support, malformed input for everything else.
fn exif_error(error: &exifkit::Error) -> Error {
    match error {
        exifkit::Error::Unsupported { .. } => {
            Error::capability_unavailable(format!("image metadata: {error}"))
        }
        _ => Error::malformed(format!("image metadata: {error}")),
    }
}

/// The error for metadata, named by `what`, that survived into an encoded
/// image.
#[cfg(feature = "codec")]
fn survived(what: &str) -> Error {
    Error::sanitization(format!("encoded image still carries metadata: {what}"))
}

#[cfg(all(test, feature = "jpeg"))]
mod tests {
    use exifkit::ifd::Entry;
    use exifkit::value::{EncodedText, Rational, Value};

    use super::*;
    use crate::exif::testing::{bare_jpeg, contains, jpeg_with};

    fn source(bytes: &[u8]) -> Source<'_> {
        Source::new(bytes, ImageFormat::Jpeg)
    }

    /// The EXIF `bytes` carry, read straight from exifkit so no tag the field
    /// table omits can hide.
    fn exif(bytes: &[u8]) -> Option<Exif> {
        source(bytes).parse().expect("parse")
    }

    fn carries(bytes: &[u8], tag: Tag) -> bool {
        exif(bytes).is_some_and(|exif| exif.entry(tag).is_some())
    }

    /// The surfaced field keys `bytes` carries.
    fn keys(bytes: &[u8]) -> Vec<&'static str> {
        source(bytes)
            .values()
            .expect("read")
            .into_iter()
            .map(|(key, _)| key)
            .collect()
    }

    fn degrees(d: u32, m: u32) -> [Rational; 3] {
        [
            Rational::new(d, 1),
            Rational::new(m, 1),
            Rational::new(0, 1),
        ]
    }

    fn set(exif: &mut Exif, tag: Tag, value: &str) {
        exif.set(tag, value).expect("set");
    }

    /// A JPEG segment: marker, big-endian length (payload + 2), payload.
    fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0xFF, marker];
        out.extend_from_slice(&u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    /// `jpeg` with `segment` inserted right after its SOI.
    fn with_segment(jpeg: &[u8], segment: &[u8]) -> Vec<u8> {
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(segment);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn a_tag_no_surfaced_field_reads_is_stripped() {
        let bytes = jpeg_with(|exif| {
            exif.set(Tag::GPS_LATITUDE, degrees(51, 0)).unwrap();
            set(exif, Tag::GPS_LATITUDE_REF, "N");
            exif.set(Tag::GPS_DEST_LATITUDE, degrees(52, 0)).unwrap();
            set(exif, Tag::MAKE, "Nvisy");
            set(exif, Tag::LENS_SERIAL_NUMBER, "LS-7");
            set(exif, Tag::DATE_TIME_ORIGINAL, "2024:01:02 03:04:05");
            set(exif, Tag::DATE_TIME_DIGITIZED, "2024:01:02 03:04:05");
            set(exif, Tag::DATE_TIME, "2024:01:02 03:04:05");
        });
        let reduced = source(&bytes).reduce_to_surfaced().expect("reduce");
        let has = |tag| carries(&reduced.bytes, tag);
        // What a surfaced field reads stays, its hemisphere included.
        assert!(has(Tag::GPS_LATITUDE));
        assert!(has(Tag::GPS_LATITUDE_REF));
        assert!(has(Tag::MAKE));
        assert!(has(Tag::DATE_TIME_ORIGINAL));
        // The rest of each group is never read, so it goes.
        assert!(!has(Tag::GPS_DEST_LATITUDE));
        assert!(!has(Tag::LENS_SERIAL_NUMBER));
        assert!(!has(Tag::DATE_TIME_DIGITIZED));
        assert!(!has(Tag::DATE_TIME));
        assert_eq!(reduced.removed, 4);
    }

    #[test]
    fn values_surface_identity_time_and_free_text_fields() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::MAKE, "Nvisy");
            set(exif, Tag::BODY_SERIAL_NUMBER, "SN-42");
            set(exif, Tag::DATE_TIME_ORIGINAL, "2024:01:02 03:04:05");
            set(exif, Tag::ARTIST, "Jane Roe");
            set(exif, Tag::IMAGE_DESCRIPTION, "Jane at the clinic");
        });
        let values = source(&bytes).values().expect("read");
        let value = |key| {
            values
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.as_str())
                .unwrap_or_default()
        };
        assert_eq!(value("Make"), "Nvisy");
        assert_eq!(value("SerialNumber"), "SN-42");
        assert_eq!(value("DateTimeOriginal"), "2024:01:02 03:04:05");
        assert_eq!(value("Artist"), "Jane Roe");
        assert_eq!(value("ImageDescription"), "Jane at the clinic");
    }

    #[test]
    fn values_are_empty_without_exif() {
        assert!(keys(&bare_jpeg()).is_empty());
    }

    #[test]
    fn surfaced_values_read_as_text() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::ARTIST, "Jane Roe");
            exif.set(Tag::GPS_LATITUDE, degrees(51, 30)).unwrap();
            set(exif, Tag::GPS_LATITUDE_REF, "N");
            exif.set(Tag::USER_COMMENT, EncodedText::new("meet at noon"))
                .unwrap();
        });
        let values = source(&bytes).values().expect("read");
        assert!(values.contains(&("GPSLatitude", "51.500000 N".to_owned())));
        assert!(values.contains(&("Artist", "Jane Roe".to_owned())));
        assert!(values.contains(&("UserComment", "meet at noon".to_owned())));
    }

    /// A second string after a NUL is surfaced too, so a reduction keeping the
    /// field keeps nothing detection did not see.
    #[test]
    fn a_second_string_in_a_value_is_surfaced() {
        let bytes = jpeg_with(|exif| {
            exif.insert(Entry::new(
                Tag::ARTIST,
                Value::Ascii(b"Jane Roe\0Ann Lee\0".to_vec()),
            ))
            .unwrap();
        });
        let values = source(&bytes).values().expect("read");
        assert_eq!(values, [("Artist", "Jane Roe\nAnn Lee".to_owned())]);
    }

    #[test]
    fn strip_clears_every_field_but_keeps_the_orientation() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::MAKE, "Nvisy");
            set(exif, Tag::ARTIST, "Jane Roe");
            exif.set(Tag::GPS_LATITUDE, degrees(51, 0)).unwrap();
            exif.set(Tag::ORIENTATION, 6u16).unwrap();
        });
        let stripped = source(&bytes).strip().expect("strip");
        assert!(
            keys(&stripped.bytes).is_empty(),
            "left: {:?}",
            keys(&stripped.bytes)
        );
        assert!(carries(&stripped.bytes, Tag::ORIENTATION));
        assert!(!contains(&stripped.bytes, b"Jane Roe"));
        assert!(!contains(&stripped.bytes, b"Nvisy"));
        assert_eq!(stripped.removed, 3);
    }

    /// An image with nothing but render metadata is left as it is.
    #[test]
    fn strip_on_a_bare_image_is_a_successful_no_op() {
        let bytes = bare_jpeg();
        let stripped = source(&bytes).strip().expect("strip a bare image");
        assert_eq!(stripped.bytes, bytes);
        assert_eq!((stripped.removed, stripped.thumbnails), (0, 0));
    }

    /// The same bare-image strip on PNG.
    #[cfg(feature = "png")]
    #[test]
    fn strip_on_a_bare_png_is_a_successful_no_op() {
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 2, image::Rgb([1, 2, 3])))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("encode png");
        let png = Source::new(&bytes, ImageFormat::Png);
        let stripped = png.strip().expect("strip a bare png");
        assert_eq!(stripped.bytes, bytes);
        assert!(png.values().expect("read").is_empty());
    }

    /// An APP1 holding a bare TIFF header, with no `Exif\0\0`, is read as
    /// EXIF, so a strip removes its tags like any other block's.
    #[test]
    fn strip_reads_a_bare_tiff_app1() {
        // II*, IFD0 at 8 with one entry: Artist (0x013B) ASCII "Jane", inline.
        let tiff = b"II*\0\x08\0\0\0\x01\0\x3B\x01\x02\0\x04\0\0\0Jane\0\0\0\0";
        let bytes = with_segment(&bare_jpeg(), &segment(0xE1, tiff));
        let stripped = source(&bytes).strip().expect("strip");
        assert_eq!(stripped.removed, 1);
        assert!(!contains(&stripped.bytes, b"Jane"));
    }

    /// A duplicate EXIF block, which no field surfaces, is cut, as are the
    /// bytes after the image's end.
    #[test]
    fn strip_cuts_a_second_exif_block_and_a_trailer() {
        let second = jpeg_with(|exif| set(exif, Tag::ARTIST, "Ann Lee"));
        let start = second.windows(6).position(|w| w == b"Exif\0\0").unwrap() - 4;
        let length = usize::from(u16::from_be_bytes([second[start + 2], second[start + 3]]));
        let mut bytes = with_segment(
            &jpeg_with(|exif| set(exif, Tag::ARTIST, "Jane Roe")),
            &second[start..start + 2 + length],
        );
        bytes.extend_from_slice(b"appended preview of Jane");
        assert!(contains(&bytes, b"Ann Lee"));

        let stripped = source(&bytes).strip().expect("strip");
        assert!(!contains(&stripped.bytes, b"Ann Lee"));
        assert!(!contains(&stripped.bytes, b"Jane"));
        // The first block in the file is the one read and kept.
        let reduced = source(&bytes).reduce_to_surfaced().expect("reduce");
        assert!(!contains(&reduced.bytes, b"Jane Roe"));
        assert!(!contains(&reduced.bytes, b"appended preview"));
        let values = source(&reduced.bytes).values().expect("values");
        assert_eq!(values, [("Artist", "Ann Lee".to_owned())]);
    }

    /// An image appended after the primary image's end, as a multi-picture
    /// JPEG stores its previews, goes with its own EXIF, and the output check
    /// refuses a file that still carries one.
    #[cfg(feature = "codec")]
    #[test]
    fn strip_cuts_an_appended_image_with_gps() {
        let mut bytes = bare_jpeg();
        bytes.extend(jpeg_with(|exif| {
            exif.set(Tag::GPS_LATITUDE, degrees(51, 0)).unwrap();
            set(exif, Tag::GPS_LATITUDE_REF, "N");
        }));
        assert!(source(&bytes).check_stripped(false).is_err());

        let stripped = source(&bytes).strip().expect("strip");
        assert_eq!(stripped.bytes, bare_jpeg());
        source(&stripped.bytes)
            .check_stripped(false)
            .expect("a stripped image passes");
    }

    #[test]
    fn transfer_carries_metadata_onto_fresh_bytes() {
        let with_exif = jpeg_with(|exif| set(exif, Tag::MAKE, "Nvisy"));
        let merged = source(&with_exif).transfer(bare_jpeg()).expect("transfer");
        assert_eq!(keys(&merged), ["Make"]);
    }

    #[test]
    fn removing_a_free_text_key_clears_only_that_tag() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::ARTIST, "Jane Roe");
            set(exif, Tag::MAKE, "Nvisy");
        });
        let edited = source(&bytes).edit(&[("Artist", "")]).expect("edit").bytes;
        assert_eq!(keys(&edited), ["Make"]);
        assert!(!contains(&edited, b"Jane Roe"));
    }

    #[test]
    fn overwriting_a_text_key_writes_the_new_value() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::ARTIST, "Jane Roe");
            set(exif, Tag::MAKE, "Nvisy");
        });
        let edited = source(&bytes)
            .edit(&[("Artist", "[REDACTED]")])
            .expect("edit")
            .bytes;
        let values = source(&edited).values().expect("values");
        assert!(values.contains(&("Artist", "[REDACTED]".to_owned())));
        assert!(values.contains(&("Make", "Nvisy".to_owned())));
        assert!(!contains(&edited, b"Jane Roe"));
    }

    /// A fixed-length ID cannot hold another length, so the field is removed.
    #[test]
    fn a_value_the_tag_cannot_hold_removes_the_field() {
        let bytes = jpeg_with(|exif| {
            set(
                exif,
                Tag::IMAGE_UNIQUE_ID,
                "0123456789abcdef0123456789abcdef",
            );
        });
        let edited = source(&bytes)
            .edit(&[("ImageUniqueID", "[ID]")])
            .expect("edit")
            .bytes;
        assert!(!contains(&edited, b"0123456789abcdef"));
    }

    #[test]
    fn overwriting_a_coordinate_removes_it() {
        let bytes = jpeg_with(|exif| {
            exif.set(Tag::GPS_LATITUDE, degrees(51, 0)).unwrap();
            set(exif, Tag::GPS_LATITUDE_REF, "N");
        });
        let edited = source(&bytes)
            .edit(&[("GPSLatitude", "[REDACTED]")])
            .expect("edit")
            .bytes;
        assert!(keys(&edited).is_empty());
    }

    /// Picking the surfaced `GPSLatitude` field removes the WHOLE GPS IFD, not
    /// just the latitude value: the hemisphere refs, altitude, GPS timestamp,
    /// and direction must all be gone, or a "geolocation" redaction still ships
    /// location-adjacent data.
    #[test]
    fn removing_a_gps_key_clears_the_whole_gps_ifd() {
        let bytes = jpeg_with(|exif| {
            exif.set(Tag::GPS_LATITUDE, degrees(51, 0)).unwrap();
            set(exif, Tag::GPS_LATITUDE_REF, "N");
            exif.set(Tag::GPS_LONGITUDE, degrees(0, 7)).unwrap();
            set(exif, Tag::GPS_LONGITUDE_REF, "W");
            exif.set(Tag::GPS_ALTITUDE, Rational::new(100, 1)).unwrap();
            set(exif, Tag::GPS_DATE_STAMP, "2024:01:02");
            set(exif, Tag::MAKE, "Nvisy");
        });
        let edited = source(&bytes)
            .edit(&[("GPSLatitude", "")])
            .expect("edit")
            .bytes;
        let exif = exif(&edited).expect("exif");
        assert!(exif.ifd(IfdKind::Gps).is_none(), "the GPS IFD survived");
        assert!(exif.entry(Tag::MAKE).is_some());
        assert!(!contains(&edited, b"2024:01:02"));
    }

    /// Picking a capture time removes every time tag, and picking a device
    /// field every device tag.
    #[test]
    fn removing_a_grouped_key_clears_its_category() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::DATE_TIME_ORIGINAL, "2024:01:02 03:04:05");
            set(exif, Tag::OFFSET_TIME_ORIGINAL, "+09:00");
            set(exif, Tag::MAKE, "Nvisy");
            set(exif, Tag::LENS_SERIAL_NUMBER, "LS-7");
            set(exif, Tag::ARTIST, "Jane Roe");
        });
        let edited = source(&bytes)
            .edit(&[("DateTimeOriginal", ""), ("Make", "")])
            .expect("edit")
            .bytes;
        let exif = exif(&edited).expect("exif");
        for tag in [
            Tag::DATE_TIME_ORIGINAL,
            Tag::OFFSET_TIME_ORIGINAL,
            Tag::MAKE,
            Tag::LENS_SERIAL_NUMBER,
        ] {
            assert!(exif.entry(tag).is_none(), "{tag} survived");
        }
        assert!(exif.entry(Tag::ARTIST).is_some());
    }

    /// Under `ScanAsContent` only what a surfaced field reads stays: a maker
    /// note and a tag no field surfaces go, and the output check holds the
    /// reduced image to the same allowlist.
    #[cfg(feature = "codec")]
    #[test]
    fn scan_as_content_keeps_only_what_a_field_surfaces() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::ARTIST, "Jane Roe");
            exif.insert(Entry::new(
                Tag::MAKER_NOTE,
                Value::Undefined(b"body serial 1234".to_vec()),
            ))
            .unwrap();
            exif.set(Tag::EXPOSURE_TIME, Rational::new(1, 100)).unwrap();
        });
        assert!(source(&bytes).check_stripped(true).is_err());

        let reduced = source(&bytes).reduce_to_surfaced().expect("reduce");
        assert_eq!(reduced.removed, 2);
        assert_eq!(keys(&reduced.bytes), ["Artist"]);
        assert!(!carries(&reduced.bytes, Tag::MAKER_NOTE));
        assert!(!contains(&reduced.bytes, b"body serial 1234"));
        source(&reduced.bytes)
            .check_stripped(true)
            .expect("a reduced image passes");
        assert!(source(&reduced.bytes).check_stripped(false).is_err());
    }

    /// An embedded thumbnail is a preview of the unredacted pixels:
    /// `ScanAsContent` strips it, counted as a thumbnail rather than as tags.
    #[test]
    fn scan_as_content_strips_an_embedded_thumbnail() {
        let preview = b"\xFF\xD8 preview of Jane \xFF\xD9".to_vec();
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::ARTIST, "Jane Roe");
            exif.set_thumbnail(Some(preview));
        });
        assert!(contains(&bytes, b"preview of Jane"));

        let reduced = source(&bytes).reduce_to_surfaced().expect("reduce");
        assert_eq!((reduced.thumbnails, reduced.removed), (1, 0));
        assert!(!contains(&reduced.bytes, b"preview of Jane"));
        assert_eq!(keys(&reduced.bytes), ["Artist"]);
    }

    /// A JFIF thumbnail is a preview too: the strip cuts it and keeps the JFIF
    /// header the image renders with.
    #[test]
    fn strip_cuts_a_jfif_thumbnail() {
        let mut jfif = b"JFIF\0\x01\x02\0\0\x01\0\x01".to_vec();
        jfif.extend_from_slice(&[2, 1]);
        jfif.extend_from_slice(b"JANE!!");
        let bytes = with_segment(&bare_jpeg(), &segment(0xE0, &jfif));
        let stripped = source(&bytes).strip().expect("strip");
        assert_eq!(stripped.thumbnails, 1);
        assert!(!contains(&stripped.bytes, b"JANE!!"));
        assert!(contains(&stripped.bytes, b"JFIF\0"));
    }
}
