//! What the markup tests share: the streams a document reads as, and what
//! they hold.

use std::collections::HashSet;

use elide_codec::content::ContentData;
use elide_codec::extract::ExtractStream;
use elide_codec::{Document, Format, FormatId, Stream, TypedStream};
use elide_core::content::{ContentClass, HiddenContentPolicy};
use elide_core::modality::text::{Text, TextReplacement};
use elide_core::modality::{Chunk, ChunkReader, DataWriter};
use elide_core::redaction::Redactions;

use super::address::{MarkupAddresser, MarkupSpan};
use super::config::MarkupConfig;
use super::parser::build_items;

/// The [`FormatId`] a test stream is under.
pub(crate) const TEST_FORMAT: FormatId = FormatId::new("elide.test.markup");

/// The body stream of `raw` read by `config`.
pub(crate) fn stream(raw: &str, config: MarkupConfig) -> ExtractStream<MarkupSpan> {
    let items = build_items(raw, config, &[]).expect("markup decode succeeds");
    ExtractStream::new(TEST_FORMAT, items.body, MarkupAddresser)
}

/// The text of each chunk `stream` yields.
pub(crate) fn values(stream: &ExtractStream<MarkupSpan>) -> Vec<String> {
    stream
        .chunks()
        .unwrap()
        .into_iter()
        .map(|chunk| chunk.data.as_str().to_owned())
        .collect()
}

/// The text of each hint of `chunk`.
pub(crate) fn hint_texts(chunk: &Chunk<Text>) -> Vec<String> {
    chunk
        .hints
        .iter()
        .map(|hint| hint.data.as_str().to_owned())
        .collect()
}

/// `raw` decoded by `format` under `policy`.
pub(crate) async fn load_with(format: &Format, raw: &str, policy: HiddenContentPolicy) -> Document {
    format
        .decode(ContentData::from_text(raw), &policy)
        .await
        .expect("markup decode succeeds")
}

/// `raw` decoded by `format` under the default policy, but keeping content of
/// `class`.
pub(crate) async fn load_keeping(format: &Format, raw: &str, class: ContentClass) -> Document {
    load_with(format, raw, HiddenContentPolicy::scanning([class])).await
}

/// The body stream of a decoded markup document.
pub(crate) fn body(doc: &mut Document) -> TypedStream<'_, Text> {
    doc.stream_mut::<Text>("body").expect("a text body")
}

/// `doc` encoded, as text.
pub(crate) fn encoded(doc: &Document) -> String {
    doc.encode().unwrap().decode().unwrap()
}

/// What `doc`'s decode stripped, as `(class, count)` in order.
pub(crate) fn stripped(doc: &Document) -> Vec<(ContentClass, usize)> {
    doc.stripped()
        .iter()
        .map(|entry| (entry.class, entry.count))
        .collect()
}

/// Assert that the body chunks of `doc` read and are, when not the body, as
/// `want` says, in order.
#[cfg(feature = "html")]
#[track_caller]
pub(crate) fn assert_classes(doc: &mut Document, want: &[(&str, Option<ContentClass>)]) {
    let chunks = body(doc).chunks().unwrap();
    let got: Vec<_> = chunks
        .iter()
        .map(|chunk| (chunk.data.as_str(), chunk.class))
        .collect();
    assert_eq!(got, want);
}

/// Remove the whole chunk of `stream` reading `text`.
pub(crate) async fn remove(mut stream: TypedStream<'_, Text>, text: &str) {
    let chunk = stream
        .chunks()
        .unwrap()
        .into_iter()
        .find(|chunk| chunk.data.as_str() == text)
        .expect("chunk");
    stream
        .write_at(Redactions::from([(
            chunk.location,
            TextReplacement::Removed,
        )]))
        .await
        .unwrap();
}

/// The classes of `format`'s surfaces that `raw`, decoded keeping each, shows
/// a segment of, in the order `format` declares them.
pub(crate) async fn surfaced(format: &Format, raw: &str) -> Vec<ContentClass> {
    let declared = format.surfaces();
    let hidden = declared.iter().copied().filter(|class| !class.is_visible());
    let policy = HiddenContentPolicy::scanning(hidden);
    let mut doc = load_with(format, raw, policy).await;
    let mut seen = HashSet::new();
    for id in ["body", "properties"] {
        if let Some(stream) = doc.stream_mut::<Text>(id) {
            let class = stream.class();
            let chunks = stream.chunks().unwrap();
            seen.extend(chunks.iter().map(|chunk| chunk.class.unwrap_or(class)));
        }
    }
    declared
        .iter()
        .copied()
        .filter(|class| seen.contains(class))
        .collect()
}
