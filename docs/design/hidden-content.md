# Design: Content, Hidden Content, and Policy

Status: draft for review. Written from first principles: it describes the
target model, not how the code works today, and keeps nothing for
compatibility.

## 1. Purpose

Elide guarantees that a redacted document carries no sensitive information,
whether in what a reader sees or in what a reader never sees. This design
settles how a document's content is modelled so that one set of concepts
covers every format:

- what shape a piece of content has, and so how it is addressed and redacted;
- what a piece of content is, and so what a caller may choose to do with it;
- what a caller wants done with each kind of content;
- what a format is able to do with it;
- what the report says happened.

Each question has exactly one owner. Today the word "metadata" answers three
of them at once; after this design it answers one.

## 2. Principles

1. **Everything a document carries is content, structure, or gone.**
   Content is what a reader perceives (visible) or what the file carries
   without a reader perceiving it (hidden). Structure is what the format needs
   to render the content: an image's orientation and colour profile, a page's
   size, a text encoding declaration. Structure carries no information about
   the document's subject and is never exposed. Anything else is removed.
2. **Shape and meaning are independent.** How content is addressed
   (modality) says nothing about what it is (class), and the reverse.
3. **The caller decides intent; the format decides possibility.** A policy
   says what should happen to each kind of hidden content. A format says what
   it can do. The engine resolves the two and reports every place they
   differ.
4. **The safe outcome is the default and the fallback.** Hidden content is
   removed unless the caller asks otherwise and the format can honour it.
   Content that cannot be surfaced for redaction is removed, never shipped
   unread.
5. **One rule checks the output.** A redacted document, decoded again under
   the same effective policy, has nothing left to remove.

## 3. Vocabulary

The types live in `elide_core::content` (`elide::content` on the facade):
`ContentClass`, `ContentCategory`, `ContentDisposition`,
`HiddenContentPolicy`, `EffectiveContentPolicy`, and `StrippedBy`.

| Term | Meaning |
|---|---|
| Document | A decoded file: its parts, its embedded documents, and the format's model that writes them back. |
| Part | One addressable piece of a document's content, of one modality and one class. |
| Modality | A part's shape: `text`, `table`, `image`, or `audio`. Fixes how a location is written and which replacements apply. |
| Segment | The unit of a text or table part: a passage, a field, a header, a comment, a cell. Has an id, its text, an optional label, and a class. |
| Class | What a piece of content is: `body`, `properties`, `comment`, `script`, and so on (§4). |
| Item | One instance of a class: one property, one comment, one script. The report counts items. |
| Category | A group of classes a policy addresses together: `metadata`, `collaboration`, and so on (§4). |
| Label | What a whole segment is, as an entity label: the author field is a person, a GPS field a location. |
| Disposition | What happens to a class: `strip`, `scan`, or `flag` (§6). |
| Effective policy | The caller's policy settled against what one format can surface: what happens to each class of that format's content (§7). |
| Capability | Whether a format can keep a class and redact it in place (§7). |
| Structure | What a format needs to render content. Never a part, never classified, always kept. |

## 4. Content Taxonomy

Every piece of content has one class, and every class belongs to one
category. A category is the grain a policy addresses; a class is the grain
the report records. Classes name what content is, never the format that
carries it: EXIF, XMP, a PDF's document information, an ID3 tag, and an HTML
`<meta>` field are all `properties`.

### Visible

Content a reader perceives. Always scanned; never subject to policy. A format
that cannot surface a visible class removes it and reports why.

| Class | Content |
|---|---|
| `body` | The document's main content: text, cells, pixels, samples. |
| `form_field` | A fillable field and its value. |
| `navigation` | Bookmarks, outlines, article threads: what a viewer shows beside the page. |
| `alt_text` | Text presented in place of content by assistive technology. |

### Hidden categories

| Category | Class | Content |
|---|---|---|
| `metadata` | `properties` | Descriptive fields about the document: author, editor, organization, title, dates, software, device, location. |
| | `custom_data` | Data stores bound into the document by an application: custom XML, document variables. |
| | `transport` | The path a message travelled: relays, their addresses, delivery addresses. |
| `collaboration` | `comment` | A comment, a reply, a note, and who wrote it. |
| | `revision` | A tracked insertion, deletion, move, or formatting change, and who made it. |
| | `annotation` | A markup drawn over the content: a highlight, a stamp, an ink drawing. |
| `remnant` | `prior_version` | Content from an earlier save that is no longer part of the document. |
| | `undisplayed` | Content the document carries but never shows: a template, an element marked hidden, a layer off by default. |
| `preview` | `thumbnail` | A rendered preview of the document or a page. |
| `reference` | `link` | A reference to a resource outside the document that the document loads or opens. |
| | `data_connection` | A connection that pulls data in from outside: a database query, a mail-merge source. |
| `active` | `script` | Code: JavaScript, an HTML script or handler. |
| | `macro` | A macro project and its bindings. |
| | `action` | Something the document does on opening or interaction. |
| | `control` | An embedded interactive control or plugin. |
| | `add_in` | An application add-in the document loads. |
| `trace` | `identifier` | An identifier of the document, the file, an editing session, or a revision. |
| | `file_path` | A path on the author's machine. |
| | `printer` | The settings of the printer last used. |
| | `application_data` | Data an application keeps for itself. |
| | `signature` | A digital signature, which names its signer and breaks on any edit. |
| | `credential` | A password hash, or a user holding the file. |
| `embedded` | `unreadable` | An embedded file no format reads. |

Changes from earlier vocabularies, by design: navigation, alternative text,
and form fields are visible content, not hidden; a hidden layer is
`undisplayed`; `trace` replaces "fingerprint"; there is no "unextracted"
category, because content nobody can surface is a capability outcome (§7),
not a kind of content.

## 5. Modalities

A modality fixes three things: the data a part holds, the location that
addresses it, and the replacements redaction can write.

| Modality | Unit | Location | Replacements |
|---|---|---|---|
| `text` | segment | span of the part's text, and where it lives | replace, cover, remove |
| `table` | cell (a segment on a grid) | row + column + span | text's, plus drop row, drop column |
| `image` | the image | region | blur, pixelate, cover |
| `audio` | the recording | time interval | tone, silence, cut |

### Text

A text part is an ordered list of segments: the chunks its stream yields,
each a unit detection reads on its own. Beside its text and where it sits, a
segment may say what it is:

```rust
struct Chunk<M> {
    location: M::Location,            // where the segment is
    data: M::Data,                    // its text
    hints: Vec<ResolvedHint<M>>,      // context for detection
    id: Option<HipStr<'static>>,      // the name its format gives it
    label: Option<LabelRef>,          // what the whole segment is, if known
    class: Option<ContentClass>,      // over the stream's class
}
```

Segment ids are chosen by the format. The engine refuses a stream that names
two segments alike, since a redaction or a review addressing one by its id
would reach the other. Stability is a format's contract, checked by the
conformance check every format's tests run (`elide_codec::conformance`):
decoding the same input twice yields the same ids, and an encode without
redactions decodes to the same ids.

A segment is whatever unit the format addresses on its own: a passage of a
body, a document property (`dc:creator`), an EXIF tag (`GPSLatitude`), a mail
header (`Received#2`), a comment. A document's properties are a text part of
class `properties` whose segments are its fields; there is no metadata
modality.

A text location stays a span of the part's decoded text, with where that text
physically lives: the span itself (`inline`), raw bytes that decode to it
(`source`), or a region of a rendered page (`rendered`). A segment is a span
too, so a whole segment needs no location of its own: a flagged entity covers
its segment's span, located in the source as the segment is. Keeping spans
part-wide keeps ordering, overlap, and merging one rule for every format.

### Table

A table part is a grid of cells, each a segment whose id is its coordinate,
with the column's header as detection context. Its location is
`row + column + span`. It is a modality of its own because it has operations
text lacks (dropping a row or a column) and context text lacks (a column
header that says what every cell below it is). Detection and replacement on a
cell's text are text's.

### Image and audio

An image part's location is a region; an audio part's an interval. A hidden
image (a thumbnail a format keeps) or hidden audio is a part like any other,
of its class.

## 6. Policy

The policy maps hidden content to dispositions.

```rust
struct Policy {
    default: ContentDisposition,                       // strip
    categories: BTreeMap<ContentCategory, ContentDisposition>,
    classes: BTreeMap<ContentClass, ContentDisposition>,
}

enum ContentDisposition { Strip, Scan, Flag }
```

```json
{
  "default": "strip",
  "categories": { "collaboration": "scan" },
  "classes": { "properties": "flag", "transport": "strip" }
}
```

A class's disposition is its own entry, else its category's, else the
default. Visible classes are not configurable: they are always scanned.

| Disposition | Content | Entities |
|---|---|---|
| `strip` | Removed at decode and recorded. | None. |
| `scan` | Kept and detected like visible content. | What detection finds; and each labelled segment whose label the caller's catalog declares. |
| `flag` | Kept. | Every segment (or, in an image or audio part, the whole part), whatever the catalog declares, labelled by its label, else by its class's reserved label. Detection runs too. |

Each class has a reserved label, `hidden:<class>` (`hidden:comment`,
`hidden:properties`), that every catalog holds without declaring it. A flagged
segment the format gives no label of its own takes it, so caller rules can
target it ("keep `hidden:properties`", "mask `hidden:comment`"). The catalog
decides only what `scan` selects; `flag` has already chosen every item of the
class, so requiring a declaration too would drop flags silently.

A label is a fact the format knows about a whole segment, so it is honoured
the same way in every modality: an author field labelled `person` is an
entity under `scan` whenever the caller looks for persons, whether it came
from EXIF, a document property, a mail header, or an HTML `<meta>`.

## 7. Capabilities

A format declares, per class, whether it can surface it: keep it in a part
and write a redaction of it back in place.

```rust
format().with_surfaces([ContentClass::Properties, ContentClass::Comment]);
```

Every format surfaces its body: a format declares it whatever else it
declares, and resolution keeps only what a format surfaces.

The engine resolves each class before decode:

- `strip` stays `strip`;
- `scan` or `flag` stays as asked if the format surfaces the class, else
  becomes `strip`, recorded as stripped by the format.

A visible class the format cannot surface resolves to `strip` the same way.
No format surfaces `active`, `signature`, `credential`, or `unreadable`
content: they always resolve to `strip`. The format then decodes under the
effective policy only (`EffectiveContentPolicy`); it never reads the caller's policy, so no policy
decision lives in a format.

## 8. Flow

```
input ──decode(effective policy)──▶ document
         │ strips what resolves to strip, recording each class and count
         ▼
       parts (modality, class) and segments (id, text, label, class)
         │
         ├─ flag: every segment of a flagged class becomes an entity
         ├─ scan: labelled segments whose label the catalog declares
         └─ detection over every part that is kept
         ▼
       entities ──anonymize──▶ redactions ──encode──▶ output
                                                       │
                     validate(output) ◀────────────────┘
                     must hold nothing the effective policy strips
```

Each format validates its own output, rather than the engine decoding it
again: a second decode of every output would make encoding asynchronous and
double the cost of the largest formats, and a format can check what it
writes far more cheaply.

Embedded documents go through the same flow, recursively, and fold back into
their parent. One no format reads is `unreadable`, which is stripped.

### Anonymization

Caller rules apply to every entity alike. An entity of a hidden class that no
rule covers is removed: hidden content the caller chose to redact is not kept
merely because no rule names it. Removing a whole segment removes the unit it
stands for: a property, a header, a comment, a tag. A rule can still keep or
rewrite it.

## 9. Report

```json
{
  "policy": { "default": "strip", "categories": { "metadata": "flag" } },
  "parts": [
    { "id": ["docProps/core.xml"], "modality": "text", "class": "properties", "entities": [ ... ] }
  ],
  "stripped": [
    { "id": [], "category": "active", "class": "script", "count": 2, "stripped_by": "policy" },
    { "id": [], "category": "metadata", "class": "custom_data", "count": 1, "stripped_by": "format" }
  ]
}
```

- **policy**: the policy as asked.
- **parts**: every part's entities, by modality, and the part's class, left
  out for the body. A flagged entity's audit names the class of the segment
  it covers, beside its label.
- **stripped**: per part and class, how many items were removed, and who
  stripped them: the policy, which asked for it (`policy`), or the format,
  which could not keep what was asked (`format`).

## 10. Formats

What each format must be able to surface. A class not listed is stripped.

| Format | Surfaces |
|---|---|
| Plain text, CSV, JSON | `body` |
| HTML | `body`, `form_field`, `alt_text`; `properties` (`<meta>`, one segment per field); `comment`; `undisplayed` |
| XML | `body`; `comment` |
| DOCX, PPTX, XLSX | `body`; `properties` (one part per property part, a segment per field); `custom_data`; `comment`; `revision`; `alt_text`; `form_field` |
| PDF | `body`; `properties` (document information and XMP, a segment per field); `form_field`; `navigation`; `alt_text`; `annotation` |
| Image | `body`; `properties` (EXIF, XMP, IPTC, a segment per field); `thumbnail` as an image part |
| Audio | `body`; `properties` (ID3, RIFF INFO, a segment per tag) |
| Email (EML, mbox) | `body` (each body as an embedded document); visible headers; `properties` and `transport` headers, a segment per header |

## 11. Implementation Order

1. **Core.** Classes and categories; the policy; text and table locations over
   segments; the report.
2. **Codec contract.** Streams with modality and class; segments; capability
   declaration; the conformance check.
3. **Engine.** Resolution; flag and scan selection by label; the default
   removal of uncovered hidden entities; the report.
4. **Formats**, each surfacing its classes, in order of reach: plain, HTML,
   Office, image, email, PDF, audio.
5. **Bindings and documents.** The WebAssembly API and its types; the
   ingestion, redaction, and overview documents.

## 12. Decisions

1. **Segment ids** are format-chosen strings; the engine checks uniqueness at
   decode, and a shared conformance suite checks stability (§5).
2. **Category and class**: a policy addresses categories and classes; the
   report counts items, instances of a class.
3. **Flagged segments without a label** take their class's reserved label,
   `hidden:<class>`, which no catalog needs to declare (§6).
