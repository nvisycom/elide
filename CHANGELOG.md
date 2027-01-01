# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

#### Toolkit

- Multimodal detection-and-redaction toolkit for PII/PHI across text, tabular
  data, images, and audio, and the hidden content documents carry
- The `elide` facade always carries the document pipeline: the orchestrator,
  reports and review, the format registry, serde, and the text modality.
  Features add recognizers, modalities, formats, operators, and backend
  decorators, and the inner crates' optional engines (`llm-rig` for the
  `RigBackend` and every provider it reaches, `ocrs` for the OCR engine), so a
  caller never depends on an inner crate to enable one
- The `Orchestrator` sits at the crate root; what it produces lives in
  `report` and `review`, and the `Schema` that reads any of it back from its
  serialized form in `schema`. A report covers one document:
  `analyze`, `re_analyze`, `anonymize_with`, `anonymize`, and `read` each take
  one `&mut Document`. A `DocumentLoader` decodes what a document holds
  (`Decoded`), and only `Format::decode` makes it a `Document`, recording its
  source, the digest of its bytes and the hidden-content policy it was decoded
  under (`Document::source`), so every document has one. The report and its
  artifact set carry it (`source`). Applying a report, or re-analyzing with an
  artifact set, made from another document (other bytes, or the same bytes
  under another policy) is refused with `ErrorKind::Mismatch`
  (`Report::covers`, `Artifacts::covers`), as is a review made against another
  report or an earlier version of this one
- Every detected entity carries a tamper-evident audit trail: the recognizers
  that found it, how overlapping findings were reconciled, confidence
  adjustments, reviewer decisions, the operator picked to hide it, and the
  redaction applied, verifiable as a hash-linked DAG. Each event names who
  acted, in its own payload and typed to what can act there: the component
  (with its version) for a recognition, a reconciliation, a drop, or an
  operator's pick, the reviewer for an inclusion or a decision; an
  annotation names no one, and `AuditEvent::actor` reads any of them
- A trail read back from JSON verifies whatever parser read it: confidences,
  thresholds, calibration multipliers, and normalized boxes are kept in whole
  millionths and image coordinates in thousandths of a pixel, the steps of a
  `FixedScale`. A box is rounded outward to those steps, so it still covers
  every pixel the original touched. A multiplier is capped at `1e6`, past
  which every factor scales every score the same
- Audit hashes, and the digests a stored report, review, or artifact set is
  checked against, cover values through `AuditHash`: a stable byte encoding
  that every location, audit payload, and enrichment artifact implements and no
  float does, written through a public `AuditHasher`. `#[derive(AuditHash)]`
  writes a struct's fields in order, or an enum's tag and then its fields
- A stored artifact that serializes to `null` reads back as itself
- A text location is a span found over decoded text or a reviewer's mark,
  each a `kind`-tagged shape that admits no other field, so a value on the
  wire reads as exactly one of them; a page, in text and image locations
  alike, is numbered from 1
- Recognizers, enrichers, redaction operators, detection layers, fusion
  scorings, reconcilers, and codec streams are each a `Component` with one
  name-and-version identity (`ComponentId`), recorded in the audit trail; a
  stream is named after its format, and a format is looked up by its
  `FormatId`; `#[derive(Component)]` takes the identity from the crate, fixed
  attributes, a name field, or a wrapped component
- Recognizers, enrichers, redaction operators, backends, codec loaders and
  streams, and vaults are native async traits: an implementor writes `async fn`
  with no macro, and every call's future is `Send`. A recognizer or operator
  shared behind an `Arc` is one itself. One chosen at run time is held as a
  `Box` or `Arc` of `dyn DynRecognizer`, `DynEnricher`, `DynOperator`, or
  `DynReversibleOperator`, which is one again
- Every backend response names the model that produced it, so an entity
  found by a model is attributed to the model that answered its request,
  through language routing and failover alike
- A backend request owns its payload, which costs a reference count: a
  modality's data is shared, not copied. A request can be kept, retried, or
  handed to a task
- WebAssembly bindings (`elide-wasm`) that run the detect-and-redact pipeline
  in a browser, over every format but MP3; a blob with no format hint is
  recognized by its leading bytes, and a PDF's text is located on its page.
  NER, LLM, language detection, OCR, and STT models are JavaScript callbacks
  behind a `Backend` with rate and concurrency limits, failover, and language
  routes, and every redaction operator but pseudonymization is available.
  Each entity reports the text it matched, its span in UTF-16 as well as
  bytes, the recognizers (with their versions) and models that found it,
  the operator that redacted it, and, for an entity detection dropped, which
  layer dropped it and the entity it lost to. A failure throws an
  `ElideError` whose `kind` names the toolkit's error kind as it serializes
  (`"configuration"`, `"mismatch"`, …)
- The rate limiter runs on wasm32, on the browser's clock and timer

#### Formats

- Codecs for TXT, JSON, CSV, HTML, XML, DOCX, XLSX, PPTX, PDF, EML, mbox, PNG,
  JPEG, TIFF, WAV, and MP3, each behind its `codec-*` feature (`codec-eml`,
  `codec-mbox`, and so on), registered in a `FormatRegistry` resolved by
  extension, MIME type (matched by its essence, its parameters aside), or
  content sniffing; `FormatRegistry::decode` falls back to the content type
  when no format is registered for the extension, then to the extension of
  the filename the content carries
- An XLSX workbook's number cells are surfaced beside its text cells: a number
  as written, and a date (a number its cell's style shows as a date, counted
  from the workbook's 1900 or 1904 epoch) as its ISO 8601 date, so a date
  pattern finds it. A redacted cell is written back as a number while its new
  text still reads as one (a date to the day or finer as its serial number,
  keeping its style), and as text otherwise, so a date generalized to its year
  reads `1987`
- Embedded documents (an image in a DOCX, a file in a PDF) are decoded as
  parts of their container, under their parent's policy, and analyzed and
  redacted through the pipeline registered for their modality; an embedded
  document nothing was redacted in keeps its original bytes, and an embedded
  file no codec can read is removed
- Optional PDF page rendering via the native PDFium library (`pdf-render`
  feature), which redacts a page from its render: the page is rendered, the
  image pipeline detects on what it shows (OCR) and redacts it, and the page
  is replaced by that render with its redacted embedded images. Scanned pages
  are redacted this way, and so are pages that draw text whose glyphs can't be
  placed, in a font whose widths can't be known or written vertically (without
  the feature, or under `RasterMode::Never`, such a page is refused); `RasterMode::Always` redacts every page this way at
  its configured DPI, never reading the text layer. A page replaced by its
  render that no image pipeline read is refused rather than shipped
  unredacted
- Text formats (TXT, CSV, JSON, HTML, XML) read any charset a decoder supports
  and write it back as read, byte-order mark included: the charset is taken from a byte-order
  mark, the content type's `charset`, the document's own declaration (HTML's
  `<meta>`, the XML declaration), UTF-8, or else a guess from the bytes, which
  the report records. A character a redaction writes that the charset lacks
  is escaped by its format where it lands: a character reference in HTML and
  XML text and attributes (closing a CDATA section around it), a `\u` escape
  in a JSON string. Where there is no escape (plain text, CSV, a markup
  comment), a cover's mark is drawn as `#` when the charset has no `█`
  (`Charset::drawn`). Plain text or CSV still holding a character the
  charset lacks moves to UTF-8 when a content type can declare it, and is
  refused otherwise; a markup comment holding one is refused, as its
  document's own declaration would disagree with the bytes. Text in a
  guessed charset, with no content type, is refused when what a redaction
  leaves would be guessed as another (UTF-8 its bytes are now valid as).
  Bytes invalid in their charset, or a charset no decoder reads, are refused.
  A source reference (a finding's, a reviewer's mark, or the key or element
  name a boost points at) addresses the bytes as they came, not the UTF-8
  the format reads: past the byte-order mark, a character read from several
  bytes addressed whole (`Charset::offsets`, `extract::ReadFrom`,
  `SourceAddresser::in_source`)
- Email (EML and mbox): a message's header fields a reader shows are text
  (but for `Date` and `Resent-Date`, kept as written until #469), each body
  and attachment is an embedded document redacted by its format, and a
  forwarded message is read as a message again. Header items are read from the
  field's raw bytes and mapped back onto them, and a redaction writes over only
  the stretch it changed. A redacted address is written as a stand-in that stays
  a valid address. A text body is handed to its format in the charset it
  declares, multi-byte ones (Shift_JIS, ISO-2022-JP, GBK, Big5, EUC-KR)
  included, and its `Content-Type` follows the charset it comes back in.
  Encrypted mail is refused, and so is an opaque S/MIME signature, which
  cannot be unwrapped; a signed part is unwrapped to what it signs, a
  multipart's preamble and epilogue are taken out, and of a
  `multipart/alternative` only the HTML version a reader shows is kept (every
  version is kept when none holds HTML). The transport trace
  (`transport`), the mailer, and the organization are metadata,
  kept when the policy keeps it. Message
  identifiers, signatures, and every other header field no reader shows are
  always stripped, but for those MIME needs: a part's type and transfer
  encoding, the `Content-ID` its `cid:` links resolve to, and in a
  `multipart/related` the `Content-Location` its HTML places a part by, and
  a `start` naming its root (one naming none is stripped). Each mbox message
  is read as an EML, its envelope written neutral unless metadata is kept.

#### Detection

- Pattern-based detection with regex and dictionary recognizers, post-match
  validators (Luhn checksum, SSN format), and built-in dictionaries for
  nationalities, religions, currencies, cryptocurrencies, and languages
- Language detection, and keyword-boost context enhancement over the in-text
  window and out-of-band hints (a column header, a JSON key)
- LLM/VLM-mediated recognizers (text NER and image VLM) over a pluggable rig
  backend; a provider's configuration refuses fields it does not have
- Speech-to-text and OCR enrichers that make audio and images text-recognizable
- An `Analyzer` per modality that runs enrichers, then recognizers, then the
  layers that fuse, arbitrate, subsume (drop a finding nested in one at least
  as confident), and threshold their findings, then restricts them to the
  request's catalog; every entity it drops stays in the analysis
  and the report, suppressed, its trail holding a `Dropped` event naming the
  component that dropped it and the entity it lost to, which records the
  loser's id in turn, so a reviewer can read why a finding is missing and
  confirm it. A layer is a middleware over the layers added after it, the
  catalog innermost: it records its decisions in a `LayerOutput` and hands
  them to `Next`, which runs the rest and returns their `Outcome`. A
  `DiscardLayer` leaves drops out: everything the layers inside it drop
  (`DiscardLayer::all()`, first to cover them all), or one layer's
  (`DiscardLayer::of`), such as what the catalog drops
  (`DiscardLayer::out_of_scope()`), but for an
  entity a retained drop lost an overlap to, which stays so the loser's
  trail resolves; recognizer decorators `resilient`, `chunked`, `escalating`, and
  `calibrated`, the last scaling a recognizer's confidence by a multiplier for
  it and per label, each applied by method through `RecognizerExt`
- A caller's `Scope` names the entity types to detect (an empty catalog
  detects nothing), the asserted languages and jurisdictions, and free-form
  document tags, purpose, and audience

#### Review

- A `Report` and an `AppliedReport` are read the same way, through `parts()`, a
  `Parts` view keyed by `PartId`, each part's path in the document (the
  document's own content at `PartId::root`, the empty path): `get` returns a
  typed `Part` (`entities`, `entity`, `suppressed`, `unsuppressed`), `entity`
  finds an entity by id in any part, `find` finds one by id alone without naming
  its modality, `ids` lists each part with its modality in path order (a part
  before the parts nested in it), `entities` walks every part's entities without
  naming their modality, each a `PartEntity` (its part, its modality, and the
  entity, serialized as `{ id, modality, entity }` with the entity as the report
  writes it and described by `Schema::part_entity_schema`; the entity read as an
  `EntityView`: id, label, the kind of hidden content it is when flagged (as
  `Entity::content_kind` reads it), confidence, coreference, whether detection
  dropped it and whether it is suppressed, and each audit event's
  `AuditKindTag`, actor, the label it names, the pattern or model that
  matched, a reviewer's decision, confidence, timestamp, and attribution, read
  as walked, over the whole trail, along the entity's line, or as its
  detections: each recognition, flagged item, or reviewer's inclusion fused
  into it), `reviewers` names every reviewer who included an entity or decided
  about one, `stripped` and `stripped_from` read the hidden content stripped,
  `charsets` the charset each text part not in UTF-8 was read in, and
  `unanalyzed` each part no pipeline analyzed, with its modality, passed
  through as it was. A report records what its last walk saw
  (`policy`, `format`, and the engine's version, `engine`) and how far its
  analysis reached: the labels the request put in scope (`in_scope`, its
  vocabulary, not what anything could find), each modality analyzed with the
  recognizers and enrichers that ran (`analyzed`; a modality with none had
  nothing search it), and the parts left unanalyzed. Only an analysis records
  coverage, and applying the report carries it as it was. Its digest covers all
  of them
- A reviewer's decisions are a `Review`, made against one version of a
  report and applied by `Orchestrator::review`: `include`, `relabel`,
  `relocate`, `suppress`, `suppress_within`, and `confirm`, each with its
  `because`. A suppression and a confirmation are opposite verdicts on an
  entity, and the latest on its trail decides whether it is redacted, so a
  confirmation takes back an earlier suppression. `review` takes the actor,
  the reviewer as the deployment authenticated them, and records each edit
  on the trail naming them: an include as the `Included` event that starts
  its entity, and every other edit as a `Manual` decision with what it set.
  The review applies whole or not at all, only to the report version it was
  made against, so a review that changes the report cannot be applied twice
  or replace a newer one. A region suppression spares what the region
  covers, by span, by raw bytes, or by rendered boxes, so a reviewer's mark
  can clear what it encloses
- A `Report` is `Clone`, id included, so a review made of it applies to the
  copy as well: apply one to a clone to see what it would make of the report
  without applying it to the original
- A `ReviewPolicy` decides which edits a review may make, shown each as a
  `ProposedEdit`: what it does (a `Decision`), the entities whose redaction it
  narrows, and its actor and reason. The standard policies each check one
  thing, `Protect` (labels no edit may suppress, relabel, or relocate) and
  `RequireReason` (to narrow), and combine with `and`; a closure is a policy
  too. A refused review fails with `ErrorKind::Refused`
- `Orchestrator::read` reads the data at locations in any part of a document,
  embedded ones included, such as what each entity covers before
  `anonymize_with` changes it
- `Orchestrator::pick` records on every entity the operator `anonymize_with`
  will apply, as a `Selected` event, so a review can show the plan before
  anything is applied. Applying records a `Redacted` event naming the
  `Selected` event it ran and how much what it wrote leaks, which `verify`
  rejects when leakier than the selection allows
- A reviewer can mark text by where it sits rather than by span: raw bytes in
  a part (DOCX, PPTX, HTML, XML, JSON, TXT) or a region of a rendered
  PDF page. Applying the report resolves each mark to the text it covers
- Applying a report returns an `AppliedReport`, the record of what was
  redacted: read-only, so it is never reviewed or applied again, and
  `#[must_use]`, so dropping it is a warning. It serializes as a report does
  and reads back only as an applied report, against its own digest
- `AuditLog::visibility`, and `EntityView::visibility` for an entity read
  without its modality, say what redaction's output does with an entity:
  `Withheld`, with the selection that hid it and how much what replaced it
  leaks; `Kept` by a selection that leaves it as it was; `Suppressed` by a
  reviewer; `Dropped` by detection; or `Unchosen`, with no operator chosen. A
  finding is judged by what was written in its place, and only a redaction of
  its current selection counts: a later decision to keep it writes no
  redaction, so an earlier one hides nothing. What a deployment hands out with
  a redacted document, such as a certificate, it builds from the applied
  report
- Audit events record what each decision set: a recognition its label and
  location, a fusion the merged location, a redaction the location it wrote.
  The crate-level `audit` module holds the trail (`AuditLog`, `AuditEvent`,
  `AuditKind`), and each event's payload sits in the module of the stage
  that records it: `recognition`, `detection`, `review`, and `redaction`.
  The stated reason behind a redaction is `redaction::Attribution`
- An `Entity` is its audit trail: everything it says (label, location,
  confidence, recognized range, language, coreference, suppression, the
  operator picked and applied) is read along the trail's `line`, from its
  origin to its tip, through its own history and not the ones a fusion
  absorbed. It starts from an `Origin`, at a confidence: a recognition
  (`Pattern`, `Model`, `Flagged`) or a reviewer's `Included`, each naming
  who found what (`Entity::new(confidence, pattern)`, or `Entity::with_id`
  for an id chosen beforehand). It is read through accessors, its label,
  location, confidence, coreference, language, and recognized range together
  as an `EntityState` (`Entity::state`), which serializes as the entity does
  between its `id` and its `audit`, and changes only by recording an event
  (`record`, `record_manual`, `fuse`, `annotate`). A
  `Manual` decision is a verdict (`Suppress`, `Confirm`) or an amendment
  (`Relabel`, `Relocate`); an event that starts an entity changes nothing
  when it follows its origin. A recognition records where it matched in the
  text it read (`recognized_range` on `Pattern` and `Model`). What becomes
  known about an entity after its origin is an `Annotated` event: a chunk's
  finding placed in its document (`lift`), a window's range shifted into the
  full text, its language, or its coreference cluster. `Entity::from_trail`
  rebuilds an entity from its trail, and one read back whose fields disagree
  with its trail is refused. `Entity::digest` is its id and trail tip
- A report, applied report, review, or artifact set reads back only against
  the `digest` it had when it was written, kept where its carrier cannot
  change it. A digest names the kind of value it covers; a report's covers its
  id, its source, every entity's fields and audit trail, by part and entity
  id, and the hidden content stripped and the charsets text was read in, which
  are read back with it; a review's
  the report version it was made against and every edit; an artifact set's its
  source and every artifact as serialized. `Schema::read` checks it, and
  `read_unchecked` skips the check by name. A downstream value is read the
  same way by implementing `Stored` (its name, the fields its digest covers,
  and how it parses through a registry), and described by implementing
  `StoredSchema`; `digest` is the digest `read` checks. A value nested in it
  reads under the same registry, in place through `Schema::seed`, or held as a
  `SchemaPending` read once the schema is at hand (a self-describing format).
  A localized label writes its locales sorted by tag, so a digest over it
  holds. An `AuditDigest` reads back from its hex (`parse`) or its 32 bytes
  (`from_bytes`)
- A `Schema` registers any `SerdeModality` under its name, which is unique:
  registering another modality type under a name already taken panics. With
  the `schema` feature it describes what it reads: `Schema::json_schema` is
  the JSON Schema of a report, applied report, review, artifact set, or
  downstream `StoredSchema` value with an arm per registered modality, each a
  named schema (`TextReportPart`) that an OpenAPI `discriminator` on
  `modality` maps to. The `JsonSchema` impls describe `Schema::builtin`, every
  modality compiled in. A schema's descriptions are written for API clients:
  where a type's, field's, or variant's rustdoc is written for Rust, it
  carries its own description, in wire names
- An `Artifacts` holds only parts that were enriched or restored. A
  modality with nothing to enrich has `NoArtifact`, a type with no values, so
  it never has an entry. `Artifacts::is_empty` tells whether a
  set holds any part without serializing it
- Every `Report` has an id, a UUIDv7 minted when it is created and kept across
  reviews and round trips, so two reports with the same findings never share
  a digest
- Applying a report fails closed: a part with entities that no registered
  pipeline can apply, or that names no part of the document, a mark the
  document cannot place, and a location a stream cannot read or write are
  each an error rather than content left unredacted

#### Redaction

- Redaction operators for text (replace, mask, hash, HMAC, encrypt, truncate,
  clamp, date generalization, pseudonymize), tabular cells (drop row, the
  header row included; drop column), images (blur, pixelate), and audio
  (beep), selected per entity by an `Anonymizer`'s ordered rules;
  `Cover` and `Keep` serve every modality, and `Remove` every one that can
  make a value vanish (an image can't lose its pixels, so it has none):
  `Remove` leaves nothing that marks where a value was, `Cover` hides it in
  place and keeps its extent (one `█` per character in text, a box over a
  PDF's text, its glyphs deleted and the text after them kept in place, a box
  in an image, silence in audio), the box drawn in a color of the rule's choosing,
  black by default, and `Keep` writes nothing, so a kept entity is left
  exactly as it was in every format and is recorded as selected, not redacted
- Secret keys are wiped from memory when dropped: the keys a `KeyProvider`
  supplies, the HMAC and AES-GCM state derived from them, the keys the wasm
  `hmac` and `encrypt` constructors take (a rejected one too), and an LLM
  provider's API key
- Each operator declares a `LeakProfile`, what its output leaves of the value:
  `Irrecoverable`, `Partial`, `Recoverable` (given a key, a vault, or a
  candidate list against a hash), or `Exposed`, the value as it was, which
  `Keep` and a `Replace` template with `{value}` leave, and `Clamp` declares,
  as it passes an in-range value through. An operator with a fallback
  declares the leakier of its two. `Operator::anonymize` returns a
  `Treatment`, what to write with how much it leaks: the side of a fallback
  that ran, and for `Clamp`, exposed in range and partial when bucketed
- `GeneralizeDate` (feature `operator-datetime`) reduces a date to a
  `DateGranularity` (`Year` down to `Second`), read in the first of its
  `DateSyntax`es that reads it (ISO 8601 by default, with any time separator,
  offset, or `Z`; month-first and day-first slash dates when named,
  `with_syntaxes`) and written back in that syntax's form, never filling in a
  part the date does not have
- A format's named fields say what kind of value each holds (`FieldKind`),
  which surfaces the field's stored text and reads a redacted text back as what
  the format writes, or as nothing, when the field is removed. A format defines
  its own kinds or takes a `StandardKind` (text, a date or time in the forms its
  syntax writes, a number, or fixed, such as a coordinate), each built from
  `TimestampForm` and `NumberForm`. A redacted field takes back only a value of
  its kind, written in the format's own syntax, or is removed: Office `created`/`modified` in
  W3CDTF, a typed custom property as its `vt:` type (an integer or float within
  its range, a decimal without an exponent, a `date` or `filetime` within the
  years its type counts and 14:00 of UTC), an EXIF `DateTimeOriginal` as a full
  timestamp, a PDF's `CreationDate` and `ModDate` as PDF dates and its XMP dates
  in ISO 8601, an ID3 timestamp, and a WAV's `ICRD`. A date is surfaced in ISO
  8601 whatever syntax its format writes, so a recognizer or operator that reads
  dates reads every format's dates alike
- Coreference-aware pseudonymization with a vault for stable replacements, and
  a `Deanonymizer` for reversible operators
- Every pipeline's anonymizer erases a flagged entity no rule covers, so
  flagged hidden content is never kept for want of a rule

#### Hidden content

- Every piece of content has a `ContentKind` (`body`, `properties`,
  `comment`, `revision`, `script`, `thumbnail`, ...), named by what it is
  rather than the format that carries it, visible or hidden, all in
  `elide::content`. Visible content is always scanned; a per-document
  `HiddenContentPolicy` sets each hidden kind (`with_kind`, `with_kinds`,
  with `ContentKind::METADATA` and `ContentKind::COLLABORATION` for the usual
  groups), and every other through its default, to a `ContentDisposition`:
  `Strip` (the default), `Scan`, or `Flag`. Its JSON Schema names only the hidden
  kinds, and a policy naming a visible one is refused
- Each format declares the kinds it can surface (`Format::with_surfaces`),
  every format surfacing its body, and the policy is resolved against them
  at decode into an
  `EffectiveContentPolicy`, the only policy a format reads: what it cannot
  keep, and anything that runs, signs, or no codec reads, is stripped
  whatever was asked. Every encode checks the output carries nothing the
  effective policy strips, and a document with structure its codec does not
  recognize is refused
- Kept hidden content is a stream of its kind, or segments (chunks) of
  their own kind, each optionally named by an id (`dc:creator`,
  `GPSLatitude`) and labelled by what it holds. Under `Scan` it is detected
  like visible content, and a labelled segment whose label the catalog
  declares is an entity too; under `Flag` every segment is an entity whatever
  the catalog declares, labelled by its label or its kind's reserved
  `hidden:<kind>` label, recorded as a `Flagged` audit event naming its
  kind and segment, which `Entity::content_kind` reads. A segment redacted whole
  removes the unit it stands for: the property, tag, header, comment, or
  tracked deletion
- A document's properties are text: an image's EXIF fields, an office
  document's core, app, and custom properties, a PDF's document information
  and XMP, an audio file's ID3 and RIFF INFO tags, and an HTML page's
  `<meta>` fields are a text stream of kind `properties`, one segment per
  field, redacted by the text pipeline
- Every stripped item is recorded on the `Report` (`parts().stripped()`) by
  part, kind, count, and who stripped it (`StrippedBy::Policy` or
  `StrippedBy::Format`), and each part by its kind (`parts().kind(id)`,
  `Part::kind`), written on the part's entry as `kind`, left out for the
  body
- Hidden content the policy keeps in a stream no registered pipeline
  analyzes is refused rather than passed through
- A document's source digest counts its policy by what it asks of each
  kind, so two policies written apart that ask the same digest alike
- A modality says whether its chunks are segments (`Modality::SEGMENTED`)
  and where a whole segment is (`Modality::segment_location`); a modality an
  orchestrator registers says how flagged content in it is erased
  (`EraseFlagged`), which `SerdeModality` requires
- When an image's properties are kept, only the EXIF tags a surfaced field is
  read from stay, and an EXIF tag goes with its group when another of the
  group is redacted; a kept thumbnail is rebuilt from the redacted pixels
- PDF: decode rebuilds the document, copying only what draws its pages, its
  internal links, and its attached files: page content is re-encoded through
  the operator set (hidden layers, marked-content property lists, inline
  images, and undefined operators cut), every resource is copied with the
  keys its kind defines and its values resolved, each value only where its
  kind can hold it (so no string rides in a number's place, and a file path
  wherever it is given is recorded, not copied), a resource no page draws is
  left behind, a visible form field's appearance is drawn into its page (with
  its annotation's blend mode and opacity) so its answer is detected like any
  text, and what the rebuild does not copy is recorded by category; encode
  checks its output and refuses one a rebuild would change. A document
  encrypted with a user password, or whose attached files are encrypted under
  a crypt filter of their own, is refused; attached files get neutral names;
  every image, stencil masks included, is surfaced to the image pipeline
  wherever it is drawn from, and one that cannot be (fax, JBIG2, inline
  images, external data) is removed rather than shipped unscanned; text in a
  tiling pattern, a form or a soft mask's group is detected and deleted like
  the page's, and the kerning beside a deleted glyph is zeroed; a glyph
  reads as its font's `/ToUnicode` gives it, ahead of its encoding, as a
  viewer reads it, and a `/ToUnicode` the reader cannot parse is dropped; text a
  font maps to a presentation form (a Kangxi radical, a ligature, an Arabic
  presentation form, a CJK compatibility ideograph) is read as the text it
  writes, and the output's `/ToUnicode` CMaps map it the same way, so copy
  and search in a viewer give that text; glyphs are placed by their font's
  widths, a Type3 font's scaled by its `/FontMatrix`; a standard 14 font that
  embeds no program (or one named by an alias, such as `Arial`) is written
  with every code's glyph, and, without `/Widths` of its own, every code's
  width from Adobe's metrics for its face, so every viewer selects and places
  its glyphs as they were read; where a simple font's `/ToUnicode` maps no
  code, its text reads from the glyph name its encoding gives it (by the
  Adobe Glyph List), and a code whose text can't be known is refused; a font
  that embeds a Type 1, TrueType, OpenType or CFF program is written with
  what the program gives, when it can be read: every code's width, when the
  font gives no `/Widths`, and every code's glyph name, for a Type1 font whose
  encoding leaves codes to the program's own (a font whose program gives
  neither is redacted from its render, or refused under `RasterMode::Never`); content is charged as
  it is decoded, however many times a stream is drawn; a page whose content
  cannot be read, text drawn before a font is selected, content nested too
  deep, and an encode naming a part the document never surfaced are refused
  rather than passed through. The output is untagged (its structure tree
  carried alternate text), and embedded font programs are copied as stored.
  Its document information and XMP are kept as properties when the policy
  keeps them, the XMP rewritten without identifiers, and its outline is kept
  and redacted as navigation; form fields, alternate text, and annotations
  are stripped and recorded
- PDF: every stream a redaction rewrites (page content, a form, a
  `/ToUnicode` CMap) is stored compressed where that makes it smaller, as
  the rebuild stores the rest
- Office documents surface the text they keep in attributes and outside a
  workbook's cells (authors, sheet, table, and defined names, bookmarks,
  dropdown entries, validation messages, headers and footers, formulas,
  phonetic readings), keep renamed names unique and valid with the links to
  them following, and strip alternative text, tooltips, control labels, XML
  comments, and a workbook's revision log
- HTML reads URLs the way a browser does and strips frames, `<meta>`
  redirects and cookies, conditional comments, remote resource loads and
  pings, `<template>` and `hidden` elements; XML strips `xml-stylesheet` and
  XInclude references and refuses an external DTD
- HTML is parsed as a browser parses it (html5ever, script on), decided on as
  the tree a browser builds, and written back canonical: character
  references normalized, attributes double-quoted and written once, every
  non-void element closed, content in the order of the tree (foster-parented
  table text before its table). The output must parse, decide, and write back
  byte for byte, so the tree classified is the one a browser builds; one that
  does not is refused, and a tree nested deeper than 512 elements or a tag of
  more than 1024 attributes is refused with `ErrorKind::ResourceLimit`. A
  `<noscript>` is always stripped; a CDATA section or processing instruction
  is the comment a browser reads; an SVG `display` is read as CSS. Visibility controls (`hidden`, an input's
  `type`, SVG `display` and `visibility`, `style`) are never segments
- HTML's named character references are read by the WHATWG table html5ever
  parses with (two-character names included), and XML's by its five
  predefined names alone, whatever features are on; `elide-markup`'s `html`
  and `xml` features are independent

### Crates

- **elide:** Facade re-exporting the toolkit: recognizers, dedup layers,
  redaction operators, and codecs
- **elide-core:** Domain types, traits, and errors
- **elide-macros:** Derives for `Component`, `Request`, and
  `Response`, re-exported by `elide-core`
- **elide-detection:** The `Analyzer` and its detection layers
- **elide-pattern:** Pattern and dictionary recognizers, with keyword-boost
  context enhancement
- **elide-ner:** The NER recognizer, its backend contract, and label and
  score decorators
- **elide-lingua:** Lingua-backed language detection
- **elide-llm:** LLM-mediated entity recognizer (text NER and image VLM)
- **elide-backend:** Backend decorators: batching, rate limiting, routing,
  and failover
- **elide-redaction:** The operators, the `Anonymizer` and `Deanonymizer`
  that select and apply them, the key vault, and pseudonym generators
- **elide-fake:** Locale-aware fake-data operator
- **elide-engine:** Document orchestration across multi-part containers
- **elide-codec:** Codec traits and the shared extract engine
- **elide-format:** Format registry over the built-in formats, with
  magic-byte sniffing
- **elide-plain:** TXT, JSON, and CSV handlers
- **elide-markup:** HTML and XML handlers, the markup sanitizer, and character
  reference decoding
- **elide-mail:** EML and mbox handlers and the email sanitizer
- **elide-office:** DOCX, XLSX, and PPTX extraction and byte-faithful redaction
- **elide-pdf:** PDF glyph-deletion and raster redaction of text, images, and
  attachments; the text after a removed value closes up along its line,
  through each separately drawn run of running text, to leave one space where
  the value was, so no gap measures it, while table cells, columns, and tab
  stops keep their places (read from a tagged document's structure tree, else
  from the layout); a line ending level with the lines around it, as
  justified or right-aligned text does, stretches its remaining word spaces
  alike to end where it did, and a dot leader stretches between its dots to
  still reach its tab stop
- **elide-image:** Raster image decode and encode, EXIF read and strip, and
  pixel-region redaction, with OCR enrichment
- **elide-audio:** Audio decode and encode and time-span redaction, with
  speech-to-text enrichment
- **elide-wasm:** WebAssembly bindings for the browser

[Unreleased]: https://github.com/nvisycom/elide/commits/main
