//! [`DocProps`]: an OOXML package's document-property parts.
//!
//! The parts (`docProps/core.xml`, `docProps/app.xml`, `docProps/custom.xml`)
//! are each a text stream of kind [`Properties`], shared by docx, pptx, and
//! xlsx.
//!
//! When the properties are kept, every OOXML package surfaces each property
//! part as a stream beside its body: one segment per field, named by its key
//! (`dc:creator`, `TitlesOfParts/0`, `property/2`) and labelled with what it is
//! (an author, a timestamp, a company). Redaction edits the field values in
//! place; encode rewrites the property XML with the fields it changed, a field
//! redacted to nothing removed, which the owning package's document writes
//! back.
//!
//! [`Properties`]: ContentKind::Properties

use bytes::Bytes;
use elide_codec::extract::{Field, FieldStream};
use elide_codec::{FormatId, LocalId, StreamMut};
use elide_core::content::ContentKind;
use elide_core::modality::text::Text;
use hipstr::HipStr;

use crate::codec::local_id;
use crate::opc::{PartPath, PartReplacement, props};

/// A package's document-property parts, each a stream of its fields keyed by
/// the part it was read from. Shared by every OOXML document (docx, pptx,
/// xlsx).
#[derive(Default)]
pub(crate) struct DocProps {
    /// Each property part the package carries, in [`props::SURFACED_PARTS`]
    /// order.
    parts: Vec<PropertyPart>,
}

/// One property part: its XML as read, and a stream of its fields.
struct PropertyPart {
    path: PartPath,
    /// The part's XML as read, which a rewrite starts from: a custom property
    /// is keyed by its position here.
    xml: Bytes,
    /// One segment per field, named and written back by its key.
    fields: FieldStream<String>,
}

impl DocProps {
    /// The property parts a sanitized package of the format `format_id`
    /// carries, read through its `part_bytes` accessor: none when the policy
    /// strips them, as the sanitizing removed them.
    pub(crate) fn read(
        format_id: FormatId,
        mut part_bytes: impl FnMut(&str) -> Option<Bytes>,
    ) -> Self {
        let parts = props::SURFACED_PARTS
            .iter()
            .filter_map(|path| {
                let xml = part_bytes(path)?;
                Some(PropertyPart::new(PartPath::from(*path), xml, format_id))
            })
            .collect();
        Self { parts }
    }

    /// Lend each property stream, with its id: the path of its part.
    pub(crate) fn streams(&mut self) -> impl Iterator<Item = (LocalId, StreamMut<'_>)> {
        self.parts.iter_mut().map(|part| {
            (
                local_id(&part.path),
                StreamMut::new::<Text, _>(&mut part.fields),
            )
        })
    }

    /// Each property part's (possibly redacted) XML, as a replacement for the
    /// package part it was read from.
    pub(crate) fn replacements(&self) -> Vec<PartReplacement> {
        self.parts
            .iter()
            .map(|part| PartReplacement::new(part.path.clone(), part.xml()))
            .collect()
    }
}

impl PropertyPart {
    /// The part at `path` holding `xml`, its fields read once into a stream
    /// named after the format `format_id`.
    fn new(path: PartPath, xml: Bytes, format_id: FormatId) -> Self {
        let fields = props::fields(&xml).into_iter().map(|field| Field {
            id: HipStr::from(field.key.clone()),
            key: field.key,
            value: field.value,
            label: Some(field.label),
            kind: field.kind,
        });
        let fields = FieldStream::new(format_id, ContentKind::Properties, fields);
        Self { path, xml, fields }
    }

    /// The part's XML with every field redaction changed written back; the XML
    /// as read when none changed.
    fn xml(&self) -> Bytes {
        let edits = self.fields.edits();
        if edits.is_empty() {
            return self.xml.clone();
        }
        let edits: Vec<_> = edits
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect();
        props::rewrite(&self.xml, &edits)
    }
}

#[cfg(test)]
mod tests {
    use elide_codec::Stream;
    use elide_core::entity::{LabelRef, builtins};
    use elide_core::modality::DataWriter;
    use elide_core::modality::text::{TextLocation, TextReplacement};
    use elide_core::redaction::Redactions;

    use super::*;

    const FORMAT: FormatId = FormatId::new("elide.office.test");

    const CORE: &[u8] = br#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator>Jane Roe</dc:creator><dc:title>Quarterly plan</dc:title><cp:keywords>acquisition</cp:keywords></cp:coreProperties>"#;

    fn part(xml: &'static [u8]) -> PropertyPart {
        PropertyPart::new(
            PartPath::from("docProps/core.xml"),
            Bytes::from_static(xml),
            FORMAT,
        )
    }

    /// Where the field `id` reads in `part`'s stream, whole.
    fn field(part: &PropertyPart, id: &str) -> TextLocation {
        part.fields
            .chunks()
            .unwrap()
            .into_iter()
            .find(|chunk| chunk.id.as_deref() == Some(id))
            .map(|chunk| chunk.location)
            .expect(id)
    }

    #[test]
    fn each_field_is_a_segment_named_and_labelled_by_what_it_is() {
        let part = part(CORE);
        assert_eq!(part.fields.kind(), ContentKind::Properties);
        let segments: Vec<(Option<String>, String, Option<LabelRef>)> = part
            .fields
            .chunks()
            .unwrap()
            .into_iter()
            .map(|chunk| {
                let id = chunk.id.as_deref().map(str::to_owned);
                (id, chunk.data.as_str().to_owned(), chunk.label)
            })
            .collect();
        let field = |id: &str, value: &str, label: LabelRef| {
            (Some(id.to_owned()), value.to_owned(), Some(label))
        };
        let content = builtins::COMMUNICATIONS_CONTENT.to_ref();
        assert_eq!(
            segments,
            [
                field("dc:creator", "Jane Roe", builtins::PERSON_NAME.to_ref()),
                field("dc:title", "Quarterly plan", content.clone()),
                field("cp:keywords", "acquisition", content),
            ]
        );
    }

    #[test]
    fn an_unredacted_part_is_written_back_as_read() {
        assert_eq!(part(CORE).xml(), Bytes::from_static(CORE));
    }

    #[tokio::test]
    async fn a_field_redacted_to_nothing_is_removed_and_another_overwritten() {
        let mut part = part(CORE);
        let creator = field(&part, "dc:creator");
        let title = field(&part, "dc:title");
        part.fields
            .write_at(Redactions::from([
                (creator, TextReplacement::replaced("[REDACTED]")),
                (title, TextReplacement::Removed),
            ]))
            .await
            .unwrap();
        let xml = part.xml();
        let text = std::str::from_utf8(&xml).unwrap();
        assert!(
            text.contains("<dc:creator>[REDACTED]</dc:creator>"),
            "{text}"
        );
        assert!(!text.contains("title"), "{text}");
        let ids: Vec<String> = props::fields(&xml)
            .into_iter()
            .map(|field| field.key)
            .collect();
        assert_eq!(ids, ["dc:creator", "cp:keywords"]);
    }

    /// A custom property is keyed by its position when the part is read; one
    /// dropped by a batch must not shift the property a later batch names.
    #[tokio::test]
    async fn a_later_batch_edits_the_property_it_was_read_as() {
        const CUSTOM: &[u8] = br#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="Client"><vt:lpwstr>Acme</vt:lpwstr></property><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="Owner"><vt:lpwstr>Jane Roe</vt:lpwstr></property><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="4" name="City"><vt:lpwstr>Kyiv</vt:lpwstr></property></Properties>"#;
        let mut part = part(CUSTOM);
        let first = field(&part, "property/0");
        part.fields
            .write_at(Redactions::from([(first, TextReplacement::Removed)]))
            .await
            .unwrap();
        let second = field(&part, "property/1");
        part.fields
            .write_at(Redactions::from([(
                second,
                TextReplacement::replaced("[NAME]"),
            )]))
            .await
            .unwrap();
        let xml = part.xml();
        let text = std::str::from_utf8(&xml).unwrap();
        assert!(
            !text.contains("Acme") && !text.contains("Jane Roe"),
            "{text}"
        );
        let values: Vec<String> = props::fields(&xml)
            .into_iter()
            .map(|field| field.value)
            .collect();
        assert_eq!(values, ["Owner", "[NAME]", "City", "Kyiv"]);
    }
}
