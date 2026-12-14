//! What a key the rebuild does not copy held, as the [`ContentClass`] the audit
//! records.

use elide_core::content::ContentClass;
use lopdf::{Dictionary, Document};

use crate::pdf::reader::DictionaryExt;

/// What a catalog entry `key` held. The page tree and the attachments are
/// rebuilt rather than copied, so they are never recorded here, nor is a part
/// the rebuild copies itself ([`COPIED`]).
///
/// [`COPIED`]: super::COPIED
pub(super) fn catalog(key: &[u8]) -> Option<ContentClass> {
    Some(match key {
        b"Type" | b"Pages" | b"Names" | b"AF" | b"Dests" | b"Version" | b"OutputIntents"
        | b"ViewerPreferences" | b"PageLayout" | b"PageMode" | b"Extensions"
        | b"NeedsRendering" => {
            return None;
        }
        b"AcroForm" => ContentClass::FormField,
        b"Outlines" | b"Threads" | b"PageLabels" => ContentClass::Navigation,
        b"OpenAction" | b"AA" => ContentClass::Action,
        b"OCProperties" => ContentClass::Undisplayed,
        b"StructTreeRoot" | b"MarkInfo" => ContentClass::AltText,
        b"URI" | b"SpiderInfo" => ContentClass::Link,
        b"DSS" | b"Perms" | b"Legal" => ContentClass::Signature,
        _ => ContentClass::ApplicationData,
    })
}

/// What a catalog name tree `key` held. Named destinations are resolved into
/// the links that use them, and the attachments are rebuilt.
pub(super) fn name_tree(key: &[u8]) -> Option<ContentClass> {
    Some(match key {
        b"Dests" | b"EmbeddedFiles" => return None,
        b"JavaScript" => ContentClass::Script,
        b"IDS" | b"URLS" => ContentClass::Link,
        b"Renditions" | b"AlternatePresentations" => ContentClass::Control,
        b"AP" => ContentClass::Annotation,
        // Named pages and templates are pages a form spawns: never shown
        // until it does.
        b"Pages" | b"Templates" => ContentClass::Undisplayed,
        _ => ContentClass::ApplicationData,
    })
}

/// What a page or page-tree entry `key` held. What lays the page out and draws
/// it is rebuilt rather than copied.
pub(super) fn page(key: &[u8]) -> Option<ContentClass> {
    Some(match key {
        b"Type" | b"Parent" | b"Kids" | b"Count" | b"Resources" | b"MediaBox" | b"CropBox"
        | b"Rotate" | b"UserUnit" | b"Contents" | b"Group" | b"Annots" | b"AF" => return None,
        b"BleedBox" | b"TrimBox" | b"ArtBox" | b"OutputIntents" => return None,
        b"BoxColorInfo" | b"SeparationInfo" => ContentClass::Printer,
        b"LastModified"
        | b"Metadata"
        | b"VP"
        | b"DPart"
        | b"Tabs"
        | b"Dur"
        | b"Trans"
        | b"TemplateInstantiated" => ContentClass::Properties,
        b"Thumb" => ContentClass::Thumbnail,
        b"AA" | b"PresSteps" => ContentClass::Action,
        b"B" => ContentClass::Navigation,
        b"ID" | b"PZ" => ContentClass::Link,
        b"StructParents" => ContentClass::AltText,
        _ => ContentClass::ApplicationData,
    })
}

/// What a trailer entry `key` held, or `None` for the file structure a save
/// rewrites.
pub(super) fn trailer(key: &[u8]) -> Option<ContentClass> {
    match key {
        b"Root" | b"Size" | b"Prev" | b"XRefStm" | b"Type" | b"W" | b"Index" | b"Length"
        | b"Filter" | b"DecodeParms" => None,
        b"Info" => Some(ContentClass::Properties),
        b"ID" => Some(ContentClass::Identifier),
        _ => Some(ContentClass::ApplicationData),
    }
}

/// What an entry `key` of any other copied object held. A key the specification
/// does not define is application data.
pub(super) fn entry(key: &[u8]) -> ContentClass {
    match key {
        b"Metadata" | b"LastModified" | b"Desc" | b"CreationDate" | b"ModDate" | b"CheckSum"
        | b"Mac" | b"CI" | b"RF" | b"Measure" | b"PtData" | b"Info" | b"OutputCondition" => {
            ContentClass::Properties
        }
        b"PieceInfo" | b"Alternates" => ContentClass::ApplicationData,
        b"AA" | b"A" => ContentClass::Action,
        b"Thumb" => ContentClass::Thumbnail,
        b"OC" => ContentClass::Undisplayed,
        b"StructParent" | b"StructParents" => ContentClass::AltText,
        b"OPI" | b"Ref" => ContentClass::Link,
        _ => ContentClass::ApplicationData,
    }
}

/// What the annotation `dict` is, by its subtype: a form widget, a link, rich
/// media, or (every other subtype) a markup annotation.
pub(super) fn annotation(doc: &Document, dict: &Dictionary) -> ContentClass {
    match dict.name(doc, b"Subtype").unwrap_or_default() {
        b"Widget" => ContentClass::FormField,
        b"Link" => ContentClass::Link,
        b"Screen" | b"RichMedia" | b"Movie" | b"Sound" | b"3D" => ContentClass::Control,
        _ => ContentClass::Annotation,
    }
}
