# elide-pdf

[![Build](https://img.shields.io/github/actions/workflow/status/nvisycom/elide/build.yml?branch=main&label=build%20%26%20test&style=flat-square)](https://github.com/nvisycom/elide/actions/workflows/build.yml)

The PDF codec for elide: decode a PDF for detection, and encode it back with
every detection redacted.

## Overview

A PDF holds its text as content-stream drawing operators, and its images and
attached files as streams of their own. Decoding first rebuilds the document
under the effective content policy, copying only what draws its pages,
its internal links, its outline, its attached files, and the hidden content
the policy keeps, each object with only the keys the PDF specification defines
for it; whatever it leaves behind (annotations, scripts, hidden layers, prior
revisions, private application data, and the document properties unless kept)
is recorded by its content class, so detection reads only what will ship. It
then yields each page's text, decoded glyph by glyph, the outline titles (class
`navigation`), the document properties when the policy keeps them (class
`properties`: each `/Info` entry and XMP value a segment of its own, named by
its key, `Info/Author` or `xmp:dc:creator[1]`), (with `render`) each scanned
page's render as an image for OCR, and surfaces every embedded image and
attached file as content of its own format for the registry to redact. A
property or outline title redacted to nothing is removed.

The rebuilt document is untagged: its structure tree carries alternate text
detection never reads, so alternate text is stripped and recorded. A form
field is flattened into its page, where its value is read and redacted as page
text; the interactive field is stripped. Annotations and comments are always
stripped and recorded. Embedded font programs are copied as stored. The XMP
packet, when kept, is written in a canonical form without the document's
identifiers, paths, or thumbnails; the properties declaring PDF/A, PDF/UA, or
PDF/X conformance are kept as they are.

Encoding deletes the detected glyphs from the content streams, keeping a
selectable text layer: a removed span closes up, and a covered one keeps its
place under a box of its color, writes the redacted images and files back, and replaces
a scanned page by its render as the document then draws it, with each region
redacted on it painted over. A scanned page is an image part like any other:
an orchestrator analyzes it only when an image pipeline is registered, and
passes it through untouched otherwise.
With the `render` feature and `RasterMode::Always`, every page is instead
rendered via PDFium and replaced by an image with the detected text painted
over. Redaction fails closed: a page that cannot be read, text that cannot be
located, or a part the document never surfaced refuses the whole document
rather than shipping anything unredacted.

The default build is pure Rust on `lopdf`, with no native dependency.

## Documentation

See [`docs/`](../../docs/) for architecture, security, and API documentation.

## Changelog

See [CHANGELOG.md](../../CHANGELOG.md) for release notes and version history.

## License

Apache 2.0 License, see [LICENSE](../../LICENSE). It bundles Adobe's CMap
resources through `hayro-cmap`, the metrics of Adobe's Core14 AFM files in
[`metrics.rs`](src/pdf/reader/font/standard/metrics.rs), and the Adobe Glyph List in
[`assets/agl`](assets/agl); their notices are in
[THIRD-PARTY-NOTICES.md](../../THIRD-PARTY-NOTICES.md).

## Support

- **Documentation**: [docs.nvisy.com](https://docs.nvisy.com)
- **Issues**: [GitHub Issues](https://github.com/nvisycom/elide/issues)
- **Email**: [hello@nvisy.com](mailto:hello@nvisy.com)
