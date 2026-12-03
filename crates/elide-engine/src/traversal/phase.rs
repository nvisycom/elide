//! The two [`PartVisitor`]s the part-walk drives: [`Analyze`] (batch the stream
//! leaves, scatter findings, never fold) and [`Redact`] (apply each stream's
//! report entry in place, fold changed blob children back, remove unreadable
//! ones).

use std::collections::{HashMap, HashSet};

use elide_codec::StreamMut;
use elide_core::modality::{DataReader, Modality};
use elide_core::recognition::Scope;
use elide_core::redaction::HiddenContentPolicy;
use elide_core::{Error, Result};

use super::{Child, Fold, PartVisitor};
use crate::Orchestrator;
use crate::part_id::PartId;
use crate::pipeline::{BoxFuture, PartAnalysis, Seeded};
use crate::report::{Artifacts, CharsetRecord, Coverage, ModalityTag, Report, StrippedRecord};

/// The analysis phase: batch each level's streams through the pipeline for
/// their modality and scatter the findings and enrichment artifact into the
/// report, keyed by part id. Blob children never fold back (analysis mutates the
/// report, not the document).
pub(crate) struct Analyze<'p> {
    /// Prior enrichment to seed each part with: a re-run's restored artifacts,
    /// or none on a first pass.
    pub(crate) prior: Option<&'p Artifacts>,
    /// The orchestrator's analysis scope.
    pub(crate) scope: &'p Scope,
    /// The report this run writes its findings into.
    pub(crate) report: &'p mut Report,
    /// The enrichment artifacts this run produces.
    pub(crate) artifacts: &'p mut Artifacts,
    /// The hidden content this run sees stripped.
    pub(crate) stripped: StrippedRecord,
    /// The charsets this run reads text parts in.
    pub(crate) charsets: CharsetRecord,
    /// How far this run reaches: what analyzed each modality, and the parts
    /// nothing analyzed.
    pub(crate) coverage: Coverage,
}

impl PartVisitor for Analyze<'_> {
    fn visit_streams<'a>(
        &'a mut self,
        orchestrator: &'a Orchestrator,
        mut streams: Vec<(PartId, StreamMut<'a>)>,
        policy: HiddenContentPolicy,
    ) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            // Same-modality parts analyze together, so an OCR/STT enricher issues
            // one batched provider round-trip across them. Each pipeline claims the
            // handles it covers; leftovers have no covering pipeline (pass-through).
            for pipeline in orchestrator.pipelines() {
                let (mine, rest): (Vec<_>, Vec<_>) = streams
                    .into_iter()
                    .partition(|(_, handle)| pipeline.matches(handle));
                streams = rest;
                if mine.is_empty() {
                    continue;
                }
                // An empty catalog asks for nothing, so the analyzer runs none of
                // its enrichers or recognizers.
                let mut analyzed = pipeline.analyzed();
                if self.scope.catalog.is_empty() {
                    analyzed.recognizers.clear();
                    analyzed.enrichers.clear();
                }
                self.coverage.record(analyzed);
                let (ids, handles): (Vec<PartId>, Vec<StreamMut<'_>>) = mine.into_iter().unzip();
                let mut parts: Vec<Seeded<'_, '_>> = ids
                    .iter()
                    .zip(handles)
                    .map(|(id, stream)| Seeded {
                        stream,
                        seed: self
                            .prior
                            .and_then(|prior| prior.parts.get(id))
                            .map(|e| e.artifact.as_ref()),
                    })
                    .collect();
                let analyses = pipeline
                    .analyze_streams(&mut parts, self.scope, policy)
                    .await?;
                for (id, PartAnalysis { entities, artifact }) in ids.into_iter().zip(analyses) {
                    let tag = ModalityTag::of_group(entities.as_ref());
                    self.report.parts.insert(id.clone(), entities);
                    if let Some(artifact) = artifact {
                        self.artifacts.set_part(id, tag, artifact);
                    }
                }
            }
            // What no pipeline claimed passes through unanalyzed.
            for (id, stream) in streams {
                self.coverage
                    .unanalyzed
                    .insert(id, stream.modality().to_owned());
            }
            // Analysis writes the report, not the document, so nothing "changed".
            Ok(false)
        })
    }

    fn fold_child(&mut self, _child: Child<'_>) -> Result<Fold> {
        Ok(Fold::Keep)
    }

    fn stripped(&mut self) -> &mut StrippedRecord {
        &mut self.stripped
    }

    fn charsets(&mut self) -> &mut CharsetRecord {
        &mut self.charsets
    }
}

/// The redaction phase: redact each stream in place through its report
/// entry, fold a changed blob child's re-encoded bytes back into its parent,
/// and remove a blob no codec can read.
pub(crate) struct Redact<'p> {
    /// The (possibly edited) report to apply; entities gain a redaction event.
    pub(crate) report: &'p mut Report,
    /// The hidden content this run sees stripped.
    pub(crate) stripped: StrippedRecord,
    /// The charsets this run reads text parts in.
    pub(crate) charsets: CharsetRecord,
    /// The report parts this run applied, so a part the walk never reached is
    /// caught rather than silently left unredacted.
    pub(crate) applied: HashSet<PartId>,
}

impl PartVisitor for Redact<'_> {
    fn visit_streams<'a>(
        &'a mut self,
        orchestrator: &'a Orchestrator,
        streams: Vec<(PartId, StreamMut<'a>)>,
        _policy: HiddenContentPolicy,
    ) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            let mut changed = false;
            for (part_id, mut handle) in streams {
                let Some(entities) = self.report.parts.get_mut(&part_id) else {
                    continue;
                };
                // Nothing to apply is nothing lost, whatever the group's modality.
                if entities.is_empty() {
                    continue;
                }
                let Some(pipeline) = orchestrator.pipeline_for(entities.modality()) else {
                    // Entities with no pipeline to apply them would ship the part
                    // unredacted.
                    return Err(Error::malformed(format!(
                        "no pipeline is registered for the {} entities of part `{part_id}`",
                        entities.modality_name()
                    )));
                };
                changed |= pipeline
                    .apply_stream(&mut handle, entities.as_mut(), orchestrator.scope())
                    .await?;
                self.applied.insert(part_id);
            }
            Ok(changed)
        })
    }

    fn fold_child(&mut self, child: Child<'_>) -> Result<Fold> {
        // A changed child re-encodes its own redacted subtree and folds back; an
        // unchanged one keeps its parent's original blob bytes, so an untouched
        // embedding is never re-serialized; one no codec can read is removed.
        Ok(match child {
            Child::Decoded {
                document,
                changed: true,
            } => Fold::Replace(document.encode()?),
            Child::Decoded { changed: false, .. } => Fold::Keep,
            Child::Unredactable => Fold::Remove,
        })
    }

    fn stripped(&mut self) -> &mut StrippedRecord {
        &mut self.stripped
    }

    fn charsets(&mut self) -> &mut CharsetRecord {
        &mut self.charsets
    }
}

/// The read visitor: the data at each of a set of locations, each in the part
/// its [`PartId`] names, leaving the document as it is.
pub(crate) struct Read<'r, M: Modality> {
    /// The locations to read, each with the part it is in.
    locations: &'r [(PartId, M::Location)],
    /// The index in `locations` of each location to read, by its part.
    by_part: HashMap<&'r PartId, Vec<usize>>,
    /// The read at each location, by its index in `locations`.
    data: Vec<Option<Result<M::Data>>>,
    /// The hidden content the walk sees stripped, which a read does not report.
    stripped: StrippedRecord,
    /// The charsets the walk reads text parts in, which a read does not report.
    charsets: CharsetRecord,
}

impl<'r, M: Modality> Read<'r, M> {
    /// A read of each of `locations`.
    pub(crate) fn new(locations: &'r [(PartId, M::Location)]) -> Self {
        let mut by_part: HashMap<&'r PartId, Vec<usize>> = HashMap::new();
        for (i, (part_id, _)) in locations.iter().enumerate() {
            by_part.entry(part_id).or_default().push(i);
        }
        Self {
            locations,
            by_part,
            data: locations.iter().map(|_| None).collect(),
            stripped: StrippedRecord::default(),
            charsets: CharsetRecord::default(),
        }
    }

    /// The read at each location, in the order they were given: its data, or
    /// [`NotFound`](elide_core::ErrorKind::NotFound) when its part is not in
    /// the document walked.
    pub(crate) fn finish(self) -> Vec<Result<M::Data>> {
        self.data
            .into_iter()
            .zip(self.locations)
            .map(|(read, (part_id, _))| {
                read.unwrap_or_else(|| {
                    Err(Error::not_found(format!(
                        "no {} part `{part_id}` in the document",
                        M::NAME
                    )))
                })
            })
            .collect()
    }
}

impl<M: Modality> PartVisitor for Read<'_, M> {
    fn visit_streams<'a>(
        &'a mut self,
        _orchestrator: &'a Orchestrator,
        streams: Vec<(PartId, StreamMut<'a>)>,
        _policy: HiddenContentPolicy,
    ) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            for (part_id, handle) in streams {
                let Some(wanted) = self.by_part.get(&part_id) else {
                    continue;
                };
                let Some(stream) = handle.downcast::<M>() else {
                    for &i in wanted {
                        self.data[i] = Some(Err(Error::malformed(format!(
                            "part `{part_id}` is not of the {} modality",
                            M::NAME
                        ))));
                    }
                    continue;
                };
                for &i in wanted {
                    self.data[i] = Some(stream.read_at(&self.locations[i].1).await);
                }
            }
            Ok(false)
        })
    }

    fn fold_child(&mut self, _child: Child<'_>) -> Result<Fold> {
        Ok(Fold::Keep)
    }

    fn stripped(&mut self) -> &mut StrippedRecord {
        &mut self.stripped
    }

    fn charsets(&mut self) -> &mut CharsetRecord {
        &mut self.charsets
    }

    fn enters(&self, part: &PartId) -> bool {
        self.by_part.keys().any(|wanted| part.contains(wanted))
    }
}
