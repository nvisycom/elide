//! A message body in a multi-byte charset: handed to the text format in it,
//! redacted, and written back in it under its own `Content-Type`.

use elide::Result;
use elide::codec::CharsetSource;
use elide::entity::builtins;
use elide_core::assert_label_present;

use crate::support::fixture::Fixture;

const ISO_2022_JP: Fixture = Fixture {
    path: concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/testdata/eml/charset_iso2022jp.eml"
    ),
    source: include_bytes!("../testdata/eml/charset_iso2022jp.eml"),
    extension: "eml",
};

#[tokio::test]
async fn a_body_is_redacted_and_written_back_in_its_charset() -> Result<()> {
    let outcome = ISO_2022_JP.run().await?;
    // The address is read as ASCII between the Japanese runs.
    assert_label_present!(outcome.entities, builtins::EMAIL_ADDRESS.to_ref());
    let out = outcome.redacted_text();
    assert!(!out.contains("taro.yamada@example.com"), "{out}");
    assert!(
        out.contains("Content-Type: text/plain; charset=iso-2022-jp\r\n"),
        "{out}"
    );
    assert!(out.contains("Content-Transfer-Encoding: 7bit\r\n"), "{out}");
    // `です。` in ISO-2022-JP.
    assert!(out.contains("\x1b$B$G$9!#\x1b(B"), "{out:?}");

    let [charset] = outcome.charsets.as_slice() else {
        panic!("one charset recorded: {:?}", outcome.charsets);
    };
    assert_eq!(charset.part.segments().collect::<Vec<_>>(), ["part-1.txt"]);
    assert_eq!(charset.charset, "ISO-2022-JP");
    assert_eq!(charset.source, CharsetSource::ContentType);
    Ok(())
}
