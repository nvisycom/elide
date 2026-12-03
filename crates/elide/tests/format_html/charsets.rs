//! HTML in the charset its `<meta>` declares: read in it, redacted, and
//! written back in it, so the declaration stays true.

use elide::codec::{CharsetSource, FormatRegistry};
use elide::modality::text::Text;
use elide::redaction::HiddenContentPolicy;
use elide::{PartId, Result};

use crate::support::fixture::Fixture;
use crate::support::orchestrator::{TestOrchestrator, build_anonymizer, default_text_analyzer};

const SHIFT_JIS: Fixture = Fixture {
    path: concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/testdata/html/charset_shift_jis.html"
    ),
    source: include_bytes!("../testdata/html/charset_shift_jis.html"),
    extension: "html",
};

const DROPPED_META: Fixture = Fixture {
    path: concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/testdata/html/charset_dropped_meta.html"
    ),
    source: include_bytes!("../testdata/html/charset_dropped_meta.html"),
    extension: "html",
};

/// Whether `haystack` holds `needle`.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[tokio::test]
async fn html_is_written_back_in_the_charset_its_meta_declares() -> Result<()> {
    let outcome = SHIFT_JIS.run().await?;
    let out = &outcome.redacted;
    assert!(!contains(out, b"taro.yamada@example.com"));
    assert!(contains(out, b"<meta charset=\"Shift_JIS\">"));
    // `です` in Shift_JIS.
    assert!(contains(out, b"\x82\xC5\x82\xB7"), "{out:?}");

    // A finding addresses the bytes as they came, each character before it
    // two of them.
    let email = b"taro.yamada@example.com";
    let at = SHIFT_JIS
        .source
        .windows(email.len())
        .position(|window| window == email)
        .expect("in the source");
    let refs: Vec<_> = outcome
        .entities
        .iter()
        .flat_map(|entity| entity.location().source_refs())
        .map(|source| source.range.clone())
        .collect();
    assert!(refs.contains(&(at..at + email.len())), "{refs:?}");

    let [charset] = outcome.charsets.as_slice() else {
        panic!("one charset recorded: {:?}", outcome.charsets);
    };
    assert_eq!(charset.charset, "Shift_JIS");
    assert_eq!(charset.source, CharsetSource::Document);
    Ok(())
}

#[tokio::test]
async fn a_declaration_left_once_the_one_read_by_is_taken_out_names_the_charset() -> Result<()> {
    let outcome = DROPPED_META.run().await?;
    let out = &outcome.redacted;
    assert!(!contains(out, b"Jane Roe"), "{out:?}");
    assert!(!contains(out, b"gbk"), "{out:?}");
    assert!(contains(out, b"<meta charset=\"windows-1252\">"), "{out:?}");
    // `Zo\u{eb}` in windows-1252.
    assert!(contains(out, b"Zo\xEB"), "{out:?}");
    Ok(())
}

/// A finding past what the sanitizer took out, in a charset that reads a
/// byte as two, addresses the bytes as they came.
#[tokio::test]
async fn a_finding_after_a_stripped_element_addresses_the_source_bytes() -> Result<()> {
    let source: &[u8] = b"<html><head><meta charset=\"windows-1252\"></head><body>\
<script>track()</script><p>Zo\xEB writes to taro.yamada@example.com</p></body></html>";
    let registry = FormatRegistry::with_builtin();
    let mut document = registry
        .decode(source, "html", HiddenContentPolicy::default())
        .await?;
    let report = TestOrchestrator::bare()
        .with_registry(registry)
        .with_text(default_text_analyzer()?, build_anonymizer::<Text>())
        .build()
        .analyze(&mut document)
        .await?
        .report;
    let email = b"taro.yamada@example.com";
    let at = source
        .windows(email.len())
        .position(|window| window == email)
        .expect("in the source");
    let refs: Vec<_> = report
        .parts()
        .get::<Text>(&PartId::root())?
        .entities()
        .iter()
        .flat_map(|entity| entity.location().source_refs())
        .map(|source| source.range.clone())
        .collect();
    assert!(refs.contains(&(at..at + email.len())), "{refs:?}");
    Ok(())
}
