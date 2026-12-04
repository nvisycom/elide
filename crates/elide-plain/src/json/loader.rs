//! JSON loader: decode the source bytes, strip the terminal control sequences
//! its strings carry, and lex the rest into a [`JsonHandler`], which keeps the
//! formatting (indentation, key order, whitespace) verbatim.

use elide_codec::content::ContentData;
use elide_codec::{Document, DocumentLoader};
use elide_core::Result;
use elide_core::redaction::HiddenContentPolicy;

use super::JsonHandler;
use super::handler::FORMAT_ID;
use crate::loaded::{Loaded, ReadText};

/// Loader for JSON files. Produces one leaf [`Document`] per input.
#[derive(Debug)]
pub(crate) struct JsonLoader;

impl JsonLoader {
    /// The handler over `content`, each key and string value without the
    /// terminal control sequences it decodes to ([`control`](crate::control)),
    /// and each mapped back onto the bytes it was read from.
    pub(crate) fn load(&self, content: ContentData) -> Result<Loaded<JsonHandler>> {
        let read = ReadText::of(&content)?;
        let stripped = JsonHandler::parse(read.text, read.offsets)?.strip_controls()?;
        Ok(Loaded::new(stripped.kept, stripped.removed, read.charset))
    }
}

impl DocumentLoader for JsonLoader {
    /// Terminal control sequences are always stripped: they are undisplayed
    /// content, which no policy chooses for.
    async fn decode(&self, content: ContentData, _policy: HiddenContentPolicy) -> Result<Document> {
        Ok(self.load(content)?.into_document(FORMAT_ID))
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use elide_codec::{Encode, EncodeContext, Stream};
    use elide_core::modality::text::{SourceRef, TextLocation, TextReplacement};
    use elide_core::modality::{DataReader, DataWriter};
    use elide_core::redaction::{HiddenContent, Redactions};
    use elide_core::{Component, ErrorKind};

    use super::*;

    /// Where the item reading as `value` reads `needle`, lifted to the
    /// document.
    fn lift(doc: &JsonHandler, value: &str, needle: &str) -> TextLocation {
        let chunk = doc
            .chunks()
            .unwrap()
            .into_iter()
            .find(|chunk| chunk.data.as_str() == value)
            .expect("an item reads as the value");
        let at = value.find(needle).expect("the value holds the needle");
        doc.lift(&chunk, TextLocation::inline(at..at + needle.len()))
            .expect("lifts")
    }

    /// `doc` with what `location` addresses replaced by `replacement`.
    async fn replace(doc: &mut JsonHandler, location: TextLocation, replacement: &str) {
        doc.write_at(Redactions::from([(
            location,
            TextReplacement::replaced(replacement),
        )]))
        .await
        .unwrap();
    }

    #[test]
    fn load_valid_json() -> Result<()> {
        let Loaded {
            handler: doc,
            stripped,
            ..
        } = JsonLoader.load(ContentData::from_text(r#"{"a":1}"#))?;
        assert_eq!(doc.id().name, "elide.text.json");
        assert!(stripped.is_empty());
        Ok(())
    }

    #[test]
    fn load_rejects_malformed_json() {
        let err = JsonLoader
            .load(ContentData::from_text(r#"{"a":}"#))
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MalformedInput);
    }

    /// A control sequence a string decodes to goes, written escaped or raw,
    /// in a value or a key; the rest of the source stays as written.
    #[test]
    fn terminal_control_sequences_are_stripped() -> Result<()> {
        let src =
            "{\n  \"na\\u001b[mme\": \"Ja\\u001b[mne \\u00e9\",\n  \"n\": 1, \"t\": \"x\u{7f}\"\n}";
        let Loaded {
            handler: doc,
            stripped,
            charset,
        } = JsonLoader.load(ContentData::from_text(src))?;
        assert_eq!(
            doc.encode(EncodeContext::leaf(&charset))?.decode()?,
            "{\n  \"name\": \"Jane \\u00e9\",\n  \"n\": 1, \"t\": \"x\"\n}"
        );
        let stripped: Vec<_> = stripped
            .iter()
            .map(|entry| (entry.content, entry.count))
            .collect();
        assert_eq!(stripped, [(HiddenContent::Undisplayed, 3)]);
        Ok(())
    }

    /// A string a sequence is stripped from keeps the rest as written, each
    /// escape spelled as it was.
    #[test]
    fn a_stripped_string_keeps_its_escapes() -> Result<()> {
        let content = ContentData::from_text(r#"{"a": "\u001b[m\uD83D\uDE00"}"#)
            .with_content_type("application/json; charset=windows-1252");
        let loaded = JsonLoader.load(content)?;
        let out = loaded
            .handler
            .encode(EncodeContext::leaf(&loaded.charset))?;
        assert_eq!(out.as_bytes(), br#"{"a": "\uD83D\uDE00"}"#);
        Ok(())
    }

    /// A reference to text beside a stripped sequence finds it: only the
    /// sequence's bytes went.
    #[tokio::test]
    async fn text_beside_a_stripped_sequence_is_addressed() -> Result<()> {
        let src = r#"{"a": "\u001b[msecret"}"#;
        let at = src.find("secret").unwrap();
        let doc = JsonLoader.load(ContentData::from_text(src))?.handler;
        let lifted = lift(&doc, "secret", "secret");
        assert_eq!(lifted.source_refs(), [SourceRef::new(at..at + 6)]);
        let mark = TextLocation::marked_source(SourceRef::new(at + 2..at + 6));
        assert_eq!(doc.read_at(&doc.resolve(mark)?).await?.as_str(), "cret");
        Ok(())
    }

    /// A finding lifts onto the bytes as they came, and a reference into
    /// them finds it: past what the charset reads as more than a byte, and a
    /// string its control sequences were cut from.
    #[tokio::test]
    async fn a_value_addresses_the_source_bytes() -> Result<()> {
        let bytes: &'static [u8] = b"{\"a\": \"\\u001b[m\xE9\", \"b\": \"jos\xE9@x.org\"}";
        let at = bytes.windows(3).position(|w| w == b"jos").unwrap();
        let raw = at..at + 10;
        let content = ContentData::new(Bytes::from_static(bytes))
            .with_content_type("application/json; charset=windows-1252");
        let doc = JsonLoader.load(content)?.handler;
        let lifted = lift(&doc, "jos\u{e9}@x.org", "jos\u{e9}@x.org");
        assert_eq!(lifted.source_refs(), [SourceRef::new(raw.clone())]);
        let resolved = doc.resolve(TextLocation::marked_source(SourceRef::new(raw)))?;
        assert_eq!(doc.read_at(&resolved).await?.as_str(), "jos\u{e9}@x.org");
        // The one byte `é` was read from is all of it.
        let e = TextLocation::marked_source(SourceRef::new(at + 3..at + 4));
        assert_eq!(doc.read_at(&doc.resolve(e)?).await?.as_str(), "\u{e9}");
        Ok(())
    }

    /// A cover's mark the charset lacks is drawn as `#`, not escaped.
    #[tokio::test]
    async fn a_cover_is_drawn_in_a_charset_without_its_mark() -> Result<()> {
        let content = ContentData::from_text(r#"{"a": "Jane"}"#)
            .with_content_type("application/json; charset=windows-1252");
        let mut loaded = JsonLoader.load(content)?;
        let jane = lift(&loaded.handler, "Jane", "Jane");
        replace(&mut loaded.handler, jane, "\u{2588}\u{2588}").await;
        let out = loaded
            .handler
            .encode(EncodeContext::leaf(&loaded.charset))?;
        assert_eq!(out.as_bytes(), b"{\"a\": \"##\"}");

        // A mark the source spelled as an escape stays one, redacted beside
        // or not.
        let content = ContentData::from_text(r#"{"a": "\u2588 Jane", "\u2588": 1}"#)
            .with_content_type("application/json; charset=windows-1252");
        let mut loaded = JsonLoader.load(content)?;
        let out = loaded
            .handler
            .encode(EncodeContext::leaf(&loaded.charset))?;
        assert_eq!(out.as_bytes(), br#"{"a": "\u2588 Jane", "\u2588": 1}"#);
        let jane = lift(&loaded.handler, "\u{2588} Jane", "Jane");
        replace(&mut loaded.handler, jane, "\u{2588}").await;
        let out = loaded
            .handler
            .encode(EncodeContext::leaf(&loaded.charset))?;
        assert_eq!(out.as_bytes(), br#"{"a": "\u2588 #", "\u2588": 1}"#);
        Ok(())
    }
}
