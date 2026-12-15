# Elide: A Multimodal PII Detection and Redaction Toolkit

## Abstract

This document series describes the conceptual architecture of `elide`, a library
for detecting and redacting personally identifiable information across
heterogeneous data: free text, tabular records, still images, and recorded
audio, both what a reader sees and what a file carries without showing it
(document properties, comments, edit history). The toolkit addresses three
problems that a single-modality redactor cannot. First, sensitive content
surfaces through different carriers in each modality (a span of characters, a
cell value, a region of pixels, an interval of waveform), and any unified
treatment must respect those carriers rather than reduce them to a common
substrate. Second, no single detection technique is
sufficient: deterministic patterns recover structured identifiers with high
precision, statistical models recover unstructured entities with useful recall,
and generative models recover context-dependent mentions that neither of the
prior two can frame. The toolkit therefore admits a pluralistic detection layer
in which multiple recognizers contribute to a single annotation set. Third,
redaction must be auditable and, in specific cases, reversible by an authorized
party, so the toolkit treats the rewrite operation itself as a first-class
object with a declared kind (suppression, anonymization, pseudonymization) and a
recorded provenance.

`elide` is a library, not a service. It detects and redacts; it does not host a
server, persist an audit trail, schedule work, or carry a policy surface. Those
concerns belong to the engine that embeds the toolkit. The boundary is
deliberate, and the documents below describe what falls on the toolkit side of
it.

## Reader's guide

The remaining documents each take one slice of the toolkit and develop it in
isolation. They are independent and may be read in any order, though the order
below reflects the flow of a document through the toolkit.

| Document                  | Subject                                                                                                                                                                                                                                                                                                  |
| ------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| [Ingestion](INGESTION.md) | How raw bytes become a document of typed, addressable streams on which the rest of the toolkit operates: format resolution, hidden content stripped at decode, streams and embedded files, the decode-redact-encode loop, and the uniform promotion of chunk-local coordinates to source coordinates. |
| [Detection](DETECTION.md) | The composition of enrichers and of rule-based, statistical, and generative recognizers into a single layer that produces a unified set of entity annotations, including the per-call scope, the treatment of overlap, disagreement, and confidence between recognizers, and a reviewer's recorded corrections. |
| [Redaction](REDACTION.md) | The translation of detected entities into concrete rewrites or removals on the original document: the rules that pick an operator, the catalogue of operator kinds, the leak profile that classifies each, the per-modality replacement semantics, and the reversible-operator boundary. |
| [Comparison](COMPARISON.md) | How `elide` relates to Presidio, the closest prior art: the shared recognizer/operator model, the differences by design (multimodal core, format ownership, provenance-first audit, Rust/WASM), and an honest account of where Presidio is more complete today.                                  |

## Glossary

The terms below are used throughout the series with the meanings given here.
They are conceptual definitions, not references to any particular interface.

- **Modality**: a shape of content, with its own internal structure and its
  own notion of location. The toolkit treats four: text, tabular records, still
  images, and recorded audio, each addressed by a coordinate within the
  content. A modality says nothing about what content is: a document's
  properties are text, as its body is.
- **Content class**: what a piece of content is, named by what it is rather
  than the format that carries it: the body, a document's properties, a
  comment, a tracked revision, a script, a thumbnail. Classes group into
  categories, visible content and the kinds of hidden content, which is what a
  hidden-content policy chooses for: strip, scan as content, or flag every
  item.
- **Entity**: a single occurrence of sensitive information within a document,
  located in one modality, of one declared kind (person name, identifier, face
  region, spoken interval, and so on).
- **Location**: the modality-specific address that identifies where an entity
  lives in its host document: a character span, a row and column, a pixel
  region, or a time interval.
- **Stream**: one modality's redactable content of one class within a decoded
  document (a text body, a table's cells, an image's pixels, a clip, a
  document's properties). A document is its streams plus its embedded files, each decoded as
  a document of its own.
- **Chunk**: a unit of a stream (a passage, a cell, a document property, a
  frame, a clip), in the modality's own coordinate system: a segment its format
  may name and label (the author field is a person). A recognizer sees a chunk and reports
  findings in chunk-local coordinates.
- **Lifting**: the promotion of a chunk-local location to a source-global one,
  the same operation in every modality, so that everything downstream speaks the
  source's coordinates.
- **Recognizer**: a component that inspects content and proposes entity
  annotations. The toolkit composes several, of different techniques, into one
  detection layer.
- **Redaction**: the act of replacing, removing, or otherwise altering an entity
  in the host document so that it no longer conveys the sensitive information it
  originally carried.
- **Operator**: the transformation that performs one redaction. Each entity is
  assigned an operator, picked by the caller's rules, that emits the
  replacement value for that entity.
- **Leak profile**: the classification of how much a redaction leaves
  observable: irrecoverable, partial, recoverable, or exposed.
- **Anonymization**: a redaction that severs the link between the redacted
  document and the original entity in a way the toolkit itself cannot reverse.
- **Pseudonymization**: a redaction that substitutes the entity for a token or
  surrogate value, where the substitution can be reversed by a party in
  possession of the appropriate key or mapping.
- **Deanonymization**: the inverse of a pseudonymizing redaction, available only
  where the original redaction was declared reversible and the reverser holds
  the requisite authority.
- **Scope**: the per-call set of controls the caller asserts: languages,
  jurisdictions, the document's tags and the request's purpose and audience,
  and the catalog of entity types to find.
