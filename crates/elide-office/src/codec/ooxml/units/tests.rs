//! Redacting whole segments away removes the units they stand for.
//!
//! Each test decodes, redacts whole segments away, encodes, and reads the
//! output back: the unit a segment stands for goes, with what references it.

use std::collections::HashSet;

use elide_codec::Document;
use elide_codec::content::ContentData;
use elide_core::content::{ContentDisposition, ContentKind, HiddenContentPolicy};
use elide_core::modality::text::{Text, TextReplacement};
use elide_core::modality::{ChunkReader, DataWriter};
use elide_core::redaction::Redactions;

use super::Threads;
use crate::codec::{docx_format, pptx_format, xlsx_format};
use crate::opc::xml::edit::expect_edit;
use crate::test_util::{pack_typed, read_text_part};

/// The policy keeping comments and revisions, flagged.
fn flagging() -> HiddenContentPolicy {
    HiddenContentPolicy::default()
        .with_kind(ContentKind::Comment, ContentDisposition::Flag)
        .with_kind(ContentKind::Revision, ContentDisposition::Flag)
}

/// The text of every segment of the text stream `id`.
fn texts(doc: &mut Document, id: &str) -> Vec<String> {
    doc.stream_mut::<Text>(id)
        .unwrap()
        .chunks()
        .unwrap()
        .into_iter()
        .map(|chunk| chunk.data.as_str().to_owned())
        .collect()
}

/// Remove each segment of the text stream `id` that reads as one of `gone`.
async fn remove(doc: &mut Document, id: &str, gone: &[&str]) {
    let mut stream = doc.stream_mut::<Text>(id).unwrap();
    let redactions: Redactions<Text> = stream
        .chunks()
        .unwrap()
        .into_iter()
        .filter(|chunk| gone.contains(&chunk.data.as_str()))
        .map(|chunk| (chunk.location, TextReplacement::Removed))
        .collect();
    assert_eq!(
        redactions.len(),
        gone.len(),
        "a segment to remove is missing"
    );
    stream.write_at(redactions).await.unwrap();
}

const WML: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

/// A Word document with two commented ranges, two tracked deletions, and a
/// move.
fn word() -> ContentData {
    let body = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{WML}"><w:body><w:p><w:commentRangeStart w:id="0"/><w:r><w:t>first</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:rPr><w:rStyle w:val="CommentReference"/></w:rPr><w:commentReference w:id="0"/></w:r><w:commentRangeStart w:id="1"/><w:r><w:t>second</w:t></w:r><w:commentRangeEnd w:id="1"/><w:r><w:commentReference w:id="1"/></w:r><w:del w:id="2" w:author="Jane Roe"><w:r><w:delText>gone</w:delText></w:r></w:del><w:del w:id="3" w:author="Ann Lee"><w:r><w:delText>stays</w:delText></w:r></w:del><w:moveFromRangeStart w:id="5" w:name="move1" w:author="Max Moe"/><w:moveFrom w:id="4" w:author="Max Moe"><w:r><w:t>moved</w:t></w:r></w:moveFrom><w:moveFromRangeEnd w:id="5"/></w:p><w:p><w:moveToRangeStart w:id="6" w:name="move1" w:author="Max Moe"/><w:moveTo w:id="7" w:author="Max Moe"><w:r><w:t>moved here</w:t></w:r></w:moveTo><w:moveToRangeEnd w:id="6"/></w:p></w:body></w:document>"#
    );
    word_of(&body)
}

/// A Word document whose `body` the comments of [`word`] annotate.
fn word_of(body: &str) -> ContentData {
    let comments = format!(
        r#"<?xml version="1.0"?><w:comments xmlns:w="{WML}"><w:comment w:id="0" w:author="John Doe" w:initials="JD"><w:p><w:r><w:t>check this</w:t></w:r></w:p><w:p><w:r><w:t>and this</w:t></w:r></w:p></w:comment><w:comment w:id="1" w:author="Mary Major"><w:p><w:r><w:t>keep this</w:t></w:r></w:p></w:comment></w:comments>"#
    );
    let package = pack_typed(&[
        (
            "word/document.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
            body.as_bytes(),
        ),
        (
            "word/comments.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml",
            comments.as_bytes(),
        ),
    ]);
    ContentData::new(package.into())
}

#[tokio::test]
async fn a_word_deletion_redacted_away_goes_whole() {
    let policy = flagging();
    let mut doc = docx_format().decode(word(), &policy).await.unwrap();
    // A deletion and a move redacted away, and another deletion's author alone.
    remove(&mut doc, "body", &["gone", "moved", "Ann Lee"]).await;
    let out = doc.encode().unwrap();

    let body = read_text_part(out.as_bytes(), "word/document.xml");
    assert!(!body.contains(r#"w:id="2""#), "{body}");
    assert!(!body.contains("Jane Roe"), "{body}");
    // An author emptied on its own leaves its deletion.
    assert!(
        body.contains(
            r#"<w:del w:id="3" w:author=""><w:r><w:delText>stays</w:delText></w:r></w:del>"#
        ),
        "{body}"
    );
    assert!(body.contains("<w:t>first</w:t>") && body.contains("<w:t>second</w:t>"));

    let mut again = docx_format().decode(out, &policy).await.unwrap();
    let read = texts(&mut again, "body");
    assert!(read.contains(&"stays".to_owned()), "{read:?}");
    assert!(!read.contains(&"gone".to_owned()), "{read:?}");
    assert!(!read.contains(&"moved".to_owned()), "{read:?}");
}

#[tokio::test]
async fn a_word_move_redacted_away_stays_paired() {
    let policy = flagging();
    let mut doc = docx_format().decode(word(), &policy).await.unwrap();
    remove(&mut doc, "body", &["moved"]).await;
    let out = doc.encode().unwrap();

    // The source stays, emptied, with its range marks and its destination: a
    // move half taken away would not be one.
    let body = read_text_part(out.as_bytes(), "word/document.xml");
    assert!(
        body.contains(r#"<w:moveFromRangeStart w:id="5" w:name="move1" w:author="Max Moe"/><w:moveFrom w:id="4" w:author="Max Moe"><w:r><w:t></w:t></w:r></w:moveFrom><w:moveFromRangeEnd w:id="5"/>"#),
        "{body}"
    );
    assert!(
        body.contains(r#"<w:moveToRangeStart w:id="6" w:name="move1" w:author="Max Moe"/><w:moveTo w:id="7" w:author="Max Moe"><w:r><w:t>moved here</w:t></w:r></w:moveTo><w:moveToRangeEnd w:id="6"/>"#),
        "{body}"
    );

    let mut again = docx_format().decode(out, &policy).await.unwrap();
    let read = texts(&mut again, "body");
    assert!(!read.contains(&"moved".to_owned()), "{read:?}");
    assert!(read.contains(&"moved here".to_owned()), "{read:?}");
}

#[tokio::test]
async fn a_word_comment_redacted_away_goes_with_its_anchors() {
    let policy = flagging();
    let mut doc = docx_format().decode(word(), &policy).await.unwrap();
    // Every paragraph of the first comment, and the second comment's author
    // alone.
    remove(&mut doc, "body", &["check this", "and this", "Mary Major"]).await;
    let out = doc.encode().unwrap();

    let comments = read_text_part(out.as_bytes(), "word/comments.xml");
    assert!(!comments.contains(r#"w:id="0""#), "{comments}");
    assert!(!comments.contains("John Doe"), "{comments}");
    assert!(
        comments.contains(r#"<w:comment w:id="1" w:author=""><w:p><w:r><w:t>keep this</w:t>"#),
        "{comments}"
    );
    let body = read_text_part(out.as_bytes(), "word/document.xml");
    assert!(!body.contains(r#"w:id="0""#), "{body}");
    assert!(!body.contains("CommentReference"), "{body}");
    assert!(
        body.contains(r#"<w:commentRangeStart w:id="1"/><w:r><w:t>second</w:t></w:r><w:commentRangeEnd w:id="1"/><w:r><w:commentReference w:id="1"/></w:r>"#),
        "{body}"
    );
    assert!(body.contains("<w:t>first</w:t>"), "{body}");

    let mut again = docx_format().decode(out, &policy).await.unwrap();
    let read = texts(&mut again, "body");
    assert!(read.contains(&"keep this".to_owned()), "{read:?}");
    assert!(!read.contains(&"check this".to_owned()), "{read:?}");
}

#[tokio::test]
async fn a_word_comment_redacted_away_leaves_the_text_sharing_its_reference_run() {
    let policy = flagging();
    // Comment 0's reference shares a run with visible text; comment 1's has a
    // run of its own.
    let body = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{WML}"><w:body><w:p><w:commentRangeStart w:id="0"/><w:r><w:t>Approved by finance</w:t><w:commentReference w:id="0"/></w:r><w:commentRangeEnd w:id="0"/><w:commentRangeStart w:id="1"/><w:r><w:t>second</w:t></w:r><w:commentRangeEnd w:id="1"/><w:r><w:rPr><w:b/></w:rPr><w:t/><w:commentReference w:id="1"/></w:r></w:p></w:body></w:document>"#
    );
    let mut doc = docx_format().decode(word_of(&body), &policy).await.unwrap();
    remove(&mut doc, "body", &["check this", "and this", "keep this"]).await;
    let out = doc.encode().unwrap();

    let body = read_text_part(out.as_bytes(), "word/document.xml");
    // The shared run stays, its reference gone; the run of a reference alone
    // goes whole.
    assert!(
        body.contains(
            "<w:p><w:r><w:t>Approved by finance</w:t></w:r><w:r><w:t>second</w:t></w:r></w:p>"
        ),
        "{body}"
    );
    assert!(!body.contains("comment"), "{body}");

    let mut again = docx_format().decode(out, &policy).await.unwrap();
    let read = texts(&mut again, "body");
    assert_eq!(read, ["Approved by financesecond"]);
}

#[tokio::test]
async fn a_comment_partly_redacted_stays() {
    let policy = flagging();
    let mut doc = docx_format().decode(word(), &policy).await.unwrap();
    remove(&mut doc, "body", &["check this"]).await;
    let out = doc.encode().unwrap();
    let comments = read_text_part(out.as_bytes(), "word/comments.xml");
    assert!(comments.contains(r#"w:id="0""#), "{comments}");
    assert!(comments.contains("and this"), "{comments}");
    let body = read_text_part(out.as_bytes(), "word/document.xml");
    assert!(body.contains(r#"<w:commentReference w:id="0"/>"#), "{body}");
}

const PML: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const P188: &str = "http://schemas.microsoft.com/office/powerpoint/2018/8/main";
const DML: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";

/// A presentation with two legacy comments and a modern one with a reply.
fn presentation() -> ContentData {
    let presentation =
        format!(r#"<?xml version="1.0"?><p:presentation xmlns:p="{PML}"></p:presentation>"#);
    let legacy = format!(
        r#"<?xml version="1.0"?><p:cmLst xmlns:p="{PML}"><p:cm authorId="0" idx="1"><p:pos x="10" y="10"/><p:text>call Jane</p:text></p:cm><p:cm authorId="0" idx="2"><p:pos x="20" y="20"/><p:text>looks good</p:text></p:cm></p:cmLst>"#
    );
    let modern = format!(
        r#"<?xml version="1.0"?><p188:cmLst xmlns:p188="{P188}" xmlns:a="{DML}"><p188:cm id="{{6A5F9A1E-0000-4000-8000-000000000001}}" authorId="{{6A5F9A1E-0000-4000-8000-0000000000AA}}" created="2024-01-01T00:00:00Z"><p188:replyLst><p188:reply id="{{6A5F9A1E-0000-4000-8000-000000000002}}" authorId="{{6A5F9A1E-0000-4000-8000-0000000000AA}}" created="2024-01-01T00:00:00Z"><p188:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>agreed</a:t></a:r></a:p></p188:txBody></p188:reply></p188:replyLst><p188:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>ask Bob</a:t></a:r></a:p></p188:txBody></p188:cm></p188:cmLst>"#
    );
    let package = pack_typed(&[
        (
            "ppt/presentation.xml",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
            presentation.as_bytes(),
        ),
        (
            "ppt/comments/comment1.xml",
            "application/vnd.openxmlformats-officedocument.presentationml.comments+xml",
            legacy.as_bytes(),
        ),
        (
            "ppt/comments/modernComment1.xml",
            "application/vnd.ms-powerpoint.comments+xml",
            modern.as_bytes(),
        ),
    ]);
    ContentData::new(package.into())
}

#[tokio::test]
async fn a_presentation_comment_redacted_away_goes_whole() {
    let policy = flagging();
    let mut doc = pptx_format().decode(presentation(), &policy).await.unwrap();
    remove(&mut doc, "body", &["call Jane", "ask Bob", "agreed"]).await;
    let out = doc.encode().unwrap();

    let legacy = read_text_part(out.as_bytes(), "ppt/comments/comment1.xml");
    assert!(!legacy.contains(r#"idx="1""#), "{legacy}");
    assert!(legacy.contains(r#"idx="2""#), "{legacy}");
    assert!(legacy.contains("<p:text>looks good</p:text>"), "{legacy}");
    let modern = read_text_part(out.as_bytes(), "ppt/comments/modernComment1.xml");
    assert!(!modern.contains("p188:cm "), "{modern}");
    assert!(modern.contains("p188:cmLst"), "{modern}");

    let mut again = pptx_format().decode(out, &policy).await.unwrap();
    assert_eq!(texts(&mut again, "body"), ["looks good"]);
}

#[tokio::test]
async fn a_reply_redacted_away_leaves_its_comment() {
    let policy = flagging();
    let mut doc = pptx_format().decode(presentation(), &policy).await.unwrap();
    remove(&mut doc, "body", &["agreed"]).await;
    let out = doc.encode().unwrap();
    let modern = read_text_part(out.as_bytes(), "ppt/comments/modernComment1.xml");
    assert!(!modern.contains("p188:reply "), "{modern}");
    assert!(modern.contains("<a:t>ask Bob</a:t>"), "{modern}");
}

const SML: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const THREADED: &str = "http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments";

/// A workbook whose sheet has a comment on A1 and on B2, each with a threaded
/// comment (A1's with a reply) and a note shape.
fn workbook() -> ContentData {
    let workbook = format!(
        r#"<?xml version="1.0"?><workbook xmlns="{SML}" xmlns:r="{REL}"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let workbook_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{RELS}"><Relationship Id="rId1" Type="{REL}/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#
    );
    let sheet = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="{SML}" xmlns:r="{REL}"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>cell</t></is></c></row></sheetData><legacyDrawing r:id="rId2"/></worksheet>"#
    );
    let sheet_rels = format!(
        r#"<?xml version="1.0"?><Relationships xmlns="{RELS}"><Relationship Id="rId1" Type="{REL}/comments" Target="../comments1.xml"/><Relationship Id="rId2" Type="{REL}/vmlDrawing" Target="../drawings/vmlDrawing1.vml"/><Relationship Id="rId3" Type="http://schemas.microsoft.com/office/2017/10/relationships/threadedComment" Target="../threadedComments/threadedComment1.xml"/></Relationships>"#
    );
    let comments = format!(
        r#"<?xml version="1.0"?><comments xmlns="{SML}"><authors><author>tc={{A}}</author></authors><commentList><comment ref="A1" authorId="0" shapeId="0"><text><t>call Jane</t></text></comment><comment ref="B2" authorId="0" shapeId="0"><text><t>looks good</t></text></comment></commentList></comments>"#
    );
    let threaded = format!(
        r#"<?xml version="1.0"?><ThreadedComments xmlns="{THREADED}"><threadedComment ref="A1" personId="{{00000000-0000-4000-8000-0000000000AA}}" id="{{00000000-0000-4000-8000-000000000001}}"><text>call Jane</text></threadedComment><threadedComment ref="A1" personId="{{00000000-0000-4000-8000-0000000000AA}}" id="{{00000000-0000-4000-8000-000000000002}}" parentId="{{00000000-0000-4000-8000-000000000001}}"><text>agreed</text></threadedComment><threadedComment ref="B2" personId="{{00000000-0000-4000-8000-0000000000AA}}" id="{{00000000-0000-4000-8000-000000000003}}"><text>looks good</text></threadedComment></ThreadedComments>"#
    );
    let shape = |row: u32, column: u32| {
        format!(
            r##"<v:shape id="_x0000_s{row}{column}" type="#_x0000_t202"><x:ClientData ObjectType="Note"><x:Row>{row}</x:Row><x:Column>{column}</x:Column></x:ClientData></v:shape>"##
        )
    };
    let vml = format!(
        r#"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:x="urn:schemas-microsoft-com:office:excel">{}{}</xml>"#,
        shape(0, 0),
        shape(1, 1)
    );
    let package = pack_typed(&[
        (
            "xl/workbook.xml",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
            workbook.as_bytes(),
        ),
        ("xl/_rels/workbook.xml.rels", "", workbook_rels.as_bytes()),
        (
            "xl/worksheets/sheet1.xml",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml",
            sheet.as_bytes(),
        ),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            "",
            sheet_rels.as_bytes(),
        ),
        (
            "xl/comments1.xml",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.comments+xml",
            comments.as_bytes(),
        ),
        (
            "xl/threadedComments/threadedComment1.xml",
            "application/vnd.ms-excel.threadedcomments+xml",
            threaded.as_bytes(),
        ),
        (
            "xl/drawings/vmlDrawing1.vml",
            "application/vnd.openxmlformats-officedocument.vmlDrawing",
            vml.as_bytes(),
        ),
    ]);
    ContentData::new(package.into())
}

#[tokio::test]
async fn a_workbook_comment_redacted_away_goes_with_its_thread_and_note() {
    let policy = flagging();
    let mut doc = xlsx_format().decode(workbook(), &policy).await.unwrap();
    // The legacy comment on A1; its threaded comments are left unredacted.
    let mut stream = doc.stream_mut::<Text>("text").unwrap();
    let first = stream
        .chunks()
        .unwrap()
        .into_iter()
        .find(|chunk| chunk.data.as_str() == "call Jane")
        .unwrap();
    stream
        .write_at(Redactions::from([(
            first.location,
            TextReplacement::Removed,
        )]))
        .await
        .unwrap();
    let out = doc.encode().unwrap();

    let comments = read_text_part(out.as_bytes(), "xl/comments1.xml");
    assert!(!comments.contains(r#"ref="A1""#), "{comments}");
    assert!(comments.contains(r#"<comment ref="B2""#), "{comments}");
    let threaded = read_text_part(out.as_bytes(), "xl/threadedComments/threadedComment1.xml");
    assert!(!threaded.contains(r#"ref="A1""#), "{threaded}");
    assert!(!threaded.contains("agreed"), "{threaded}");
    assert!(threaded.contains("<text>looks good</text>"), "{threaded}");
    let vml = read_text_part(out.as_bytes(), "xl/drawings/vmlDrawing1.vml");
    assert!(!vml.contains("<x:Row>0</x:Row>"), "{vml}");
    assert!(
        vml.contains("<x:Row>1</x:Row><x:Column>1</x:Column>"),
        "{vml}"
    );

    let mut again = xlsx_format().decode(out, &policy).await.unwrap();
    let read = texts(&mut again, "text");
    assert!(!read.contains(&"call Jane".to_owned()), "{read:?}");
    assert!(read.contains(&"looks good".to_owned()), "{read:?}");
}

#[tokio::test]
async fn a_threaded_comment_redacted_away_goes_with_its_replies_and_mirror() {
    let policy = flagging();
    let mut doc = xlsx_format().decode(workbook(), &policy).await.unwrap();
    // The thread's first comment, not the legacy one mirroring it.
    let mut stream = doc.stream_mut::<Text>("text").unwrap();
    let thread = stream
        .chunks()
        .unwrap()
        .into_iter()
        .filter(|chunk| chunk.data.as_str() == "call Jane")
        .nth(1)
        .unwrap();
    stream
        .write_at(Redactions::from([(
            thread.location,
            TextReplacement::Removed,
        )]))
        .await
        .unwrap();
    let out = doc.encode().unwrap();
    let threaded = read_text_part(out.as_bytes(), "xl/threadedComments/threadedComment1.xml");
    assert!(!threaded.contains(r#"ref="A1""#), "{threaded}");
    assert!(threaded.contains(r#"ref="B2""#), "{threaded}");
    // The legacy comment mirroring the thread goes, with its note shape.
    let comments = read_text_part(out.as_bytes(), "xl/comments1.xml");
    assert!(!comments.contains(r#"ref="A1""#), "{comments}");
    assert!(comments.contains(r#"<comment ref="B2""#), "{comments}");
    let vml = read_text_part(out.as_bytes(), "xl/drawings/vmlDrawing1.vml");
    assert!(!vml.contains("<x:Row>0</x:Row>"), "{vml}");
    assert!(vml.contains("<x:Row>1</x:Row>"), "{vml}");

    let mut again = xlsx_format().decode(out, &policy).await.unwrap();
    let read = texts(&mut again, "text");
    assert!(!read.contains(&"call Jane".to_owned()), "{read:?}");
    assert!(read.contains(&"looks good".to_owned()), "{read:?}");
}

#[tokio::test]
async fn a_threaded_reply_redacted_away_leaves_the_mirror() {
    let policy = flagging();
    let mut doc = xlsx_format().decode(workbook(), &policy).await.unwrap();
    remove(&mut doc, "text", &["agreed"]).await;
    let out = doc.encode().unwrap();
    let threaded = read_text_part(out.as_bytes(), "xl/threadedComments/threadedComment1.xml");
    assert!(!threaded.contains("agreed"), "{threaded}");
    assert!(threaded.contains("<text>call Jane</text>"), "{threaded}");
    let comments = read_text_part(out.as_bytes(), "xl/comments1.xml");
    assert!(comments.contains("<t>call Jane</t>"), "{comments}");
    let vml = read_text_part(out.as_bytes(), "xl/drawings/vmlDrawing1.vml");
    assert!(vml.contains("<x:Row>0</x:Row>"), "{vml}");
}

/// A reply names its thread's id as XML reads it, a reference decoded.
#[test]
fn a_reply_naming_its_thread_with_a_reference_goes_with_it() {
    let parents = HashSet::from(["{1}".to_owned()]);
    let threads = Threads::default().replying(&parents);
    let raw = format!(
        r#"<ThreadedComments xmlns="{THREADED}"><threadedComment id="{{2}}" parentId="&#123;1}}"/><threadedComment id="{{3}}" parentId="{{4}}"/></ThreadedComments>"#
    );
    let edited = expect_edit(&raw, &threads);
    assert!(
        !edited.spliced.text.contains("{2}"),
        "{}",
        edited.spliced.text
    );
    assert!(
        edited.spliced.text.contains("{3}"),
        "{}",
        edited.spliced.text
    );
}
