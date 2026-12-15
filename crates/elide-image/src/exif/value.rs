//! Render a surfaced EXIF field's value as the text a reader would see.
//!
//! A string is unwrapped, a user comment decoded from its character code, a
//! GPS coordinate given in decimal degrees with its hemisphere, a timestamp
//! given in ISO 8601.

use exifkit::Exif;
use exifkit::tag::{self, Tag};
use exifkit::value::{Value, ValueError};
use jiff::civil::DateTime;

use super::tags::Field;

impl Field {
    /// The field's value in `exif` as text, or `None` when the image carries no
    /// readable value for it.
    pub(super) fn render(self, exif: &Exif) -> Option<String> {
        match self {
            Self::GpsLatitude => coordinate(
                exif,
                exif.gps().latitude(),
                Tag::GPS_LATITUDE_REF,
                ['N', 'S'],
            ),
            Self::GpsLongitude => coordinate(
                exif,
                exif.gps().longitude(),
                Tag::GPS_LONGITUDE_REF,
                ['E', 'W'],
            ),
            Self::UserComment => user_comment(exif),
            Self::DateTimeOriginal => text(exif.entry(self.tag())?.value()).map(iso_timestamp),
            _ => text(exif.entry(self.tag())?.value()),
        }
    }
}

/// How EXIF writes a timestamp (EXIF 2.32, 4.6.5): `1987:03:14 09:32:15`, a
/// full date and time with no offset.
const TIMESTAMP: &str = "%Y:%m:%d %H:%M:%S";

/// The ISO 8601 form a timestamp is surfaced in, and read back from.
const ISO_TIMESTAMP: &str = "%Y-%m-%dT%H:%M:%S";

/// The EXIF timestamp `raw` in ISO 8601, as it is surfaced, or `raw` itself
/// when it is no timestamp.
fn iso_timestamp(raw: String) -> String {
    DateTime::strptime(TIMESTAMP, &raw)
        .map(|at| at.strftime(ISO_TIMESTAMP).to_string())
        .unwrap_or(raw)
}

/// The ISO 8601 timestamp `value` in EXIF's syntax, or `None` when it is not
/// a full date and time, which is all EXIF's syntax holds.
pub(super) fn exif_timestamp(value: &str) -> Option<String> {
    let at = DateTime::strptime(ISO_TIMESTAMP, value).ok()?;
    Some(at.strftime(TIMESTAMP).to_string())
}

/// The fields `exif` carries a readable value for, in [`Field::ALL`] order.
pub(super) fn surfaced(exif: &Exif) -> impl Iterator<Item = Field> + '_ {
    Field::ALL
        .into_iter()
        .filter(|field| field.render(exif).is_some())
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

/// `raw` trimmed of whitespace, or `None` when nothing is left.
fn trimmed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// A GPS coordinate as decimal degrees with its hemisphere (`51.500700 N`),
/// from exifkit's signed `degrees` and the `[positive, negative]` hemisphere
/// letters. A coordinate that does not decode (a zero denominator, a hemisphere
/// that is neither letter) renders as nothing, so a reduction removes it; one
/// without a reference tag renders without a hemisphere.
///
/// The reference must be the hemisphere letter alone: exifkit reads only its
/// first letter, so text after it would be kept by a reduction without
/// detection seeing it.
fn coordinate(
    exif: &Exif,
    degrees: Result<Option<f64>, ValueError>,
    reference: Tag,
    [positive, negative]: [char; 2],
) -> Option<String> {
    let degrees = degrees.ok()??;
    if exif.entry(reference).is_none() {
        return Some(format!("{degrees:.6}"));
    }
    let hemisphere = if degrees.is_sign_negative() {
        negative
    } else {
        positive
    };
    Some(format!("{:.6} {hemisphere}", degrees.abs()))
}

#[cfg(test)]
mod tests {
    use exifkit::ifd::Entry;
    use exifkit::tag::TagOf;
    use exifkit::value::Rational;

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
            Field::UserComment.render(&exif).as_deref(),
            Some("Jane Roe\nAnn Lee")
        );
    }

    /// A timestamp is surfaced in ISO 8601, and read back into EXIF's syntax
    /// only as a full date and time.
    #[test]
    fn a_timestamp_round_trips_through_iso_8601() {
        let mut exif = Exif::new();
        exif.set(
            TagOf::<String>::new(Tag::DATE_TIME_ORIGINAL),
            "2024:01:02 03:04:05",
        )
        .unwrap();
        assert_eq!(
            Field::DateTimeOriginal.render(&exif).as_deref(),
            Some("2024-01-02T03:04:05")
        );
        assert_eq!(
            exif_timestamp("2024-01-02T03:04:05").as_deref(),
            Some("2024:01:02 03:04:05")
        );
        assert_eq!(exif_timestamp("2024"), None);
        assert_eq!(exif_timestamp("[date_time]"), None);
    }

    fn gps(build: impl FnOnce(&mut Exif)) -> Exif {
        let mut exif = Exif::new();
        build(&mut exif);
        exif
    }

    fn dms(d: u32, m: u32, s: u32) -> Value {
        Value::Rational(vec![
            Rational::new(d, 1),
            Rational::new(m, 1),
            Rational::new(s, 1),
        ])
    }

    fn insert(exif: &mut Exif, tag: Tag, value: Value) {
        exif.insert(Entry::new(tag, value)).unwrap();
    }

    /// A coordinate renders in decimal degrees with its hemisphere, which the
    /// sign picks.
    #[test]
    fn a_coordinate_renders_with_its_hemisphere() {
        let exif = gps(|exif| {
            insert(exif, Tag::GPS_LATITUDE, dms(33, 51, 54));
            insert(exif, Tag::GPS_LATITUDE_REF, Value::ascii("S"));
            insert(exif, Tag::GPS_LONGITUDE, dms(151, 12, 0));
        });
        assert_eq!(
            Field::GpsLatitude.render(&exif).as_deref(),
            Some("33.865000 S")
        );
        assert_eq!(
            Field::GpsLongitude.render(&exif).as_deref(),
            Some("151.200000")
        );
    }

    /// A coordinate that does not decode is not surfaced, so a reduction
    /// removes it rather than keep a value detection never saw.
    #[test]
    fn an_undecodable_coordinate_renders_as_nothing() {
        let zero = gps(|exif| {
            insert(
                exif,
                Tag::GPS_LATITUDE,
                Value::Rational(vec![
                    Rational::new(51, 0),
                    Rational::new(0, 1),
                    Rational::new(0, 1),
                ]),
            );
        });
        assert_eq!(Field::GpsLatitude.render(&zero), None);
        let hemisphere = gps(|exif| {
            insert(exif, Tag::GPS_LATITUDE, dms(51, 0, 0));
            insert(exif, Tag::GPS_LATITUDE_REF, Value::ascii("X"));
        });
        assert_eq!(Field::GpsLatitude.render(&hemisphere), None);
    }
}
