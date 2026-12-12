//! Render a surfaced EXIF field's value as the text a reader would see: a
//! string unwrapped, a user comment decoded from its character code, a GPS
//! coordinate in decimal degrees with its hemisphere.

use exifkit::Exif;
use exifkit::tag::{self, Tag};
use exifkit::value::Value;

use super::tags::own_tag;

/// The value of the surfaced field `key` in `exif` as text, or `None` when the
/// image carries no readable value for it.
pub(super) fn render(key: &str, exif: &Exif) -> Option<String> {
    match key {
        "GPSLatitude" => coordinate(exif, Tag::GPS_LATITUDE, Tag::GPS_LATITUDE_REF),
        "GPSLongitude" => coordinate(exif, Tag::GPS_LONGITUDE, Tag::GPS_LONGITUDE_REF),
        "UserComment" => user_comment(exif),
        _ => text(exif.entry(own_tag(key)?)?.value()),
    }
}

/// The text of a text value, or `None` when it is empty or not text.
///
/// A TIFF text value may hold several strings, each ended by a NUL. Every one
/// is rendered, a line each, so text after the first NUL cannot hide from
/// detection.
fn text(value: &Value) -> Option<String> {
    lines(value.strings()?)
}

/// The user comment decoded from its character code. It may hold several
/// strings, as a text value may, and every one is rendered; JIS cannot be
/// decoded, so it renders as nothing and a reduction removes it.
fn user_comment(exif: &Exif) -> Option<String> {
    lines(exif.get(tag::USER_COMMENT).ok()??.strings()?)
}

/// Each of `strings` trimmed, a line each, or `None` when none is left.
fn lines(strings: impl IntoIterator<Item = impl AsRef<str>>) -> Option<String> {
    let lines: Vec<String> = strings
        .into_iter()
        .filter_map(|part| trimmed(part.as_ref()))
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// `raw` trimmed of padding, or `None` when nothing is left.
fn trimmed(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// A GPS coordinate as decimal degrees with its hemisphere (`51.500700 N`),
/// from its degree, minute, and second rationals and its reference tag.
fn coordinate(exif: &Exif, tag: Tag, reference: Tag) -> Option<String> {
    let Value::Rational(parts) = exif.entry(tag)?.value() else {
        return None;
    };
    let degrees: f64 = parts
        .iter()
        .zip([1.0, 60.0, 3600.0])
        .map(|(part, scale)| part.to_f64().unwrap_or(0.0) / scale)
        .sum();
    Some(
        match exif.entry(reference).and_then(|entry| text(entry.value())) {
            Some(hemisphere) => format!("{degrees:.6} {hemisphere}"),
            None => format!("{degrees:.6}"),
        },
    )
}

#[cfg(test)]
mod tests {
    use exifkit::tag::TagOf;

    use super::*;

    #[test]
    fn a_string_value_is_unwrapped_and_trimmed() {
        assert_eq!(
            text(&Value::Ascii(b"Jane Roe\0".to_vec())).as_deref(),
            Some("Jane Roe")
        );
        assert_eq!(text(&Value::Ascii(b"\0".to_vec())), None);
    }

    /// An ASCII user comment's second string is rendered too.
    #[test]
    fn every_string_of_a_user_comment_is_rendered() {
        let mut exif = Exif::new();
        exif.set(
            TagOf::<Value>::new(Tag::USER_COMMENT),
            Value::Undefined(b"ASCII\0\0\0Jane Roe\0Ann Lee\0".to_vec()),
        )
        .unwrap();
        assert_eq!(
            render("UserComment", &exif).as_deref(),
            Some("Jane Roe\nAnn Lee")
        );
    }

    /// Text after a NUL is a second string, and is rendered too.
    #[test]
    fn every_string_of_a_value_is_rendered() {
        assert_eq!(
            text(&Value::Ascii(b"Jane Roe\0Ann Lee\0".to_vec())).as_deref(),
            Some("Jane Roe\nAnn Lee")
        );
    }
}
