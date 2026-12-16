//! What a key the rebuild does not copy held, as the [`ContentKind`] the audit
//! records.

use elide_core::content::ContentKind;
use lopdf::{Dictionary, Document};

use crate::pdf::reader::DictionaryExt;

/// What a catalog entry `key` held. The page tree and the attachments are
/// rebuilt rather than copied, so they are never recorded here, nor is a part
/// the rebuild copies itself ([`COPIED`]).
///
/// [`COPIED`]: super::COPIED
pub(super) fn catalog(key: &[u8]) -> Option<ContentKind> {
    Some(match key {
        b"Type" | b"Pages" | b"Names" | b"AF" | b"Dests" | b"Version" | b"OutputIntents"
        | b"ViewerPreferences" | b"PageLayout" | b"PageMode" | b"Extensions"
        | b"NeedsRendering" => {
            return None;
        }
        b"AcroForm" => ContentKind::FormField,
        b"Outlines" | b"Threads" | b"PageLabels" => ContentKind::Navigation,
        b"OpenAction" | b"AA" => ContentKind::Action,
        b"OCProperties" => ContentKind::Undisplayed,
        b"StructTreeRoot" | b"MarkInfo" => ContentKind::AltText,
        b"URI" | b"SpiderInfo" => ContentKind::Link,
        b"DSS" | b"Perms" | b"Legal" => ContentKind::Signature,
        _ => ContentKind::ApplicationData,
    })
}

/// What a catalog name tree `key` held. Named destinations are resolved into
/// the links that use them, and the attachments are rebuilt.
pub(super) fn name_tree(key: &[u8]) -> Option<ContentKind> {
    Some(match key {
        b"Dests" | b"EmbeddedFiles" => return None,
        b"JavaScript" => ContentKind::Script,
        b"IDS" | b"URLS" => ContentKind::Link,
        b"Renditions" | b"AlternatePresentations" => ContentKind::Control,
        b"AP" => ContentKind::Annotation,
        // Named pages and templates are pages a form spawns: never shown
        // until it does.
        b"Pages" | b"Templates" => ContentKind::Undisplayed,
        _ => ContentKind::ApplicationData,
    })
}

/// What a page or page-tree entry `key` held. What lays the page out and draws
/// it is rebuilt rather than copied.
pub(super) fn page(key: &[u8]) -> Option<ContentKind> {
    Some(match key {
        b"Type" | b"Parent" | b"Kids" | b"Count" | b"Resources" | b"MediaBox" | b"CropBox"
        | b"Rotate" | b"UserUnit" | b"Contents" | b"Group" | b"Annots" | b"AF" => return None,
        b"BleedBox" | b"TrimBox" | b"ArtBox" | b"OutputIntents" => return None,
        b"BoxColorInfo" | b"SeparationInfo" => ContentKind::Printer,
        b"LastModified"
        | b"Metadata"
        | b"VP"
        | b"DPart"
        | b"Tabs"
        | b"Dur"
        | b"Trans"
        | b"TemplateInstantiated" => ContentKind::Properties,
        b"Thumb" => ContentKind::Thumbnail,
        b"AA" | b"PresSteps" => ContentKind::Action,
        b"B" => ContentKind::Navigation,
        b"ID" | b"PZ" => ContentKind::Link,
        b"StructParents" => ContentKind::AltText,
        _ => ContentKind::ApplicationData,
    })
}

/// What a trailer entry `key` held, or `None` for the file structure a save
/// rewrites.
pub(super) fn trailer(key: &[u8]) -> Option<ContentKind> {
    match key {
        b"Root" | b"Size" | b"Prev" | b"XRefStm" | b"Type" | b"W" | b"Index" | b"Length"
        | b"Filter" | b"DecodeParms" => None,
        b"Info" => Some(ContentKind::Properties),
        b"ID" => Some(ContentKind::Identifier),
        _ => Some(ContentKind::ApplicationData),
    }
}

/// What an entry `key` of any other copied object held. A key the specification
/// does not define is application data.
pub(super) fn entry(key: &[u8]) -> ContentKind {
    match key {
        b"Metadata" | b"LastModified" | b"Desc" | b"CreationDate" | b"ModDate" | b"CheckSum"
        | b"Mac" | b"CI" | b"RF" | b"Measure" | b"PtData" | b"Info" | b"OutputCondition" => {
            ContentKind::Properties
        }
        b"PieceInfo" | b"Alternates" => ContentKind::ApplicationData,
        b"AA" | b"A" => ContentKind::Action,
        b"Thumb" => ContentKind::Thumbnail,
        b"OC" => ContentKind::Undisplayed,
        b"StructParent" | b"StructParents" => ContentKind::AltText,
        b"OPI" | b"Ref" => ContentKind::Link,
        _ => ContentKind::ApplicationData,
    }
}

/// What the annotation `dict` is, by its subtype: a form widget, a link, rich
/// media, or (every other subtype) a markup annotation.
pub(super) fn annotation(doc: &Document, dict: &Dictionary) -> ContentKind {
    match dict.name(doc, b"Subtype").unwrap_or_default() {
        b"Widget" => ContentKind::FormField,
        b"Link" => ContentKind::Link,
        b"Screen" | b"RichMedia" | b"Movie" | b"Sound" | b"3D" => ContentKind::Control,
        _ => ContentKind::Annotation,
    }
}
