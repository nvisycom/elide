# elide-wasm

[![Build](https://img.shields.io/github/actions/workflow/status/nvisycom/elide/build.yml?branch=main&label=build%20%26%20test&style=flat-square)](https://github.com/nvisycom/elide/actions/workflows/build.yml)

WebAssembly bindings that run the Elide detect-and-redact pipeline in a browser.

## Overview

A thin WebAssembly boundary over the Elide facade, exposed to JavaScript as a
fluent builder that mirrors the toolkit's own `Orchestrator`. A caller composes
a per-modality detect side — an `Analyzer` folding recognizers, enrichers, and
reconcile/filter layers — with an optional redact side — an `Anonymizer` folding
`Rule`s over `Operator`s — and adds each stage to an `Orchestrator` with `with`.
`Orchestrator.redact` then runs the pipeline over a blob, dispatching by the
format hint to the matching stage and returning the redacted bytes plus the
entities found. It carries no detection logic of its own; the whole pipeline is
the same one the native toolkit runs.

Every modality the browser can hand over as bytes is covered: text and tabular
(pattern and NER recognizers scan the decoded text or cells), image (its EXIF
metadata is scrubbed, and with an OCR enricher its rendered text is read and
matched regions blacked out), and audio (with an STT enricher its transcript is
scanned and matched spans silenced). Documents decode into those modalities:
DOCX, PPTX and XLSX into their text, cells and images, PDF into its page text
and images, and EML and mbox email into their header fields and the documents
their bodies and attachments are. Hidden content (document properties,
comments, EXIF, a message's transport trace) is stripped under the browser
build's default policy and reported in `Report.stripped`. A blob with no format
hint is recognized by its
leading bytes. The models the browser supplies — NER, an LLM, language
detection, OCR, STT — arrive as async JavaScript callbacks, each wrapped in a `Backend` that can be rate- and
concurrency-limited, fail over to another backend, or route by language, like
the toolkit's own backend decorators; the LLM recognizer renders the prompt and
places the model's answer, the callback only calls the model. Language
detection is a callback too, rather than compiled-in models that would make the
module several times larger; a caller can also assert the language with
`Orchestrator.withLanguages`, and language routes follow either.
Redaction has every operator but pseudonymization: replace, mask, truncate,
clamp, generalize a date, fake, hash, HMAC, encrypt, remove, cover, keep, drop
a row or column, blur, pixelate, and beep.

The pipeline is asynchronous, and in the browser its work is driven by the
page's own event loop rather than a Rust async runtime, so nothing here spawns
threads, opens sockets, or touches a filesystem. Only the parts of the toolkit
that compile to WebAssembly are pulled in — detection and redaction, the
plain-text, office, PDF, image, and WAV codecs; the
native codecs and engines (MP3 encoding, PDF rasterizing, in-process
OCR/STT/LLM models, the rig-based LLM clients) are left out of the browser
build, their models delegated to JavaScript instead. The rate limiter keeps
time with the page's own `performance.now()` and `setTimeout`. Without rasterizing, a PDF page whose text can't be
placed (in a font whose widths can't be known, or written vertically) is
refused, and a scanned page is redacted through its images, like any image.

The rich Rust objects stay in wasm memory behind the handles, and only the
config and the redaction result cross the boundary as data, typed through
generated TypeScript definitions so the browser code stays fully typed. Build
the package with `make wasm-pkg`; the in-browser demo that consumes it lives
alongside this crate and is published to GitHub Pages when a push to `main`
touches the wasm sources (or on demand via the workflow).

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
