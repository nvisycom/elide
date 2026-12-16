# Feature flags

Always compiled in are the document pipeline (the `Orchestrator`, `Report`,
review, and the `FormatRegistry`), serialization, the `Text` modality, and the operators with no dependency of their own. The rest is
behind features, so a build compiles only the recognizers, modalities,
formats, and operators it uses. The defaults are `pattern`, `ner`, and `llm`;
set `default-features = false` to drop them.

## Recognizers and enrichers

| Feature | Enables |
|---|---|
| `pattern` (default) | `PatternRecognizer`: regexes, dictionaries, and validators |
| `ner` (default) | `NerRecognizer` |
| `llm` (default) | `LlmRecognizer` and its prompts |
| `llm-rig` | `RigBackend`, for hosted and local LLMs; enables `llm` |
| `llm-jinja2` | `Jinja2Prompt`, prompts from templates; enables `llm` |
| `lingua` | Language detection, with no languages compiled in |
| `lingua-common`, `lingua-all` | Language detection for common languages, or all of about 75 |
| `ocr` | `OcrEnricher`; enables `image` |
| `stt` | `SttEnricher`; enables `audio` |
| `mocks` | A `MockBackend` for NER, LLM, OCR, and speech-to-text, for tests |
| `test-util` | Ready-made documents for tests, under `test_util::{office, image, pdf, audio}` for each enabled format |

## Modalities

Text, which also carries a document's properties and comments when they are
kept, is always available. The others come with their codecs, or on their
own:

| Feature | Enables |
|---|---|
| `image` | The `Image` modality and its operators |
| `audio` | The `Audio` modality and its operators |
| `tabular` | The `Tabular` modality and its operators |

## Codecs

| Feature | Enables |
|---|---|
| `codec-txt`, `codec-json`, `codec-html`, `codec-xml` | Text formats; all four as `codec-text` |
| `codec-csv`, `codec-xlsx` | Tabular formats; both as `codec-tabular` |
| `codec-docx`, `codec-pptx` | Office documents; both as `codec-ooxml` |
| `codec-pdf` | PDF text layers |
| `codec-pdf-render` | PDF page rendering; needs the PDFium library at run time |
| `codec-eml`, `codec-mbox` | Email messages and mailboxes; `codec-mbox` turns on `codec-eml` |
| `codec-png`, `codec-jpeg`, `codec-tiff` | Images; all three, with `ocr`, as `codec-image` |
| `codec-wav`, `codec-mp3` | Audio; both, with `stt`, as `codec-audio` |
| `codec-sniff` | Recognizing binary formats by their first bytes |

## Operators

The operators without dependencies of their own (`Keep`, `Remove`, `Cover`, `Replace`,
`Mask`, `Truncate`, `Clamp`, `Pseudonymize`, and those of each enabled
modality) are always available. The rest are opt-in:

| Feature | Enables |
|---|---|
| `operator-sha2` | `Sha2Hash` |
| `operator-hmac` | `HmacHash` |
| `operator-aes` | `AesEncrypt` |
| `operator-datetime` | `GeneralizeDate` |
| `operator-fake` | `Fake` |

## Backend decorators

Either of these features also brings `BackendExt` and `BatchChunked`, which
need no dependency of their own.

| Feature | Enables |
|---|---|
| `ratelimit` | `ConcurrencyLimited` and `RateLimited` |
| `routing` | `LanguageRouted` and `FallbackRouted` |

## Serialization

Entities, configuration, and reports always implement `Serialize` and
`Deserialize`.

| Feature | Enables |
|---|---|
| `schema` | JSON Schemas for them through `schemars` |

The provider features of `RigBackend` (`openai-gpt`, `anthropic-claude`,
`google-gemini`) and the `ocrs` OCR engine are features of `elide-llm` and
`elide-image`: depend on those crates directly to enable them.
