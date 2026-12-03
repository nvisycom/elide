//! JSON loader: decode the source bytes, strip the terminal control sequences
//! its strings carry, and lex the rest into a [`JsonHandler`], which keeps the
//! formatting (indentation, key order, whitespace) verbatim.

use elide_codec::content::{Charset, ContentData};
use elide_codec::{Document, DocumentLoader};
use elide_core::Result;
use elide_core::redaction::HiddenContentPolicy;

use super::JsonHandler;
use super::handler::FORMAT_ID;
use crate::control::Stripped;
use crate::loaded::Loaded;

/// Loader for JSON files. Produces one leaf [`Document`] per input.
#[derive(Debug)]
pub(crate) struct JsonLoader;

impl JsonLoader {
    /// The handler over `content`, each key and string value without the
    /// terminal control sequences it decodes to ([`control`](crate::control)),
    /// and each mapped back onto the bytes it was read from.
    pub(crate) fn load(&self, content: ContentData) -> Result<Loaded<JsonHandler>> {
        let (text, charset) = Charset::read(&content, None)?;
        let offsets = charset.offsets(content.as_bytes());
        let Stripped { kept, removed } =
            JsonHandler::parse(text, offsets)?.strip_controls(&charset)?;
        Ok(Loaded::new(kept, removed, charset))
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
    use elide_core::modality::DataReader;
    use elide_core::modality::text::{SourceRef, TextLocation};
    use elide_core::redaction::HiddenContent;
    use elide_core::{Component, ErrorKind};

    use super::*;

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
            "{\n  \"name\": \"Jane \u{e9}\",\n  \"n\": 1, \"t\": \"x\"\n}"
        );
        let stripped: Vec<_> = stripped
            .iter()
            .map(|entry| (entry.content, entry.count))
            .collect();
        assert_eq!(stripped, [(HiddenContent::Undisplayed, 3)]);
        Ok(())
    }

    /// A string written again after a stripped sequence is escaped for the
    /// charset the source is in, so a character it lacks stays escaped.
    #[test]
    fn a_stripped_string_is_escaped_for_its_charset() -> Result<()> {
        let content = ContentData::from_text(r#"{"a": "\u001b[m\uD83D\uDE00"}"#)
            .with_content_type("application/json; charset=windows-1252");
        let Loaded {
            handler: doc,
            charset,
            ..
        } = JsonLoader.load(content)?;
        let out = doc.encode(EncodeContext::leaf(&charset))?;
        assert_eq!(out.as_bytes(), br#"{"a": "\uD83D\uDE00"}"#);
        Ok(())
    }

    /// A finding lifts onto the bytes as they came, and a reference into
    /// them finds it: past what the charset reads as more than a byte, and a
    /// string written again without its control sequences.
    #[tokio::test]
    async fn a_value_addresses_the_source_bytes() -> Result<()> {
        let bytes: &'static [u8] = b"{\"a\": \"\\u001b[m\xE9\", \"b\": \"jos\xE9@x.org\"}";
        let at = bytes.windows(3).position(|w| w == b"jos").unwrap();
        let raw = at..at + 10;
        let content = ContentData::new(Bytes::from_static(bytes))
            .with_content_type("application/json; charset=windows-1252");
        let doc = JsonLoader.load(content)?.handler;
        let chunk = doc
            .chunks()?
            .into_iter()
            .find(|chunk| chunk.data.as_str() == "jos\u{e9}@x.org")
            .unwrap();
        let lifted = doc.lift(&chunk, TextLocation::inline(0..11)).unwrap();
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
        use elide_core::modality::DataWriter;
        use elide_core::modality::text::TextReplacement;
        use elide_core::redaction::Redactions;

        let content = ContentData::from_text(r#"{"a": "Jane"}"#)
            .with_content_type("application/json; charset=windows-1252");
        let Loaded {
            handler: mut doc,
            charset,
            ..
        } = JsonLoader.load(content)?;
        let chunk = doc
            .chunks()?
            .into_iter()
            .find(|c| c.data.as_str() == "Jane")
            .unwrap();
        let location = doc.lift(&chunk, TextLocation::inline(0..4)).unwrap();
        doc.write_at(Redactions::from([(
            location,
            TextReplacement::replaced("\u{2588}\u{2588}"),
        )]))
        .await?;
        let out = doc.encode(EncodeContext::leaf(&charset))?;
        assert_eq!(out.as_bytes(), b"{\"a\": \"##\"}");

        // A mark the source spelled as an escape stays one, redacted beside
        // or not.
        let content = ContentData::from_text(r#"{"a": "\u2588 Jane", "\u2588": 1}"#)
            .with_content_type("application/json; charset=windows-1252");
        let Loaded {
            handler: mut doc,
            charset,
            ..
        } = JsonLoader.load(content)?;
        let out = doc.encode(EncodeContext::leaf(&charset))?;
        assert_eq!(out.as_bytes(), br#"{"a": "\u2588 Jane", "\u2588": 1}"#);
        let chunk = doc
            .chunks()?
            .into_iter()
            .find(|c| c.data.as_str().ends_with("Jane"))
            .unwrap();
        let at = chunk.data.as_str().find("Jane").unwrap();
        let location = doc.lift(&chunk, TextLocation::inline(at..at + 4)).unwrap();
        doc.write_at(Redactions::from([(
            location,
            TextReplacement::replaced("\u{2588}"),
        )]))
        .await?;
        let out = doc.encode(EncodeContext::leaf(&charset))?;
        assert_eq!(out.as_bytes(), br#"{"a": "\u2588 #", "\u2588": 1}"#);
        Ok(())
    }
}
