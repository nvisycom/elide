//! The charset an HTML document declares of itself, found by the prescan.
//!
//! A `<meta>` declares it within the document's first bytes, found the way the
//! HTML standard's prescan finds it; one declaring none may still open with an
//! XML declaration, as XHTML does, read as an HTML document is read by it.

use std::ops::Range;

use elide_codec::content::Charset;

use super::scan::tag_start;
use crate::engine::charset::{
    Declaration, find, quoted, skip_while, skip_whitespace, xml_declaration,
};

/// How far into a document its declaration is looked for, as the HTML prescan
/// does.
const PRESCAN: usize = 1024;

/// The charset declaration of the document `bytes`, if any: in a `<meta>`
/// within the first [`PRESCAN`] bytes, as the HTML prescan reads them, or in
/// the XML declaration it opens with, read whole, however long.
pub(super) fn prescan(bytes: &[u8]) -> Option<Declaration> {
    meta_declaration(&bytes[..bytes.len().min(PRESCAN)])
        .or_else(|| for_html(xml_declaration(bytes)?))
}

/// The declaration `text` makes: in a `<meta>`, or in the XML declaration it
/// opens with.
pub(super) fn declaration(text: &[u8]) -> Option<Declaration> {
    meta_declaration(text).or_else(|| for_html(xml_declaration(text)?))
}

/// `declaration` as an HTML document is read by it, as the standard has it
/// (UTF-16 as UTF-8, its bytes being ASCII the declaration was read from, and
/// `x-user-defined` as windows-1252); `None` for a label no decoder reads,
/// which is passed over.
fn for_html(declaration: Declaration) -> Option<Declaration> {
    let read = declaration.label.trim();
    let is = |label: &str| read.eq_ignore_ascii_case(label);
    let label = if is("utf-16") || is("utf-16le") || is("utf-16be") {
        "utf-8".to_owned()
    } else if is("x-user-defined") {
        "windows-1252".to_owned()
    } else {
        declaration.label
    };
    Charset::reads(&label).then_some(Declaration {
        label,
        ..declaration
    })
}

/// The label a `<meta>` of `head` declares, as the HTML standard's prescan
/// reads it: a `charset` attribute, or the `charset=` of a `content` attribute
/// beside `http-equiv="content-type"`, outside comments.
fn meta_declaration(head: &[u8]) -> Option<Declaration> {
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
            let (declaration, end) = meta_attributes(&rest[5..])?;
            // A label no decoder reads is passed over for a later one.
            if let Some(declaration) = declaration.and_then(for_html) {
                return Some(declaration.shifted(at + 5));
            }
            at += 5 + end;
        } else if let Some(start) = tag_start(rest, 0) {
            // Another tag, its attributes skipped whole, so a quoted value
            // holding `<meta` is not read as one.
            let name = rest[start..]
                .iter()
                .position(|&b| b.is_ascii_whitespace() || b == b'>' || b == b'/')
                .map_or(rest.len(), |len| start + len);
            at += name + skip_attributes(&rest[name..])?;
        } else if rest.starts_with(b"<!") || rest.starts_with(b"</") || rest.starts_with(b"<?") {
            at += rest
                .iter()
                .position(|&b| b == b'>')
                .map_or(rest.len(), |end| end + 1);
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
fn meta_attributes(rest: &[u8]) -> Option<(Option<Declaration>, usize)> {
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
            .filter(|_| http_equiv == Some(true))
            .and_then(|value| {
                content_charset(&rest[value.clone()]).map(|found| found.shifted(value.start))
            }),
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
fn attribute(rest: &[u8], at: usize) -> Option<Option<Attribute<'_>>> {
    let start = skip_while(rest, at, |b| b.is_ascii_whitespace() || b == b'/');
    if *rest.get(start)? == b'>' {
        return Some(None);
    }
    let mut at = skip_while(rest, start, |b| {
        !b.is_ascii_whitespace() && !b"=/>".contains(&b)
    });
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
            let end = skip_while(rest, at, |b| !b.is_ascii_whitespace() && b != b'>');
            rest.get(end)?;
            (at..end, end)
        }
    };
    Some(Some(Attribute { name, value, end }))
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

/// Where `needle` first starts in `haystack`, ASCII case ignored.
fn find_ignore_case(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

/// Whether `bytes` starts with `prefix`, ASCII case ignored.
fn starts_with_ignore_case(bytes: &[u8], prefix: &[u8]) -> bool {
    bytes
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

#[cfg(test)]
mod tests {
    use elide_codec::content::ContentData;

    use super::*;
    use crate::engine::charset::reconcile;

    fn html(raw: &str) -> Option<String> {
        prescan(raw.as_bytes()).map(|declaration| declaration.label)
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
        assert_eq!(html(&cut), None);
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
        let reconcile = |raw: &str| {
            let mut raw = raw.to_owned();
            reconcile(&mut raw, &latin, declaration);
            raw
        };
        assert_eq!(
            reconcile("<meta charset=\"gbk\"><p>"),
            "<meta charset=\"windows-1252\"><p>"
        );
        assert_eq!(
            reconcile(r#"<meta http-equiv="content-type" content="text/html; charset=gbk">"#),
            r#"<meta http-equiv="content-type" content="text/html; charset=windows-1252">"#
        );
        // An ASCII declaration over bytes past ASCII names the windows-1252
        // they are read as.
        assert_eq!(
            reconcile("<meta charset=\"us-ascii\"><p>"),
            "<meta charset=\"windows-1252\"><p>"
        );
        // One that agrees, by any of its labels, stays as written.
        for agrees in [
            "<meta charset=latin1><p>",
            "<meta charset=ISO-8859-1>",
            "<p>x</p>",
        ] {
            assert_eq!(reconcile(agrees), agrees);
        }
    }

    #[test]
    fn the_prescan_reads_as_the_standard_does() {
        // `<!-->` is a whole comment: the dashes of `<!--` close it.
        assert_eq!(html("<!--><meta charset=gbk>").as_deref(), Some("gbk"));
        // A quoted `charset=` left open is no label.
        let open = r#"<meta http-equiv="content-type" content="text/html; charset='gbk">"#;
        assert_eq!(html(open), None);
    }

    #[test]
    fn a_declaration_past_the_prescan_is_still_made_to_agree() {
        let content = ContentData::new(b"x".to_vec().into())
            .with_content_type("text/html; charset=windows-1252".to_owned());
        let (_, latin) = Charset::read(&content, None).unwrap();
        let mut raw = format!("<!-- {} --><meta charset=gbk>", "x".repeat(PRESCAN));
        let map = reconcile(&mut raw, &latin, declaration)
            .expect("renamed")
            .map;
        assert!(raw.ends_with("<meta charset=windows-1252>"), "{raw}");
        let at = raw.find("windows-1252").unwrap();
        assert_eq!(
            map.raw_ranges(at..at + "windows-1252".len()),
            vec![at..at + 3]
        );
    }
}
