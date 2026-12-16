use elide_core::content::{ContentKind, EffectiveContentPolicy};

use super::*;
use crate::opc::keeping;
use crate::opc::sanitize::Sanitized;
use crate::opc::xml::edit::expect_edit;
use crate::test_util::{pack_typed, part_names, read_text_part};

/// A workbook with a revision log and a legacy drawing holding one comment note
/// and one button.
fn workbook() -> Vec<u8> {
    let workbook = format!(r#"<?xml version="1.0"?><workbook xmlns="{X}"/>"#);
    let revisions = format!(
        r#"<?xml version="1.0"?><headers xmlns="{X}"><header userName="Jane Roe"/></headers>"#
    );
    let shape = |kind: &str| {
        format!(
            r##"<v:shape id="s{kind}" type="#_x0000_t202"><v:textbox><div>{kind}</div></v:textbox><x:ClientData ObjectType="{kind}"><x:Row>0</x:Row><x:Column>0</x:Column></x:ClientData></v:shape>"##
        )
    };
    let vml = format!(
        r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel">{}{}</xml>"#,
        shape("Note"),
        shape("Button")
    );
    pack_typed(&[
        (
            "xl/workbook.xml",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
            workbook.as_bytes(),
        ),
        (
            "xl/revisions/revisionHeaders.xml",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.revisionHeaders+xml",
            revisions.as_bytes(),
        ),
        (
            "xl/drawings/vmlDrawing1.vml",
            "application/vnd.openxmlformats-officedocument.vmlDrawing",
            vml.as_bytes(),
        ),
    ])
}

fn count(stripped: &elide_codec::StrippedContent, content: ContentKind) -> usize {
    stripped
        .iter()
        .filter(|entry| entry.kind == content)
        .map(|entry| entry.count)
        .sum()
}

/// A threaded comment and its people, rebuilt from [MS-XLSX]'s schema: kept and
/// read when comments are scanned, its date and mentions dropped, and removed
/// when they are not.
#[test]
fn threaded_comments_are_read_when_scanned() {
    let workbook = format!(r#"<?xml version="1.0"?><workbook xmlns="{X}"/>"#);
    let comments = format!(
        r#"<?xml version="1.0"?><ThreadedComments xmlns="{THREADED}"><threadedComment ref="A1" dT="2024-01-02T03:04:05.00" personId="{{P}}" id="{{C}}"><text>@Jane Roe please check</text><mentions><mention mentionpersonId="{{P}}" mentionId="{{M}}" startIndex="0" length="9"/></mentions></threadedComment></ThreadedComments>"#
    );
    let persons = format!(
        r#"<?xml version="1.0"?><personList xmlns="{THREADED}"><person displayName="Jane Roe" id="{{P}}" userId="jane@example.com" providerId="PeoplePicker"/></personList>"#
    );
    let package = pack_typed(&[
        (
            "xl/workbook.xml",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
            workbook.as_bytes(),
        ),
        (
            "xl/threadedComments/threadedComment1.xml",
            "application/vnd.ms-excel.threadedcomments+xml",
            comments.as_bytes(),
        ),
        (
            "xl/persons/person.xml",
            "application/vnd.ms-excel.person+xml",
            persons.as_bytes(),
        ),
    ]);
    let policy = keeping(&[ContentKind::Comment]);
    let Sanitized { bytes: out, .. } = Sanitized::new(&package, policy, &SheetFormat).unwrap();
    let out = out.unwrap();
    let comments = read_text_part(&out, "xl/threadedComments/threadedComment1.xml");
    assert!(
        comments.contains("<text>@Jane Roe please check</text>"),
        "{comments}"
    );
    assert!(!comments.contains("dT="), "{comments}");
    assert!(!comments.contains("mention"), "{comments}");
    let persons = read_text_part(&out, "xl/persons/person.xml");
    assert!(persons.contains(r#"displayName="Jane Roe""#), "{persons}");
    crate::opc::check::check(&out, policy, &SheetFormat).unwrap();

    let policy = EffectiveContentPolicy::strip_all();
    let Sanitized {
        bytes: out,
        stripped,
        ..
    } = Sanitized::new(&package, policy, &SheetFormat).unwrap();
    let out = out.unwrap();
    assert_eq!(part_names(&out), ["[Content_Types].xml", "xl/workbook.xml"]);
    assert_eq!(count(&stripped, ContentKind::ApplicationData), 0);
    crate::opc::check::check(&out, policy, &SheetFormat).unwrap();
}

#[test]
fn the_revision_log_is_stripped_even_when_revisions_are_kept() {
    let policy = keeping(&[ContentKind::Revision]);
    let Sanitized {
        bytes: out,
        stripped,
        ..
    } = Sanitized::new(&workbook(), policy, &SheetFormat).unwrap();
    let names = part_names(&out.unwrap());
    assert!(
        !names.iter().any(|name| name.contains("revisions")),
        "{names:?}"
    );
    assert_eq!(count(&stripped, ContentKind::Revision), 1);
}

#[test]
fn comment_notes_go_with_stripped_comments() {
    let Sanitized {
        bytes: out,
        stripped,
        ..
    } = Sanitized::new(
        &workbook(),
        EffectiveContentPolicy::strip_all(),
        &SheetFormat,
    )
    .unwrap();
    let vml = read_text_part(&out.unwrap(), "xl/drawings/vmlDrawing1.vml");
    assert!(!vml.contains("Note") && vml.contains("Button"), "{vml}");
    assert_eq!(count(&stripped, ContentKind::Comment), 1);

    // Kept comments keep their notes.
    let policy = keeping(&[ContentKind::Comment]);
    let Sanitized { bytes: out, .. } = Sanitized::new(&workbook(), policy, &SheetFormat).unwrap();
    let vml = read_text_part(&out.unwrap(), "xl/drawings/vmlDrawing1.vml");
    assert!(vml.contains("Note"), "{vml}");
}

/// A crafted drawing nests one note in another; both go without a panic.
#[test]
fn nested_notes_are_cut_whole() {
    let raw = r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel"><v:shape>a<v:shape><x:ClientData ObjectType="Note"><x:Row>0</x:Row><x:Column>0</x:Column></x:ClientData></v:shape><x:ClientData ObjectType="Note"><x:Row>1</x:Row><x:Column>0</x:Column></x:ClientData></v:shape><v:rect/></xml>"#;
    let edited = expect_edit(raw, &CommentNotes::ALL);
    assert_eq!(
        edited.spliced.text,
        r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel"><v:rect/></xml>"#
    );
}

/// A note's kind is read as XML reads it, its references decoded.
#[test]
fn an_escaped_note_kind_is_a_note() {
    let raw = r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel"><v:shape><x:ClientData ObjectType="Not&#101;"><x:Row>0</x:Row><x:Column>0</x:Column></x:ClientData></v:shape></xml>"#;
    let edited = expect_edit(raw, &CommentNotes::ALL);
    assert!(
        !edited.spliced.text.contains("v:shape"),
        "{}",
        edited.spliced.text
    );
}

/// A note's row and column are read with their references decoded, so the note
/// on A11 is told from the one on A2.
#[test]
fn an_escaped_note_cell_is_its_cell() {
    let note = |id: &str, row: &str, column: &str| {
        format!(
            r#"<v:shape id="{id}"><x:ClientData ObjectType="Note"><x:Row>{row}</x:Row><x:Column>{column}</x:Column></x:ClientData></v:shape>"#
        )
    };
    let raw = format!(
        r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel">{}{}</xml>"#,
        note("a11", "1&#48;", "&#48;"),
        note("a2", "1", "0"),
    );
    for (cell, gone, kept) in [
        (CellCoord::new(10, 0), "a11", "a2"),
        (CellCoord::new(1, 0), "a2", "a11"),
    ] {
        let cells = HashSet::from([cell]);
        let edited = expect_edit(&raw, &CommentNotes::on(&cells));
        let id = |id: &str| format!(r#"id="{id}""#);
        assert!(
            !edited.spliced.text.contains(&id(gone)) && edited.spliced.text.contains(&id(kept)),
            "{}",
            edited.spliced.text
        );
    }
    // A reference that does not decode may name any cell.
    let raw = raw.replace("1&#48;", "1&zero;");
    let cells = HashSet::from([CellCoord::new(1, 0)]);
    assert!(CommentNotes::on(&cells).apply(&raw).is_err());
}

/// A note's row or column that does not read as a number, an empty one
/// included, or a note naming no row or no column, may be any cell's: the
/// drawing is refused, as for a reference that does not decode.
#[test]
fn a_note_cell_that_does_not_read_is_refused() {
    let note = |client: &str| {
        format!(
            r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel"><v:shape><x:ClientData ObjectType="Note">{client}</x:ClientData></v:shape></xml>"#
        )
    };
    let cells = HashSet::from([CellCoord::new(0, 0)]);
    for client in [
        "<x:Row>abc</x:Row><x:Column>0</x:Column>",
        "<x:Row>0</x:Row><x:Column>abc</x:Column>",
        "<x:Row></x:Row><x:Column>0</x:Column>",
        "<x:Row>0</x:Row><x:Column> </x:Column>",
        "<x:Row>0</x:Row>",
        "<x:Column>0</x:Column>",
        "",
    ] {
        let raw = note(client);
        for edit in [CommentNotes::ALL, CommentNotes::on(&cells)] {
            let error = edit.apply(&raw).expect_err(client);
            assert!(
                error.to_string().contains("malformed part XML"),
                "{client}: {error}"
            );
        }
    }
    // A shape of another kind names no cell of a note.
    let raw = note("").replace("Note", "Button");
    assert!(CommentNotes::ALL.apply(&raw).unwrap().is_none());
}

/// Only the unqualified `ObjectType` is a shape's kind; a foreign one is an
/// undeclared attribute the rebuild drops.
#[test]
fn a_qualified_object_type_is_not_a_kind() {
    let raw = r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel" xmlns:z="urn:vendor"><v:shape><x:ClientData ObjectType="Button" z:ObjectType="Note"/></v:shape></xml>"#;
    assert!(CommentNotes::ALL.apply(raw).unwrap().is_none());
}

/// A note's kind that cannot be read refuses the drawing rather than passing
/// for no note.
#[test]
fn a_malformed_note_kind_is_refused() {
    let raw = r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel"><v:shape><x:ClientData Other="1" Other="2" ObjectType="Note"/></v:shape></xml>"#;
    assert!(CommentNotes::ALL.apply(raw).is_err());
}

/// A kept comment's note keeps its shape, its text box's legacy markup left
/// out by the rebuild.
#[test]
fn a_kept_comment_keeps_its_note() {
    let policy = keeping(&[ContentKind::Comment]);
    let Sanitized {
        bytes: out,
        stripped,
        ..
    } = Sanitized::new(&workbook(), policy, &SheetFormat).unwrap();
    let out = out.unwrap();
    let vml = read_text_part(&out, "xl/drawings/vmlDrawing1.vml");
    assert!(vml.contains(r#"ObjectType="Note""#), "{vml}");
    assert!(vml.contains("<x:Row>0</x:Row>"), "{vml}");
    assert!(!vml.contains("<div>"), "{vml}");
    assert_eq!(count(&stripped, ContentKind::Comment), 0);
    crate::opc::check::check(&out, policy, &SheetFormat).unwrap();
}
