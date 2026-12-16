# Applied reports

A redacted file says nothing about what was taken out of it. Whoever it is
handed to (a court, a records requester, a regulator) often needs to know how
much was withheld, under which rule, and who reviewed it, without seeing what
was withheld. The applied report records all of it, and a deployment reads
what it hands out from there.

```rust,no_run
use elide::audit::Visibility;
use elide::prelude::*;

# async fn redact(
#     orchestrator: Orchestrator,
#     mut document: Document,
# ) -> std::result::Result<(), Box<dyn std::error::Error>> {
let applied = orchestrator.anonymize(&mut document).await?;

// Keep the record, and its digest where whoever carries it cannot change it.
std::fs::write("contract.applied.json", serde_json::to_vec(&applied)?)?;
println!("applied report digest: {}", applied.digest());

// What the output withholds, finding by finding.
for found in applied.parts().entities() {
    let entity = found.entity();
    if let Visibility::Withheld { leak_profile, .. } = entity.visibility() {
        println!("{}: {} withheld ({leak_profile:?})", found.part(), entity.label());
    }
}
# Ok(())
# }
```

## The applied report

Applying a report, with `anonymize` or after a [review](review.md) with
`anonymize_with`, returns an `AppliedReport`: the record of what was redacted.
It is read the same way as a report, through `parts()`, and each entity carries
its whole trail, from recognition through redaction. It is final: neither
`review` nor `anonymize_with` takes one, since a decision recorded after the
document was written would make the trail say what the document does not.

It serializes as a report does and reads back only as an applied report,
against its own digest, so a stored record is never restored as a report to
review again.

## What the output withholds

`visibility()`, on an entity's audit trail or on the entity read without its
modality, says what the output does with it:

- **Withheld:** the output hides it, with the decision that hid it (the
  operator, the rule that chose it, and the policy's reason) and how much what
  replaced it leaks.
- **Kept:** the policy chose an operator that writes the value as it was, such
  as `Keep`.
- **Suppressed:** a reviewer marked it a false positive.
- **Dropped:** detection left it out of its findings, so it was never a
  finding to account for.
- **Unchosen:** no operator was chosen for it: no rule matched it, or the
  report it is in was never applied.

A finding is withheld by what was written in its place, not by what the
operator could have written: under `WithFallback::new(Clamp::new(), Keep)`, a
number the clamp bucketed is withheld, and a value it declined, kept. Only a
redaction of an entity's current decision counts: a later decision to keep it
writes no redaction, so an earlier one stays on its trail without hiding
anything.

The rest of what a record of the redaction needs is on the report too: each
finding's part, its page (`location().page()`), its label, and its kind when
its format flagged it (`content_kind()`); every reviewer decision on the
entity's line, with who made it, the reason given, and when; the [hidden
content](hidden-content.md) stripped (`parts().stripped()`), by part and
kind; and when each finding was redacted.

How far the redaction reached is there as well: the labels the request put in
scope (`in_scope`), the recognizers and enrichers that analyzed each modality
(`analyzed`), each part no pipeline analyzed (`parts().unanalyzed()`), the
hidden-content policy, the format, and the engine. A modality analyzed by no
recognizer, or a part left unanalyzed, had nothing search it.

## What to hand out

What a deployment hands out with the redacted file, a certificate say, is its
own to build from the applied report, along with the policy's name and
version, the output's hash, who uploaded or released a document, and a
signature over the whole. Some of the report is not fit to hand out as it is:

- **The original's digest.** The recipient holds the redacted output, so they
  know all of the original but the withheld values: with the original's
  digest, they could fill in a guess for a low-entropy value (a date of birth,
  an account number), hash the result, and confirm it. To commit to the
  original publicly, salt the digest with a secret the issuer keeps, and
  reveal the salt only to whoever is entitled to check it.
- **Spans and boxes.** Where a finding sat narrows down what was there; its
  part and page say enough.
- **Reviewers:** each decision names its reviewer by the `by` the deployment
  passed to `review`. Pass an identifier fit to show (a role, a pseudonymous
  id), not an email or a full name.
- **Reasons:** a reviewer's reason and a rule's attribution (`Rule::because`)
  are recorded verbatim. Name the rule or the law, never a person, a case, or
  the value.
- **Labels:** each finding carries its label id, so a custom label named after
  a person or a case discloses that name.
- **Operators:** each withheld finding names the operator that hid it, and its
  version. For a keyless, deterministic operator (an unkeyed hash), that tells
  the recipient how to test a guess against what the output holds. Its leak
  profile already says it is not irrecoverable; for a record that will be
  handed out, prefer a keyed or irrecoverable operator.
