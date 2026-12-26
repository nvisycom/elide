//! Which cell styles show a number as a date, and the day a workbook's dates
//! count from.
//!
//! A spreadsheet date is a number, the days since an epoch, that its cell's
//! style formats as a date. The style is the cell's `s`, an index into the
//! `cellXfs` of `xl/styles.xml`, each naming a number format: a built-in one
//! by id, or one the workbook defines in `numFmts` by its format code. The
//! epoch is 1900 unless `xl/workbook.xml` sets `date1904`.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::num::ParseIntError;
use std::ops::RangeInclusive;
use std::str::FromStr;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use super::decoded_attribute;
use super::serial::Epoch;

/// The built-in number formats that show a date or a time: the standard
/// ones (14 to 22, 45, 47) and the East Asian locale ones (27 to 36, 50 to
/// 58). Format 46, `[h]:mm:ss`, is an elapsed time, not a date.
const DATE_FORMATS: [RangeInclusive<u32>; 5] = [14..=22, 27..=36, 45..=45, 47..=47, 50..=58];

/// A cell's style: its `s`, an index into the `cellXfs` of `xl/styles.xml`.
/// A cell without `s` has the first style, the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CellStyle(u32);

impl From<u32> for CellStyle {
    fn from(index: u32) -> Self {
        Self(index)
    }
}

impl FromStr for CellStyle {
    type Err = ParseIntError;

    /// The style an `s` attribute's decoded value names.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.trim().parse().map(Self)
    }
}

/// The cell styles of a workbook, and the number formats it defines, enough
/// to tell which numbers a style shows as dates.
#[derive(Debug, Default)]
pub(crate) struct DateStyles {
    /// Each cell style's number format id, by style index.
    cell_formats: Vec<u32>,
    /// The number formats the workbook defines in `numFmts`, by id.
    custom: HashMap<u32, Vec<Section>>,
}

impl DateStyles {
    /// The styles `xml` (`xl/styles.xml`) defines. A part that cannot be read
    /// names none, so every number is read as a number.
    pub(crate) fn parse(xml: &str) -> Self {
        let mut reader = Reader::from_str(xml);
        let mut styles = Self::default();
        // A `numFmt` or `xf` counts only in its own list: a differential
        // format (`dxfs`) and a style's base (`cellStyleXfs`) hold them too.
        let mut list = None;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => match e.local_name().as_ref() {
                    "numFmts" => list = Some(List::NumberFormats),
                    "cellXfs" => list = Some(List::CellStyles),
                    _ => styles.read(&e, list),
                },
                Ok(Event::Empty(e)) => styles.read(&e, list),
                Ok(Event::End(e)) if matches!(e.local_name().as_ref(), "numFmts" | "cellXfs") => {
                    list = None;
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        styles
    }

    /// Record `e` when it is a number format or a cell style of the `list` it
    /// is in.
    fn read(&mut self, e: &BytesStart<'_>, list: Option<List>) {
        match (e.local_name().as_ref(), list) {
            ("numFmt", Some(List::NumberFormats)) => {
                if let (Some(id), Some(code)) = (number(e, "numFmtId"), attribute(e, "formatCode"))
                {
                    self.custom.insert(id, sections(&code));
                }
            }
            ("xf", Some(List::CellStyles)) => {
                self.cell_formats.push(number(e, "numFmtId").unwrap_or(0));
            }
            _ => {}
        }
    }

    /// Whether the cell `style` shows `value` as a date: a format's conditions
    /// pick the section that shows a value, so one style can show one number
    /// as a date and another as a number.
    pub(crate) fn is_date(&self, style: CellStyle, value: f64) -> bool {
        let Some(&id) = usize::try_from(style.0)
            .ok()
            .and_then(|index| self.cell_formats.get(index))
        else {
            return false;
        };
        match self.custom.get(&id) {
            Some(sections) => section(sections, value).is_some_and(|section| section.date),
            None => DATE_FORMATS.iter().any(|range| range.contains(&id)),
        }
    }
}

/// The epoch a workbook's dates count from: 1904 when `xml`
/// (`xl/workbook.xml`) sets `date1904`, else 1900.
pub(crate) fn epoch(xml: &str) -> Epoch {
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) if e.local_name().as_ref() == "workbookPr" => {
                let on =
                    attribute(&e, "date1904").is_some_and(|value| value == "1" || value == "true");
                return if on { Epoch::Y1904 } else { Epoch::Y1900 };
            }
            Ok(Event::Eof) | Err(_) => return Epoch::Y1900,
            _ => {}
        }
    }
}

/// The list of `xl/styles.xml` an element is read in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum List {
    /// `numFmts`, the number formats the workbook defines.
    NumberFormats,
    /// `cellXfs`, the cell styles a cell's `s` indexes.
    CellStyles,
}

/// One `;`-separated section of a number format code.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Section {
    /// The condition the section shows a value under (`[>=40000]`), if it
    /// names one.
    condition: Option<Condition>,
    /// Whether the section shows a date or a time.
    date: bool,
}

/// A number format section's condition: a comparison with a bound.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Condition {
    /// How the value compares with the bound.
    operator: Operator,
    /// The bound the value is compared with.
    bound: f64,
}

/// The comparison of a number format condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operator {
    /// `<`
    Less,
    /// `<=`
    LessOrEqual,
    /// `=`
    Equal,
    /// `<>`
    NotEqual,
    /// `>=`
    GreaterOrEqual,
    /// `>`
    Greater,
}

impl Condition {
    /// The condition a bracket's text (`>=40000`) names, if it names one. The
    /// two-character operators come first, so `<=` is not read as `<`.
    fn parse(text: &str) -> Option<Self> {
        let (operator, bound) = [
            ("<>", Operator::NotEqual),
            ("<=", Operator::LessOrEqual),
            (">=", Operator::GreaterOrEqual),
            ("<", Operator::Less),
            (">", Operator::Greater),
            ("=", Operator::Equal),
        ]
        .into_iter()
        .find_map(|(prefix, operator)| text.strip_prefix(prefix).map(|bound| (operator, bound)))?;
        let bound = bound.trim().parse().ok()?;
        Some(Self { operator, bound })
    }

    /// Whether `value` meets the condition.
    fn holds(self, value: f64) -> bool {
        let Some(order) = value.partial_cmp(&self.bound) else {
            return false;
        };
        match self.operator {
            Operator::Less => order.is_lt(),
            Operator::LessOrEqual => order.is_le(),
            Operator::Equal => order.is_eq(),
            Operator::NotEqual => order.is_ne(),
            Operator::GreaterOrEqual => order.is_ge(),
            Operator::Greater => order.is_gt(),
        }
    }
}

/// The section of a format's `sections` that shows `value`. With conditions,
/// the first whose condition holds, a section without one taking any value
/// left; without, the first shows a positive value, the second a negative
/// one, and the third zero, the first showing what a missing one would. A
/// fourth section shows text, never a number.
fn section(sections: &[Section], value: f64) -> Option<&Section> {
    let numeric = &sections[..sections.len().min(3)];
    if numeric.iter().any(|section| section.condition.is_some()) {
        return numeric.iter().find(|section| {
            section
                .condition
                .is_none_or(|condition| condition.holds(value))
        });
    }
    let index = match value.partial_cmp(&0.0)? {
        Ordering::Greater => 0,
        Ordering::Less => 1,
        Ordering::Equal => 2,
    };
    numeric.get(index).or(numeric.first())
}

/// The sections of a number format's `code`, split at each `;` outside a
/// literal. A section shows a date or a time when it holds a date or time
/// part once its literals (quoted text, escaped characters, bracketed colours,
/// locales, and conditions) are set aside. An elapsed time (`[h]:mm`) is a
/// duration, not a date.
fn sections(code: &str) -> Vec<Section> {
    let mut sections = Vec::new();
    let mut condition = None;
    let mut elapsed = false;
    let mut parts = String::new();
    let mut chars = code.chars();
    loop {
        let next = chars.next();
        match next {
            None | Some(';') => {
                let date = !elapsed
                    && (parts.contains(['y', 'd', 'h', 's'])
                        || (parts.contains('m') && !parts.contains(['0', '#'])));
                sections.push(Section { condition, date });
                if next.is_none() {
                    return sections;
                }
                (condition, elapsed) = (None, false);
                parts.clear();
            }
            Some('"') => {
                for c in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                }
            }
            Some('\\' | '_' | '*') => {
                chars.next();
            }
            Some('[') => {
                let bracket: String = chars.by_ref().take_while(|&c| c != ']').collect();
                let lower = bracket.to_ascii_lowercase();
                if matches!(lower.as_str(), "h" | "hh" | "m" | "mm" | "s" | "ss") {
                    elapsed = true;
                } else if let Some(parsed) = Condition::parse(&bracket) {
                    condition = Some(parsed);
                }
            }
            Some(c) => parts.push(c.to_ascii_lowercase()),
        }
    }
}

/// The decoded value of `e`'s attribute `name`.
fn attribute(e: &BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|attr| attr.key.local_name().as_ref() == name)
        .and_then(|attr| decoded_attribute(&attr.value).ok())
}

/// The attribute `name` of `e` as a number.
fn number(e: &BytesStart<'_>, name: &str) -> Option<u32> {
    attribute(e, name)?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the format `code` shows `value` as a date.
    fn shows_as_date(code: &str, value: f64) -> bool {
        section(&sections(code), value).is_some_and(|section| section.date)
    }

    #[test]
    fn a_format_code_is_a_date_by_its_parts() {
        for code in [
            "yyyy-mm-dd",
            "d/m/yy",
            "mmm yyyy",
            "h:mm AM/PM",
            "[$-409]dd mmm",
            "dd\"th\"",
            "\"as of; \"yyyy-mm-dd",
            "yyyy\\;0",
            "yyyy-mm-dd;0",
        ] {
            assert!(shows_as_date(code, 31850.0), "{code}");
        }
        for code in [
            "0.00",
            "#,##0",
            "\"day\" 0",
            "[h]:mm:ss",
            "[Red]0.0",
            "@",
            "General",
            "0;\"yyyy\"",
        ] {
            assert!(!shows_as_date(code, 31850.0), "{code}");
        }
    }

    #[test]
    fn a_condition_picks_the_section_a_value_shows_in() {
        let code = "[>=40000]0;yyyy-mm-dd";
        assert!(shows_as_date(code, 31850.0));
        assert!(!shows_as_date(code, 45000.0));
        let code = "[<40000]yyyy-mm-dd;[<=45000]0.0;mmm yyyy";
        assert!(shows_as_date(code, 31850.0));
        assert!(!shows_as_date(code, 45000.0));
        assert!(shows_as_date(code, 45001.0));
        assert!(shows_as_date("[<>0]yyyy;0", 31850.0));
        assert!(!shows_as_date("[=31850]0;yyyy", 31850.0));
    }

    #[test]
    fn without_conditions_zero_shows_in_the_third_section() {
        assert!(shows_as_date("yyyy;0;0", 31850.0));
        assert!(!shows_as_date("yyyy;0;0", 0.0));
        assert!(shows_as_date("yyyy;0", 0.0));
    }

    #[test]
    fn a_cell_style_is_a_date_by_its_number_format() {
        let styles = DateStyles::parse(
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
                <numFmts count="2"><numFmt numFmtId="164" formatCode="yyyy-mm-dd"/><numFmt numFmtId="165" formatCode="0.0%"/></numFmts>
                <cellStyleXfs count="1"><xf numFmtId="14"/></cellStyleXfs>
                <cellXfs count="5"><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="164"/><xf numFmtId="165"/><xf numFmtId="46"/></cellXfs>
                <dxfs count="1"><dxf><numFmt numFmtId="164" formatCode="0.00"/></dxf></dxfs>
            </styleSheet>"#,
        );
        assert_eq!(
            (0..6)
                .map(|index| styles.is_date(CellStyle::from(index), 31850.0))
                .collect::<Vec<_>>(),
            [false, true, true, false, false, false]
        );
    }

    #[test]
    fn the_epoch_is_1904_only_when_the_workbook_says_so() {
        assert_eq!(
            epoch(r#"<workbook><workbookPr date1904="1"/></workbook>"#),
            Epoch::Y1904
        );
        assert_eq!(
            epoch(r#"<workbook><workbookPr defaultThemeVersion="1"/></workbook>"#),
            Epoch::Y1900
        );
        assert_eq!(epoch("<workbook/>"), Epoch::Y1900);
    }
}
