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
value a redaction changed, escaped for where it lands.

Before a document is read, it is rebuilt from an allowlist under the effective
hidden-content policy. HTML is parsed as a browser parses it (html5ever, with
script on) and decided on as the tree a browser builds: each element is kept
only if it renders (in HTML, or in the SVG and MathML a page embeds), with only
the attributes it renders with, and the tree is written back canonical
(references normalized, attributes quoted and written once, every element
closed). An XML document is copied as parsed without processing instructions,
its document type, or XInclude. Whatever is left out (scripts and other active
content, event handlers, remote loads, and anything the allowlist does not
name, and, unless the policy keeps them, comments, `<meta>` fields, and content
never displayed) is recorded by its content class, and an encoded document must
be a fixed point of the rebuild: an HTML one parses back to the tree that was
decided on.

What is kept is read as segments that say what they are: a comment, a form
field's value (`<input value>`, `<textarea>`, `<option>`), alternative text
(`alt`, `aria-label`, `aria-description`), or content never displayed (an
element marked `hidden`, a `<template>`, a closed `<dialog>`, a hidden
`<input>`) are segments of the body stream of their class, and an HTML
document's `<meta>` fields are a stream of its properties, one segment per
field named by it (`author`, `og:title`). A comment or a field redacted whole
goes with its markup.

`html_format()` and `xml_format()` are behind the independent `html` and `xml`
features, each a dialect over the shared engine (html5ever for HTML, quick-xml
for XML); `elide-format`'s `FormatRegistry::with_builtin` wires the enabled ones
in. With no feature, the crate is only `decode_references` and the
`CharacterReferences` rules it decodes by, which a format that reads XML another
way (`elide-office`'s OOXML parts) decodes its text with.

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
