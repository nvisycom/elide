//! The EXIF tag sets: which fields are surfaced and the tags each is read from,
//! what a redaction of each field must clear, and which tags an image keeps
//! when its metadata is reduced.

use elide_core::modality::text::TextReplacement;
use exifkit::Exif;
use exifkit::ifd::IfdKind;
use exifkit::tag::{Category, Tag};

/// The keys of the EXIF fields surfaced as metadata, in the order they are
/// streamed. Each is read through [`read_tags`] and cleared through
/// [`clear`]; the entity label each carries is chosen in `entity`.
///
/// Only fields whose value is text a recognizer can read are surfaced. A
/// vendor's binary maker note cannot be, so it is never surfaced and is
/// stripped under every disposition.
pub(super) const FIELD_KEYS: [&str; 13] = [
    "GPSLatitude",
    "GPSLongitude",
    "DateTimeOriginal",
    "Make",
    "Model",
    "SerialNumber",
    "Artist",
    "OwnerName",
    "Copyright",
    "ImageDescription",
    "UserComment",
    "Software",
    "ImageUniqueID",
];

/// The one tag a field `key` names, or `None` for a key this crate does not
/// map.
pub(super) fn own_tag(key: &str) -> Option<Tag> {
    Some(match key {
        "GPSLatitude" => Tag::GPS_LATITUDE,
        "GPSLongitude" => Tag::GPS_LONGITUDE,
        "DateTimeOriginal" => Tag::DATE_TIME_ORIGINAL,
        "Make" => Tag::MAKE,
        "Model" => Tag::MODEL,
        "SerialNumber" => Tag::BODY_SERIAL_NUMBER,
        "Artist" => Tag::ARTIST,
        "OwnerName" => Tag::CAMERA_OWNER_NAME,
        "Copyright" => Tag::COPYRIGHT,
        "ImageDescription" => Tag::IMAGE_DESCRIPTION,
        "UserComment" => Tag::USER_COMMENT,
        "Software" => Tag::SOFTWARE,
        "ImageUniqueID" => Tag::IMAGE_UNIQUE_ID,
        _ => return None,
    })
}

/// The tags a field `key`'s value is read from: its own tag, and for a
/// coordinate its hemisphere too. Empty for a key this crate does not map.
pub(super) fn read_tags(key: &str) -> Vec<Tag> {
    match key {
        "GPSLatitude" => vec![Tag::GPS_LATITUDE, Tag::GPS_LATITUDE_REF],
        "GPSLongitude" => vec![Tag::GPS_LONGITUDE, Tag::GPS_LONGITUDE_REF],
        _ => own_tag(key).into_iter().collect(),
    }
}

/// Remove from `exif` everything a picked field `key` stands for.
///
/// A field is surfaced under one representative key, but the entity it
/// produces is labelled by what it exposes, so redacting it clears the whole
/// group: the GPS IFD for a coordinate, every time tag for a capture time, the
/// camera, lens and software tags for a device field. Removing only the named
/// tag would leave the hemisphere, altitude, GPS time and destination behind,
/// so a "geolocation" redaction would still ship a location. A key this crate
/// does not map removes nothing.
pub(super) fn clear(exif: &mut Exif, key: &str) {
    let category = match key {
        "GPSLatitude" | "GPSLongitude" => {
            exif.remove_ifd(IfdKind::GPS);
            return;
        }
        "DateTimeOriginal" => Category::Time,
        "Make" | "Model" | "SerialNumber" => Category::Device,
        _ => {
            if let Some(tag) = own_tag(key) {
                exif.remove(tag);
            }
            return;
        }
    };
    exif.retain(|_, entry| entry.tag().category() != Some(category));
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
pub(super) fn keeps(ifd: IfdKind, tag: Tag, surfaced: &[&str]) -> bool {
    matches!(
        tag.category(),
        Some(Category::Layout | Category::Image | Category::Structure)
    ) || (is_home(ifd, tag) && surfaced.iter().any(|key| read_tags(key).contains(&tag)))
}

/// Whether `ifd` is the IFD `tag` belongs to.
fn is_home(ifd: IfdKind, tag: Tag) -> bool {
    tag.info().is_some_and(|info| info.ifd() == ifd)
}

/// The tag and text that hold `value` as the field `key`'s new value, or
/// `None` when the field cannot hold arbitrary text (a coordinate, a timestamp
/// in its fixed format, a user comment with its character-code prefix) or
/// `value` is blank, which is no field at all. Such a field is removed instead
/// of overwritten.
///
/// The fields hold ASCII (EXIF 2.32, 4.6.2), so a covered value's marks are
/// written as `X`, and a value that is still not ASCII, which the field
/// can't hold as written, removes it too.
pub(super) fn written_tag(key: &str, value: &str) -> Option<(Tag, String)> {
    let value: String = value
        .chars()
        .map(|c| if c == TextReplacement::MARK { 'X' } else { c })
        .collect();
    if value.trim().is_empty() || !value.is_ascii() {
        return None;
    }
    let tag = match key {
        "Make" | "Model" | "SerialNumber" | "Artist" | "OwnerName" | "Copyright"
        | "ImageDescription" | "Software" | "ImageUniqueID" => own_tag(key)?,
        _ => return None,
    };
    Some((tag, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artist(value: &str) -> Option<String> {
        let (tag, written) = written_tag("Artist", value)?;
        assert_eq!(tag, Tag::ARTIST);
        Some(written)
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

    /// Every surfaced key maps to a tag.
    #[test]
    fn every_field_key_names_a_tag() {
        for key in FIELD_KEYS {
            assert!(own_tag(key).is_some(), "{key} names no tag");
        }
    }
}
