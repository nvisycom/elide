use elide_core::ErrorKind;

use super::*;

const MIXED: &str = include_str!("../../testdata/eml/mixed_attachment.eml");

fn outline(raw: &str) -> Outline {
    Outline::read(raw.as_bytes()).unwrap()
}

fn children(node: &Node) -> &[Node] {
    match &node.content {
        Content::Multipart(children) => children,
        Content::Leaf(_) => panic!("{} is a leaf", node.section),
    }
}

fn leaf(node: &Node) -> &Leaf {
    match &node.content {
        Content::Leaf(leaf) => leaf,
        Content::Multipart(_) => panic!("{} is a multipart", node.section),
    }
}

#[test]
fn sections_number_the_tree() {
    let outline = outline(MIXED);
    assert_eq!(outline.le, LineEnding::Crlf);
    assert_eq!(outline.root.section, "");
    assert_eq!(outline.root.mime_type, "multipart/mixed");
    let sections: Vec<_> = outline.nodes().map(|n| n.section.clone()).collect();
    assert_eq!(sections, ["", "1", "2"]);
}

#[test]
fn a_single_part_message_is_section_one() {
    let outline = outline("Subject: hi\r\n\r\nbody\r\n");
    assert_eq!(outline.root.section, "1");
    assert_eq!(&leaf(&outline.root).decoded[..], b"body\r\n");
}

#[test]
fn fields_are_read_by_role() {
    let outline = outline(MIXED);
    let roles: Vec<_> = outline.root.fields[..4]
        .iter()
        .map(|field| (field.name.as_str(), field.role))
        .collect();
    assert!(matches!(
        roles[..],
        [
            ("From", FieldRole::Content(Shape::Addresses)),
            ("To", FieldRole::Content(Shape::Addresses)),
            ("Subject", FieldRole::Content(Shape::Text)),
            ("Message-ID", FieldRole::Hidden(_)),
        ]
    ));
}

#[test]
fn field_ranges_cover_whole_lines() {
    let outline = outline(MIXED);
    let from = &outline.root.fields[0];
    assert_eq!(
        &MIXED[from.range.clone()],
        "From: \"Jane Doe\" <jane@example.com>\r\n"
    );
    assert_eq!(
        &MIXED[from.value.clone()],
        " \"Jane Doe\" <jane@example.com>\r\n"
    );
}

#[test]
fn leaves_take_their_transfer_encoding_off() {
    let outline = outline(MIXED);
    let parts = children(&outline.root);
    let text = leaf(&parts[0]);
    assert_eq!(text.kind, LeafKind::Text);
    assert_eq!(text.transfer, Transfer::QuotedPrintable);
    assert_eq!(&text.decoded[..], b"Jos\xE9 said hi");
    assert_eq!(parts[0].params.charset.as_deref(), Some("iso-8859-1"));
    let pdf = leaf(&parts[1]);
    assert_eq!(pdf.kind, LeafKind::Binary);
    assert_eq!(pdf.transfer, Transfer::Base64);
    assert_eq!(&pdf.decoded[..], b"%PDF-");
    assert_eq!(pdf.filename.as_deref(), Some("Jane Doe CV.pdf"));
}

#[test]
fn a_transfer_encoding_is_read_without_its_comment() {
    let base64 = outline(
        "Content-Type: text/plain\r\nContent-Transfer-Encoding: base64 (legacy)\r\n\r\naGk=\r\n",
    );
    let body = leaf(&base64.root);
    assert_eq!(body.transfer, Transfer::Base64);
    assert_eq!(&body.decoded[..], b"hi");
    for (token, declared) in [
        ("7bit (x)", Octets::SevenBit),
        ("8bit", Octets::EightBit),
        ("BINARY", Octets::Binary),
    ] {
        let identity = outline(&format!(
            "Content-Type: text/plain\r\nContent-Transfer-Encoding: {token}\r\n\r\nhi\r\n"
        ));
        assert_eq!(leaf(&identity.root).declared, declared, "{token}");
    }
}

#[test]
fn part_ranges_exclude_the_delimiter_line_break() {
    let outline = outline(MIXED);
    let parts = children(&outline.root);
    assert_eq!(&MIXED[parts[0].body.clone()], "Jos=E9 said hi");
    assert!(MIXED[parts[0].header.clone()].ends_with("printable\r\n\r\n"));
    assert_eq!(&MIXED[parts[1].body.clone()], "JVBERi0=");
}

#[test]
fn a_damaged_part_is_refused() {
    let raw = "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\r\nunterminated\r\n";
    let err = Outline::read(raw.as_bytes()).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::MalformedInput);
}

#[test]
fn a_forwarded_message_is_not_checked_as_part_of_its_container() {
    let raw = "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\
Content-Type: message/rfc822\r\n\r\n\
Content-Type: multipart/mixed; boundary=inner\r\n\r\n--inner\r\n\r\nunterminated\r\n\
--b--\r\n";
    let outline = outline(raw);
    assert_eq!(leaf(&children(&outline.root)[0]).kind, LeafKind::Message);
}

#[test]
fn a_bare_id_is_what_its_brackets_hold() {
    assert_eq!(bare_id(" <a@b> (note)"), "a@b");
    assert_eq!(bare_id("a@b"), "a@b");
    assert_eq!(bare_id("<a@b"), "a@b");
    // The last pair, as mail-parser reads it, past one a comment holds.
    assert_eq!(bare_id("(see <decoy@x>) <real@x>"), "real@x");
}

/// A field the parser skips past its limits would be written out unread.
#[test]
fn a_message_with_more_fields_than_are_read_is_refused() {
    let mut raw = "X:\r\n".repeat(70_000);
    raw.push_str("X-Secret: Jane Doe\r\n\r\nbody");
    let err = Outline::read(raw.as_bytes()).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::ResourceLimit);
}

/// Of a field repeated, the last is the one the part's type is read from.
#[test]
fn a_repeated_field_is_found_as_its_last() {
    let outline = outline(
        "Content-Type: text/plain\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Hi</p>",
    );
    assert_eq!(outline.root.mime_type, "text/html");
    let field = outline.root.field("content-type").unwrap();
    assert_eq!(field.range, outline.root.fields[1].range);
}
