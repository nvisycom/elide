//! The WordprocessingML element edits: what hides inside the parts a Word
//! document keeps.
//!
//! - **Editor fingerprints**, always: the `rsid` editing-session ids, paragraph
//!   and text ids, document ids, the session table, range permissions (which
//!   name their editors), and document protection (a password hash).
//! - **Tracked revisions**, unless revisions are kept: insertions are accepted
//!   (their marks unwrapped, their content kept), deletions applied (removed
//!   with their content, a deleted table row or cell whole), moves resolved
//!   the same way, and every property-change record dropped, so the document
//!   is its final visible text. The setting that turns tracking back on goes
//!   too. Kept, a deletion's text and every change's author are surfaced as
//!   revisions.
//! - **Comment anchors**, unless comments are kept: the range marks and
//!   reference runs that tie text to a removed comment.
//! - **Settings that leave the document**, always: the attached template,
//!   mail-merge data sources, and XSLT save transforms.
//! - **Document variables**, always: custom data never surfaced to detection.
//! - **Custom XML bindings**, always: the content-control bindings into the
//!   custom XML data store, which is stripped.
//! - **Collaboration dates**, always: when a comment was written or a change
//!   made. A date cannot be redacted without breaking the document, so it goes
//!   even when comments or revisions are kept; the authors are surfaced instead
//!   (see [`TEXT_ATTRIBUTES`]).
//!
//! A form field's entries, default, and labels, and a table's caption and
//! description, are visible content, surfaced as what they are (see
//! [`TEXT_ATTRIBUTES`]).

use std::ops::Range;

use elide_core::Result;
use elide_core::content::ContentClass;
use quick_xml::events::Event;

use super::{CommentAnchors, WordFormat};
use crate::opc::names::{NameGroup, NameReference, NameRule, Numbering, ReferenceForm, Unique};
use crate::opc::sanitize::{Gate, Gated, Sanitizer};
use crate::opc::xml::edit::{Declared, Edit, Edited, Local, SpannedReader};
use crate::opc::xml::ns::{W, W14, W15, transitional};
use crate::opc::{HiddenAttributes, Holds, Names, Ns, PartKind, TextAttribute, malformed_xml};

/// The editing-session ids: the `rsid` table and attributes, and the paragraph
/// and text ids.
const EDITING_SESSION_IDS: Declared = Declared::removing(ContentClass::Identifier, &[(W, "rsids")])
    .with_attributes(&[
        (W, Local::Prefix("rsid")),
        (W14, Local::Exact("paraId")),
        (W14, Local::Exact("textId")),
    ]);

/// The document ids.
const DOCUMENT_IDS: Declared =
    Declared::removing(ContentClass::Identifier, &[(W14, "docId"), (W15, "docId")]);

/// Range permissions, which name the users allowed to edit, and document and
/// write protection, which carry a password hash.
const CREDENTIALS: Declared = Declared::removing(
    ContentClass::Credential,
    &[
        (W, "permStart"),
        (W, "permEnd"),
        (W, "documentProtection"),
        (W, "writeProtection"),
    ],
);

/// Settings that reach outside the document: the attached template and an XSLT
/// save transform. Their relationships are external, so the reference cascade
/// would drop them too; naming them keeps a setting with no relationship from
/// surviving.
const LINKS: Declared = Declared::removing(
    ContentClass::Link,
    &[(W, "attachedTemplate"), (W, "saveThroughXslt")],
);

/// The mail-merge data source, inline or linked.
const DATA_CONNECTIONS: Declared =
    Declared::removing(ContentClass::DataConnection, &[(W, "mailMerge")]);

/// The elements that accept every tracked revision.
const REVISIONS: Declared = Declared {
    content: ContentClass::Revision,
    remove: &[
        (W, "del"),
        (W, "moveFrom"),
        (W, "moveFromRangeStart"),
        (W, "moveFromRangeEnd"),
        (W, "moveToRangeStart"),
        (W, "moveToRangeEnd"),
        (W, "rPrChange"),
        (W, "pPrChange"),
        (W, "sectPrChange"),
        (W, "tblPrChange"),
        (W, "tblPrExChange"),
        (W, "trPrChange"),
        (W, "tcPrChange"),
        (W, "tblGridChange"),
        (W, "numberingChange"),
        (W, "cellIns"),
        (W, "cellDel"),
        (W, "cellMerge"),
        (W, "customXmlInsRangeStart"),
        (W, "customXmlInsRangeEnd"),
        (W, "customXmlDelRangeStart"),
        (W, "customXmlDelRangeEnd"),
        (W, "customXmlMoveFromRangeStart"),
        (W, "customXmlMoveFromRangeEnd"),
        (W, "customXmlMoveToRangeStart"),
        (W, "customXmlMoveToRangeEnd"),
        (W, "trackRevisions"),
    ],
    unwrap: &[(W, "ins"), (W, "moveTo")],
    attributes: &[],
};

/// The table rows and cells a tracked change deletes: a `w:tr` whose `w:trPr`
/// holds `w:del`, and a `w:tc` whose `w:tcPr` holds `w:cellDel`. The deletion
/// is marked in a child, so this edit reads each row and cell whole before
/// cutting it; it runs before [`REVISIONS`], which removes the markers.
struct DeletedTableParts;

impl Edit for DeletedTableParts {
    fn content(&self) -> Option<ContentClass> {
        Some(ContentClass::Revision)
    }

    fn apply(&self, raw: &str) -> Result<Option<Edited>> {
        cut_deleted_table_parts(raw)
    }
}

/// An open element of a story as [`cut_deleted_table_parts`] reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opened {
    /// A row or a cell, from this offset, and whether its deletion is marked.
    Table {
        start: usize,
        deleted: bool,
    },
    /// A row's or a cell's properties.
    Properties {
        marker: &'static str,
    },
    Other,
}

/// `raw` without the table rows and cells a tracked change deletes. The count
/// is of the rows and cells cut.
fn cut_deleted_table_parts(raw: &str) -> Result<Option<Edited>> {
    if !raw.contains("cellDel") && !raw.contains("trPr") {
        return Ok(None);
    }
    let mut reader = SpannedReader::new_ns(raw);
    let mut open: Vec<Opened> = Vec::new();
    let mut cuts: Vec<Range<usize>> = Vec::new();
    loop {
        let resolved = reader.read_resolved_event().map_err(malformed_xml)?;
        match resolved.event {
            Event::Eof => break,
            Event::Start(ref e) | Event::Empty(ref e) => {
                let local = e.local_name();
                let local = local.into_inner();
                let in_w = resolved.namespace.as_deref().map(transitional) == Some(W);
                // A marker in the properties of the open row or cell.
                if let Some(&Opened::Properties { marker }) = open.last()
                    && in_w
                    && local == marker
                    && let Some(Opened::Table { deleted, .. }) = open.iter_mut().rev().nth(1)
                {
                    *deleted = true;
                }
                if matches!(resolved.event, Event::Start(_)) {
                    let parent_table = matches!(open.last(), Some(Opened::Table { .. }));
                    open.push(match local {
                        "tr" | "tc" if in_w => Opened::Table {
                            start: resolved.span.start,
                            deleted: false,
                        },
                        "trPr" if in_w && parent_table => Opened::Properties { marker: "del" },
                        "tcPr" if in_w && parent_table => Opened::Properties { marker: "cellDel" },
                        _ => Opened::Other,
                    });
                }
            }
            Event::End(_) => {
                if let Some(Opened::Table {
                    start,
                    deleted: true,
                }) = open.pop()
                {
                    cuts.push(start..resolved.span.end);
                }
            }
            _ => {}
        }
    }
    // The cuts may nest: a deleted row can hold a table with one of its own.
    Ok(Edited::removing(raw, cuts))
}

/// Document variables: name-value data no field surfaces.
const VARIABLES: Declared = Declared::removing(ContentClass::CustomData, &[(W, "docVars")]);

/// Content-control bindings into the custom XML data store.
const BINDINGS: Declared = Declared::removing(ContentClass::CustomData, &[(W, "dataBinding")]);

/// When a comment was written.
const COMMENT_DATES: HiddenAttributes = HiddenAttributes::strip(
    ContentClass::Comment,
    &[word("comment", "date"), any("commentExtensible", "dateUtc")],
);

/// When a tracked change was made.
const CHANGE_DATES: HiddenAttributes = HiddenAttributes::strip(
    ContentClass::Revision,
    &[TextAttribute::new(
        (Ns::In(W), Local::Any),
        (Ns::In(W), "date"),
    )],
);

/// A bookmark's name, which a person may name after anyone.
const BOOKMARK_NAME: TextAttribute = any("bookmarkStart", "name");

/// The bookmark a hyperlink inside the document goes to.
const HYPERLINK_ANCHOR: TextAttribute = any("hyperlink", "anchor");

/// The bookmark names.
const BOOKMARKS: NameGroup = NameGroup::new("bookmark");

/// The longest bookmark name Word accepts, in characters.
const MAX_BOOKMARK_NAME: usize = 40;

/// A document's bookmarks: a redacted name is fitted to Word's rules for one
/// (see [`fit_bookmark_name`]) and unique, and a hyperlink to it follows. A
/// field naming it (`REF`, `PAGEREF`) does not.
pub(super) static NAMES: Names = Names {
    rules: &[NameRule {
        attribute: BOOKMARK_NAME,
        group: BOOKMARKS,
        unique: Unique::InPackage,
        fit: fit_bookmark_name,
        max: Some(MAX_BOOKMARK_NAME),
        numbering: Numbering::Underscored,
    }],
    references: &[NameReference {
        attribute: HYPERLINK_ANCHOR,
        group: BOOKMARKS,
        form: ReferenceForm::Exact,
    }],
};

/// `name` as a bookmark name: every character but a letter, a digit, and `_`
/// becomes `_`, leading characters that are not letters are dropped, and the
/// result is capped at [`MAX_BOOKMARK_NAME`] characters; an empty result is
/// `Bookmark`.
fn fit_bookmark_name(name: &str) -> String {
    let fitted: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .skip_while(|c| !c.is_alphabetic())
        .take(MAX_BOOKMARK_NAME)
        .collect();
    if fitted.is_empty() {
        "Bookmark".to_owned()
    } else {
        fitted
    }
}

/// A Word attribute `attribute` on the element `element`.
const fn word(element: &'static str, attribute: &'static str) -> TextAttribute {
    TextAttribute::new((Ns::In(W), Local::Exact(element)), (Ns::In(W), attribute))
}

/// The attribute `attribute` on the element `element`, each in any namespace.
const fn any(element: &'static str, attribute: &'static str) -> TextAttribute {
    TextAttribute::new((Ns::Any, Local::Exact(element)), (Ns::Any, attribute))
}

/// The text attributes a Word document surfaces for detection.
pub(super) const TEXT_ATTRIBUTES: &[TextAttribute] = &[
    BOOKMARK_NAME,
    HYPERLINK_ANCHOR,
    any("fldSimple", "instr"),
    any("comment", "author").of(Holds::CommentAuthor),
    any("person", "author").of(Holds::CommentAuthor),
    any("comment", "initials").of(Holds::CommentAuthor),
    any("presenceInfo", "userId").of(Holds::CommentAuthor),
    // The comment authors come first: every other author is a change's.
    TextAttribute::new((Ns::Any, Local::Any), (Ns::Any, "author")).of(Holds::ChangeAuthor),
    any("listEntry", "val").of(Holds::FormField),
    any("listItem", "displayText").of(Holds::FormField),
    any("listItem", "value").of(Holds::FormField),
    any("default", "val").of(Holds::FormField),
    word("helpText", "val").of(Holds::FormField),
    word("statusText", "val").of(Holds::FormField),
    word("alias", "val").of(Holds::FormField),
    word("tag", "val").of(Holds::FormField),
    word("tblCaption", "val").of(Holds::AltText),
    word("tblDescription", "val").of(Holds::AltText),
];

/// The edits of every WordprocessingML part. The dates go even when comments
/// or revisions are kept.
const EDITS: Gated = &[
    (Gate::Always, &EDITING_SESSION_IDS),
    (Gate::Always, &DOCUMENT_IDS),
    (Gate::Always, &CREDENTIALS),
    (Gate::Always, &LINKS),
    (Gate::Always, &DATA_CONNECTIONS),
    (Gate::Always, &VARIABLES),
    (Gate::Always, &BINDINGS),
    (Gate::Always, &COMMENT_DATES),
    (Gate::Always, &CHANGE_DATES),
    (Gate::UnlessKept, &DeletedTableParts),
    (Gate::UnlessKept, &REVISIONS),
    (Gate::UnlessKept, &CommentAnchors::ALL),
];

impl Sanitizer for WordFormat {
    fn edits(&self, kind: PartKind) -> Gated {
        match kind {
            PartKind::Main | PartKind::Story | PartKind::Comments | PartKind::Structure => EDITS,
            _ => &[],
        }
    }
}

#[cfg(test)]
mod tests;
