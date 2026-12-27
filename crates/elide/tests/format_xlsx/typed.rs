//! A spreadsheet date is a number its cell's style shows as a date: it reaches
//! detection as its ISO 8601 date, and is written back as a number while the
//! redacted value is still a full date, as text otherwise.

use bytes::Bytes;
use elide::Orchestrator;
use elide::codec::FormatRegistry;
use elide::content::HiddenContentPolicy;
use elide::entity::{LabelCatalog, builtins};
use elide::modality::tabular::Tabular;
use elide::recognition::Scope;
use elide::redaction::operators::{DateGranularity, GeneralizeDate, Keep};
use elide::redaction::{Anonymizer, Rule};
use elide_office::test_util::{pack_typed, read_text_part};

use crate::support::orchestrator::build_analyzer;

const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

/// A one-sheet workbook: a `Date of birth` header over 14 March 1987 held as
/// a date (built-in format 14).
fn birth_dates() -> Bytes {
    let workbook = format!(
        r#"<?xml version="1.0"?><workbook xmlns="{MAIN}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="People" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let sheet = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="{MAIN}"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Date of birth</t></is></c></row><row r="2"><c r="A2" s="1"><v>31850</v></c></row></sheetData></worksheet>"#
    );
    let styles = format!(
        r#"<?xml version="1.0"?><styleSheet xmlns="{MAIN}"><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="14" applyNumberFormat="1"/></cellXfs></styleSheet>"#
    );
    Bytes::from(pack_typed(&[
        ("_rels/.rels", "", br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#),
        ("xl/workbook.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", "", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml", sheet.as_bytes()),
        ("xl/styles.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml", styles.as_bytes()),
    ]))
}

/// The sheet `birth_dates` comes out as, its dates generalized to `granularity`.
async fn generalized(granularity: DateGranularity) -> String {
    let registry = FormatRegistry::with_builtin();
    let anonymizer = Anonymizer::new()
        .with(Rule::label(
            builtins::DATE_OF_BIRTH.to_ref(),
            GeneralizeDate::new(granularity),
        ))
        .with(Rule::fallback(Keep));
    let orchestrator = Orchestrator::new()
        .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
        .with_registry(registry.clone())
        .with_modality::<Tabular>(build_analyzer::<Tabular>().expect("analyzer"), anonymizer);
    let mut document = registry
        .decode(birth_dates(), "xlsx", &HiddenContentPolicy::default())
        .await
        .expect("decode xlsx");
    let _applied = orchestrator
        .anonymize(&mut document)
        .await
        .expect("anonymize");
    let out = document.encode().expect("encode").to_bytes();
    read_text_part(&out, "xl/worksheets/sheet1.xml")
}

#[tokio::test]
async fn a_birth_date_in_a_date_cell_is_generalized() {
    let year = generalized(DateGranularity::Year).await;
    assert!(
        year.contains(r#"<c r="A2" s="1" t="inlineStr"><is><t>1987</t></is></c>"#),
        "{year}"
    );
    // A month, the first of it, would invent a day: written as text.
    let month = generalized(DateGranularity::Month).await;
    assert!(month.contains("<t>1987-03</t>"), "{month}");
    // The full date is still one: it stays a number the style shows as a date.
    let day = generalized(DateGranularity::Day).await;
    assert!(day.contains(r#"<c r="A2" s="1"><v>31850</v></c>"#), "{day}");
}
