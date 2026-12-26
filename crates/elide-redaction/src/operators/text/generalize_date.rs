//! [`GeneralizeDate`]: reduce a date or timestamp to a coarser granularity
//! (its year, say), keeping its analytical use while dropping
//! identifier-level detail.

use elide_core::entity::Entity;
use elide_core::modality::TextRedactable;
use elide_core::modality::text::TextReplacement;
use elide_core::redaction::{LeakProfile, Operator, Treatment};
use elide_core::{Component, Result};
use jiff::fmt::strtime::BrokenDownTime;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use self::DateGranularity::{Day, Hour, Minute, Month, Second, Year};
use self::Offset::{Absent, Basic, Extended};
use crate::operators::{Attempt, TryOperator};

/// How finely a date or time is written, coarse to fine.
///
/// The granularity a [`GeneralizeDate`] reduces a value to, and the
/// granularity a value was written at: a value is reduced only to one no
/// finer than its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "How coarse a generalized date becomes. A value is written back in the \
        syntax that read it, and only reduced to a granularity no finer than its own."
    )
)]
pub enum DateGranularity {
    /// The year alone: `1987-03-14` becomes `1987`. The HIPAA Safe Harbor
    /// default, §164.514(b)(2)(i)(C) keeps the year and drops the finer date
    /// elements.
    #[default]
    Year,
    /// The year and month: `1987-03-14` becomes `1987-03`.
    Month,
    /// The date: `1987-03-14T09:32:15` becomes `1987-03-14`.
    Day,
    /// The date and hour: `1987-03-14T09:32:15` becomes `1987-03-14T09`.
    Hour,
    /// The date, hour, and minute.
    Minute,
    /// The date and time to the second, any fraction dropped.
    Second,
}

/// A syntax a [`GeneralizeDate`] reads a date in, and writes it back in.
///
/// A slash order is named, never guessed: `03/04/1987` is a real date both
/// month first and day first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "The written date convention a date is read in and written back in. A \
        slash order is named, never guessed from the language: `03/04/1987` is a real date \
        either way (March 4 or April 3), so the policy states it."
    )
)]
pub enum DateSyntax {
    /// ISO 8601, to any granularity: `1987`, `1987-03`, `1987-03-14`,
    /// `1987-03-14T09`, `1987-03-14T09:32:15+02:00`. A `T`, `t`, or space
    /// separates the date from the time, and `Z` is a zero offset.
    Iso8601,
    /// Month first, with slashes: `03/14/1987`, `03/14/1987 09:32`. Coarser
    /// forms are `03/1987` and `1987`.
    MonthFirst,
    /// Day first, with slashes: `14/03/1987`, `14/03/1987 09:32`. Coarser forms
    /// are `03/1987` and `1987`.
    DayFirst,
}

/// The offset from UTC a [`Form`] writes after its time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Offset {
    /// No offset: a local time.
    Absent,
    /// `+02:00`.
    Extended,
    /// `+0200`.
    Basic,
}

/// One written form of a syntax: its granularity, its `strftime` layout, and
/// the offset it writes.
struct Form {
    granularity: DateGranularity,
    format: &'static str,
    offset: Offset,
}

const fn form(granularity: DateGranularity, format: &'static str, offset: Offset) -> Form {
    Form {
        granularity,
        format,
        offset,
    }
}

/// ISO 8601's forms. A time with seconds may carry a fraction, read and then
/// dropped.
const ISO8601: &[Form] = &[
    form(Year, "%Y", Absent),
    form(Month, "%Y-%m", Absent),
    form(Day, "%Y-%m-%d", Absent),
    form(Hour, "%Y-%m-%dT%H", Absent),
    form(Hour, "%Y-%m-%dT%H%:z", Extended),
    form(Hour, "%Y-%m-%dT%H%z", Basic),
    form(Minute, "%Y-%m-%dT%H:%M", Absent),
    form(Minute, "%Y-%m-%dT%H:%M%:z", Extended),
    form(Minute, "%Y-%m-%dT%H:%M%z", Basic),
    form(Second, "%Y-%m-%dT%H:%M:%S", Absent),
    form(Second, "%Y-%m-%dT%H:%M:%S%:z", Extended),
    form(Second, "%Y-%m-%dT%H:%M:%S%z", Basic),
    form(Second, "%Y-%m-%dT%H:%M:%S%.f", Absent),
    form(Second, "%Y-%m-%dT%H:%M:%S%.f%:z", Extended),
    form(Second, "%Y-%m-%dT%H:%M:%S%.f%z", Basic),
];

/// Month-first slash dates' forms, as the US writes them: `03/14/1987`.
const MONTH_FIRST: &[Form] = &[
    form(Year, "%Y", Absent),
    form(Month, "%m/%Y", Absent),
    form(Day, "%m/%d/%Y", Absent),
    form(Hour, "%m/%d/%Y %H", Absent),
    form(Minute, "%m/%d/%Y %H:%M", Absent),
    form(Second, "%m/%d/%Y %H:%M:%S", Absent),
    form(Second, "%m/%d/%Y %H:%M:%S%.f", Absent),
];

/// Day-first slash dates' forms, as most of Europe writes them: `14/03/1987`.
const DAY_FIRST: &[Form] = &[
    form(Year, "%Y", Absent),
    form(Month, "%m/%Y", Absent),
    form(Day, "%d/%m/%Y", Absent),
    form(Hour, "%d/%m/%Y %H", Absent),
    form(Minute, "%d/%m/%Y %H:%M", Absent),
    form(Second, "%d/%m/%Y %H:%M:%S", Absent),
    form(Second, "%d/%m/%Y %H:%M:%S%.f", Absent),
];

impl DateSyntax {
    /// The forms this syntax reads, the first of each granularity and offset
    /// the one it writes.
    fn forms(self) -> &'static [Form] {
        match self {
            Self::Iso8601 => ISO8601,
            Self::MonthFirst => MONTH_FIRST,
            Self::DayFirst => DAY_FIRST,
        }
    }

    /// `text` reduced to `granularity` in this syntax, or `None` when no form
    /// reads it, or it is coarser than `granularity`.
    fn reduce(self, text: &str, granularity: DateGranularity) -> Option<String> {
        let (text, zulu) = self.normalized(text.trim());
        let (read, mut parts) = self.forms().iter().find_map(|form| {
            let parts = BrokenDownTime::parse(form.format, &text).ok()?;
            // A day is checked against its month; a layout reads it alone.
            (parts.day().is_none() || parts.to_date().is_ok()).then_some((form, parts))
        })?;
        if read.granularity < granularity {
            return None;
        }
        let offset = if granularity >= Hour {
            read.offset
        } else {
            Absent
        };
        let target = self
            .forms()
            .iter()
            .find(|form| form.granularity == granularity && form.offset == offset)?;
        if granularity < Month {
            parts.set_month(None).ok()?;
        }
        if granularity < Day {
            parts.set_day(None).ok()?;
        }
        if granularity < Hour {
            parts.set_hour(None).ok()?;
        }
        if granularity < Minute {
            parts.set_minute(None).ok()?;
        }
        if granularity < Second {
            parts.set_second(None).ok()?;
        }
        let written = parts.to_string(target.format).ok()?;
        Some(match written.strip_suffix("+00:00") {
            Some(local) if zulu => format!("{local}Z"),
            _ => written,
        })
    }

    /// `text` as this syntax's forms read it, and whether it ended in `Z`:
    /// ISO 8601's `t` or space before the time read as `T`, and its `Z` as
    /// `+00:00`.
    fn normalized(self, text: &str) -> (String, bool) {
        let mut text = text.to_owned();
        if self != Self::Iso8601 {
            return (text, false);
        }
        if let Some(at) = text.get(10..11)
            && (at == "t" || at == " ")
        {
            text.replace_range(10..11, "T");
        }
        let zulu = text.ends_with(['Z', 'z']);
        if zulu {
            text.pop();
            text.push_str("+00:00");
        }
        (text, zulu)
    }
}

/// Reduces a date or timestamp to a coarser granularity, like its year.
///
/// It reads the value in the first of its [syntaxes] that reads it (ISO 8601
/// by default), keeps the parts down to the configured [`DateGranularity`],
/// and writes the result in the same syntax's form for that granularity:
/// `1987-03-14` reduces to `1987-03`, and `03/14/1987` to `03/1987`. That is
/// the shape HIPAA Safe Harbor §164.514(b)(2)(i)(C) asks of dates tied to a
/// person, the year kept and the finer parts gone, while the coarse value
/// analytics need (an age band, a cohort) survives.
///
/// A value coarser than the granularity asked for (a date asked for its
/// hour) is declined: a part it does not have is never filled in. An offset
/// from UTC is kept on a time, and dropped with it.
///
/// It is a [`TryOperator`]: a value no syntax reads, or one it cannot reduce,
/// is *declined*. Used directly as an [`Operator`] it erases a declined value
/// (the safe default); wrap it in [`WithFallback`] to choose another
/// treatment.
///
/// # Example
///
/// ```
/// # use elide_redaction::operators::{DateGranularity, DateSyntax, GeneralizeDate};
/// let year = GeneralizeDate::new(DateGranularity::Year);
/// assert_eq!(year.render("1987-03-14"), Some("1987".to_owned()));
/// assert_eq!(year.render("not a date"), None); // declined
///
/// let month = GeneralizeDate::new(DateGranularity::Month).with_syntaxes([DateSyntax::MonthFirst]);
/// assert_eq!(month.render("03/14/1987"), Some("03/1987".to_owned()));
/// ```
///
/// [syntaxes]: Self::with_syntaxes
/// [`WithFallback`]: crate::operators::WithFallback
#[derive(Debug, Clone, Component)]
#[component(name = "generalize_date", version = "2.0.0")]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(deny_unknown_fields))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "Reduces a date or timestamp to a coarser granularity, like its year.\n\
        \n\
        Reads the value in the first of the configured `syntaxes` that reads it \
        (ISO 8601 by default, to any granularity: `1987-03-14`, \
        `1987-03-14T09:32:15+02:00`; or month-first or day-first slashes), and \
        writes it at the configured `granularity` in that same syntax. This is the \
        shape HIPAA Safe Harbor \
        §164.514(b)(2)(i)(C) requires, dates reduced to the year, while keeping the \
        coarse value analytics need.\n\
        \n\
        A value that is not a date, or too imprecise for the granularity (a bare \
        date reduced to `hour`), is declined, and erased unless a fallback says \
        otherwise."
    )
)]
pub struct GeneralizeDate {
    /// The granularity a value is reduced to.
    #[cfg_attr(feature = "serde", serde(default))]
    granularity: DateGranularity,
    /// The syntaxes a value is read in, in order.
    #[cfg_attr(feature = "serde", serde(default = "iso8601"))]
    syntaxes: Vec<DateSyntax>,
}

#[cfg(feature = "serde")]
fn iso8601() -> Vec<DateSyntax> {
    vec![DateSyntax::Iso8601]
}

impl Default for GeneralizeDate {
    /// Reduce to the year, reading ISO 8601.
    fn default() -> Self {
        Self::new(Year)
    }
}

impl GeneralizeDate {
    /// A generalizer reducing to `granularity`, reading ISO 8601.
    pub fn new(granularity: DateGranularity) -> Self {
        Self {
            granularity,
            syntaxes: vec![DateSyntax::Iso8601],
        }
    }

    /// Read each value in the first of `syntaxes` that reads it, instead of
    /// ISO 8601 alone.
    #[must_use]
    pub fn with_syntaxes(mut self, syntaxes: impl IntoIterator<Item = DateSyntax>) -> Self {
        self.syntaxes = syntaxes.into_iter().collect();
        self
    }

    /// `text` reduced, written in the syntax that read it, or `None` when the
    /// operator declines: no syntax reads it, or it has no part at this
    /// granularity.
    pub fn render(&self, text: &str) -> Option<String> {
        self.syntaxes
            .iter()
            .find_map(|syntax| syntax.reduce(text, self.granularity))
    }
}

impl<M: TextRedactable> Operator<M> for GeneralizeDate {
    fn leak_profile(&self) -> LeakProfile {
        // The kept granularity (the year, say) survives; the finer parts are
        // gone. Some shape leaks: partial.
        LeakProfile::Partial
    }

    async fn anonymize(&self, entity: &Entity<M>, data: &M::Data) -> Result<Option<Treatment<M>>> {
        // Used on its own, a declined value erases, the safe default.
        Ok(Some(match self.try_anonymize(entity, data).await? {
            Attempt::Applied(treatment) => treatment,
            Attempt::Declined => {
                Treatment::new(TextReplacement::Removed.into(), LeakProfile::Irrecoverable)
            }
        }))
    }
}

impl<M: TextRedactable> TryOperator<M> for GeneralizeDate {
    async fn try_anonymize(
        &self,
        _entity: &Entity<M>,
        data: &M::Data,
    ) -> Result<Attempt<Treatment<M>>> {
        Ok(match self.render(data.as_ref()) {
            Some(text) => Attempt::Applied(Treatment::declared(
                self,
                M::Replacement::from(TextReplacement::replaced(text)),
            )),
            None => Attempt::Declined,
        })
    }
}

#[cfg(test)]
mod tests {
    use elide_codec::extract::typed::IsoDateTime;
    use elide_core::modality::text::{Text, TextData};
    use elide_core::redaction::OperatorFixture;

    use super::*;

    /// Every ISO 8601 date this writes, from a date a format surfaces, reads as
    /// a typed field's date, so a format can check it and write it in its own
    /// syntax.
    #[test]
    fn every_iso_date_it_writes_is_one_a_typed_field_reads() {
        for surfaced in [
            "1987-03-14",
            "1987-03-14T09:32:15",
            "1987-03-14T09:32:15Z",
            "1987-03-14T09:32:15+01:00",
            "1987-03-14T09:32:15.25-05:30",
        ] {
            for granularity in [Year, Month, Day, Hour, Minute, Second] {
                let Some(written) = to(granularity).render(surfaced) else {
                    continue;
                };
                let read: IsoDateTime = written
                    .parse()
                    .unwrap_or_else(|_| panic!("{surfaced} at {granularity:?}: {written}"));
                assert_eq!(read.to_string(), written, "{surfaced} at {granularity:?}");
            }
        }
    }

    fn to(granularity: DateGranularity) -> GeneralizeDate {
        GeneralizeDate::new(granularity)
    }

    #[test]
    fn each_granularity_keeps_its_parts() {
        let at = "1987-03-14T09:32:15";
        assert_eq!(to(Year).render(at).as_deref(), Some("1987"));
        assert_eq!(to(Month).render(at).as_deref(), Some("1987-03"));
        assert_eq!(to(Day).render(at).as_deref(), Some("1987-03-14"));
        assert_eq!(to(Hour).render(at).as_deref(), Some("1987-03-14T09"));
        assert_eq!(to(Minute).render(at).as_deref(), Some("1987-03-14T09:32"));
        assert_eq!(to(Year).render("  1987-03-14 ").as_deref(), Some("1987"));
    }

    #[test]
    fn a_value_coarser_than_asked_or_no_date_is_declined() {
        assert_eq!(to(Hour).render("1987-03-14"), None);
        assert_eq!(to(Day).render("1987-03"), None);
        assert_eq!(to(Year).render("not a date"), None);
        assert_eq!(to(Year).render("1987-02-30"), None);
    }

    #[test]
    fn iso_reads_every_time_separator_and_offset() {
        let hour = to(Hour);
        for text in [
            "1987-03-14T09:00:00",
            "1987-03-14t09:00:00",
            "1987-03-14 09:00:00",
            "1987-03-14T09:32",
            "1987-03-14T09:32:15.250",
        ] {
            assert_eq!(
                hour.render(text).as_deref(),
                Some("1987-03-14T09"),
                "{text}"
            );
        }
        assert_eq!(
            hour.render("1987-03-14T09:32:15+02:00").as_deref(),
            Some("1987-03-14T09+02:00")
        );
        assert_eq!(
            hour.render("1987-03-14T09:32+0200").as_deref(),
            Some("1987-03-14T09+0200")
        );
        assert_eq!(
            hour.render("2021-11-24T18:48:00.0000000Z").as_deref(),
            Some("2021-11-24T18Z")
        );
        // The offset goes with the time.
        assert_eq!(
            to(Year).render("2021-11-24T18:48:00Z").as_deref(),
            Some("2021")
        );
    }

    #[test]
    fn a_slash_date_reads_only_in_the_order_asked_for() {
        assert_eq!(to(Month).render("03/14/1987"), None);
        let month_first = to(Month).with_syntaxes([DateSyntax::Iso8601, DateSyntax::MonthFirst]);
        assert_eq!(month_first.render("04/03/1987").as_deref(), Some("04/1987"));
        assert_eq!(month_first.render("1987-03-14").as_deref(), Some("1987-03"));
        let day_first = to(Month).with_syntaxes([DateSyntax::DayFirst]);
        assert_eq!(day_first.render("04/03/1987").as_deref(), Some("03/1987"));
        assert_eq!(day_first.render("14/03/1987").as_deref(), Some("03/1987"));
    }

    #[test]
    fn a_slash_timestamp_reduces_to_the_hour() {
        let hour = to(Hour).with_syntaxes([DateSyntax::MonthFirst]);
        assert_eq!(
            hour.render("03/14/1987 09:32:15").as_deref(),
            Some("03/14/1987 09")
        );
        assert_eq!(
            hour.render("03/14/1987 09:32").as_deref(),
            Some("03/14/1987 09")
        );
        assert_eq!(hour.render("03/14/1987"), None);
    }

    #[tokio::test]
    async fn bare_operator_erases_a_declined_value() {
        let e = Entity::stub("date_of_birth", 0..8);
        let out =
            OperatorFixture::<Text>::replacement(&to(Year), &e, &TextData::new("someday")).await;
        assert_eq!(out, Some(TextReplacement::Removed));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn a_config_with_a_field_it_does_not_have_is_refused() {
        let config = r#"{"granularity":"month","syntaxes":["month_first"]}"#;
        let read: GeneralizeDate = serde_json::from_str(config).unwrap();
        assert_eq!(read.render("03/14/1987").as_deref(), Some("03/1987"));
        let style = r#"{"granularity":"year","style":"us"}"#;
        assert!(serde_json::from_str::<GeneralizeDate>(style).is_err());
    }
}
