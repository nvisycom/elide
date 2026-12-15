//! The codec round-trip driver for the e2e tests: [`Fixture`] /
//! [`PipelineOutcome`].
//!
//! [`Fixture`] wires the same flow the `redact-txt` example does, decode
//! (codec) → analyze (`Analyzer`) → anonymize (`Anonymizer`) → encode, into one
//! helper the per-format tests call, generic over any [`TextRecognizable`]: the
//! [`Text`] formats (`txt`, `json`, `html`), [`Tabular`] (`csv`), and container
//! bodies. It builds its orchestrator through [`TestOrchestrator`], the single
//! construction path the pipeline tests share.
//!
//! [`TestOrchestrator`]: super::orchestrator::TestOrchestrator

use elide::codec::{Document, FormatRegistry, TypedStream};
use elide::content::HiddenContentPolicy;
use elide::detection::Analyzer;
use elide::entity::{Entity, Label, LabelCatalog, builtins};
#[cfg(feature = "stt")]
use elide::modality::audio::Audio;
#[cfg(feature = "image")]
use elide::modality::image::Image;
#[cfg(feature = "tabular")]
use elide::modality::tabular::Tabular;
use elide::modality::text::Text;
use elide::modality::{ChunkReader, DataReader, DataWriter, Modality, TextRecognizable};
use elide::primitive::LanguageTag;
use elide::recognition::Scope;
use elide::redaction::operators::{Mask, Remove, Replace};
use elide::redaction::{Anonymizer, Operator, Rule};
use elide::report::{CharsetItem, Report};
use elide::schema::SerdeModality;
use elide::{Error, ErrorKind, Orchestrator, PartId, Result};

#[cfg(all(feature = "image", feature = "llm"))]
use super::orchestrator::image_analyzer;
use super::orchestrator::{
    TestOrchestrator, build_analyzer, build_anonymizer, default_text_analyzer,
};

/// The single fixture document's name in the report, its depth-1 part key.
const DOC: &str = "document";

/// Outcome of one end-to-end run: the entities that survived dedup and the
/// re-encoded redacted document.
pub struct PipelineOutcome<M: Modality> {
    /// Entities detected and reconciled, in source coordinates. The
    /// pre-redaction snapshot, taken before `anonymize_with` runs.
    pub entities: Vec<Entity<M>>,
    /// The document's entities recovered from the report `anonymize_with`
    /// returns: the same entities, now each carrying a redaction event in its
    /// provenance. Empty when no pipeline ran for the document.
    pub audited: Vec<Entity<M>>,
    /// Re-encoded document after redaction, as raw bytes. For text formats this
    /// is in the charset the input was read in; for a UTF-8 one, use
    /// [`redacted_text`]; for container formats (DOCX) it is the rebuilt
    /// package, use [`part`] to read one entry.
    ///
    /// [`redacted_text`]: Self::redacted_text
    /// [`part`]: Self::part
    pub redacted: Vec<u8>,
    /// The charset each text part not in UTF-8 was read in, as the applied
    /// report records it.
    pub charsets: Vec<CharsetItem>,
}

impl<M: Modality> PipelineOutcome<M> {
    /// The redacted output decoded as UTF-8 text. Panics if it is not (i.e. for
    /// a binary container format, read a [`part`]).
    ///
    /// [`part`]: Self::part
    pub fn redacted_text(&self) -> String {
        String::from_utf8(self.redacted.clone()).expect("redacted output is UTF-8 text")
    }

    /// Read one entry out of the redacted output, treating it as an OPC package
    /// (DOCX/XLSX). Returns the entry bytes decompressed, or `None` if absent.
    /// The OOXML packaging lives in `elide-office`, so the read goes through
    /// its part reader rather than reconstructing the zip here.
    pub fn part(&self, name: &str) -> Option<Vec<u8>> {
        elide_office::test_util::read_part(&self.redacted, name)
    }

    /// Every text-bearing part of the redacted package (OOXML container
    /// formats), each *decompressed* to `(name, text)`.
    ///
    /// Decompressing is what makes a leak scan sound: the archive stores each
    /// part deflated, so a plaintext value can straddle the deflate stream and
    /// a substring check over the *raw* container bytes would give a false
    /// pass. `elide-office` owns this, read the parts back out, then scan.
    pub fn text_parts(&self) -> Vec<(String, String)> {
        elide_office::test_util::text_parts(&self.redacted)
    }

    /// Assert that no value in `pii` survives in any text-bearing part of the
    /// redacted package, the end-to-end leak guarantee. Scans the decompressed
    /// [`text_parts`], so it holds against the real part bytes, not the
    /// deflated container.
    ///
    /// [`text_parts`]: Self::text_parts
    pub fn assert_no_pii(&self, pii: &[&str]) {
        for (name, text) in self.text_parts() {
            for value in pii {
                assert!(
                    !text.contains(value),
                    "PII `{value}` survived in part `{name}`",
                );
            }
        }
    }
}

/// A codec fixture the e2e tests load: the inlined source bytes, the extension
/// the codec registry resolves on, and the on-disk path the redacted artifact
/// is written next to.
///
/// Construct one per format with [`include_bytes!`] for `source` (so the same
/// shape serves text formats and binary containers like DOCX) and the matching
/// `testdata/` path, then call [`run`] / [`run_tabular`].
///
/// [`run`]: Self::run
/// [`run_tabular`]: Self::run_tabular
pub struct Fixture {
    /// Absolute path to the fixture on disk; the artifact writer derives its
    /// `testdata/audits` and `testdata/results` output dirs from this.
    pub path: &'static str,
    /// Fixture body the codec decodes (compile-time inlined bytes).
    pub source: &'static [u8],
    /// Extension hint the codec registry resolves on (`"txt"`, …).
    pub extension: &'static str,
}

impl Fixture {
    /// Run the pipeline as the [`Text`] modality (`txt`, `json`, `html`, and a
    /// DOCX's body), over the default built-in registry.
    pub async fn run(&self) -> Result<PipelineOutcome<Text>> {
        self.run_with_policy(HiddenContentPolicy::default()).await
    }

    /// Run the [`Text`] pipeline with the fixture's hidden content handled
    /// under `policy`.
    pub async fn run_with_policy(
        &self,
        policy: HiddenContentPolicy,
    ) -> Result<PipelineOutcome<Text>> {
        self.run_typed::<Text>(FormatRegistry::with_builtin(), policy)
            .await
    }

    /// Run the [`Text`] pipeline over a caller-supplied `registry`, so a test
    /// can swap in a customized format (e.g. the raster PDF handler via
    /// [`pdf_format_with`]).
    ///
    /// [`pdf_format_with`]: elide::codec::pdf::pdf_format_with
    pub async fn run_with(&self, registry: FormatRegistry) -> Result<PipelineOutcome<Text>> {
        self.run_typed::<Text>(registry, HiddenContentPolicy::default())
            .await
    }

    /// Run the [`Text`] pipeline with the request [`LabelCatalog`] scoped to
    /// `labels`, so a test can assert that only the requested entity types are
    /// emitted (and everything else is left in place). An empty `labels`
    /// iterator would request nothing; pass the labels under test.
    pub async fn run_with_labels(
        &self,
        labels: impl IntoIterator<Item = Label>,
    ) -> Result<PipelineOutcome<Text>> {
        let scope = Scope::new().with_catalog(labels.into_iter().collect());
        self.run_typed_with::<Text>(
            FormatRegistry::with_builtin(),
            HiddenContentPolicy::default(),
            scope,
        )
        .await
    }

    /// Run the [`Text`] pipeline with a caller-**asserted** language, so a test
    /// can exercise the soft language signal: a match from a pattern whose
    /// locale the asserted language contradicts is confidence-demoted (and
    /// typically pruned by the threshold). An assertion also suppresses
    /// language *detection* (the assertion is authoritative).
    pub async fn run_with_language(&self, language: LanguageTag) -> Result<PipelineOutcome<Text>> {
        let scope = Scope::new()
            .with_language(language)
            .with_catalog(LabelCatalog::with_builtins());
        self.run_typed_with::<Text>(
            FormatRegistry::with_builtin(),
            HiddenContentPolicy::default(),
            scope,
        )
        .await
    }

    /// Run the pipeline as the [`Tabular`] modality (`csv`).
    ///
    /// [`Tabular`]: elide::modality::tabular::Tabular
    #[cfg(feature = "tabular")]
    pub async fn run_tabular(&self) -> Result<PipelineOutcome<Tabular>> {
        self.run_tabular_with_policy(HiddenContentPolicy::default())
            .await
    }

    /// Run the [`Tabular`] pipeline with the fixture's hidden content handled
    /// under `policy`.
    ///
    /// [`Tabular`]: elide::modality::tabular::Tabular
    #[cfg(feature = "tabular")]
    pub async fn run_tabular_with_policy(
        &self,
        policy: HiddenContentPolicy,
    ) -> Result<PipelineOutcome<Tabular>> {
        self.run_typed::<Tabular>(FormatRegistry::with_builtin(), policy)
            .await
    }

    /// Run the pipeline as the [`Audio`] modality (`wav`, `mp3`).
    ///
    /// The audio path differs from the text formats: recognition reads a
    /// *transcript* an STT enricher stamps onto the call, not the codec's byte
    /// payload. Here the enricher is backed by the no-op mock STT backend, so
    /// no transcript is produced and no entities are detected, the clip
    /// round-trips through decode → analyze → anonymize → encode unchanged.
    /// That still exercises the whole audio codec + pipeline wiring end to end.
    ///
    /// [`Audio`]: elide::modality::audio::Audio
    #[cfg(feature = "stt")]
    pub async fn run_audio(&self) -> Result<PipelineOutcome<Audio>> {
        use elide::enrichment::stt::{MockBackend, SttEnricher};
        use elide::redaction::operators::{Cover, Remove};

        let registry = FormatRegistry::with_builtin();
        let mut document = self
            .decode_document::<Audio>(&registry, HiddenContentPolicy::default())
            .await?;

        // The mock STT backend transcribes nothing, so recognition finds
        // nothing; the anonymizer would silence/erase any time spans it did.
        let analyzer = Analyzer::new()
            .with_enricher(SttEnricher::new(MockBackend::new()).with_name("mock-stt"));
        let anonymizer = Anonymizer::new()
            .with(Rule::label(
                builtins::PHONE_NUMBER.to_ref(),
                Cover::default(),
            ))
            .with(Rule::fallback(Remove));

        // A built-in catalog so the analyzer runs the enricher (the mock STT
        // still transcribes nothing), the point is to drive the whole codec +
        // enricher path, not to detect.
        let orchestrator = Orchestrator::new()
            .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
            .with_registry(registry)
            .with_modality::<Audio>(analyzer, anonymizer);

        let report = orchestrator.analyze(&mut document).await?.report;
        let entities: Vec<Entity<Audio>> = report
            .parts()
            .get::<Audio>(&PartId::root())
            .map(|part| part.entities().to_vec())
            .unwrap_or_default();
        self.write_entities(&report);
        let applied = orchestrator.anonymize_with(&mut document, report).await?;
        let audited: Vec<Entity<Audio>> = applied
            .parts()
            .get::<Audio>(&PartId::root())
            .map(|part| part.entities().to_vec())
            .unwrap_or_default();

        let redacted = document.encode()?.as_bytes().to_vec();
        self.write_redacted(&redacted);
        Ok(PipelineOutcome {
            entities,
            audited,
            redacted,
            charsets: applied.parts().charsets().collect(),
        })
    }

    /// Run the pipeline as the [`Image`] modality (`png`, `jpeg`, `tiff`).
    ///
    /// Recognition reads OCR text an [`OcrEnricher`] stamps onto the call, not
    /// the codec's image bytes. Here the enricher is backed by the no-op mock
    /// OCR backend, so no text is recognized and no entities are found, the
    /// image round-trips through decode → analyze → anonymize → encode
    /// unchanged. That still exercises the whole image codec + OCR pipeline
    /// wiring end to end.
    ///
    /// [`OcrEnricher`]: elide::enrichment::ocr::OcrEnricher
    /// [`Image`]: elide::modality::image::Image
    #[cfg(feature = "ocr")]
    pub async fn run_image(&self) -> Result<PipelineOutcome<Image>> {
        use elide::enrichment::ocr::{MockBackend, OcrEnricher};
        use elide::redaction::operators::Cover;

        let registry = FormatRegistry::with_builtin();
        let mut document = self
            .decode_document::<Image>(&registry, HiddenContentPolicy::default())
            .await?;

        // The mock OCR backend recognizes nothing, so recognition finds
        // nothing; the anonymizer would cover any regions it did.
        let analyzer = Analyzer::new()
            .with_enricher(OcrEnricher::new(MockBackend::new()).with_name("mock-ocr"));
        let anonymizer = Anonymizer::new().with(Rule::fallback(Cover::default()));

        // A built-in catalog so the analyzer runs the enricher (the mock OCR
        // still recognizes nothing), the point is to drive the whole codec +
        // enricher path, not to detect.
        let orchestrator = Orchestrator::new()
            .with_scope(Scope::new().with_catalog(LabelCatalog::with_builtins()))
            .with_registry(registry)
            .with_modality::<Image>(analyzer, anonymizer);

        let report = orchestrator.analyze(&mut document).await?.report;
        let entities: Vec<Entity<Image>> = report
            .parts()
            .get::<Image>(&PartId::root())
            .map(|part| part.entities().to_vec())
            .unwrap_or_default();
        self.write_entities(&report);
        let applied = orchestrator.anonymize_with(&mut document, report).await?;
        let audited: Vec<Entity<Image>> = applied
            .parts()
            .get::<Image>(&PartId::root())
            .map(|part| part.entities().to_vec())
            .unwrap_or_default();

        let redacted = document.encode()?.as_bytes().to_vec();
        self.write_redacted(&redacted);
        Ok(PipelineOutcome {
            entities,
            audited,
            redacted,
            charsets: applied.parts().charsets().collect(),
        })
    }

    /// Decode this fixture as modality `M`, redact it through the master
    /// [`Orchestrator`] (body + any container parts), encode, write the
    /// `*.out.*` and entities artifacts, and return the outcome. Panics with a
    /// descriptive message on any stage failure.
    ///
    /// The orchestrator registers a pipeline for the body modality `M` and,
    /// when the `llm` feature is on, an image pipeline (mock backend) so a
    /// container fixture's embedded media is driven too. Registering the image
    /// modality is format-neutral: it only fires for a document that actually
    /// has image parts (a DOCX), and is inert for the rest.
    async fn run_typed<M>(
        &self,
        registry: FormatRegistry,
        policy: HiddenContentPolicy,
    ) -> Result<PipelineOutcome<M>>
    where
        M: TextRecognizable + SerdeModality,
        Replace: Operator<M>,
        Mask: Operator<M>,
    {
        // No asserted language: the analyzer's `LinguaEnricher` detects each
        // document's languages, so a multilingual fixture activates every one
        // of its languages' per-language context (asserting a single language
        // would suppress detection, see `LinguaEnricher::enrich`). The catalog
        // requests every built-in label, so recognizers emit all they find.
        let scope = Scope::new().with_catalog(LabelCatalog::with_builtins());
        self.run_typed_with::<M>(registry, policy, scope).await
    }

    /// [`run_typed`] with a caller-supplied [`Scope`], so a test can scope the
    /// [`LabelCatalog`] (which entity types to emit), assert a language, or set
    /// other request-level state.
    ///
    /// [`run_typed`]: Self::run_typed
    async fn run_typed_with<M>(
        &self,
        registry: FormatRegistry,
        policy: HiddenContentPolicy,
        scope: Scope,
    ) -> Result<PipelineOutcome<M>>
    where
        M: TextRecognizable + SerdeModality,
        Replace: Operator<M>,
        Mask: Operator<M>,
    {
        let mut document = self.decode_document::<M>(&registry, policy).await?;

        // One scope, shared across every modality pipeline. Built through
        // `TestOrchestrator`, the shared construction path.
        let builder = TestOrchestrator::bare()
            .with_registry(registry)
            .with_scope(scope)
            .with_body::<M>(build_analyzer::<M>()?, build_anonymizer::<M>());
        // Drive embedded images too when the image recognizer is available.
        #[cfg(all(feature = "image", feature = "llm"))]
        let builder = builder.with_image(image_analyzer()?, Anonymizer::new());
        // A container's text streams (an XLSX workbook's comments and
        // drawings) are the Text modality, so register a Text pipeline to
        // drive them. When the body modality already is Text this re-registers
        // the same pipeline, which is a no-op; when it is Tabular it adds the
        // pipeline the container parts need.
        let builder = builder.with_text(default_text_analyzer()?, build_anonymizer::<Text>());
        let orchestrator = builder.build();

        // Two phases so the entities surface for assertions: detect, copy
        // the document's own entities out, then apply with no editing.
        let report = orchestrator.analyze(&mut document).await?.report;
        let entities: Vec<Entity<M>> = report
            .parts()
            .get::<M>(&PartId::root())
            .map(|part| part.entities().to_vec())
            .unwrap_or_default();
        // Write the detected entities as JSON for inspection before the
        // report is consumed by `anonymize_with`.
        self.write_entities(&report);
        let applied = orchestrator.anonymize_with(&mut document, report).await?;
        // The returned report's entities now carry the redaction event ,
        // the post-redaction audit trail.
        let audited: Vec<Entity<M>> = applied
            .parts()
            .get::<M>(&PartId::root())
            .map(|part| part.entities().to_vec())
            .unwrap_or_default();

        let redacted = document.encode()?.as_bytes().to_vec();

        self.write_redacted(&redacted);
        Ok(PipelineOutcome {
            entities,
            audited,
            redacted,
            charsets: applied.parts().charsets().collect(),
        })
    }

    /// Decode this fixture's bytes into a named [`Document`] whose body stream
    /// is the `M` modality, its hidden content handled under `policy`,
    /// resolving the format from the fixture's extension.
    ///
    /// Asserts the body modality so a fixture whose extension decodes to
    /// another modality (a `.txt` run through `run_audio`) fails here with
    /// [`CapabilityUnavailable`], rather than analyzing to no findings and
    /// reporting a hollow round trip.
    ///
    /// [`CapabilityUnavailable`]: ErrorKind::CapabilityUnavailable
    async fn decode_document<M: Modality>(
        &self,
        registry: &FormatRegistry,
        policy: HiddenContentPolicy,
    ) -> Result<Document> {
        let mut document = registry
            .decode(self.source, self.extension, &policy)
            .await?;
        let body_is_m = document
            .streams_mut()
            .first()
            .is_some_and(|(_, stream)| stream.is::<M>());
        if !body_is_m {
            return Err(Error::capability_unavailable(format!(
                "{} did not resolve to the {} modality",
                self.extension,
                M::NAME
            )));
        }
        Ok(document)
    }

    /// Write the serialized detection [`Report`] to `testdata/audits/` as
    /// `{filename}.json` (e.g. `body_header_hyperlink.docx.json`): the body and
    /// any container parts' findings, grouped by part id. The whole `audits/`
    /// directory is gitignored.
    fn write_entities(&self, report: &Report) {
        let dir = self.output_dir("audits");
        let file = std::path::Path::new(self.path)
            .file_name()
            .expect("fixture has a file name");
        let out = dir.join(format!("{}.json", file.to_string_lossy()));
        let json = serde_json::to_string_pretty(report).expect("report serializes");
        std::fs::write(&out, json).unwrap_or_else(|e| panic!("write audit {}: {e}", out.display()));
    }

    /// Write the redacted document to `testdata/results/` as
    /// `{stem}.out.{ext}`. The whole `results/` directory is gitignored.
    fn write_redacted(&self, redacted: &[u8]) {
        let dir = self.output_dir("results");
        let stem = std::path::Path::new(self.path)
            .file_stem()
            .and_then(|s| s.to_str())
            .expect("fixture has a UTF-8 stem");
        let out = dir.join(format!("{stem}.out.{}", self.extension));
        std::fs::write(&out, redacted)
            .unwrap_or_else(|e| panic!("write result {}: {e}", out.display()));
    }

    /// The `testdata/<kind>/` directory for generated artifacts, created if
    /// absent. `kind` is `audits` (serialized reports) or `results` (redacted
    /// documents); both sit beside the input fixtures and are gitignored so a
    /// test run never dirties the tree.
    fn output_dir(&self, kind: &str) -> std::path::PathBuf {
        let dir = std::path::Path::new(self.path)
            .parent()
            .expect("fixture has a parent testdata dir")
            .join(kind);
        std::fs::create_dir_all(&dir)
            .unwrap_or_else(|e| panic!("create {} dir {}: {e}", kind, dir.display()));
        dir
    }
}
