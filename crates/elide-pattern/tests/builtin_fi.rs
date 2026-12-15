//! End-to-end: shipped patterns + dictionaries against the FI-jurisdiction
//! fixtures (`testdata/inputs/fi/<domain>.txt`).

mod test_util;

use elide_core::assert_label_present;
use elide_core::entity::builtins;
use test_util::scan;

#[tokio::test]
async fn builtin_identity() {
    let (text, entities) = scan(include_str!("../testdata/inputs/fi/identity.txt")).await;
    assert_match!(
        &text,
        &entities,
        builtins::GOVERNMENT_ID.to_ref(),
        "010170-123F",
    );
    assert_label_present!(entities, builtins::GOVERNMENT_ID.to_ref());
}
