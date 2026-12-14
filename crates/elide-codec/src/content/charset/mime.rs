//! The `charset` parameter of a MIME content type (RFC 2045).
//!
//! It is read past the comments and quoting the grammar allows, and written.

use std::borrow::Cow;
use std::iter;

/// The value of the `charset` parameter of `content_type`, unquoted.
///
/// Its quoted pairs are read (`"utf\-8"` is `utf-8`), and the comments RFC 2045
/// lets surround it (`us-ascii (Plain text)`) are left out.
pub fn charset_param(content_type: &str) -> Option<Cow<'_, str>> {
    segments(content_type).skip(1).find_map(|param| {
        let (name, value) = split_param(param)?;
        is_charset_name(name)
            .then(|| param_value(value))
            .filter(|value| !value.is_empty())
    })
}

/// Whether the parameter name `name`, the comments around it aside
/// (`charset (source) =`), is `charset`.
fn is_charset_name(name: &str) -> bool {
    if !name.contains('(') {
        return name.trim().eq_ignore_ascii_case("charset");
    }
    let mut bare = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(open) = rest.find('(') {
        bare.push_str(&rest[..open]);
        rest = skip_comment(&rest[open..]);
    }
    bare.push_str(rest);
    bare.trim().eq_ignore_ascii_case("charset")
}

/// A parameter's `value`: its quoted string's contents, quoted pairs read, or
/// its token, past any comments before it and up to any after it.
fn param_value(value: &str) -> Cow<'_, str> {
    let mut rest = value.trim_start();
    while rest.starts_with('(') {
        rest = skip_comment(rest).trim_start();
    }
    if let Some(quoted) = rest.strip_prefix('"') {
        let mut escaped = false;
        let end = quoted
            .char_indices()
            .find_map(|(at, c)| match c {
                _ if escaped => {
                    escaped = false;
                    None
                }
                '\\' => {
                    escaped = true;
                    None
                }
                '"' => Some(at),
                _ => None,
            })
            .unwrap_or(quoted.len());
        let quoted = &quoted[..end];
        if !quoted.contains('\\') {
            return Cow::Borrowed(quoted);
        }
        let mut chars = quoted.chars();
        let mut out = String::with_capacity(quoted.len());
        while let Some(c) = chars.next() {
            out.extend(if c == '\\' { chars.next() } else { Some(c) });
        }
        return Cow::Owned(out);
    }
    let end = rest
        .find(|c: char| c.is_ascii_whitespace() || c == '(')
        .unwrap_or(rest.len());
    Cow::Borrowed(&rest[..end])
}

/// `text`, which opens a comment, past that comment, nested ones and quoted
/// pairs within it included.
fn skip_comment(text: &str) -> &str {
    let (mut depth, mut escaped) = (0usize, false);
    for (at, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return &text[at + 1..];
                }
            }
            _ => {}
        }
    }
    ""
}

/// `content_type` with its `charset` parameter set to `charset`, every other
/// parameter as written.
pub(super) fn with_charset_param(content_type: &str, charset: &str) -> String {
    let mut parts = segments(content_type);
    let mut out = parts.next().unwrap_or_default().trim().to_owned();
    for param in parts {
        let is_charset = split_param(param).is_some_and(|(name, _)| is_charset_name(name));
        if !is_charset && !param.trim().is_empty() {
            out.push_str("; ");
            out.push_str(param.trim());
        }
    }
    out.push_str("; charset=");
    out.push_str(charset);
    out
}

/// The `;`-separated segments of `content_type`, its type then each parameter,
/// a `;` inside a quoted value or a comment not separating them.
fn segments(content_type: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(content_type);
    iter::from_fn(move || {
        let text = rest?;
        match find_outside(text, ';') {
            Some(at) => {
                rest = Some(&text[at + 1..]);
                Some(&text[..at])
            }
            None => {
                rest = None;
                Some(text)
            }
        }
    })
}

/// The parameter `param` split at its `=` into its name and its value; an `=`
/// inside a comment (`charset (a=b) = gbk`) separates nothing.
fn split_param(param: &str) -> Option<(&str, &str)> {
    let at = find_outside(param, '=')?;
    Some((&param[..at], &param[at + 1..]))
}

/// Where the first `delimiter` in `text` stands outside its quoted strings and
/// comments (RFC 2045 lets one stand between tokens, nested), inside which it
/// delimits nothing.
fn find_outside(text: &str, delimiter: char) -> Option<usize> {
    let (mut quoted, mut escaped, mut depth) = (false, false, 0usize);
    for (at, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted || depth > 0 => escaped = true,
            '"' if depth == 0 => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth = depth.saturating_sub(1),
            _ if c == delimiter && !quoted && depth == 0 => return Some(at),
            _ => {}
        }
    }
    None
}
