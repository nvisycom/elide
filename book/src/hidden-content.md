# Hidden content

A file carries more than its readers see: a document's author and edit
history, tracked deletions, reviewers' comments, a thumbnail of the first
page, a template path on someone's disk, a script. Redacting the visible text
and shipping the rest leaks exactly what the redaction was meant to hide.

Every codec therefore sorts what a file carries into three groups. **Visible
content** (body text, cells, pixels, speech, a form field's value, alternative
text) is kept and redacted. **Hidden content** is stripped when the file is
decoded, before anything is detected, unless the policy asks to keep it, so
detection sees exactly what the redacted file will carry. **Structure** (an
image's orientation and colour profile, a page's size, a charset declaration)
is what a reader needs to render the file; it says nothing about the
document's subject and is always kept as it is. Every encode then checks that
the output carries nothing the policy strips.

## Kinds

Every piece of content has a *kind*, named by what it is, never by the format
that carries it: EXIF, XMP, a PDF's document information, an ID3 tag, and an
HTML `<meta>` field are all `properties`. A kind is visible or hidden:

| Group | Kinds |
|---|---|
| Visible | `body`, `form_field`, `navigation`, `alt_text` |
| Descriptive | `properties`, `custom_data`, `transport` |
| Collaboration | `comment`, `revision`, `annotation` |
| Remnants | `prior_version`, `undisplayed` |
| Previews | `thumbnail` |
| References | `link`, `data_connection` |
| Active | `script`, `macro`, `action`, `control`, `add_in` |
| Traces | `identifier`, `file_path`, `printer`, `application_data`, `signature`, `credential` |
| Embedded | `unreadable` |

Every kind but the visible ones is hidden. Active content, signatures,
credentials, and unreadable embedded files are never kept, whatever the policy
asks.

## The policy

A `HiddenContentPolicy` says what to do with hidden content, by kind, and is
given once per document when it is decoded. Each entry is a
`ContentDisposition`:

- `Strip` removes the content at decode, without inspecting it. It is the
  default for every kind.
- `Scan` keeps the content and detects in it like visible content, with the
  request's label catalog. An item the format labels (an author field is a
  `person_name`) is also an entity when the catalog declares its label.
- `Flag` keeps the content and makes every item of the kind an entity,
  whatever the catalog declares, labelled by its own label or, if the format
  gives it none, by the kind's reserved label (`hidden:comment`,
  `hidden:properties`). Detection runs too.

A kind's own entry wins over the default. Visible content is not
configurable: it is always scanned, and a policy naming a visible kind is
refused.

```rust,no_run
use elide::prelude::*;

#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read("report.docx")?;
    let policy = HiddenContentPolicy::default()
        .with_kind(ContentKind::Properties, ContentDisposition::Scan)
        .with_kinds(
            [ContentKind::Comment, ContentKind::Annotation],
            ContentDisposition::Flag,
        );
    let document = FormatRegistry::with_builtin()
        .decode(bytes, "docx", &policy)
        .await?;
    Ok(())
}
```

A flagged item is erased even when the anonymizer has no rule for its label; a
rule that matches it decides instead, so a rule for `communications_content`
(what a comment says), `person_name` (who wrote it), or a reserved label, or
one with `Keep`, treats it otherwise. An item redacted whole is removed whole:
the property, the tag, the header goes, not just its text.

Every document embedded in the decoded one (an image in a report, a workbook
in a presentation, a file attached to a PDF) is decoded under the same policy.

## What each format can keep

A format keeps only what it can surface to detection and write back redacted.
The policy is settled against that when a file is decoded: a kind the format
cannot keep is stripped whatever the policy asks, and the report says so.

| Format | Keeps when asked | Always stripped |
|---|---|---|
| TXT, CSV, JSON | nothing hidden | terminal control sequences (`undisplayed`) |
| HTML | `properties` (`<meta>` fields), `comment` (CDATA sections and processing instructions among them), `undisplayed` (`hidden`, `<template>`, a closed `<dialog>`, hidden inputs, SVG `display: none`, MathML phantoms) | scripts, handlers, frames, redirects, conditional comments, what a page loads from a server, `<noscript>`, MathML `annotation-xml`, an attribute written twice |
| XML | `comment` | external references |
| DOCX | `properties`, `comment`, `revision` (tracked deletions and their authors) | custom XML and document variables (`custom_data`), editing-session ids, templates, data connections, macros, controls, printer settings |
| PPTX, XLSX | `properties`, `comment` | as DOCX; a workbook's revision log; a legacy note's own text box |
| PDF | `properties` (document information and XMP) | form fields, alternative text, and annotations (see below), JavaScript and actions, file identifiers, earlier revisions, hidden layers |
| PNG, JPEG | `properties` (EXIF fields), `thumbnail` (the EXIF thumbnail) | XMP, IPTC, maker notes, other previews |
| TIFF | `properties` (EXIF fields) | as PNG and JPEG, and its thumbnail |
| WAV, MP3 | `properties` (RIFF INFO, ID3v2 text and comment frames) | pictures, URL frames, ID3v1, APE, Lyrics3, padding |
| EML | `transport` (`Received`, `X-Originating-IP`, the delivery addresses), `properties` (the mailer and organization) | message identifiers, DKIM and ARC signatures, read-receipt and list links, every field no reader shows, a multipart's preamble and epilogue, the undisplayed versions of a `multipart/alternative` |
| mbox | `transport` (each message's envelope sender), and in each message what EML keeps | as EML, in each message |

Visible content a format reads is always kept and redacted: the alternative
text and form-field values of HTML and the Office formats, and a PDF's outline.
A PDF's form fields, alternative text, and annotations are visible too, but the
PDF codec cannot yet write them back, so it removes them and the report records
why. A form field's value drawn on the page stays and is redacted as page text.

HTML is read as the tree a browser builds from it, so what is hidden is decided
where a browser hides it, and written back canonical: references normalized,
every element closed, attributes quoted and written once. Whether an element
shows (`hidden`, an input's `type`, SVG `display`) is never a segment, so a
redaction cannot change it.

## What is always stripped

Whatever the policy says, a file loses what can never be kept safely:

- **Active content**: macros, ActiveX controls, add-ins, HTML scripts and event
  handlers, PDF JavaScript and actions. Nothing could tell what they do.
- **Signatures and credentials**: a signature names its signer and breaks on
  any edit; a password hash is a secret.
- **Unreadable files**: an embedded file no codec can read.

An embedded object is content: an image in a document, a workbook in a
presentation, a file attached to a PDF or associated with one of its pages is
decoded by its own codec and redacted. A PDF image that cannot be surfaced to
the image pipeline (fax or JBIG2 samples, a JPEG under a further filter,
samples of an unsupported kind, an inline image) is removed, recorded as
`unreadable`: its area of the page is left empty. A stencil mask is surfaced
like any other image.

A PDF encrypted with a user password is refused rather than redacted: its
content cannot be read without the password, so nothing in it could be
detected. An embedded file's name, shown in a viewer's attachment list but
never detected, is replaced with a neutral one that keeps its extension.

A part a codec does not recognize makes the file be refused rather than
redacted: an office part with an unknown content type, or XML in a vocabulary
no one has reviewed. When such a file is embedded in another, it is unreadable
content of its parent instead: it is stripped and recorded, and the parent is
still redacted. A file that trips a resource limit (a decompression bomb)
fails the whole document, wherever it is nested.

Text an office document keeps outside its body is redacted with it: sheet,
table, table-column, and defined names, Word bookmarks, worksheet headers and
footers, data-validation messages and lists, formulas, dropdown entries, and
presentation section names. A redacted name is fitted to its format's rules
and kept unique: a sheet name has no `[ ] : * ? / \` and at most 31
characters, so `[PERSON]` becomes `(PERSON)`, and a defined name or bookmark
is an identifier, so it becomes `_PERSON_` or `PERSON_`. A hyperlink to a
renamed sheet, defined name, or bookmark follows it; a formula or field that
names it by its old name no longer resolves.

## The audit

Everything a codec strips is recorded on the report, so what was removed can
be reviewed before anything is redacted, and audited after. Each entry names
the part it came from, its kind, how many items, and who stripped it: the
policy, which asked for it (`StrippedBy::Policy`), or the format, which could
not keep what the policy asked (`StrippedBy::Format`), the kind or an item of
a kind it keeps (a camera's maker note among the EXIF fields it surfaces).
Never the removed value itself:

```rust,no_run
use elide::prelude::*;

#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read("report.docx")?;
    let registry = FormatRegistry::with_builtin();
    let mut document = registry
        .decode(bytes, "docx", &HiddenContentPolicy::default())
        .await?;

    let orchestrator = Orchestrator::new().with_registry(registry);
    let analyzed = orchestrator.analyze(&mut document).await?;
    for item in analyzed.report.parts().stripped() {
        // e.g. ["report.docx", "word/comments.xml"]: comment x3, Policy
        println!(
            "{:?}: {} x{}, {:?}",
            item.part.segments().collect::<Vec<_>>(),
            item.kind,
            item.count,
            item.stripped_by,
        );
    }
    Ok(())
}
```

The report also says what each part holds: `report.parts().kind(&id)`
reads a document's property stream as `properties`, for example, and the
part's entry carries it as `kind`, left out for the body.

The audit records what a run saw, never a decision to edit, so
`anonymize_with` returns the audit of its own run whatever report it was
given. Serialized, the report carries it beside its entities, as `stripped`,
and reads it back under its digest, so a review in another process sees the
removals as they were recorded:

```json
{ "id": ["report.docx", "word/comments.xml"], "kind": "comment", "count": 3, "stripped_by": "policy" }
```
