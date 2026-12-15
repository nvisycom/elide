//! The properties and outline field streams, end to end: decoded, redacted,
//! encoded, and checked.

use bytes::Bytes;
use elide_codec::Document;
use elide_codec::content::ContentData;
use elide_core::ErrorKind;
use elide_core::content::{ContentClass, HiddenContentPolicy};
use elide_core::entity::builtins::{PERSON_NAME, PRODUCT};
use elide_core::modality::text::{Text, TextReplacement};
use elide_core::modality::{ChunkReader, DataWriter};
use elide_core::redaction::Redactions;
use lopdf::{Object, Stream, dictionary};

use super::{OUTLINE_PART_ID, PROPERTIES_PART_ID, pdf_format};
use crate::content::properties::xmp::MAX_PACKET_BYTES;
use crate::pdf::Pdf;
use crate::sanitize::Check;
use crate::test_util::{DocBuilder, Page, shown, type1};

/// An XMP packet naming the author, the document's id, and its PDF/A part.
const PACKET: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/"
  xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/"
  xmpMM:DocumentID="uuid:0123" pdfaid:part="2" pdfaid:conformance="B">
<dc:creator><rdf:Seq><rdf:li>Jane Roe</rdf:li></rdf:Seq></dc:creator>
</rdf:Description>
</rdf:RDF>
</x:xmpmeta>"#;

/// A one-page document whose `/Info` names its author and producer (and
/// sets `/Trapped`, which is no text), and whose XMP packet is [`PACKET`].
fn described() -> Bytes {
    let mut pdf = DocBuilder::new();
    let font = pdf.add(type1("Helvetica"));
    let xmp = pdf.stream(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        PACKET.as_bytes().to_vec(),
    );
    let info = pdf.add(dictionary! {
        "Author" => Object::string_literal("Jane Roe"),
        "Producer" => Object::string_literal("Writer 1.0"),
        "Trapped" => "False",
    });
    pdf.page(Page::new().font("F1", font).ops(shown("Hello")))
        .catalog("Metadata", xmp)
        .trailer("Info", info);
    Bytes::from(pdf.bytes())
}

/// The policy that scans the document properties.
fn scanned() -> HiddenContentPolicy {
    HiddenContentPolicy::scanning([ContentClass::Properties])
}

async fn decoded(bytes: Bytes, policy: &HiddenContentPolicy) -> Document {
    pdf_format()
        .decode(ContentData::new(bytes), policy)
        .await
        .unwrap()
}

fn stripped(doc: &Document, class: ContentClass) -> usize {
    doc.stripped()
        .iter()
        .filter(|entry| entry.class == class)
        .map(|entry| entry.count)
        .sum()
}

/// Each field's id and text of the stream `part`, in order.
fn fields(doc: &mut Document, part: &str) -> Vec<(String, String)> {
    let stream = doc.stream_mut::<Text>(part).unwrap();
    stream
        .chunks()
        .unwrap()
        .into_iter()
        .map(|chunk| {
            let id = chunk.id.as_deref().unwrap_or_default().to_owned();
            (id, chunk.data.as_str().to_owned())
        })
        .collect()
}

fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(id, text)| ((*id).to_owned(), (*text).to_owned()))
        .collect()
}

/// Under the default policy the properties are stripped and recorded, and
/// the output holds none of them; the packet's conformance declaration,
/// structure, is kept in a packet of its own, which the check accepts.
#[tokio::test]
async fn properties_are_stripped_by_default() {
    let mut doc = decoded(described(), &HiddenContentPolicy::default()).await;
    assert!(doc.stream_mut::<Text>(PROPERTIES_PART_ID).is_none());
    // The information dictionary, and `dc:creator`.
    assert_eq!(stripped(&doc, ContentClass::Properties), 2);
    assert_eq!(stripped(&doc, ContentClass::Identifier), 1);
    let out = doc.encode().unwrap();
    let text = String::from_utf8_lossy(out.as_bytes());
    for leaked in ["Jane Roe", "Writer", "uuid", "dc:creator"] {
        assert!(!text.contains(leaked), "{leaked} survived: {text}");
    }
    assert!(text.contains("<pdfaid:part>2</pdfaid:part>"), "{text}");
    assert!(
        text.contains("<pdfaid:conformance>B</pdfaid:conformance>"),
        "{text}"
    );
    Pdf::open(out.as_bytes())
        .unwrap()
        .read(Check::default())
        .unwrap();
}

/// A packet holding nothing but properties is not written under the default
/// policy.
#[tokio::test]
async fn a_packet_of_properties_alone_is_not_written_by_default() {
    let mut pdf = DocBuilder::new();
    let font = pdf.add(type1("Helvetica"));
    let packet = PACKET.replace(r#" pdfaid:part="2" pdfaid:conformance="B""#, "");
    let xmp = pdf.add(Stream::new(dictionary! {}, packet.into_bytes()));
    pdf.page(Page::new().font("F1", font).ops(shown("Hello")))
        .catalog("Metadata", xmp);
    let doc = decoded(Bytes::from(pdf.bytes()), &HiddenContentPolicy::default()).await;
    let out = doc.encode().unwrap();
    assert!(!String::from_utf8_lossy(out.as_bytes()).contains("xmpmeta"));
}

/// A document information entry is classed as its XMP mirror: a custom
/// entry holding an id is stripped and recorded as an identifier, like
/// `pdfx:DocumentID`, and never surfaced.
#[tokio::test]
async fn an_info_entry_is_classed_as_its_xmp_mirror() {
    let mut pdf = DocBuilder::new();
    let font = pdf.add(type1("Helvetica"));
    let info = pdf.add(dictionary! {
        "Title" => Object::string_literal("Q3 report"),
        "DocumentID" => Object::string_literal("uuid:4567"),
    });
    pdf.page(Page::new().font("F1", font).ops(shown("Hello")))
        .trailer("Info", info);
    let mut doc = decoded(Bytes::from(pdf.bytes()), &scanned()).await;
    assert_eq!(
        fields(&mut doc, PROPERTIES_PART_ID),
        pairs(&[("Info/Title", "Q3 report")])
    );
    assert_eq!(stripped(&doc, ContentClass::Identifier), 1);
    let out = doc.encode().unwrap();
    assert!(!String::from_utf8_lossy(out.as_bytes()).contains("uuid"));
    Pdf::open(out.as_bytes())
        .unwrap()
        .read(Check {
            policy: pdf_format().resolve(&scanned()),
        })
        .unwrap();
}

/// A language that is no language tag is a property: surfaced when the
/// properties are kept, written back as redacted, and removed when redacted
/// away.
#[tokio::test]
async fn a_language_that_is_no_tag_is_a_property() {
    let mut pdf = DocBuilder::new();
    let font = pdf.add(type1("Helvetica"));
    pdf.page(Page::new().font("F1", font).ops(shown("Hello")))
        .catalog("Lang", Object::string_literal("Jane Roe"));
    let bytes = Bytes::from(pdf.bytes());
    let policy = pdf_format().resolve(&scanned());
    for (replacement, written) in [
        (TextReplacement::replaced("[NAME]"), Some("[NAME]")),
        (TextReplacement::Removed, None),
    ] {
        let mut doc = decoded(bytes.clone(), &scanned()).await;
        assert_eq!(
            fields(&mut doc, PROPERTIES_PART_ID),
            pairs(&[("Lang", "Jane Roe")])
        );
        assert_eq!(stripped(&doc, ContentClass::Properties), 0);
        let mut stream = doc.stream_mut::<Text>(PROPERTIES_PART_ID).unwrap();
        let chunks = stream.chunks().unwrap();
        let redactions = Redactions::from([(chunks[0].location.clone(), replacement)]);
        stream.write_at(redactions).await.unwrap();
        let out = Pdf::open(doc.encode().unwrap().as_bytes()).unwrap();
        let lang = out.doc().catalog().unwrap().get(b"Lang").ok();
        let lang = lang.map(|lang| lopdf::decode_text_string(lang).unwrap());
        assert_eq!(lang.as_deref(), written);
        out.read(Check { policy }).unwrap();
    }
}

/// Kept properties are a stream of their class, a segment per field named
/// by its key and labelled by what it holds; what is no property is
/// stripped and recorded as what it is.
#[tokio::test]
async fn kept_properties_are_surfaced_by_field() {
    let mut doc = decoded(described(), &scanned()).await;
    let stream = doc.stream_mut::<Text>(PROPERTIES_PART_ID).unwrap();
    assert_eq!(stream.class(), ContentClass::Properties);
    let chunks = stream.chunks().unwrap();
    let labels: Vec<_> = chunks.iter().map(|chunk| chunk.label.clone()).collect();
    assert_eq!(
        labels,
        [
            Some(PERSON_NAME.to_ref()),
            Some(PRODUCT.to_ref()),
            Some(PERSON_NAME.to_ref())
        ]
    );
    assert_eq!(
        fields(&mut doc, PROPERTIES_PART_ID),
        pairs(&[
            ("Info/Author", "Jane Roe"),
            ("Info/Producer", "Writer 1.0"),
            ("xmp:dc:creator[1]", "Jane Roe"),
        ])
    );
    // `/Trapped` is no text, and the document id no property.
    assert_eq!(stripped(&doc, ContentClass::Properties), 1);
    assert_eq!(stripped(&doc, ContentClass::Identifier), 1);

    let out = doc.encode().unwrap();
    let text = String::from_utf8_lossy(out.as_bytes());
    assert!(text.contains("pdfaid:part"), "{text}");
    assert!(!text.contains("uuid:0123"), "{text}");
}

/// A field rewritten is written back; one redacted away is removed, and the
/// fields left keep their ids.
#[tokio::test]
async fn a_field_redacted_away_is_removed() {
    let mut doc = decoded(described(), &scanned()).await;
    let mut stream = doc.stream_mut::<Text>(PROPERTIES_PART_ID).unwrap();
    let chunks = stream.chunks().unwrap();
    let redactions = Redactions::from([
        (
            chunks[0].location.clone(),
            TextReplacement::replaced("[NAME]"),
        ),
        (chunks[2].location.clone(), TextReplacement::Removed),
    ]);
    stream.write_at(redactions).await.unwrap();
    let out = doc.encode().unwrap();

    let mut again = decoded(out.to_bytes(), &scanned()).await;
    assert_eq!(
        fields(&mut again, PROPERTIES_PART_ID),
        pairs(&[("Info/Author", "[NAME]"), ("Info/Producer", "Writer 1.0")])
    );
    let text = String::from_utf8_lossy(out.as_bytes());
    assert!(
        !text.contains("Jane Roe") && !text.contains("dc:creator"),
        "{text}"
    );
    assert!(text.contains("pdfaid:part"), "{text}");
}

/// Output holding properties passes the check of the policy that keeps
/// them, and fails the check of one that strips them.
#[tokio::test]
async fn the_check_rejects_properties_the_policy_strips() {
    let kept = decoded(described(), &scanned()).await;
    let out = Pdf::open(kept.encode().unwrap().as_bytes()).unwrap();
    let policy = pdf_format().resolve(&scanned());
    out.read(Check { policy }).unwrap();
    assert!(out.read(Check::default()).is_err());
}

/// A packet the model cannot read is stripped and recorded, never shipped.
#[tokio::test]
async fn an_unreadable_packet_is_stripped() {
    let mut pdf = DocBuilder::new();
    let font = pdf.add(type1("Helvetica"));
    let xmp = pdf.add(Stream::new(dictionary! {}, b"<x:xmpmeta>".to_vec()));
    pdf.page(Page::new().font("F1", font).ops(shown("Hello")))
        .catalog("Metadata", xmp);
    let mut doc = decoded(Bytes::from(pdf.bytes()), &scanned()).await;
    assert_eq!(stripped(&doc, ContentClass::Properties), 1);
    assert!(fields(&mut doc, PROPERTIES_PART_ID).is_empty());
    let out = doc.encode().unwrap();
    assert!(!String::from_utf8_lossy(out.as_bytes()).contains("xmpmeta"));
}

/// An InDesign-style packet: the author, kept, beside the ids of the
/// document, its ancestors and what it was made from, the places those
/// were kept, and a thumbnail.
const INDESIGN: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/"
  xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/"
  xmlns:stRef="http://ns.adobe.com/xap/1.0/sType/ResourceRef#"
  xmlns:stMfs="http://ns.adobe.com/xap/1.0/sType/ManifestItem#"
  xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/"
  xmlns:xmpGImg="http://ns.adobe.com/xap/1.0/g/img/"
  xmpMM:DocumentID="xmp.did:doc-1" xmpMM:InstanceID="xmp.iid:inst-1"
  dc:identifier="isbn:id-3" xmp:BaseURL="https://intranet.example/jane/">
<dc:creator><rdf:Seq><rdf:li>Jane Roe</rdf:li></rdf:Seq></dc:creator>
<xmp:Identifier><rdf:Bag><rdf:li>urn:id-4</rdf:li></rdf:Bag></xmp:Identifier>
<photoshop:DocumentAncestors><rdf:Bag>
 <rdf:li>xmp.did:ancestor-1</rdf:li><rdf:li>adobe:docid:indd:ancestor-2</rdf:li>
</rdf:Bag></photoshop:DocumentAncestors>
<xmpMM:DerivedFrom rdf:parseType="Resource">
 <stRef:instanceID>xmp.iid:from-1</stRef:instanceID>
 <stRef:documentID>xmp.did:from-2</stRef:documentID>
 <stRef:lastURL>file:///C:/Users/jane/brief.indd</stRef:lastURL>
</xmpMM:DerivedFrom>
<xmpMM:ManagedFrom stRef:filePath="/Users/jane/managed.indd"/>
<xmpMM:Ingredients><rdf:Bag><rdf:li rdf:parseType="Resource">
 <stRef:filePath>C:\Users\jane\logo.ai</stRef:filePath>
 <stRef:documentID>xmp.did:ingredient-1</stRef:documentID>
</rdf:li></rdf:Bag></xmpMM:Ingredients>
<xmpMM:Manifest><rdf:Seq><rdf:li rdf:parseType="Resource">
 <stMfs:linkForm>ReferenceStream</stMfs:linkForm>
 <stMfs:reference stRef:filePath="https://cdn.example/jane.png"/>
</rdf:li></rdf:Seq></xmpMM:Manifest>
<xmp:Thumbnails><rdf:Alt><rdf:li rdf:parseType="Resource">
 <xmpGImg:format>JPEG</xmpGImg:format><xmpGImg:width>256</xmpGImg:width>
 <xmpGImg:height>256</xmpGImg:height><xmpGImg:image>/9j/thumb</xmpGImg:image>
</rdf:li></rdf:Alt></xmp:Thumbnails>
</rdf:Description>
</rdf:RDF>
</x:xmpmeta>"#;

/// Kept properties hold no identifier, path, link or thumbnail of the
/// packet: each is stripped and recorded as what it is, a top-level item
/// once for each of these it held, and the output holds none of them.
#[tokio::test]
async fn packet_ids_paths_and_thumbnails_are_stripped() {
    let mut pdf = DocBuilder::new();
    let font = pdf.add(type1("Helvetica"));
    let xmp = pdf.stream(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        INDESIGN.as_bytes().to_vec(),
    );
    pdf.page(Page::new().font("F1", font).ops(shown("Hello")))
        .catalog("Metadata", xmp);
    let mut doc = decoded(Bytes::from(pdf.bytes()), &scanned()).await;
    assert_eq!(
        fields(&mut doc, PROPERTIES_PART_ID),
        pairs(&[
            ("xmp:dc:creator[1]", "Jane Roe"),
            ("xmp:xmpMM:Manifest[1]/stMfs:linkForm", "ReferenceStream"),
        ])
    );
    // The document's two ids, `dc:identifier`, `xmp:Identifier`, the two
    // ancestors, and one for each of `DerivedFrom` and the ingredient.
    assert_eq!(stripped(&doc, ContentClass::Identifier), 8);
    // `lastURL`, `ManagedFrom`'s path and the ingredient's.
    assert_eq!(stripped(&doc, ContentClass::FilePath), 3);
    // `BaseURL`, and the manifest's reference.
    assert_eq!(stripped(&doc, ContentClass::Link), 2);
    assert_eq!(stripped(&doc, ContentClass::Thumbnail), 1);

    let out = doc.encode().unwrap();
    let text = String::from_utf8_lossy(out.as_bytes());
    for leaked in [
        "id-",
        "inst-",
        "ancestor",
        "from-",
        "ingredient",
        "jane",
        "thumb",
    ] {
        assert!(!text.contains(leaked), "{leaked} survived: {text}");
    }
    assert!(text.contains("Jane Roe"), "{text}");
    let checked = Pdf::open(out.as_bytes()).unwrap();
    checked
        .read(Check {
            policy: pdf_format().resolve(&scanned()),
        })
        .unwrap();
}

/// A one-page document with an outline: `Jane Roe` going to the page, with
/// `Fees` (which opens a web page) under it, and `Summary` going to the
/// page by a `/GoTo` and naming a structure element.
fn outlined() -> Bytes {
    let mut pdf = DocBuilder::new();
    let font = pdf.add(type1("Helvetica"));
    pdf.page(Page::new().font("F1", font).ops(shown("Hello")));
    let (mut doc, pages) = pdf.finish();
    let [root, first, child, second] = [(); 4].map(|()| doc.new_object_id());
    let fit = vec![pages[0].into(), "Fit".into()];
    doc.objects.insert(
        first,
        Object::Dictionary(dictionary! {
            "Title" => Object::string_literal("Jane Roe"),
            "Parent" => root, "Next" => second, "First" => child, "Last" => child,
            "Count" => 1, "Dest" => fit.clone(),
        }),
    );
    doc.objects.insert(
        child,
        Object::Dictionary(dictionary! {
            "Title" => Object::string_literal("Fees"),
            "Parent" => first,
            "A" => dictionary! { "S" => "URI", "URI" => Object::string_literal("https://example.com") },
        }),
    );
    doc.objects.insert(
        second,
        Object::Dictionary(dictionary! {
            "Title" => Object::string_literal("Summary"),
            "Parent" => root, "Prev" => first,
            "A" => dictionary! { "S" => "GoTo", "D" => fit },
            "C" => vec![1.into(), 0.into(), 0.into()],
            "SE" => dictionary! { "S" => "P" },
        }),
    );
    doc.objects.insert(
        root,
        Object::Dictionary(dictionary! {
            "Type" => "Outlines", "First" => first, "Last" => second, "Count" => 3,
        }),
    );
    doc.catalog_mut().unwrap().set("Outlines", root);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    Bytes::from(bytes)
}

/// The outline is a stream of navigation, a segment per item named by its
/// place; what an item does besides go somewhere in the document is
/// stripped and recorded.
#[tokio::test]
async fn outline_titles_are_surfaced_by_item() {
    let mut doc = decoded(outlined(), &HiddenContentPolicy::default()).await;
    let stream = doc.stream_mut::<Text>(OUTLINE_PART_ID).unwrap();
    assert_eq!(stream.class(), ContentClass::Navigation);
    assert_eq!(
        fields(&mut doc, OUTLINE_PART_ID),
        pairs(&[
            ("Outline/1", "Jane Roe"),
            ("Outline/1/1", "Fees"),
            ("Outline/2", "Summary"),
        ])
    );
    assert_eq!(stripped(&doc, ContentClass::Action), 1);
    assert_eq!(stripped(&doc, ContentClass::Navigation), 0);
    let out = doc.encode().unwrap();
    let reread = lopdf::Document::load_mem(out.as_bytes()).unwrap();
    let text = String::from_utf8_lossy(out.as_bytes());
    assert!(!text.contains("example.com"), "{text}");
    // Both items that go to the page still do.
    assert_eq!(text.matches("/Fit").count(), 2, "{text}");
    assert!(reread.catalog().unwrap().has(b"Outlines"));
}

/// An item whose title is redacted away is removed, its children taking its
/// place; a title rewritten is written back.
#[tokio::test]
async fn an_item_titled_away_is_removed() {
    let mut doc = decoded(outlined(), &HiddenContentPolicy::default()).await;
    let mut stream = doc.stream_mut::<Text>(OUTLINE_PART_ID).unwrap();
    let chunks = stream.chunks().unwrap();
    let redactions = Redactions::from([
        (chunks[0].location.clone(), TextReplacement::Removed),
        (
            chunks[2].location.clone(),
            TextReplacement::replaced("[TITLE]"),
        ),
    ]);
    stream.write_at(redactions).await.unwrap();
    let out = doc.encode().unwrap();
    assert!(!String::from_utf8_lossy(out.as_bytes()).contains("Jane Roe"));

    let mut again = decoded(out.to_bytes(), &HiddenContentPolicy::default()).await;
    assert_eq!(
        fields(&mut again, OUTLINE_PART_ID),
        pairs(&[("Outline/1", "Fees"), ("Outline/2", "[TITLE]")])
    );
}

/// Output holding an outline fails the check of a policy that strips
/// navigation.
#[tokio::test]
async fn the_check_rejects_an_outline_the_policy_strips() {
    let doc = decoded(outlined(), &HiddenContentPolicy::default()).await;
    let out = Pdf::open(doc.encode().unwrap().as_bytes()).unwrap();
    out.read(Check::default()).unwrap();
    let stripping = HiddenContentPolicy::default().resolve(|_| false);
    assert!(out.read(Check { policy: stripping }).is_err());
}

/// A one-page document whose XMP packet holds the `rdf:Description`
/// `description`.
fn with_packet(description: &str) -> Bytes {
    let packet = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
{description}
</rdf:RDF>
</x:xmpmeta>"#
    );
    let mut pdf = DocBuilder::new();
    let font = pdf.add(type1("Helvetica"));
    let xmp = pdf.stream(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        packet.into_bytes(),
    );
    pdf.page(Page::new().font("F1", font).ops(shown("Hello")))
        .catalog("Metadata", xmp);
    Bytes::from(pdf.bytes())
}

/// A conformance property written as a structure is no declaration: what it
/// holds is classed by its own name, here a path, stripped and recorded.
#[tokio::test]
async fn a_conformance_property_holding_a_structure_is_no_structure() {
    let bytes = with_packet(
        r#"<rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/"
  xmlns:stRef="http://ns.adobe.com/xap/1.0/sType/ResourceRef#" pdfaid:conformance="B">
<pdfaid:part rdf:parseType="Resource"><stRef:filePath>/Users/jane/a.pdf</stRef:filePath></pdfaid:part>
</rdf:Description>"#,
    );
    let doc = decoded(bytes, &HiddenContentPolicy::default()).await;
    assert_eq!(stripped(&doc, ContentClass::FilePath), 1);
    let out = doc.encode().unwrap();
    let text = String::from_utf8_lossy(out.as_bytes());
    assert!(!text.contains("jane"), "{text}");
    assert!(
        text.contains("<pdfaid:conformance>B</pdfaid:conformance>"),
        "{text}"
    );
    Pdf::open(out.as_bytes())
        .unwrap()
        .read(Check::default())
        .unwrap();
}

/// A conformance property holding what is no declaration of its shape is a
/// property: stripped and recorded by default, surfaced when kept.
#[tokio::test]
async fn a_conformance_property_holding_text_is_a_property() {
    let bytes = with_packet(
        r#"<rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/"
  pdfaid:part="Jane Roe" pdfaid:conformance="B"/>"#,
    );
    let doc = decoded(bytes.clone(), &HiddenContentPolicy::default()).await;
    assert_eq!(stripped(&doc, ContentClass::Properties), 1);
    let out = doc.encode().unwrap();
    let text = String::from_utf8_lossy(out.as_bytes());
    assert!(!text.contains("Jane"), "{text}");
    assert!(text.contains("pdfaid:conformance"), "{text}");

    let mut doc = decoded(bytes, &scanned()).await;
    assert_eq!(
        fields(&mut doc, PROPERTIES_PART_ID),
        pairs(&[("xmp:pdfaid:part", "Jane Roe")])
    );
}

/// A PDF/A extension schema describes properties: it is stripped with them by
/// default, and kept and surfaced with them.
#[tokio::test]
async fn an_extension_schema_goes_with_the_properties() {
    let bytes = with_packet(
        r#"<rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/"
  xmlns:pdfaExtension="http://www.aiim.org/pdfa/ns/extension/"
  xmlns:pdfaSchema="http://www.aiim.org/pdfa/ns/schema#"
  xmlns:pdfaProperty="http://www.aiim.org/pdfa/ns/property#"
  pdfaid:part="2" pdfaid:conformance="B">
<pdfaExtension:schemas><rdf:Bag><rdf:li rdf:parseType="Resource">
 <pdfaSchema:namespaceURI>http://example.com/jane/</pdfaSchema:namespaceURI>
 <pdfaSchema:prefix>jane</pdfaSchema:prefix>
 <pdfaSchema:property><rdf:Seq><rdf:li rdf:parseType="Resource">
  <pdfaProperty:name>Client</pdfaProperty:name>
 </rdf:li></rdf:Seq></pdfaSchema:property>
</rdf:li></rdf:Bag></pdfaExtension:schemas>
</rdf:Description>"#,
    );
    let doc = decoded(bytes.clone(), &HiddenContentPolicy::default()).await;
    assert_eq!(stripped(&doc, ContentClass::Properties), 1);
    let out = doc.encode().unwrap();
    let text = String::from_utf8_lossy(out.as_bytes());
    assert!(!text.contains("jane") && !text.contains("Client"), "{text}");
    assert!(text.contains("<pdfaid:part>2</pdfaid:part>"), "{text}");
    Pdf::open(out.as_bytes())
        .unwrap()
        .read(Check::default())
        .unwrap();

    let mut doc = decoded(bytes, &scanned()).await;
    assert_eq!(stripped(&doc, ContentClass::Properties), 0);
    assert_eq!(fields(&mut doc, PROPERTIES_PART_ID).len(), 3);
    let out = doc.encode().unwrap();
    assert!(String::from_utf8_lossy(out.as_bytes()).contains("Client"));
    Pdf::open(out.as_bytes())
        .unwrap()
        .read(Check {
            policy: pdf_format().resolve(&scanned()),
        })
        .unwrap();
}

/// The fields are named by their paths in the packet written: an array item
/// stripped before them shifts them, and a field redacted is the one written.
#[tokio::test]
async fn a_field_after_a_stripped_item_is_redacted_where_it_is() {
    let bytes = with_packet(
        r#"<rdf:Description rdf:about="" xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/"
  xmlns:stEvt="http://ns.adobe.com/xap/1.0/sType/ResourceEvent#">
<xmpMM:History><rdf:Seq>
 <rdf:li stEvt:instanceID="xmp.iid:1"/>
 <rdf:li stEvt:softwareAgent="Jane's Writer"/>
</rdf:Seq></xmpMM:History>
</rdf:Description>"#,
    );
    let mut doc = decoded(bytes, &scanned()).await;
    assert_eq!(stripped(&doc, ContentClass::Identifier), 1);
    assert_eq!(
        fields(&mut doc, PROPERTIES_PART_ID),
        pairs(&[("xmp:xmpMM:History[1]/stEvt:softwareAgent", "Jane's Writer")])
    );
    let mut stream = doc.stream_mut::<Text>(PROPERTIES_PART_ID).unwrap();
    let chunks = stream.chunks().unwrap();
    let redactions = Redactions::from([(
        chunks[0].location.clone(),
        TextReplacement::replaced("[TOOL]"),
    )]);
    stream.write_at(redactions).await.unwrap();
    let out = doc.encode().unwrap();
    let text = String::from_utf8_lossy(out.as_bytes());
    assert!(
        !text.contains("Jane") && !text.contains("xmp.iid"),
        "{text}"
    );

    let mut again = decoded(out.to_bytes(), &scanned()).await;
    assert_eq!(
        fields(&mut again, PROPERTIES_PART_ID),
        pairs(&[("xmp:xmpMM:History[1]/stEvt:softwareAgent", "[TOOL]")])
    );
}

/// A packet of `ampersands` `&` (each written as `&amp;`) as its description,
/// and `Jane Roe` as its creator.
fn ampersands(ampersands: usize) -> Bytes {
    with_packet(&format!(
        r#"<rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
<dc:description><![CDATA[{}]]></dc:description>
<dc:creator>Jane Roe</dc:creator>
</rdf:Description>"#,
        "&".repeat(ampersands)
    ))
}

/// A packet read within the bound but written past it could not be read
/// back: it is left behind as a packet that cannot be read, recorded, and
/// none of its fields is surfaced.
#[tokio::test]
async fn a_packet_written_past_the_bound_is_stripped() {
    let mut doc = decoded(ampersands(1 << 20), &scanned()).await;
    assert_eq!(stripped(&doc, ContentClass::Properties), 1);
    assert!(fields(&mut doc, PROPERTIES_PART_ID).is_empty());
    let out = doc.encode().unwrap();
    assert!(!String::from_utf8_lossy(out.as_bytes()).contains("xmpmeta"));
    Pdf::open(out.as_bytes())
        .unwrap()
        .read(Check {
            policy: pdf_format().resolve(&scanned()),
        })
        .unwrap();
}

/// A redaction that writes the packet past the bound is refused.
#[tokio::test]
async fn a_redaction_writing_the_packet_past_the_bound_is_refused() {
    let mut doc = decoded(ampersands(MAX_PACKET_BYTES / 5 - (8 << 10)), &scanned()).await;
    let mut stream = doc.stream_mut::<Text>(PROPERTIES_PART_ID).unwrap();
    let chunks = stream.chunks().unwrap();
    let creator = chunks
        .iter()
        .find(|chunk| chunk.id.as_deref() == Some("xmp:dc:creator"))
        .unwrap();
    let redactions = Redactions::from([(
        creator.location.clone(),
        TextReplacement::replaced("&".repeat(16 << 10)),
    )]);
    stream.write_at(redactions).await.unwrap();
    let error = doc.encode().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Redaction, "{error}");
}
