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
use super::tags::Field;

impl Field {
    /// What the field is.
    fn label(self) -> LabelRef {
        let label = match self {
            Self::GpsLatitude | Self::GpsLongitude => &builtins::GEOLOCATION_METADATA,
            Self::DateTimeOriginal => &builtins::DATE_TIME,
            Self::Make | Self::Model | Self::SerialNumber | Self::ImageUniqueId => {
                &builtins::DEVICE_ID
            }
            Self::Artist | Self::OwnerName | Self::Copyright => &builtins::PERSON_NAME,
            Self::ImageDescription | Self::UserComment => &builtins::COMMUNICATIONS_CONTENT,
            Self::Software => &builtins::PRODUCT,
        };
        LabelRef::from(&**label)
    }
}

impl Source<'_> {
    /// Each surfaced EXIF field the image carries, as a [`MetadataData`]
    /// labelled with what it is, for a caller (the codec) that streams fields.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MalformedInput`] if the metadata is present but
    /// unparseable.
    ///
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn fields(&self) -> Result<Vec<MetadataData>> {
        Ok(self
            .rendered()?
            .into_iter()
            .map(|(field, value)| MetadataData::new(field.key().to_owned(), value, field.label()))
            .collect())
    }
}

#[cfg(all(test, feature = "jpeg"))]
mod tests {
    use exifkit::tag;
    use exifkit::value::Rational;

    use super::*;
    use crate::exif::testing::{bare_jpeg, jpeg_with};
    use crate::modality::ImageFormat;

    #[test]
    fn one_field_per_present_tag_labelled_by_kind() {
        let bytes = jpeg_with(|exif| {
            exif.set(tag::MAKE, "Nvisy").unwrap();
            exif.set(tag::DATE_TIME_ORIGINAL, "2024:01:02 03:04:05")
                .unwrap();
            let degrees = [
                Rational::new(51, 1),
                Rational::new(0, 1),
                Rational::new(0, 1),
            ];
            exif.set(tag::GPS_LATITUDE, degrees).unwrap();
        });
        let fields = Source::new(&bytes, ImageFormat::Jpeg)
            .fields()
            .expect("fields");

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
    }

    #[test]
    fn no_fields_without_exif() {
        let bytes = bare_jpeg();
        let fields = Source::new(&bytes, ImageFormat::Jpeg)
            .fields()
            .expect("fields");
        assert!(fields.is_empty());
    }
}
