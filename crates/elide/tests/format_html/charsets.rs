//! HTML in the charset its `<meta>` declares: read in it, redacted, and
//! written back in it, so the declaration stays true.

use elide::Result;
use elide::codec::CharsetSource;

use crate::support::fixture::Fixture;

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
