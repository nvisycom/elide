//! Helpers the format tests share.

use elide_codec::content::ContentData;
use elide_codec::{Document, Format, Stripped};
use elide_core::Result;
use elide_core::content::{ContentClass, HiddenContentPolicy};
use elide_core::entity::LabelRef;
use elide_core::modality::text::{Text, TextReplacement};
use elide_core::modality::{ChunkReader as _, DataWriter as _};
use elide_core::redaction::Redactions;

/// A tag segment: its id, label, and text.
pub(super) type Segment = (String, Option<LabelRef>, String);

/// The policy that keeps properties.
pub(super) fn keep() -> HiddenContentPolicy {
    HiddenContentPolicy::scanning([ContentClass::Properties])
}

/// Decode `bytes` as `format` under `policy`.
pub(super) async fn decode(
    format: &Format,
    bytes: impl Into<ContentData>,
    policy: &HiddenContentPolicy,
) -> Result<Document> {
    format.decode(bytes.into(), policy).await
}

/// The WAV `bytes` with the RIFF `chunk` appended.
#[cfg(feature = "wav")]
pub(super) fn with_chunk(bytes: &[u8], chunk: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    out.extend_from_slice(chunk);
    let riff_size = u32::try_from(out.len() - 8).unwrap();
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    out
}

/// Whether `haystack` holds `needle`.
pub(super) fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// The class and count of each item `doc` stripped at decode.
pub(super) fn stripped(doc: &Document) -> Vec<(ContentClass, usize)> {
    doc.stripped()
        .iter()
        .map(|Stripped { class, count, .. }| (class, count))
        .collect()
}

/// The id, label, and text of each segment of `doc`'s tags stream, and
/// the stream's class; `None` when it has none.
pub(super) fn tags(doc: &mut Document) -> Option<(ContentClass, Vec<Segment>)> {
    let stream = doc.stream_mut::<Text>("tags")?;
    let segments = stream
        .chunks()
        .unwrap()
        .into_iter()
        .map(|chunk| {
            let id = chunk.id.expect("a tag has an id").to_string();
            (id, chunk.label, chunk.data.as_str().to_owned())
        })
        .collect();
    Some((stream.class(), segments))
}

/// Redact the whole tag segment `id` of `doc` with `replacement`.
pub(super) async fn redact_tag(doc: &mut Document, id: &str, replacement: TextReplacement) {
    let mut stream = doc.stream_mut::<Text>("tags").expect("a tags stream");
    let chunk = stream
        .chunks()
        .unwrap()
        .into_iter()
        .find(|chunk| chunk.id.as_deref() == Some(id))
        .expect("the tag");
    stream
        .write_at(Redactions::from([(chunk.location, replacement)]))
        .await
        .unwrap();
}

/// Redact, with `replacement`, every tag segment of `doc` whose text holds
/// `needle`, returning how many there were.
#[cfg(feature = "mp3")]
pub(super) async fn redact_tags_holding(
    doc: &mut Document,
    needle: &str,
    replacement: TextReplacement,
) -> usize {
    let mut stream = doc.stream_mut::<Text>("tags").expect("a tags stream");
    let batch: Vec<_> = stream
        .chunks()
        .unwrap()
        .into_iter()
        .filter(|chunk| chunk.data.as_str().contains(needle))
        .map(|chunk| (chunk.location, replacement.clone()))
        .collect();
    let count = batch.len();
    stream.write_at(Redactions::from_iter(batch)).await.unwrap();
    count
}

#[test]
fn every_format_surfaces_properties() {
    let formats = [
        #[cfg(feature = "wav")]
        super::wav_format(),
        #[cfg(feature = "mp3")]
        super::mp3_format(),
    ];
    for format in formats {
        assert_eq!(
            format.surfaces(),
            [ContentClass::Body, ContentClass::Properties]
        );
    }
}
