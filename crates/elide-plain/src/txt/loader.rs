//! Plain-text loader: validates raw text, strips the terminal control
//! sequences in it, and parses the rest into a [`TxtHandler`].

use elide_codec::content::{Charset, ContentData};
use elide_codec::{Document, DocumentLoader};
use elide_core::Result;
use elide_core::redaction::HiddenContentPolicy;

use super::TxtHandler;
use super::handler::FORMAT_ID;
use crate::control::{self, Stripped};
use crate::loaded::Loaded;

/// Loader that validates and parses plain-text files. Produces one leaf
/// [`Document`] per input.
#[derive(Debug)]
pub(crate) struct TxtLoader;

impl TxtLoader {
    /// The handler over `content`'s text without its terminal control
    /// sequences ([`control`]), each stretch of it mapped back onto the bytes
    /// it was read from.
    pub(crate) fn load(&self, content: ContentData) -> Result<Loaded<TxtHandler>> {
        let (text, charset) = Charset::read(&content, None)?;
        let source = charset.offsets(content.as_bytes());
        let (Stripped { kept, removed }, stripped) = control::strip_mapped(text);
        let handler = TxtHandler::new(kept, source.compose(&stripped), content.as_bytes().len());
        Ok(Loaded::new(handler, removed, charset))
    }
}

impl DocumentLoader for TxtLoader {
    /// Terminal control sequences are always stripped: they are undisplayed
    /// content, which no policy chooses for.
    async fn decode(&self, content: ContentData, _policy: HiddenContentPolicy) -> Result<Document> {
        Ok(self.load(content)?.into_document(FORMAT_ID))
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use elide_codec::Stream;
    use elide_core::modality::DataReader;
    use elide_core::modality::text::{SourceRef, TextLocation};
    use elide_core::redaction::HiddenContent;
    use elide_core::{Component, ErrorKind};

    use super::*;

    #[test]
    fn load_multiline() -> Result<()> {
        let Loaded {
            handler: doc,
            stripped,
            ..
        } = TxtLoader.load(ContentData::from_text("hello\nworld\n"))?;
        assert_eq!(doc.id().name, "elide.text.txt");
        // The source is held verbatim, blank lines and trailing newline included.
        assert_eq!(doc.text(), "hello\nworld\n");
        assert!(stripped.is_empty());
        Ok(())
    }

    #[test]
    fn load_no_trailing_newline() -> Result<()> {
        let doc = TxtLoader
            .load(ContentData::from_text("single line"))?
            .handler;
        assert_eq!(doc.text(), "single line");
        Ok(())
    }

    #[test]
    fn load_invalid_utf8() {
        let content = ContentData::new(Bytes::from_static(&[0xFF, 0xFE, 0x00]));
        let err = TxtLoader.load(content).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MalformedInput);
    }

    /// A control sequence inside a name goes, so detection reads the name a
    /// terminal shows, and the strip is recorded.
    #[test]
    fn terminal_control_sequences_are_stripped() -> Result<()> {
        let Loaded {
            handler: doc,
            stripped,
            ..
        } = TxtLoader.load(ContentData::from_text(
            "call Ja\u{1b}[mne Roe\u{1b}]0;x\u{7}\n",
        ))?;
        assert_eq!(doc.text(), "call Jane Roe\n");
        let stripped: Vec<_> = stripped
            .iter()
            .map(|entry| (entry.content, entry.count))
            .collect();
        assert_eq!(stripped, [(HiddenContent::Undisplayed, 2)]);
        Ok(())
    }

    /// A source reference addresses the bytes as they came: past what their
    /// charset reads as more than a byte, and the control sequences stripped.
    #[tokio::test]
    async fn a_mark_addresses_the_source_bytes() -> Result<()> {
        let content = ContentData::new(Bytes::from_static(b"caf\xE9 \x1b[mjos\xE9@x.org"))
            .with_content_type("text/plain; charset=iso-8859-1");
        let doc = TxtLoader.load(content)?.handler;
        let resolved = doc.resolve(TextLocation::marked_source(SourceRef::new(8..18)))?;
        assert_eq!(doc.read_at(&resolved).await?.as_str(), "jos\u{e9}@x.org");
        let past = TextLocation::marked_source(SourceRef::new(8..19));
        assert!(doc.resolve(past).is_err());
        // A mark whose edge takes in a stripped control sequence is the text
        // it covers.
        let resolved = doc.resolve(TextLocation::marked_source(SourceRef::new(5..18)))?;
        assert_eq!(doc.read_at(&resolved).await?.as_str(), "jos\u{e9}@x.org");
        // Half of the two bytes a UTF-8 `é` is addresses nothing.
        let utf8 = TxtLoader.load(ContentData::from_text("caf\u{e9}"))?.handler;
        assert!(
            utf8.resolve(TextLocation::marked_source(SourceRef::new(4..5)))
                .is_err()
        );
        let whole = utf8.resolve(TextLocation::marked_source(SourceRef::new(3..5)))?;
        assert_eq!(utf8.read_at(&whole).await?.as_str(), "\u{e9}");
        Ok(())
    }
}
