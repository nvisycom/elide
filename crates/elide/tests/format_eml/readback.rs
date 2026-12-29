//! Read a redacted message back the way a reader does: every header field and
//! every body decoded, so a leak check is not fooled by base64, a
//! quoted-printable soft break, or an escape its own format reads.

use elide::codec::{ContentData, FormatRegistry, LocalId};
use elide::content::HiddenContentPolicy;
use elide::modality::ChunkReader;
use elide::modality::text::Text;

/// The text of `bytes`, decoded as `extension`: each stream's chunks, and each
/// blob as written and as its own format reads it, a nested message read the
/// same way. A message whose decode would strip anything fails, as that
/// content goes unread.
pub async fn decoded_text(bytes: &[u8], extension: &str) -> String {
    read_back(ContentData::new(bytes.to_vec().into()), extension)
        .await
        .expect("the output decodes")
}

/// The text of `content` read as the format its `extension`, else its content
/// type, names; `None` when no format is registered for either. A format
/// that is registered must read it: one rejecting the output fails.
async fn read_back(content: ContentData, extension: &str) -> Option<String> {
    let registry = FormatRegistry::with_builtin();
    let registered = registry.by_extension(extension).is_some()
        || content
            .content_type()
            .is_some_and(|ct| registry.by_content_type(ct).is_some());
    if !registered {
        return None;
    }
    let mut document = registry
        .decode(content, extension, &HiddenContentPolicy::default())
        .await
        .unwrap_or_else(|error| panic!("the output reads back as `{extension}`: {error}"));
    // What the loader would strip would not be read here, so the output must
    // come out with nothing left to strip. A mailbox's envelopes are written
    // neutral, not stripped from its output, so it alone is not checked.
    if extension != "mbox" {
        assert!(
            document.stripped().is_empty(),
            "the output still holds hidden content: {:?}",
            document.stripped()
        );
    }
    let mut out = String::new();
    let ids: Vec<LocalId> = document
        .streams_mut()
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        // A stream of another modality (an image's) holds no text to read.
        let Some(stream) = document.stream_mut::<Text>(id.as_str()) else {
            continue;
        };
        for chunk in stream.chunks().expect("chunks") {
            out.push_str(chunk.data.as_str());
            out.push('\n');
        }
    }
    for blob in document.blobs() {
        // As written, for a check on its structure, and as its format reads
        // it, its escapes resolved.
        out.push_str(&String::from_utf8_lossy(blob.content.as_bytes()));
        out.push('\n');
        if let Some(text) = Box::pin(read_back(blob.content.clone(), &blob.hint)).await {
            out.push_str(&text);
            out.push('\n');
        }
    }
    Some(out)
}

#[tokio::test]
async fn an_attachment_is_read_as_its_format_reads_it() {
    let raw = "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\
Content-Type: application/json\r\n\r\n{\"owner\":\"dana.reed\\u0040example.com\"}\r\n--b--\r\n";
    let text = decoded_text(raw.as_bytes(), "eml").await;
    assert!(text.contains("dana.reed@example.com"), "{text}");
}
