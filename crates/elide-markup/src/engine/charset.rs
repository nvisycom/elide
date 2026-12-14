//! The charset a markup document declares of itself, and that declaration kept
//! true.
//!
//! The declaration is HTML's `<meta>` (found the way the HTML standard's
//! prescan finds it) or the XML declaration's `encoding`, read from the raw
//! bytes before they are text. On write, it is made to agree with the charset
//! the document is written in.

use std::ops::Range;

use elide_codec::content::Charset;
use elide_codec::extract::OffsetMap;

use super::config::Dialect;

/// How far into a document its declaration is looked for, as the HTML prescan
/// does.
const PRESCAN: usize = 1024;

/// A charset declaration: the label it reads as, and where the label it writes
/// is.
struct Declaration {
    label: String,
    range: Range<usize>,
}

impl Declaration {
    /// The declaration of `value`, the bytes at `range`.
    fn of(value: &[u8], range: Range<usize>) -> Self {
        Self {
            label: String::from_utf8_lossy(value).into_owned(),
            range,
        }
    }

    /// This declaration `by` bytes further on.
    fn shifted(self, by: usize) -> Self {
        Self {
            range: self.range.start + by..self.range.end + by,
            ..self
        }
    }

    /// This declaration as an HTML document is read by it, as the standard has
    /// it (UTF-16 as UTF-8, its bytes being ASCII the declaration was read
    /// from, and `x-user-defined` as windows-1252); `None` for a label no
    /// decoder reads, which is passed over.
    fn for_html(self) -> Option<Self> {
        let label = match self.label.trim().to_ascii_lowercase().as_str() {
            "utf-16" | "utf-16le" | "utf-16be" => "utf-8".to_owned(),
            "x-user-defined" => "windows-1252".to_owned(),
            _ => self.label,
        };
        Charset::reads(&label).then_some(Self { label, ..self })
    }
}

/// The charset label the document `bytes` of `dialect` declares, if any: in a
/// `<meta>` within the first [`PRESCAN`] bytes, as the HTML prescan reads them,
/// or in the XML declaration it opens with, read whole, however long.
///
/// An HTML document declaring none in a `<meta>` may still open with an XML
/// declaration, as XHTML does, whose `encoding` is then read.
pub(crate) fn declared(bytes: &[u8], dialect: Dialect) -> Option<String> {
    let declaration = match dialect {
        Dialect::Html => {
            html(&bytes[..bytes.len().min(PRESCAN)]).or_else(|| xml(bytes)?.for_html())
        }
        Dialect::Xml => xml(bytes),
    };
    declaration.map(|declaration| declaration.label)
}

/// The declaration `head`, the start of a document of `dialect`, makes.
fn declaration(head: &[u8], dialect: Dialect) -> Option<Declaration> {
    match dialect {
        Dialect::Html => html(head).or_else(|| xml(head)?.for_html()),
        Dialect::Xml => xml(head),
    }
}

/// Make the declaration of `text`, the document of `dialect` as it is written
/// in `charset`, name `charset` where it names another: the sanitizer may have
/// taken out the one the document was read by, leaving one that disagrees. The
/// map from the text as it then is back onto the text as it was, `None` where
/// nothing was renamed.
///
/// The whole text is searched, not the prescan's window: the text is UTF-8
/// rebuilt by the sanitizer, so its first bytes are not the ones the document's
/// own were, and a declaration a reader of the output does not reach is still
/// made to agree.
///
/// A byte-order mark outranks any declaration, so a document written after one
/// is left as it is.
pub(crate) fn reconcile(
    text: &mut String,
    charset: &Charset,
    dialect: Dialect,
) -> Option<OffsetMap> {
    if charset.has_bom() {
        return None;
    }
    let declaration = declaration(text.as_bytes(), dialect)?;
    let written = &text[declaration.range.clone()];
    if charset.is_named(written) || charset.is_named(&declaration.label) {
        return None;
    }
    let len = text.len();
    text.replace_range(declaration.range.clone(), charset.name());
    Some(OffsetMap::identity(0, len).edited(declaration.range, charset.name().len(), len))
}

/// The label a `<meta>` of `head` declares, as the HTML standard reads it: a
/// `charset` attribute, or the `charset=` of a `content` attribute beside
/// `http-equiv="content-type"`, outside comments.
fn html(head: &[u8]) -> Option<Declaration> {
    let mut at = 0;
    while at < head.len() {
        let rest = &head[at..];
        if rest.starts_with(b"<!--") {
            // The dashes of `<!--` count towards its end: `<!-->` is closed.
            at += 2 + find(&rest[2..], b"-->")? + 3;
        } else if starts_with_ignore_case(rest, b"<meta")
            && rest
                .get(5)
                .is_some_and(|&b| b.is_ascii_whitespace() || b == b'/')
        {
            let (declaration, end) = meta(&rest[5..])?;
            // A label no decoder reads is passed over for a later one.
            if let Some(declaration) = declaration.and_then(Declaration::for_html) {
                return Some(declaration.shifted(at + 5));
            }
            at += 5 + end;
        } else if rest.len() > 1
            && rest[0] == b'<'
            && (rest[1].is_ascii_alphabetic()
                || (rest[1] == b'/' && rest.get(2).is_some_and(u8::is_ascii_alphabetic)))
        {
            // Another tag, its attributes skipped whole, so a quoted value
            // holding `<meta` is not read as one.
            let start = if rest[1] == b'/' { 2 } else { 1 };
            let name = rest[start..]
                .iter()
                .position(|&b| b.is_ascii_whitespace() || b == b'>' || b == b'/')
                .map_or(rest.len(), |len| start + len);
            at += name + skip_attributes(&rest[name..])?;
        } else if rest.starts_with(b"<!") || rest.starts_with(b"</") || rest.starts_with(b"<?") {
            at += find(rest, b">").map_or(rest.len(), |end| end + 1);
        } else {
            at += 1;
        }
    }
    None
}

/// How far the attributes `rest` of a tag reach; none when the prescan ends
/// inside them, which ends the prescan.
fn skip_attributes(rest: &[u8]) -> Option<usize> {
    let mut at = 0;
    while let Some(attribute) = attribute(rest, at)? {
        at = attribute.end;
    }
    Some(at)
}

/// The declaration the attributes `rest` of a `<meta` make, where it is in
/// `rest`, and how far they reach; none when the prescan ends inside them,
/// which ends the prescan.
fn meta(rest: &[u8]) -> Option<(Option<Declaration>, usize)> {
    let mut at = 0;
    // An attribute repeated is ignored after its first.
    let (mut charset, mut content, mut http_equiv) = (None, None, None);
    while let Some(attribute) = attribute(rest, at)? {
        at = attribute.end;
        let value = attribute.value.clone();
        if attribute.is(b"charset") {
            charset.get_or_insert(value);
        } else if attribute.is(b"content") {
            content.get_or_insert(value);
        } else if attribute.is(b"http-equiv") {
            http_equiv.get_or_insert_with(|| rest[value].eq_ignore_ascii_case(b"content-type"));
        }
    }
    let declaration = match charset {
        Some(value) => Some(Declaration::of(&rest[value.clone()], value)),
        None => content
            .filter(|_| http_equiv.unwrap_or(false))
            .and_then(|value| Some(content_charset(&rest[value.clone()])?.shifted(value.start))),
    };
    Some((
        declaration.filter(|declaration| !declaration.label.trim().is_empty()),
        at,
    ))
}

/// One attribute of a tag: its name, where its value is, and where it ends.
struct Attribute<'a> {
    name: &'a [u8],
    value: Range<usize>,
    end: usize,
}

impl Attribute<'_> {
    /// Whether it is named `name` (lowercase), ASCII case ignored.
    fn is(&self, name: &[u8]) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }
}

/// The attribute of a tag's `rest` at `at`; `Some(None)` at the tag's end, and
/// none when `rest` ends first, as the prescan then does.
fn attribute(rest: &[u8], mut at: usize) -> Option<Option<Attribute<'_>>> {
    while rest
        .get(at)
        .is_some_and(|&b| b.is_ascii_whitespace() || b == b'/')
    {
        at += 1;
    }
    if *rest.get(at)? == b'>' {
        return Some(None);
    }
    let start = at;
    while rest
        .get(at)
        .is_some_and(|&b| !b.is_ascii_whitespace() && !b"=/>".contains(&b))
    {
        at += 1;
    }
    let name = &rest[start..at];
    at = skip_whitespace(rest, at);
    if *rest.get(at)? != b'=' {
        return Some(Some(Attribute {
            name,
            value: at..at,
            end: at,
        }));
    }
    at = skip_whitespace(rest, at + 1);
    let (value, end) = match quoted(rest, at) {
        Some(value) => {
            let end = value.end + 1;
            (value, end)
        }
        None if matches!(rest.get(at)?, b'"' | b'\'') => return None,
        None => {
            let start = at;
            while rest
                .get(at)
                .is_some_and(|&b| !b.is_ascii_whitespace() && b != b'>')
            {
                at += 1;
            }
            rest.get(at)?;
            (start..at, at)
        }
    };
    Some(Some(Attribute { name, value, end }))
}

/// The value quoted at `at` of `bytes`, inside its quotes; `None` when no quote
/// opens there, or it is not closed.
fn quoted(bytes: &[u8], at: usize) -> Option<Range<usize>> {
    let quote = *bytes.get(at).filter(|&&b| b == b'"' || b == b'\'')?;
    let len = bytes[at + 1..].iter().position(|&b| b == quote)?;
    Some(at + 1..at + 1 + len)
}

/// The `charset=` value of a `content` attribute, and where it is in it. As the
/// HTML standard extracts it: each `charset` not followed by `=` is passed over
/// for the next, and a quoted value left open is none.
fn content_charset(content: &[u8]) -> Option<Declaration> {
    let mut from = 0;
    let at = loop {
        from += find_ignore_case(&content[from..], b"charset")? + b"charset".len();
        let at = skip_whitespace(content, from);
        if content.get(at) == Some(&b'=') {
            break skip_whitespace(content, at + 1);
        }
    };
    let value = match content.get(at)? {
        b'"' | b'\'' => quoted(content, at)?,
        _ => {
            let len = content[at..]
                .iter()
                .position(|&b| b == b';' || b.is_ascii_whitespace())
                .unwrap_or(content.len() - at);
            at..at + len
        }
    };
    Some(Declaration::of(&content[value.clone()], value))
}

/// The `encoding` of the XML declaration opening `head`, read from its
/// pseudo-attributes.
fn xml(head: &[u8]) -> Option<Declaration> {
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

/// Where `needle` first starts in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Where `needle` first starts in `haystack`, ASCII case ignored.
fn find_ignore_case(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

/// Whether `bytes` starts with `prefix`, ASCII case ignored.
fn starts_with_ignore_case(bytes: &[u8], prefix: &[u8]) -> bool {
    bytes.len() >= prefix.len() && bytes[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// `at` past any whitespace of `bytes`.
fn skip_whitespace(bytes: &[u8], mut at: usize) -> usize {
    while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
        at += 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use elide_codec::content::ContentData;

    use super::*;

    fn html(raw: &str) -> Option<String> {
        declared(raw.as_bytes(), Dialect::Html)
    }

    #[test]
    fn a_meta_charset_is_read() {
        assert_eq!(
            html("<html><head><META Charset='Shift_JIS'>").as_deref(),
            Some("Shift_JIS")
        );
        assert_eq!(html("<meta charset=koi8-r>").as_deref(), Some("koi8-r"));
    }

    #[test]
    fn an_http_equiv_content_type_is_read() {
        let raw = r#"<meta content="text/html; charset=iso-8859-2" http-equiv="Content-Type">"#;
        assert_eq!(html(raw).as_deref(), Some("iso-8859-2"));
        assert_eq!(html(r#"<meta content="text/html; charset=x">"#), None);
    }

    #[test]
    fn comments_and_other_tags_are_skipped() {
        let raw =
            "<!-- <meta charset=koi8-r> --><metadata charset=x><meta name=a><meta charset=gbk>";
        assert_eq!(html(raw).as_deref(), Some("gbk"));
    }

    #[test]
    fn a_meta_inside_another_tags_attribute_is_not_read() {
        let raw = "<div title='<meta charset=bogus>'>Zoë</div><meta charset=gbk>";
        assert_eq!(html(raw).as_deref(), Some("gbk"));
        assert_eq!(html("<div title='<meta charset=bogus>'>Zoë</div>"), None);
    }

    #[test]
    fn a_tag_the_prescan_ends_inside_ends_it() {
        let cut = format!("<div title=\"<meta charset=gbk>{}\">", "x".repeat(PRESCAN));
        assert_eq!(declared(cut.as_bytes(), Dialect::Html), None);
        assert_eq!(
            html("<p class=a>x</p><meta charset=gbk>").as_deref(),
            Some("gbk")
        );
    }

    #[test]
    fn a_label_no_decoder_reads_is_passed_over() {
        let raw = "<meta charset=bogus><meta charset=gbk><p>Zoë</p>";
        assert_eq!(html(raw).as_deref(), Some("gbk"));
        assert_eq!(html("<meta charset=bogus><p>Zoë</p>"), None);
    }

    #[test]
    fn a_repeated_http_equiv_keeps_its_first_value() {
        let raw = "<meta http-equiv=content-type http-equiv=x \
                   content=\"text/html;charset=windows-1252\">";
        assert_eq!(html(raw).as_deref(), Some("windows-1252"));
    }

    #[test]
    fn a_charset_not_assigned_is_passed_over() {
        let raw = "<meta http-equiv=content-type \
                   content=\"text/html; note=charset; charset=windows-1252\">";
        assert_eq!(html(raw).as_deref(), Some("windows-1252"));
    }

    #[test]
    fn utf16_declared_in_markup_reads_as_utf8() {
        assert_eq!(html("<meta charset=UTF-16LE>").as_deref(), Some("utf-8"));
    }

    #[test]
    fn a_declaration_past_the_prescan_is_not_read() {
        let raw = format!("{}<meta charset=gbk>", " ".repeat(PRESCAN));
        assert_eq!(html(&raw), None);
    }

    #[test]
    fn an_html_document_declaring_no_meta_falls_back_to_its_xml_declaration() {
        let xhtml = "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><html><p>Zoë</p>";
        assert_eq!(html(xhtml).as_deref(), Some("ISO-8859-1"));
        // A `<meta>` outranks it.
        let both = "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><meta charset=gbk>";
        assert_eq!(html(both).as_deref(), Some("gbk"));
        // One no decoder reads is passed over.
        assert_eq!(html("<?xml version=\"1.0\" encoding=\"bogus\"?><p>"), None);
        // UTF-16 so declared reads as UTF-8, as in a `<meta>`.
        let utf16 = "<?xml version=\"1.0\" encoding=\"UTF-16\"?><p>Jane</p>";
        assert_eq!(html(utf16).as_deref(), Some("utf-8"));
        assert_eq!(html("<p>x</p>"), None);
    }

    #[test]
    fn a_disagreeing_declaration_is_made_to_name_the_charset() {
        let content = ContentData::new(b"x".to_vec().into())
            .with_content_type("text/html; charset=windows-1252".to_owned());
        let (_, latin) = Charset::read(&content, None).unwrap();
        let reconcile = |raw: &str, dialect| {
            let mut raw = raw.to_owned();
            reconcile(&mut raw, &latin, dialect);
            raw
        };
        assert_eq!(
            reconcile("<meta charset=\"gbk\"><p>", Dialect::Html),
            "<meta charset=\"windows-1252\"><p>"
        );
        assert_eq!(
            reconcile(
                r#"<meta http-equiv="content-type" content="text/html; charset=gbk">"#,
                Dialect::Html
            ),
            r#"<meta http-equiv="content-type" content="text/html; charset=windows-1252">"#
        );
        assert_eq!(
            reconcile("<?xml version='1.0' encoding='UTF-8'?><a/>", Dialect::Xml),
            "<?xml version='1.0' encoding='windows-1252'?><a/>"
        );
        // An ASCII declaration over bytes past ASCII names the windows-1252
        // they are read as.
        assert_eq!(
            reconcile("<meta charset=\"us-ascii\"><p>", Dialect::Html),
            "<meta charset=\"windows-1252\"><p>"
        );
        // One that agrees, by any of its labels, stays as written.
        for agrees in [
            "<meta charset=latin1><p>",
            "<meta charset=ISO-8859-1>",
            "<p>x</p>",
        ] {
            assert_eq!(reconcile(agrees, Dialect::Html), agrees);
        }
    }

    #[test]
    fn the_prescan_reads_as_the_standard_does() {
        // `<!-->` is a whole comment: the dashes of `<!--` close it.
        assert_eq!(html("<!--><meta charset=gbk>").as_deref(), Some("gbk"));
        // A quoted `charset=` left open is no label.
        let open = r#"<meta http-equiv="content-type" content="text/html; charset='gbk">"#;
        assert_eq!(html(open), None);
        // Another processing instruction is no XML declaration.
        let xml = |raw: &str| declared(raw.as_bytes(), Dialect::Xml);
        assert_eq!(xml("<?xml-stylesheet encoding=\"gbk\"?><a/>"), None);
        assert_eq!(
            xml("<?xml version=\"1.0\" standalone='yes' encoding='gbk'?><a/>").as_deref(),
            Some("gbk")
        );
    }

    #[test]
    fn a_declaration_past_the_prescan_is_still_made_to_agree() {
        let content = ContentData::new(b"x".to_vec().into())
            .with_content_type("text/html; charset=windows-1252".to_owned());
        let (_, latin) = Charset::read(&content, None).unwrap();
        let mut raw = format!("<!-- {} --><meta charset=gbk>", "x".repeat(PRESCAN));
        let map = reconcile(&mut raw, &latin, Dialect::Html).expect("renamed");
        assert!(raw.ends_with("<meta charset=windows-1252>"), "{raw}");
        let at = raw.find("windows-1252").unwrap();
        assert_eq!(
            map.raw_ranges(at..at + "windows-1252".len()),
            vec![at..at + 3]
        );
    }

    #[test]
    fn the_xml_declaration_encoding_is_read() {
        let xml = |raw: &str| declared(raw.as_bytes(), Dialect::Xml);
        assert_eq!(
            xml("<?xml version=\"1.0\" encoding = 'ISO-8859-1'?><a/>").as_deref(),
            Some("ISO-8859-1")
        );
        assert_eq!(xml("<?xml version=\"1.0\"?><a encoding=\"x\"/>"), None);
        // A declaration running past the prescan's window is read whole.
        let long = format!(
            "<?xml version='1.0'{}encoding='windows-1252'?><a/>",
            " ".repeat(PRESCAN)
        );
        assert_eq!(xml(&long).as_deref(), Some("windows-1252"));
        assert_eq!(xml("<a/>"), None);
    }
}
