use elide_core::content::{ContentKind, EffectiveContentPolicy};

use super::*;
use crate::opc::check::check;
use crate::opc::sanitize::Sanitized;
use crate::opc::{Replacement, keeping};
use crate::test_util::{pack_typed, read_text_part};
use crate::text_package::OoxmlPackage;

/// The content type of a Word document's body.
const DOCUMENT: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
/// The content type of a Word document's comments.
const COMMENTS: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml";

/// A Word document whose body carries a picture's description, a hyperlink's
/// tooltip, a content control's title and tag, a table caption, and a tracked
/// insertion, with a comments part beside it.
fn document() -> Vec<u8> {
    let body = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W}" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><w:body><w:p><w:hyperlink w:anchor="top" w:tooltip="Jane's page"><w:r><w:t>link</w:t></w:r></w:hyperlink><w:r><w:drawing><wp:inline><wp:docPr id="1" name="Picture 1" descr="C:\Users\jane\photo.jpg"/></wp:inline></w:drawing></w:r><w:ins w:id="1" w:author="Jane Roe" w:date="2024-01-02T03:04:05Z"><w:r><w:t>added</w:t></w:r></w:ins></w:p><w:sdt><w:sdtPr><w:alias w:val="Patient"/><w:tag w:val="patient-name"/></w:sdtPr><w:sdtContent><w:p/></w:sdtContent></w:sdt><w:tbl><w:tblPr><w:tblCaption w:val="Salaries of Jane Roe"/></w:tblPr><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl></w:body></w:document>"#
    );
    let comments = format!(
        r#"<?xml version="1.0"?><w:comments xmlns:w="{W}"><w:comment w:id="0" w:author="John Doe" w:initials="JD" w:date="2024-01-02T03:04:05Z"><w:p><w:r><w:t>check this</w:t></w:r></w:p></w:comment></w:comments>"#
    );
    pack_typed(&[
            ("_rels/.rels", "", br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#),
            ("word/document.xml", DOCUMENT, body.as_bytes()),
            ("word/comments.xml", COMMENTS, comments.as_bytes()),
        ])
}

/// A picture's payload, a VML picture bullet, and an SVG image survive the
/// schema rebuild.
#[test]
fn pictures_and_svg_images_are_kept() {
    let body = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W}" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:v="urn:schemas-microsoft-com:vml"><w:body><w:p><w:r><w:drawing><wp:inline><wp:extent cx="1" cy="1"/><wp:docPr id="1" name="Picture 1"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="0" name="logo.svg"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rId1"/></pic:blipFill><pic:spPr/></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r><w:r><w:pict><v:shape id="s" style="width:9pt"><v:imagedata r:id="rId1"/></v:shape></w:pict></w:r></w:p></w:body></w:document>"#
    );
    let rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/logo.svg"/></Relationships>"#;
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg"><text>Jane Roe</text></svg>"#;
    let package = pack_typed(&[
            ("_rels/.rels", "", br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#),
            ("word/document.xml", DOCUMENT, body.as_bytes()),
            ("word/_rels/document.xml.rels", "", rels.as_bytes()),
            ("word/media/logo.svg", "image/svg+xml", svg.as_bytes()),
        ]);
    let Sanitized {
        bytes: out,
        stripped,
        ..
    } = Sanitized::new(&package, EffectiveContentPolicy::strip_all(), &WordFormat).unwrap();
    let out = out.unwrap_or(package);
    let document = read_text_part(&out, "word/document.xml");
    assert!(
        document.contains(r#"<a:blip r:embed="rId1"/>"#),
        "{document}"
    );
    assert!(
        document.contains(r#"<v:imagedata r:id="rId1"/>"#),
        "{document}"
    );
    assert_eq!(read_text_part(&out, "word/media/logo.svg"), svg);
    assert!(
        stripped
            .iter()
            .all(|entry| entry.kind != ContentKind::ApplicationData),
        "{stripped:?}"
    );
    check(&out, EffectiveContentPolicy::strip_all(), &WordFormat).unwrap();
}

#[test]
fn a_redacted_bookmark_is_fitted_and_its_hyperlinks_follow() {
    let body = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W}"><w:body><w:p><w:bookmarkStart w:id="0" w:name="JaneRoe"/><w:r><w:t>x</w:t></w:r><w:bookmarkEnd w:id="0"/><w:hyperlink w:anchor="JaneRoe"><w:r><w:t>see</w:t></w:r></w:hyperlink></w:p></w:body></w:document>"#
    );
    let package = pack_typed(&[("word/document.xml", DOCUMENT, body.as_bytes())]);
    let package = OoxmlPackage::<WordFormat>::open(&package).unwrap();
    let bookmark = body.find(r#"w:name="JaneRoe""#).unwrap() + r#"w:name=""#.len();
    let block = package
        .extract()
        .blocks
        .into_iter()
        .find(|block| block.span.start == bookmark)
        .expect("the bookmark name is surfaced");
    let out = package
        .rewrite_with_parts(
            &[Replacement::new(block.part.clone(), block.span, "[PERSON]")],
            &[],
        )
        .unwrap();
    let body = read_text_part(&out, "word/document.xml");
    assert!(body.contains(r#"w:name="PERSON_""#), "{body}");
    assert!(body.contains(r#"w:anchor="PERSON_""#), "{body}");
}

/// Alternative text and form-field labels are visible content: kept under a
/// policy that strips every hidden kind, and read as what they are.
#[test]
fn alternative_text_and_form_labels_are_kept_and_read_as_what_they_are() {
    let Sanitized {
        bytes: out,
        stripped,
        ..
    } = Sanitized::new(
        &document(),
        EffectiveContentPolicy::strip_all(),
        &WordFormat,
    )
    .unwrap();
    let out = out.unwrap();
    assert!(
        stripped.iter().all(|entry| !entry.kind.is_visible()),
        "{stripped:?}"
    );
    check(&out, EffectiveContentPolicy::strip_all(), &WordFormat).unwrap();
    let blocks: Vec<(String, Option<Holds>)> = OoxmlPackage::<WordFormat>::open(&out)
        .unwrap()
        .extract()
        .blocks
        .into_iter()
        .map(|block| (block.text.to_string(), block.holds))
        .collect();
    for (text, holds) in [
        (r"C:\Users\jane\photo.jpg", Holds::AltText),
        ("Jane's page", Holds::AltText),
        ("Salaries of Jane Roe", Holds::AltText),
        ("Patient", Holds::FormField),
        ("patient-name", Holds::FormField),
    ] {
        assert!(
            blocks.contains(&(text.to_owned(), Some(holds))),
            "{text}: {blocks:?}"
        );
    }
}

#[test]
fn kept_collaboration_surfaces_its_authors_and_drops_its_dates() {
    let policy = keeping(&[ContentKind::Comment, ContentKind::Revision]);
    let Sanitized { bytes: out, .. } = Sanitized::new(&document(), policy, &WordFormat).unwrap();
    let out = out.unwrap();
    for name in ["word/document.xml", "word/comments.xml"] {
        assert!(
            !read_text_part(&out, name).contains("w:date="),
            "a date in {name}"
        );
    }
    let package = OoxmlPackage::<WordFormat>::open(&out).unwrap();
    let texts = package.extract().texts();
    for author in ["Jane Roe", "John Doe", "JD"] {
        assert!(
            texts.iter().any(|text| text == author),
            "{author} not in {texts:?}"
        );
    }
    check(&out, policy, &WordFormat).unwrap();
}

/// The strict wordprocessing namespace.
const STRICT_W: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";

/// A strict document's tracked revisions and comment anchors are resolved as a
/// transitional one's.
#[test]
fn strict_revisions_are_resolved() {
    let body = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{STRICT_W}"><w:body><w:p><w:r><w:t>kept</w:t></w:r><w:del w:id="1" w:author="Jane Roe" w:date="2024-01-02T03:04:05Z"><w:r><w:delText>deleted</w:delText></w:r></w:del><w:ins w:id="2" w:author="Jane Roe"><w:r><w:t>added</w:t></w:r></w:ins><w:commentRangeStart w:id="0"/></w:p></w:body></w:document>"#
    );
    let package = pack_typed(&[("word/document.xml", DOCUMENT, body.as_bytes())]);
    let policy = EffectiveContentPolicy::strip_all();
    let Sanitized { bytes: out, .. } = Sanitized::new(&package, policy, &WordFormat).unwrap();
    let out = out.unwrap();
    let body = read_text_part(&out, "word/document.xml");
    for hidden in ["deleted", "w:del ", "w:ins ", "commentRangeStart", "w:date"] {
        assert!(!body.contains(hidden), "{hidden} in {body}");
    }
    assert!(body.contains("added"), "{body}");
    assert!(body.contains(STRICT_W), "{body}");
    check(&out, policy, &WordFormat).unwrap();
}

/// Accepting a tracked row or cell deletion removes the row or cell with its
/// text; a row whose properties hold only an insertion stays.
#[test]
fn a_deleted_table_row_or_cell_goes_whole() {
    let del = r#"w:id="1" w:author="Jane Roe" w:date="2024-01-02T03:04:05Z""#;
    for namespace in [W, STRICT_W] {
        let body = format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{namespace}"><w:body><w:tbl><w:tr><w:trPr><w:del {del}/></w:trPr><w:tc><w:p><w:r><w:t>deleted row</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:trPr><w:ins {del}/></w:trPr><w:tc><w:tcPr><w:cellDel {del}/></w:tcPr><w:p><w:r><w:t>deleted cell</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>kept cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p/></w:body></w:document>"#
        );
        let package = pack_typed(&[("word/document.xml", DOCUMENT, body.as_bytes())]);
        let policy = EffectiveContentPolicy::strip_all();
        let Sanitized { bytes: out, .. } = Sanitized::new(&package, policy, &WordFormat).unwrap();
        let out = out.unwrap();
        let body = read_text_part(&out, "word/document.xml");
        for hidden in [
            "deleted row",
            "deleted cell",
            "cellDel",
            "w:del",
            "Jane Roe",
        ] {
            assert!(!body.contains(hidden), "{hidden} in {body}");
        }
        assert!(body.contains("kept cell"), "{body}");
        assert_eq!(body.matches("<w:tr>").count(), 1, "{body}");
        check(&out, policy, &WordFormat).unwrap();
    }
}

/// Detection reads the core properties only at `docProps/core.xml`, so a
/// core-properties part anywhere else goes, even when metadata is scanned.
#[test]
fn a_property_part_off_its_usual_path_goes() {
    let core = br#"<?xml version="1.0"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator>Jane Roe</dc:creator></cp:coreProperties>"#;
    let body = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W}"><w:body><w:p/></w:body></w:document>"#
    );
    let core_type = "application/vnd.openxmlformats-package.core-properties+xml";
    let package = pack_typed(&[
        ("word/document.xml", DOCUMENT, body.as_bytes()),
        ("docProps/core.xml", core_type, core),
        ("metadata/core.xml", core_type, core),
    ]);
    let policy = keeping(&[ContentKind::Properties]);
    let Sanitized {
        bytes: out,
        stripped,
        ..
    } = Sanitized::new(&package, policy, &WordFormat).unwrap();
    let out = out.unwrap();
    let names = crate::test_util::part_names(&out);
    assert!(!names.iter().any(|n| n == "metadata/core.xml"), "{names:?}");
    assert!(names.iter().any(|n| n == "docProps/core.xml"), "{names:?}");
    assert!(
        stripped.iter().any(|e| e.kind == ContentKind::Properties),
        "{stripped:?}"
    );
    check(&out, policy, &WordFormat).unwrap();
}

/// An accepted insertion's children keep the namespaces it declared, and its
/// siblings are left as they were.
#[test]
fn an_accepted_insertion_hands_its_namespaces_to_its_children() {
    let body = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{STRICT_W}"><w:body><w:p><w:ins w:id="2" xmlns:s="{STRICT_W}"><s:r><s:t>added</s:t></s:r><s:r xmlns:s="{STRICT_W}"><s:t>again</s:t></s:r></w:ins><w:r><w:t>kept</w:t></w:r></w:p></w:body></w:document>"#
    );
    let package = pack_typed(&[("word/document.xml", DOCUMENT, body.as_bytes())]);
    let policy = EffectiveContentPolicy::strip_all();
    let Sanitized { bytes: out, .. } = Sanitized::new(&package, policy, &WordFormat).unwrap();
    let out = out.unwrap();
    let body = read_text_part(&out, "word/document.xml");
    assert!(
            body.contains(&format!(
                r#"<w:p><s:r xmlns:s="{STRICT_W}"><s:t>added</s:t></s:r><s:r xmlns:s="{STRICT_W}"><s:t>again</s:t></s:r><w:r><w:t>kept</w:t></w:r></w:p>"#
            )),
            "{body}"
        );
    check(&out, policy, &WordFormat).unwrap();
    let Sanitized { bytes: again, .. } = Sanitized::new(&out, policy, &WordFormat).unwrap();
    assert!(again.is_none_or(|again| again == out));
}

/// A strict external hyperlink is visible content, kept with its text.
#[test]
fn a_strict_external_hyperlink_is_kept() {
    let body = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{STRICT_W}" xmlns:r="http://purl.oclc.org/ooxml/officeDocument/relationships"><w:body><w:p><w:hyperlink r:id="rId1"><w:r><w:t>visit</w:t></w:r></w:hyperlink></w:p></w:body></w:document>"#
    );
    let rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/hyperlink" Target="https://example.com/" TargetMode="External"/></Relationships>"#;
    let package = pack_typed(&[
        ("word/document.xml", DOCUMENT, body.as_bytes()),
        ("word/_rels/document.xml.rels", "", rels.as_bytes()),
    ]);
    let policy = EffectiveContentPolicy::strip_all();
    let Sanitized {
        bytes: out,
        stripped,
        ..
    } = Sanitized::new(&package, policy, &WordFormat).unwrap();
    let out = out.unwrap_or(package);
    let body = read_text_part(&out, "word/document.xml");
    assert!(body.contains(r#"<w:hyperlink r:id="rId1">"#), "{body}");
    assert!(
        read_text_part(&out, "word/_rels/document.xml.rels").contains("example.com"),
        "the hyperlink's relationship is kept"
    );
    assert!(
        stripped.iter().all(|entry| entry.kind != ContentKind::Link),
        "{stripped:?}"
    );
    check(&out, policy, &WordFormat).unwrap();
}

#[test]
fn collaboration_blocks_are_classed_and_labelled_by_what_they_are() {
    let body = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W}"><w:body><w:p><w:r><w:t>kept</w:t></w:r><w:del w:id="2" w:author="Jane Roe"><w:r><w:delText>gone</w:delText></w:r></w:del></w:p></w:body></w:document>"#
    );
    let comments = format!(
        r#"<?xml version="1.0"?><w:comments xmlns:w="{W}"><w:comment w:id="0" w:author="John Doe" w:initials="JD"><w:p><w:r><w:t>check this</w:t></w:r></w:p></w:comment></w:comments>"#
    );
    let package = pack_typed(&[
        ("word/document.xml", DOCUMENT, body.as_bytes()),
        ("word/comments.xml", COMMENTS, comments.as_bytes()),
    ]);
    let package = OoxmlPackage::<WordFormat>::open(&package).unwrap();
    let blocks: Vec<(String, Option<Holds>)> = package
        .extract()
        .blocks
        .into_iter()
        .map(|block| (block.text.to_string(), block.holds))
        .collect();
    let holds = |text: &str| {
        blocks
            .iter()
            .find(|(block, _)| block == text)
            .unwrap_or_else(|| panic!("{text} not in {blocks:?}"))
            .1
    };
    assert_eq!(holds("kept"), None);
    assert_eq!(holds("gone"), Some(Holds::DeletedText));
    assert_eq!(holds("Jane Roe"), Some(Holds::ChangeAuthor));
    assert_eq!(holds("check this"), Some(Holds::CommentText));
    assert_eq!(holds("John Doe"), Some(Holds::CommentAuthor));
    assert_eq!(holds("JD"), Some(Holds::CommentAuthor));
}

/// Stripped comments take their anchors as a redaction removing a comment
/// does: the run of a reference alone goes whole, and a run sharing its
/// reference with text keeps the text.
#[test]
fn stripped_comments_take_their_reference_runs() {
    let body = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W}"><w:body><w:p><w:commentRangeStart w:id="0"/><w:r><w:t>Approved</w:t><w:commentReference w:id="0"/></w:r><w:commentRangeEnd w:id="0"/><w:r><w:rPr><w:rStyle w:val="CommentReference"/></w:rPr><w:commentReference w:id="1"/></w:r></w:p></w:body></w:document>"#
    );
    let package = pack_typed(&[("word/document.xml", DOCUMENT, body.as_bytes())]);
    let Sanitized { bytes: out, .. } =
        Sanitized::new(&package, EffectiveContentPolicy::strip_all(), &WordFormat).unwrap();
    let body = read_text_part(&out.unwrap(), "word/document.xml");
    assert!(
        body.contains("<w:p><w:r><w:t>Approved</w:t></w:r></w:p>"),
        "{body}"
    );
}
