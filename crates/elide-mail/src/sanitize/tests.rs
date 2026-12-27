use elide_core::ErrorKind;
use elide_core::content::HiddenContentPolicy;

use super::*;
use crate::encoding;

fn sanitize(raw: &str) -> (String, Vec<(ContentKind, usize)>) {
    sanitize_under(raw, HiddenContentPolicy::default())
}

fn sanitize_under(raw: &str, policy: HiddenContentPolicy) -> (String, Vec<(ContentKind, usize)>) {
    // What a message surfaces: its transport trace and its properties.
    let surfaces = |kind| matches!(kind, ContentKind::Transport | ContentKind::Properties);
    let sanitizer = MailSanitizer::new(policy.resolve(surfaces));
    let (out, stripped) = sanitizer.sanitize(raw.as_bytes()).unwrap();
    let out = out.bytes;
    sanitizer.check(&out).unwrap();
    let stripped = stripped
        .iter()
        .map(|entry| (entry.kind, entry.count))
        .collect();
    (String::from_utf8(out).unwrap(), stripped)
}

/// Why sanitizing `raw` under the default policy is refused.
fn refused(raw: impl AsRef<[u8]>) -> Error {
    MailSanitizer::new(EffectiveContentPolicy::strip_all())
        .sanitize(raw.as_ref())
        .expect_err("refused")
}

/// Why `raw` fails the check of a sanitized message.
fn unchecked(raw: impl AsRef<[u8]>) -> Error {
    MailSanitizer::new(EffectiveContentPolicy::strip_all())
        .check(raw.as_ref())
        .expect_err("fails the check")
}

#[test]
fn hidden_fields_go_and_visible_ones_stay() {
    let raw = include_str!("../../testdata/eml/hidden_fields.eml");
    let (out, stripped) = sanitize(raw);
    assert_eq!(
        out,
        include_str!("../../testdata/eml/hidden_fields.sanitized.eml")
    );
    assert_eq!(
        stripped,
        [
            (ContentKind::Transport, 1),
            (ContentKind::Identifier, 1),
            (ContentKind::ApplicationData, 1),
            (ContentKind::Signature, 1),
        ]
    );
}

#[test]
fn routing_stays_when_metadata_is_scanned() {
    let raw =
        "Received: from relay.example.com\r\nX-Mailer: Outlook\r\nSubject: Hi\r\n\r\nbody\r\n";
    let policy = HiddenContentPolicy::scanning(ContentKind::METADATA);
    let (out, stripped) = sanitize_under(raw, policy);
    assert_eq!(out, raw);
    assert!(stripped.is_empty());
}

#[test]
fn only_the_html_alternative_stays() {
    let raw = include_str!("../../testdata/eml/alternative.eml");
    let (out, stripped) = sanitize(raw);
    assert_eq!(
        out,
        include_str!("../../testdata/eml/alternative.sanitized.eml")
    );
    assert_eq!(stripped, [(ContentKind::Undisplayed, 1)]);
}

#[test]
fn an_html_version_inside_related_counts_and_later_parts_go() {
    let raw = include_str!("../../testdata/eml/alternative_related.eml");
    let (out, stripped) = sanitize(raw);
    assert!(!out.contains("plain\r\n--"));
    assert!(!out.contains("VCALENDAR"));
    assert!(out.contains("<img src=\"cid:x\">"));
    assert_eq!(stripped, [(ContentKind::Undisplayed, 2)]);
}

#[test]
fn alternatives_without_html_all_stay() {
    let raw = "Content-Type: multipart/alternative; boundary=a\r\n\r\n--a\r\n\r\none\r\n--a\r\n\r\ntwo\r\n--a--\r\n";
    let (out, stripped) = sanitize(raw);
    assert_eq!(out, raw);
    assert!(stripped.is_empty());
}

#[test]
fn a_signed_root_is_unwrapped_to_what_it_signs() {
    let raw = include_str!("../../testdata/eml/signed.eml");
    let (out, stripped) = sanitize(raw);
    assert_eq!(out, include_str!("../../testdata/eml/signed.sanitized.eml"));
    assert_eq!(stripped, [(ContentKind::Signature, 1)]);
}

#[test]
fn a_signed_wrappers_preamble_is_recorded() {
    let raw = "Content-Type: multipart/signed; boundary=s\r\n\r\n\
This is a signed message.\r\n\
--s\r\nContent-Type: text/plain\r\n\r\nSigned\r\n\
--s\r\nContent-Type: application/pgp-signature\r\n\r\nc2ln\r\n--s--\r\n";
    let (out, stripped) = sanitize(raw);
    assert!(!out.contains("This is a signed message"), "{out}");
    assert_eq!(
        stripped,
        [(ContentKind::Undisplayed, 1), (ContentKind::Signature, 1)]
    );
    // Space alone is no content.
    let (_, stripped) = sanitize(&raw.replace("This is a signed message.", "  "));
    assert_eq!(stripped, [(ContentKind::Signature, 1)]);
}

#[test]
fn an_html_attachment_is_no_rendition() {
    let raw = "Content-Type: multipart/alternative; boundary=a\r\n\r\n\
--a\r\nContent-Type: text/html\r\n\r\n<p>Hi</p>\r\n\
--a\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n\
--m\r\nContent-Type: text/plain\r\n\r\nHi\r\n\
--m\r\nContent-Type: text/html\r\nContent-Disposition: attachment; filename=report.html\r\n\r\n\
<p>Report</p>\r\n--m--\r\n\
--a--\r\n";
    let (out, _) = sanitize(raw);
    assert!(out.contains("<p>Hi</p>"), "{out}");
    assert!(!out.contains("report.html"), "{out}");
}

#[test]
fn a_related_rendition_is_its_root() {
    let alternative = |related: &str| {
        format!(
            "Content-Type: multipart/alternative; boundary=a\r\n\r\n\
--a\r\nContent-Type: text/html\r\n\r\n<p>Hi</p>\r\n\
--a\r\nContent-Type: multipart/related; boundary=r{related}\r\n\r\n\
--r\r\nContent-Type: text/plain\r\nContent-ID: <plain@x>\r\n\r\nHi\r\n\
--r\r\nContent-Type: text/html\r\nContent-ID: <page@x>\r\n\r\n<p>Resource</p>\r\n--r--\r\n\
--a--\r\n"
        )
    };
    // Rooted at its plain text, the related part is no HTML rendition.
    let (out, _) = sanitize(&alternative(""));
    assert!(out.contains("<p>Hi</p>"), "{out}");
    assert!(!out.contains("Resource"), "{out}");
    // Rooted, by `start`, at its HTML, it is the one kept.
    let (out, _) = sanitize(&alternative("; start=\"<page@x>\""));
    assert!(!out.contains("<p>Hi</p>"), "{out}");
    assert!(out.contains("Resource"), "{out}");
}

/// An encoded forward holding encrypted mail is refused, though the
/// alternative it is in would be left out.
#[test]
fn an_encrypted_forward_left_out_is_refused_all_the_same() {
    let raw = "Content-Type: multipart/alternative; boundary=a\r\n\r\n\
--a\r\nContent-Type: message/rfc822\r\nContent-Transfer-Encoding: base64\r\n\r\n\
Q29udGVudC1UeXBlOiBhcHBsaWNhdGlvbi9wa2NzNy1taW1lOyBzbWltZS10eXBlPWVudmVsb3BlZC1kYXRhDQoNCk1JSUINCg==\r\n\
--a\r\nContent-Type: text/html\r\n\r\n<p>Hi</p>\r\n--a--\r\n";
    let error = MailSanitizer::new(EffectiveContentPolicy::strip_all())
        .sanitize(raw.as_bytes())
        .expect_err("refused");
    assert_eq!(error.kind(), ErrorKind::CapabilityUnavailable);
}

#[test]
fn a_start_naming_no_part_is_taken_out() {
    let raw = "Content-Type: multipart/related; boundary=r; start=\"<jane@example.com>\"\r\n\r\n\
--r\r\nContent-Type: text/html\r\nContent-ID: <page@x>\r\n\r\n<p>Hi</p>\r\n--r--\r\n";
    let (out, stripped) = sanitize(raw);
    assert!(!out.contains("jane@example.com"), "{out}");
    assert!(
        out.starts_with("Content-Type: multipart/related; boundary=r\r\n"),
        "{out}"
    );
    assert_eq!(stripped, [(ContentKind::Identifier, 1)]);
    // One that names a part stays.
    let named = raw.replace("<jane@example.com>", "<page@x>");
    let (out, stripped) = sanitize(&named);
    assert_eq!(out, named);
    assert!(stripped.is_empty());
}

/// Of two `Content-Type` fields, the start is taken out of the one the
/// type is read from.
#[test]
fn a_start_naming_no_part_in_a_repeated_type_is_taken_out() {
    let raw = "Content-Type: multipart/related; boundary=r\r\n\
Content-Type: multipart/related; boundary=r; start=\"<jane@example.com>\"\r\n\r\n\
--r\r\nContent-Type: text/html\r\nContent-ID: <page@x>\r\n\r\n<p>Hi</p>\r\n--r--\r\n";
    let (out, stripped) = sanitize(raw);
    assert!(!out.contains("jane@example.com"), "{out}");
    assert_eq!(stripped, [(ContentKind::Identifier, 1)]);
}

/// A signed wrapper's location, outside a related part, goes, so the base
/// of the related part it signs stays.
#[test]
fn a_hidden_wrapper_location_leaves_the_signed_base() {
    let raw = "Content-Type: multipart/signed; boundary=s\r\n\
Content-Location: https://example.org/wrapper/\r\n\r\n\
--s\r\nContent-Type: multipart/related; boundary=r\r\n\
Content-Location: https://example.org/mail/\r\n\r\n\
--r\r\nContent-Type: text/html\r\n\r\n<img src=\"logo.png\">\r\n\
--r\r\nContent-Type: image/png\r\nContent-Location: logo.png\r\n\r\nPNG\r\n--r--\r\n\
--s\r\nContent-Type: application/pgp-signature\r\n\r\nc2ln\r\n--s--\r\n";
    let (out, _) = sanitize(raw);
    assert!(!out.contains("wrapper"), "{out}");
    assert!(
        out.contains("Content-Location: https://example.org/mail/\r\n"),
        "{out}"
    );
}

#[test]
fn a_sectioned_start_naming_no_part_is_taken_out_whole() {
    let raw = "Content-Type: multipart/related; boundary=r;\r\n start*0=\"<jane\"; start*1=\"@example.com>\"\r\n\r\n\
--r\r\nContent-Type: text/html\r\nContent-ID: <page@x>\r\n\r\n<p>Hi</p>\r\n--r--\r\n";
    let (out, stripped) = sanitize(raw);
    assert!(
        !out.contains("jane") && !out.contains("example.com"),
        "{out}"
    );
    assert!(
        out.starts_with("Content-Type: multipart/related; boundary=r\r\n"),
        "{out}"
    );
    assert_eq!(stripped, [(ContentKind::Identifier, 1)]);
}

/// A signed resource keeps the `Content-ID` the HTML beside it places it
/// by; one with none takes what it signs.
#[test]
fn a_signed_resource_keeps_the_id_it_is_placed_by() {
    let related = |id: &str| {
        format!(
            "Content-Type: multipart/related; boundary=r\r\n\r\n\
--r\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:logo@x\">\r\n\
--r\r\nContent-Type: multipart/signed; boundary=s\r\n{id}\r\n\
--s\r\nContent-Type: image/png\r\nContent-ID: <inner@x>\r\n\r\nPNG\r\n\
--s\r\nContent-Type: application/pgp-signature\r\n\r\nc2ln\r\n--s--\r\n--r--\r\n"
        )
    };
    let (out, _) = sanitize(&related("Content-ID: <logo@x>\r\n"));
    assert!(out.contains("Content-ID: <logo@x>"), "{out}");
    assert!(!out.contains("<inner@x>"), "{out}");
    let (out, _) = sanitize(&related(""));
    assert!(out.contains("Content-ID: <inner@x>"), "{out}");
}

#[test]
fn a_signed_root_keeps_the_id_its_start_names() {
    let raw = "Content-Type: multipart/related; boundary=r; start=\"<root@x>\"\r\n\r\n\
--r\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\n\r\nPNG\r\n\
--r\r\nContent-Type: multipart/signed; boundary=s\r\nContent-ID: <root@x>\r\n\r\n\
--s\r\nContent-Type: text/html\r\nContent-ID: <inner@x>\r\n\r\n<p>Hi</p>\r\n\
--s\r\nContent-Type: application/pgp-signature\r\n\r\nc2ln\r\n--s--\r\n--r--\r\n";
    let (out, _) = sanitize(raw);
    assert!(out.contains("start=\"<root@x>\""), "{out}");
    assert!(out.contains("Content-ID: <root@x>"), "{out}");
    assert!(!out.contains("<inner@x>"), "{out}");
    assert!(out.contains("<p>Hi</p>"), "{out}");
}

#[test]
fn a_signed_part_is_unwrapped_in_place() {
    let raw = include_str!("../../testdata/eml/signed_part.eml");
    let (out, _) = sanitize(raw);
    assert_eq!(
        out,
        include_str!("../../testdata/eml/signed_part.sanitized.eml")
    );
}

#[test]
fn an_encrypted_message_is_refused() {
    let raw = "Content-Type: application/pkcs7-mime; smime-type=enveloped-data\r\n\r\nMIIB\r\n";
    let err = refused(raw);
    assert_eq!(err.kind(), ErrorKind::CapabilityUnavailable);
}

#[test]
fn check_refuses_what_sanitize_takes_out() {
    let raw = b"Message-ID: <1@x>\r\n\r\nbody\r\n";
    let err = unchecked(raw);
    assert_eq!(err.kind(), ErrorKind::Sanitization);
}

#[test]
fn removing_a_middle_child_keeps_its_siblings() {
    let raw = include_str!("../../testdata/eml/alternative_three.eml");
    let (out, _) = sanitize(raw);
    assert_eq!(
        out,
        include_str!("../../testdata/eml/alternative_three.sanitized.eml")
    );
}

#[test]
fn a_preamble_and_an_epilogue_are_taken_out() {
    let raw = include_str!("../../testdata/eml/preamble_epilogue.eml");
    let (out, stripped) = sanitize(raw);
    assert_eq!(
        out,
        include_str!("../../testdata/eml/preamble_epilogue.sanitized.eml")
    );
    assert_eq!(stripped, [(ContentKind::Undisplayed, 2)]);
    let error = unchecked(raw);
    assert_eq!(error.kind(), ErrorKind::Sanitization);
}

#[test]
fn an_encrypted_alternative_is_refused() {
    let raw = include_bytes!("../../testdata/eml/encrypted_alternative.eml");
    let error = refused(raw);
    assert_eq!(error.kind(), ErrorKind::CapabilityUnavailable);
}

#[test]
fn an_unwrapped_signed_attachment_keeps_its_name() {
    let raw = include_str!("../../testdata/eml/signed_attachment.eml");
    let (out, stripped) = sanitize(raw);
    assert_eq!(
        out,
        include_str!("../../testdata/eml/signed_attachment.sanitized.eml")
    );
    assert_eq!(stripped, [(ContentKind::Signature, 1)]);
}

#[test]
fn an_unwrapped_signed_attachment_keeps_its_name_over_its_child_disposition() {
    let raw = include_str!("../../testdata/eml/signed_attachment_inline.eml");
    let (out, stripped) = sanitize(raw);
    assert_eq!(
        out,
        include_str!("../../testdata/eml/signed_attachment_inline.sanitized.eml")
    );
    assert_eq!(stripped, [(ContentKind::Signature, 1)]);
}

#[test]
fn what_a_signature_wraps_is_sanitized_as_it_is_unwrapped() {
    let raw = include_str!("../../testdata/eml/signed_nested.eml");
    let (out, mut stripped) = sanitize(raw);
    assert_eq!(
        out,
        include_str!("../../testdata/eml/signed_nested.sanitized.eml")
    );
    stripped.sort_by_key(|(content, _)| format!("{content:?}"));
    assert_eq!(
        stripped,
        [
            (ContentKind::Properties, 1),
            (ContentKind::Signature, 1),
            (ContentKind::Undisplayed, 3),
        ]
    );
}

#[test]
fn an_opaque_signature_is_refused_as_signed_not_encrypted() {
    let raw = "Content-Type: application/pkcs7-mime; smime-type=signed-data\r\n\r\nMIIB\r\n";
    let err = refused(raw);
    assert_eq!(err.kind(), ErrorKind::CapabilityUnavailable);
    assert!(err.to_string().contains("signed opaquely"), "{err}");
    assert!(!err.to_string().contains("encrypted"), "{err}");
}

#[test]
fn unwrapping_keeps_the_message_sender_and_subject() {
    let raw = "From: Jane <jane@example.com>\r\nSubject: Outer\r\nContent-Type: multipart/signed; boundary=s\r\n\r\n--s\r\nFrom: Mallory <m@example.org>\r\nSubject: Inner\r\nContent-Type: text/plain\r\n\r\nSigned\r\n--s\r\nContent-Type: application/pgp-signature\r\n\r\nc2ln\r\n--s--\r\n";
    let (out, stripped) = sanitize(raw);
    assert_eq!(
        out,
        "From: Jane <jane@example.com>\r\nSubject: Outer\r\nContent-Type: text/plain\r\n\r\nSigned"
    );
    assert_eq!(
        stripped,
        [(ContentKind::Undisplayed, 2), (ContentKind::Signature, 1)]
    );
}

/// A signed attachment wrapping a signature of its own, its payload's
/// disposition `payload`.
fn nested_signed_attachment(payload: &str) -> String {
    format!(
        "Content-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\nContent-Type: multipart/signed; boundary=s\r\nContent-Disposition: attachment; filename=\"report.txt\"\r\n\r\n--s\r\nContent-Type: multipart/signed; boundary=t\r\nContent-Disposition: inline\r\n\r\n--t\r\nContent-Type: text/plain\r\n{payload}\r\nReport\r\n--t\r\nContent-Type: application/pgp-signature\r\n\r\nc2ln\r\n--t--\r\n--s\r\nContent-Type: application/pgp-signature\r\n\r\nc2ln\r\n--s--\r\n--m--\r\n"
    )
}

#[test]
fn a_nested_signed_attachment_keeps_only_its_own_disposition() {
    let expected = "Content-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\nContent-Disposition: attachment; filename=\"report.txt\"\r\nContent-Type: text/plain\r\n\r\nReport\r\n--m--\r\n";
    for payload in [
        "",
        "Content-Disposition: inline; filename=\"inner.txt\"\r\n",
    ] {
        let (out, stripped) = sanitize(&nested_signed_attachment(payload));
        assert_eq!(out, expected, "payload {payload:?}");
        assert_eq!(stripped, [(ContentKind::Signature, 2)]);
    }
}

/// A field the outer signature has and only what it signs twice over
/// supplies is written once, the innermost's.
#[test]
fn a_doubly_signed_part_keeps_one_content_id() {
    let raw = "Content-Type: multipart/mixed; boundary=m\r\n\r\n--m\r\nContent-Type: multipart/signed; boundary=s\r\nContent-ID: <outer@x>\r\n\r\n--s\r\nContent-Type: multipart/signed; boundary=t\r\n\r\n--t\r\nContent-Type: text/plain\r\nContent-ID: <inner@x>\r\n\r\nReport\r\n--t\r\nContent-Type: application/pgp-signature\r\n\r\nc2ln\r\n--t--\r\n--s\r\nContent-Type: application/pgp-signature\r\n\r\nc2ln\r\n--s--\r\n--m--\r\n";
    let (out, _) = sanitize(raw);
    assert_eq!(out.matches("Content-ID").count(), 1, "{out}");
    assert!(out.contains("<inner@x>"), "{out}");
}

#[test]
fn a_location_stays_only_where_a_related_part_is_placed_by_it() {
    let related = "Content-Type: multipart/related; boundary=r\r\n\r\n--r\r\nContent-Type: text/html\r\n\r\n<img src=\"logo.png\">\r\n--r\r\nContent-Type: image/png\r\nContent-Location: logo.png\r\n\r\nPNG\r\n--r--\r\n";
    let (out, stripped) = sanitize(related);
    assert_eq!(out, related);
    assert!(stripped.is_empty());

    let mixed = related.replace("multipart/related", "multipart/mixed");
    let (out, stripped) = sanitize(&mixed);
    assert!(!out.contains("Content-Location"));
    assert_eq!(stripped, [(ContentKind::Link, 1)]);

    // The related multipart's own location is the base the rest resolve
    // against.
    let based = related.replace(
        "multipart/related; boundary=r\r\n",
        "multipart/related; boundary=r\r\nContent-Location: https://example.org/mail/\r\n",
    );
    let (out, stripped) = sanitize(&based);
    assert_eq!(out, based);
    assert!(stripped.is_empty());
}

#[test]
fn a_signed_parts_kept_metadata_dropped_in_unwrapping_is_recorded() {
    let raw = "Content-Type: multipart/signed; boundary=s\r\n\r\n--s\r\nOrganization: Acme\r\nContent-Type: text/plain\r\n\r\nSigned\r\n--s\r\nContent-Type: application/pgp-signature\r\n\r\nc2ln\r\n--s--\r\n";
    let policy = HiddenContentPolicy::scanning(ContentKind::METADATA);
    let (out, mut stripped) = sanitize_under(raw, policy);
    assert!(!out.contains("Acme"));
    stripped.sort_by_key(|(content, _)| format!("{content:?}"));
    assert_eq!(
        stripped,
        [(ContentKind::Properties, 1), (ContentKind::Signature, 1)]
    );
}

#[test]
fn an_attached_multipart_is_no_rendition() {
    let raw = "Content-Type: multipart/alternative; boundary=a\r\n\r\n\
--a\r\nContent-Type: text/html\r\n\r\n<p>Hi</p>\r\n\
--a\r\nContent-Type: multipart/mixed; boundary=m\r\nContent-Disposition: attachment\r\n\r\n\
--m\r\nContent-Type: text/html\r\n\r\n<p>Report</p>\r\n--m--\r\n\
--a--\r\n";
    let (out, _) = sanitize(raw);
    assert!(out.contains("<p>Hi</p>"), "{out}");
    assert!(!out.contains("Report"), "{out}");
}

/// A `start` naming no part is taken out, and the related part is read
/// rooted at its first part before and after, so what is kept passes the
/// check.
#[test]
fn a_rendition_with_a_start_naming_no_part_is_rooted_at_its_first() {
    let raw = "Content-Type: multipart/alternative; boundary=a\r\n\r\n\
--a\r\nContent-Type: text/plain\r\n\r\nHi\r\n\
--a\r\nContent-Type: multipart/related; boundary=r; start=\"<gone@x>\"\r\n\r\n\
--r\r\nContent-Type: text/html\r\n\r\n<p>Hi</p>\r\n--r--\r\n\
--a--\r\n";
    let (out, _) = sanitize(raw);
    assert!(!out.contains("gone@x"), "{out}");
    assert!(!out.contains("text/plain"), "{out}");
    assert!(out.contains("<p>Hi</p>"), "{out}");
}

/// An untyped part signed in a digest is text, as its place in the
/// signature says, not the message its place in the digest would.
#[test]
fn an_untyped_signed_part_keeps_its_type_in_a_digest() {
    let raw = "Content-Type: multipart/digest; boundary=d\r\n\r\n\
--d\r\nContent-Type: multipart/signed; boundary=s\r\n\r\n\
--s\r\n\r\nplain words\r\n\
--s\r\nContent-Type: application/pgp-signature\r\n\r\nc2ln\r\n--s--\r\n--d--\r\n";
    let (out, _) = sanitize(raw);
    assert!(
        out.contains("--d\r\nContent-Type: text/plain\r\n\r\nplain words"),
        "{out}"
    );
    let outline = Outline::read(out.as_bytes()).unwrap();
    assert_eq!(outline.root.children()[0].mime_type, "text/plain");
}

/// A related part's `type` names the root as it is once unwrapped.
#[test]
fn a_signed_roots_type_is_what_it_signs() {
    let raw = "Content-Type: multipart/related; boundary=r; type=\"multipart/signed\"\r\n\r\n\
--r\r\nContent-Type: multipart/signed; boundary=s\r\n\r\n\
--s\r\nContent-Type: text/html\r\n\r\n<p>Hi</p>\r\n\
--s\r\nContent-Type: application/pgp-signature\r\n\r\nc2ln\r\n--s--\r\n\
--r--\r\n";
    let (out, _) = sanitize(raw);
    assert!(
        out.starts_with("Content-Type: multipart/related; boundary=r; type=\"text/html\"\r\n"),
        "{out}"
    );
    // One already naming it is left as written.
    let (out, _) = sanitize(&raw.replace("\"multipart/signed\"", "text/html"));
    assert!(out.contains("; type=text/html\r\n"), "{out}");
}

/// A signed resource stays where the HTML beside it places it: by its own
/// location, or else by the one of what it signs.
#[test]
fn a_signed_resource_keeps_its_location() {
    let related = |outer: &str| {
        format!(
            "Content-Type: multipart/related; boundary=r\r\n\r\n\
--r\r\nContent-Type: text/html\r\n\r\n<img src=\"logo.png\">\r\n\
--r\r\nContent-Type: multipart/signed; boundary=s\r\n{outer}\r\n\
--s\r\nContent-Type: image/png\r\nContent-Location: inner.png\r\n\r\nPNG\r\n\
--s\r\nContent-Type: application/pgp-signature\r\n\r\nc2ln\r\n--s--\r\n\
--r--\r\n"
        )
    };
    let (out, _) = sanitize(&related("Content-Location: logo.png\r\n"));
    assert!(out.contains("Content-Location: logo.png\r\n"), "{out}");
    assert!(!out.contains("inner.png"), "{out}");
    let (out, _) = sanitize(&related(""));
    assert!(out.contains("Content-Location: inner.png\r\n"), "{out}");
}

/// The root of a related rendition is shown whatever its disposition says.
#[test]
fn a_related_roots_disposition_is_not_read() {
    let raw = "Content-Type: multipart/alternative; boundary=a\r\n\r\n\
--a\r\nContent-Type: text/html\r\n\r\n<p>First</p>\r\n\
--a\r\nContent-Type: multipart/related; boundary=r\r\n\r\n\
--r\r\nContent-Type: text/html\r\nContent-Disposition: attachment\r\n\r\n<p>Last</p>\r\n--r--\r\n\
--a--\r\n";
    let (out, _) = sanitize(raw);
    assert!(out.contains("<p>Last</p>"), "{out}");
    assert!(!out.contains("<p>First</p>"), "{out}");
    // An attached related part is no rendition.
    let attached = raw.replace(
        "multipart/related; boundary=r\r\n",
        "multipart/related; boundary=r\r\nContent-Disposition: attachment\r\n",
    );
    let (out, _) = sanitize(&attached);
    assert!(out.contains("<p>First</p>"), "{out}");
}

#[test]
fn a_signed_related_roots_disposition_is_not_read() {
    let raw = "Content-Type: multipart/alternative; boundary=a\r\n\r\n\
--a\r\nContent-Type: text/html\r\n\r\n<p>First</p>\r\n\
--a\r\nContent-Type: multipart/related; boundary=r\r\n\r\n\
--r\r\nContent-Type: multipart/signed; boundary=s\r\n\r\n\
--s\r\nContent-Type: text/html\r\nContent-Disposition: attachment\r\n\r\n<p>Last</p>\r\n\
--s\r\nContent-Type: application/pkcs7-signature\r\n\r\nsig\r\n--s--\r\n\
--r\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\n\r\npng\r\n--r--\r\n\
--a--\r\n";
    let (out, _) = sanitize(raw);
    assert!(out.contains("<p>Last</p>"), "{out}");
    assert!(out.contains("<logo@x>"), "{out}");
    assert!(!out.contains("<p>First</p>"), "{out}");
}

/// An encoded forward with more parts than are read is not passed over
/// unread: what it holds is not known to be readable.
#[test]
fn an_encoded_forward_past_the_part_limit_is_refused() {
    let mut forward = String::from("Content-Type: multipart/mixed; boundary=f\r\n\r\n");
    for _ in 0..10_000 {
        forward.push_str("--f\r\nContent-Type: text/plain\r\n\r\nx\r\n");
    }
    forward.push_str("--f--\r\n");
    let encoded = encoding::base64(forward.as_bytes(), LineEnding::Crlf);
    let raw = format!(
        "Content-Type: multipart/alternative; boundary=a\r\n\r\n\
--a\r\nContent-Type: message/rfc822\r\nContent-Transfer-Encoding: base64\r\n\r\n\
{}\r\n\
--a\r\nContent-Type: text/html\r\n\r\n<p>Hi</p>\r\n--a--\r\n",
        String::from_utf8(encoded).unwrap()
    );
    assert_eq!(refused(raw).kind(), ErrorKind::ResourceLimit);
}
