# elide-markup

[![Build](https://img.shields.io/github/actions/workflow/status/nvisycom/elide/build.yml?branch=main&label=build%20%26%20test&style=flat-square)](https://github.com/nvisycom/elide/actions/workflows/build.yml)

The markup format handlers, HTML and XML, and the character reference decoder
they read text with.

## Overview

HTML and XML differ in their parser and serializer but share the same
redactable units (text runs, attribute values, comments) and the same
bookkeeping. One engine reads both over `elide-codec`'s extract engine
(`ExtractedItem`, `ExtractStream`, `SourceAddresser`): it splits a document into
passages a reader takes in as one, decodes their character references (and an
attribute value's percent-encoded characters, as in `mailto:jane%40example.com`)
so detection reads what a reader sees, and writes back only the stretch of each
value a redaction changed, escaped for where it lands. Everything outside a
redaction stays byte-identical.

Before a document is read, it is rebuilt from an allowlist under the effective
hidden-content policy: each HTML element is copied only if it renders (in HTML,
or in the SVG and MathML a page embeds), with only the attributes it renders
with, and an XML document is copied as parsed without processing instructions,
its document type, or XInclude. Text and attribute values are copied as
written. Whatever is left out (scripts and other active content, event
handlers, remote loads, and anything the allowlist does not name, and, unless
the policy keeps them, comments, `<meta>` fields, and content never displayed)
is recorded by its content class, and an encoded document must be a fixed
point of the rebuild. HTML is read as a browser reads it — tag names and
attributes by the HTML tokenizer's rules, URLs and text by HTML's character
reference rules — and a document a browser would read differently from this
engine is refused.

What is kept is read as segments that say what they are: a comment, a form
field's value (`<input value>`, `<textarea>`, `<option>`), alternative text
(`alt`, `aria-label`, `aria-description`), or content never displayed (an
element marked `hidden`, a `<template>`, a closed `<dialog>`, a hidden
`<input>`) are segments of the body stream of their class, and an HTML
document's `<meta>` fields are a stream of its properties, one segment per
field named by it (`author`, `og:title`). A comment or a field redacted whole
goes with its markup.

`html_format()` and `xml_format()` are behind the `html` and `xml` features;
`elide-format`'s `FormatRegistry::with_builtin` wires the enabled ones in. With
no feature, the crate is only `decode_references` and the `CharacterReferences`
rules it decodes by, which a format that reads XML another way
(`elide-office`'s OOXML parts) decodes its text with.

## Documentation

See [`docs/`](../../docs/) for architecture, security, and API documentation.

## Changelog

See [CHANGELOG.md](../../CHANGELOG.md) for release notes and version history.

## License

Apache 2.0 License, see [LICENSE](../../LICENSE)

## Support

- **Documentation**: [docs.nvisy.com](https://docs.nvisy.com)
- **Issues**: [GitHub Issues](https://github.com/nvisycom/elide/issues)
- **Email**: [hello@nvisy.com](mailto:hello@nvisy.com)
