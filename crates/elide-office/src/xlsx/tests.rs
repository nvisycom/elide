use elide_core::content::EffectiveContentPolicy;

use super::*;
use crate::opc::xml::ns::X;
use crate::test_util::{edit_part, pack_parts, pack_typed, read_text_part};

/// A real Excel-authored workbook (Microsoft): one sheet `in`, a header row and
/// two data rows of PII (names, emails, phones, cards, IBANs, SSNs, IPs) stored
/// as shared strings, with a full styles/theme package.
const SAMPLE: &[u8] = include_bytes!("../../testdata/xlsx/shared_string_cells.xlsx");

/// A hand-built workbook whose shared string `alice@example.com` (index 1) is
/// referenced by both `Customers!A2` and `Notes!A1`, plus an inline SSN at
/// `Customers!B2`. Its two sheets sharing a pooled value drive the de-share and
/// orphan-prune tests, which a single-sheet workbook cannot exercise.
const SHARED: &[u8] = include_bytes!("../../testdata/xlsx/shared_across_sheets.xlsx");

/// A hand-built workbook carrying text outside its cells: sheets named after
/// people, a defined name holding a literal, a sheet with a header, a data
/// validation's prompt and list, and a formula literal, a hyperlink to the
/// first sheet, and a phonetic reading in the shared-string table, beside one
/// shared-string cell and one inline cell.
fn markup_workbook() -> Vec<u8> {
    let workbook = format!(
        r#"<?xml version="1.0"?><workbook xmlns="{X}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Jane Roe" sheetId="1" r:id="rId1"/><sheet name="John Doe" sheetId="2" r:id="rId2"/></sheets><definedNames><definedName name="Owner">"Jane Roe"</definedName></definedNames></workbook>"#
    );
    let rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#;
    let sheet = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="{X}"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="inlineStr"><is><t>jane@example.com</t></is></c><c r="C1"><f>IF(A1="Jane Roe",1,0)</f><v>1</v></c></row></sheetData><dataValidations count="1"><dataValidation type="list" sqref="D1" prompt="Ask Jane Roe"><formula1>"Jane Roe,John Doe"</formula1></dataValidation></dataValidations><headerFooter><oddHeader>Prepared by Jane Roe</oddHeader></headerFooter></worksheet>"#
    );
    let linked = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="{X}"><sheetData/><hyperlinks><hyperlink ref="A1" location="'Jane Roe'!A1"/></hyperlinks></worksheet>"#
    );
    let strings = format!(
        r#"<?xml version="1.0"?><sst xmlns="{X}" count="1" uniqueCount="1"><si><t>Roe</t><rPh sb="0" eb="3"><t>ロウ ジェーン</t></rPh></si></sst>"#
    );
    pack_typed(&[
        ("_rels/.rels", "", br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#),
        ("xl/workbook.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", "", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml", sheet.as_bytes()),
        ("xl/worksheets/sheet2.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml", linked.as_bytes()),
        ("xl/sharedStrings.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml", strings.as_bytes()),
    ])
}

#[test]
fn text_outside_the_cells_is_surfaced_and_cell_text_is_not() {
    let xlsx = Xlsx::open(&markup_workbook()).unwrap();
    let markup = xlsx.extract();
    assert!(markup.issues.is_empty(), "{:?}", markup.issues);
    let mut texts = markup.texts();
    texts.sort_unstable();
    assert_eq!(
        texts,
        [
            "\"Jane Roe\"",
            "\"Jane Roe,John Doe\"",
            "'Jane Roe'!A1",
            "Ask Jane Roe",
            "IF(A1=\"Jane Roe\",1,0)",
            "Jane Roe",
            "John Doe",
            "Owner",
            "Prepared by Jane Roe",
            "ロウ ジェーン",
        ]
    );
}

#[test]
fn markup_and_cell_redactions_land_together_and_names_stay_valid() {
    let source = markup_workbook();
    let xlsx = Xlsx::open(&source).unwrap();
    let text: Vec<Replacement> = xlsx
        .extract()
        .blocks
        .iter()
        .map(|block| Replacement::new(block.part.clone(), block.span.clone(), "[PERSON]"))
        .collect();
    let edits = [
        CellEdit::new("Jane Roe", CellCoord::new(0, 0), "[PERSON]"),
        CellEdit::new("Jane Roe", CellCoord::new(0, 1), "[EMAIL]"),
    ];
    let out = xlsx.rewrite(&edits, &text, &[]).unwrap();
    crate::opc::check::check(&out, EffectiveContentPolicy::strip_all(), &SheetFormat)
        .expect("the redacted workbook passes the output check");

    let workbook = read_text_part(&out, "xl/workbook.xml");
    assert!(workbook.contains(r#"name="(PERSON)""#), "{workbook}");
    assert!(workbook.contains(r#"name="(PERSON) (2)""#), "{workbook}");
    assert!(
        workbook.contains(r#"definedName name="_PERSON_""#),
        "{workbook}"
    );
    let linked = read_text_part(&out, "xl/worksheets/sheet2.xml");
    // The hyperlink follows the sheet it pointed at, whichever number the
    // sheet got.
    assert!(linked.contains("location=\"&apos;(PERSON)"), "{linked}");
    let sheet = read_text_part(&out, "xl/worksheets/sheet1.xml");
    for leaked in ["Jane", "jane@example.com"] {
        assert!(!sheet.contains(leaked), "{leaked} in {sheet}");
    }
    assert!(sheet.contains("<oddHeader>[PERSON]</oddHeader>"), "{sheet}");
    assert!(sheet.contains("[EMAIL]"), "{sheet}");
    let strings = read_text_part(&out, "xl/sharedStrings.xml");
    assert!(
        !strings.contains("ジェーン") && !strings.contains("Roe"),
        "{strings}"
    );
}

fn cell<'a>(cells: &'a [Cell], sheet: &str, row: u32, col: u32) -> Option<&'a Cell> {
    cells
        .iter()
        .find(|c| c.sheet == sheet && c.coord == CellCoord::new(row, col))
}

#[test]
fn opens_and_resolves_a_real_workbook() {
    let xlsx = Xlsx::open(SAMPLE).expect("opens");
    assert_eq!(xlsx.sheets.len(), 1);
    assert_eq!(xlsx.sheets[0].name, "in");
}

#[test]
fn classifier_maps_kinds_to_roles() {
    assert_eq!(SheetFormat.role(PartKind::Properties), PartRole::Property);
    // A worksheet is a cell part, a structure part stays structure.
    assert_eq!(SheetFormat.role(PartKind::Story), PartRole::Cells);
    assert_eq!(SheetFormat.role(PartKind::Structure), PartRole::Structure);
    assert_eq!(SheetFormat.role(PartKind::Comments), PartRole::ElementText);
}

#[test]
fn open_rejects_a_non_workbook_zip() {
    // A valid zip lacking xl/workbook.xml is not a usable workbook.
    let package = pack_parts(&[("random.txt", b"hi")]);
    assert!(Xlsx::open(&package).is_err());
}

#[test]
fn extracts_shared_string_cells_from_a_real_workbook() {
    let cells = Xlsx::open(SAMPLE).unwrap().cells().unwrap();
    // The header labels and the first data row's PII, on sheet `in`.
    assert_eq!(cell(&cells, "in", 0, 1).unwrap().text, "email");
    assert_eq!(
        cell(&cells, "in", 1, 1).unwrap().text,
        "alice.johnson@example.com"
    );
    assert_eq!(cell(&cells, "in", 1, 5).unwrap().text, "123-45-6789");
    assert_eq!(
        cell(&cells, "in", 2, 1).unwrap().text,
        "bob.smith@example.com"
    );
}

#[test]
fn extracts_shared_and_inline_cells() {
    let cells = Xlsx::open(SHARED).unwrap().cells().unwrap();
    assert_eq!(cell(&cells, "Customers", 0, 0).unwrap().text, "Email");
    assert_eq!(
        cell(&cells, "Customers", 1, 0).unwrap().text,
        "alice@example.com"
    );
    assert_eq!(
        cell(&cells, "Customers", 2, 0).unwrap().text,
        "bob@example.com"
    );
    // Inline SSN.
    assert_eq!(cell(&cells, "Customers", 1, 1).unwrap().text, "123-45-6789");
    // The shared value reused on the second sheet.
    assert_eq!(
        cell(&cells, "Notes", 0, 0).unwrap().text,
        "alice@example.com"
    );
}

#[test]
fn de_share_inlines_one_cell_and_leaves_the_pool_and_other_sheet() {
    let xlsx = Xlsx::open(SHARED).unwrap();
    // Redact only sheet1!A2 (alice). sheet2!A1 shares the same pool entry.
    let edit = CellEdit::new("Customers", CellCoord::new(1, 0), "[EMAIL]");
    let out = xlsx.rewrite(&[edit], &[], &[]).unwrap();

    // Re-open the output and read it back.
    let cells = Xlsx::open(&out).unwrap().cells().unwrap();
    assert_eq!(cell(&cells, "Customers", 1, 0).unwrap().text, "[EMAIL]");
    // The OTHER sheet's cell, sharing the pool entry, is untouched.
    assert_eq!(
        cell(&cells, "Notes", 0, 0).unwrap().text,
        "alice@example.com"
    );
    // The pooled value survives in the shared-string part.
    let pool = read_text_part(&out, SHARED_STRINGS_PART);
    assert!(pool.contains("alice@example.com"), "pool: {pool}");
    // The edited cell is now an inline string.
    let sheet1 = read_text_part(&out, "xl/worksheets/sheet1.xml");
    assert!(
        sheet1.contains(r#"<c r="A2" t="inlineStr"><is><t>[EMAIL]</t></is></c>"#),
        "sheet1: {sheet1}"
    );
}

#[test]
fn redacting_every_reference_prunes_the_orphaned_pool_entry() {
    let xlsx = Xlsx::open(SHARED).unwrap();
    // Redact BOTH cells that reference alice's pool entry (sheet1!A2 and
    // sheet2!A1). With no reference left, the pooled value must not survive.
    let edits = [
        CellEdit::new("Customers", CellCoord::new(1, 0), "[EMAIL]"),
        CellEdit::new("Notes", CellCoord::new(0, 0), "[EMAIL]"),
    ];
    let out = xlsx.rewrite(&edits, &[], &[]).unwrap();

    // The orphaned pool entry is blanked; alice is gone from every part.
    let pool = read_text_part(&out, SHARED_STRINGS_PART);
    assert!(
        !pool.contains("alice@example.com"),
        "orphan survived: {pool}"
    );
    // bob is still referenced (sheet1!A3), so its entry is untouched.
    assert!(
        pool.contains("bob@example.com"),
        "pruned a live entry: {pool}"
    );
    // Whole-file: no alice bytes anywhere in the output.
    for part in [
        "xl/sharedStrings.xml",
        "xl/worksheets/sheet1.xml",
        "xl/worksheets/sheet2.xml",
    ] {
        assert!(
            !read_text_part(&out, part).contains("alice@example.com"),
            "alice leaked in {part}"
        );
    }
}

#[test]
fn inline_edit_splices_in_place() {
    let xlsx = Xlsx::open(SHARED).unwrap();
    let edit = CellEdit::new("Customers", CellCoord::new(1, 1), "[SSN]");
    let out = xlsx.rewrite(&[edit], &[], &[]).unwrap();
    let sheet1 = read_text_part(&out, "xl/worksheets/sheet1.xml");
    assert!(sheet1.contains("<t>[SSN]</t>"), "sheet1: {sheet1}");
    assert!(!sheet1.contains("123-45-6789"));
}

#[test]
fn edit_text_is_xml_escaped() {
    let xlsx = Xlsx::open(SHARED).unwrap();
    let edit = CellEdit::new("Customers", CellCoord::new(1, 1), "a & b <c>");
    let out = xlsx.rewrite(&[edit], &[], &[]).unwrap();
    let cells = Xlsx::open(&out).unwrap().cells().unwrap();
    // Round-trips through escaping back to the literal text.
    assert_eq!(cell(&cells, "Customers", 1, 1).unwrap().text, "a & b <c>");
}

#[test]
fn rewrite_rejects_an_unknown_sheet() {
    let xlsx = Xlsx::open(SHARED).unwrap();
    let edit = CellEdit::new("Ghost", CellCoord::new(0, 0), "x");
    assert!(xlsx.rewrite(&[edit], &[], &[]).is_err());
}

#[test]
fn unedited_parts_are_byte_identical() {
    let xlsx = Xlsx::open(SHARED).unwrap();
    let edit = CellEdit::new("Customers", CellCoord::new(1, 1), "[SSN]");
    let out = xlsx.rewrite(&[edit], &[], &[]).unwrap();
    // sheet2 was not edited, so its bytes are unchanged.
    assert_eq!(
        read_text_part(&out, "xl/worksheets/sheet2.xml"),
        read_text_part(SHARED, "xl/worksheets/sheet2.xml"),
    );
}

/// A second workbook carrying non-cell text: a cell comment
/// (`xl/comments1.xml`) and a drawing (`xl/drawings/drawing1.xml`), each with
/// PII.
const SAMPLE2: &[u8] = include_bytes!("../../testdata/xlsx/non_cell_text.xlsx");

#[test]
fn markup_covers_comments_drawings_and_relationship_targets() {
    let markup = Xlsx::open(SAMPLE2).unwrap().extract();
    assert!(markup.issues.is_empty(), "{:?}", markup.issues);
    let parts: Vec<&str> = markup.blocks.iter().map(|b| b.part.as_str()).collect();
    assert!(
        parts.contains(&"xl/comments1.xml"),
        "comment part missing: {parts:?}"
    );
    assert!(
        parts.contains(&"xl/drawings/drawing1.xml"),
        "drawing part missing: {parts:?}"
    );
    // External hyperlink targets carry PII redacted as attribute values.
    assert!(
        parts.contains(&"xl/worksheets/_rels/sheet1.xml.rels"),
        "sheet relationships part missing: {parts:?}"
    );
    // The worksheet itself (its cells) is redacted through the cell model.
    assert!(!parts.contains(&"xl/worksheets/sheet1.xml"));
}

#[test]
fn a_text_replacement_splices_byte_faithfully() {
    let xlsx = Xlsx::open(SAMPLE2).unwrap();
    let markup = xlsx.extract();
    let block = markup
        .blocks
        .iter()
        .find(|b| b.part.as_str() == "xl/comments1.xml" && b.text.contains("carol@example.com"))
        .expect("comment block");
    let out = xlsx
        .rewrite(
            &[],
            &[Replacement::new(
                block.part.clone(),
                block.span.clone(),
                "[EMAIL]",
            )],
            &[],
        )
        .unwrap();
    let comment = read_text_part(&out, "xl/comments1.xml");
    assert!(comment.contains("[EMAIL]") && !comment.contains("carol@example.com"));
    // Another part is untouched.
    assert_eq!(
        read_text_part(&out, "xl/drawings/drawing1.xml"),
        read_text_part(SAMPLE2, "xl/drawings/drawing1.xml"),
    );
}

#[test]
fn a_part_replacement_naming_a_cell_part_is_refused() {
    let xlsx = Xlsx::open(SAMPLE2).unwrap();
    // A worksheet is a cell part, redacted through cell edits only.
    let replacement =
        PartReplacement::new(PartPath::from("xl/worksheets/sheet1.xml"), b"<x/>".to_vec());
    assert!(xlsx.rewrite(&[], &[], &[replacement]).is_err());
}

/// A workbook whose tabs are a worksheet, a chart sheet, and a dialog sheet.
fn workbook_with_sheet_kinds() -> Vec<u8> {
    let workbook = format!(
        r#"<?xml version="1.0"?><workbook xmlns="{X}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/><sheet name="Chart" sheetId="2" r:id="rId2"/><sheet name="Dialog" sheetId="3" r:id="rId3"/></sheets></workbook>"#
    );
    let rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chartsheet" Target="chartsheets/sheet1.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/dialogsheet" Target="dialogsheets/sheet1.xml"/></Relationships>"#;
    let sheet = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="{X}"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Jane Roe</t></is></c></row></sheetData></worksheet>"#
    );
    let chart = format!(
        r#"<?xml version="1.0"?><chartsheet xmlns="{X}"><sheetViews><sheetView workbookViewId="0"/></sheetViews><headerFooter><oddHeader>Chart by Jane Roe</oddHeader></headerFooter></chartsheet>"#
    );
    let dialog = format!(
        r#"<?xml version="1.0"?><dialogsheet xmlns="{X}"><headerFooter><oddHeader>Dialog by Jane Roe</oddHeader></headerFooter></dialogsheet>"#
    );
    pack_typed(&[
        ("_rels/.rels", "", br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#),
        ("xl/workbook.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", "", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml", sheet.as_bytes()),
        ("xl/chartsheets/sheet1.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.chartsheet+xml", chart.as_bytes()),
        ("xl/dialogsheets/sheet1.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.dialogsheet+xml", dialog.as_bytes()),
    ])
}

/// A chart sheet or a dialog sheet is a tab without cells: the workbook opens,
/// its cells come from its worksheets, and its other sheets' text is surfaced
/// as markup.
#[test]
fn chart_and_dialog_sheets_open_beside_worksheets() {
    let xlsx = Xlsx::open(&workbook_with_sheet_kinds()).unwrap();
    let names: Vec<_> = xlsx.sheets.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Data"]);
    let cells = xlsx.cells().unwrap();
    assert_eq!(cells.len(), 1);
    assert_eq!(cells[0].text, "Jane Roe");
    let texts = xlsx.extract().texts();
    for header in ["Chart by Jane Roe", "Dialog by Jane Roe"] {
        assert!(texts.iter().any(|t| *t == header), "{texts:?}");
    }
    let edits = [CellEdit::new("Data", CellCoord::new(0, 0), "[PERSON]")];
    let out = xlsx.rewrite(&edits, &[], &[]).unwrap();
    crate::opc::check::check(&out, EffectiveContentPolicy::strip_all(), &SheetFormat)
        .expect("the redacted workbook passes the output check");
}

/// A chart-sheet or dialog-sheet relationship whose target is no part of that
/// kind is refused, so a worksheet behind it is never left unread.
#[test]
fn a_sheet_relationship_of_another_kind_than_its_part_is_refused() {
    let workbook = format!(
        r#"<?xml version="1.0"?><workbook xmlns="{X}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let sheet = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="{X}"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Jane Roe</t></is></c></row></sheetData></worksheet>"#
    );
    for (kind, target) in [
        ("chartsheet", "worksheets/sheet1.xml"),
        ("dialogsheet", "worksheets/sheet1.xml"),
        ("chartsheet", "chartsheets/missing.xml"),
    ] {
        let rels = format!(
            r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/></Relationships>"#
        );
        let package = pack_typed(&[
            ("_rels/.rels", "", br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#),
            ("xl/workbook.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml", workbook.as_bytes()),
            ("xl/_rels/workbook.xml.rels", "", rels.as_bytes()),
            ("xl/worksheets/sheet1.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml", sheet.as_bytes()),
        ]);
        assert!(Xlsx::open(&package).is_err(), "{kind} -> {target} opened");
    }
}

/// A chart sheet holds no cells: cell markup in one is outside its schema, so a
/// package carrying it fails the output check rather than shipping text the
/// cell model never read.
#[test]
fn cells_in_a_chart_sheet_fail_the_check() {
    let source = workbook_with_sheet_kinds();
    let package = edit_part(&source, "xl/chartsheets/sheet1.xml", |sheet| {
        sheet.replace(
            "<sheetViews>",
            r#"<sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Jane Roe</t></is></c></row></sheetData><sheetViews>"#,
        )
    });
    let xlsx = Xlsx::open(&package).unwrap();
    assert!(xlsx.cells().unwrap().iter().all(|c| c.sheet == "Data"));
    let out = xlsx.rewrite(&[], &[], &[]).unwrap();
    assert!(
        crate::opc::check::check(&out, EffectiveContentPolicy::strip_all(), &SheetFormat).is_err()
    );
}

/// A chart sheet's relationship names its part as OPC does, ASCII case aside.
#[test]
fn a_chart_sheet_target_matches_its_part_whatever_its_case() {
    let source = workbook_with_sheet_kinds();
    let package = edit_part(&source, "xl/_rels/workbook.xml.rels", |rels| {
        rels.replace("chartsheets/sheet1.xml", "ChartSheets/Sheet1.XML")
    });
    let xlsx = Xlsx::open(&package).unwrap();
    assert_eq!(xlsx.sheets.len(), 1);
}

/// Edits are counted by the cells they land on, not by the cells matched: two
/// cells at one reference must not stand in for an edit that matched none.
#[test]
fn a_duplicate_cell_does_not_cover_an_edit_that_matched_nothing() {
    let sheet = concat!(
        r#"<worksheet><sheetData><row r="1">"#,
        r#"<c r="A1" t="inlineStr"><is><t>Jane</t></is></c>"#,
        r#"<c r="A1" t="inlineStr"><is><t>Roe</t></is></c>"#,
        r#"</row></sheetData></worksheet>"#,
    );
    let a1 = CellEdit::new("Sheet1", CellCoord { row: 0, column: 0 }, "[NAME]");
    let b1 = CellEdit::new("Sheet1", CellCoord { row: 0, column: 1 }, "[NAME]");
    let edits = HashMap::from([(a1.coord, &a1), (b1.coord, &b1)]);
    let error = splice_sheet(
        "xl/worksheets/sheet1.xml",
        sheet,
        &edits,
        &DateStyles::default(),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("1 of 2 cell edits matched no"),
        "{error}"
    );
}

/// A shared index written as a character reference still holds its pooled
/// string: pruning must not blank an entry a cell still points to.
#[test]
fn an_entity_encoded_shared_index_keeps_its_string() {
    let source = markup_workbook();
    let source = crate::test_util::read_text_part(&source, "xl/worksheets/sheet1.xml");
    assert!(source.contains(r#"<c r="A1" t="s"><v>0</v></c>"#));
    let sheet = source.replace(
        r#"<c r="A1" t="s"><v>0</v></c>"#,
        r#"<c r="A1" t="s"><v>&#48;</v></c>"#,
    );
    let package = crate::test_util::pack_typed(&[
        ("_rels/.rels", "", br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#),
        ("xl/workbook.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml", read_text_part(&markup_workbook(), "xl/workbook.xml").as_bytes()),
        ("xl/_rels/workbook.xml.rels", "", read_text_part(&markup_workbook(), "xl/_rels/workbook.xml.rels").as_bytes()),
        ("xl/worksheets/sheet1.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml", sheet.as_bytes()),
        ("xl/worksheets/sheet2.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml", read_text_part(&markup_workbook(), "xl/worksheets/sheet2.xml").as_bytes()),
        ("xl/sharedStrings.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml", read_text_part(&markup_workbook(), SHARED_STRINGS_PART).as_bytes()),
    ]);
    let xlsx = Xlsx::open(&package).unwrap();
    let edits = [CellEdit::new("Jane Roe", CellCoord::new(0, 1), "[EMAIL]")];
    let out = xlsx.rewrite(&edits, &[], &[]).unwrap();
    let pool = read_text_part(&out, SHARED_STRINGS_PART);
    assert!(pool.contains("<t>Roe</t>"), "pruned a live entry: {pool}");
}

/// A workbook whose `A1` holds 14 March 1987 as a date (style 1, built-in
/// format 14) and whose `B1` holds the number 94, in the `epoch` its
/// workbook declares.
fn dated_workbook(date1904: bool) -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0"?><styleSheet xmlns="{X}"><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="14" applyNumberFormat="1"/></cellXfs></styleSheet>"#
    );
    styled_workbook(date1904, &styles)
}

/// A workbook of one sheet, its 1900 or 1904 epoch as `date1904` says, under
/// the style sheet `styles`: A1 a date of birth in style 1, B1 a number.
fn styled_workbook(date1904: bool, styles: &str) -> Vec<u8> {
    let properties = if date1904 {
        r#"<workbookPr date1904="1"/>"#
    } else {
        ""
    };
    let workbook = format!(
        r#"<?xml version="1.0"?><workbook xmlns="{X}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">{properties}<sheets><sheet name="People" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let serial = if date1904 { "30388" } else { "31850" };
    let sheet = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="{X}"><sheetData><row r="1"><c r="A1" s="1"><v>{serial}</v></c><c r="B1"><v>94</v></c></row></sheetData></worksheet>"#
    );
    pack_typed(&[
        ("_rels/.rels", "", br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#),
        ("xl/workbook.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", "", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml", sheet.as_bytes()),
        ("xl/styles.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml", styles.as_bytes()),
    ])
}

#[test]
fn a_date_cell_reads_as_its_iso_date_and_a_number_as_written() {
    for date1904 in [false, true] {
        let cells = Xlsx::open(&dated_workbook(date1904))
            .unwrap()
            .cells()
            .unwrap();
        let date = cell(&cells, "People", 0, 0).unwrap();
        assert_eq!(date.text, "1987-03-14", "1904: {date1904}");
        assert!(matches!(date.kind, CellKind::Date(_)));
        let number = cell(&cells, "People", 0, 1).unwrap();
        assert!(matches!(number.kind, CellKind::Number));
        assert_eq!(number.text, "94");
    }
}

/// A cell with no `s` has style 0, so when the workbook's first cell format
/// shows a date, the cell's number reads as one.
#[test]
fn a_cell_without_a_style_takes_the_first_cell_format() {
    let workbook = format!(
        r#"<?xml version="1.0"?><workbook xmlns="{X}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="People" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let sheet = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="{X}"><sheetData><row r="1"><c r="A1"><v>31850</v></c></row></sheetData></worksheet>"#
    );
    let styles = format!(
        r#"<?xml version="1.0"?><styleSheet xmlns="{X}"><cellXfs count="1"><xf numFmtId="14" applyNumberFormat="1"/></cellXfs></styleSheet>"#
    );
    let package = pack_typed(&[
        ("_rels/.rels", "", br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#),
        ("xl/workbook.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", "", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml", sheet.as_bytes()),
        ("xl/styles.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml", styles.as_bytes()),
    ]);
    let cells = Xlsx::open(&package).unwrap().cells().unwrap();
    let date = cell(&cells, "People", 0, 0).unwrap();
    assert_eq!(date.text, "1987-03-14");
    assert!(matches!(date.kind, CellKind::Date(_)));
}

/// The sheet `edit` leaves a cell of `dated_workbook` as.
fn written(row: u32, column: u32, text: &str) -> String {
    written_in(&dated_workbook(false), row, column, text)
}

/// The sheet `edit` leaves a cell of `workbook` as.
fn written_in(workbook: &[u8], row: u32, column: u32, text: &str) -> String {
    let xlsx = Xlsx::open(workbook).unwrap();
    let cells = xlsx.cells().unwrap();
    let edit = CellEdit {
        text: text.to_owned(),
        ..CellEdit::from(cell(&cells, "People", row, column).unwrap())
    };
    let out = xlsx.rewrite(&[edit], &[], &[]).unwrap();
    read_text_part(&out, "xl/worksheets/sheet1.xml")
}

#[test]
fn a_cell_keeps_its_number_while_the_text_written_is_one() {
    let day = written(0, 0, "1987-03-01");
    assert!(day.contains(r#"<c r="A1" s="1"><v>31837</v></c>"#), "{day}");
    let year = written(0, 0, "1987");
    assert!(
        year.contains(r#"<c r="A1" s="1" t="inlineStr"><is><t>1987</t></is></c>"#),
        "{year}"
    );
    let number = written(0, 1, "90");
    assert!(number.contains(r#"<c r="B1"><v>90</v></c>"#), "{number}");
    let label = written(0, 1, "90 or older");
    assert!(
        label.contains(r#"<c r="B1" t="inlineStr"><is><t>90 or older</t></is></c>"#),
        "{label}"
    );
}

/// A workbook whose `B1` is the master of a shared formula `B2` and `B3`
/// reuse, each holding its cached value, `B3` naming the group `00`.
fn shared_formula_workbook() -> Vec<u8> {
    let workbook = format!(
        r#"<?xml version="1.0"?><workbook xmlns="{X}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let sheet = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="{X}"><sheetData><row r="1"><c r="B1"><f t="shared" ref="B1:B3" si="0">A1*2</f><v>2</v></c></row><row r="2"><c r="B2"><f t="shared" si="0"/><v>4</v></c></row><row r="3"><c r="B3"><f t="shared" si="00"></f><v>6</v></c></row></sheetData></worksheet>"#
    );
    pack_typed(&[
        ("_rels/.rels", "", br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#),
        ("xl/workbook.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", "", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml", sheet.as_bytes()),
    ])
}

/// Rewriting a shared formula's master leaves the cells that shared it with
/// their cached values and no formula naming a group nothing defines.
#[test]
fn rewriting_a_shared_formula_master_keeps_its_dependents_as_values() {
    let xlsx = Xlsx::open(&shared_formula_workbook()).unwrap();
    let cells = xlsx.cells().unwrap();
    let master = CellEdit {
        text: "[redacted]".to_owned(),
        ..CellEdit::from(cell(&cells, "Sheet1", 0, 1).unwrap())
    };
    let out = xlsx.rewrite(&[master], &[], &[]).unwrap();
    let sheet = read_text_part(&out, "xl/worksheets/sheet1.xml");
    assert!(!sheet.contains("<f"), "{sheet}");
    assert!(sheet.contains(r#"<c r="B2"><v>4</v></c>"#), "{sheet}");
    assert!(sheet.contains(r#"<c r="B3"><v>6</v></c>"#), "{sheet}");

    // A dependent rewritten itself in the same batch is not cut twice.
    let both = [
        CellEdit {
            text: "[redacted]".to_owned(),
            ..CellEdit::from(cell(&cells, "Sheet1", 0, 1).unwrap())
        },
        CellEdit {
            text: "5".to_owned(),
            ..CellEdit::from(cell(&cells, "Sheet1", 1, 1).unwrap())
        },
    ];
    let sheet = read_text_part(
        &xlsx.rewrite(&both, &[], &[]).unwrap(),
        "xl/worksheets/sheet1.xml",
    );
    assert!(sheet.contains(r#"<c r="B2"><v>5</v></c>"#), "{sheet}");
    assert!(sheet.contains(r#"<c r="B3"><v>6</v></c>"#), "{sheet}");
}

/// A conditional format shows a date only in its date section: a new date
/// whose serial falls in another section is written as text, so it does not
/// read as a bare number.
#[test]
fn a_date_is_written_as_a_serial_only_where_its_style_shows_one() {
    let styles = format!(
        r#"<?xml version="1.0"?><styleSheet xmlns="{X}"><numFmts count="1"><numFmt numFmtId="164" formatCode="[&gt;=31845]yyyy-mm-dd;0"/></numFmts><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="164" applyNumberFormat="1"/></cellXfs></styleSheet>"#
    );
    let workbook = styled_workbook(false, &styles);
    let later = written_in(&workbook, 0, 0, "1987-03-10");
    assert!(
        later.contains(r#"<c r="A1" s="1"><v>31846</v></c>"#),
        "{later}"
    );
    let earlier = written_in(&workbook, 0, 0, "1987-03-01");
    assert!(
        earlier.contains(r#"<c r="A1" s="1" t="inlineStr"><is><t>1987-03-01</t></is></c>"#),
        "{earlier}"
    );
}

#[test]
fn a_number_is_written_as_one_only_where_its_style_shows_no_date() {
    let styles = format!(
        r#"<?xml version="1.0"?><styleSheet xmlns="{X}"><numFmts count="1"><numFmt numFmtId="164" formatCode="[&gt;=31845]yyyy-mm-dd;0"/></numFmts><cellXfs count="1"><xf numFmtId="164" applyNumberFormat="1"/></cellXfs></styleSheet>"#
    );
    let workbook = styled_workbook(false, &styles);
    let small = written_in(&workbook, 0, 1, "90");
    assert!(small.contains(r#"<c r="B1"><v>90</v></c>"#), "{small}");
    let large = written_in(&workbook, 0, 1, "31850");
    assert!(
        large.contains(r#"<c r="B1" t="inlineStr"><is><t>31850</t></is></c>"#),
        "{large}"
    );
}
