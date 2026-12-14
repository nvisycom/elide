//! [`Document`]: a decoded markup document, and the [`Loader`] that reads one.
//!
//! Re-serialisation writes back only the stretch of each item's value a
//! redaction changed, escaped for where it lands, leaving everything outside
//! the redacted stretches of the rebuilt document byte-identical. An item
//! standing for a whole unit (a comment, a field of the document's properties)
//! that a redaction empties takes the unit with it. Splices apply in one pass,
//! so an earlier edit's length delta never shifts a later span.

use std::marker::PhantomData;
use std::ops::Range;

use elide_codec::content::{Charset, ContentData};
use elide_codec::extract::{self, ExtractStream, ReadFrom, Splice};
use elide_codec::{Decoded, DocumentLoader, EncodeContext, LocalId, Native, StreamMut};
use elide_core::Result;
use elide_core::content::{ContentClass, EffectiveContentPolicy};
use elide_core::modality::text::Text;

use super::address::{MarkupAddresser, MarkupItem, MarkupSpan};
use super::items::{MarkupItems, items};
use super::markup::Markup;
use super::{Dialect, Rules, charset};

/// The id of a markup document's body stream.
const BODY_ID: &str = "body";

/// The id of a markup document's property stream.
const PROPERTIES_ID: &str = "properties";

/// A decoded markup document: its body [`ExtractStream`] and the stream of its
/// properties over the retained raw source, re-serialised by splicing each item
/// back at its source span, then checked to be what a rebuild under the policy
/// the decode applied writes.
pub(super) struct Document<D> {
    /// The body items.
    body: ExtractStream<MarkupSpan>,
    /// The fields of the document's properties, each a segment named by its
    /// field, when it has any.
    properties: Option<ExtractStream<MarkupSpan>>,
    /// The retained (rebuilt) raw document.
    raw: String,
    /// The policy the decode applied, which the output is checked under.
    policy: EffectiveContentPolicy,
    /// The charset the document is read and written in.
    charset: Charset,
    dialect: PhantomData<fn() -> D>,
}

impl<D: Dialect> Native for Document<D> {
    fn streams(&mut self) -> Vec<(LocalId, StreamMut<'_>)> {
        let mut streams = vec![(
            LocalId::new(BODY_ID),
            StreamMut::new::<Text, _>(&mut self.body),
        )];
        if let Some(properties) = &mut self.properties {
            streams.push((
                LocalId::new(PROPERTIES_ID),
                StreamMut::new::<Text, _>(properties),
            ));
        }
        streams
    }

    fn encode(&self, context: EncodeContext<'_>) -> Result<ContentData> {
        let properties = self.properties.iter().flat_map(|stream| stream.items());
        let items = self.body.items().iter().chain(properties);
        let out = splice(&self.raw, items, context.charset)?;
        Ok(ContentData::new(out.into_bytes().into()))
    }

    fn validate(&self, output: &ContentData) -> Result<()> {
        let rules = Rules {
            policy: self.policy,
            charset: &self.charset,
        };
        D::check(&output.decode()?, rules)
    }
}

/// The loader of the markup format of dialect `D`. The XML and HTML formats are
/// each one.
pub(super) struct Loader<D>(PhantomData<fn() -> D>);

impl<D> Loader<D> {
    /// The loader of `D` documents.
    pub(super) fn new() -> Self {
        Self(PhantomData)
    }
}

impl<D: Dialect> DocumentLoader for Loader<D> {
    /// Decode `content` as a markup document: read in its charset, rebuilt from
    /// its dialect's allowlist under `policy`, its surviving charset
    /// declaration made to name the charset it is read in, then parsed into its
    /// body items and the fields of its properties over the rebuilt source,
    /// which the output is checked against on encode, and written back in the
    /// same charset, a character it lacks as a character reference.
    async fn decode(
        &self,
        content: ContentData,
        policy: EffectiveContentPolicy,
    ) -> Result<Decoded> {
        let declared = D::prescan(content.as_bytes()).map(|declaration| declaration.label);
        let (text, charset) = Charset::read(&content, declared.as_deref())?;
        let rules = Rules {
            policy,
            charset: &charset,
        };
        let mut rebuilt = D::rebuild(&text, rules)?;
        drop(text);
        // The text items are read from maps onto the rebuilt text, that onto
        // the text as read, and that onto the bytes.
        let mut offsets = charset
            .offsets(content.as_bytes())
            .compose(&rebuilt.offsets());
        let mut markup = rebuilt.markup;
        if let Some(renamed) = charset::reconcile(&mut rebuilt.text, &charset, D::declaration) {
            offsets = offsets.compose(&renamed.map);
            for range in markup.iter_mut().flat_map(Markup::ranges_mut) {
                *range = renamed.shift(range.clone());
            }
        }
        let MarkupItems { body, properties } = items::<D>(&rebuilt.text, markup);
        let stream = |items, offsets| {
            ExtractStream::new(D::FORMAT_ID, items, ReadFrom::new(MarkupAddresser, offsets))
        };
        let properties = (!properties.is_empty())
            .then(|| stream(properties, offsets.clone()).with_class(ContentClass::Properties));
        let native = Document::<D> {
            body: stream(body, offsets),
            properties,
            raw: rebuilt.text,
            policy,
            charset: charset.clone(),
            dialect: PhantomData,
        };
        Ok(Decoded::new(native, Vec::new())
            .with_stripped(rebuilt.stripped)
            .with_charset(charset))
    }
}

/// A unit an emptied item takes with it: where its removal lands in the output,
/// and the writes of the items inside it, set aside in case it stays.
struct Removal {
    at: usize,
    unit: Range<usize>,
    inside: Vec<Splice>,
}

/// Write each item's current value back into `raw`, returning the rebuilt
/// string: only the stretch of each item a redaction changed, escaped for where
/// it lands in `charset`, and the whole unit an emptied item stands for, with
/// every other item inside it. A unit whose removal would join what is left
/// around it into markup (a character reference, a tag, XML's `]]>`), as the
/// other removals and rewrites leave it, is kept, its value emptied.
///
/// Item spans are disjoint stretches of this same `raw`, but for those inside a
/// unit.
pub(super) fn splice<'i>(
    raw: &str,
    items: impl IntoIterator<Item = &'i MarkupItem>,
    charset: &Charset,
) -> Result<String> {
    // Each write with the span of the item it writes.
    let mut writes = Vec::new();
    let mut units = Vec::new();
    for item in items {
        let span = &item.address;
        if let Some(write) = span.write_back(&item.value, charset)? {
            writes.push((span.range.clone(), write));
        }
        units.extend(span.removal(&item.value).cloned());
    }
    writes.sort_by_key(|(range, _)| range.start);
    units.sort_by_key(|unit| unit.start);
    // One walk in source order: each unit removed, the writes inside it set
    // aside, and where it lands found from how much the splices before it
    // grew or shrank the text.
    let mut writes = writes.into_iter().peekable();
    let mut splices = Vec::with_capacity(writes.len() + units.len());
    let mut removals = Vec::with_capacity(units.len());
    let mut at = 0;
    let mut copied = 0;
    for unit in units {
        while let Some((_, write)) = writes.next_if(|(range, _)| range.start < unit.start) {
            at += write.raw.start - copied + write.text.len();
            copied = write.raw.end;
            splices.push(write);
        }
        let inside = std::iter::from_fn(|| {
            writes
                .next_if(|(range, _)| range.end <= unit.end)
                .map(|(_, write)| write)
        })
        .collect();
        at += unit.start - copied;
        copied = unit.end;
        splices.push(Splice::new(unit.clone(), ""));
        removals.push(Removal { at, unit, inside });
    }
    splices.extend(writes.map(|(_, write)| write));
    let out = extract::splice(raw, splices)?;
    let kept = joining(&out, removals);
    if kept.is_empty() {
        return Ok(out);
    }
    // A unit kept goes back where it landed, the items inside it written back.
    // It starts with `<` and ends with `>`, which join nothing around them, so
    // no other removal changes its verdict.
    let mut joined = String::with_capacity(out.len());
    let mut copied = 0;
    for Removal { at, unit, inside } in kept {
        joined.push_str(&out[copied..at]);
        let inside = inside
            .into_iter()
            .map(|write| {
                Splice::new(
                    write.raw.start - unit.start..write.raw.end - unit.start,
                    write.text,
                )
            })
            .collect();
        joined.push_str(&extract::splice(&raw[unit], inside)?);
        copied = at;
    }
    joined.push_str(&out[copied..]);
    Ok(joined)
}

/// Those of `removals`, in order, whose removal joins what `out` holds around
/// where it lands into markup: a character reference, a tag, or XML's `]]>`.
fn joining(out: &str, removals: Vec<Removal>) -> Vec<Removal> {
    let bytes = out.as_bytes();
    let continues = |b: u8| b.is_ascii_alphanumeric() || b == b'#';
    // Where the run of ASCII letters, digits, and `#` ending at `scanned`
    // starts, read once across every landing.
    let (mut run, mut scanned) = (0, 0);
    removals
        .into_iter()
        .filter(|removal| {
            let at = removal.at;
            if let Some(stop) = bytes[scanned..at].iter().rposition(|&b| !continues(b)) {
                run = scanned + stop + 1;
            }
            scanned = at;
            let (before, after) = out.split_at(at);
            let reference = out[..run].ends_with('&')
                && after.starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '#' | ';'));
            reference
                || before.ends_with('<')
                || (before.ends_with("]]") && after.starts_with('>'))
                || (before.ends_with(']') && after.starts_with("]>"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use elide_core::modality::text::{Text, TextReplacement};
    use elide_core::modality::{ChunkReader, DataWriter};
    use elide_core::redaction::Redactions;

    use crate::engine::test_util::{Doc, TestDialect};

    /// Many comments removed, landing in one run of letters a removal could
    /// join into a reference, are written back in linear time.
    #[tokio::test]
    async fn encode_after_many_removals_stays_linear() {
        let n = 20_000;
        let raw = format!("<r>{}</r>", "a<!--c-->".repeat(n));
        let mut doc = Doc::new::<TestDialect>(&raw);
        let redactions: Redactions<Text> = doc
            .chunks()
            .unwrap()
            .into_iter()
            .filter(|chunk| chunk.data.as_str() == "c")
            .map(|chunk| (chunk.location, TextReplacement::Removed))
            .collect();
        assert_eq!(redactions.len(), n);
        let started = std::time::Instant::now();
        doc.write_at(redactions).await.unwrap();
        let out = doc.encoded();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(out, format!("<r>{}</r>", "a".repeat(n)));
    }

    #[test]
    fn an_unchanged_document_is_written_back_verbatim() {
        let raw = "<?xml version=\"1.0\"?>\n<root attr=\"x\">\n  <name>Alice</name>\n  <!-- note -->\n</root>\n";
        assert_eq!(Doc::new::<TestDialect>(raw).encoded(), raw);
    }
}
