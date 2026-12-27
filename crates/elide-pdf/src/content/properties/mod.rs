//! A PDF's document properties, as the fields the codec surfaces.
//!
//! A PDF describes itself in two places: the document information dictionary
//! (the trailer's `/Info`: `/Title`, `/Author`, `/Producer`, the dates, and any
//! key a writer adds), and the XMP packet of the catalog's `/Metadata` stream
//! (`dc:creator`, `xmp:CreatorTool`, `xmpMM:History`, ...). Each text value of
//! either is one field, named by its key (`Info/Author`) or its path in the
//! packet (`xmp:dc:creator[1]`), and classed and labelled as what it holds: an
//! `/Info` entry as its XMP equivalent ([`info_name`]). The catalog's `/Lang`
//! is a field (`Lang`) too when it is no language tag. Each field is written
//! back once redacted, and one redacted to nothing is removed: the entry, or
//! the packet's value (and the array or structure it leaves empty).
//!
//! The rebuild copies what is a property, and what is structure
//! ([`xmp_kind`]), and leaves the rest behind.

pub(crate) mod date;
mod redact;
pub(crate) mod xmp;

use elide_codec::extract::typed::FieldKind;
use elide_core::Result;
use elide_core::content::ContentKind;
use elide_core::entity::LabelRef;
use elide_core::entity::builtins::{COMMUNICATIONS_CONTENT, DATE_TIME, PERSON_NAME, PRODUCT};
use lopdf::{Stream, dictionary};

use self::date::PdfDate;
use self::xmp::{
    DC, Leaf, Name, PDF, PDFA_ID, PDFUA_ID, PDFX, PDFX_ID, PHOTOSHOP, Packet, ST_EVT, ST_JOB,
    ST_REF, XMP, XMP_DM, XMP_MM, XMP_RIGHTS,
};
use crate::pdf::{Edit, Redact};

/// Where a property is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PropertyKey {
    /// The `/Info` entry of this key.
    Info(String),
    /// The XMP value at this path.
    Xmp(String),
    /// The catalog's `/Lang`, when it is no language tag.
    Lang,
}

impl PropertyKey {
    /// The field's id: `Info/<key>`, `xmp:<path>`, or `Lang`.
    pub(crate) fn id(&self) -> String {
        match self {
            Self::Info(key) => format!("Info/{key}"),
            Self::Xmp(path) => format!("xmp:{path}"),
            Self::Lang => "Lang".to_owned(),
        }
    }
}

/// One document property: where it is, its text as written, what it holds,
/// and the kind of value it takes.
#[derive(Debug, Clone)]
pub(crate) struct Property {
    pub(crate) key: PropertyKey,
    pub(crate) value: String,
    pub(crate) label: Option<LabelRef>,
    pub(crate) kind: PropertyKind,
}

/// What a document property holds, each written in the syntax of where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PropertyKind {
    /// Any text.
    Text,
    /// A date in the document information, written as a PDF date
    /// ([`PDF_DATE`]).
    ///
    /// [`PDF_DATE`]: date::PDF_DATE
    InfoDate,
    /// A date in the XMP packet, written in ISO 8601 ([`XMP_DATE`]).
    ///
    /// [`XMP_DATE`]: date::XMP_DATE
    XmpDate,
}

impl FieldKind for PropertyKind {
    type Value = String;

    /// A PDF date surfaced as the ISO 8601 date it names.
    fn surfaced(&self, stored: String) -> String {
        match self {
            Self::InfoDate => stored
                .parse::<PdfDate>()
                .map_or(stored, |date| date.0.to_string()),
            Self::Text | Self::XmpDate => stored,
        }
    }

    fn read(&self, text: &str) -> Option<String> {
        match self {
            Self::Text => Some(text.to_owned()),
            Self::InfoDate => date::PDF_DATE.read(text).map(|at| PdfDate(at).to_string()),
            Self::XmpDate => date::XMP_DATE.read(text).map(|at| at.to_string()),
        }
    }
}

/// The kind of value the document information entry `key` takes.
pub(crate) fn info_kind(key: &str) -> PropertyKind {
    match key {
        "CreationDate" | "ModDate" => PropertyKind::InfoDate,
        _ => PropertyKind::Text,
    }
}

/// The kind of value the XMP field `name` takes: a date where it holds one,
/// text for any other.
pub(crate) fn xmp_field_kind(name: &Name) -> PropertyKind {
    let date = matches!(
        (name.ns.as_str(), name.local.as_str()),
        (DC, "date")
            | (XMP, "CreateDate" | "ModifyDate" | "MetadataDate")
            | (ST_EVT, "when")
            | (PHOTOSHOP, "DateCreated")
    );
    if date {
        PropertyKind::XmpDate
    } else {
        PropertyKind::Text
    }
}

/// Rewrite each property `edits` names with its new text, removing one given
/// none.
///
/// The XMP values are rewritten in `packet`, the packet the document holds,
/// and it is written back.
///
/// # Errors
///
/// [`ErrorKind::Redaction`] for an edit naming a property the document does not
/// hold, or one leaving the XMP packet larger than a packet is read to.
///
/// [`ErrorKind::Redaction`]: elide_core::ErrorKind::Redaction
pub(crate) struct PropertyRedaction<'a> {
    pub(crate) edits: &'a [(PropertyKey, Option<String>)],
    pub(crate) packet: Option<&'a Packet>,
}

impl Redact for PropertyRedaction<'_> {
    fn redact(self, edit: &mut Edit) -> Result<()> {
        redact::apply(edit, self.edits, self.packet)
    }
}

/// The metadata stream holding the packet `bytes`.
///
/// It is not compressed, so a reader that does not decode PDF still finds it
/// (PDF/A forbids a filter on it).
pub(crate) fn packet_stream(bytes: Vec<u8>) -> Stream {
    Stream::new(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        bytes,
    )
}

/// The XMP name the document information entry `key` is mirrored as.
///
/// A standard entry is its equivalent (ISO 32000-2, 14.3.2); any other is the
/// Adobe PDF custom property of its key.
pub(crate) fn info_name(key: &str) -> Name {
    let (ns, local) = match key {
        "Title" => (DC, "title"),
        "Author" => (DC, "creator"),
        "Subject" => (DC, "description"),
        "Keywords" => (PDF, "Keywords"),
        "Creator" => (XMP, "CreatorTool"),
        "Producer" => (PDF, "Producer"),
        "CreationDate" => (XMP, "CreateDate"),
        "ModDate" => (XMP, "ModifyDate"),
        "Trapped" => (PDF, "Trapped"),
        custom => (PDFX, custom),
    };
    Name {
        ns: ns.to_owned(),
        local: local.to_owned(),
    }
}

/// What the XMP field `name` holds, where it is known.
pub(crate) fn xmp_label(name: &Name) -> Option<LabelRef> {
    let label = match (name.ns.as_str(), name.local.as_str()) {
        (DC, "creator" | "contributor")
        | (XMP_RIGHTS, "Owner")
        | (PHOTOSHOP, "CaptionWriter")
        | (PDF, "Author") => &PERSON_NAME,
        (DC, "date")
        | (XMP, "CreateDate" | "ModifyDate" | "MetadataDate")
        | (ST_EVT, "when")
        | (PHOTOSHOP, "DateCreated") => &DATE_TIME,
        (XMP, "CreatorTool") | (PDF, "Producer") | (ST_EVT, "softwareAgent") => &PRODUCT,
        (DC, "title" | "description" | "subject") | (PDF, "Keywords") => &COMMUNICATIONS_CONTENT,
        _ => return None,
    };
    Some(label.to_ref())
}

/// What the XMP `leaf`, holding `value`, is, or `None` for structure.
///
/// Structure is a declaration of a standard the document conforms to
/// ([`declares_conformance`]): it says nothing of the document's subject.
/// Otherwise a leaf is an identifier of the document, a revision, an editing
/// session or a job, a place it was kept (a path, or a link when `value` is a
/// URL), a thumbnail, or else a property: the schemas a PDF/A packet's
/// extension describes are properties, kept and stripped with the properties
/// they describe.
///
/// Media management references the documents a document came from
/// (`xmpMM:DerivedFrom`, `xmpMM:Ingredients`, `xmpMM:ManagedFrom`,
/// `xmpMM:RenditionOf`, the references of `xmpMM:Manifest`), each a resource
/// reference whose ids and paths are named here by their fields.
pub(crate) fn xmp_kind(leaf: &Leaf<'_>, value: &str) -> Option<ContentKind> {
    if declares_conformance(leaf, value) {
        return None;
    }
    if leaf.top.is(XMP, "Thumbnails") {
        return Some(ContentKind::Thumbnail);
    }
    if leaf.top.is(PHOTOSHOP, "DocumentAncestors") {
        return Some(ContentKind::Identifier);
    }
    Some(match (leaf.name.ns.as_str(), leaf.name.local.as_str()) {
        (XMP_MM, "DocumentID" | "InstanceID" | "OriginalDocumentID")
        | (ST_REF, "documentID" | "instanceID" | "originalDocumentID")
        | (ST_EVT, "instanceID")
        | (ST_JOB, "id")
        | (DC, "identifier")
        | (XMP, "Identifier")
        | (PHOTOSHOP, "TransmissionReference") => ContentKind::Identifier,
        (PDFX, local) if local.ends_with("ID") => ContentKind::Identifier,
        (ST_REF, "filePath" | "lastURL" | "manageTo" | "manageUI" | "alternatePaths")
        | (XMP_MM, "LastURL" | "ManageTo" | "ManageUI")
        | (XMP, "BaseURL")
        | (XMP_RIGHTS, "WebStatement" | "Certificate")
        | (ST_JOB, "url")
        | (XMP_DM, "path") => locator(value),
        _ => ContentKind::Properties,
    })
}

/// Whether the XMP `leaf`, holding `value`, declares a standard the document
/// conforms to: a property identifying the PDF/A, PDF/UA or PDF/X part,
/// conformance level, revision, amendment or correction, held as a simple
/// value of its own (not within an array or structure) and of the shape it
/// takes. A number, a level's letter, or a short version token: what else it
/// holds is no declaration.
fn declares_conformance(leaf: &Leaf<'_>, value: &str) -> bool {
    enum Shape {
        Number,
        Letter,
        Token,
    }
    let shape = match (leaf.name.ns.as_str(), leaf.name.local.as_str()) {
        (PDFA_ID | PDFUA_ID, "part" | "rev") => Shape::Number,
        (PDFA_ID, "conformance") => Shape::Letter,
        (PDFA_ID | PDFUA_ID, "amd" | "corr")
        | (PDFX_ID, "GTS_PDFXVersion" | "GTS_PDFXConformance") => Shape::Token,
        _ => return false,
    };
    // Up to `max` ASCII characters, each `of` the kind.
    let ascii =
        |max: usize, of: fn(u8) -> bool| (1..=max).contains(&value.len()) && value.bytes().all(of);
    let of_shape = match shape {
        Shape::Number => ascii(4, |b| b.is_ascii_digit()),
        Shape::Letter => ascii(1, |b| b.is_ascii_alphabetic()),
        Shape::Token => {
            ascii(16, |b| b.is_ascii_alphanumeric() || b"/-:.".contains(&b))
                && value.bytes().any(|b| b.is_ascii_digit())
        }
    };
    of_shape && !leaf.path.contains(['[', '/'])
}

/// What a place `value` names is: a link when it is a URL of a scheme other
/// than `file`, or else a path.
fn locator(value: &str) -> ContentKind {
    let scheme = value.split_once(':').map(|(scheme, _)| scheme);
    let url = scheme.is_some_and(|scheme| {
        // One letter is a drive, not a scheme.
        scheme.len() > 1
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            && !scheme.eq_ignore_ascii_case("file")
    });
    if url {
        ContentKind::Link
    } else {
        ContentKind::FilePath
    }
}
