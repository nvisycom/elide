//! [`Source`]: a borrowed image container, the receiver for EXIF operations.

use bytes::Bytes;
use elide_core::{Error, Result};
use exifkit::container::{BlockKind, retain_blocks};
use exifkit::diagnostic::Diagnostics;
use exifkit::ifd::{Ifd, IfdKind};
use exifkit::tag::TagOf;
use exifkit::{Error as ExifError, Exif, ExifReader, ExifWriter, MakerNotePolicy};

use super::tags::{Field, keeps};
use super::value::surfaced;
use crate::StrippedMetadata;
use crate::modality::ImageFormat;

/// A container with metadata dropped: its bytes, `None` when nothing changed,
/// and what went.
#[derive(Debug)]
pub(crate) struct Scrubbed {
    pub(crate) bytes: Option<Vec<u8>>,
    pub(crate) removed: StrippedMetadata,
}

/// A borrowed image container with its format.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Source<'a> {
    bytes: &'a [u8],
    format: ImageFormat,
    /// Whether the EXIF is the container itself (a TIFF's IFDs) rather than a
    /// block beside the pixels: it is written in place, an unreadable one is a
    /// malformed file, and its IFD1 is a page of its own, never a surfaced
    /// thumbnail.
    container: bool,
}

/// What reading a source's EXIF found.
enum Read {
    Absent,
    /// An EXIF block outside a TIFF that cannot be parsed.
    Unreadable,
    Parsed(Exif, Diagnostics),
}

impl<'a> Source<'a> {
    /// Wrap `bytes` interpreted as `format`.
    pub(crate) fn new(bytes: &'a [u8], format: ImageFormat) -> Self {
        Self {
            bytes,
            format,
            container: format == ImageFormat::Tiff,
        }
    }

    /// Read the source's EXIF.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if a TIFF's IFDs cannot be read.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    fn read(&self) -> Result<Read> {
        match ExifReader::new().read(self.bytes) {
            Ok((exif, diagnostics)) => Ok(Read::Parsed(exif, diagnostics)),
            Err(ExifError::NoExif) => Ok(Read::Absent),
            Err(error) if self.container => Err(exif_error(&error)),
            Err(_) => Ok(Read::Unreadable),
        }
    }

    /// Parse the source's EXIF, or `None` when it carries none that can be
    /// read. An unreadable EXIF block surfaces nothing, so it goes with every
    /// other block a reduction does not keep.
    fn parse(&self) -> Result<Option<(Exif, Diagnostics)>> {
        Ok(match self.read()? {
            Read::Parsed(exif, diagnostics) => Some((exif, diagnostics)),
            Read::Absent | Read::Unreadable => None,
        })
    }

    /// Reduce the metadata to what renders the image, the structure, the EXIF
    /// tags the surfaced fields read when `fields`, and the IFD1 thumbnail
    /// `thumbnail` keeps, returning the result and the EXIF model it holds.
    ///
    /// - Every other EXIF tag (a maker note, a vendor tag, one no surfaced
    ///   field reads), every other preview, and every block outside EXIF (XMP,
    ///   IPTC, comments, text chunks, appended images) goes.
    /// - `thumbnail` is given the IFD1 thumbnail, outside a TIFF, and returns
    ///   what to keep in its place, or `None` to remove it.
    pub(crate) fn reduce(
        &self,
        fields: bool,
        thumbnail: impl FnOnce(&[u8]) -> Option<Vec<u8>>,
    ) -> Result<(Scrubbed, Option<Exif>)> {
        let Some((mut exif, diagnostics)) = self.parse()? else {
            let (bytes, removed) = self.rewrite(None, false)?;
            return Ok((Scrubbed { bytes, removed }, None));
        };
        let surfaced = kept_fields(&exif, fields);
        let mut previews = exif.remove_previews();
        // Every entry the model loses is a removed property, the previews'
        // own and their data references among them, but none a kept
        // thumbnail takes back with its IFD.
        let mut removed = previews.entry_count();
        let mut thumbnails = previews.image_count();
        let mut replaced = false;
        if !self.container
            && let Some(jpeg) = previews.thumbnail.take()
        {
            match thumbnail(&jpeg) {
                Some(kept) => {
                    let ifd1 = previews
                        .ifds
                        .iter()
                        .position(|ifd| ifd.kind() == IfdKind::Thumbnail)
                        .map(|at| previews.ifds.remove(at));
                    removed -= ifd1.as_ref().map_or(0, entry_count);
                    thumbnails -= 1;
                    replaced = kept != jpeg;
                    // The IFD's tags are held below to what lays it out.
                    restore_thumbnail(&mut exif, ifd1, kept);
                }
                None => previews.thumbnail = Some(jpeg),
            }
        }
        removed += exif.retain(|ifd, entry| keeps(ifd, entry.tag(), &surfaced));
        // What the writer leaves out (a repeated tag's later entries among
        // it) surfaces nothing.
        removed += exif.remove_unwritable();
        let changed = removed > 0
            || replaced
            || !previews.is_empty()
            || diagnostics.unreferenced() != Some(0);
        let (bytes, cut) = self.rewrite(Some(&exif), changed)?;
        let removed = StrippedMetadata {
            properties: removed + cut.properties,
            thumbnails: thumbnails + cut.thumbnails,
        };
        Ok((Scrubbed { bytes, removed }, Some(exif)))
    }

    /// The source's metadata with `edits` applied (as `edit` does) and `thumbnail`
    /// as its IFD1 thumbnail, written onto `pixels` (freshly re-encoded) or,
    /// without them, back into the source. `None` when that is the source as
    /// it is.
    ///
    /// Onto fresh pixels the metadata is merged into theirs, so they keep
    /// their own layout; the source's thumbnail, a preview of the pixels
    /// before the edit, is not carried, `thumbnail` is.
    pub(crate) fn write(
        &self,
        edits: &[(Field, Option<String>)],
        thumbnail: Option<&[u8]>,
        pixels: Option<Bytes>,
    ) -> Result<Option<Bytes>> {
        if pixels.is_none() && edits.is_empty() && thumbnail.is_none() {
            return Ok(None);
        }
        let Some((mut exif, _)) = self.parse()? else {
            return Ok(pixels);
        };
        let edited = edit(&mut exif, edits, thumbnail);
        match pixels {
            Some(pixels) => self.transfer(&exif, pixels, thumbnail).map(Some),
            None if edited => Ok(self.rewrite(Some(&exif), true)?.0.map(Bytes::from)),
            None => Ok(None),
        }
    }

    /// Merge `exif` into the metadata of `dest`, freshly re-encoded pixels of
    /// this source, with `thumbnail` and its IFD as the IFD1 thumbnail. A
    /// maker note and unknown IFD0 tags belong to the source file and are not
    /// carried.
    fn transfer(&self, exif: &Exif, dest: Bytes, thumbnail: Option<&[u8]>) -> Result<Bytes> {
        let mut target = Source::new(&dest, self.format)
            .parse()?
            .map_or_else(Exif::new, |(exif, _)| exif);
        let mut copied = target.merge(exif, |_, _| true);
        if let Some(jpeg) = thumbnail {
            let ifd1 = exif.ifd(IfdKind::Thumbnail).cloned();
            restore_thumbnail(&mut target, ifd1, jpeg.to_vec());
            copied += 1;
        }
        if copied == 0 {
            return Ok(dest);
        }
        write(&target, &dest).map(Bytes::from)
    }

    /// Write `exif`, as an operation left it, back into the container, and cut
    /// every block outside EXIF but what renders the image, returning the
    /// result and what the cut blocks counted. `changed` says the model, or
    /// the block it was read from, differs from what a write gives; with that
    /// false and no block cut, the result is `None`, the source as it is.
    ///
    /// A TIFF's metadata is its IFDs, so the model is written back in place.
    /// Any other container keeps the EXIF block a reader takes, rewritten from
    /// the model, or none when the model holds neither a tag nor a thumbnail.
    fn rewrite(
        &self,
        exif: Option<&Exif>,
        changed: bool,
    ) -> Result<(Option<Vec<u8>>, StrippedMetadata)> {
        let none = StrippedMetadata::default();
        if self.container {
            return match exif {
                Some(exif) if changed => Ok((Some(write(exif, self.bytes)?), none)),
                _ => Ok((None, none)),
            };
        }
        let keep_exif =
            exif.is_some_and(|exif| exif.entries().next().is_some() || exif.thumbnail().is_some());
        let (base, cut) = retain_blocks(self.bytes, |block| {
            block.kind.is_rendering() || (block.kind == BlockKind::Exif && keep_exif)
        })
        .map_err(|error| exif_error(&error))?;
        let thumbnails = cut
            .iter()
            .filter(|block| matches!(block.kind, BlockKind::JfifThumbnail | BlockKind::Jfxx))
            .count();
        // The model's own block, emptied, is counted by its tags; a duplicate
        // EXIF block, like any other block, by itself. While the model is
        // kept, its block is, so every EXIF block cut is a duplicate.
        let emptied =
            !keep_exif && exif.is_some() && cut.iter().any(|block| block.kind == BlockKind::Exif);
        let counts = StrippedMetadata {
            properties: cut.len() - thumbnails - usize::from(emptied),
            thumbnails,
        };
        if !changed && cut.is_empty() {
            return Ok((None, counts));
        }
        let bytes = match exif {
            Some(exif) if keep_exif => write(exif, &base)?,
            _ => base,
        };
        Ok((Some(bytes), counts))
    }

    /// Every surfaced field the image carries, with its value rendered as the
    /// text a reader would see.
    #[cfg(all(test, feature = "jpeg"))]
    fn values(&self) -> Result<Vec<(Field, String)>> {
        let Some((exif, _)) = self.parse()? else {
            return Ok(Vec::new());
        };
        Ok(Field::ALL
            .into_iter()
            .filter_map(|field| Some((field, field.render(&exif)?)))
            .collect())
    }

    /// The IFD1 JPEG thumbnail, if the image carries one.
    #[cfg(all(test, feature = "codec", feature = "jpeg"))]
    pub(crate) fn thumbnail(&self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .parse()?
            .and_then(|(exif, _)| exif.thumbnail().map(<[u8]>::to_vec)))
    }
}

#[cfg(all(feature = "codec", feature = "_internal"))]
impl Source<'_> {
    /// Check that this container carries no metadata a decode-time reduction
    /// keeping `keep` would remove, the check run on an encoded image.
    ///
    /// - No block outside EXIF (a duplicate EXIF block included), no EXIF
    ///   byte no tag references, and no entry the writer leaves out (a
    ///   repeated tag among them).
    /// - No EXIF tag beyond what renders the image and, with `keep.fields`,
    ///   what the surfaced fields read, where they read them.
    /// - No preview ([`Exif::has_previews`]) but, with `keep.thumbnail`, the
    ///   IFD1 thumbnail, which must carry no metadata of its own.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Sanitization`] if metadata survived, or
    /// [`ErrorKind::MalformedInput`] if the container cannot be read.
    ///
    /// [`ErrorKind::Sanitization`]: elide_core::ErrorKind::Sanitization
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn check_stripped(&self, keep: super::Keep) -> Result<()> {
        use exifkit::container::blocks;
        use exifkit::ifd::Owner;

        let listed = blocks(self.bytes).map_err(|error| exif_error(&error))?;
        if let Some(block) = listed
            .iter()
            .find(|block| !block.kind.is_rendering() && block.kind != BlockKind::Exif)
        {
            return Err(survived(&format!("a {:?} block outside EXIF", block.kind)));
        }
        let (mut exif, diagnostics) = match self.read()? {
            Read::Absent => return Ok(()),
            Read::Unreadable => return Err(survived("an unreadable EXIF block")),
            Read::Parsed(exif, diagnostics) => (exif, diagnostics),
        };
        if diagnostics.unreferenced() != Some(0) {
            return Err(survived("EXIF data no tag references"));
        }
        if exif.has_unwritable() {
            return Err(survived("an EXIF entry the writer leaves out"));
        }
        let surfaced = kept_fields(&exif, keep.fields);
        if let Some((ifd, entry)) = exif
            .entries()
            .find(|(ifd, entry)| !keeps(*ifd, entry.tag(), &surfaced))
        {
            return Err(survived(&format!("EXIF tag {} in {ifd}", entry.tag())));
        }
        if keep.thumbnail
            && !self.container
            && let Some(jpeg) = exif.thumbnail()
        {
            Source::new(jpeg, ImageFormat::Jpeg).check_stripped(super::Keep::default())?;
            // What is left once the kept thumbnail goes must be no preview.
            exif.remove_image(Owner::Thumbnail)
                .map_err(|error| exif_error(&error))?;
        }
        if exif.has_previews() {
            return Err(survived("an embedded image"));
        }
        Ok(())
    }
}

/// Apply `edits` to `exif`, and `thumbnail` as its IFD1 thumbnail, returning
/// whether anything changed.
///
/// - A field is cleared with its whole group ([`Field::clear`]), then its new
///   text is written back alone; one given none stays removed.
/// - A field `exif` does not carry is skipped: it neither clears a group nor
///   is written.
fn edit(exif: &mut Exif, edits: &[(Field, Option<String>)], thumbnail: Option<&[u8]>) -> bool {
    let edits: Vec<_> = edits
        .iter()
        .filter(|(field, _)| field.reads().any(|tag| exif.copies(tag).next().is_some()))
        .collect();
    for (field, _) in &edits {
        field.clear(exif);
    }
    for (field, value) in &edits {
        if let Some(value) = value {
            exif.set(TagOf::<String>::new(field.tag()), value.as_str())
                .ok();
        }
    }
    if let Some(jpeg) = thumbnail {
        exif.set_thumbnail(Some(jpeg.to_vec()));
    }
    !edits.is_empty() || thumbnail.is_some()
}

/// The fields `exif` surfaces when `fields` are kept, else none.
fn kept_fields(exif: &Exif, fields: bool) -> Vec<Field> {
    if fields {
        surfaced(exif).collect()
    } else {
        Vec::new()
    }
}

/// Put the IFD1 thumbnail `jpeg` into `exif`, with `ifd1`, the IFD that lays
/// it out, when there is one.
fn restore_thumbnail(exif: &mut Exif, ifd1: Option<Ifd>, jpeg: Vec<u8>) {
    if let Some(ifd1) = ifd1 {
        exif.insert_ifd(ifd1);
    }
    exif.set_thumbnail(Some(jpeg));
}

/// How many entries `ifd` holds, a repeated tag's later ones among them.
fn entry_count(ifd: &Ifd) -> usize {
    ifd.entries().len() + ifd.duplicates().len()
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

/// The error for an EXIF read or write `error`: a capability error for what the
/// backend does not support, malformed input for everything else.
fn exif_error(error: &ExifError) -> Error {
    match error {
        ExifError::Unsupported { .. } => {
            Error::capability_unavailable(format!("image metadata: {error}"))
        }
        _ => Error::malformed(format!("image metadata: {error}")),
    }
}

/// The error for metadata, named by `what`, that survived into an encoded
/// image.
#[cfg(all(feature = "codec", feature = "_internal"))]
fn survived(what: &str) -> Error {
    Error::sanitization(format!("encoded image still carries metadata: {what}"))
}

#[cfg(all(test, feature = "jpeg"))]
mod tests {
    #[cfg(any(feature = "png", feature = "tiff"))]
    use std::io::Cursor;

    use exifkit::ifd::{Entry, Owner};
    use exifkit::tag::{self, Orientation, Tag, TagOf};
    use exifkit::value::{EncodedText, Rational, Value};

    use super::*;
    #[cfg(all(feature = "codec", feature = "_internal"))]
    use crate::exif::Keep;
    use crate::exif::testing::{bare_jpeg, contains, jpeg_with, set_gps, with_unreferenced};

    /// An output check keeping the surfaced fields.
    #[cfg(all(feature = "codec", feature = "_internal"))]
    const FIELDS: Keep = Keep {
        fields: true,
        thumbnail: false,
    };

    fn source(bytes: &[u8]) -> Source<'_> {
        Source::new(bytes, ImageFormat::Jpeg)
    }

    /// What a reduction left: the container and what went.
    struct Out {
        bytes: Vec<u8>,
        removed: usize,
        thumbnails: usize,
    }

    /// `source` reduced, keeping the surfaced fields when `fields` and the
    /// thumbnail as it is when `thumbnail`.
    fn scrub(source: Source<'_>, fields: bool, thumbnail: bool) -> Out {
        let (scrubbed, _) = source
            .reduce(fields, |jpeg| thumbnail.then(|| jpeg.to_vec()))
            .expect("reduce");
        Out {
            bytes: scrubbed.bytes.unwrap_or_else(|| source.bytes.to_vec()),
            removed: scrubbed.removed.properties,
            thumbnails: scrubbed.removed.thumbnails,
        }
    }

    /// `bytes` reduced, keeping the surfaced fields when `fields`.
    fn reduce(bytes: &[u8], fields: bool) -> Out {
        scrub(source(bytes), fields, false)
    }

    /// `bytes` stripped of every metadata but what renders it.
    fn strip(bytes: &[u8]) -> Out {
        reduce(bytes, false)
    }

    /// `bytes` with `edits` written into its metadata.
    fn edit(bytes: &[u8], edits: &[(Field, &str)]) -> Vec<u8> {
        let edits: Vec<_> = edits
            .iter()
            .map(|&(field, value)| (field, (!value.is_empty()).then(|| value.to_owned())))
            .collect();
        source(bytes)
            .write(&edits, None, None)
            .expect("edit")
            .map_or_else(|| bytes.to_vec(), |bytes| bytes.to_vec())
    }

    /// The metadata of `bytes` carried onto fresh `pixels`.
    fn transfer(bytes: &[u8], pixels: Vec<u8>) -> Vec<u8> {
        source(bytes)
            .write(&[], None, Some(pixels.into()))
            .expect("transfer")
            .expect("fresh pixels")
            .to_vec()
    }

    /// The EXIF `bytes` carry, read straight from exifkit so no tag the field
    /// table omits can hide.
    fn exif(bytes: &[u8]) -> Option<Exif> {
        source(bytes).parse().expect("parse").map(|(exif, _)| exif)
    }

    fn carries(bytes: &[u8], tag: Tag) -> bool {
        exif(bytes).is_some_and(|exif| exif.copies(tag).next().is_some())
    }

    /// The surfaced fields `bytes` carries.
    fn keys(bytes: &[u8]) -> Vec<Field> {
        source(bytes)
            .values()
            .expect("read")
            .into_iter()
            .map(|(field, _)| field)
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
        exif.set(TagOf::<String>::new(tag), value).expect("set");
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

    /// A 4x4 TIFF whose Exif carries a JPEG thumbnail.
    #[cfg(feature = "tiff")]
    fn tiff_with_thumbnail() -> Vec<u8> {
        let mut tiff = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(4, 4, image::Rgb([10, 20, 30])))
            .write_to(&mut Cursor::new(&mut tiff), image::ImageFormat::Tiff)
            .expect("encode tiff");
        let (mut exif, _) = ExifReader::new().read(&tiff).expect("read tiff");
        exif.set_thumbnail(Some(bare_jpeg()));
        ExifWriter::new().write(&exif, &tiff).expect("write tiff")
    }

    /// A TIFF's Exif thumbnail is a preview like a JPEG's: a strip removes it
    /// and keeps the page, whose pixels are the file's own.
    #[cfg(feature = "tiff")]
    #[test]
    fn a_strip_cuts_a_tiffs_thumbnail_and_keeps_its_pixels() {
        let bytes = tiff_with_thumbnail();
        let tiff = |bytes| Source::new(bytes, ImageFormat::Tiff);
        assert!(exif_of(&bytes).has_previews());
        #[cfg(all(feature = "codec", feature = "_internal"))]
        assert!(tiff(&bytes).check_stripped(Keep::default()).is_err());

        let stripped = scrub(tiff(&bytes), false, false);
        assert_eq!(stripped.thumbnails, 1);
        let left = exif_of(&stripped.bytes);
        assert!(!left.has_previews());
        assert!(left.ifd(IfdKind::Primary).is_some());
        #[cfg(all(feature = "codec", feature = "_internal"))]
        tiff(&stripped.bytes)
            .check_stripped(Keep::default())
            .expect("a stripped TIFF passes");
        let pixels = image::load_from_memory(&stripped.bytes).expect("decode tiff");
        assert_eq!((pixels.width(), pixels.height()), (4, 4));
    }

    #[cfg(feature = "tiff")]
    fn exif_of(bytes: &[u8]) -> Exif {
        ExifReader::new().read(bytes).expect("read exif").0
    }

    #[test]
    fn a_tag_no_surfaced_field_reads_is_stripped() {
        let bytes = jpeg_with(|exif| {
            set_gps(exif);
            set(exif, Tag::GPS_LATITUDE_REF, "N");
            exif.set(tag::GPS_DEST_LATITUDE, degrees(52, 0)).unwrap();
            set(exif, Tag::MAKE, "Nvisy");
            set(exif, Tag::LENS_SERIAL_NUMBER, "LS-7");
            set(exif, Tag::DATE_TIME_ORIGINAL, "2024:01:02 03:04:05");
            set(exif, Tag::DATE_TIME_DIGITIZED, "2024:01:02 03:04:05");
            set(exif, Tag::DATE_TIME, "2024:01:02 03:04:05");
        });
        let reduced = reduce(&bytes, true);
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
        assert_eq!(value(Field::Make), "Nvisy");
        assert_eq!(value(Field::SerialNumber), "SN-42");
        assert_eq!(value(Field::DateTimeOriginal), "2024:01:02 03:04:05");
        assert_eq!(value(Field::Artist), "Jane Roe");
        assert_eq!(value(Field::ImageDescription), "Jane at the clinic");
    }

    #[test]
    fn values_are_empty_without_exif() {
        assert!(keys(&bare_jpeg()).is_empty());
    }

    #[test]
    fn surfaced_values_read_as_text() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::ARTIST, "Jane Roe");
            exif.set(tag::GPS_LATITUDE, degrees(51, 30)).unwrap();
            set(exif, Tag::GPS_LATITUDE_REF, "N");
            exif.set(tag::USER_COMMENT, EncodedText::new("meet at noon"))
                .unwrap();
        });
        let values = source(&bytes).values().expect("read");
        assert!(values.contains(&(Field::GpsLatitude, "51.500000 N".to_owned())));
        assert!(values.contains(&(Field::Artist, "Jane Roe".to_owned())));
        assert!(values.contains(&(Field::UserComment, "meet at noon".to_owned())));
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
        assert_eq!(values, [(Field::Artist, "Jane Roe\nAnn Lee".to_owned())]);
    }

    #[test]
    fn strip_clears_every_field_but_keeps_the_orientation() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::MAKE, "Nvisy");
            set(exif, Tag::ARTIST, "Jane Roe");
            set_gps(exif);
            exif.set(tag::ORIENTATION, Orientation::Rotate90).unwrap();
        });
        let stripped = strip(&bytes);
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
        let stripped = strip(&bytes);
        assert_eq!(stripped.bytes, bytes);
        assert_eq!((stripped.removed, stripped.thumbnails), (0, 0));
    }

    /// The same bare-image strip on PNG.
    #[cfg(feature = "png")]
    #[test]
    fn strip_on_a_bare_png_is_a_successful_no_op() {
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 2, image::Rgb([1, 2, 3])))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encode png");
        let png = Source::new(&bytes, ImageFormat::Png);
        let stripped = scrub(png, false, false);
        assert_eq!(stripped.bytes, bytes);
        assert!(png.values().expect("read").is_empty());
    }

    /// An APP1 holding a bare TIFF header, with no `Exif\0\0`, is read as EXIF,
    /// so a strip removes its tags like any other block's.
    #[test]
    fn strip_reads_a_bare_tiff_app1() {
        // II*, IFD0 at 8 with one entry: Artist (0x013B) ASCII "Jane", inline.
        let tiff = b"II*\0\x08\0\0\0\x01\0\x3B\x01\x02\0\x04\0\0\0Jane\0\0\0\0";
        let bytes = with_segment(&bare_jpeg(), &segment(0xE1, tiff));
        let stripped = strip(&bytes);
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

        let stripped = strip(&bytes);
        assert!(!contains(&stripped.bytes, b"Ann Lee"));
        assert!(!contains(&stripped.bytes, b"Jane"));
        // The first block in the file is the one read and kept.
        let reduced = reduce(&bytes, true);
        // The duplicate block and the trailer.
        assert_eq!(reduced.removed, 2);
        assert!(!contains(&reduced.bytes, b"Jane Roe"));
        assert!(!contains(&reduced.bytes, b"appended preview"));
        let values = source(&reduced.bytes).values().expect("values");
        assert_eq!(values, [(Field::Artist, "Ann Lee".to_owned())]);
    }

    /// An image appended after the primary image's end, as a multi-picture JPEG
    /// stores its previews, goes with its own EXIF, and the output check
    /// refuses a file that still carries one.
    #[cfg(all(feature = "codec", feature = "_internal"))]
    #[test]
    fn strip_cuts_an_appended_image_with_gps() {
        let mut bytes = bare_jpeg();
        bytes.extend(jpeg_with(|exif| {
            set_gps(exif);
            set(exif, Tag::GPS_LATITUDE_REF, "N");
        }));
        assert!(source(&bytes).check_stripped(Keep::default()).is_err());

        let stripped = strip(&bytes);
        assert_eq!(stripped.bytes, bare_jpeg());
        source(&stripped.bytes)
            .check_stripped(Keep::default())
            .expect("a stripped image passes");
    }

    #[test]
    fn transfer_carries_metadata_onto_fresh_bytes() {
        let with_exif = jpeg_with(|exif| set(exif, Tag::MAKE, "Nvisy"));
        let merged = transfer(&with_exif, bare_jpeg());
        assert_eq!(keys(&merged), [Field::Make]);
    }

    #[test]
    fn removing_a_free_text_key_clears_only_that_tag() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::ARTIST, "Jane Roe");
            set(exif, Tag::MAKE, "Nvisy");
        });
        let edited = edit(&bytes, &[(Field::Artist, "")]);
        assert_eq!(keys(&edited), [Field::Make]);
        assert!(!contains(&edited, b"Jane Roe"));
    }

    #[test]
    fn overwriting_a_text_key_writes_the_new_value() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::ARTIST, "Jane Roe");
            set(exif, Tag::MAKE, "Nvisy");
        });
        let edited = edit(&bytes, &[(Field::Artist, "[REDACTED]")]);
        let values = source(&edited).values().expect("values");
        assert!(values.contains(&(Field::Artist, "[REDACTED]".to_owned())));
        assert!(values.contains(&(Field::Make, "Nvisy".to_owned())));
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
        let edited = edit(&bytes, &[(Field::ImageUniqueId, "[ID]")]);
        assert!(!contains(&edited, b"0123456789abcdef"));
        assert!(!carries(&edited, Tag::IMAGE_UNIQUE_ID));
    }

    /// Removing a field the image does not carry clears nothing of its group.
    #[test]
    fn removing_an_absent_key_keeps_its_group() {
        let bytes = jpeg_with(|exif| set(exif, Tag::SOFTWARE, "Nvisy Editor"));
        let edited = edit(&bytes, &[(Field::Make, "")]);
        assert_eq!(keys(&edited), [Field::Software]);
    }

    /// An EXIF block whose TIFF header is unreadable surfaces nothing: a strip
    /// cuts it, a transfer leaves the fresh pixels as they are, and the output
    /// check refuses a file that still carries it.
    #[test]
    fn an_unreadable_exif_block_is_cut() {
        let bytes = with_segment(&bare_jpeg(), &segment(0xE1, b"Exif\0\0XX*\0junk of Jane"));
        assert!(source(&bytes).values().expect("values").is_empty());
        let stripped = strip(&bytes);
        assert_eq!(stripped.bytes, bare_jpeg());
        assert_eq!(transfer(&bytes, bare_jpeg()), bare_jpeg());
        #[cfg(all(feature = "codec", feature = "_internal"))]
        assert!(source(&bytes).check_stripped(Keep::default()).is_err());
    }

    /// A strip that removes no tag still rewrites a block holding bytes no tag
    /// references, so they go, and the output check refuses them.
    #[test]
    fn strip_drops_unreferenced_bytes_when_no_tag_goes() {
        let jpeg = jpeg_with(|exif| {
            exif.set(tag::ORIENTATION, Orientation::Rotate90)
                .map(drop)
                .unwrap()
        });
        let junk = b"hidden note of Jane";
        let bytes = with_unreferenced(&jpeg, junk);
        assert!(source(&bytes).values().is_ok());

        #[cfg(all(feature = "codec", feature = "_internal"))]
        assert!(source(&bytes).check_stripped(Keep::default()).is_err());

        let stripped = strip(&bytes);
        assert_eq!(stripped.removed, 0);
        assert!(!contains(&stripped.bytes, junk));
        assert!(carries(&stripped.bytes, Tag::ORIENTATION));
        #[cfg(all(feature = "codec", feature = "_internal"))]
        source(&stripped.bytes)
            .check_stripped(Keep::default())
            .expect("a stripped image passes");
    }

    /// A strip with nothing to remove, from a block holding only what no tag
    /// leaves unreferenced, returns the image as it is.
    #[test]
    fn strip_with_nothing_to_remove_returns_the_image() {
        let bytes = jpeg_with(|exif| {
            exif.set(tag::ORIENTATION, Orientation::Rotate90)
                .map(drop)
                .unwrap()
        });
        let stripped = strip(&bytes);
        assert_eq!(stripped.removed, 0);
        assert_eq!(stripped.bytes, bytes);
    }

    /// A tag repeated in one IFD surfaces its first value only: the others go,
    /// and the output check refuses them.
    #[test]
    fn a_repeated_tag_keeps_only_its_first_value() {
        let artist = |count: u32, value: &[u8; 4]| {
            let mut entry = vec![0x3B, 0x01, 2, 0];
            entry.extend_from_slice(&count.to_le_bytes());
            entry.extend_from_slice(value);
            entry
        };
        let mut block = b"Exif\0\0II*\0\x08\0\0\0\x02\0".to_vec();
        block.extend(artist(2, b"A\0\0\0"));
        block.extend(artist(4, b"Jan\0"));
        block.extend_from_slice(&[0; 4]);
        let bytes = with_segment(&bare_jpeg(), &segment(0xE1, &block));
        assert_eq!(
            source(&bytes).values().expect("values"),
            [(Field::Artist, "A".to_owned())]
        );

        #[cfg(all(feature = "codec", feature = "_internal"))]
        assert!(source(&bytes).check_stripped(FIELDS).is_err());

        let reduced = reduce(&bytes, true);
        assert_eq!(reduced.removed, 1);
        assert!(!contains(&reduced.bytes, b"Jan"));
        assert_eq!(keys(&reduced.bytes), [Field::Artist]);
        #[cfg(all(feature = "codec", feature = "_internal"))]
        source(&reduced.bytes)
            .check_stripped(FIELDS)
            .expect("a reduced image passes");
    }

    #[test]
    fn overwriting_a_coordinate_removes_it() {
        let bytes = jpeg_with(|exif| {
            set_gps(exif);
            set(exif, Tag::GPS_LATITUDE_REF, "N");
        });
        let edited = edit(&bytes, &[(Field::GpsLatitude, "[REDACTED]")]);
        assert!(keys(&edited).is_empty());
    }

    /// Picking the surfaced `GPSLatitude` field removes the WHOLE GPS IFD, not
    /// just the latitude value: the hemisphere refs, altitude, GPS timestamp,
    /// and direction must all be gone, or a "geolocation" redaction still ships
    /// location-adjacent data.
    #[test]
    fn removing_a_gps_key_clears_the_whole_gps_ifd() {
        let bytes = jpeg_with(|exif| {
            set_gps(exif);
            set(exif, Tag::GPS_LATITUDE_REF, "N");
            exif.set(tag::GPS_LONGITUDE, degrees(0, 7)).unwrap();
            set(exif, Tag::GPS_LONGITUDE_REF, "W");
            exif.set(tag::GPS_ALTITUDE, Rational::new(100, 1)).unwrap();
            set(exif, Tag::GPS_DATE_STAMP, "2024:01:02");
            set(exif, Tag::MAKE, "Nvisy");
        });
        let edited = edit(&bytes, &[(Field::GpsLatitude, "")]);
        let exif = exif(&edited).expect("exif");
        assert!(exif.ifd(IfdKind::GPS).is_none(), "the GPS IFD survived");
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
        let edited = edit(&bytes, &[(Field::DateTimeOriginal, ""), (Field::Make, "")]);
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

    /// With the fields kept only what a surfaced field reads stays: a maker
    /// note and a tag no field surfaces go, and the output check holds the
    /// reduced image to the same allowlist.
    #[cfg(all(feature = "codec", feature = "_internal"))]
    #[test]
    fn kept_fields_keep_only_what_a_field_surfaces() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::ARTIST, "Jane Roe");
            exif.insert(Entry::new(
                Tag::MAKER_NOTE,
                Value::Undefined(b"body serial 1234".to_vec()),
            ))
            .unwrap();
            exif.set(tag::EXPOSURE_TIME, Rational::new(1, 100)).unwrap();
        });
        assert!(source(&bytes).check_stripped(FIELDS).is_err());

        let reduced = reduce(&bytes, true);
        assert_eq!(reduced.removed, 2);
        assert_eq!(keys(&reduced.bytes), [Field::Artist]);
        assert!(!carries(&reduced.bytes, Tag::MAKER_NOTE));
        assert!(!contains(&reduced.bytes, b"body serial 1234"));
        source(&reduced.bytes)
            .check_stripped(FIELDS)
            .expect("a reduced image passes");
        assert!(
            source(&reduced.bytes)
                .check_stripped(Keep::default())
                .is_err()
        );
    }

    /// With the fields kept a surfaced tag stays only where its field reads
    /// it: a second copy in another IFD reached no detection, so it goes, and
    /// the output check refuses it.
    #[cfg(all(feature = "codec", feature = "_internal"))]
    #[test]
    fn kept_fields_drop_a_misplaced_copy_of_a_field() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::ARTIST, "Jane Roe");
            exif.ifd_mut(IfdKind::EXIF)
                .insert(Entry::new(Tag::ARTIST, Value::Ascii(b"Ann Lee\0".to_vec())))
                .unwrap();
        });
        assert_eq!(
            source(&bytes).values().expect("values"),
            [(Field::Artist, "Jane Roe".to_owned())]
        );
        assert!(source(&bytes).check_stripped(FIELDS).is_err());

        let reduced = reduce(&bytes, true);
        assert!(!contains(&reduced.bytes, b"Ann Lee"));
        assert!(contains(&reduced.bytes, b"Jane Roe"));
        source(&reduced.bytes)
            .check_stripped(FIELDS)
            .expect("a reduced image passes");
    }

    /// An embedded thumbnail is a preview of the unredacted pixels: kept
    /// fields do not keep it, and it is counted as a thumbnail rather than as
    /// tags.
    #[test]
    fn kept_fields_strip_an_embedded_thumbnail() {
        let preview = b"\xFF\xD8 preview of Jane \xFF\xD9".to_vec();
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::ARTIST, "Jane Roe");
            exif.set_thumbnail(Some(preview));
        });
        assert!(contains(&bytes, b"preview of Jane"));

        let reduced = reduce(&bytes, true);
        assert_eq!((reduced.thumbnails, reduced.removed), (1, 0));
        assert!(!contains(&reduced.bytes, b"preview of Jane"));
        assert_eq!(keys(&reduced.bytes), [Field::Artist]);
    }

    /// A kept thumbnail stays with its IFD while the rest goes, and the output
    /// check allows it only when kept.
    #[cfg(all(feature = "codec", feature = "_internal"))]
    #[test]
    fn a_kept_thumbnail_stays() {
        let preview = bare_jpeg();
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::ARTIST, "Jane Roe");
            exif.set_thumbnail(Some(preview.clone()));
        });
        let keep = Keep {
            fields: false,
            thumbnail: true,
        };
        let reduced = scrub(source(&bytes), false, true);
        assert_eq!((reduced.thumbnails, reduced.removed), (0, 1));
        assert_eq!(
            source(&reduced.bytes).thumbnail().expect("thumbnail"),
            Some(preview)
        );
        assert!(keys(&reduced.bytes).is_empty());
        source(&reduced.bytes)
            .check_stripped(keep)
            .expect("a kept thumbnail passes");
        assert!(source(&reduced.bytes).check_stripped(FIELDS).is_err());
    }

    /// A kept thumbnail's IFD, its layout and JPEG references among it, is
    /// no removed property.
    #[test]
    fn a_kept_thumbnails_layout_is_not_counted_removed() {
        let bytes = jpeg_with(|exif| {
            exif.set_thumbnail(Some(bare_jpeg()));
            exif.ifd_mut(IfdKind::Thumbnail)
                .insert(Entry::new(Tag::COMPRESSION, Value::Short(vec![6])))
                .expect("set compression");
        });
        let reduced = scrub(source(&bytes), false, true);
        assert_eq!((reduced.thumbnails, reduced.removed), (0, 0));
        let left = exif(&reduced.bytes).expect("exif");
        assert!(left.thumbnail().is_some());
        assert!(
            left.ifd(IfdKind::Thumbnail)
                .is_some_and(|ifd1| ifd1.entry(Tag::COMPRESSION).is_some())
        );
    }

    /// Any edit removes the maker note, which a reduction would have, even
    /// from an image no reduction went over.
    #[test]
    fn an_edit_removes_the_maker_note() {
        let bytes = jpeg_with(|exif| {
            set(exif, Tag::ARTIST, "Jane Roe");
            exif.ifd_mut(IfdKind::Exif(Owner::Primary))
                .insert(Entry::new(
                    Tag::MAKER_NOTE,
                    Value::Undefined(b"VENDOR NOTE OF JANE".to_vec()),
                ))
                .expect("set maker note");
        });
        assert!(carries(&bytes, Tag::MAKER_NOTE));
        let edited = edit(&bytes, &[(Field::Artist, "")]);
        assert!(!carries(&edited, Tag::MAKER_NOTE));
        assert!(!contains(&edited, b"VENDOR NOTE"));
        // Onto fresh pixels too.
        let edits = [(Field::Artist, None)];
        let moved = source(&bytes)
            .write(&edits, None, Some(bare_jpeg().into()))
            .expect("transfer")
            .expect("fresh pixels");
        assert!(!carries(&moved, Tag::MAKER_NOTE));
        assert!(!contains(&moved, b"VENDOR NOTE"));
    }

    /// A TIFF's thumbnail is never kept: it is a page of the file's own chain.
    #[cfg(feature = "tiff")]
    #[test]
    fn a_tiffs_thumbnail_is_never_kept() {
        let bytes = tiff_with_thumbnail();
        let reduced = scrub(Source::new(&bytes, ImageFormat::Tiff), false, true);
        assert_eq!(reduced.thumbnails, 1);
        assert!(!exif_of(&reduced.bytes).has_previews());
    }

    /// A JFIF thumbnail is a preview too: the strip cuts it and keeps the JFIF
    /// header the image renders with.
    #[test]
    fn strip_cuts_a_jfif_thumbnail() {
        let mut jfif = b"JFIF\0\x01\x02\0\0\x01\0\x01".to_vec();
        jfif.extend_from_slice(&[2, 1]);
        jfif.extend_from_slice(b"JANE!!");
        let bytes = with_segment(&bare_jpeg(), &segment(0xE0, &jfif));
        let stripped = strip(&bytes);
        assert_eq!(stripped.thumbnails, 1);
        assert!(!contains(&stripped.bytes, b"JANE!!"));
        assert!(contains(&stripped.bytes, b"JFIF\0"));
    }
}
