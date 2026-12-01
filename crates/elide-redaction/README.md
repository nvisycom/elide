# elide-redaction

[![Build](https://img.shields.io/github/actions/workflow/status/nvisycom/elide/build.yml?branch=main&label=build%20%26%20test&style=flat-square)](https://github.com/nvisycom/elide/actions/workflows/build.yml)

Redaction for PII/PHI: the shipped operators, and the `Anonymizer` and
`Deanonymizer` that select and apply them.

## Overview

Once entities are detected, they have to be hidden — and the *how* is a policy
decision: mask a phone number, replace an email, encrypt a record number so it
can be recovered, drop a whole table row. An **operator** is one such strategy:
it reads an entity's value and returns a modality `Replacement`. Every operator
implements the `Operator` trait from `elide-core`; the reversible ones
(`AesEncrypt`) also implement `ReversibleOperator`.

`Anonymizer` is the redaction counterpart to the detection `Analyzer`. It holds
an ordered list of selection `Rule`s (bind an operator to a label, a tag, a
predicate over a `MatchContext`, or a catch-all fallback) and two paths:

- `pick` runs the rules and records each entity's decision as a `Selected`
  audit event (the operator, how much its output leaks, the rule that matched,
  and the policy's rationale) without reading any data: the decision phase,
  inspectable before anything is applied, while the entities can still be
  edited.
- `anonymize` resolves the same decisions, records any not already on an
  entity's trail, computes each `Replacement`, applies the batch back into the
  target, and records a `Redacted` event naming the operator that ran.

`Deanonymizer` reverses a reversible operator given the key, recovering the
original value.

```rust
use elide_core::entity::{Entity, LabelCatalog, LabelRef};
use elide_core::modality::text::{Text, TextDoc};
use elide_core::recognition::Scope;
use elide_redaction::operators::{Mask, Remove, Replace};
use elide_redaction::{Anonymizer, Rule};

# #[tokio::main(flavor = "current_thread")]
# async fn main() -> elide_core::Result<()> {
let mut document = TextDoc::new("write to alice@example.com");
let mut entities = vec![Entity::fixture("EMAIL_ADDRESS", 9..26)];

Anonymizer::<Text>::new()
    .with_catalog(LabelCatalog::with_builtins())
    .with(Rule::label(LabelRef::new("EMAIL_ADDRESS"), Replace::default()))
    .with(Rule::tag("financial", Mask::stars()))
    .with(Rule::fallback(Remove))
    .anonymize(&mut document, &mut entities, &Scope::default())
    .await?;

assert_eq!(document.text(), "write to [EMAIL_ADDRESS]");
# Ok(())
# }
```

## What's here

- **`operators`** — the shipped operators, grouped by modality:
  - Text/tabular: `Mask`, `Replace`, `Truncate`, `Clamp`, `Pseudonymize`,
    `GeneralizeDate` (feature `datetime`), `Sha2Hash` (`sha2`), `HmacHash`
    (`hmac`), `AesEncrypt` (`aes`), `Fake` (`fake`).
  - Tabular: `DropRow`, `DropColumn` (feature `tabular`).
  - Image: `Blur`, `Pixelate` (feature `image`).
  - Audio: `Beep` (feature `audio`).
  - Cross-modality: `Remove`, `Cover`, `Keep`, and `WithFallback` for composing a
    declining `TryOperator` with a fallback.
- **`vault`** — the `Vault` trait and the default `InMemoryVault`, backing the
  stable per-entity surrogates `Pseudonymize` produces.
- **`generator`** — the pseudonym generators (e.g. `RandomToken`).

## Features

Each modality and each crypto/format operator sits behind a feature so a build
pulls only what it uses: `audio`, `image`, `tabular`, `sha2`,
`hmac`, `aes`, `datetime`, `fake`, plus `serde`/`schema` for (de)serializing
operator config.

The whole-document orchestration over this crate is `elide-engine`. The `elide`
facade re-exports both, under `elide::redaction` for this one.

## Documentation

See [`docs/`](../../docs/) for architecture, security, and API documentation.

## Changelog

See [CHANGELOG.md](../../CHANGELOG.md) for release notes and version history.

## License

Apache 2.0 License, see [LICENSE](../../LICENSE)

## Support

- **Documentation**: [docs.nvisy.com](https://docs.nvisy.com)
- **Issues**: [GitHub Issues](https://github.com/nvisycom/elide/issues)
- **Email**: [hello@nvisy.com](mailto:hello@nvisy.com)
