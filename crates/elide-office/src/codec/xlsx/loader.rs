//! [`XlsxDocumentLoader`]: decode a workbook into a document.

use elide_codec::content::ContentData;
use elide_codec::extract::ExtractStream;
use elide_codec::{Decoded, DocumentLoader};
use elide_core::Result;
use elide_core::content::EffectiveContentPolicy;

use super::XlsxCodec;
use super::document::XlsxDocument;
use super::state::XlsxState;
use super::stream::XlsxStream;
use crate::codec::CodecIdentity;
use crate::codec::ooxml::props::DocProps;
use crate::codec::ooxml::{
    OoxmlAddresser, Retained, SanitizedPackage, blobs, items, refuse_issues,
};
use crate::xlsx::{SheetFormat, Xlsx};

/// A [`DocumentLoader`] that decodes an XLSX workbook into a document: an
/// [`XlsxDocument`] (the cell stream, a text stream over the workbook's content
/// outside its cells, and, when the properties are kept, a properties stream
/// per document-property part) plus a [`Blob`] per embedding. The workbook is
/// sanitized under the policy first, so every part is read from what will
/// ship.
///
/// **Fail-closed:** a non-cell text part that cannot be read refuses the
/// decode, since its text would ship un-redacted.
///
/// [`Blob`]: elide_codec::Blob
#[derive(Debug)]
pub(crate) struct XlsxDocumentLoader;

impl DocumentLoader for XlsxDocumentLoader {
    async fn decode(
        &self,
        content: ContentData,
        policy: EffectiveContentPolicy,
    ) -> Result<Decoded> {
        let package = SanitizedPackage::new(&content, policy, &SheetFormat)?;
        let workbook = Xlsx::open(&package.archive)?;
        let state = XlsxState::new(workbook.cells()?);

        let markup = workbook.extract();
        refuse_issues(XlsxCodec::EXTENSION, &markup.issues)?;

        // One blob per embedding, each decoded through its own format's pipeline.
        let blobs = blobs(markup.embeddings);
        let properties = DocProps::read(XlsxCodec::FORMAT_ID, |path| workbook.part_bytes(path));
        let native = XlsxDocument {
            cells: XlsxStream { state },
            text: ExtractStream::new(
                XlsxCodec::FORMAT_ID,
                items(markup.blocks),
                OoxmlAddresser::new(package.origins),
            ),
            retained: Retained {
                units: markup.units,
                properties,
            },
            archive: package.archive,
            policy,
        };
        Ok(Decoded::new(native, blobs).with_stripped(package.stripped))
    }
}
