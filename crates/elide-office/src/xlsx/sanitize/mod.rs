//! The SpreadsheetML element edits: what hides inside the parts a workbook
//! keeps.
//!
//! - **Editor fingerprints**, always: the revision ids Excel stamps on the
//!   workbook, sheets, and tables, the absolute path the workbook was last
//!   saved to, and the file-sharing reservation (a user name and a password
//!   hash).
//! - **External references**, always: the workbook's list of linked external
//!   workbooks, whose parts are removed.
//! - **Comment notes**, unless comments are kept: the legacy VML shape that
//!   draws each comment's note, left behind by the comments part. Kept, the
//!   shape stays; the markup of its text box is outside the VML schema, so the
//!   rebuild leaves it out, and the comment is read from the comments part.
//! - **Threaded-comment dates and mentions**, when comments are kept: when a
//!   comment was written, and its mentions, which point into the comment's
//!   text by offset and would point at the wrong text once it is redacted (the
//!   mentioned name stays in the text and is redacted with it).

use std::collections::HashSet;
use std::ops::Range;

use elide_core::Result;
use elide_core::content::ContentClass;
use quick_xml::events::Event;

use super::SheetFormat;
use super::names::{
    DEFINED_NAME, HYPERLINK_LOCATION, SHEET_NAME, TABLE_COLUMN_NAME, TABLE_DISPLAY_NAME, TABLE_NAME,
};
use crate::opc::sanitize::{Gate, Gated, Sanitizer};
use crate::opc::xml::edit::{Declared, Edit, Edited, Local, SpannedReader};
use crate::opc::xml::ns::{THREADED, VML, VML_EXCEL, X, X15AC, XR, XR2, XR3, XR6, XR10};
use crate::opc::{
    HiddenAttributes, Holds, Ns, PartKind, TextAttribute, attribute_value, malformed_xml, unescape,
};
use crate::xlsx::CellCoord;

/// The revision ids Excel stamps on the workbook, sheets, and tables.
const EDITING_SESSION_IDS: Declared =
    Declared::removing(ContentClass::Identifier, &[(XR, "revisionPtr")]).with_attributes(&[
        (XR, Local::Any),
        (XR2, Local::Any),
        (XR3, Local::Any),
        (XR6, Local::Any),
        (XR10, Local::Any),
    ]);

/// The absolute path the workbook was last saved to.
const FILE_PATH: Declared = Declared::removing(ContentClass::FilePath, &[(X15AC, "absPath")]);

/// The file-sharing reservation: a user name and a password hash.
const CREDENTIALS: Declared = Declared::removing(ContentClass::Credential, &[(X, "fileSharing")]);

/// The workbook's list of linked external workbooks.
const EXTERNAL_WORKBOOKS: Declared =
    Declared::removing(ContentClass::Link, &[(X, "externalReferences")]);

/// When a threaded comment was written.
const COMMENT_DATES: HiddenAttributes = HiddenAttributes::strip(
    ContentClass::Comment,
    &[TextAttribute::new(
        (Ns::In(THREADED), Local::Exact("threadedComment")),
        (Ns::Unqualified, "dT"),
    )],
);

/// A threaded comment's mentions.
const MENTIONS: Declared = Declared::removing(ContentClass::Comment, &[(THREADED, "mentions")]);

/// The VML shapes that draw comment notes, all of them or those on some cells:
/// a `v:shape` whose `x:ClientData` has `ObjectType="Note"`. A shape's kind is
/// in a child, so this edit reads each shape whole before cutting it.
pub(crate) struct CommentNotes<'a>(Option<&'a HashSet<CellCoord>>);

impl CommentNotes<'static> {
    /// Every note shape.
    pub(crate) const ALL: Self = Self(None);
}

impl<'a> CommentNotes<'a> {
    /// The note shapes on `cells`.
    pub(crate) fn on(cells: &'a HashSet<CellCoord>) -> Self {
        Self(Some(cells))
    }
}

impl Edit for CommentNotes<'_> {
    fn content(&self) -> Option<ContentClass> {
        Some(ContentClass::Comment)
    }

    fn apply(&self, raw: &str) -> Result<Option<Edited>> {
        // The cuts may nest: a crafted drawing can put a shape inside another.
        let notes = read_notes(raw)?
            .into_iter()
            .filter(|(_, cell)| self.0.is_none_or(|cells| cells.contains(cell)))
            .map(|(range, _)| range)
            .collect();
        Ok(Edited::removing(raw, notes))
    }
}

/// An open VML shape as [`read_notes`] reads it.
#[derive(Default)]
struct OpenShape {
    start: usize,
    note: bool,
    row: Option<u32>,
    column: Option<u32>,
}

/// The field of a note's client data whose text is being read, named as the
/// client data writes it.
#[derive(Debug, Clone, Copy)]
enum Field {
    Row,
    Column,
}

/// The shapes that draw the comment notes of the drawing `raw`, each with the
/// cell its client data names, in the order they end. A kind that does not
/// decode may be a note, so it is one; a note whose row or column does not
/// read as a number (an empty one included), or that names no row or no
/// column, may be any cell's, so it is refused.
fn read_notes(raw: &str) -> Result<Vec<(Range<usize>, CellCoord)>> {
    let mut reader = SpannedReader::new_ns(raw);
    let mut shapes: Vec<OpenShape> = Vec::new();
    // Whether each open element is a shape.
    let mut open: Vec<bool> = Vec::new();
    // The field being read, and its text so far as written.
    let mut field: Option<(Field, String)> = None;
    let mut notes = Vec::new();
    loop {
        let resolved = reader.read_resolved_event().map_err(malformed_xml)?;
        match resolved.event {
            Event::Eof => break,
            Event::Start(ref e) | Event::Empty(ref e) => {
                let local = e.local_name();
                let local = local.into_inner();
                let in_ns = |ns: &str| resolved.namespace.as_deref() == Some(ns);
                let opens = matches!(resolved.event, Event::Start(_));
                if in_ns(VML_EXCEL) {
                    match local {
                        "ClientData" => {
                            let mut note = false;
                            for attr in e.attributes() {
                                let attr = attr.map_err(malformed_xml)?;
                                note |= attr.key.as_ref() == "ObjectType"
                                    && attribute_value(&attr.value)
                                        .map_or(true, |kind| kind == "Note");
                            }
                            if note && let Some(shape) = shapes.last_mut() {
                                shape.note = true;
                            }
                        }
                        "Row" if opens => field = Some((Field::Row, String::new())),
                        "Column" if opens => field = Some((Field::Column, String::new())),
                        _ => {}
                    }
                }
                if opens {
                    let shape = in_ns(VML) && local == "shape";
                    if shape {
                        shapes.push(OpenShape {
                            start: resolved.span.start,
                            ..OpenShape::default()
                        });
                    }
                    open.push(shape);
                }
            }
            // A reference is an event of its own, part of the text around it.
            Event::Text(_) | Event::GeneralRef(_) => {
                if let Some((_, text)) = field.as_mut() {
                    text.push_str(&raw[resolved.span]);
                }
            }
            Event::End(_) => {
                if let (Some((field, text)), Some(shape)) = (field.take(), shapes.last_mut()) {
                    let text = unescape(&text).map_err(malformed_xml)?;
                    let value = text.trim().parse().map_err(|_| {
                        malformed_xml(format_args!("a note's {field:?} `{text}` is no number"))
                    })?;
                    match field {
                        Field::Row => shape.row = Some(value),
                        Field::Column => shape.column = Some(value),
                    }
                }
                if open.pop() == Some(true)
                    && let Some(shape) = shapes.pop()
                    && shape.note
                {
                    let (Some(row), Some(column)) = (shape.row, shape.column) else {
                        return Err(malformed_xml("a note names no row or no column"));
                    };
                    notes.push((shape.start..resolved.span.end, CellCoord::new(row, column)));
                }
            }
            _ => {}
        }
    }
    Ok(notes)
}

/// The text attributes a workbook surfaces for detection: its sheet, defined,
/// table, and table column names and the hyperlink locations that refer to them
/// (all fitted to Excel's rules when redacted, see [`names`]), a hyperlink's
/// display text, a data validation's prompt and error message, a scenario's
/// name, comment, and author, a custom view's name (often its owner's), and a
/// threaded-comment author's name and account.
///
/// [`names`]: super::names
pub(super) const TEXT_ATTRIBUTES: &[TextAttribute] = &[
    SHEET_NAME,
    DEFINED_NAME,
    TABLE_NAME,
    TABLE_DISPLAY_NAME,
    TABLE_COLUMN_NAME,
    HYPERLINK_LOCATION,
    TextAttribute::unqualified("hyperlink", "display"),
    TextAttribute::unqualified("dataValidation", "promptTitle"),
    TextAttribute::unqualified("dataValidation", "prompt"),
    TextAttribute::unqualified("dataValidation", "errorTitle"),
    TextAttribute::unqualified("dataValidation", "error"),
    TextAttribute::unqualified("scenario", "name"),
    TextAttribute::unqualified("scenario", "comment"),
    TextAttribute::unqualified("scenario", "user").of(Holds::PersonName),
    TextAttribute::unqualified("customWorkbookView", "name"),
    TextAttribute::unqualified("person", "displayName").of(Holds::CommentAuthor),
    TextAttribute::unqualified("person", "userId").of(Holds::CommentAuthor),
];

impl Sanitizer for SheetFormat {
    fn edits(&self, kind: PartKind) -> Gated {
        match kind {
            PartKind::Comments => &[
                (Gate::Always, &EDITING_SESSION_IDS),
                (Gate::Always, &COMMENT_DATES),
                (Gate::Always, &MENTIONS),
            ],
            PartKind::Drawing => &[
                (Gate::Always, &EDITING_SESSION_IDS),
                (Gate::UnlessKept, &CommentNotes::ALL),
            ],
            PartKind::Main => &[
                (Gate::Always, &EDITING_SESSION_IDS),
                (Gate::Always, &FILE_PATH),
                (Gate::Always, &CREDENTIALS),
                (Gate::Always, &EXTERNAL_WORKBOOKS),
            ],
            PartKind::Story | PartKind::Structure => &[(Gate::Always, &EDITING_SESSION_IDS)],
            _ => &[],
        }
    }
}

#[cfg(test)]
mod tests;
