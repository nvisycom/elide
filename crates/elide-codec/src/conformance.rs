//! The checks every format's tests run against its own documents.
//!
//! They sit behind the `conformance` feature. A format chooses its segments'
//! ids ([`Chunk::id`]), and a review addresses a segment by its id across runs,
//! so the ids must name the same segments every time: [`segment_ids`] checks
//! that a document's ids are unique within each stream, the same when the same
//! bytes are decoded again, and the same when the document is encoded
//! unchanged and decoded once more.
//!
//! Only streams of a segmented modality ([`Modality::SEGMENTED`]) name their
//! segments, so only theirs are checked; a document embedded in another is
//! checked by its own format's tests.
//!
//! [`Modality::SEGMENTED`]: elide_core::modality::Modality::SEGMENTED
//! [`Chunk::id`]: elide_core::modality::Chunk::id

use std::collections::BTreeMap;

use elide_core::content::HiddenContentPolicy;
use elide_core::modality::repeated_id;
use elide_core::{Error, Result};
use hipstr::HipStr;

use crate::content::ContentData;
use crate::{Document, Format};

/// The segment ids of each stream that names its segments, by the stream's
/// local id.
type Ids = BTreeMap<String, Vec<HipStr<'static>>>;

/// Check `format`'s segment ids on `content` decoded under `policy`.
///
/// The ids must be unique in each stream, and the same after a second decode
/// and after an encode with no redaction decoded again.
///
/// # Errors
///
/// [`Integrity`](elide_core::ErrorKind::Integrity) naming the first stream
/// whose ids break a rule, or the error a decode or an encode returns.
pub async fn segment_ids(
    format: &Format,
    content: ContentData,
    policy: &HiddenContentPolicy,
) -> Result<()> {
    let mut first = format.decode(content.clone(), policy).await?;
    let read = ids(&mut first)?;
    let again = ids(&mut format.decode(content, policy).await?)?;
    if again != read {
        return Err(Error::integrity(format!(
            "a second decode names its segments otherwise: {read:?} then {again:?}"
        )));
    }
    let encoded = first.encode()?;
    let written = ids(&mut format.decode(encoded, policy).await?)?;
    if written != read {
        return Err(Error::integrity(format!(
            "an unchanged encode names its segments otherwise: {read:?} then {written:?}"
        )));
    }
    Ok(())
}

/// The segment ids of each stream of `document`, checked unique.
fn ids(document: &mut Document) -> Result<Ids> {
    let mut all = Ids::new();
    for (local, stream) in document.streams_mut() {
        let ids = stream.segment_ids()?;
        if ids.is_empty() {
            continue;
        }
        if let Some(twice) = repeated_id(ids.iter().map(HipStr::as_str)) {
            return Err(Error::integrity(format!(
                "stream `{local}` names two segments `{twice}`"
            )));
        }
        all.insert(local.to_string(), ids);
    }
    Ok(all)
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use crate::mocks::{encode_mock, mock_format};

    #[tokio::test]
    async fn a_document_with_no_named_segments_conforms() {
        let content = ContentData::from(encode_mock("body text", &[]));
        segment_ids(&mock_format(), content, &HiddenContentPolicy::default())
            .await
            .unwrap();
    }
}
