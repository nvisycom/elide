//! Which cell styles show a number as a date, and the day a workbook's dates
//! count from.
//!
//! A spreadsheet date is a number, the days since an epoch, that its cell's
//! style formats as a date. The style is the cell's `s`, an index into the
//! `cellXfs` of `xl/styles.xml`, each naming a number format: a built-in one
//! by id, or one the workbook defines in `numFmts` by its format code. The
//! epoch is 1900 unless `xl/workbook.xml` sets `date1904`.

use std::collections::HashMap;
use std::ops::RangeInclusive;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use super::decoded_attribute;
use super::serial::Epoch;

/// The built-in number formats that show a date or a time: the standard
/// ones (14 to 22, 45, 47) and the East Asian locale ones (27 to 36, 50 to
/// 58). Format 46, `[h]:mm:ss`, is an elapsed time, not a date.
const DATE_FORMATS: [RangeInclusive<u32>; 5] = [14..=22, 27..=36, 45..=45, 47..=47, 50..=58];

/// The cell styles of a workbook that show their number as a date.
#[derive(Debug, Default)]
pub(crate) struct DateStyles(Vec<bool>);

impl DateStyles {
    /// The date styles `xml` (`xl/styles.xml`) defines. A part that cannot be
    /// read names none, so every number is read as a number.
    pub(crate) fn parse(xml: &str) -> Self {
        let mut reader = Reader::from_str(xml);
        let mut custom: HashMap<u32, bool> = HashMap::new();
        let mut cell_formats: Vec<u32> = Vec::new();
        let mut in_cell_formats = false;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) if e.local_name().as_ref() == "cellXfs" => {
                    in_cell_formats = true;
                }
                Ok(Event::End(e)) if e.local_name().as_ref() == "cellXfs" => {
                    in_cell_formats = false;
                }
                Ok(Event::Start(e) | Event::Empty(e)) => match e.local_name().as_ref() {
                    "numFmt" => {
                        if let (Some(id), Some(code)) =
                            (number(&e, "numFmtId"), attribute(&e, "formatCode"))
                        {
                            custom.insert(id, is_date_code(&code));
                        }
                    }
                    "xf" if in_cell_formats => {
                        cell_formats.push(number(&e, "numFmtId").unwrap_or(0));
                    }
                    _ => {}
                },
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        Self(
            cell_formats
                .into_iter()
                .map(|id| {
                    custom
                        .get(&id)
                        .copied()
                        .unwrap_or_else(|| DATE_FORMATS.iter().any(|range| range.contains(&id)))
                })
                .collect(),
        )
    }

    /// Whether the cell style `index` shows its number as a date.
    pub(crate) fn is_date(&self, index: u32) -> bool {
        usize::try_from(index)
            .ok()
            .and_then(|index| self.0.get(index))
            .copied()
            .unwrap_or(false)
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

/// Whether a number format's `code` shows a date or a time: its first section
/// holds a date or time part once its literals (quoted text, escaped
/// characters, bracketed colours and locales) are set aside. An elapsed time
/// (`[h]:mm`) is a duration, not a date.
fn is_date_code(code: &str) -> bool {
    let mut parts = String::new();
    let mut chars = code.chars();
    while let Some(c) = chars.next() {
        match c {
            // The first section ends at a `;` outside a literal.
            ';' => break,
            '"' => {
                for c in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                }
            }
            '\\' | '_' | '*' => {
                chars.next();
            }
            '[' => {
                let bracket: String = chars.by_ref().take_while(|&c| c != ']').collect();
                let lower = bracket.to_ascii_lowercase();
                if matches!(lower.as_str(), "h" | "hh" | "m" | "mm" | "s" | "ss") {
                    return false;
                }
            }
            c => parts.push(c.to_ascii_lowercase()),
        }
    }
    parts.contains(['y', 'd', 'h', 's']) || (parts.contains('m') && !parts.contains(['0', '#']))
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
        ] {
            assert!(is_date_code(code), "{code}");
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
            assert!(!is_date_code(code), "{code}");
        }
    }

    #[test]
    fn a_cell_style_is_a_date_by_its_number_format() {
        let styles = DateStyles::parse(
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
                <numFmts count="2"><numFmt numFmtId="164" formatCode="yyyy-mm-dd"/><numFmt numFmtId="165" formatCode="0.0%"/></numFmts>
                <cellStyleXfs count="1"><xf numFmtId="14"/></cellStyleXfs>
                <cellXfs count="5"><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="164"/><xf numFmtId="165"/><xf numFmtId="46"/></cellXfs>
            </styleSheet>"#,
        );
        assert_eq!(
            (0..6)
                .map(|index| styles.is_date(index))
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
