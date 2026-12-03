//! The charset a markup document declares of itself: HTML's `<meta>` (found
//! the way the HTML standard's prescan finds it) or the XML declaration's
//! `encoding`, read from the raw bytes before they are text; and that
//! declaration made to agree with the charset the document is written in.

use std::ops::Range;

use elide_codec::content::Charset;

use super::config::Dialect;

/// How far into a document its declaration is looked for, as the HTML
/// prescan does.
const PRESCAN: usize = 1024;

/// A charset declaration: the label it reads as, and where the label it
/// writes is.
struct Declaration {
    label: String,
    range: Range<usize>,
}

/// The charset label the document `bytes` of `dialect` declares, if any.
///
/// An HTML document declaring none in a `<meta>` may still open with an XML
/// declaration, as XHTML does, whose `encoding` is then read.
pub(crate) fn declared(bytes: &[u8], dialect: Dialect) -> Option<String> {
    declaration(bytes, dialect).map(|declaration| declaration.label)
}

fn declaration(bytes: &[u8], dialect: Dialect) -> Option<Declaration> {
    let head = &bytes[..bytes.len().min(PRESCAN)];
    match dialect {
        Dialect::Html => html(head).or_else(|| {
            xml(head)
                .map(|xml| Declaration {
                    label: html_label(xml.label),
                    ..xml
                })
                .filter(|xml| Charset::reads(&xml.label))
        }),
        Dialect::Xml => xml(head),
    }
}

/// Make the declaration of `text`, the document of `dialect` as it is
/// written in `charset`, name `charset` where it names another: the sanitizer
/// may have taken out the one the document was read by, leaving one that
/// disagrees. The range of `text` the name replaced, if any.
///
/// A byte-order mark outranks any declaration, so a document written after
/// one is left as it is.
pub(crate) fn reconcile(
    text: &mut String,
    charset: &Charset,
    dialect: Dialect,
) -> Option<Range<usize>> {
    if charset.has_bom() {
        return None;
    }
    let declaration = declaration(text.as_bytes(), dialect)?;
    let written = &text[declaration.range.clone()];
    if charset.is_named(written) || charset.is_named(&declaration.label) {
        return None;
    }
    text.replace_range(declaration.range.clone(), charset.name());
    Some(declaration.range)
}

/// `label` as an HTML document declaring it is read in, as the standard has
/// it: UTF-16 as UTF-8, its bytes being ASCII the declaration was read from,
/// and `x-user-defined` as windows-1252.
fn html_label(label: String) -> String {
    match label.trim().to_ascii_lowercase().as_str() {
        "utf-16" | "utf-16le" | "utf-16be" => "utf-8".to_owned(),
        "x-user-defined" => "windows-1252".to_owned(),
        _ => label,
    }
}

/// The label a `<meta>` of `head` declares, as the HTML standard reads it: a
/// `charset` attribute, or the `charset=` of a `content` attribute beside
/// `http-equiv="content-type"`, outside comments. UTF-16 so declared is read
/// as UTF-8 and `x-user-defined` as windows-1252, as the standard has it.
fn html(head: &[u8]) -> Option<Declaration> {
    let mut at = 0;
    while at < head.len() {
        let rest = &head[at..];
        if rest.starts_with(b"<!--") {
            at += 4 + find(&rest[4..], b"-->")? + 3;
        } else if starts_with_ignore_case(rest, b"<meta")
            && rest
                .get(5)
                .is_some_and(|&b| b.is_ascii_whitespace() || b == b'/')
        {
            let (label, end) = meta(&rest[5..])?;
            // A label no decoder reads is passed over for a later one.
            let declaration = label
                .map(|(label, range)| Declaration {
                    label: html_label(label),
                    range: at + 5 + range.start..at + 5 + range.end,
                })
                .filter(|declaration| Charset::reads(&declaration.label));
            if declaration.is_some() {
                return declaration;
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
            let (_, end) = meta(&rest[name..])?;
            at += name + end;
        } else if rest.starts_with(b"<!") || rest.starts_with(b"</") || rest.starts_with(b"<?") {
            at += find(rest, b">").map_or(rest.len(), |end| end + 1);
        } else {
            at += 1;
        }
    }
    None
}

/// A label as written, and where it is.
type Label = (String, Range<usize>);

/// The label the attributes `rest` of a `<meta` declare and where it is in
/// `rest`, and how far they reach; none when the prescan ends inside them,
/// which ends the prescan.
fn meta(rest: &[u8]) -> Option<(Option<Label>, usize)> {
    let mut at = 0;
    // An attribute repeated is ignored after its first.
    let (mut charset, mut content, mut http_equiv) = (None, None, None);
    while let Some((name, value, end)) = attribute(rest, at)? {
        at = end;
        match name.as_str() {
            "charset" if charset.is_none() => charset = Some(value),
            "content" if content.is_none() => content = Some(value),
            "http-equiv" if http_equiv.is_none() => {
                http_equiv = Some(value.0.eq_ignore_ascii_case("content-type"));
            }
            _ => {}
        }
    }
    let http_equiv = http_equiv.unwrap_or(false);
    let label = charset
        .or_else(|| {
            content.filter(|_| http_equiv).and_then(|(content, range)| {
                let (label, within) = content_charset(&content)?;
                Some((label, range.start + within.start..range.start + within.end))
            })
        })
        .filter(|(label, _)| !label.trim().is_empty());
    Some((label, at))
}

/// The attribute of a tag's `rest` at `at`: its lowercased name, its value
/// and where that is, and where it ends; `Some(None)` at the tag's end, and
/// none when `rest` ends first, as the prescan then does.
fn attribute(rest: &[u8], mut at: usize) -> Option<Option<(String, Label, usize)>> {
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
    let name = String::from_utf8_lossy(&rest[start..at]).to_ascii_lowercase();
    at = skip_whitespace(rest, at);
    if *rest.get(at)? != b'=' {
        return Some(Some((name, (String::new(), at..at), at)));
    }
    at = skip_whitespace(rest, at + 1);
    let value = match rest.get(at)? {
        &quote @ (b'"' | b'\'') => {
            let len = rest[at + 1..].iter().position(|&b| b == quote)?;
            let value = at + 1..at + 1 + len;
            at += len + 2;
            value
        }
        _ => {
            let start = at;
            while rest
                .get(at)
                .is_some_and(|&b| !b.is_ascii_whitespace() && b != b'>')
            {
                at += 1;
            }
            rest.get(at)?;
            start..at
        }
    };
    let text = String::from_utf8_lossy(&rest[value.clone()]).into_owned();
    Some(Some((name, (text, value), at)))
}

/// The `charset=` value of a `content` attribute, and where it is in it.
/// As the HTML standard extracts it: each `charset` not followed by `=` is
/// passed over for the next.
fn content_charset(content: &str) -> Option<Label> {
    let lower = content.to_ascii_lowercase();
    let mut from = 0;
    let rest = loop {
        from += lower[from..].find("charset")? + "charset".len();
        if let Some(rest) = content[from..].trim_start().strip_prefix('=') {
            break rest.trim_start();
        }
    };
    let mut start = content.len() - rest.len();
    let value = match rest.chars().next()? {
        quote @ ('"' | '\'') => {
            start += 1;
            rest[1..].split(quote).next()?
        }
        _ => rest.split(|c: char| c == ';' || c.is_whitespace()).next()?,
    };
    Some((value.to_owned(), start..start + value.len()))
}

/// The `encoding` of the XML declaration opening `head`.
fn xml(head: &[u8]) -> Option<Declaration> {
    const OPEN: &[u8] = b"<?xml";
    let declaration = head.strip_prefix(OPEN)?;
    let declaration = &declaration[..find(declaration, b"?>")?];
    let at = find(declaration, b"encoding")? + "encoding".len();
    let at = skip_whitespace(declaration, at);
    (declaration.get(at) == Some(&b'=')).then_some(())?;
    let at = skip_whitespace(declaration, at + 1);
    let quote = *declaration.get(at).filter(|&&b| b == b'"' || b == b'\'')?;
    let len = declaration[at + 1..].iter().position(|&b| b == quote)?;
    let start = OPEN.len() + at + 1;
    Some(Declaration {
        label: String::from_utf8_lossy(&declaration[at + 1..at + 1 + len]).into_owned(),
        range: start..start + len,
    })
}

/// Where `needle` first starts in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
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
    fn the_xml_declaration_encoding_is_read() {
        let xml = |raw: &str| declared(raw.as_bytes(), Dialect::Xml);
        assert_eq!(
            xml("<?xml version=\"1.0\" encoding = 'ISO-8859-1'?><a/>").as_deref(),
            Some("ISO-8859-1")
        );
        assert_eq!(xml("<?xml version=\"1.0\"?><a encoding=\"x\"/>"), None);
        assert_eq!(xml("<a/>"), None);
    }
}
