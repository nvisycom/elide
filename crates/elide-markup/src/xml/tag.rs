//! Reading an XML start tag's name and redactable attributes.

use std::borrow::Cow;
use std::ops::Range;

use elide_core::{Error, Result};
use quick_xml::events::BytesStart;

/// A start tag as the engine reads it.
pub(super) struct StartTag {
    /// The local name as written, for its context hint.
    pub(super) name: String,
    /// The redactable attributes, in source order.
    pub(super) attributes: Vec<AttributeSpan>,
}

impl StartTag {
    /// The start tag `e`, read from `raw`: its name, and each redactable
    /// attribute with the source span of its name (a located context hint)
    /// and of its value, the inner bytes between the quotes, as written. The
    /// name lets a context-gated value (`ssn="…"`) be boosted by its
    /// attribute name.
    ///
    /// Attributes are validated as XML (rejecting e.g. a duplicate key or an
    /// unquoted value), an [`AttrError`] reported as
    /// [`ErrorKind::MalformedInput`]. An attribute with only whitespace has
    /// nothing to redact and is left out.
    ///
    /// [`AttrError`]: quick_xml::events::attributes::AttrError
    /// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(super) fn read(raw: &str, e: &BytesStart<'_>) -> Result<Self> {
        let mut attributes = Vec::new();
        for attr in e.attributes() {
            let attr =
                attr.map_err(|e| Error::malformed(format!("malformed XML attribute: {e}")))?;
            // Over a `Reader::from_str`, the key and the raw value (entity
            // spellings intact) borrow straight out of the source buffer.
            let Cow::Borrowed(value) = attr.value else {
                return Err(Error::malformed(
                    "an XML attribute value is not in the source",
                ));
            };
            attributes.extend(AttributeSpan::placed(raw, attr.key.into_inner(), value)?);
        }
        Ok(Self {
            name: e.local_name().into_inner().to_owned(),
            attributes,
        })
    }
}

/// One redactable attribute: the source spans of its `name` (the located
/// context hint) and its `value` (the redactable inner bytes).
pub(super) struct AttributeSpan {
    pub(super) name: Range<usize>,
    pub(super) value: Range<usize>,
}

impl AttributeSpan {
    /// The attribute `name` with `value`, both borrowed from `raw`, or `None`
    /// when its value is blank. Fails closed when either cannot be placed in
    /// the source, which would leave the value unredactable.
    fn placed(raw: &str, name: &str, value: &str) -> Result<Option<Self>> {
        let (Some(name), Some(value_span)) = (span_in(raw, name), span_in(raw, value)) else {
            return Err(Error::malformed("an XML attribute is not in the source"));
        };
        if value.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            name,
            value: value_span,
        }))
    }
}

/// The byte range `slice`, borrowed out of `raw`, occupies in it, or `None` if
/// it is not a subslice of it.
fn span_in(raw: &str, slice: &str) -> Option<Range<usize>> {
    raw.substr_range(slice).map(Range::from)
}
