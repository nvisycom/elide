use bytes::Bytes;
use elide_codec::Stream;
use elide_codec::content::Charset;
use elide_core::ErrorKind;
use elide_core::content::{ContentKind, HiddenContentPolicy};
use elide_core::modality::DataWriter;
use elide_core::modality::text::{SourceRef, TextLocation, TextReplacement};
use elide_core::redaction::Redactions;

use super::*;
use crate::eml::format;

/// A decoded message, with its blobs as the engine holds them.
struct Doc {
    doc: EmlDocument,
    blobs: Vec<Blob>,
    removed: Vec<LocalId>,
}

impl Doc {
    fn load(raw: &str) -> Self {
        let sanitizer = MailSanitizer::new(EffectiveContentPolicy::strip_all());
        let (raw, _) = sanitizer.sanitize(raw.as_bytes()).unwrap();
        let (doc, blobs) = EmlDocument::read(raw, sanitizer).unwrap();
        Self {
            doc,
            blobs,
            removed: Vec::new(),
        }
    }

    /// Redact each of `needles` where it reads in the header stream.
    async fn redact(&mut self, needles: &[(&str, &str)]) {
        let mut redactions = Redactions::new();
        for (needle, replacement) in needles {
            let chunk = self
                .doc
                .stream
                .chunks()
                .unwrap()
                .into_iter()
                .find(|chunk| chunk.data.as_str().contains(needle))
                .expect("a chunk");
            let at = chunk.data.as_str().find(needle).unwrap();
            let location = self
                .doc
                .stream
                .lift(&chunk, TextLocation::inline(at..at + needle.len()))
                .expect("lifts");
            redactions.push(location, TextReplacement::replaced(*replacement));
        }
        self.doc.stream.write_at(redactions).await.unwrap();
    }

    fn ids(&self) -> Vec<&str> {
        self.blobs.iter().map(|blob| blob.id.as_str()).collect()
    }

    /// Replace the blob `id` with `bytes`, as a format writes it back in
    /// its own charset.
    fn replace(&mut self, id: &str, bytes: impl AsRef<[u8]>) {
        let blob = self.blobs.iter_mut().find(|blob| blob.id == id).unwrap();
        let mut content = ContentData::new(Bytes::copy_from_slice(bytes.as_ref()));
        if let Some(content_type) = blob.content.content_type() {
            content = content.with_content_type(content_type.to_owned());
        }
        blob.content = content;
    }

    /// Replace the blob `id` with `bytes`, as a format writes it back after
    /// moving it to the charset `content_type` declares.
    fn replace_as(&mut self, id: &str, bytes: &str, content_type: &str) {
        self.replace(id, bytes);
        let blob = self.blobs.iter_mut().find(|blob| blob.id == id).unwrap();
        blob.content = blob
            .content
            .clone()
            .with_content_type(content_type.to_owned());
    }

    fn remove(&mut self, id: &str) {
        self.blobs.retain(|blob| blob.id != id);
        self.removed.push(LocalId::new(id.to_owned()));
    }

    fn encoded(&self) -> String {
        self.try_encoded().unwrap()
    }

    fn try_encoded(&self) -> Result<String> {
        let utf8 = Charset::utf8();
        let context = EncodeContext {
            blobs: &self.blobs,
            removed: &self.removed,
            charset: utf8,
        };
        let out = self.doc.encode(context)?;
        self.doc.validate(&out).unwrap();
        Ok(String::from_utf8(out.as_bytes().to_vec()).unwrap())
    }
}

const MIXED: &str = include_str!("../../../testdata/eml/message_with_attachments.eml");

#[test]
fn every_leaf_body_is_a_blob_hinted_by_what_it_is() {
    let doc = Doc::load(MIXED);
    assert_eq!(
        doc.ids(),
        ["part-1.txt", "part-2.html", "part-3.pdf", "part-4"]
    );
    let hints: Vec<_> = doc.blobs.iter().map(|blob| blob.hint.as_str()).collect();
    assert_eq!(hints, ["txt", "html", "pdf", ""]);
    assert_eq!(doc.blobs[1].content.to_bytes(), "<p>Hi Jane</p>");
    assert_eq!(doc.blobs[2].content.to_bytes(), "%PDF-");
}

#[test]
fn an_unchanged_message_is_written_as_read() {
    let doc = Doc::load(MIXED);
    assert_eq!(doc.encoded(), MIXED);
}

#[tokio::test]
async fn only_the_changed_stretch_of_a_field_is_written() {
    let mut doc = Doc::load(MIXED);
    doc.redact(&[("Jane Doe", "[PERSON_NAME]")]).await;
    let out = doc.encoded();
    assert!(out.starts_with(
        "From: \"[PERSON_NAME]\" <jane@example.com>\r\n\
To: bob@example.com\r\n\
Subject: Notes for Jane Doe\r\n"
    ));
}

#[tokio::test]
async fn an_unreadable_address_becomes_a_stand_in() {
    let mut doc = Doc::load(MIXED);
    doc.redact(&[("jane@example.com", "[EMAIL_ADDRESS]")]).await;
    assert!(
        doc.encoded()
            .starts_with("From: \"Jane Doe\" <EMAIL_ADDRESS@redacted.invalid>\r\n")
    );
}

#[tokio::test]
async fn a_filename_is_redacted_in_its_parameter() {
    let mut doc = Doc::load(MIXED);
    doc.redact(&[("Jane Doe.pdf", "[PERSON_NAME].pdf")]).await;
    assert!(
        doc.encoded()
            .contains("Content-Disposition: attachment; filename=\"[PERSON_NAME].pdf\"\r\n")
    );
}

/// A charset a body comes to declare is folded into its field with the
/// rest of the line, never past what a header line may hold.
#[test]
fn a_declared_charset_keeps_its_line_within_a_header_line() {
    let raw = |separator: &str| {
        format!(
            "MIME-Version: 1.0\r\nContent-Type:{separator}text/plain;{separator}x-pad={}\r\n\r\nHi\r\n",
            "a".repeat(961)
        )
    };
    let mut doc = Doc::load(&raw(" "));
    doc.replace_as("part-1.txt", "Hi Zo\u{eb}", "text/plain; charset=UTF-8");
    let out = doc.encoded();
    assert!(out.contains("text/plain;\r\n x-pad=a"), "{out}");
    assert!(out.contains("; charset=UTF-8\r\n"), "{out}");
    assert!(out.lines().all(|line| line.len() <= 998), "{out}");
    // With nowhere to fold, it is refused.
    let mut doc = Doc::load(&raw(""));
    doc.replace_as("part-1.txt", "Hi Zo\u{eb}", "text/plain; charset=UTF-8");
    let error = doc.try_encoded().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Redaction);
}

/// A transfer encoding declared anew over a shorter one is folded with the
/// comments on its line.
#[test]
fn a_redeclared_transfer_keeps_its_line_within_a_header_line() {
    let raw = format!(
        "MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\
Content-Transfer-Encoding: 7bit ({})\r\n\r\nHi\r\n",
        "a".repeat(955)
    );
    let mut doc = Doc::load(&raw);
    doc.replace("part-1.txt", "Hi Zo\u{eb}");
    let out = doc.encoded();
    assert!(
        out.contains("Content-Transfer-Encoding:\r\n quoted-printable (a"),
        "{out}"
    );
    assert!(out.lines().all(|line| line.len() <= 998), "{out}");
}

#[test]
fn a_text_moved_to_utf8_declares_it() {
    let mut doc = Doc::load(MIXED);
    doc.replace_as("part-1.txt", "Hi Zoë", "text/plain; charset=UTF-8");
    let out = doc.encoded();
    assert!(out.contains(
        "--b\r\n\
Content-Type: text/plain; charset=UTF-8\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n\
Hi Zo=C3=AB\r\n\
--b\r\n"
    ));
}

#[test]
fn a_changed_base64_body_stays_base64() {
    let mut doc = Doc::load(MIXED);
    doc.replace("part-2.html", "<p>Hi [NAME]</p>");
    let out = doc.encoded();
    assert!(out.contains(
        "Content-Transfer-Encoding: base64\r\n\
\r\n\
PHA+SGkgW05BTUVdPC9wPg==\r\n\
--b\r\n"
    ));
}

#[test]
fn a_removed_part_goes_with_its_delimiter() {
    let mut doc = Doc::load(MIXED);
    doc.remove("part-4");
    doc.remove("part-3.pdf");
    let out = doc.encoded();
    assert!(out.ends_with("PHA+SGkgSmFuZTwvcD4=\r\n--b--\r\n"));
    assert!(!out.contains("Jane Doe.pdf"));
}

#[test]
fn removing_leading_parts_keeps_the_rest_readable() {
    let mut doc = Doc::load(MIXED);
    doc.remove("part-1.txt");
    doc.remove("part-2.html");
    let out = doc.encoded();
    assert!(out.contains("\r\n\r\n--b\r\nContent-Type: application/pdf\r\n"));
    assert!(!out.contains("Hi Jane"));
}

#[test]
fn removing_every_part_leaves_one_empty() {
    let mut doc = Doc::load(MIXED);
    for id in ["part-1.txt", "part-2.html", "part-3.pdf", "part-4"] {
        doc.remove(id);
    }
    assert!(
        doc.encoded()
            .ends_with("boundary=b\r\n\r\n--b\r\n\r\n--b--\r\n")
    );
}

#[test]
fn a_headerless_part_after_a_removed_one_keeps_its_new_fields() {
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: text/html\r\n\r\n<p>Hi</p>\r\n\
--b\r\n\r\nHi Jane\r\n\
--b--\r\n",
    );
    assert_eq!(doc.ids(), ["part-1.html", "part-2.txt"]);
    doc.remove("part-1.html");
    doc.replace_as("part-2.txt", "Hi Zoë", "text/plain; charset=UTF-8");
    assert_eq!(
        doc.encoded(),
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\n\
Content-Type: text/plain; charset=UTF-8\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\nHi Zo=C3=AB\r\n\
--b--\r\n"
    );
}

#[test]
fn a_single_part_body_without_a_type_gains_one() {
    let mut doc = Doc::load("Subject: hi\r\n\r\nHi Jane\r\n");
    assert_eq!(doc.ids(), ["part-1.txt"]);
    doc.replace_as("part-1.txt", "Hi Zoë\r\n", "text/plain; charset=UTF-8");
    assert_eq!(
        doc.encoded(),
        "Subject: hi\r\n\
MIME-Version: 1.0\r\n\
Content-Type: text/plain; charset=UTF-8\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n\
Hi Zo=C3=AB\r\n"
    );
}

#[test]
fn a_forwarded_message_is_its_own_blob() {
    let doc = Doc::load(include_str!("../../../testdata/eml/forwarded.eml"));
    assert_eq!(doc.ids(), ["part-1.eml"]);
    assert_eq!(
        doc.blobs[0].content.to_bytes(),
        "From: Jane <jane@example.com>\r\nSubject: inner\r\n\r\ninner body"
    );
}

#[test]
fn an_encoded_forwarded_message_is_read_as_a_message_whatever_its_name() {
    let mut doc = Doc::load(
        "Content-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\n\
Content-Type: message/rfc822\r\n\
Content-Disposition: attachment; filename=\"forward.txt\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\n\
U3ViamVjdDogaW5uZXINCg0KaW5uZXIgYm9keQ==\r\n\
--b--\r\n",
    );
    assert_eq!(doc.ids(), ["part-1.eml"]);
    assert_eq!(doc.blobs[0].hint, "eml");
    assert_eq!(
        doc.blobs[0].content.to_bytes(),
        "Subject: inner\r\n\r\ninner body"
    );
    doc.replace("part-1.eml", "Subject: [REDACTED]\r\n\r\ninner body");
    // `Subject: [REDACTED]\r\n\r\ninner body`, in base64.
    assert!(doc.encoded().contains(
        "Content-Transfer-Encoding: base64\r\n\r\nU3ViamVjdDogW1JFREFDVEVEXQ0KDQppbm5lciBib2R5"
    ));
}

#[test]
fn an_untyped_digest_part_is_a_message() {
    for (encoding, body) in [
        ("7bit", "Subject: inner\r\n\r\nbody"),
        ("base64", "U3ViamVjdDogaW5uZXINCg0KYm9keQ=="),
    ] {
        let doc = Doc::load(&format!(
            "Content-Type: multipart/digest; boundary=d\r\n\r\n\
--d\r\n\
Content-Transfer-Encoding: {encoding}\r\n\r\n\
{body}\r\n\
--d--\r\n"
        ));
        assert_eq!(doc.ids(), ["part-1.eml"], "{encoding}");
        assert_eq!(doc.blobs[0].hint, "eml", "{encoding}");
        assert_eq!(
            doc.blobs[0].content.to_bytes(),
            "Subject: inner\r\n\r\nbody",
            "{encoding}"
        );
    }
}

#[test]
fn a_mailbox_is_read_as_one_whatever_its_name() {
    let doc = Doc::load(
        "Content-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\n\
Content-Type: application/mbox\r\n\
Content-Disposition: attachment; filename=\"archive.txt\"\r\n\r\n\
From a@b.org Mon Jan  1 00:00:00 2024\r\n\
Subject: x\r\n\r\n\
body\r\n\
--b--\r\n",
    );
    assert_eq!(doc.ids(), ["part-1.mbox"]);
    assert_eq!(doc.blobs[0].hint, "mbox");
}

#[test]
fn an_attachment_moved_to_utf8_declares_it_over_its_own_charset() {
    let mut doc = Doc::load(
        "Content-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\n\
Content-Type: application/octet-stream; charset=Shift_JIS\r\n\
Content-Disposition: attachment; filename=\"notes.txt\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\n\
SGk=\r\n\
--b--\r\n",
    );
    assert_eq!(doc.ids(), ["part-1.txt"]);
    doc.replace_as(
        "part-1.txt",
        "Hi Zo\u{eb}",
        "application/octet-stream; charset=UTF-8",
    );
    let out = doc.encoded();
    assert!(
        out.contains("Content-Type: application/octet-stream; charset=UTF-8\r\n"),
        "{out}"
    );
    assert!(out.contains("SGkgWm/Dqw=="), "{out}");
}

#[test]
fn an_attachment_that_declared_no_charset_is_given_none() {
    let mut doc = Doc::load(
        "Content-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\n\
Content-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename=\"notes.txt\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\n\
SGk=\r\n\
--b--\r\n",
    );
    doc.replace_as(
        "part-1.txt",
        "Hi Zo\u{eb}",
        "application/octet-stream; charset=UTF-8",
    );
    assert!(
        doc.encoded()
            .contains("Content-Type: application/octet-stream\r\n")
    );
}

#[tokio::test]
async fn a_header_item_is_addressed_in_the_message_as_given() {
    let raw = "Message-ID: <x@y>\r\nSubject: Jane\r\n\r\nbody\r\n";
    let jane = raw.find("Jane").unwrap();
    let mut doc = Doc::load(raw);
    let chunk = doc
        .doc
        .stream
        .chunks()
        .unwrap()
        .into_iter()
        .find(|chunk| chunk.data.as_str() == "Jane")
        .unwrap();
    let lifted = doc
        .doc
        .stream
        .lift(&chunk, TextLocation::inline(0..4))
        .unwrap();
    assert_eq!(lifted.source_refs(), [SourceRef::new(jane..jane + 4)]);
    let mut redactions = Redactions::new();
    redactions.push(
        TextLocation::marked_source(SourceRef::new(jane..jane + 4)),
        TextReplacement::replaced("[NAME]"),
    );
    doc.doc.stream.write_at(redactions).await.unwrap();
    assert_eq!(doc.encoded(), "Subject: [NAME]\r\n\r\nbody\r\n");
}

#[test]
fn an_encoded_utf8_forwarded_message_is_read_as_a_message() {
    let doc = Doc::load(
        "Content-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\n\
Content-Type: message/global\r\n\
Content-Disposition: attachment; filename=\"forward.txt\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\n\
U3ViamVjdDogaW5uZXINCg0KaW5uZXIgYm9keQ==\r\n\
--b--\r\n",
    );
    assert_eq!(doc.ids(), ["part-1.eml"]);
}

#[tokio::test]
async fn the_loader_records_what_it_stripped() {
    let content = ContentData::from_text("Message-ID: <1@x>\r\nSubject: hi\r\n\r\nbody\r\n");
    let document = format()
        .decode(content, &HiddenContentPolicy::default())
        .await
        .unwrap();
    let stripped: Vec<_> = document
        .stripped()
        .iter()
        .map(|entry| (entry.kind, entry.count))
        .collect();
    assert_eq!(stripped, [(ContentKind::Identifier, 1)]);
    assert_eq!(document.blobs().len(), 1);
}

#[test]
fn a_text_attachment_is_read_as_text_whatever_its_name() {
    let doc = Doc::load(include_str!("../../../testdata/eml/text_attachments.eml"));
    assert_eq!(doc.ids(), ["part-1.txt", "part-2.csv", "part-3.png"]);
}

const CHARSETS: &str = include_str!("../../../testdata/eml/charsets.eml");

#[test]
fn a_text_body_is_handed_over_in_its_charset() {
    let doc = Doc::load(CHARSETS);
    assert_eq!(doc.blobs[0].content.to_bytes(), b"Gr\xFC\xDFe Jane"[..]);
    assert_eq!(
        doc.blobs[0].content.content_type(),
        Some("text/plain; charset=iso-8859-1")
    );
    assert_eq!(
        doc.blobs[2].content.content_type(),
        Some("text/html; charset=iso-8859-1")
    );
}

#[test]
fn a_text_body_in_its_own_charset_keeps_its_fields() {
    let mut doc = Doc::load(CHARSETS);
    doc.replace("part-1.txt", b"Gr\xFC\xDFe [NAME]");
    doc.replace("part-2.txt", b"\x1b$B$3$s$K$A$O\x1b(B [NAME]");
    let out = doc.encoded();
    assert!(out.contains(
        "Content-Type: text/plain; charset=iso-8859-1\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n\
Gr=FC=DFe [NAME]\r\n"
    ));
    assert!(out.contains(
        "Content-Type: text/plain; charset=iso-2022-jp\r\n\
Content-Transfer-Encoding: 7bit\r\n\
\r\n\
\x1b$B$3$s$K$A$O\x1b(B [NAME]\r\n"
    ));
}

#[test]
fn a_seven_bit_body_stays_as_written() {
    let mut doc = Doc::load(MIXED);
    doc.replace("part-1.txt", "Hi [NAME]");
    assert!(
        doc.encoded()
            .contains("Content-Type: text/plain; charset=us-ascii\r\n\r\nHi [NAME]\r\n--b\r\n")
    );
}

#[test]
fn a_line_that_could_read_as_a_delimiter_is_escaped() {
    let mut doc = Doc::load(MIXED);
    doc.replace("part-1.txt", "Hi\r\n--b\r\nthere");
    let out = doc.encoded();
    assert!(
        out.contains("Content-Transfer-Encoding: quoted-printable\r\n"),
        "{out}"
    );
    assert!(out.contains("Hi\r\n=2D-b\r\nthere"), "{out}");
}

#[test]
fn a_wide_charset_body_is_written_in_base64() {
    let mut doc = Doc::load(MIXED);
    doc.replace_as("part-1.txt", "\n\u{1}", "text/plain; charset=UTF-16LE");
    let out = doc.encoded();
    assert!(
        out.contains("charset=UTF-16LE\r\nContent-Transfer-Encoding: base64\r\n\r\nCgE=\r\n"),
        "{out}"
    );
}

#[test]
fn a_charset_change_alone_is_declared() {
    let mut doc = Doc::load(MIXED);
    let bytes = doc.blobs[0].content.to_bytes().clone();
    doc.replace_as(
        "part-1.txt",
        str::from_utf8(&bytes).unwrap(),
        "text/plain; charset=UTF-8",
    );
    let out = doc.encoded();
    assert!(
        out.contains("Content-Type: text/plain; charset=UTF-8\r\n\r\nHi Jane\r\n"),
        "{out}"
    );
}

#[test]
fn a_wide_charset_is_known_by_any_label() {
    for wide in ["UTF-16LE", "csUnicode", "unicodeFFFE", "ucs-2", "utf-32be"] {
        assert!(is_wide(wide), "{wide}");
    }
    for narrow in ["utf-8", "iso-8859-1", "x-unknown"] {
        assert!(!is_wide(narrow), "{narrow}");
    }
}

#[test]
fn a_type_naming_a_format_outranks_the_filename() {
    let doc = Doc::load(
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: application/pdf\r\n\
Content-Disposition: attachment; filename=report.txt\r\n\r\n%PDF-\r\n\
--b\r\nContent-Type: application/octet-stream; name=scan.PNG\r\n\r\nx\r\n\
--b\r\nContent-Type: text/plain\r\n\
Content-Disposition: attachment; filename=data.csv\r\n\r\na,b\r\n\
--b--\r\n",
    );
    assert_eq!(doc.ids(), ["part-1.pdf", "part-2.png", "part-3.csv"]);
}

/// A type no format here is known for gives no hint, so the registry
/// resolves the blob by its type before the filename it carries.
#[test]
fn an_unknown_specific_type_leaves_the_registry_to_resolve_it() {
    let doc = Doc::load(
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: application/x-ledger\r\n\
Content-Disposition: attachment; filename=report.txt\r\n\r\nx\r\n\
--b--\r\n",
    );
    assert_eq!(doc.ids(), ["part-1"]);
    assert_eq!(doc.blobs[0].hint, "");
    assert_eq!(doc.blobs[0].content.extension().as_deref(), Some("txt"));
}

/// An attachment but text sent as written stays so while its new bytes can
/// be: 7-bit, no line opening with `--`, its line breaks the message's.
#[test]
fn a_binary_body_sent_as_written_keeps_that_while_it_can() {
    let raw = "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename=notes.txt\r\n\r\nJane\r\nDoe\r\n\
--b--\r\n";
    let written = |bytes: &[u8]| {
        let mut doc = Doc::load(raw);
        let id = doc.ids()[0].to_owned();
        doc.replace(&id, bytes);
        doc.encoded()
    };
    let out = written(b"[NAME]\r\nDoe");
    assert!(!out.contains("Content-Transfer-Encoding"), "{out}");
    assert!(out.contains("\r\n\r\n[NAME]\r\nDoe\r\n--b--"), "{out}");
    for moved in [&b"[NAME]\nDoe"[..], b"--NAME\r\nDoe", b"N\xC3\xA4me"] {
        let out = written(moved);
        assert!(out.contains("Content-Transfer-Encoding: base64"), "{out}");
    }
}

#[test]
fn a_body_with_a_wide_byte_order_mark_is_written_in_base64() {
    let mut doc = Doc::load("MIME-Version: 1.0\r\nContent-Type: text/plain\r\n\r\nHi\r\n");
    doc.replace("part-1.txt", b"\xFF\xFE\n\0");
    let out = doc.encoded();
    assert!(
        out.contains("Content-Transfer-Encoding: base64\r\n\r\n//4KAA=="),
        "{out}"
    );
}

#[test]
fn an_empty_body_is_written_before_a_removed_sibling() {
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: text/plain\r\n\r\n\
--b\r\nContent-Type: text/html\r\n\r\n<p>Hi</p>\r\n\
--b--\r\n",
    );
    assert_eq!(doc.ids(), ["part-1.txt", "part-2.html"]);
    doc.remove("part-2.html");
    doc.replace("part-1.txt", "Hi");
    let out = doc.encoded();
    assert!(
        out.contains("Content-Type: text/plain\r\n\r\nHi\r\n--b--"),
        "{out}"
    );
}

/// A `start` in sections is written again as one, its root's redacted
/// identifier in it, so nothing of the old one stays.
#[tokio::test]
async fn a_sectioned_start_follows_its_roots_redacted_id() {
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\n\
Content-Type: multipart/related; boundary=r;\r\n start*0=\"<jane\"; start*1=\"@example.com>\"\r\n\r\n\
--r\r\nContent-Type: image/png\r\nContent-ID: <logo@x.org>\r\n\r\nPNG\r\n\
--r\r\nContent-Type: text/html\r\nContent-ID: <jane@example.com>\r\n\r\n<p>Hi</p>\r\n\
--r--\r\n",
    );
    doc.redact(&[("jane@example.com", "[EMAIL_ADDRESS]")]).await;
    let out = doc.encoded();
    assert!(
        !out.contains("jane") && !out.contains("example.com"),
        "{out}"
    );
    assert!(
        out.contains("boundary=r;\r\n start=\"<EMAIL_ADDRESS@redacted.invalid>\"\r\n"),
        "{out}"
    );
}

#[tokio::test]
async fn a_related_start_follows_its_roots_redacted_id() {
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\n\
Content-Type: multipart/related; boundary=r; start=\"<jane@example.com>\"\r\n\r\n\
--r\r\nContent-Type: image/png\r\nContent-ID: <logo@x.org>\r\n\r\nPNG\r\n\
--r\r\nContent-Type: text/html\r\nContent-ID: <jane@example.com>\r\n\r\n<p>Hi</p>\r\n\
--r--\r\n",
    );
    doc.redact(&[("jane@example.com", "[EMAIL_ADDRESS]")]).await;
    let out = doc.encoded();
    assert!(!out.contains("jane@example.com"), "{out}");
    assert!(
        out.contains("start=\"<EMAIL_ADDRESS@redacted.invalid>\""),
        "{out}"
    );
    assert!(
        out.contains("Content-ID: <EMAIL_ADDRESS@redacted.invalid>"),
        "{out}"
    );
}

#[tokio::test]
async fn a_related_start_names_its_root_when_redacted_ids_meet() {
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\n\
Content-Type: multipart/related; boundary=r; start=\"<jane@example.com>\"\r\n\r\n\
--r\r\nContent-Type: image/png\r\nContent-ID: <john@example.com>\r\n\r\nPNG\r\n\
--r\r\nContent-Type: text/html\r\nContent-ID: <jane@example.com>\r\n\r\n<p>Hi</p>\r\n\
--r--\r\n",
    );
    doc.redact(&[
        ("john@example.com", "[EMAIL_ADDRESS]"),
        ("jane@example.com", "[EMAIL_ADDRESS]"),
    ])
    .await;
    let out = doc.encoded();
    assert!(
        out.contains("Content-Type: image/png\r\nContent-ID: <EMAIL_ADDRESS@redacted.invalid>"),
        "{out}"
    );
    assert!(
        out.contains("Content-Type: text/html\r\nContent-ID: <EMAIL_ADDRESS.2@redacted.invalid>"),
        "{out}"
    );
    assert!(
        out.contains("start=\"<EMAIL_ADDRESS.2@redacted.invalid>\""),
        "{out}"
    );
}

#[test]
fn a_related_start_goes_with_its_root() {
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\n\
Content-Type: multipart/related; boundary=r; start=\"<root@x.org>\"\r\n\r\n\
--r\r\nContent-Type: text/html\r\n\r\n<p>Hi</p>\r\n\
--r\r\nContent-Type: application/x-unknown\r\nContent-ID: <root@x.org>\r\n\r\nX\r\n\
--r--\r\n",
    );
    let root = doc.ids()[1].to_owned();
    doc.remove(&root);
    let out = doc.encoded();
    assert!(
        out.contains("Content-Type: multipart/related; boundary=r\r\n"),
        "{out}"
    );
    assert!(!out.contains("root@x.org"), "{out}");
}

#[test]
fn a_related_type_follows_its_new_root() {
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\n\
Content-Type: multipart/related; boundary=r; type=\"application/x-unknown\"; \
start=\"<root@x.org>\"\r\n\r\n\
--r\r\nContent-Type: application/x-unknown\r\nContent-ID: <root@x.org>\r\n\r\nX\r\n\
--r\r\nContent-Type: text/html\r\n\r\n<p>Hi</p>\r\n\
--r--\r\n",
    );
    let root = doc.ids()[0].to_owned();
    doc.remove(&root);
    let out = doc.encoded();
    assert!(
        out.contains("Content-Type: multipart/related; boundary=r; type=\"text/html\"\r\n"),
        "{out}"
    );
}

#[test]
fn a_related_type_follows_its_first_part_with_no_start() {
    let load = |root_type: &str| {
        Doc::load(&format!(
            "MIME-Version: 1.0\r\n\
Content-Type: multipart/related; boundary=r; type={root_type}\r\n\r\n\
--r\r\nContent-Type: application/x-unknown\r\n\r\nX\r\n\
--r\r\nContent-Type: text/html\r\n\r\n<p>Hi</p>\r\n\
--r--\r\n"
        ))
    };
    let mut doc = load("application/x-unknown");
    let root = doc.ids()[0].to_owned();
    doc.remove(&root);
    let out = doc.encoded();
    assert!(out.contains("; type=\"text/html\"\r\n"), "{out}");
    // One already naming it stays as written.
    let mut doc = load("Text/HTML");
    doc.remove(&root);
    let out = doc.encoded();
    assert!(out.contains("; type=Text/HTML\r\n"), "{out}");
}

#[tokio::test]
async fn a_related_start_leaves_out_a_comment_on_its_roots_id() {
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\n\
Content-Type: multipart/related; boundary=r; start=\"<jane@example.com>\"\r\n\r\n\
--r\r\nContent-Type: text/html\r\nContent-ID: <jane@example.com> (note)\r\n\r\n<p>Hi</p>\r\n\
--r--\r\n",
    );
    doc.redact(&[("jane@example.com", "[EMAIL_ADDRESS]")]).await;
    let out = doc.encoded();
    assert!(
        out.contains("start=\"<EMAIL_ADDRESS@redacted.invalid>\""),
        "{out}"
    );
}

#[test]
fn a_related_roots_id_is_not_the_one_its_comment_holds() {
    let message = "MIME-Version: 1.0\r\n\
Content-Type: multipart/related; boundary=r; start=\"<real@x>\"\r\n\r\n\
--r\r\nContent-Type: text/html\r\nContent-ID: (see <decoy@x>) <real@x>\r\n\r\n<p>Hi</p>\r\n\
--r\r\nContent-Type: image/png\r\nContent-ID: <decoy@x>\r\n\r\nPNG\r\n\
--r--\r\n";
    let doc = Doc::load(message);
    assert_eq!(doc.encoded(), message);
}

#[test]
fn a_forwarded_message_may_not_write_a_delimiter_around_it() {
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: message/rfc822\r\n\r\nSubject: inner\r\n\r\nbefore\r\n\
--b--\r\n",
    );
    assert_eq!(doc.ids(), ["part-1.eml"]);
    doc.replace(
        "part-1.eml",
        "Subject: inner\r\n\r\nbefore\r\n--b\r\nafter\r\n",
    );
    let utf8 = Charset::utf8();
    let context = EncodeContext {
        blobs: &doc.blobs,
        removed: &doc.removed,
        charset: utf8,
    };
    let error = doc.doc.encode(context).expect_err("a delimiter is refused");
    assert_eq!(error.kind(), ErrorKind::Redaction);
    // Its own multipart's delimiters are not those around it.
    doc.replace("part-1.eml", "Subject: inner\r\n\r\nbefore\r\n--inner\r\n");
    assert!(doc.encoded().contains("--inner\r\n"));
}

/// A forward sent quoted-printable, as some mailers do, has a line opening
/// `--` escaped, so it cannot end the part and is written.
#[test]
fn a_quoted_printable_forward_writes_its_delimiter_escaped() {
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: message/rfc822\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n\
Subject: inner\r\n\r\nbefore\r\n\
--b--\r\n",
    );
    doc.replace(
        "part-1.eml",
        "Subject: inner\r\n\r\nbefore\r\n--b\r\nafter\r\n",
    );
    let out = doc.encoded();
    assert!(out.contains("\r\n=2D-b\r\nafter"), "{out}");
}

/// A forward, or any body but text, written in quoted-printable keeps its
/// every byte: a line feed alone in a message whose lines end in CRLF too.
#[test]
fn a_quoted_printable_body_that_is_not_text_keeps_its_bytes() {
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: message/rfc822\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n\
Subject: inner\r\n\r\nbody\r\n\
--b\r\nContent-Type: application/octet-stream\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n\
data\r\n\
--b--\r\n",
    );
    doc.replace("part-1.eml", b"Subject: x\r\n\r\n\n\x01\x00");
    let id = doc.ids()[1].to_owned();
    doc.replace(&id, b"a\nb");
    let out = doc.encoded();
    assert!(out.contains("Subject: x\r\n\r\n=0A=01=00\r\n--b"), "{out}");
    assert!(
        out.contains("Content-Transfer-Encoding: quoted-printable\r\n\r\na=0Ab\r\n--b--"),
        "{out}"
    );
}

#[test]
fn a_redeclared_charset_cannot_end_its_field() {
    let mut doc =
        Doc::load("MIME-Version: 1.0\r\nContent-Type: text/plain; charset=us-ascii\r\n\r\nHi\r\n");
    let id = doc.ids()[0].to_owned();
    doc.replace_as(&id, "Hi", "text/plain; charset=\"x\r\nBcc: a\"");
    let out = doc.encoded();
    assert!(!out.contains("\r\nBcc"), "{out}");
    assert!(out.contains("charset=\"xBcc: a\""), "{out}");
}

#[test]
fn a_related_type_follows_the_empty_part_left_in_place_of_all() {
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\n\
Content-Type: multipart/related; boundary=r; type=\"application/x-unknown\"\r\n\r\n\
--r\r\nContent-Type: application/x-unknown\r\n\r\nX\r\n\
--r--\r\n",
    );
    let root = doc.ids()[0].to_owned();
    doc.remove(&root);
    let out = doc.encoded();
    assert!(out.contains("; type=\"text/plain\"\r\n"), "{out}");
}

#[test]
fn a_body_with_a_utf32be_byte_order_mark_is_written_in_base64() {
    let mut doc = Doc::load("MIME-Version: 1.0\r\nContent-Type: text/plain\r\n\r\nHi\r\n");
    doc.replace("part-1.txt", b"\0\0\xFE\xFF\0\0\x01\x0A\0\0\0A");
    let out = doc.encoded();
    assert!(
        out.contains("Content-Transfer-Encoding: base64\r\n\r\nAAD+/wAAAQoAAABB"),
        "{out}"
    );
}

#[test]
fn a_forward_outgrowing_7bit_is_declared_8bit() {
    // Only the encoding is rewritten: a comment in the field stays.
    for (declared, redeclared) in [
        (
            "Content-Transfer-Encoding: 7bit\r\n",
            "Content-Transfer-Encoding: 8bit\r\n",
        ),
        (
            "Content-Transfer-Encoding: 7bit (legacy)\r\n",
            "Content-Transfer-Encoding: 8bit (legacy)\r\n",
        ),
        ("", "Content-Transfer-Encoding: 8bit\r\n"),
    ] {
        let mut doc = Doc::load(&format!(
            "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: message/global\r\n{declared}\r\n\
Subject: Zoe\r\n\r\nbody\r\n\
--b--\r\n"
        ));
        doc.replace("part-1.eml", "Subject: Zoë\r\n\r\nbody");
        let out = doc.encoded();
        assert!(
            out.contains(&format!(
                "Content-Type: message/global\r\n{redeclared}\r\nSubject: Zoë"
            )),
            "{declared:?}: {out}"
        );
    }
    // Still ASCII, it is left as declared.
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: message/rfc822\r\nContent-Transfer-Encoding: 7bit\r\n\r\n\
Subject: Zoe\r\n\r\nbody\r\n\
--b--\r\n",
    );
    doc.replace("part-1.eml", "Subject: Zed\r\n\r\nbody");
    assert!(
        doc.encoded()
            .contains("Content-Transfer-Encoding: 7bit\r\n")
    );
}

/// A forward whose new bytes do not fit `8bit` (a line past 998 octets) is
/// never declared `8bit`: a `message/global` moves to base64, and a
/// `message/rfc822`, which takes only an identity encoding, is declared
/// `binary`.
#[test]
fn a_forward_outgrowing_8bit_is_written_as_it_may_be() {
    let long = format!("Subject: Zoë\r\n\r\n{}", "x".repeat(1_200));
    for (mime_type, written) in [
        ("message/global", "Content-Transfer-Encoding: base64\r\n"),
        ("message/rfc822", "Content-Transfer-Encoding: binary\r\n"),
    ] {
        let mut doc = Doc::load(&format!(
            "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: {mime_type}\r\nContent-Transfer-Encoding: 7bit\r\n\r\n\
Subject: Zoe\r\n\r\nbody\r\n\
--b--\r\n"
        ));
        doc.replace("part-1.eml", &long);
        let out = doc.encoded();
        assert!(
            out.contains(&format!("Content-Type: {mime_type}\r\n{written}")),
            "{mime_type}: {out}"
        );
        assert!(!out.contains("8bit"), "{mime_type}: {out}");
    }
}

/// A `message/global` forward that must move to base64 may hold a delimiter
/// line, which base64 hides; a `message/rfc822` one, written as it is, may
/// not.
#[test]
fn a_forward_moved_to_base64_may_hold_a_delimiter_line() {
    let long = format!(
        "Subject: inner\r\n\r\n{}\r\n--b\r\nafter\r\n",
        "x".repeat(1_200)
    );
    for (mime_type, refused) in [("message/global", false), ("message/rfc822", true)] {
        let mut doc = Doc::load(&format!(
            "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: {mime_type}\r\n\r\nSubject: inner\r\n\r\nbefore\r\n\
--b--\r\n"
        ));
        doc.replace("part-1.eml", &long);
        let context = EncodeContext {
            blobs: &doc.blobs,
            removed: &doc.removed,
            charset: Charset::utf8(),
        };
        match doc.doc.encode(context) {
            Ok(out) => {
                assert!(!refused, "{mime_type}");
                let out = String::from_utf8(out.as_bytes().to_vec()).unwrap();
                assert!(
                    out.contains("Content-Transfer-Encoding: base64\r\n"),
                    "{out}"
                );
            }
            Err(error) => {
                assert!(refused, "{mime_type}: {error}");
                assert_eq!(error.kind(), ErrorKind::Redaction);
            }
        }
    }
}

/// A transfer field naming no encoding, only a comment, takes the encoding
/// before the comment, which stays, redacted or not.
#[test]
fn a_transfer_field_of_a_comment_alone_takes_its_encoding_before_it() {
    let mut doc = Doc::load(
        "MIME-Version: 1.0\r\nContent-Type: text/plain\r\n\
Content-Transfer-Encoding: (Jane)\r\n\r\nbody\r\n",
    );
    doc.replace("part-1.txt", "Zoë\r\n");
    let out = doc.encoded();
    assert!(
        out.contains("Content-Transfer-Encoding: quoted-printable (Jane)\r\n"),
        "{out}"
    );
}
