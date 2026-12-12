//! The EXIF fields: which are surfaced and the tags each is read from, what a
//! redaction of each must clear, and which tags an image keeps when its
//! metadata is reduced.

use elide_core::modality::text::TextReplacement;
use exifkit::ifd::IfdKind;
use exifkit::tag::{Category, Tag};
use exifkit::{Exif, Strip};

/// A surfaced EXIF field, keyed by its name (such as `"GPSLatitude"`).
///
/// Only fields whose value is text a recognizer can read are surfaced. A
/// vendor's binary maker note cannot be, so it is never surfaced and is
/// stripped under every disposition. How a field renders is in `value`, and
/// the entity label it carries in `entity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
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

    /// The field named `key`, or `None` for a key this crate does not map.
    pub(super) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.key() == key)
    }

    /// The field's key, as it is streamed and edited.
    pub(super) const fn key(self) -> &'static str {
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

    /// Remove from `exif` everything a redaction of the field must: its
    /// group, or its own tag.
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

    /// Whether the field holds arbitrary ASCII text, so a redaction can write
    /// a replacement: not a coordinate, a timestamp in its fixed format, or a
    /// user comment with its character-code prefix. Such a field is removed
    /// instead of overwritten.
    const fn takes_text(self) -> bool {
        !matches!(
            self,
            Self::GpsLatitude | Self::GpsLongitude | Self::DateTimeOriginal | Self::UserComment
        )
    }

    /// The text that holds `value` as the field's new value, or `None` when
    /// the field cannot hold arbitrary text ([`takes_text`]) or `value` is
    /// blank, which is no field at all.
    ///
    /// The fields hold ASCII (EXIF 2.32, 4.6.2), so a covered value's marks
    /// are written as `X`, and a value that is still not ASCII, which the
    /// field can't hold as written, removes it too.
    ///
    /// [`takes_text`]: Self::takes_text
    pub(super) fn written(self, value: &str) -> Option<String> {
        let value: String = value
            .chars()
            .map(|c| if c == TextReplacement::MARK { 'X' } else { c })
            .collect();
        (self.takes_text() && !value.trim().is_empty() && value.is_ascii()).then_some(value)
    }
}

/// Whether `tag` stays when an image's metadata is reduced: it lays out,
/// orients or colours the pixels, holds the EXIF structure together, or is
/// read by one of the `surfaced` fields. Every other tag cannot reach
/// detection, so it goes: a maker note, vendor and unknown tags, and the
/// members of a field's group no field reads (a lens serial beside a camera's
/// make, a destination beside a position, a modify date beside a capture
/// time).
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

#[cfg(test)]
mod tests {
    use super::*;

    fn artist(value: &str) -> Option<String> {
        Field::Artist.written(value)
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

    /// A field that cannot hold arbitrary text is never written.
    #[test]
    fn a_fixed_format_field_is_not_written() {
        assert_eq!(Field::DateTimeOriginal.written("[DATE]"), None);
        assert_eq!(Field::UserComment.written("[NOTE]"), None);
    }

    /// Every key reads back as its field.
    #[test]
    fn every_key_names_its_field() {
        for field in Field::ALL {
            assert_eq!(Field::from_key(field.key()), Some(field));
        }
        assert_eq!(Field::from_key("Lens"), None);
    }
}
