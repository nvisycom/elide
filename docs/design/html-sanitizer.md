# Design: the HTML sanitizer over a browser's tree

Status: implemented in `elide-markup` (`html/`).

## 1. Problem

The HTML sanitizer read HTML with an XML tokenizer and re-derived, rule by
rule, the parts of the HTML parsing algorithm that decide where an element
ends: implied end tags, raw-text and RCDATA bodies, SVG and MathML entry and
exit, comments a browser ends early, CDATA and processing instructions read as
comments. Every review found another place where that reader and a browser
disagreed, and the tree-construction rules it could not follow (the adoption
agency, foster parenting, reopened formatting elements) were refused or
approximated. A sanitizer that classifies a different tree than the browser
builds cannot promise that what it calls hidden is hidden.

## 2. Design

1. **Parse as a browser does.** The decoded text is parsed by html5ever (the
   WHATWG algorithm, scripting on, so a `<noscript>` body is text) into a small
   arena tree built by our own `TreeSink`. Template contents are their own
   fragment. The input is fed in chunks split before each `<`, so each token's
   source span is known; a text or attribute value is mapped back to the
   source only where the source span decodes to it, and is otherwise left
   unmapped (never mapped wrong).
2. **Decide on the tree, in one walk.** State is inherited down the tree: an
   element never displayed (`hidden` but `until-found`, a hidden `<input>`, a
   closed `<dialog>`, `<template>` contents, SVG whose `display` reads as CSS
   `none`, MathML phantoms and annotations) makes its subtree
   `undisplayed`. The allowlists (elements, attributes, URLs, CSS, `<meta>`)
   are unchanged. Active content is removed; comments are `comment` content
   (a conditional comment is removed whatever the policy); `<meta>` fields
   are `properties`. Each class is kept or stripped by the effective policy
   and recorded by class as before. A CDATA section or processing instruction
   is what the tree has: a comment, or SVG/MathML text.
3. **Serialize canonically.** Every non-void element gets an explicit end tag;
   attributes are written in source order, once, double-quoted; text and
   attribute values are escaped one way (`&amp; &lt; &gt; &nbsp;`, `&quot;` in
   values, a character the document's charset lacks as a numeric reference);
   a `<style>` body is written raw (one holding `</style` is refused); an
   empty SVG or MathML element is self-closed. `html`, `head` and `body` tags
   the source did not write are left out where HTML lets them be. While
   writing, the serializer records each surfaced text, attribute value,
   comment and `<meta>` field with its output range and class, with the
   element events around them: the item stream (passages, hints, classes) is
   built from these records, not by re-reading the output. Visibility
   controls (`hidden`, an input's `type`, SVG `display` and `visibility`,
   `style`) are structure, never segments.
4. **Check the fixed point.** The output is parsed, sanitized and serialized
   again, and must come back byte for byte: a browser builds from the output
   exactly the tree that was classified and scanned. Encode runs the same
   check over the redacted output. A tree that does not round-trip is refused.
5. **XML records the same markup.** XML keeps its quick-xml rebuild (the
   document as parsed, less what a reader would fetch or run), which records
   what it copies as HTML's writer does, so one item builder reads both
   dialects. Charset handling (decode, `<meta charset>` reconcile) is
   unchanged; html5ever reads the decoded text, and the reconcile edit shifts
   the recorded ranges. The character reference decoder reads HTML's named
   references from html5ever's own table, so the decoder and the parser agree.

## 3. Accepted consequences

- Untouched bytes are canonicalized: character references normalized,
  attribute quoting and whitespace unified, implied end tags made explicit,
  repeated attributes dropped (recorded as `undisplayed`).
- Output order follows the browser's tree: foster-parented table content
  moves before its table, reopened formatting elements are written where the
  browser reopens them.
- A tree that does not round-trip is refused rather than approximated.
- A `<noscript>` body is never displayed with scripting on, and is markup a
  scriptless reader would parse unchecked, so it is always removed.
- Limits where html5ever's cost or its tree would part from a browser's: a
  tree nested deeper than 512 elements (where browsers stop nesting) and a
  tag with more than 1024 attributes (html5ever compares each with those
  before it) are refused, which keeps parsing linear in the input.

## 4. Structure

`elide-markup` is three private modules:

- `engine/` knows neither dialect. The `Dialect` trait names what one is: its
  format (id, extensions, content types), how its text is grouped into
  passages (`Reading`), the character references it reads, where it declares
  its charset (`declaration`, and the `prescan` of its bytes), and one `write`
  under its `Rules` (policy and charset); `rebuild` and `check` are written
  over it. `engine::format::<D>()` is each dialect's `Format`, its
  `Loader<D>` and `Document<D>` decode and encode any dialect. A rebuild
  writes through one `Output` (text, offsets, what was left out, and the
  `Markup` written); `items` builds the item stream from that record,
  `address` maps each value back onto the raw bytes, and `escape` writes a
  changed value back as its dialect escapes it. `charset` reads the XML
  declaration and keeps a declaration true; its byte helpers serve HTML's
  prescan too, as XHTML opens with an XML declaration.
- `html/` is `Html`: the html5ever tree (`dom`, `scan`), the allowlists
  (`allow`, `meta`, `url`), the canonical writer (`write`), the `<meta>`
  charset prescan (`charset`), and its `Reading` in `dialect`.
- `xml/` is `Xml`: the quick-xml rebuild (`rebuild`), the start tag it reads
  (`tag`), and its `Reading` in `dialect`.

The `html` and `xml` features each enable one dialect and the engine; with
neither, the crate is the character reference decoder alone.
