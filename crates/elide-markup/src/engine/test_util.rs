//! What the markup tests share: a test dialect, and documents read.
//!
//! [`TestDialect`] tests the engine apart from either dialect's rebuild; the
//! rest rebuild and read a document, and say what its streams hold.

use std::collections::HashSet;
use std::time::Duration;

use elide_codec::content::{Charset, ContentData};
use elide_codec::extract::ExtractStream;
use elide_codec::{Document, Format, FormatId, Stream, StrippedContent, TypedStream};
use elide_core::Result;
use elide_core::content::{ContentKind, EffectiveContentPolicy, HiddenContentPolicy};
use elide_core::modality::text::{Text, TextLocation, TextReplacement};
use elide_core::modality::{Chunk, ChunkReader, DataWriter};
use elide_core::redaction::Redactions;

use super::address::{MarkupAddresser, MarkupSpan};
use super::document::splice;
use super::items::items;
use super::markup::Markup;
use super::output::{Mode, Output};
use super::reading::Reading;
use super::{Dialect, Rules};
use crate::references::CharacterReferences;

/// How long a test of linear time may take.
///
/// The bound catches a quadratic blowup, not a slow run: at the sizes these
/// tests use, a linear rebuild takes seconds even unoptimized on a busy runner,
/// and a quadratic one takes many minutes.
pub(crate) const LINEAR_TIME: Duration = Duration::from_secs(60);

/// A dialect that copies its text as it is, recording its elements, their
/// double-quoted attributes, its comments, and the text between: the engine
/// tested apart from any dialect's rebuild. Anything else in `<…>` is markup it
/// reads nothing of.
pub(crate) struct TestDialect;

impl Dialect for TestDialect {
    const CONTENT_TYPES: &'static [&'static str] = &[];
    const EXTENSIONS: &'static [&'static str] = &[];
    const FORMAT_ID: FormatId = FormatId::new("elide.test.markup");
    const READING: Reading = Reading {
        inline: false,
        blocks: &[],
        bounds: &[],
        line_break: None,
        surfaces: &[ContentKind::Comment],
    };
    const REFERENCES: CharacterReferences = CharacterReferences::Xml;

    fn declaration(_: &[u8]) -> Option<super::charset::Declaration> {
        None
    }

    fn write(text: &str, _: Rules<'_>, mode: Mode) -> Result<Output> {
        let mut out = Output::new(mode, text.len());
        out.copy(text, 0..text.len());
        let mut at = 0;
        while let Some(open) = text[at..].find('<').map(|open| at + open) {
            if at < open {
                out.mark(Markup::Text {
                    range: at..open,
                    kind: None,
                });
            }
            at = match text[open..].strip_prefix("<!--") {
                Some(body) => {
                    let close = open + 4 + body.find("-->").expect("a closed comment");
                    out.mark(Markup::Comment {
                        inner: open + 4..close,
                        unit: open..close + 3,
                    });
                    close + 3
                }
                None => {
                    let end = open + text[open..].find('>').expect("a closed tag") + 1;
                    mark_tag(&mut out, text, open..end);
                    end
                }
            };
        }
        if at < text.len() {
            out.mark(Markup::Text {
                range: at..text.len(),
                kind: None,
            });
        }
        Ok(out)
    }
}

/// Record the tag at `tag` of `text`: a start tag with its attributes, or an
/// end tag.
fn mark_tag(out: &mut Output, text: &str, tag: std::ops::Range<usize>) {
    let written = &text[tag.clone()];
    if written.starts_with("</") {
        out.mark(Markup::Close);
        return;
    }
    if !written[1..].starts_with(|c: char| c.is_ascii_alphabetic()) {
        return;
    }
    let name_end = written[1..]
        .find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
        .map_or(written.len(), |len| 1 + len);
    out.mark(Markup::Open {
        name: written[1..name_end].to_owned(),
        tag: tag.clone(),
        void: written.ends_with("/>"),
    });
    let mut at = tag.start + name_end;
    while let Some(equals) = text[at..tag.end].find("=\"").map(|i| at + i) {
        let name = at + text[at..equals].len() - text[at..equals].trim_start().len()..equals;
        let value = equals + 2..equals + 2 + text[equals + 2..].find('"').expect("a closed value");
        at = value.end + 1;
        out.mark(Markup::Attribute {
            name,
            value,
            kind: None,
        });
    }
}

/// The default policy, for a format that reads every kind.
pub(crate) fn strip() -> EffectiveContentPolicy {
    HiddenContentPolicy::default().resolve(|_| true)
}

/// The default policy, but keeping content of `kinds`, for a format that
/// reads every kind.
pub(crate) fn keeping(kinds: impl IntoIterator<Item = ContentKind>) -> EffectiveContentPolicy {
    HiddenContentPolicy::scanning(kinds).resolve(|_| true)
}

/// `raw` rebuilt as `D` under `policy`, written in UTF-8.
pub(crate) fn rebuild<D: Dialect>(raw: &str, policy: &EffectiveContentPolicy) -> Result<Output> {
    D::rebuild(raw, utf8(policy))
}

/// Check that `raw` is what a `D` rebuild under `policy` writes, in UTF-8.
pub(crate) fn check<D: Dialect>(raw: &str, policy: &EffectiveContentPolicy) -> Result<()> {
    D::check(raw, utf8(policy))
}

/// The rules of writing in UTF-8 under `policy`.
fn utf8(policy: &EffectiveContentPolicy) -> Rules<'static> {
    Rules {
        policy: *policy,
        charset: Charset::utf8(),
    }
}

/// `raw` rebuilt as `D` under `policy`, checked to be a fixed point.
pub(crate) fn rebuilt<D: Dialect>(raw: &str, policy: &EffectiveContentPolicy) -> String {
    let out = rebuild::<D>(raw, policy).expect(raw).text;
    if let Err(error) = check::<D>(&out, policy) {
        panic!("rebuild of {raw:?} is not a fixed point: {out:?}: {error}");
    }
    out
}

/// What `stripped` records, as `(kind, count)` in order.
pub(crate) fn stripped(stripped: &StrippedContent) -> Vec<(ContentKind, usize)> {
    stripped
        .iter()
        .map(|entry| (entry.kind, entry.count))
        .collect()
}

/// The text of each chunk `reader` yields.
pub(crate) fn values(reader: &impl ChunkReader<Text>) -> Vec<String> {
    let chunks = reader.chunks().unwrap();
    chunks
        .into_iter()
        .map(|chunk| chunk.data.as_str().to_owned())
        .collect()
}

/// The first chunk `reader` yields whose text satisfies `pred`.
pub(crate) fn chunk_where(
    reader: &impl ChunkReader<Text>,
    pred: impl Fn(&str) -> bool,
) -> Chunk<Text> {
    let chunks = reader.chunks().unwrap();
    chunks
        .into_iter()
        .find(|chunk| pred(chunk.data.as_str()))
        .expect("chunk")
}

/// The text of each hint of `chunk`.
pub(crate) fn hint_texts(chunk: &Chunk<Text>) -> Vec<String> {
    chunk
        .hints
        .iter()
        .map(|hint| hint.data.as_str().to_owned())
        .collect()
}

/// Where `needle` reads in `chunk`, in the stream's coordinates.
pub(crate) fn inline_at(chunk: &Chunk<Text>, needle: &str) -> TextLocation {
    let start = chunk.location.range().unwrap().start + chunk.data.as_str().find(needle).unwrap();
    TextLocation::inline(start..start + needle.len())
}

/// Write `replacement` over `needle` where `stream` reads it: the whole chunk
/// reading it, if one does, else where it reads in the first chunk holding it.
pub(crate) async fn replace(
    stream: &mut (impl ChunkReader<Text> + DataWriter<Text>),
    needle: &str,
    replacement: TextReplacement,
) {
    let chunks = stream.chunks().unwrap();
    let location = match chunks.iter().find(|chunk| chunk.data.as_str() == needle) {
        Some(chunk) => chunk.location.clone(),
        None => inline_at(&chunk_where(stream, |text| text.contains(needle)), needle),
    };
    stream
        .write_at(Redactions::from([(location, replacement)]))
        .await
        .unwrap();
}

/// Remove the whole chunk of `stream` reading `text`.
pub(crate) async fn remove(stream: &mut (impl ChunkReader<Text> + DataWriter<Text>), text: &str) {
    replace(stream, text, TextReplacement::Removed).await;
}

/// `raw` decoded by `format` under `policy`.
pub(crate) async fn load_with(format: &Format, raw: &str, policy: HiddenContentPolicy) -> Document {
    format
        .decode(ContentData::from_text(raw), &policy)
        .await
        .expect("markup decode succeeds")
}

/// `raw` decoded by `format` under the default policy, but keeping content of
/// `kind`.
pub(crate) async fn load_keeping(format: &Format, raw: &str, kind: ContentKind) -> Document {
    load_with(format, raw, HiddenContentPolicy::scanning([kind])).await
}

/// The body stream of a decoded markup document.
pub(crate) fn body(doc: &mut Document) -> TypedStream<'_, Text> {
    doc.stream_mut::<Text>("body").expect("a text body")
}

/// `doc` encoded, as text.
pub(crate) fn encoded(doc: &Document) -> String {
    doc.encode().unwrap().decode().unwrap()
}

/// Assert that the body chunks of `doc` read and are, when not the body, as
/// `want` says, in order.
#[track_caller]
pub(crate) fn assert_kinds(doc: &mut Document, want: &[(&str, Option<ContentKind>)]) {
    let chunks = body(doc).chunks().unwrap();
    let got: Vec<_> = chunks
        .iter()
        .map(|chunk| (chunk.data.as_str(), chunk.kind))
        .collect();
    assert_eq!(got, want);
}

/// The kinds of `format`'s surfaces that `raw`, decoded keeping each, shows
/// a segment of, in the order `format` declares them.
pub(crate) async fn surfaced(format: &Format, raw: &str) -> Vec<ContentKind> {
    let declared = format.surfaces();
    let hidden = declared.iter().copied().filter(|kind| !kind.is_visible());
    let policy = HiddenContentPolicy::scanning(hidden);
    let mut doc = load_with(format, raw, policy).await;
    let mut seen = HashSet::new();
    for id in ["body", "properties"] {
        if let Some(stream) = doc.stream_mut::<Text>(id) {
            let kind = stream.kind();
            let chunks = stream.chunks().unwrap();
            seen.extend(chunks.iter().map(|chunk| chunk.kind.unwrap_or(kind)));
        }
    }
    declared
        .iter()
        .copied()
        .filter(|kind| seen.contains(kind))
        .collect()
}

/// A markup body stream over its raw source, rebuilt keeping comments and
/// spliced back the way the engine's [`Document`] does.
///
/// [`Document`]: super::document::Document
pub(crate) struct Doc {
    stream: ExtractStream<MarkupSpan>,
    raw: String,
}

impl Doc {
    /// `raw` as `D` reads it.
    pub(crate) fn new<D: Dialect>(raw: &str) -> Self {
        let policy = keeping([ContentKind::Comment]);
        let rebuilt = rebuild::<D>(raw, &policy).expect("markup decode succeeds");
        let items = items::<D>(&rebuilt.text, rebuilt.markup);
        Self {
            stream: ExtractStream::new(D::FORMAT_ID, items.body, MarkupAddresser),
            raw: rebuilt.text,
        }
    }

    /// The document as its stream now writes it.
    pub(crate) fn encoded(&self) -> String {
        splice(&self.raw, self.stream.items(), Charset::utf8()).unwrap()
    }

    /// `local`, in `chunk`'s coordinates, in the source's.
    pub(crate) fn lift(&self, chunk: &Chunk<Text>, local: TextLocation) -> Option<TextLocation> {
        self.stream.lift(chunk, local)
    }
}

impl ChunkReader<Text> for Doc {
    fn chunks(&self) -> Result<Vec<Chunk<Text>>> {
        Stream::chunks(&self.stream)
    }
}

impl DataWriter<Text> for Doc {
    fn write_at(
        &mut self,
        redactions: Redactions<Text>,
    ) -> impl Future<Output = Result<()>> + Send {
        self.stream.write_at(redactions)
    }
}
