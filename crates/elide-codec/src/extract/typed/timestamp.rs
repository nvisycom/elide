//! A date or time of some precision, as ISO 8601 writes it, and the forms a
//! typed field can hold it in.

use std::error::Error;
use std::fmt;
use std::iter::repeat_n;
use std::ops::RangeInclusive;
use std::str::FromStr;

use jiff::civil::{Date, Time};

/// How finely a date or time is written, coarse to fine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Precision {
    /// A year: `1987`.
    Year,
    /// A month: `1987-03`.
    Month,
    /// A day: `1987-03-14`.
    Day,
    /// An hour: `1987-03-14T09`.
    Hour,
    /// A minute: `1987-03-14T09:32`.
    Minute,
    /// A second: `1987-03-14T09:32:15`.
    Second,
    /// A fraction of a second: `1987-03-14T09:32:15.25`.
    Fraction,
}

impl Precision {
    /// The precision's bit in a [`Precisions`].
    const fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// A set of [`Precision`]s: those a field's syntax can write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Precisions(u8);

impl Precisions {
    /// Every precision from `coarsest` to `finest`, both included.
    #[must_use]
    pub const fn through(coarsest: Precision, finest: Precision) -> Self {
        let mut bits = 0;
        let mut index = coarsest as u8;
        while index <= finest as u8 {
            bits |= 1 << index;
            index += 1;
        }
        Self(bits)
    }

    /// `precision` alone.
    #[must_use]
    pub const fn only(precision: Precision) -> Self {
        Self(precision.bit())
    }

    /// This set without `precision`.
    #[must_use]
    pub const fn without(self, precision: Precision) -> Self {
        Self(self.0 & !precision.bit())
    }

    /// Whether the set holds `precision`.
    #[must_use]
    pub const fn contains(self, precision: Precision) -> bool {
        self.0 & precision.bit() != 0
    }
}

/// Whether a time carries its offset from UTC.
///
/// A date alone never carries one: an offset belongs to a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OffsetRule {
    /// A time carries one, as W3CDTF writes a time.
    Required,
    /// A time may carry one, as a PDF date or an XMP date may.
    Optional,
    /// A time carries none, as EXIF, ID3, and a spreadsheet write a local
    /// time.
    Forbidden,
}

/// The dates and times a typed field can hold: the precisions its syntax
/// writes, the first year it holds, whether a time carries its offset, and how
/// far that offset can be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TimestampForm {
    /// The precisions its syntax writes.
    pub precisions: Precisions,
    /// The first year it holds.
    pub min_year: i16,
    /// Whether a time carries its offset from UTC.
    pub offset: OffsetRule,
    /// The farthest a time's offset can be from UTC, in minutes, either way.
    pub max_offset: u16,
}

impl TimestampForm {
    /// The form of `precisions` from the year 0000, a time's offset as
    /// `offset` says, as far from UTC as ISO 8601 writes (23:59).
    #[must_use]
    pub const fn new(precisions: Precisions, offset: OffsetRule) -> Self {
        Self {
            precisions,
            min_year: 0,
            offset,
            max_offset: 23 * 60 + 59,
        }
    }

    /// This form from the year `year`: a `FILETIME` counts from 1601.
    #[must_use]
    pub const fn with_min_year(self, year: i16) -> Self {
        Self {
            min_year: year,
            ..self
        }
    }

    /// This form with a time's offset at most `minutes` from UTC: `xsd:dateTime`
    /// writes one within 14:00.
    #[must_use]
    pub const fn with_max_offset(self, minutes: u16) -> Self {
        Self {
            max_offset: minutes,
            ..self
        }
    }

    /// `text` as a date or time of this form, or `None` when it is none: not
    /// ISO 8601 ([`IsoDateTime`]), or not one this form holds ([`admits`]).
    ///
    /// [`admits`]: Self::admits
    #[must_use]
    pub fn read(&self, text: &str) -> Option<IsoDateTime> {
        text.parse().ok().filter(|value| self.admits(value))
    }

    /// Whether a field of this form can hold `value` as it is.
    #[must_use]
    pub fn admits(&self, value: &IsoDateTime) -> bool {
        let offset = match (value.has_time(), self.offset) {
            (false, _) | (true, OffsetRule::Optional) => true,
            (true, OffsetRule::Required) => value.offset.is_some(),
            (true, OffsetRule::Forbidden) => value.offset.is_none(),
        };
        let near = value
            .offset
            .is_none_or(|minutes| minutes.unsigned_abs() <= self.max_offset);
        self.precisions.contains(value.precision)
            && value.date.year() >= self.min_year
            && offset
            && near
    }
}

/// A date or time of some precision, with its offset from UTC when it has
/// one, as ISO 8601 writes it.
///
/// It reads only ISO 8601's own forms, each field its exact width and within
/// its range:
///
/// ```text
/// YYYY | YYYY-MM | YYYY-MM-DD
/// YYYY-MM-DDThh[:mm[:ss[.s+]]][TZD]        TZD = Z | ±hh:mm | ±hhmm
/// ```
///
/// So an unpadded field, a leap second, an offset to the second or past 23
/// hours, or anything a lenient parser would make a date of, is no date. It
/// writes the same forms, an offset of zero as `Z`. Fields coarser than its
/// precision read as their first: a year is its 1 January.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IsoDateTime {
    /// The date, its month and day the first where it has none.
    date: Date,
    /// The time, midnight where it has none.
    time: Time,
    /// How finely it is written.
    precision: Precision,
    /// How many digits its fraction of a second is written in, where it has
    /// one.
    fraction_digits: u8,
    /// Its offset from UTC in minutes east, where it has one.
    offset: Option<i16>,
}

impl IsoDateTime {
    /// The date `date`, written to `precision`: a year, a month, or a day.
    ///
    /// Returns `None` for a finer precision, which [`with_time`] makes, or a
    /// year before 0000, which ISO 8601 writes in no four digits.
    ///
    /// [`with_time`]: Self::with_time
    #[must_use]
    pub fn on(date: Date, precision: Precision) -> Option<Self> {
        if precision > Precision::Day || date.year() < 0 {
            return None;
        }
        let date = match precision {
            Precision::Year => date.first_of_year(),
            Precision::Month => date.first_of_month(),
            _ => date,
        };
        Some(Self {
            date,
            time: Time::midnight(),
            precision,
            fraction_digits: 0,
            offset: None,
        })
    }

    /// The time `time` on `date`, written to `precision` (an hour, a minute,
    /// a second, or a fraction of one, in milliseconds), `offset_minutes` east
    /// of UTC where it has an offset.
    ///
    /// Returns `None` for a coarser precision, which [`on`] makes, a year
    /// before 0000, or an offset of a day or more.
    ///
    /// [`on`]: Self::on
    #[must_use]
    pub fn with_time(
        date: Date,
        time: Time,
        precision: Precision,
        offset_minutes: Option<i16>,
    ) -> Option<Self> {
        let offset = offset_minutes.is_some_and(|minutes| minutes.unsigned_abs() >= 24 * 60);
        if precision < Precision::Hour || date.year() < 0 || offset {
            return None;
        }
        let time = match precision {
            Precision::Hour => Time::new(time.hour(), 0, 0, 0).ok()?,
            Precision::Minute => Time::new(time.hour(), time.minute(), 0, 0).ok()?,
            Precision::Second => time.with().subsec_nanosecond(0).build().ok()?,
            _ => time,
        };
        // A fraction is written to the millisecond, microsecond, or
        // nanosecond, the first that holds it exactly.
        let fraction_digits = match (precision, time.subsec_nanosecond()) {
            (Precision::Fraction, nanos) if nanos % 1_000_000 == 0 => 3,
            (Precision::Fraction, nanos) if nanos % 1_000 == 0 => 6,
            (Precision::Fraction, _) => 9,
            _ => 0,
        };
        Some(Self {
            date,
            time,
            precision,
            fraction_digits,
            offset: offset_minutes,
        })
    }

    /// The date, its month and day the first where it has none.
    #[must_use]
    pub const fn date(&self) -> Date {
        self.date
    }

    /// The time, or `None` for a date alone.
    #[must_use]
    pub fn time(&self) -> Option<Time> {
        self.has_time().then_some(self.time)
    }

    /// How finely it is written.
    #[must_use]
    pub const fn precision(&self) -> Precision {
        self.precision
    }

    /// Its offset from UTC in minutes east, or `None` where it has none.
    #[must_use]
    pub const fn offset_minutes(&self) -> Option<i16> {
        self.offset
    }

    /// Whether it carries a time.
    fn has_time(&self) -> bool {
        self.precision >= Precision::Hour
    }
}

/// The error of reading text that is no ISO 8601 date or time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidIsoDateTime;

impl fmt::Display for InvalidIsoDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not an ISO 8601 date or time")
    }
}

impl Error for InvalidIsoDateTime {}

impl FromStr for IsoDateTime {
    type Err = InvalidIsoDateTime;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        read(text.as_bytes()).ok_or(InvalidIsoDateTime)
    }
}

impl fmt::Display for IsoDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (date, time) = (self.date, self.time);
        write!(f, "{:04}", date.year())?;
        if self.precision >= Precision::Month {
            write!(f, "-{:02}", date.month())?;
        }
        if self.precision >= Precision::Day {
            write!(f, "-{:02}", date.day())?;
        }
        if self.precision >= Precision::Hour {
            write!(f, "T{:02}", time.hour())?;
        }
        if self.precision >= Precision::Minute {
            write!(f, ":{:02}", time.minute())?;
        }
        if self.precision >= Precision::Second {
            write!(f, ":{:02}", time.second())?;
        }
        if self.precision == Precision::Fraction {
            let digits = usize::from(self.fraction_digits);
            let nanos = format!("{:09}", time.subsec_nanosecond());
            write!(f, ".{}", &nanos[..digits])?;
        }
        match self.offset {
            None => Ok(()),
            Some(0) => f.write_str("Z"),
            Some(minutes) => {
                let sign = if minutes < 0 { '-' } else { '+' };
                let minutes = minutes.unsigned_abs();
                write!(f, "{sign}{:02}:{:02}", minutes / 60, minutes % 60)
            }
        }
    }
}

/// `text` read as ISO 8601, or `None` when it is none of its forms.
fn read(mut text: &[u8]) -> Option<IsoDateTime> {
    let text = &mut text;
    let year = field(text, 4, 0..=9999)?;
    let month = if eat(text, b'-') {
        field(text, 2, 1..=12)?
    } else {
        return finish(text, year, 1, 1, Precision::Year);
    };
    let day = if eat(text, b'-') {
        field(text, 2, 1..=31)?
    } else {
        return finish(text, year, month, 1, Precision::Month);
    };
    if !eat(text, b'T') {
        return finish(text, year, month, day, Precision::Day);
    }
    let date = calendar(year, month, day)?;
    let hour = field(text, 2, 0..=23)?;
    let mut time = (hour, 0, 0, 0);
    let mut precision = Precision::Hour;
    let mut fraction_digits = 0;
    if eat(text, b':') {
        time.1 = field(text, 2, 0..=59)?;
        precision = Precision::Minute;
        if eat(text, b':') {
            time.2 = field(text, 2, 0..=59)?;
            precision = Precision::Second;
            if eat(text, b'.') {
                (time.3, fraction_digits) = fraction(text)?;
                precision = Precision::Fraction;
            }
        }
    }
    let offset = offset(text)?;
    if !text.is_empty() {
        return None;
    }
    let (hour, minute, second, nanos) = time;
    let time = Time::new(
        i8::try_from(hour).ok()?,
        i8::try_from(minute).ok()?,
        i8::try_from(second).ok()?,
        nanos,
    )
    .ok()?;
    Some(IsoDateTime {
        date,
        time,
        precision,
        fraction_digits,
        offset,
    })
}

/// The date `year`-`month`-`day` of `precision`, when nothing follows it in
/// `text`.
fn finish(
    text: &[u8],
    year: u16,
    month: u16,
    day: u16,
    precision: Precision,
) -> Option<IsoDateTime> {
    text.is_empty().then_some(())?;
    IsoDateTime::on(calendar(year, month, day)?, precision)
}

/// The date `year`-`month`-`day`, when it exists: no 30 February.
fn calendar(year: u16, month: u16, day: u16) -> Option<Date> {
    Date::new(
        i16::try_from(year).ok()?,
        i8::try_from(month).ok()?,
        i8::try_from(day).ok()?,
    )
    .ok()
}

/// Take an offset from UTC, in minutes east, from the front of `text`: `Z`,
/// `±hh:mm`, or `±hhmm`. `Some(None)` where there is none.
fn offset(text: &mut &[u8]) -> Option<Option<i16>> {
    if eat(text, b'Z') {
        return Some(Some(0));
    }
    let sign = if eat(text, b'+') {
        1
    } else if eat(text, b'-') {
        -1
    } else {
        return Some(None);
    };
    let hours = field(text, 2, 0..=23)?;
    eat(text, b':');
    let minutes = field(text, 2, 0..=59)?;
    let total = i16::try_from(hours * 60 + minutes).ok()?;
    Some(Some(sign * total))
}

/// Take a fraction of a second, its nanoseconds and how many digits it is
/// written in (one to nine), from the front of `text`.
fn fraction(text: &mut &[u8]) -> Option<(i32, u8)> {
    let count = text.iter().take_while(|byte| byte.is_ascii_digit()).count();
    if !(1..=9).contains(&count) {
        return None;
    }
    let nanos = text[..count]
        .iter()
        .chain(repeat_n(&b'0', 9 - count))
        .fold(0, |nanos, digit| nanos * 10 + i32::from(digit - b'0'));
    *text = &text[count..];
    Some((nanos, u8::try_from(count).ok()?))
}

/// Take a field of exactly `width` digits within `range` from the front of
/// `text`.
fn field(text: &mut &[u8], width: usize, range: RangeInclusive<u16>) -> Option<u16> {
    let digits = text.get(..width)?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let value = digits
        .iter()
        .fold(0, |value, digit| value * 10 + u16::from(digit - b'0'));
    *text = &text[width..];
    range.contains(&value).then_some(value)
}

/// Take `byte` from the front of `text`, returning whether it was there.
fn eat(text: &mut &[u8], byte: u8) -> bool {
    match text.split_first() {
        Some((&first, rest)) if first == byte => {
            *text = rest;
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Option<IsoDateTime> {
        text.parse().ok()
    }

    #[test]
    fn each_form_reads_and_writes_back_as_it_was() {
        for text in [
            "2024",
            "2024-01",
            "2024-01-02",
            "2024-02-29",
            "2024-01-02T03",
            "2024-01-02T03Z",
            "2024-01-02T03:04",
            "2024-01-02T03:04+01:00",
            "2024-01-02T03:04:05",
            "2024-01-02T03:04:05-05:30",
            "2024-01-02T03:04:05.5Z",
            "2024-01-02T23:59:59.000000001+23:59",
        ] {
            let value = read(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(value.to_string(), text);
        }
    }

    #[test]
    fn an_offset_reads_in_either_spelling_and_writes_extended() {
        assert_eq!(
            read("2024-01-02T03:04+0100").unwrap().to_string(),
            "2024-01-02T03:04+01:00"
        );
        assert_eq!(
            read("2024-01-02T03:04+00:00").unwrap().to_string(),
            "2024-01-02T03:04Z"
        );
    }

    #[test]
    fn what_is_not_one_of_its_forms_is_no_date() {
        for text in [
            "",
            "never",
            "24",
            "2024-1-2",
            "2024-13",
            "2024-02-30",
            "2023-02-29",
            "2024Z",
            "2024-01-02Z",
            "2024-01-02T3",
            "2024-01-02T24",
            "2024-01-02T03:60",
            "2024-01-02T03:04:60",
            "2024-01-02T03:04:05.",
            "2024-01-02T03:04:05.1234567890",
            "2024-01-02T03:04:05+01:00:30",
            "2024-01-02T03:04:05+24:00",
            "2024-01-02T03:04:05+01:60",
            "2024-01-02 03:04",
            "2024-01-02t03:04",
            "2024-01-02T03:04Zjunk",
            "+2024-01-02",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }

    #[test]
    fn a_form_admits_its_precisions_and_offsets() {
        let w3cdtf = TimestampForm::new(
            Precisions::through(Precision::Year, Precision::Fraction).without(Precision::Hour),
            OffsetRule::Required,
        );
        let admits = |text: &str| w3cdtf.admits(&read(text).unwrap());
        assert!(admits("2024"));
        assert!(admits("2024-01-02T03:04Z"));
        assert!(!admits("2024-01-02T03Z"));
        assert!(!admits("2024-01-02T03:04"));

        let local = TimestampForm::new(Precisions::only(Precision::Second), OffsetRule::Forbidden);
        assert!(local.admits(&read("2024-01-02T03:04:05").unwrap()));
        assert!(!local.admits(&read("2024-01-02T03:04:05Z").unwrap()));
        assert!(!local.admits(&read("2024-01-02").unwrap()));
    }

    #[test]
    fn a_value_built_from_parts_writes_at_its_precision() {
        let date = Date::constant(1987, 3, 14);
        let time = Time::constant(9, 32, 15, 250_000_000);
        assert_eq!(
            IsoDateTime::on(date, Precision::Year).unwrap().to_string(),
            "1987"
        );
        let at = |precision, offset| {
            IsoDateTime::with_time(date, time, precision, offset)
                .unwrap()
                .to_string()
        };
        assert_eq!(at(Precision::Hour, None), "1987-03-14T09");
        assert_eq!(
            at(Precision::Second, Some(-300)),
            "1987-03-14T09:32:15-05:00"
        );
        assert_eq!(at(Precision::Fraction, Some(0)), "1987-03-14T09:32:15.250Z");
        assert_eq!(IsoDateTime::on(date, Precision::Second), None);
        let before = Date::constant(-1, 1, 1);
        assert_eq!(IsoDateTime::on(before, Precision::Year), None);
        assert_eq!(
            IsoDateTime::with_time(before, time, Precision::Hour, None),
            None
        );
        assert_eq!(
            IsoDateTime::with_time(date, time, Precision::Day, None),
            None
        );
        for offset in [24 * 60, -24 * 60, i16::MIN, i16::MAX] {
            let at = IsoDateTime::with_time(date, time, Precision::Hour, Some(offset));
            assert_eq!(at, None, "{offset}");
        }
        assert!(
            IsoDateTime::with_time(date, time, Precision::Hour, Some(-(23 * 60 + 59))).is_some()
        );
    }

    #[test]
    fn a_fraction_built_from_parts_reads_back_as_it_was() {
        let date = Date::constant(1987, 3, 14);
        for (nanos, text) in [
            (250_000_000, "1987-03-14T09:32:15.250"),
            (250_500_000, "1987-03-14T09:32:15.250500"),
            (250_000_001, "1987-03-14T09:32:15.250000001"),
        ] {
            let time = Time::constant(9, 32, 15, nanos);
            let at = IsoDateTime::with_time(date, time, Precision::Fraction, None).unwrap();
            assert_eq!(at.to_string(), text);
            assert_eq!(text.parse::<IsoDateTime>().unwrap(), at);
        }
    }

    #[test]
    fn a_form_holds_no_year_before_its_first() {
        let form = TimestampForm::new(
            Precisions::through(Precision::Year, Precision::Day),
            OffsetRule::Optional,
        );
        let year = |text: &str| text.parse::<IsoDateTime>().unwrap();
        assert!(form.admits(&year("0000")));
        let filetime = form.with_min_year(1601);
        assert!(!filetime.admits(&year("1600-12-31")));
        assert!(filetime.admits(&year("1601")));
    }
}
