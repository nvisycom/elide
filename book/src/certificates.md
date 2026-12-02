# Certificates

A redacted file says nothing about what was taken out of it. Whoever it is
handed to (a court, a records requester, a regulator) often needs to know:
how much was withheld, under which rule, and who reviewed it, without seeing
what was withheld. A redaction certificate says exactly that.

```rust,no_run
use elide::prelude::*;

# async fn certify(
#     orchestrator: Orchestrator,
#     mut document: Document,
# ) -> std::result::Result<(), Box<dyn std::error::Error>> {
let applied = orchestrator.anonymize(&mut document).await?;

// Keep the record, and its digest where whoever carries it cannot change it.
std::fs::write("contract.applied.json", serde_json::to_vec(&applied)?)?;
println!("applied report digest: {}", applied.digest());

// The certificate to hand over with the redacted file.
let certificate = applied.certificate();
println!(
    "{}: {} withheld on pages {:?}, {} left visible",
    certificate.source,
    certificate.withheld.len(),
    certificate.pages(),
    certificate.disclosed.len(),
);
std::fs::write("contract.certificate.json", serde_json::to_vec(&certificate)?)?;
# Ok(())
# }
```

## The applied report

Applying a report, with `anonymize` or after a
[review](review.md) with `anonymize_with`, returns an `AppliedReport`: the
record of what was redacted. It is read the same way as a report, through
`parts()`, and each entity carries its whole trail, from recognition through
redaction. It is final: neither `review` nor `anonymize_with` takes one, since
a decision recorded after the document was written would make the trail say
what the document does not.

It serializes as a report does and reads back only as an applied report,
against its own digest, so a stored record is never restored as a report to
review again.

## What a certificate holds

`applied.certificate()` reads a `Certificate` from the record: the report's id
and the applied report's digest, so it can be checked against the record it
came from, and the document's source (the digest of its bytes and the policy
it was decoded under), which names the exact input it is about. It lists:

- **Withheld:** each finding the output hides, with its part, page, and
  label, how much what replaced it leaks, and the operator, rule, and policy
  reason that hid it. It names no span or box, which would narrow down what
  was there.
- **Disclosed:** each finding left visible, and why: a reviewer suppressed it,
  the policy kept it (with an operator that writes the value as it was, such
  as `Keep`), or no rule matched it.

A finding is withheld by what was written in its place, not by what the
operator could have written: under `WithFallback::new(Clamp::new(), Keep)`, a
number the clamp bucketed is withheld, and a value it declined, kept.
- **Decisions:** every reviewer decision, naming its finding by id, with who
  made it, the reason given, and when. A relabel records the label it
  replaced.
- **Stripped:** the [hidden content](hidden-content.md) removed.
- **Redacted at:** when its last finding was redacted.

Some facts are read from these rather than stored beside them, so a
certificate read back never contradicts itself: `certificate.pages()` lists
the pages with a finding withheld, for a paged document, and
`certificate.reviewers()` each reviewer's count of decisions and their time
span. The number withheld is `certificate.withheld.len()`.

A finding detection dropped was never a finding, so it is left out. Every
value withheld is left out too: a certificate carries labels, places, and
decisions, never what was matched.

A certificate serializes to JSON, and with the `schema` feature derives a
JSON Schema, so a deployment can check one it receives.

## What a deployment adds

A certificate holds only what the applied report can back. The policy's name
and version, the files' hashes, who uploaded or released a document, and a
signature over the whole are the deployment's to add around it, along with
any rendering of it as a page for a person to read.
