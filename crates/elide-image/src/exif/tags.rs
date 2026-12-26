//! The EXIF fields: which are surfaced, and what each reads, clears, and keeps.
//!
//! For each surfaced field: the tags it is read from and what a redaction of
//! it must clear; and which tags an image keeps when its metadata is reduced.

#[cfg(all(feature = "codec", feature = "_internal"))]
use std::fmt;
#[cfg(all(feature = "codec", feature = "_internal"))]
use std::str::FromStr;

#[cfg(all(feature = "codec", feature = "_internal"))]
use elide_codec::extract::typed::{
    FieldKind, FieldValue, InvalidIsoDateTime, IsoDateTime, OffsetRule, Precision, Precisions,
    TimestampForm,
};
#[cfg(all(feature = "codec", feature = "_internal"))]
use elide_core::entity::{LabelRef, builtins};
#[cfg(all(feature = "codec", feature = "_internal"))]
use elide_core::modality::text::TextReplacement;
use exifkit::ifd::IfdKind;
use exifkit::tag::{Category, Tag};
use exifkit::{Exif, Strip};

/// A surfaced EXIF field, named by its key (such as `"GPSLatitude"`).
///
/// Only fields whose value is text a recognizer can read are surfaced. A
/// vendor's binary maker note cannot be, so it is never surfaced and is
/// stripped whatever the policy. How a field renders is in `value`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    GpsLatitude,
    GpsLongitude,
    DateTimeOriginal,
    Make,
    Model,
    SerialNumber,
    Artist,
    OwnerName,
    Copyright,
    ImageDescription,
    UserComment,
    Software,
    ImageUniqueId,
}

impl Field {
    /// Every field, in the order they are streamed.
    pub(super) const ALL: [Self; 13] = [
        Self::GpsLatitude,
        Self::GpsLongitude,
        Self::DateTimeOriginal,
        Self::Make,
        Self::Model,
        Self::SerialNumber,
        Self::Artist,
        Self::OwnerName,
        Self::Copyright,
        Self::ImageDescription,
        Self::UserComment,
        Self::Software,
        Self::ImageUniqueId,
    ];

    /// The tag the field names.
    pub(super) const fn tag(self) -> Tag {
        match self {
            Self::GpsLatitude => Tag::GPS_LATITUDE,
            Self::GpsLongitude => Tag::GPS_LONGITUDE,
            Self::DateTimeOriginal => Tag::DATE_TIME_ORIGINAL,
            Self::Make => Tag::MAKE,
            Self::Model => Tag::MODEL,
            Self::SerialNumber => Tag::BODY_SERIAL_NUMBER,
            Self::Artist => Tag::ARTIST,
            Self::OwnerName => Tag::CAMERA_OWNER_NAME,
            Self::Copyright => Tag::COPYRIGHT,
            Self::ImageDescription => Tag::IMAGE_DESCRIPTION,
            Self::UserComment => Tag::USER_COMMENT,
            Self::Software => Tag::SOFTWARE,
            Self::ImageUniqueId => Tag::IMAGE_UNIQUE_ID,
        }
    }

    /// The tags the field's value is read from: its own tag, and for a
    /// coordinate its hemisphere too.
    pub(super) fn reads(self) -> impl Iterator<Item = Tag> {
        let reference = match self {
            Self::GpsLatitude => Some(Tag::GPS_LATITUDE_REF),
            Self::GpsLongitude => Some(Tag::GPS_LONGITUDE_REF),
            _ => None,
        };
        [self.tag()].into_iter().chain(reference)
    }

    /// The group a redaction of the field clears, as [`Exif::strip`] removes
    /// it, or `None` for a field that stands alone.
    ///
    /// A field is surfaced under one representative key, but the entity it
    /// produces is labelled by what it exposes, so redacting it clears the
    /// whole group: every GPS IFD for a coordinate, every time tag for a
    /// capture time, the camera, lens and software tags for a device field.
    /// Removing only the named tag would leave the hemisphere, altitude, GPS
    /// time and destination behind, so a "geolocation" redaction would still
    /// ship a location.
    const fn group(self) -> Option<Strip> {
        match self {
            Self::GpsLatitude | Self::GpsLongitude => Some(Strip::LOCATION),
            Self::DateTimeOriginal => Some(Strip::TIME),
            Self::Make | Self::Model | Self::SerialNumber => Some(Strip::DEVICE),
            _ => None,
        }
    }

    /// Remove from `exif` everything a redaction of the field must: its group,
    /// or its own tag.
    pub(super) fn clear(self, exif: &mut Exif) {
        match self.group() {
            Some(group) => {
                exif.strip(group);
            }
            None => {
                exif.remove(self.tag());
            }
        }
    }
}

#[cfg(all(feature = "codec", feature = "_internal"))]
impl Field {
    /// The field's key, as it is streamed.
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::GpsLatitude => "GPSLatitude",
            Self::GpsLongitude => "GPSLongitude",
            Self::DateTimeOriginal => "DateTimeOriginal",
            Self::Make => "Make",
            Self::Model => "Model",
            Self::SerialNumber => "SerialNumber",
            Self::Artist => "Artist",
            Self::OwnerName => "OwnerName",
            Self::Copyright => "Copyright",
            Self::ImageDescription => "ImageDescription",
            Self::UserComment => "UserComment",
            Self::Software => "Software",
            Self::ImageUniqueId => "ImageUniqueID",
        }
    }

    /// What the field is, whatever its value: the label its whole segment
    /// carries.
    pub(super) fn label(self) -> LabelRef {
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

    /// What kind of value the field holds: a capture time in EXIF's syntax,
    /// nothing but what it held for a coordinate or a user comment (whose
    /// character-code prefix cannot be rewritten), and text for the rest.
    pub(crate) const fn kind(self) -> FieldKind {
        match self {
            Self::DateTimeOriginal => FieldKind::Timestamp(EXIF_TIMESTAMP),
            Self::GpsLatitude | Self::GpsLongitude | Self::UserComment => FieldKind::Fixed,
            _ => FieldKind::Text,
        }
    }

    /// The field's value `rendered` as it is surfaced: a capture time in ISO
    /// 8601, so detection reads it as it reads any date, and as it is
    /// otherwise.
    pub(crate) fn surfaced(self, rendered: String) -> String {
        match self {
            Self::DateTimeOriginal => rendered
                .parse::<ExifTimestamp>()
                .map_or(rendered, |at| at.0.to_string()),
            _ => rendered,
        }
    }

    /// The text the field is written as for `value`, a value its kind took,
    /// or `None` when it cannot be written and the field is removed.
    ///
    /// A capture time is written in EXIF's syntax. Text is written in ASCII,
    /// which the fields hold (EXIF 2.32, 4.6.2): a covered value's marks as
    /// `X`, and a value still not ASCII, or blank, removes the field.
    pub(crate) fn written(self, value: &FieldValue) -> Option<String> {
        match value {
            FieldValue::Timestamp(at) => Some(ExifTimestamp(*at).to_string()),
            FieldValue::Text(text) => {
                let text: String = text
                    .chars()
                    .map(|c| if c == TextReplacement::MARK { 'X' } else { c })
                    .collect();
                (!text.trim().is_empty() && text.is_ascii()).then_some(text)
            }
            FieldValue::Number(_) => None,
        }
    }
}

/// The form EXIF writes a capture time in (EXIF 2.32, 4.6.5),
/// `1987:03:14 09:32:15`: a time to the second, local, with no offset.
#[cfg(all(feature = "codec", feature = "_internal"))]
const EXIF_TIMESTAMP: TimestampForm =
    TimestampForm::new(Precisions::only(Precision::Second), OffsetRule::Forbidden);

/// A capture time in EXIF's syntax, `1987:03:14 09:32:15`.
///
/// It reads one by rearranging it into ISO 8601 and reading that
/// ([`IsoDateTime`]), so every field is checked as a typed field checks a date,
/// and writes one from any time an [`EXIF_TIMESTAMP`] holds.
#[cfg(all(feature = "codec", feature = "_internal"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExifTimestamp(IsoDateTime);

#[cfg(all(feature = "codec", feature = "_internal"))]
impl FromStr for ExifTimestamp {
    type Err = InvalidIsoDateTime;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let bytes = raw.as_bytes();
        let separated = raw.is_ascii()
            && bytes.len() == 19
            && [4, 7, 13, 16].iter().all(|&at| bytes[at] == b':')
            && bytes[10] == b' ';
        if !separated {
            return Err(InvalidIsoDateTime);
        }
        let iso = format!(
            "{}-{}-{}T{}",
            &raw[..4],
            &raw[5..7],
            &raw[8..10],
            &raw[11..]
        );
        iso.parse().map(Self)
    }
}

#[cfg(all(feature = "codec", feature = "_internal"))]
impl fmt::Display for ExifTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (date, time) = (self.0.date(), self.0.time().unwrap_or_default());
        write!(
            f,
            "{:04}:{:02}:{:02} {:02}:{:02}:{:02}",
            date.year(),
            date.month(),
            date.day(),
            time.hour(),
            time.minute(),
            time.second()
        )
    }
}

/// Whether `tag` stays when an image's metadata is reduced: it lays out,
/// orients or colours the pixels, holds the EXIF structure together, or is read
/// by one of the `surfaced` fields. Every other tag cannot reach detection, so
/// it goes: a maker note, vendor and unknown tags, and the members of a field's
/// group no field reads (a lens serial beside a camera's make, a destination
/// beside a position, a modify date beside a capture time).
///
/// A surfaced tag stays only in the IFD it belongs to, the one its field is
/// read from: a copy elsewhere (misplaced, or on another TIFF page) reached no
/// detection.
pub(super) fn keeps(ifd: IfdKind, tag: Tag, surfaced: &[Field]) -> bool {
    matches!(
        tag.category(),
        Some(Category::Layout | Category::Image | Category::Structure)
    ) || (is_home(ifd, tag) && surfaced.iter().any(|field| field.reads().any(|t| t == tag)))
}

/// Whether `ifd` is the IFD `tag` belongs to.
fn is_home(ifd: IfdKind, tag: Tag) -> bool {
    tag.info().is_some_and(|info| info.ifd() == ifd)
}

#[cfg(all(test, feature = "codec", feature = "_internal"))]
mod tests {
    use super::*;

    fn artist(value: &str) -> Option<String> {
        Field::Artist.written(&FieldValue::Text(value.to_owned()))
    }

    /// A field holds ASCII: a cover's marks are written as `X`, and a value
    /// that is still not ASCII removes the field.
    #[test]
    fn a_field_is_written_in_ascii_or_removed() {
        assert_eq!(artist("[NAME]").as_deref(), Some("[NAME]"));
        assert_eq!(artist("████ ███").as_deref(), Some("XXXX XXX"));
        assert_eq!(artist("Иван"), None);
        assert_eq!(artist("  "), None);
    }

    /// A coordinate and a user comment take no new value at all.
    #[test]
    fn a_fixed_field_takes_no_value() {
        assert_eq!(Field::GpsLatitude.kind().read("51.5 N"), None);
        assert_eq!(Field::UserComment.kind().read("[NOTE]"), None);
    }

    /// A capture time is surfaced in ISO 8601 and written back in EXIF's
    /// syntax, which holds only a full date and time.
    #[test]
    fn a_capture_time_reads_in_iso_and_writes_in_exif_syntax() {
        let field = Field::DateTimeOriginal;
        assert_eq!(
            field.surfaced("2024:01:02 03:04:05".to_owned()),
            "2024-01-02T03:04:05"
        );
        assert_eq!(field.surfaced("sometime".to_owned()), "sometime");
        let written = |text: &str| {
            field
                .kind()
                .read(text)
                .and_then(|value| field.written(&value))
        };
        assert_eq!(
            written("2024-01-02T03:04:05").as_deref(),
            Some("2024:01:02 03:04:05")
        );
        for text in ["2024", "2024-01-02", "2024-01-02T03:04:05Z", "[DATE]"] {
            assert_eq!(written(text), None, "{text}");
        }
    }
}
