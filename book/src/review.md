# Reviewing before redacting

Automatic detection is not perfect, and many redaction workflows have a
person check its work: drop a false positive, add something it missed. The
orchestrator splits a redaction in two for this. `analyze` finds entities
and returns a `Report`; `anonymize_with` applies a report. Between them, a
reviewer's decisions arrive as a `Review`, which `review` applies, and the
[applied report](applied-reports.md) records each of them.

```rust,no_run
use elide::modality::text::TextLocation;
use elide::prelude::*;
use elide::redaction::Attribution;
use elide::review::{Protect, RequireReason, Review, ReviewPolicy};

# async fn review(
#     orchestrator: Orchestrator,
#     mut document: Document,
# ) -> std::result::Result<(), Box<dyn std::error::Error>> {
let orchestrator = orchestrator.with_review_policy(
    // Nobody may spare a government ID, and whoever spares anything else
    // must say why.
    Protect::labels([builtins::GOVERNMENT_ID.to_ref()]).and(RequireReason),
);
let analyzed = orchestrator.analyze(&mut document).await?;
let mut report = analyzed.report;

// Show the reviewer what was found, and collect their decisions.
let mut review = Review::new(&report);
let parts = report.parts();
for (part, _) in parts.ids() {
    let Ok(view) = parts.get::<Text>(part) else { continue };
    for entity in view.entities() {
        println!("{part}: {} at {:?}", entity.label().as_str(), entity.location());
        # let reviewer_says_not_sensitive = *entity.label() == builtins::ADDRESS.to_ref();
        if reviewer_says_not_sensitive {
            review
                .part::<Text>(part)?
                .because(Attribution::freeform("public company address"))
                .suppress(entity.id());
        }
    }
}

// Clear a whole region of the document's own text, such as a public
// letterhead, in one edit.
review
    .part::<Text>(&PartId::root())?
    .because(Attribution::freeform("letterhead"))
    .suppress_within(TextLocation::inline(0..120));

// Apply it as the reviewer the deployment authenticated: every edit, if the
// policy accepts them all, or none.
orchestrator.review(&mut report, &review, "reviewer-7")?;

// The applied report carries each entity's trail, every decision included.
let applied = orchestrator.anonymize_with(&mut document, report).await?;
for found in applied.parts().entities() {
    println!("{}: {:?}", found.entity().id(), found.entity().visibility());
}
# Ok(())
# }
```

A report keeps each part's entities apart, keyed by `PartId`. `parts().get`
reads one as a modality; the document's own content is keyed by
`PartId::root()`, and its container parts by their paths beneath it. A review
edits parts the same way: `part` on a review takes the edits for one part,
which can:

- **Include** an entity the analysis missed: `include` adds one of a label at
  a location. The location can be a span, or a mark naming text by where it
  sits: raw bytes in a part (`TextLocation::marked_source`, for office,
  markup, JSON and plain text) or a region of a rendered PDF page
  (`marked_rendered`). Source references address a file as given, its
  original bytes, so a reviewer can name text in what they hold; a reference
  to bytes decode stripped as hidden content names nothing, and is refused.
- **Suppress** an entity: `suppress` keeps it in the report, marked
  suppressed, so it is not redacted.
- **Suppress a region**: `suppress_within` suppresses every entity the region
  contains. A finding reaching outside the region is left alone, so nothing
  outside it is spared.
- **Confirm** an entity: `confirm` marks it a true finding, so it is
  redacted. A suppression and a confirmation are opposite verdicts, and the
  latest on the entity's trail wins, so a confirmation takes back an earlier
  suppression. It takes back a detection drop the same way: a finding a
  layer left out (below the threshold, say) is in the report, suppressed,
  and confirming it puts it back in front of redaction. A verdict that is
  already the latest records nothing.
- **Amend** an entity: `relabel` gives it another label and `relocate` moves
  it.

`review` applies the edits in order. Each is recorded on the entity it
touches, with who made it (`by`) and why (`because`): an include as the event
that starts its entity, with the label and location it gave, and every other
edit as a manual audit event with what it set, the label a relabel gave, the
location a relocation moved the entity to, the region a verdict covered.
A human decision is never mistaken for an automatic one, and the trail says
what the entity became.

A reason is recorded as written, beside each decision, and what a deployment
[hands out](applied-reports.md#what-to-hand-out) with the redacted document may
show it. Name the rule or the justification ("public company address", "consent
on file"), never the value it is about, which would undo the redaction for
whoever reads it. Afterwards, `suppressed` and `unsuppressed` on a part
list which entities redaction leaves alone and which it considers.

When the report is applied, each mark resolves to the span of text it covers,
keeping the reviewer's anchor, and is redacted like any detection. A mark
must cover one run of text: pieces with anything but whitespace between them
(two boxes on a page, a box over a table column) would take that text too, so
mark each piece on its own. A mark the document cannot place, like any
location a part cannot read or write, fails the apply rather than leaving
content unredacted.

## What a review may do

An include or a confirmation only adds to what is redacted. Every other edit can
leave content unredacted that would have been hidden: a suppression, a relabel
(another label may get a weaker operator), a relocation (a rule may choose its
operator by where an entity sits). The orchestrator's `ReviewPolicy` sees every
edit, and decides on those. It is shown each edit as a `ProposedEdit`: what it
does (a `Decision`), the entities whose redaction it narrows, and who made it
and why. Each standard policy checks one thing: `Protect` keeps labels from
being narrowed, and `RequireReason` wants every narrowing edit explained. `and`
combines them, and a deployment's own rules are a `ReviewPolicy` too, or a
closure. The default accepts every edit. Letting only some reviewers narrow,
say:

```rust,ignore
let narrowers = ["reviewer-7", "lead-2"];
let protect = Protect::labels([builtins::GOVERNMENT_ID.to_ref()]);
let policy = protect.and(move |edit: &ProposedEdit<'_>| {
    if edit.narrows() && !narrowers.contains(&edit.by) {
        return Err(Error::refused("only a lead reviewer may narrow a redaction"));
    }
    Ok(())
});
```

Entities that overlap, directly or through others, are redacted as one span
under the safest operator among them, so an edit to one can leave the rest of
its cluster under a leakier operator, or none. An edit therefore narrows every
entity in an overlap cluster with what it touches: `Protect` refuses
suppressing an entity whose cluster holds a protected one.

Each edit is checked as the edits before it left the part, so an entity
moved into a region is protected there. A review the policy refuses is
refused whole, with an error of kind `Refused`, and the report is left as it
was.

A review carries what was decided and why, not who decided it: `review`
takes the actor, as the deployment authenticated the reviewer who sent it,
and records it on every decision. So a review cannot speak for anyone else,
and a policy reading `by` reads who actually sent it.

A review is bound to the report it was made against: `Review::new` records
the report's digest, and `review` refuses a review made against another
report, or an earlier version of this one. A review that changes the report
changes its digest, so it cannot be applied twice, and an older one cannot
replace a newer. One that changes nothing can apply again, and changes
nothing again.

## Showing the reviewer

A report keeps no matched values, so to show the reviewer what each entity
covers, read it from the document before it is redacted:
`orchestrator.read::<Text>(&mut document, &locations)` takes `(PartId,
location)` pairs, in any part including those inside embedded files, and
returns the data at each. A location fails on its own, so one the document
cannot read costs only its own result, but an embedded file that fails to
decode on the way fails the whole read.

To show the reviewer what redaction will do, not only what was found, call
`orchestrator.pick(&mut report)` before starting the review. Each entity
records the operator it will get, how much that operator's output leaks, the
rule that chose it, and the policy's rationale, as a `Selected` event, picked
by the same anonymizers and scope `anonymize_with` applies; show the entities
`unsuppressed` lists, as a suppressed one keeps its last pick but is not
redacted. A pick changes the report, so make the `Review` after it: a review
made before applies to no later version. When no review intervenes, the plan
shown is the plan that runs; after one, pick again to update it. An unchanged
pick is not recorded twice.

Applying records a `Redacted` event naming, by its hash, the `Selected` event
it applied, how much what the operator wrote leaks, and where. An operator
with a fallback is picked by the leakier of its two sides, and its `Redacted`
event records the side that ran on the value. If an edit changed the decision
since the pick, a new `Selected` event is recorded first and the `Redacted`
event names that one. `audit.applied_selection()` reads what a redaction ran,
and `verify` rejects a `Redacted` event that names no earlier `Selected`
event, or leaks more than it allows.

## Across processes

A `Report` and a `Review` both serialize, so detection, review, and redaction
can run in different processes, or days apart with a review queue between
them. Neither can protect itself against whoever carries it. Each entity's
trail is hash-linked, and everything the entity says is read from it, so a
label or location changed beside it is refused. But the hashes are not
keyed: whoever rewrites an entity can recompute its trail, a trail cut back
to an earlier event is intact in its own right, and dropping an entity or an
edit leaves everything else intact.

So each reads back only against the digest it had when it was written:
keep `report.digest()` when the report is stored, and read it back with
`read(&digest, ..)` on `Schema::builtin()` (every modality compiled in) or
`orchestrator.schema()` (the modalities it runs), which refuses a report whose
digest differs. The digest protects only if the carrier cannot change it too:
keep it on the side that wrote the report, in a write-once store, or signed
with a key the deployment holds.

A report's digest covers its id, minted when the report is created, and
every entity's fields and trail, by part and entity id, so the order a
report was built or serialized in does not matter, and two reports with the
same findings never digest alike. A review's covers the report it was made
against and every edit and its reason. `read_unchecked` skips the check,
for a value only shown, or one that never left the side that reads it.

With the `schema` feature, the schema that reads a report also describes
it as JSON Schema: `schema.json_schema::<Report>(&mut generator)` describes
the reports it reads, with an arm for each modality registered and none for any
other, so a service advertises exactly what it accepts. Each arm is a named
schema, `TextReportPart` or `ImageReviewPart`, and the union carries an
OpenAPI discriminator on `modality` mapping each value to its arm, so a
generated client gets one type per modality. The `JsonSchema` impls of
`Report`, `AppliedReport`, `Review`, and `Artifacts` describe what
`Schema::builtin()` reads: every modality compiled in. A modality of your
own registers once it is a `SerdeModality`: its locations and artifact
serialize, and under `schema` they and its marker derive `JsonSchema`.

The analysis also returns `artifacts`: the OCR layouts and transcripts it
produced. Pass them to `re_analyze` to detect again, under a new scope or with
another recognizer, without running OCR or speech-to-text a second time. An
artifact set carries its document's source, and `re_analyze` refuses one made
from another document, whose layout would be read as this one's. An altered
layout would change what detection reads, so an artifact set is read back
against its digest the same way, the digest covering its source and every
artifact as it was serialized.
