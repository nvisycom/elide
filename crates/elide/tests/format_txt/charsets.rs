//! Plain text in a charset other than UTF-8: read in it, redacted, and
//! written back in it, the report recording how the charset was found.

use elide::codec::{CharsetSource, FormatRegistry};
use elide::entity::builtins;
use elide::modality::text::{SourceRef, Text, TextLocation};
use elide::redaction::HiddenContentPolicy;
use elide::{PartId, Result};
use elide_core::assert_label_present;

use crate::support::fixture::Fixture;
use crate::support::orchestrator::{TestOrchestrator, build_anonymizer, default_text_analyzer};
use crate::support::review::included;

const LATIN1: Fixture = Fixture {
    path: concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/testdata/txt/charset_latin1.txt"
    ),
    source: include_bytes!("../testdata/txt/charset_latin1.txt"),
    extension: "txt",
};

const UTF16: Fixture = Fixture {
    path: concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/testdata/txt/charset_utf16.txt"
    ),
    source: include_bytes!("../testdata/txt/charset_utf16.txt"),
    extension: "txt",
};

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[tokio::test]
async fn an_undeclared_legacy_text_is_read_on_a_guess_and_written_back_in_it() -> Result<()> {
    let outcome = LATIN1.run().await?;
    assert_label_present!(outcome.entities, builtins::EMAIL_ADDRESS.to_ref());
    let out = &outcome.redacted;
    assert!(!contains(out, b"joerg.mueller@example.com"));
    assert!(contains(out, b"Gr\xFC\xDFe und sch\xF6ne Woche"), "{out:?}");
    assert!(
        str::from_utf8(out).is_err(),
        "the text stays in its charset"
    );

    let [charset] = outcome.charsets.as_slice() else {
        panic!("one charset recorded: {:?}", outcome.charsets);
    };
    assert_eq!(charset.charset, "windows-1252");
    assert_eq!(charset.source, CharsetSource::Guessed);
    Ok(())
}

#[tokio::test]
async fn a_utf16_text_keeps_its_byte_order_mark() -> Result<()> {
    let outcome = UTF16.run().await?;
    let out = &outcome.redacted;
    assert!(out.starts_with(b"\xFF\xFE"));
    let units: Vec<u16> = out[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    let text = String::from_utf16(&units).expect("UTF-16");
    assert!(!text.contains("zoe.martin@example.com"), "{text}");

    let [charset] = outcome.charsets.as_slice() else {
        panic!("one charset recorded: {:?}", outcome.charsets);
    };
    assert_eq!(charset.charset, "UTF-16LE");
    assert_eq!(charset.source, CharsetSource::ByteOrderMark);
    Ok(())
}

/// A reviewer's mark names the bytes as they came: in UTF-16, two a
/// character, after the byte-order mark.
#[tokio::test]
async fn a_mark_addresses_the_utf16_bytes() -> Result<()> {
    let email: Vec<u8> = "zoe.martin@example.com"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let at = UTF16
        .source
        .windows(email.len())
        .position(|window| *window == email[..])
        .expect("in the source");
    let registry = FormatRegistry::with_builtin();
    let mut document = registry
        .decode(UTF16.source, "txt", HiddenContentPolicy::default())
        .await?;
    let mark = TextLocation::marked_source(SourceRef::new(at..at + email.len()));
    let report = included(&document, builtins::EMAIL_ADDRESS.to_ref(), mark);
    let applied = TestOrchestrator::bare()
        .with_registry(registry.clone())
        .with_text(default_text_analyzer()?, build_anonymizer::<Text>())
        .build()
        .anonymize_with(&mut document, report)
        .await?;
    let entities = applied.parts().get::<Text>(&PartId::root())?.entities();
    assert!(entities[0].is_redacted());

    let out = document.encode()?;
    let units: Vec<u16> = out.as_bytes()[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    let text = String::from_utf16(&units).expect("UTF-16");
    assert!(!text.contains("zoe.martin@example.com"), "{text}");
    assert!(
        text.contains("Notes for Zo\u{eb} Mart\u{ed}n.\nEmail "),
        "{text}"
    );
    assert!(
        text.ends_with(" today.\n") || text.ends_with(" today."),
        "{text}"
    );
    Ok(())
}
