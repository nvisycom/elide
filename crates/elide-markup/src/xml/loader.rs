//! XML loader: rebuilds decoded content as parsed (without processing
//! instructions, its document type, XInclude, or, under the policy, comments) and
//! reads the rest with the shared markup engine ([`MarkupLoader`]) into a leaf
//! [`Document`] whose body is an [`ExtractStream`] re-serialised by
//! [`MarkupDocument`].
//!
//! [`MarkupLoader`]: crate::engine::document::MarkupLoader
//! [`ExtractStream`]: elide_codec::extract::ExtractStream
//! [`MarkupDocument`]: crate::engine::document::MarkupDocument
//! [`Document`]: elide_codec::Document

use super::handler::FORMAT_ID;
use crate::engine::config::MarkupConfig;
use crate::engine::document::MarkupLoader;

/// The loader for XML files, which produces one leaf [`Document`] per input.
///
/// [`Document`]: elide_codec::Document
pub(crate) fn loader() -> MarkupLoader {
    MarkupLoader {
        format_id: FORMAT_ID,
        config: MarkupConfig::xml(),
    }
}
