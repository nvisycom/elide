# elide-detection

[![Build](https://img.shields.io/github/actions/workflow/status/nvisycom/elide/build.yml?branch=main&label=build%20%26%20test&style=flat-square)](https://github.com/nvisycom/elide/actions/workflows/build.yml)

The detection engine for PII/PHI: the `Analyzer` and its `Layer` pipeline.

## Overview

Finding sensitive data is more than running one recognizer. A real pipeline
enriches the input (detecting its language, say), runs several recognizers that
each emit entities independently, then reconciles those overlapping, duplicated,
differently-scored findings into one clean set. This crate is that engine.

`Analyzer` is the Presidio-style "find" entry point. Enrichers, recognizers, and
layers are added with `with_*` builders, each in the order it should run;
`analyze` then runs three phases — enrich (sequential), recognize (concurrent),
reduce (the layers) — and returns the reconciled entities.

```rust,ignore
use elide_detection::Analyzer;
use elide_detection::overlap::{FuseLayer, ReconcileLayer, Structural};

let analysis = Analyzer::new()
    .with_recognizer(us_phone)
    .with_recognizer(ner)
    // Fuse same-label overlaps into one entity...
    .with_layer(FuseLayer::max())
    // ...then arbitrate cross-label overlaps.
    .with_layer(ReconcileLayer::structural())
    .analyze(data, &scope)
    .await?;
let findings = analysis.entities.iter().filter(|entity| !entity.is_dropped());
```

The `layer` module ships the reduce stages, each a `Layer` run in order after
recognition. A layer sees the request's `Context` and decides each entity's
fate: keep it, reject it, or drop it in favor of another. A layer is a
`Component`, and the analyzer records a `Dropped` event naming the layer's id,
and the id of the finding it lost to, if any, on everything it drops. Dropped
entities stay in `Analysis::entities`, suppressed so redaction leaves them
alone, but what a `Discard` layer leaves out: all of them (`Discard::all()`),
or one layer's (`Discard::out_of_scope()`, what the catalog drops), but for an
entity a kept drop lost an overlap to.

A layer is a middleware over the layers added after it, the catalog innermost:
it records its decisions in a `LayerOutput` and hands them to `Next::run`,
which runs the rest on what it kept and returns their `Outcome`.

- **overlap** — decide what happens to overlapping entities. A
  `GroupPredicate` chooses *which* entities cluster (`SameLabel` same-label,
  `CrossLabel` cross-label); two layers act on the clusters:
  - **`FuseLayer`** — fuse each cluster of the same finding into one entity
    over the union of their spans, pooling confidence over every member
    (`FuseLayer::max()` or `FuseLayer::noisy_or()`).
  - **`ReconcileLayer`** — arbitrate each pair with a `Reconciler`:
    - **`Structural`** — geometry-aware cross-label handling: keep nestings,
      and either auto-resolve a true conflict (`Structural::standard()`) or
      flag it for human review (`Structural::standard().reviewing()`).
    - **`Exclusive`** — one finding per span; **`Permissive`** — keep every
      overlap (Presidio-style), deferring to the edit step.
    - **`Subsume`** — wraps any of them to drop a nested finding weaker than
      its container by at least a margin (`0` by default); the default
      `ReconcileLayer::structural()` is `Subsume<Structural>`.
- **filter** — drop entities below a confidence threshold (`ThresholdLayer`),
  and the labels the request's catalog does not declare (`CatalogFilter`),
  which the analyzer runs innermost, after every other layer; and leave drops
  out of the analysis (`Discard`).

The engine is modality-generic: the same `Analyzer<M>` drives text, tabular,
image, and audio detection.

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
