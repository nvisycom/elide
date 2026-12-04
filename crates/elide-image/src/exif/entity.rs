//! What each surfaced EXIF field is, and the fields built from it.
//!
//! The key→label table here is the format's schema: a `GPSLatitude` is a
//! location, an `Artist` a person, whatever its value. Each surfaced field is
//! stamped with its label, which is the field's detection: the orchestrator
//! turns it into an entity.

use elide_core::Result;
use elide_core::entity::{LabelRef, builtins};
use elide_core::modality::metadata::MetadataData;

use super::Source;
use super::tags::surfaced;

/// What the EXIF field `key` is, or `None` when the tag is not one this crate
/// surfaces.
fn label_for(key: &str) -> Option<LabelRef> {
    let label = match key {
        "GPSLatitude" | "GPSLongitude" => &builtins::GEOLOCATION_METADATA,
        "DateTimeOriginal" => &builtins::DATE_TIME,
        "Make" | "Model" | "SerialNumber" | "ImageUniqueID" => &builtins::DEVICE_ID,
        "Artist" | "OwnerName" | "Copyright" => &builtins::PERSON_NAME,
        "ImageDescription" | "UserComment" => &builtins::COMMUNICATIONS_CONTENT,
        "Software" => &builtins::PRODUCT,
        _ => return None,
    };
    Some(LabelRef::from(&**label))
}

impl Source<'_> {
    /// Each surfaced EXIF field the image carries, as a [`MetadataData`]
    /// labelled with what it is, for a caller (the codec) that streams fields.
    /// A timestamp is surfaced in ISO 8601.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`](elide_core::ErrorKind::MalformedInput) if
    /// the metadata is present but unparseable.
    pub(crate) fn fields(&self) -> Result<Vec<MetadataData>> {
        Ok(self
            .values()?
            .into_iter()
            .filter_map(|(key, value)| {
                let label = label_for(key)?;
                Some(MetadataData::new(
                    key.to_owned(),
                    surfaced(key, value),
                    label,
                ))
            })
            .collect())
    }
}

#[cfg(all(test, feature = "jpeg"))]
mod tests {
    use little_exif::exif_tag::ExifTag;
    use little_exif::filetype::FileExtension;
    use little_exif::metadata::Metadata as ExifMetadata;

    use super::*;
    use crate::exif::tags::FIELD_KEYS;

    /// A JPEG carrying the given EXIF tags.
    fn jpeg_with(tags: Vec<ExifTag>) -> Vec<u8> {
        let mut bytes = Vec::new();
        let img = image::RgbImage::from_pixel(2, 2, image::Rgb([1, 2, 3]));
        image::DynamicImage::ImageRgb8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Jpeg,
            )
            .expect("encode jpeg");
        let mut exif = ExifMetadata::new();
        for tag in tags {
            exif.set_tag(tag);
        }
        exif.write_to_vec(&mut bytes, FileExtension::JPEG)
            .expect("write exif");
        bytes
    }

    fn source(bytes: &[u8]) -> Source<'_> {
        Source::new(bytes, FileExtension::JPEG)
    }

    #[test]
    fn one_field_per_present_tag_labelled_by_kind() {
        let bytes = jpeg_with(vec![
            ExifTag::Make("Nvisy".into()),
            ExifTag::DateTimeOriginal("2024:01:02 03:04:05".into()),
            ExifTag::GPSLatitude(vec![little_exif::rational::uR64 {
                nominator: 51,
                denominator: 1,
            }]),
        ]);
        let fields = source(&bytes).fields().expect("fields");

        // GPS + timestamp + device make — three tags, three fields.
        assert_eq!(fields.len(), 3);

        let label = |key: &str| {
            fields
                .iter()
                .find(|field| field.key == key)
                .map(|field| field.label.clone())
        };
        assert_eq!(
            label("GPSLatitude"),
            Some(LabelRef::from(&*builtins::GEOLOCATION_METADATA))
        );
        assert_eq!(
            label("DateTimeOriginal"),
            Some(LabelRef::from(&*builtins::DATE_TIME))
        );
        assert_eq!(label("Make"), Some(LabelRef::from(&*builtins::DEVICE_ID)));
        let value = |key: &str| {
            fields
                .iter()
                .find(|field| field.key == key)
                .map(|field| field.value.to_string())
        };
        assert_eq!(
            value("DateTimeOriginal").as_deref(),
            Some("2024-01-02T03:04:05")
        );
    }

    #[test]
    fn no_fields_without_exif() {
        let bytes = jpeg_with(Vec::new());
        assert!(source(&bytes).fields().expect("fields").is_empty());
    }

    #[test]
    fn every_surfaced_field_has_a_label() {
        for key in FIELD_KEYS {
            assert!(label_for(key).is_some(), "{key} has no label");
        }
    }
}
