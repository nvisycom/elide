//! Serial dates: a spreadsheet date is the count of days since an epoch, a
//! fraction for the time of day.

use elide_codec::extract::typed::{
    Date, IsoDateTime, OffsetRule, Precision, Precisions, Time, TimestampForm,
};
use jiff::Span;
use jiff::civil::date;

/// Seconds in a day.
const DAY: i64 = 86_400;

/// The dates a serial number holds: a day, or a time of it down to the second,
/// local, with no offset. A year or a month alone has no serial number.
pub(crate) const SERIAL_DATE: TimestampForm = TimestampForm::new(
    Precisions::through(Precision::Day, Precision::Second),
    OffsetRule::Forbidden,
);

/// The day a workbook's serial dates count from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Epoch {
    /// The 1900 system: day 1 is 1 January 1900, and day 60 is the
    /// 29 February 1900 that never was, kept for compatibility.
    Y1900,
    /// The 1904 system: day 0 is 1 January 1904.
    Y1904,
}

impl Epoch {
    /// The date day `days` falls on, or `None` for a day the epoch does not
    /// name.
    fn day(self, days: i64) -> Option<Date> {
        let start = match self {
            // Day 60 is the leap day the 1900 system counts but no calendar
            // has; before it, the count runs one day behind.
            Self::Y1900 if days == 60 || days < 1 => return None,
            Self::Y1900 if days < 60 => date(1899, 12, 31),
            Self::Y1900 => date(1899, 12, 30),
            Self::Y1904 if days < 0 => return None,
            Self::Y1904 => date(1904, 1, 1),
        };
        start.checked_add(Span::new().try_days(days).ok()?).ok()
    }

    /// The serial day `on` is, or `None` before the epoch.
    fn days(self, on: Date) -> Option<i64> {
        let (start, leap) = match self {
            Self::Y1900 => (date(1899, 12, 31), on >= date(1900, 3, 1)),
            Self::Y1904 => (date(1904, 1, 1), false),
        };
        let days = i64::from((on - start).get_days()) + i64::from(leap);
        (days >= i64::from(self == Self::Y1900)).then_some(days)
    }

    /// The date `number` names, a day for a whole number and a time to the
    /// second it falls in with a fraction, or `None` when it names none.
    pub(crate) fn iso(self, number: &str) -> Option<IsoDateTime> {
        let number: f64 = number.trim().parse().ok().filter(|n: &f64| n.is_finite())?;
        // A serial number is a count of days, within the years a date holds.
        #[allow(clippy::cast_possible_truncation)]
        let on = self.day(number.trunc() as i64)?;
        let fraction = number.fract();
        if fraction == 0.0 {
            return IsoDateTime::on(on, Precision::Day);
        }
        // The second the instant falls in, never a later one, so a coarser
        // generalization names the minute and hour it falls in too. A time
        // written to the second is stored a hair off it, by up to the
        // number's own rounding, which the slack takes back.
        #[allow(clippy::cast_precision_loss)]
        let slack = number.abs() * f64::EPSILON * DAY as f64;
        #[allow(clippy::cast_possible_truncation)]
        let seconds = ((fraction * DAY as f64 + slack).floor() as i64).min(DAY - 1);
        let time = Time::midnight()
            .checked_add(Span::new().seconds(seconds))
            .ok()?;
        IsoDateTime::with_time(on, time, Precision::Second, None)
    }

    /// The serial number of `at`, a date a [`SERIAL_DATE`] holds, or `None`
    /// before the epoch.
    pub(crate) fn serial(self, at: &IsoDateTime) -> Option<String> {
        let days = self.days(at.date())?;
        let Some(time) = at.time() else {
            return Some(days.to_string());
        };
        let seconds = i64::from(time.hour()) * 3600
            + i64::from(time.minute()) * 60
            + i64::from(time.second());
        #[allow(clippy::cast_precision_loss)]
        let serial = days as f64 + seconds as f64 / DAY as f64;
        Some(serial.to_string())
    }
}

#[cfg(test)]
mod tests {
    use elide_codec::extract::typed::{FieldKind, FieldValue};

    use super::*;

    /// The date `number` names, as text.
    fn iso(epoch: Epoch, number: &str) -> Option<String> {
        epoch.iso(number).map(|at| at.to_string())
    }

    /// The serial number of the date `text`, read as a serial date cell reads
    /// it.
    fn number(epoch: Epoch, text: &str) -> Option<String> {
        match FieldKind::Timestamp(SERIAL_DATE).read(text)? {
            FieldValue::Timestamp(at) => epoch.serial(&at),
            _ => None,
        }
    }

    #[test]
    fn a_whole_number_is_a_date() {
        assert_eq!(iso(Epoch::Y1900, "31850").as_deref(), Some("1987-03-14"));
        assert_eq!(number(Epoch::Y1900, "1987-03-14").as_deref(), Some("31850"));
        assert_eq!(iso(Epoch::Y1904, "0").as_deref(), Some("1904-01-01"));
    }

    #[test]
    fn a_number_past_every_date_names_none() {
        for epoch in [Epoch::Y1900, Epoch::Y1904] {
            assert_eq!(iso(epoch, "1000000000"), None);
            assert_eq!(iso(epoch, "1e300"), None);
        }
    }

    #[test]
    fn the_1900_system_keeps_its_missing_leap_day() {
        assert_eq!(iso(Epoch::Y1900, "59").as_deref(), Some("1900-02-28"));
        assert_eq!(iso(Epoch::Y1900, "60"), None);
        assert_eq!(iso(Epoch::Y1900, "61").as_deref(), Some("1900-03-01"));
        for days in ["1", "59", "61"] {
            let at = iso(Epoch::Y1900, days).unwrap();
            assert_eq!(number(Epoch::Y1900, &at).as_deref(), Some(days));
        }
    }

    #[test]
    fn a_fraction_is_the_time_of_day() {
        assert_eq!(
            iso(Epoch::Y1900, "31850.375").as_deref(),
            Some("1987-03-14T09:00:00")
        );
        assert_eq!(
            number(Epoch::Y1900, "1987-03-14T09:00:00").as_deref(),
            Some("31850.375")
        );
        assert_eq!(
            number(Epoch::Y1900, "1987-03-14T09").as_deref(),
            Some("31850.375")
        );
        assert_eq!(number(Epoch::Y1900, "1987"), None);
        assert_eq!(number(Epoch::Y1900, "1987-03-14T09:00:00Z"), None);
    }

    #[test]
    fn a_time_is_the_second_it_falls_in() {
        // 09:32:59.75 is in 09:32:59, not 09:33:00.
        assert_eq!(
            iso(Epoch::Y1900, "31850.397913773148").as_deref(),
            Some("1987-03-14T09:32:59")
        );
        // Every second past midnight (a whole day reads as its date),
        // written as a serial, reads back as itself.
        for second in 1..DAY {
            let time = Time::midnight()
                .checked_add(Span::new().seconds(second))
                .unwrap();
            let at = IsoDateTime::with_time(date(1987, 3, 14), time, Precision::Second, None)
                .unwrap()
                .to_string();
            let serial = number(Epoch::Y1900, &at).unwrap();
            assert_eq!(iso(Epoch::Y1900, &serial).as_deref(), Some(at.as_str()));
        }
        assert_eq!(number(Epoch::Y1900, "1987-03"), None);
    }
}
