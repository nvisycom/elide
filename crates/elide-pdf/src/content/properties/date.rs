//! The dates a document's properties hold: a PDF date in its document
//! information, an ISO 8601 date in its XMP.
//!
//! A PDF date (ISO 32000-2, 7.9.4) is `D:YYYYMMDDHHmmSSOHH'mm'`, each field
//! after the year optional but only with every field before it, the offset `Z`
//! or a sign and hours, with minutes if it has them. It is surfaced as the ISO
//! 8601 date it names, so detection reads it as it reads any date, and a new
//! value is written back as a PDF date.

use std::fmt;
use std::str::FromStr;

use elide_codec::extract::typed::{
    InvalidIsoDateTime, IsoDateTime, OffsetRule, Precision, Precisions, TimestampForm,
};

/// The dates a PDF date holds: a year, down to the second, a time's offset
/// from UTC if it has one.
pub(crate) const PDF_DATE: TimestampForm = TimestampForm::new(
    Precisions::through(Precision::Year, Precision::Second),
    OffsetRule::Optional,
);

/// The dates an XMP date holds (XMP Part 1, 8.2.1.1): W3CDTF's forms, a time's
/// offset from UTC if it has one, as XMP allows a local time.
pub(crate) const XMP_DATE: TimestampForm = TimestampForm::new(
    Precisions::through(Precision::Year, Precision::Fraction).without(Precision::Hour),
    OffsetRule::Optional,
);

/// A date in a PDF's syntax, `D:YYYYMMDDHHmmSSOHH'mm'`.
///
/// It reads a PDF date by rearranging its fields into ISO 8601 and reading
/// that ([`IsoDateTime`]), so every field is checked as a typed field checks a
/// date, and writes one from any date a [`PDF_DATE`] holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PdfDate(pub(crate) IsoDateTime);

impl FromStr for PdfDate {
    type Err = InvalidIsoDateTime;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.strip_prefix("D:").unwrap_or(text);
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        let (fields, offset) = text.split_at(digits);
        // Each field after the year, two digits, in ISO 8601's place.
        let separators = ["-", "-", "T", ":", ":"];
        let mut iso = fields.get(..4).ok_or(InvalidIsoDateTime)?.to_owned();
        let mut rest = &fields[4..];
        for separator in separators {
            if rest.is_empty() {
                break;
            }
            let field = rest.get(..2).ok_or(InvalidIsoDateTime)?;
            iso.push_str(separator);
            iso.push_str(field);
            rest = &rest[2..];
        }
        if !rest.is_empty() {
            return Err(InvalidIsoDateTime);
        }
        // `Z`, or a sign and hours with `'mm'` if it has minutes.
        match offset.as_bytes().first() {
            None => {}
            Some(b'Z') if offset.len() == 1 => iso.push('Z'),
            Some(b'+' | b'-') => {
                let (sign, zone) = offset.split_at(1);
                let zone = zone.trim_end_matches('\'').replace('\'', ":");
                iso.push_str(sign);
                iso.push_str(&zone);
                if zone.len() == 2 {
                    iso.push_str(":00");
                }
            }
            Some(_) => return Err(InvalidIsoDateTime),
        }
        iso.parse().map(Self)
    }
}

impl fmt::Display for PdfDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (date, time) = (self.0.date(), self.0.time().unwrap_or_default());
        // An offset follows the seconds: every field before it is written.
        let precision = match self.0.offset_minutes() {
            Some(_) => self.0.precision().max(Precision::Second),
            None => self.0.precision(),
        };
        write!(f, "D:{:04}", date.year())?;
        for (field, value) in [
            (Precision::Month, date.month()),
            (Precision::Day, date.day()),
            (Precision::Hour, time.hour()),
            (Precision::Minute, time.minute()),
            (Precision::Second, time.second()),
        ] {
            if precision >= field {
                write!(f, "{value:02}")?;
            }
        }
        match self.0.offset_minutes() {
            None => Ok(()),
            Some(0) => f.write_str("Z"),
            Some(minutes) => {
                let sign = if minutes < 0 { '-' } else { '+' };
                let minutes = minutes.unsigned_abs();
                write!(f, "{sign}{:02}'{:02}'", minutes / 60, minutes % 60)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pdf_date_reads_as_iso_and_writes_back() {
        for (pdf, iso_text) in [
            ("D:2024", "2024"),
            ("D:202401", "2024-01"),
            ("D:20240102", "2024-01-02"),
            ("D:2024010203", "2024-01-02T03"),
            ("D:20240102030405", "2024-01-02T03:04:05"),
            ("D:20240102030405Z", "2024-01-02T03:04:05Z"),
            ("D:20240102030405+01'00'", "2024-01-02T03:04:05+01:00"),
            ("D:20240102030405-05'30", "2024-01-02T03:04:05-05:30"),
            ("D:20240102030405+01", "2024-01-02T03:04:05+01:00"),
        ] {
            let at: PdfDate = pdf.parse().unwrap_or_else(|_| panic!("{pdf}"));
            assert_eq!(at.0.to_string(), iso_text, "{pdf}");
        }
        let at: IsoDateTime = "2024-01-02T03:04:05-05:30".parse().unwrap();
        assert_eq!(PdfDate(at).to_string(), "D:20240102030405-05'30'");
        let year: IsoDateTime = "2024".parse().unwrap();
        assert_eq!(PdfDate(year).to_string(), "D:2024");
        for (iso, pdf) in [
            ("2024-01-02T03:04+01:00", "D:20240102030400+01'00'"),
            ("2024-01-02T03Z", "D:20240102030000Z"),
            ("2024-01-02T03:04", "D:202401020304"),
        ] {
            let at: IsoDateTime = iso.parse().unwrap();
            assert_eq!(PdfDate(at).to_string(), pdf, "{iso}");
        }
    }

    #[test]
    fn what_is_no_pdf_date_reads_as_none() {
        for text in [
            "",
            "yesterday",
            "D:24",
            "D:20240230",
            "D:20241301",
            "D:2024010224",
            "D:20240102030460",
            "D:20240102030405+24'00'",
            "D:20240102030405X",
            "D:20240102030405++1",
            "D:20240102030405+01'+5'",
            "D:20240102030405+1",
            "D:20240102Z",
            "D:2024\u{e9}Jane Roe",
            "D:2024Z Jane Roe",
        ] {
            assert_eq!(text.parse::<PdfDate>(), Err(InvalidIsoDateTime), "{text}");
        }
    }
}
