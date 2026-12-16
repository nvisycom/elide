<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-text-dark.png" />
  <img src=".github/assets/logo-text.png" alt="Nvisy Elide" width="523" height="76" />
</picture>

**Composable, multimodal toolkit for detecting and redacting sensitive data.**

Find and remove PII and PHI across text, images, audio, and tabular data,
with a full audit trail for every entity.

[![Build](https://img.shields.io/github/actions/workflow/status/nvisycom/elide/build.yml?branch=main&label=build&style=flat-square)](https://github.com/nvisycom/elide/actions/workflows/build.yml)
[![Security](https://img.shields.io/github/actions/workflow/status/nvisycom/elide/security.yml?branch=main&label=security&style=flat-square)](https://github.com/nvisycom/elide/actions/workflows/security.yml)
[![License](https://img.shields.io/badge/license-Apache%202.0-blue?style=flat-square)](LICENSE)

[**nvisy.com**](https://nvisy.com) · [**book**](https://nvisycom.github.io/elide/) · [**docs.nvisy.com**](https://docs.nvisy.com) · [**live demo**](https://nvisycom.github.io/elide/demo/)

</div>

Elide gives you the pieces (recognizers, deduplication, validation, redaction
operators, and format codecs) and you wire them into your own document flow.
It is the toolkit layer only: the orchestrating runtime and the gateway server
live in separate projects.

> [!WARNING]
> **Active development: API not stable.** This project is under active
> development. Public APIs, configuration shapes, and on-disk formats may change
> without notice between releases. Pin a specific commit if you depend on this
> in production.

## Features

**Multimodal**  
One entity model spanning text, images, audio, and tabular data, so a recognizer or operator written once serves every format.

**Detection**  
Regex, dictionary, and checksum recognizers with validators, plus NER and LLM/VLM recognition. Language, OCR, and speech enrichers feed the text they produce back into the same pipeline.

**Context-aware scoring**  
Nearby keywords lift ambiguous matches, and overlapping findings reconcile into one deduplicated entity set.

**Redaction operators**  
Mask, replace, truncate, HMAC, hash, generalize, or clamp text; blur, pixelate, or black out image regions; silence or beep audio; drop rows and columns. Reversible encryption and pseudonymization round-trip.

**Format codecs**  
Read and rewrite TXT, CSV, JSON, XML, HTML, PDF, DOCX, PPTX, XLSX, email (EML, mbox), images (PNG, JPEG, TIFF), and audio (WAV, MP3), changing only the redacted spans and the hidden content sanitization strips (an email's transport trace and identifiers, an mbox's envelope lines), and leaving every other byte intact. A cover's mark a charset lacks is drawn as `#`. Plain text or CSV a redaction leaves holding any other character its charset lacks moves to UTF-8 whole when a content type can declare it, so its unchanged characters past ASCII change bytes too, and is refused without one; a markup comment holding one is always refused.

**Provenance-first**  
Every entity carries its full audit trail of how it was found, scored, and hidden, and the trail verifies.

Everything is feature-gated: take only the modalities, recognizers, and codecs
you need.

## Try it

A [live demo](https://nvisycom.github.io/elide/demo/) runs the pattern-and-dictionary
detection and redaction pipeline compiled to WebAssembly, entirely in your
browser: paste text, redact it, and nothing you type leaves the page. The source
is [`crates/elide-wasm`](crates/elide-wasm); build it locally with `make wasm-demo`.

## Documentation

[The Elide Book](https://nvisycom.github.io/elide/) is the guide: installation,
a first redaction, and a chapter for each part of the toolkit. Build it locally
with `mdbook build book`.

[`docs/`](docs/) develops the conceptual architecture, one document per stage
of a document's path through the toolkit.

| Document                       | Subject                                                    |
| ------------------------------ | ---------------------------------------------------------- |
| [Ingestion](docs/INGESTION.md) | Raw bytes to a typed, addressable handle: format resolution, streaming, and coordinate promotion. |
| [Detection](docs/DETECTION.md) | Composing rule-based, statistical, and generative recognizers into one annotation set. |
| [Redaction](docs/REDACTION.md) | Turning entities into concrete rewrites: operator kinds, leak profiles, and the reversible boundary. |
| [Comparison](docs/COMPARISON.md) | How Elide relates to Presidio: shared model, architectural differences, and an honest account of where each is ahead. |

API documentation lives at [docs.nvisy.com](https://docs.nvisy.com).

## Project

- **Changelog**: [CHANGELOG.md](CHANGELOG.md) for release notes and version history
- **Contributing**: [CONTRIBUTING.md](CONTRIBUTING.md)
- **License**: Apache 2.0, see [LICENSE](LICENSE)

## Support

- **Documentation**: [docs.nvisy.com](https://docs.nvisy.com)
- **Issues**: [GitHub Issues](https://github.com/nvisycom/elide/issues)
- **Email**: [hello@nvisy.com](mailto:hello@nvisy.com)
