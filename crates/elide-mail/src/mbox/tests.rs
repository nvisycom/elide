use elide_codec::content::Charset;
use elide_core::content::HiddenContentPolicy;

use super::*;

const MBOX: &str = include_str!("../../testdata/mbox/two_messages.mbox");

fn read(raw: &str, keep: bool) -> (MboxDocument, Vec<Blob>) {
    MboxDocument::read(raw.as_bytes(), keep).unwrap()
}

fn encoded(doc: &MboxDocument, blobs: &[Blob], removed: &[LocalId]) -> String {
    let context = EncodeContext {
        blobs,
        removed,
        charset: Charset::utf8(),
    };
    String::from_utf8(doc.encode(context).unwrap().as_bytes().to_vec()).unwrap()
}

/// `doc` with its envelope senders, in order, now reading as `senders`.
fn with_senders(doc: &mut MboxDocument, senders: &[&str]) {
    let mut items = doc.envelopes.items().to_vec();
    for (item, sender) in items.iter_mut().zip(senders) {
        item.value = (*sender).to_owned();
    }
    doc.envelopes = ExtractStream::new(FORMAT_ID, items, EnvelopeAddresser);
}

#[test]
fn each_message_is_an_eml_blob_unquoted() {
    let (_, blobs) = read(MBOX, true);
    let ids: Vec<_> = blobs.iter().map(|blob| blob.id.as_str()).collect();
    assert_eq!(ids, ["message-1.eml", "message-2.eml"]);
    assert_eq!(blobs[0].hint, "eml");
    assert_eq!(
        blobs[0].content.to_bytes(),
        "Subject: one\n\nFrom the start\n>From quoted twice\n"
    );
    assert_eq!(blobs[1].content.to_bytes(), "Subject: two\n\nbody two\n");
}

#[test]
fn a_kept_mailbox_is_written_back_unchanged() {
    let (doc, blobs) = read(MBOX, true);
    assert_eq!(encoded(&doc, &blobs, &[]), MBOX);
}

#[test]
fn envelopes_are_neutral_unless_metadata_is_kept() {
    let (doc, blobs) = read(MBOX, false);
    let out = encoded(&doc, &blobs, &[]);
    assert_eq!(out.matches(NEUTRAL).count(), 2);
    assert!(!out.contains("jane@example.com"));
    assert!(out.contains("\n>From the start\n>>From quoted twice\n"));
}

#[test]
fn a_redacted_sender_is_written_into_its_separator() {
    let (mut doc, blobs) = read(MBOX, true);
    with_senders(&mut doc, &["[EMAIL ADDRESS]", "user2@example.org"]);
    let out = encoded(&doc, &blobs, &[]);
    assert!(out.starts_with("From EMAIL.ADDRESS@redacted.invalid Sat Jan  3 01:05:34 1996\n"));
    assert!(out.contains("\nFrom user2@example.org Sun Jan  4 02:00:00 1996\n"));
}

#[test]
fn a_changed_message_is_quoted_again() {
    let (doc, mut blobs) = read(MBOX, true);
    blobs[1].content = ContentData::from(&b"Subject: two\n\nFrom me"[..]);
    let out = encoded(&doc, &blobs, &[]);
    assert!(out.ends_with("Subject: two\n\n>From me"));
}

#[test]
fn a_changed_last_message_reads_back_as_supplied() {
    let (doc, mut blobs) = read(MBOX, true);
    blobs[1].content = ContentData::from(&b"Subject: x\n\nchanged"[..]);
    let out = encoded(&doc, &blobs, &[]);
    let (_, back) = read(&out, true);
    assert_eq!(back[1].content.to_bytes(), "Subject: x\n\nchanged");
}

#[test]
fn a_changed_earlier_message_still_ends_its_line() {
    let (doc, mut blobs) = read(MBOX, true);
    blobs[0].content = ContentData::from(&b"Subject: x\n\nchanged"[..]);
    let out = encoded(&doc, &blobs, &[]);
    assert!(out.contains("\n\nchanged\n"));
    let (_, back) = read(&out, true);
    assert_eq!(back.len(), 2);
}

#[test]
fn a_removed_message_is_left_out() {
    let (doc, blobs) = read(MBOX, true);
    let out = encoded(&doc, &blobs, &[LocalId::new("message-1.eml")]);
    assert!(out.starts_with("From bob@example.com"));
}

#[test]
fn content_before_the_first_separator_is_refused() {
    assert!(MboxDocument::read(b"Subject: x\n\nFrom a b\n", true).is_err());
    assert!(MboxDocument::read(b"Subject: x\n\nbody\n", true).is_err());
}

#[test]
fn a_mailbox_with_every_message_removed_reads_back_empty() {
    let (doc, blobs) = read(MBOX, true);
    let removed = [LocalId::new("message-1.eml"), LocalId::new("message-2.eml")];
    let out = encoded(&doc, &blobs, &removed);
    assert_eq!(out, "");
    let (doc, blobs) = read(&out, true);
    assert!(doc.messages.is_empty());
    assert!(blobs.is_empty());
    assert_eq!(encoded(&doc, &blobs, &[]), "");
    let (doc, _) = read("\n\n", false);
    assert!(doc.messages.is_empty());
}

#[tokio::test]
async fn the_loader_records_stripped_envelopes() {
    let document = format()
        .decode(
            ContentData::from_text(MBOX),
            &HiddenContentPolicy::default(),
        )
        .await
        .unwrap();
    let stripped: Vec<_> = document
        .stripped()
        .iter()
        .map(|entry| (entry.kind, entry.count))
        .collect();
    assert_eq!(stripped, [(ContentKind::Transport, 2)]);
    let policy = HiddenContentPolicy::scanning(ContentKind::METADATA);
    let document = format()
        .decode(ContentData::from_text(MBOX), &policy)
        .await
        .unwrap();
    assert!(document.stripped().is_empty());
}

/// A sender is one word of its line: an address holding space (a quoted
/// local part) would spill into the date, so its stand-in is written.
#[test]
fn a_sender_holding_space_is_written_as_a_stand_in() {
    let (mut doc, blobs) = read(MBOX, true);
    with_senders(&mut doc, &["\"Jane Doe\"@example.com"]);
    let out = encoded(&doc, &blobs, &[]);
    assert!(
        out.starts_with("From Jane.Doe@example.com Sat Jan  3 01:05:34 1996\n"),
        "{out}"
    );
}

#[test]
fn a_redacted_sender_replaces_only_itself() {
    let (mut doc, blobs) = read(include_str!("../../testdata/mbox/short_sender.mbox"), true);
    with_senders(&mut doc, &["user2@example.org"]);
    let out = encoded(&doc, &blobs, &[]);
    assert!(
        out.starts_with("From user2@example.org Sat Jan  3 01:05:34 1996\n"),
        "{out}"
    );
}

#[test]
fn a_message_of_headers_alone_keeps_its_blank_line() {
    const RAW: &str = include_str!("../../testdata/mbox/headers_only.mbox");
    let (doc, blobs) = read(RAW, true);
    assert_eq!(blobs[0].content.to_bytes(), "Subject: empty\n\n");
    assert_eq!(encoded(&doc, &blobs, &[]), RAW);
}

#[test]
fn the_space_before_the_first_separator_is_kept() {
    const RAW: &str = include_str!("../../testdata/mbox/leading_blank.mbox");
    let (doc, blobs) = read(RAW, true);
    assert_eq!(encoded(&doc, &blobs, &[]), RAW);
}

#[test]
fn an_unterminated_last_message_ends_as_read() {
    const RAW: &str = include_str!("../../testdata/mbox/unterminated.mbox");
    let (doc, blobs) = read(RAW, true);
    assert_eq!(encoded(&doc, &blobs, &[]), RAW);
    // A message rewritten without a last line break, with another after it,
    // ends its line so the next separator opens one.
    let (doc, mut blobs) = read(RAW, true);
    blobs[0].content = blobs[1].content.clone();
    let out = encoded(&doc, &blobs, &[]);
    assert!(out.contains("\nbody\n\nFrom bob@example.com"), "{out}");
}

/// A changed message reads back as it was written, however it ends.
#[test]
fn a_changed_message_reads_back_as_written() {
    for (raw, replacement) in [
        ("From a d\nSubject: x\n\nbody\n", "Subject: x\n\nbody\n\n"),
        (
            "From a d\r\nSubject: x\r\n\r\nbody\r\n\r\nFrom b d\r\nSubject: y\r\n\r\ntwo\r\n",
            "Subject: x\n\nbody\n",
        ),
        (
            "From a d\nSubject: x\n\nbody\nFrom b d\nSubject: y\n\ntwo\n",
            "Subject: x\n\nbody\n\n",
        ),
    ] {
        let (doc, mut blobs) = read(raw, true);
        blobs[0].content = ContentData::from_text(replacement);
        let out = encoded(&doc, &blobs, &[]);
        let (_, again) = read(&out, true);
        assert_eq!(again[0].content.to_bytes(), replacement, "{out:?}");
        assert_eq!(again.len(), blobs.len(), "{out:?}");
    }
}
