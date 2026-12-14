//! [`OoxmlDocument`]: a decoded OOXML document (DOCX, PPTX).
//!
//! The document is re-packed from its redacted streams and blobs, then checked.

use std::iter;
use std::marker::PhantomData;

use bytes::Bytes;
use elide_codec::content::ContentData;
use elide_codec::extract::ExtractStream;
use elide_codec::{EncodeContext, LocalId, Native, StreamMut};
use elide_core::Result;
use elide_core::content::EffectiveContentPolicy;
use elide_core::modality::text::Text;

use super::{BODY_STREAM_ID, OoxmlAddress, OoxmlCodec, Retained};
use crate::opc::check::check;
use crate::text_package::{OoxmlFormat, OoxmlPackage};

/// A decoded OOXML document: its body text stream and document-property streams
/// over the retained package.
///
/// [`encode`] re-packs it through [`rewrite_with_parts`], as the shared
/// [`Retained::encode`] says.
///
/// [`encode`]: Native::encode
/// [`rewrite_with_parts`]: OoxmlPackage::rewrite_with_parts
pub(crate) struct OoxmlDocument<C: OoxmlCodec> {
    /// The body's text blocks.
    pub(crate) body: ExtractStream<OoxmlAddress>,
    /// The units and the document-property parts.
    pub(super) retained: Retained,
    /// The (sanitized) package bytes, retained so every unredacted part
    /// re-packs unchanged.
    pub(super) archive: Bytes,
    /// The policy the decode sanitized under, which the output must pass.
    pub(super) policy: EffectiveContentPolicy,
    pub(super) _codec: PhantomData<C>,
}

impl<C: OoxmlCodec> Native for OoxmlDocument<C> {
    fn streams(&mut self) -> Vec<(LocalId, StreamMut<'_>)> {
        let body = (
            LocalId::new(BODY_STREAM_ID),
            StreamMut::new::<Text, _>(&mut self.body),
        );
        iter::once(body)
            .chain(self.retained.properties.streams())
            .collect()
    }

    fn encode(&self, context: EncodeContext<'_>) -> Result<ContentData> {
        self.retained
            .encode(self.body.items(), context, |text, parts| {
                OoxmlPackage::<C::Format>::open(&self.archive)?.rewrite_with_parts(text, parts)
            })
    }

    fn validate(&self, output: &ContentData) -> Result<()> {
        check(output.as_bytes(), self.policy, &C::Format::classifier())
    }
}
