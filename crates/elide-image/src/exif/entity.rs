//! The surfaced EXIF fields as stream fields, and what a redaction of each
//! removes with it.
//!
//! The key→label table ([`Field::label`]) is the format's schema: a
//! `GPSLatitude` is a location, an `Artist` a person, whatever its value. A
//! policy that scans the image's properties picks each field by that label,
//! and one that flags them flags it as that.

use elide_codec::extract;
use exifkit::Exif;

use super::tags::Field;
use super::value::surfaced;

/// Each field `exif` surfaces, as a stream field: keyed by the field and of
/// its kind, named by its key, labelled with what it is, with its value
/// rendered as EXIF stores it, which its kind surfaces.
pub(crate) fn stream_fields(exif: &Exif) -> Vec<extract::Field<Field, Field>> {
    Field::ALL
        .into_iter()
        .filter_map(|field| {
            Some(extract::Field {
                key: field,
                id: field.key().into(),
                value: field.render(exif)?,
                label: Some(field.label()),
                kind: field,
            })
        })
        .collect()
}

/// For each field `exif` surfaces, the other surfaced fields a redaction of
/// it removes with its group ([`Field::clear`]).
pub(crate) fn groups(exif: &Exif) -> Vec<(Field, Vec<Field>)> {
    surfaced(exif)
        .map(|field| {
            let mut cleared = exif.clone();
            field.clear(&mut cleared);
            let siblings = surfaced(exif)
                .filter(|&other| other != field && other.render(&cleared).is_none())
                .collect();
            (field, siblings)
        })
        .collect()
}

#[cfg(all(test, feature = "jpeg"))]
mod tests {
    use elide_core::entity::{LabelRef, builtins};
    use exifkit::tag::{self, Tag, TagOf};

    use super::*;
    use crate::exif::testing::set_gps;

    #[test]
    fn one_field_per_present_tag_labelled_by_kind() {
        let mut exif = Exif::new();
        exif.set(tag::MAKE, "Nvisy").unwrap();
        exif.set(tag::DATE_TIME_ORIGINAL, "2024:01:02 03:04:05")
            .unwrap();
        set_gps(&mut exif);
        let fields = stream_fields(&exif);

        // GPS + timestamp + device make — three tags, three fields.
        assert_eq!(fields.len(), 3);

        let label = |key: &str| {
            fields
                .iter()
                .find(|field| field.id.as_str() == key)
                .and_then(|field| field.label.clone())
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
        assert!(stream_fields(&Exif::new()).is_empty());
    }

    /// What a redaction clears beside its own field: the rest of its group,
    /// and nothing of a field standing alone.
    #[test]
    fn a_group_names_the_fields_it_takes_with_it() {
        let mut exif = Exif::new();
        for (tag, value) in [
            (Tag::MAKE, "Nvisy"),
            (Tag::MODEL, "Lens 1"),
            (Tag::ARTIST, "Jane Roe"),
            (Tag::COPYRIGHT, "Jane Roe"),
        ] {
            exif.set(TagOf::<String>::new(tag), value).unwrap();
        }
        let groups = groups(&exif);
        let of = |field| {
            groups
                .iter()
                .find(|(grouped, _)| *grouped == field)
                .map(|(_, siblings)| siblings.clone())
                .unwrap_or_default()
        };
        assert_eq!(of(Field::Make), [Field::Model]);
        assert_eq!(of(Field::Model), [Field::Make]);
        assert!(of(Field::Artist).is_empty());
    }
}
