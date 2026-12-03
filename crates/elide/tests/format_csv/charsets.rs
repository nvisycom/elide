//! A CSV opening with a byte-order mark: the mark is not read into its first
//! header, and is written back.

use elide::Result;

use crate::support::fixture::Fixture;

const BOM: Fixture = Fixture {
    path: concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/testdata/csv/charset_bom.csv"
    ),
    source: include_bytes!("../testdata/csv/charset_bom.csv"),
    extension: "csv",
};

#[tokio::test]
async fn a_byte_order_mark_is_kept_out_of_the_header_and_written_back() -> Result<()> {
    let outcome = BOM.run_tabular().await?;
    let out = outcome.redacted_text();
    assert!(out.starts_with("\u{feff}name,email\n"), "{out:?}");
    assert!(!out[3..].contains('\u{feff}'), "{out:?}");
    assert!(!out.contains("jane.doe@example.com"), "{out}");
    assert!(outcome.charsets.is_empty(), "UTF-8 is not recorded");
    Ok(())
}
