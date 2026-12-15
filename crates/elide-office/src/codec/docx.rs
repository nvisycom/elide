//! DOCX codec: binds the WordprocessingML engine format to the shared [`ooxml`]
//! codec adapter.
//!
//! Everything but the format identity lives in [`super::ooxml`]: the document
//! is a body [`ExtractStream`] over the element-text blocks
//! [`OoxmlPackage::extract`] recovers plus its embedding / document-property
//! blobs, re-packed via the shared `OoxmlDocument`.
//!
//! [`ExtractStream`]: elide_codec::extract::ExtractStream
//! [`OoxmlPackage::extract`]: crate::text_package::OoxmlPackage::extract

use elide_codec::{Format, FormatId};
use elide_core::content::ContentClass;

use super::CodecIdentity;
use super::ooxml::{self, OoxmlCodec};
use crate::docx::WordFormat;

/// The DOCX codec seam: WordprocessingML over the shared OOXML adapter.
#[derive(Debug)]
pub(crate) struct DocxCodec;

impl CodecIdentity for DocxCodec {
    const CONTENT_TYPE: &'static str =
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
    const EXTENSION: &'static str = "docx";
    const FORMAT_ID: FormatId = FormatId::new("elide.document.docx");
    const SURFACES: &'static [ContentClass] = &[
        ContentClass::Properties,
        ContentClass::Comment,
        ContentClass::Revision,
        ContentClass::AltText,
        ContentClass::FormField,
    ];
}

impl OoxmlCodec for DocxCodec {
    type Format = WordFormat;
}

/// The DOCX [`Format`]: Word documents, resolved by `.docx`.
pub fn format() -> Format {
    ooxml::format::<DocxCodec>()
}

#[cfg(test)]
mod tests {
    use elide_codec::content::{Charset, ContentData};
    use elide_codec::extract::ExtractStream;
    use elide_codec::{EncodeContext, Native, Stream};
    use elide_core::content::EffectiveContentPolicy;
    use elide_core::modality::Chunk;
    use elide_core::modality::text::{SourceRef, Text, TextLocation};

    use super::*;
    use crate::codec::ooxml::{OoxmlAddress, OoxmlDocument, decode_native};
    use crate::test_util;

    const BODY_PART: &str = "word/document.xml";

    /// The body part XML carrying `body_text`, as written, in one `w:t` run.
    fn body_xml(body_text: &str) -> String {
        format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{body_text}</w:t></w:r></w:p></w:body></w:document>"#
        )
    }

    /// A minimal one-part `.docx` whose body carries `body_text` in a `w:t`
    /// run.
    fn docx_with_body(body_text: &str) -> ContentData {
        let body = body_xml(body_text);
        let package = test_util::pack_typed(&[
            (
                "_rels/.rels",
                "",
                br#"<?xml version="1.0"?><Relationships/>"#,
            ),
            (
                BODY_PART,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
                body.as_bytes(),
            ),
        ]);
        ContentData::new(package.into())
    }

    /// Decode `content` into its native DOCX document.
    fn decode(content: ContentData) -> OoxmlDocument<DocxCodec> {
        decode_native::<DocxCodec>(content, EffectiveContentPolicy::strip_all()).unwrap()
    }

    /// The first chunk whose decoded text equals `value`.
    fn chunk_for(stream: &ExtractStream<OoxmlAddress>, value: &str) -> Chunk<Text> {
        stream
            .chunks()
            .unwrap()
            .into_iter()
            .find(|chunk| chunk.data.as_str() == value)
            .expect("chunk")
    }

    #[tokio::test]
    async fn source_span_maps_a_finding_across_an_entity_including_its_raw_bytes() {
        // The body text is `Alice &amp; Bob`, decoded to `Alice & Bob`. A finding
        // over the whole decoded text must point back at the raw bytes including
        // the `&amp;`, one contiguous raw range, entity bytes and all.
        let raw = body_xml("Alice &amp; Bob");
        let doc = decode(docx_with_body("Alice &amp; Bob"));
        let stream = &doc.body;
        let chunk = chunk_for(stream, "Alice & Bob");

        // Decoded "Alice & Bob" is 11 bytes; lift the whole value.
        let lifted = stream
            .lift(&chunk, TextLocation::inline(0..11))
            .expect("in bounds");

        let head = raw.find("Alice").unwrap();
        let tail_end = raw.find("</w:t>").unwrap();
        assert_eq!(
            lifted.source_refs(),
            &[SourceRef::in_part(head..tail_end, BODY_PART)][..]
        );
        // The single range spans the entity: `&amp;` is inside it, not a hole.
        assert_eq!(&raw[head..tail_end], "Alice &amp; Bob");
    }

    #[tokio::test]
    async fn source_span_of_just_the_decoded_entity_char_is_the_entity_raw() {
        // Redacting only the decoded `&` (offset 6..7) must point at all 5 raw
        // bytes of `&amp;`, never an empty or partial range.
        let raw = body_xml("Alice &amp; Bob");
        let doc = decode(docx_with_body("Alice &amp; Bob"));
        let stream = &doc.body;
        let chunk = chunk_for(stream, "Alice & Bob");

        let lifted = stream
            .lift(&chunk, TextLocation::inline(6..7))
            .expect("in bounds");
        let amp = raw.find("&amp;").unwrap();
        assert_eq!(
            lifted.source_refs(),
            &[SourceRef::in_part(amp..amp + "&amp;".len(), BODY_PART)][..]
        );
    }

    #[tokio::test]
    async fn source_span_of_a_finding_before_the_entity_is_one_run() {
        let raw = body_xml("Alice &amp; Bob");
        let doc = decode(docx_with_body("Alice &amp; Bob"));
        let stream = &doc.body;
        let chunk = chunk_for(stream, "Alice & Bob");

        // Decoded "Alice" is 0..5, wholly before the entity → a single raw run.
        let lifted = stream
            .lift(&chunk, TextLocation::inline(0..5))
            .expect("in bounds");
        let head = raw.find("Alice").unwrap();
        assert_eq!(
            lifted.source_refs(),
            &[SourceRef::in_part(head..head + 5, BODY_PART)][..]
        );
    }

    #[tokio::test]
    async fn redacts_an_entity_located_only_by_source() {
        // A review layer adds an entity by selecting text in the part, it can
        // express the raw part byte span but not the decoded-stream `range`. The
        // redaction is located purely by `.source` and must edit the right bytes.
        use elide_core::modality::DataWriter;
        use elide_core::modality::text::TextReplacement;
        use elide_core::redaction::Redactions;

        let raw = body_xml("Alice Bob");
        let mut doc = decode(docx_with_body("Alice Bob"));

        // The raw span of "Bob" in the part, what a DOM selection yields. The
        // reviewer has no decoded-stream range, only this raw span, so the
        // location is genuinely source-only (no faked `range`).
        let bob = raw.find("Bob").unwrap();
        let location = TextLocation::marked_source(SourceRef::in_part(bob..bob + 3, BODY_PART));
        assert!(location.is_marked());

        doc.body
            .write_at(Redactions::from([(
                location,
                TextReplacement::replaced("[NAME]"),
            )]))
            .await
            .unwrap();

        // The rebuilt part has "Bob" replaced, "Alice" untouched.
        let out = Native::encode(&doc, EncodeContext::leaf(Charset::utf8())).unwrap();
        // The output is an OPC package; the body part contains the replacement.
        let body_bytes =
            test_util::read_part(out.as_bytes(), BODY_PART).expect("body part present");
        let body = String::from_utf8(body_bytes).expect("body part is UTF-8");
        assert!(body.contains("Alice [NAME]"), "body was: {body}");
        assert!(!body.contains("Alice Bob"));
    }

    /// Decoding, redacting, and re-encoding a whole document under a policy,
    /// the way the engine drives a format.
    mod surfaces {
        use elide_codec::Document;
        use elide_core::content::{ContentDisposition, HiddenContentPolicy};
        use elide_core::entity::{LabelRef, builtins};
        use elide_core::modality::ChunkReader;

        use super::*;

        const CORE_PART: &str = "docProps/core.xml";

        /// A document whose body holds a tracked deletion beside a comment, and
        /// whose core properties name its author and last editor.
        fn document() -> ContentData {
            let w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
            let body = format!(
                r#"<?xml version="1.0"?><w:document xmlns:w="{w}"><w:body><w:p><w:r><w:t>kept</w:t></w:r><w:del w:id="1" w:author="Jane Roe"><w:r><w:delText>gone</w:delText></w:r></w:del></w:p></w:body></w:document>"#
            );
            let comments = format!(
                r#"<?xml version="1.0"?><w:comments xmlns:w="{w}"><w:comment w:id="0" w:author="John Doe"><w:p><w:r><w:t>check this</w:t></w:r></w:p></w:comment></w:comments>"#
            );
            let core = r#"<?xml version="1.0"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator>Jane Roe</dc:creator><cp:lastModifiedBy>John Doe</cp:lastModifiedBy></cp:coreProperties>"#;
            let package = test_util::pack_typed(&[
                (
                    BODY_PART,
                    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
                    body.as_bytes(),
                ),
                (
                    "word/comments.xml",
                    "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml",
                    comments.as_bytes(),
                ),
                (
                    CORE_PART,
                    "application/vnd.openxmlformats-package.core-properties+xml",
                    core.as_bytes(),
                ),
            ]);
            ContentData::new(package.into())
        }

        /// The policy keeping `classes`, flagged.
        fn flagging(classes: &[ContentClass]) -> HiddenContentPolicy {
            classes
                .iter()
                .fold(HiddenContentPolicy::default(), |policy, &class| {
                    policy.with_class(class, ContentDisposition::Flag)
                })
        }

        async fn decode(policy: &HiddenContentPolicy) -> Document {
            format().decode(document(), policy).await.unwrap()
        }

        /// How many items of `class` decode stripped from `doc`.
        fn stripped(doc: &Document, class: ContentClass) -> usize {
            doc.stripped()
                .iter()
                .filter(|entry| entry.class == class)
                .map(|entry| entry.count)
                .sum()
        }

        /// A segment as a test reads it: its id, text, label, and class.
        type Segment = (Option<String>, String, Option<String>, Option<ContentClass>);

        /// Each chunk of the text stream `id`.
        fn segments(doc: &mut Document, id: &str) -> Vec<Segment> {
            doc.stream_mut::<Text>(id)
                .unwrap()
                .chunks()
                .unwrap()
                .into_iter()
                .map(|chunk| {
                    (
                        chunk.id.as_deref().map(str::to_owned),
                        chunk.data.as_str().to_owned(),
                        chunk.label.map(|label| label.as_str().to_owned()),
                        chunk.class,
                    )
                })
                .collect()
        }

        fn label(builtin: &LabelRef) -> Option<String> {
            Some(builtin.as_str().to_owned())
        }

        #[test]
        fn the_format_surfaces_what_its_decode_keeps() {
            assert_eq!(
                format().surfaces(),
                [
                    ContentClass::Body,
                    ContentClass::Properties,
                    ContentClass::Comment,
                    ContentClass::Revision,
                    ContentClass::AltText,
                    ContentClass::FormField,
                ]
            );
        }

        #[tokio::test]
        async fn hidden_content_is_stripped_and_recorded_by_default() {
            let mut doc = decode(&HiddenContentPolicy::default()).await;
            assert_eq!(stripped(&doc, ContentClass::Properties), 1);
            assert_eq!(stripped(&doc, ContentClass::Comment), 1);
            assert!(stripped(&doc, ContentClass::Revision) > 0);
            assert!(doc.stream_mut::<Text>(CORE_PART).is_none());
            let body = segments(&mut doc, "body");
            assert_eq!(body, [(None, "kept".to_owned(), None, None)]);
        }

        #[tokio::test]
        async fn kept_properties_are_a_stream_of_named_fields() {
            let policy = flagging(&[ContentClass::Properties]);
            let mut doc = decode(&policy).await;
            assert_eq!(stripped(&doc, ContentClass::Properties), 0);
            let stream = doc.stream_mut::<Text>(CORE_PART).unwrap();
            assert_eq!(stream.class(), ContentClass::Properties);
            let person = label(&builtins::PERSON_NAME.to_ref());
            assert_eq!(
                segments(&mut doc, CORE_PART),
                [
                    (
                        Some("dc:creator".to_owned()),
                        "Jane Roe".to_owned(),
                        person.clone(),
                        None
                    ),
                    (
                        Some("cp:lastModifiedBy".to_owned()),
                        "John Doe".to_owned(),
                        person,
                        None
                    ),
                ]
            );
        }

        #[tokio::test]
        async fn kept_comments_and_revisions_are_segments_of_their_class() {
            let policy = flagging(&[ContentClass::Comment, ContentClass::Revision]);
            let mut doc = decode(&policy).await;
            let body = segments(&mut doc, "body");
            let segment = |text: &str| {
                body.iter()
                    .find(|(_, read, ..)| read == text)
                    .map(|(_, _, label, class)| (label.clone(), *class))
                    .unwrap_or_else(|| panic!("{text} not in {body:?}"))
            };
            let person = label(&builtins::PERSON_NAME.to_ref());
            let says = label(&builtins::COMMUNICATIONS_CONTENT.to_ref());
            assert_eq!(segment("kept"), (None, None));
            assert_eq!(
                segment("gone"),
                (says.clone(), Some(ContentClass::Revision))
            );
            assert_eq!(
                segment("Jane Roe"),
                (person.clone(), Some(ContentClass::Revision))
            );
            assert_eq!(segment("check this"), (says, Some(ContentClass::Comment)));
            assert_eq!(segment("John Doe"), (person, Some(ContentClass::Comment)));
            // Unredacted, the output is what decode read.
            doc.encode().unwrap();
        }

        /// Kept revisions do not keep comments, nor the other way round.
        #[tokio::test]
        async fn each_class_is_kept_on_its_own() {
            let mut doc = decode(&flagging(&[ContentClass::Revision])).await;
            assert_eq!(stripped(&doc, ContentClass::Comment), 1);
            let classes: Vec<Option<ContentClass>> = segments(&mut doc, "body")
                .into_iter()
                .map(|(.., class)| class)
                .collect();
            assert!(
                !classes.contains(&Some(ContentClass::Comment)),
                "{classes:?}"
            );
            assert!(
                classes.contains(&Some(ContentClass::Revision)),
                "{classes:?}"
            );
            doc.encode().unwrap();
        }

        /// The output check refuses a document holding what its policy strips.
        #[test]
        fn validate_rejects_content_the_policy_strips() {
            let doc = decode_native::<DocxCodec>(document(), EffectiveContentPolicy::strip_all())
                .unwrap();
            let error = doc.validate(&document()).unwrap_err();
            assert_eq!(error.kind(), elide_core::ErrorKind::Sanitization);
        }
    }
}
