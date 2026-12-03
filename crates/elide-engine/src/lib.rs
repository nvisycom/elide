#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc = include_str!("../README.md")]

pub mod certificate;
mod part_id;
mod pipeline;
pub mod report;
pub mod review;
pub mod schema;
mod traversal;

use std::any::TypeId;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use elide_codec::Document;
use elide_core::audit::AuditHash;
use elide_core::modality::Modality;
use elide_core::modality::text::Text;
use elide_core::recognition::Scope;
use elide_core::{Error, Result};
use elide_detection::Analyzer;
use elide_format::FormatRegistry;
use elide_redaction::Anonymizer;

pub use self::part_id::PartId;
use self::pipeline::{ErasedPipeline, ModalityPipeline, metadata};
use self::report::{
    AnalyzedDocument, AppliedReport, Artifacts, CharsetRecord, Coverage, ENGINE, Report,
    StrippedRecord, WalkRecord,
};
use self::review::{ProposedEdit, Review, ReviewPolicy, Reviewer};
use self::schema::{Schema, SerdeModality};
use self::traversal::{Analyze, Read, Redact, Walk};

/// Drives detection and redaction across a document, part by part.
///
/// Covers a [`Document`]'s own content and its cross-modality container
/// parts. Built with one [`with_modality`] call per modality the caller wants
/// redacted, plus a [`with_registry`] for the codec that decodes container
/// parts. Then run over a document the registry decoded with [`analyze`] +
/// [`anonymize_with`] (or the [`anonymize`] shorthand), one report per
/// document. The document's modality is never named at the call site: the
/// document and every container part are offered to each registered
/// pipeline until one matches, so the orchestrator works the same whatever a
/// document turns out to be.
///
/// Holds the [`FormatRegistry`] used to decode each container part and an
/// erased pipeline per modality, keyed by the modality's [`TypeId`].
///
/// Every orchestrator drives [`Metadata`] without being configured: a field's
/// format labels it, so each surfaced field the scope's catalog declares (every
/// one, under [`Disposition::FlagEverything`]) is detected, and erased unless
/// [`with_anonymizer`] sets another treatment. Under `FlagEverything` for
/// collaboration, each comment, author, and tracked deletion a format labels is
/// an entity too, so every orchestrator also drives text, with no recognizers
/// until [`with_analyzer`] or [`with_modality`] sets some. Every pipeline's
/// anonymizer ends in a rule erasing flagged hidden content its own rules do not
/// cover, so a flagged item is redacted unless a caller rule (a [`Keep`], say)
/// matches it first.
///
/// [`with_modality`]: Orchestrator::with_modality
/// [`with_registry`]: Orchestrator::with_registry
/// [`analyze`]: Orchestrator::analyze
/// [`anonymize_with`]: Orchestrator::anonymize_with
/// [`anonymize`]: Orchestrator::anonymize
/// [`with_anonymizer`]: Orchestrator::with_anonymizer
/// [`with_analyzer`]: Orchestrator::with_analyzer
/// [`Keep`]: elide_redaction::operators::Keep
/// [`Metadata`]: elide_core::modality::metadata::Metadata
/// [`Disposition::FlagEverything`]: elide_core::redaction::Disposition::FlagEverything
pub struct Orchestrator {
    registry: FormatRegistry,
    pipelines: HashMap<TypeId, Box<dyn ErasedPipeline>>,
    /// Rebuilds a serialized [`Report`] or [`Artifacts`], registered
    /// alongside each pipeline so it covers exactly the orchestrator's
    /// modalities.
    schema: Schema,
    scope: Scope,
    review_policy: Arc<dyn ReviewPolicy>,
}

impl Default for Orchestrator {
    fn default() -> Self {
        let mut orchestrator = Self {
            registry: FormatRegistry::default(),
            pipelines: HashMap::new(),
            schema: Schema::new(),
            scope: Scope::default(),
            review_policy: Arc::new(|_: &ProposedEdit<'_>| Ok(())),
        };
        orchestrator.insert_pipeline(metadata::pipeline());
        orchestrator.insert_pipeline(ModalityPipeline::<Text>::new(
            Analyzer::new(),
            Anonymizer::new(),
        ));
        orchestrator
    }
}

impl Orchestrator {
    /// A new orchestrator: only the built-in [`Metadata`] pipeline and a [`Text`]
    /// pipeline that detects nothing and erases only flagged hidden content, an
    /// empty [`Scope`], and an empty [`FormatRegistry`] (so container parts do
    /// not decode until one is supplied via [`with_registry`]).
    ///
    /// [`with_registry`]: Self::with_registry
    /// [`Text`]: elide_core::modality::text::Text
    /// [`Metadata`]: elide_core::modality::metadata::Metadata
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the [`FormatRegistry`] that decodes the documents embedded in a
    /// document.
    ///
    /// A document that embeds none needs no registry; one that does (a DOCX
    /// with an embedded image, …) needs one that covers their formats,
    /// typically [`FormatRegistry::with_builtin`].
    ///
    /// [`FormatRegistry::with_builtin`]: elide_format::FormatRegistry::with_builtin
    #[must_use]
    pub fn with_registry(mut self, registry: FormatRegistry) -> Self {
        self.registry = registry;
        self
    }

    /// Set the run-wide default [`Scope`], shared by every modality pipeline.
    ///
    /// The caller's analysis-wide assertions: languages, jurisdictions, tags,
    /// catalog, correlation id.
    ///
    /// A `Scope` is modality-free, so one drives every part alike; no need to
    /// repeat it per [`with_modality`].
    ///
    /// [`with_modality`]: Self::with_modality
    #[must_use]
    pub fn with_scope(mut self, scope: Scope) -> Self {
        self.scope = scope;
        self
    }

    /// Set the [`ReviewPolicy`] that decides which edits [`review`] accepts:
    /// the standard [`Protect`](review::Protect) and [`RequireReason`](review::RequireReason),
    /// combined with [`and`](ReviewPolicy::and), or a policy of the
    /// deployment's own.
    ///
    /// The default accepts every edit.
    ///
    /// [`review`]: Self::review
    #[must_use]
    pub fn with_review_policy(mut self, policy: impl ReviewPolicy + 'static) -> Self {
        self.review_policy = Arc::new(policy);
        self
    }

    /// Register the detection and redaction pipeline for modality `M`.
    ///
    /// A part that decodes to `M` is driven by this pipeline; parts of a
    /// modality with no registered pipeline pass through untouched.
    /// Re-registering a modality replaces both halves. For [`Metadata`] the
    /// halves add to the flagged fields rather than replace them.
    ///
    /// When a modality only ever detects *or* only ever redacts, register just
    /// the half it needs with [`with_analyzer`] / [`with_anonymizer`] instead,
    /// the other half defaults to a no-op, which still erases flagged hidden
    /// content.
    ///
    /// # Panics
    ///
    /// When another modality is registered under `M`'s
    /// [name](elide_core::modality::Modality::NAME).
    ///
    /// [`with_analyzer`]: Self::with_analyzer
    /// [`with_anonymizer`]: Self::with_anonymizer
    /// [`Metadata`]: elide_core::modality::metadata::Metadata
    #[must_use]
    pub fn with_modality<M>(mut self, analyzer: Analyzer<M>, anonymizer: Anonymizer<M>) -> Self
    where
        M: SerdeModality,
    {
        match self.modality_pipeline_mut::<M>() {
            Some(pipeline) => {
                pipeline.analyzer = analyzer;
                pipeline.set_anonymizer(anonymizer);
            }
            None => self.insert_pipeline(ModalityPipeline::new(analyzer, anonymizer)),
        }
        self
    }

    /// Register or update only the *analyzer* for modality `M`, the detection
    /// half.
    ///
    /// If a pipeline for `M` already exists, its analyzer is replaced and its
    /// anonymizer kept; otherwise a new pipeline is created with a no-op
    /// [`Anonymizer::new`] as the redaction half.
    ///
    /// For a modality a caller only ever [`analyze`]s (never redacts): there is
    /// no need to fabricate an anonymizer to satisfy [`with_modality`].
    ///
    /// # Panics
    ///
    /// When another modality is registered under `M`'s
    /// [name](elide_core::modality::Modality::NAME).
    ///
    /// [`analyze`]: Self::analyze
    /// [`with_modality`]: Self::with_modality
    #[must_use]
    pub fn with_analyzer<M>(mut self, analyzer: Analyzer<M>) -> Self
    where
        M: SerdeModality,
    {
        match self.modality_pipeline_mut::<M>() {
            Some(pipeline) => pipeline.analyzer = analyzer,
            None => self.insert_pipeline(ModalityPipeline::new(analyzer, Anonymizer::new())),
        }
        self
    }

    /// Register or update only the *anonymizer* for modality `M`, the redaction
    /// half.
    ///
    /// If a pipeline for `M` already exists, its anonymizer is replaced and its
    /// analyzer kept; otherwise a new pipeline is created with a no-op
    /// [`Analyzer::new`] as the detection half.
    ///
    /// For a modality whose entities are supplied out-of-band (a rebuilt report)
    /// and only redacted: there is no need to fabricate an analyzer.
    ///
    /// # Panics
    ///
    /// When another modality is registered under `M`'s
    /// [name](elide_core::modality::Modality::NAME).
    #[must_use]
    pub fn with_anonymizer<M>(mut self, anonymizer: Anonymizer<M>) -> Self
    where
        M: SerdeModality,
    {
        match self.modality_pipeline_mut::<M>() {
            Some(pipeline) => pipeline.set_anonymizer(anonymizer),
            None => self.insert_pipeline(ModalityPipeline::new(Analyzer::new(), anonymizer)),
        }
        self
    }

    /// The registered pipeline for `M`, recovered to its concrete type, or
    /// `None` if none is registered. The downcast holds because the pipeline is
    /// keyed by `TypeId::of::<M>()`.
    fn modality_pipeline_mut<M>(&mut self) -> Option<&mut ModalityPipeline<M>>
    where
        M: Modality,
    {
        self.pipelines
            .get_mut(&TypeId::of::<M>())?
            .as_any_mut()
            .downcast_mut::<ModalityPipeline<M>>()
    }

    /// Insert `pipeline` for `M` and register its deserialize parser.
    fn insert_pipeline<M>(&mut self, pipeline: ModalityPipeline<M>)
    where
        M: SerdeModality,
    {
        self.pipelines.insert(TypeId::of::<M>(), Box::new(pipeline));
        self.schema.register::<M>();
    }

    /// The registered pipelines, for the part-walk phases to classify and
    /// drive streams.
    pub(crate) fn pipelines(&self) -> impl Iterator<Item = &dyn ErasedPipeline> {
        self.pipelines.values().map(Box::as_ref)
    }

    /// The pipeline for `modality`, or `None` when none is registered for it.
    pub(crate) fn pipeline_for(&self, modality: TypeId) -> Option<&dyn ErasedPipeline> {
        self.pipelines.get(&modality).map(Box::as_ref)
    }

    /// The orchestrator's default scope, used by the redaction phase.
    pub(crate) fn scope(&self) -> &Scope {
        &self.scope
    }

    /// The format registry used to decode container blobs, for the part-walk.
    pub(crate) fn registry(&self) -> &FormatRegistry {
        &self.registry
    }

    /// Detect the entities of `document`, without redacting them.
    ///
    /// Covers the document's own content *and* every container part
    /// whose modality has a registered pipeline. Returns an
    /// [`AnalyzedDocument`]: its [`report`] to hand to [`anonymize_with`], and
    /// the [`artifacts`] (the OCR/transcript enrichment) to persist across a
    /// review gap and pass to [`re_analyze`], which reuses them instead of
    /// re-enriching.
    ///
    /// The report carries the document's [source](Document::source), so it
    /// applies to that document alone. The document's own content is the
    /// [root](PartId::root) part, and each container
    /// part is keyed by its path beneath it. The document, and each part, is
    /// offered to every pipeline until one matches its modality; that pipeline
    /// analyzes it. A document or part with no matching pipeline (or that no
    /// codec can decode) passes through untouched.
    ///
    /// Read a part with [`Report::parts`] keyed by its [`PartId`], and change
    /// what it says with a [`Review`] applied by [`review`](Self::review)
    /// before applying.
    ///
    /// # Errors
    ///
    /// [`MalformedInput`](elide_core::ErrorKind::MalformedInput) for a
    /// document not decoded through a format, which no report can be tied to.
    ///
    /// [`with_scope`]: Self::with_scope
    /// [`anonymize_with`]: Self::anonymize_with
    /// [`re_analyze`]: Self::re_analyze
    /// [`report`]: AnalyzedDocument::report
    /// [`artifacts`]: AnalyzedDocument::artifacts
    pub async fn analyze(&self, document: &mut Document) -> Result<AnalyzedDocument> {
        // A first pass is a re-run seeded with nothing, so every part enriches
        // from scratch. Sharing the driver keeps the two entry points from
        // drifting.
        self.drive(document, None).await
    }

    /// Re-detect over `document`, reusing the enrichment from a `prior`
    /// analysis.
    ///
    /// Each group's recognition is seeded with the artifact from `prior`, so
    /// the OCR/transcript is reused rather than recomputed. The re-run
    /// counterpart to [`analyze`](Self::analyze), for detection separated in
    /// time from a first pass: after the review gap, re-run recognition (with
    /// another recognizer, say) without paying for OCR/STT again.
    ///
    /// A group `prior` has no artifact for, a part it never analyzed, re-runs
    /// from an empty (default) artifact, i.e. it re-enriches. The report
    /// [lists](crate::report::Analyzed::enrichers) this orchestrator's
    /// enrichers for each modality either way, what `prior` restored taken as
    /// theirs, unless the scope's catalog is empty and nothing ran.
    ///
    /// # Errors
    ///
    /// [`MalformedInput`](elide_core::ErrorKind::MalformedInput) when `prior`
    /// was produced from another document (another
    /// [source](Document::source)): its content would be read as this one's.
    pub async fn re_analyze(
        &self,
        document: &mut Document,
        prior: &Artifacts,
    ) -> Result<AnalyzedDocument> {
        if !prior.covers(document) {
            return Err(Error::malformed(
                "the artifact set was made from another document",
            ));
        }
        self.drive(document, Some(prior)).await
    }

    /// The shared analyze driver behind [`analyze`](Self::analyze) and
    /// [`re_analyze`](Self::re_analyze): drive the document's own content and
    /// every container part through the matching pipeline, each seeded with its
    /// prior enrichment from `prior` (none on a first pass, so every group
    /// enriches from scratch). The seeded artifact is downcast against the
    /// group's modality by the erased pipeline, so a `prior` entry for a
    /// different modality is no seed and that group re-enriches.
    async fn drive(
        &self,
        document: &mut Document,
        prior: Option<&Artifacts>,
    ) -> Result<AnalyzedDocument> {
        let source = decoded(document)?;
        let mut report = Report::new(source);
        let mut artifacts = Artifacts::new(source);
        // The analysis phase batches each level's same-modality streams and
        // scatters the findings; blobs decode into their own child documents
        // and recurse.
        let mut visitor = Analyze {
            prior,
            scope: &self.scope,
            report: &mut report,
            artifacts: &mut artifacts,
            stripped: StrippedRecord::default(),
            charsets: CharsetRecord::default(),
            coverage: Coverage::default(),
        };
        Walk::new(self, &mut visitor)
            .parts(document, &PartId::root())
            .await?;
        let walk = walked(document, visitor.stripped, visitor.charsets);
        let mut coverage = visitor.coverage;
        coverage.set_in_scope(self.scope.catalog.refs());
        report.walk = walk;
        report.coverage = coverage;

        Ok(AnalyzedDocument { report, artifacts })
    }

    /// Apply a (possibly reviewed) [`Report`] back onto the `document` it
    /// covers.
    ///
    /// It redacts each stream in place and folds each blob's redacted bytes
    /// back up the document's part tree; re-encode the document
    /// (`document.encode()`) to serialize the result.
    ///
    /// A stream is redacted in place through the pipeline for its modality;
    /// a blob is decoded into its own child document, redacted the same
    /// way, re-encoded, and folded back into its parent via its `replace_blob`. A
    /// document's own `encode` then writes it out post-order, so a nested
    /// document re-encodes (carrying its *own* redaction) before the level
    /// above writes it.
    ///
    /// Returns the [`AppliedReport`]: redaction stamps a redaction event into
    /// each entity's provenance, so its entities carry the full audit trail
    /// (recognition through redaction). Serialize it to hand the audit to a
    /// caller.
    ///
    /// # Errors
    ///
    /// [`MalformedInput`] when the report was made from another document
    /// (another [source](Document::source)), or a report part with entities
    /// cannot be applied: no pipeline is registered for its modality, its
    /// stream is of another modality, or it names no part of `document`. The
    /// document may already be partly redacted then; do not encode it.
    ///
    /// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub async fn anonymize_with(
        &self,
        document: &mut Document,
        mut report: Report,
    ) -> Result<AppliedReport> {
        if !report.covers(document) {
            return Err(Error::malformed(
                "the report was made from another document",
            ));
        }
        // Applying mutates the entities (each gains a redaction event), so it
        // happens on `report`'s own groups, which are returned as the audit
        // trail. The document redacts its streams in place and folds its blobs
        // bottom-up through the recursion.
        // What the applied report says the walk saw (what was stripped, the
        // policy, the format) is this walk's, whatever the report passed in
        // carried; how far the analysis reached is carried as it was.
        let mut visitor = Redact {
            report: &mut report,
            stripped: StrippedRecord::default(),
            charsets: CharsetRecord::default(),
            applied: HashSet::new(),
        };
        Walk::new(self, &mut visitor)
            .parts(document, &PartId::root())
            .await?;
        let walk = walked(document, visitor.stripped, visitor.charsets);
        let applied = visitor.applied;
        // A part the walk never reached (a hand-built or edited report naming a
        // part the document does not have) would leave its entities unredacted.
        if let Some(id) = report.parts.iter().find_map(|(id, entities)| {
            (!entities.is_empty() && !applied.contains(id)).then_some(id)
        }) {
            return Err(Error::malformed(format!(
                "report part `{id}` names no part of the document"
            )));
        }
        report.walk = walk;
        Ok(AppliedReport(report))
    }

    /// Apply `review`, made by `by`, to `report`, under the orchestrator's
    /// [`ReviewPolicy`].
    ///
    /// `by` is the reviewer as the deployment authenticated them: a review
    /// carries what was decided and why, never who decided it, so it cannot
    /// speak for anyone else. A certificate shows `by` as given, so a
    /// deployment that hands certificates out passes an identifier it is
    /// willing to show (a role, a pseudonymous id), not an email. Each edit is recorded on the entities it touches,
    /// naming `by` and the edit's reason, and sets what it changes: an include
    /// adds an entity, started by an `Included` event, a relabel or relocation
    /// changes the entity's label or location, and a suppression or a
    /// confirmation decides whether it is redacted, each as a `Manual` event.
    /// Edits apply in order, each checked against the policy as the edits
    /// before it left the part. The review applies whole or not at all: a
    /// refused edit leaves the report as it was.
    ///
    /// # Errors
    ///
    /// [`Integrity`](elide_core::ErrorKind::Integrity) when the review was made
    /// against another report, or an earlier version of this one;
    /// [`NotFound`](elide_core::ErrorKind::NotFound) when an edit names an
    /// entity its part does not hold, or a part the report holds as another
    /// modality; [`MalformedInput`](elide_core::ErrorKind::MalformedInput) when
    /// `by` is blank or an include reuses an entity id;
    /// [`Refused`](elide_core::ErrorKind::Refused) when the policy refuses an
    /// edit.
    pub fn review(&self, report: &mut Report, review: &Review, by: &str) -> Result<()> {
        let reviewer = Reviewer {
            policy: self.review_policy.as_ref(),
            by,
        };
        review.apply(report, reviewer)
    }

    /// Record on every entity of `report` the operator [`anonymize_with`] will
    /// apply to it, as a `Selected` event, without touching any document.
    ///
    /// Each part is picked by the anonymizer registered for its modality, under
    /// the orchestrator's [`with_scope`], the same ones [`anonymize_with`]
    /// applies with, so the plan a reviewer sees is the plan that runs.
    /// Overlapping entities resolve to one operator, as they will at apply. A
    /// part of a modality with no pipeline is skipped, as [`anonymize_with`]
    /// passes it through. Picking again after a review edit records only what
    /// changed, as [`Anonymizer::pick`] does: an entity whose latest pick is
    /// already this decision gains nothing, while a new operator, rule, or
    /// rationale is recorded anew, even under the same operator.
    ///
    /// # Errors
    ///
    /// [`MalformedInput`](elide_core::ErrorKind::MalformedInput) when a part's
    /// entities are not of the modality the report keys it under (a hand-built
    /// or deserialized report).
    ///
    /// [`anonymize_with`]: Self::anonymize_with
    /// [`with_scope`]: Self::with_scope
    /// [`Anonymizer::pick`]: elide_redaction::Anonymizer::pick
    pub fn pick(&self, report: &mut Report) -> Result<()> {
        for entities in report.parts.values_mut() {
            if let Some(pipeline) = self.pipelines.get(&entities.modality()) {
                pipeline.pick(entities.as_mut(), &self.scope)?;
            }
        }
        Ok(())
    }

    /// Read the data at each of `locations` in `document`, each a location in
    /// the part its [`PartId`] names: one result per location, in the order
    /// given.
    ///
    /// The random-access counterpart to the redaction walk: a review layer
    /// reads what an entity covers (its matched text, its cell) from the
    /// document it was detected in, before [`anonymize_with`] changes it.
    /// Parts inside embedded files are reached the way [`analyze`] reached
    /// them; an embedding holding no part to read is not decoded.
    ///
    /// A location fails on its own, so one unreadable location costs only its
    /// own read: [`NotFound`](elide_core::ErrorKind::NotFound) when its part is
    /// not in `document`, and [`MalformedInput`](elide_core::ErrorKind::MalformedInput)
    /// when the part is not of modality `M` or the location addresses nothing
    /// in it.
    ///
    /// # Errors
    ///
    /// A decode error of an embedding on the way, which leaves every location
    /// unread.
    ///
    /// [`analyze`]: Self::analyze
    /// [`anonymize_with`]: Self::anonymize_with
    pub async fn read<M: Modality>(
        &self,
        document: &mut Document,
        locations: &[(PartId, M::Location)],
    ) -> Result<Vec<Result<M::Data>>> {
        let mut visitor = Read::<M>::new(locations);
        Walk::new(self, &mut visitor)
            .parts(document, &PartId::root())
            .await?;
        Ok(visitor.finish())
    }

    /// Detect and redact `document` in one call, with no review.
    ///
    /// Convenience: [`analyze`] then [`anonymize_with`] with no editing step.
    /// Returns the [`AppliedReport`], whose entities carry the full audit
    /// trail (recognition through redaction).
    ///
    /// Use the two phases directly when you need to inspect or edit the
    /// detected entities (drop a false positive, retag) between detection
    /// and redaction.
    ///
    /// [`analyze`]: Self::analyze
    /// [`anonymize_with`]: Self::anonymize_with
    pub async fn anonymize(&self, document: &mut Document) -> Result<AppliedReport> {
        let analyzed = self.analyze(document).await?;
        self.anonymize_with(document, analyzed.report).await
    }

    /// The [`Schema`] for this orchestrator's modalities, to
    /// rebuild a serialized [`Report`], [`Review`], or [`Artifacts`] against
    /// exactly the modalities it registers pipelines for.
    ///
    /// The round trip for a review layer: [`analyze`], store the report and
    /// keep its [digest](Report::digest), read it back against that digest,
    /// [`review`] it with the reviewer's [`Review`], and [`anonymize_with`] it.
    /// Persist the [`artifacts`] the same way to hand to [`re_analyze`].
    ///
    /// [`analyze`]: Self::analyze
    /// [`review`]: Self::review
    /// [`anonymize_with`]: Self::anonymize_with
    /// [`re_analyze`]: Self::re_analyze
    /// [`artifacts`]: AnalyzedDocument::artifacts
    #[must_use]
    pub fn schema(&self) -> &Schema {
        &self.schema
    }
}

/// The [source](Document::source) of `document`, which the report and artifact
/// set it yields carry.
///
/// # Errors
///
/// [`MalformedInput`](elide_core::ErrorKind::MalformedInput) for a document
/// not decoded through a format, which no report can be tied to.
fn decoded(document: &Document) -> Result<AuditHash> {
    document.source().ok_or_else(|| {
        Error::malformed(
            "the document was not decoded through a format, so no report can be tied to its \
             content",
        )
    })
}

/// What a walk over `document` saw: what was `stripped`, the `charsets` its
/// text was read in, and the document's policy and format, under this engine.
fn walked(document: &Document, stripped: StrippedRecord, charsets: CharsetRecord) -> WalkRecord {
    WalkRecord {
        stripped,
        charsets,
        policy: document.hidden_content_policy(),
        format: document.format_id().as_str().to_owned(),
        engine: ENGINE.to_owned(),
    }
}
