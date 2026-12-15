//! The charset a markup document declares of itself, and that declaration kept
//! true.
//!
//! Each dialect reads its declaration its own way; the XML declaration's
//! `encoding` is read here, with the byte helpers HTML's prescan reads with, as
//! both XML and XHTML open with one.

use std::ops::Range;

use elide_codec::content::Charset;
use elide_codec::extract::OffsetMap;

/// A charset declaration: the label it reads as, and where the label it writes
/// is.
#[derive(Debug)]
pub(crate) struct Declaration {
    pub(crate) label: String,
    pub(crate) range: Range<usize>,
}

impl Declaration {
    /// The declaration of `value`, the bytes at `range`.
    pub(crate) fn of(value: &[u8], range: Range<usize>) -> Self {
        Self {
            label: String::from_utf8_lossy(value).into_owned(),
            range,
        }
    }

    /// This declaration `by` bytes further on.
    pub(crate) fn shifted(self, by: usize) -> Self {
        Self {
            range: self.range.start + by..self.range.end + by,
            ..self
        }
    }
}

/// A charset declaration renamed: the map from the text as it then is back
/// onto the text as it was, the label's range in the text as it was, and the
/// length of the label written there.
pub(crate) struct Renamed {
    pub(crate) map: OffsetMap,
    range: Range<usize>,
    written: usize,
}

impl Renamed {
    /// The stretch `range` of the text as it was, in the text as it now is: a
    /// stretch around the label grows or shrinks with it.
    pub(crate) fn shift(&self, range: Range<usize>) -> Range<usize> {
        let label = &self.range;
        let after = |offset: usize| offset - label.len() + self.written;
        let start = if range.start <= label.start {
            range.start
        } else if range.start >= label.end {
            after(range.start)
        } else {
            label.start
        };
        let end = if range.end < label.start {
            range.end
        } else if range.end >= label.end {
            after(range.end)
        } else {
            label.start + self.written
        };
        start..end
    }
}

/// Make the declaration `declaration` finds in `text`, the document as it is
/// written in `charset`, name `charset` where it names another: the rebuild may
/// have taken out the one the document was read by, leaving one that
/// disagrees. `None` where nothing was renamed.
///
/// The whole text is searched, not the prescan's window: the text is UTF-8
/// written by the rebuild, so its first bytes are not the ones the document's
/// own were, and a declaration a reader of the output does not reach is still
/// made to agree.
///
/// A byte-order mark outranks any declaration, so a document written after one
/// is left as it is.
pub(crate) fn reconcile(
    text: &mut String,
    charset: &Charset,
    declaration: impl FnOnce(&[u8]) -> Option<Declaration>,
) -> Option<Renamed> {
    if charset.has_bom() {
        return None;
    }
    let declaration = declaration(text.as_bytes())?;
    let written = &text[declaration.range.clone()];
    if charset.is_named(written) || charset.is_named(&declaration.label) {
        return None;
    }
    let len = text.len();
    text.replace_range(declaration.range.clone(), charset.name());
    let written = charset.name().len();
    Some(Renamed {
        map: OffsetMap::identity(0, len).edited(declaration.range.clone(), written, len),
        range: declaration.range,
        written,
    })
}

/// The `encoding` of the XML declaration opening `head`, read from its
/// pseudo-attributes.
pub(crate) fn xml_declaration(head: &[u8]) -> Option<Declaration> {
    const OPEN: &[u8] = b"<?xml";
    let rest = head.strip_prefix(OPEN)?;
    // `<?xml-stylesheet` and the like are other processing instructions.
    if !rest.first().is_some_and(u8::is_ascii_whitespace) {
        return None;
    }
    let declaration = &rest[..find(rest, b"?>")?];
    let mut at = 0;
    loop {
        at = skip_whitespace(declaration, at);
        let name_end = at
            + declaration[at..]
                .iter()
                .position(|&b| b == b'=' || b.is_ascii_whitespace())?;
        let name = &declaration[at..name_end];
        let value = quoted(
            declaration,
            skip_whitespace(declaration, skip_whitespace(declaration, name_end) + 1),
        )?;
        if name == b"encoding" {
            return Some(Declaration::of(&declaration[value.clone()], value).shifted(OPEN.len()));
        }
        at = value.end + 1;
    }
}

/// The value quoted at `at` of `bytes`, inside its quotes; `None` when no quote
/// opens there, or it is not closed.
pub(crate) fn quoted(bytes: &[u8], at: usize) -> Option<Range<usize>> {
    let quote = *bytes.get(at).filter(|&&b| b == b'"' || b == b'\'')?;
    let len = bytes[at + 1..].iter().position(|&b| b == quote)?;
    Some(at + 1..at + 1 + len)
}

/// Where `needle` first starts in `haystack`.
pub(crate) fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// `at` past any whitespace of `bytes`.
pub(crate) fn skip_whitespace(bytes: &[u8], at: usize) -> usize {
    skip_while(bytes, at, |b| b.is_ascii_whitespace())
}

/// `at` past the bytes of `bytes` that `skip` holds for.
pub(crate) fn skip_while(bytes: &[u8], mut at: usize, skip: impl Fn(u8) -> bool) -> usize {
    while bytes.get(at).is_some_and(|&b| skip(b)) {
        at += 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use elide_codec::content::ContentData;

    use super::*;

    /// The label the XML declaration opening `raw` declares.
    fn xml(raw: &str) -> Option<String> {
        xml_declaration(raw.as_bytes()).map(|declaration| declaration.label)
    }

    #[test]
    fn a_disagreeing_xml_declaration_is_made_to_name_the_charset() {
        let content = ContentData::new(b"x".to_vec().into())
            .with_content_type("text/html; charset=windows-1252".to_owned());
        let (_, latin) = Charset::read(&content, None).unwrap();
        let mut raw = "<?xml version='1.0' encoding='UTF-8'?><a/>".to_owned();
        reconcile(&mut raw, &latin, xml_declaration);
        assert_eq!(raw, "<?xml version='1.0' encoding='windows-1252'?><a/>");
    }

    #[test]
    fn another_processing_instruction_is_no_xml_declaration() {
        assert_eq!(xml("<?xml-stylesheet encoding=\"gbk\"?><a/>"), None);
        assert_eq!(
            xml("<?xml version=\"1.0\" standalone='yes' encoding='gbk'?><a/>").as_deref(),
            Some("gbk")
        );
    }

    #[test]
    fn the_xml_declaration_encoding_is_read() {
        assert_eq!(
            xml("<?xml version=\"1.0\" encoding = 'ISO-8859-1'?><a/>").as_deref(),
            Some("ISO-8859-1")
        );
        assert_eq!(xml("<?xml version=\"1.0\"?><a encoding=\"x\"/>"), None);
        // A declaration running past the prescan's window is read whole.
        let long = format!(
            "<?xml version='1.0'{}encoding='windows-1252'?><a/>",
            " ".repeat(1024)
        );
        assert_eq!(xml(&long).as_deref(), Some("windows-1252"));
        assert_eq!(xml("<a/>"), None);
    }
}
