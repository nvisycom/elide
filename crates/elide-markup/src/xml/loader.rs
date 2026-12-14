//! XML loader: the shared markup engine, over XML as parsed.
//!
//! The rebuild keeps the content as parsed, without processing instructions,
//! its document type, XInclude, or, unless the policy keeps them, comments;
//! the shared markup engine ([`MarkupLoader`]) reads the rest.
//!
//! [`MarkupLoader`]: crate::engine::document::MarkupLoader

use super::handler::FORMAT_ID;
use crate::engine::config::MarkupConfig;
use crate::engine::document::MarkupLoader;

/// The loader for XML files, which produces one leaf [`Document`] per input.
///
/// [`Document`]: elide_codec::Document
pub(crate) fn loader() -> MarkupLoader {
    MarkupLoader {
        format_id: FORMAT_ID,
        config: MarkupConfig::Xml,
    }
}

#[cfg(test)]
mod tests {
    use elide_core::content::{ContentClass, HiddenContentPolicy};
    use elide_core::entity::builtins;
    use elide_core::modality::ChunkReader;

    use crate::engine::test_util::{
        body, encoded, load_keeping, load_with, remove, stripped, surfaced,
    };
    use crate::xml::format;

    const RAW: &str = "<r><!-- ask Jane --><n>Roe</n></r>";

    #[tokio::test]
    async fn a_comment_goes_and_is_recorded_unless_kept() {
        let doc = load_with(&format(), RAW, HiddenContentPolicy::default()).await;
        assert_eq!(stripped(&doc), [(ContentClass::Comment, 1)]);
        assert_eq!(encoded(&doc), "<r><n>Roe</n></r>");
    }

    #[tokio::test]
    async fn a_kept_comment_is_a_comment_segment_and_goes_whole() {
        let mut doc = load_keeping(&format(), RAW, ContentClass::Comment).await;
        assert!(!doc.changed_at_decode());
        let comment = body(&mut doc)
            .chunks()
            .unwrap()
            .into_iter()
            .find(|chunk| chunk.class == Some(ContentClass::Comment))
            .expect("the comment");
        assert_eq!(comment.data.as_str(), " ask Jane ");
        assert_eq!(
            comment.label,
            Some(builtins::COMMUNICATIONS_CONTENT.to_ref())
        );
        remove(body(&mut doc), " ask Jane ").await;
        assert_eq!(encoded(&doc), "<r><n>Roe</n></r>");
    }

    #[tokio::test]
    async fn xml_surfaces_its_body_and_comments() {
        assert_eq!(
            format().surfaces(),
            [ContentClass::Body, ContentClass::Comment]
        );
        assert_eq!(surfaced(&format(), RAW).await, format().surfaces());
    }
}
