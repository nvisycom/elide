# Properties

Files carry data beside their content: a photo's GPS position, camera serial
number, and capture time in EXIF; a document's author, last editor, and
company in its properties; a PDF's producer and edit history in its XMP; a
song's artist in its ID3 tags. These are a file's `properties`, a hidden
kind. By default every codec removes them when the file is decoded (see
[Hidden content](hidden-content.md)), keeping only the structure a viewer needs
to render the file, such as an image's orientation.

To keep the fields that are safe and redact only the ones the request asks
for, decode under a policy that scans properties. Each format then surfaces its
properties as a `Text` stream of kind `properties`, one segment per field,
named by the field's key (`dc:creator`, `GPSLatitude`, `Info/Author`, `TPE1`,
an HTML `<meta>` name) and labelled with what it holds. They are redacted like
content, with the same label catalog and the same audit trail. Nothing needs
registering:

```rust,no_run
use elide::prelude::*;

#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read("photo.jpg")?;

    let registry = FormatRegistry::with_builtin();
    let policy = HiddenContentPolicy::default()
        .with_kind(ContentKind::Properties, ContentDisposition::Scan);
    let mut document = registry.decode(bytes, "jpg", &policy).await?;

    let orchestrator = Orchestrator::new()
        .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
        .with_registry(registry);
    let applied = orchestrator.anonymize(&mut document).await?;
    // Each redacted field's entity carries the record of what hid it.
    std::fs::write("photo.report.json", serde_json::to_vec(&applied)?)?;
    println!("report digest: {}", applied.digest());
    Ok(())
}
```

Each codec labels the fields it surfaces with what they are, by its format's
own schema: an image's EXIF location, time, device, author, copyright, and
free-text fields; a document's author, last editor, company, timestamps, and
free text (title, subject, description, keywords, the titles of its parts,
each custom property's name and value); a PDF's document information and XMP
fields; an audio file's artist, composer, dates, title, and comments; an HTML
page's `<meta>` author, description, and dates. A field whose label the
request's catalog declares is redacted, the same way for every format; any
other field is kept, unless every field is flagged (see below).

Properties a format cannot surface field by field are stripped even when
properties are kept, and the report records them as stripped by the format:
an image's XMP and IPTC, a camera's maker note, an EXIF tag no field reads, an
ID3 picture or URL frame, a page's or an image's own XMP inside a PDF, and a
document property no field surfaces, such as a revision count. So is an
image's embedded preview unless the policy keeps `thumbnail`: nothing ships
that detection could not see.

## Scanning field values

A field's label decides it whole. To find what a free-text field says, such as
a name inside a photo's description or an e-mail address in a custom
property, give the text modality an analyzer. Its recognizers read each
field's value as they read body text, and what they find is redacted on its
own, the rest of the field kept. Free-text fields are labelled
`communications_content`, so a catalog that declares it still takes them
whole; leave it out to keep what the recognizers do not find:

```rust,no_run
use elide::prelude::*;
use elide::recognition::pattern::PatternRecognizer;

let catalog = LabelCatalog::from_iter([builtins::EMAIL_ADDRESS.clone()]);
let patterns = PatternRecognizer::builder().with_builtin_patterns().build()?;
let orchestrator = Orchestrator::new()
    .with_scope(Scope::new().with_catalog(catalog))
    .with_registry(FormatRegistry::with_builtin())
    .with_analyzer::<Text>(Analyzer::new().with_recognizer(patterns));
# Ok::<(), elide::Error>(())
```

The same analyzer reads the document's body: properties are text, so one text
pipeline serves both.

A field takes back only a value of the kind it holds, written in its format's
own syntax. A date is surfaced in ISO 8601 whatever its format writes (EXIF's
`1987:03:14 09:32:15`, a PDF's `D:19870314093215`), and a new value is
written back in that format's syntax when the format can hold it: a year in a
document's `created`, but not in an EXIF capture time, which holds only a full
date and time. A value the field cannot hold, such as a label in a timestamp,
removes the field rather than partly rewriting it, as does any change to a
coordinate or an EXIF user comment (whose character-code prefix cannot be
rewritten).

## Flagging every field

The catalog is shared by every part, so declaring `person_name` to catch an
EXIF author also detects person names in the body. To redact every field
without widening the catalog, flag properties:

```rust,no_run
use elide::prelude::*;

let policy = HiddenContentPolicy::default()
    .with_kind(ContentKind::Properties, ContentDisposition::Flag);
```

Each field is then an entity whatever the catalog declares, labelled by what
it holds, or `hidden:properties` when its format gives it no label, and is
erased with its own audit entry. A text anonymizer decides which fields are
treated otherwise; a rule with `Keep` leaves a field as it is.

## Overwriting fields

A redacted field is erased by default. To overwrite it instead, set a text
anonymizer; the operators that work on text, such as `Replace` and `Mask`,
work on a field's value. A rule can reach a field by its label, its kind, or
its key, which the field's flagged audit entry carries:

```rust,no_run
use elide::prelude::operators::*;
use elide::prelude::*;
use elide::redaction::MatchContext;

let is_artist = |cx: &MatchContext<'_, Text>| {
    cx.entity
        .audit()
        .flagged()
        .and_then(|flagged| flagged.segment.as_deref())
        == Some("Artist")
};
let orchestrator = Orchestrator::new()
    .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
    .with_registry(FormatRegistry::with_builtin())
    .with_anonymizer::<Text>(
        Anonymizer::new()
            .with(Rule::predicate(is_artist, Keep))
            .with(Rule::label(builtins::PERSON_NAME.to_ref(), Replace::new("[REDACTED]"))),
    );
```

A label rule applies to the body as well as to the properties, since both are
text. A field given a value it cannot hold, such as a label in a timestamp, is
removed instead of overwritten. A field redacted whole is removed from the
file. A flagged field no rule covers is
erased: it is hidden content the policy chose to redact, so it is not kept for
want of a rule. Only an entity a text analyzer adds is kept when no rule
covers it, as in every other modality.

Some EXIF fields are redacted as a group, since one alone would still give away
what the others hold: GPS coordinates clear the whole GPS block, and `Make`,
`Model`, or `SerialNumber` clear all three. Removal wins inside a group: keeping
`Model` while erasing `Make` removes both, though `Model`'s audit still shows
the `Keep` its rule selected. When properties are kept, an image keeps only the
tags a surfaced field is read from, a coordinate's hemisphere included; the rest
of each group (the lens tags, a destination coordinate or altitude, a create or
modify date, a time offset) cannot reach detection, so it is stripped.
