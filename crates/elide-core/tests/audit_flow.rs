//! End-to-end shape test: two recognizers find the same entity, a
//! fusion combines them into one audited entity, exercising the
//! modality-generic model and the audit DAG the way the toolkit
//! fusion step would.

use std::assert_matches;

use elide_core::entity::audit::AuditKind;
use elide_core::entity::audit::recognition::{ModelId, PatternRule};
use elide_core::entity::{Entity, EntityCoRef, Label, LabelCatalog, LabelLocale, LabelRef};
use elide_core::modality::Modality;
use elide_core::primitive::{
    ComponentId, Confidence, ConfidenceThreshold, CountryCode, LanguageClaim, LanguageTag,
};
use elide_core::{Component, Result};

mod fixtures;
use elide_core::entity::audit::detection::Fused;
use elide_core::entity::audit::recognition::{Model, Pattern};
use fixtures::{Text, TextData, TextLocation, TextReplacement};

/// A trivial "highest confidence wins" fusion: the strongest entity absorbs
/// every other, keeping its own location and score, as the toolkit fusion step
/// does with a fused span and a pooled score.
fn fuse_max_confidence(mut entities: Vec<Entity<Text>>) -> Entity<Text> {
    entities.sort_by(|a, b| b.confidence().partial_cmp(&a.confidence()).unwrap());
    let mut base = entities.remove(0);
    let (confidence, location) = (base.confidence(), base.location().clone());
    base.fuse(
        &entities,
        Fused::new(ComponentId::new("max", "1"), location),
        confidence,
    );
    base
}

#[test]
fn two_recognizers_fuse_into_one() {
    let phone = LabelRef::new("PHONE_NUMBER");

    // Recognizer 1: a regex pattern.
    let pattern_conf = Confidence::new(0.8).unwrap();
    let pattern = Entity::new(
        pattern_conf,
        Pattern::new(
            ComponentId::new("us-phone-pattern", "1"),
            phone.clone(),
            TextLocation::inline(10..22),
            PatternRule {
                name: "phone".into(),
                regex: Some("\\d{3}-\\d{3}-\\d{4}".into()),
                validator: Some("luhn".into()),
            },
        ),
    );

    // Recognizer 2: an NER model, slightly different span, higher confidence.
    let ner_conf = Confidence::new(0.95).unwrap();
    let ner = Entity::new(
        ner_conf,
        Model::new(
            ComponentId::new("ner-model", "1"),
            phone.clone(),
            TextLocation::inline(10..23),
            ModelId {
                name: "ner-model".into(),
                version: Some("2024.1".into()),
            },
        ),
    );

    // Fuse both into one audited entity.
    let entity = fuse_max_confidence(vec![pattern, ner]);

    // The fusion kept the highest-confidence layer's location and score.
    assert_eq!(*entity.label(), phone);
    assert_eq!(entity.confidence(), Confidence::new(0.95).unwrap());

    // The entity has a fresh v7 identity.
    assert_eq!(entity.id().get_version_num(), 7);

    // Both recognitions survive, plus a fusion event.
    assert_eq!(entity.audit().recognizers().count(), 2);
    assert_eq!(entity.audit().events().len(), 3);
    assert_matches!(
        entity.audit().events().last().unwrap().kind,
        AuditKind::Fused(ref dedup) if dedup.strategy.name == "max");
    assert_eq!(
        entity.audit().final_confidence(),
        Some(Confidence::new(0.95).unwrap())
    );

    // The fusion event names both recognizers' heads as its parents, and the
    // whole DAG verifies.
    assert_eq!(entity.audit().events().last().unwrap().parents().len(), 2);
    assert!(entity.audit().verify().is_ok());

    // Coreference is unset by default; attaching it is recorded as an
    // annotation, like everything else the entity says.
    assert!(entity.coref().is_none());
    let entity = entity.with_coref(EntityCoRef::new("ref-1"));
    assert_eq!(entity.coref().map(EntityCoRef::as_str), Some("ref-1"));
    assert_matches!(
        entity.audit().events().last().unwrap().kind,
        AuditKind::Annotated(ref annotation) if annotation.coref.is_some());
    assert!(entity.audit().verify().is_ok());
}

#[test]
fn label_catalog_resolves_refs() {
    let catalog: LabelCatalog = [
        Label::new("phone_number", "phone number").with_localization(
            LanguageTag::english(),
            LabelLocale::described("phone number", "A telephone number"),
        ),
        Label::new("email_address", "email address"),
    ]
    .into_iter()
    .collect();

    let en = LanguageTag::english();
    let phone = LabelRef::new("phone_number");
    assert_eq!(
        catalog.get(&phone).and_then(|l| l.description(&en)),
        Some("A telephone number")
    );
    assert!(catalog.contains(&LabelRef::new("email_address")));
    assert!(!catalog.contains(&LabelRef::new("ssn")));

    // Modality name is a type-level constant.
    assert_eq!(<Text as Modality>::NAME, "text");
}

#[test]
fn threshold_filters_by_confidence() {
    let cutoff = ConfidenceThreshold::BASELINE;
    assert_eq!(cutoff.get(), 0.35);
    assert!(cutoff.passes(Confidence::new(0.95).unwrap()));
    assert!(!cutoff.passes(Confidence::new(0.2).unwrap()));

    // Out-of-range construction returns None.
    assert!(Confidence::new(1.5).is_none());
    assert!(ConfidenceThreshold::new(-0.1).is_none());
}

#[test]
fn language_tag_parses_and_exposes_subtags() {
    let tag = LanguageTag::parse("en-US").unwrap();
    assert_eq!(tag.primary_subtag(), "en");
    assert_eq!(tag.region(), Some("US"));
    assert_eq!(tag.as_str(), "en-US");

    // Malformed tags are rejected.
    assert!(LanguageTag::parse("not a tag!").is_err());
}

#[test]
fn country_code_resolves_iso_codes() {
    let us = CountryCode::from_alpha2("US").unwrap();
    assert_eq!(us.alpha3(), "USA");
    assert_eq!(us.to_string(), "US");
    assert_eq!(CountryCode::from_alpha3("USA").unwrap(), us);

    // Unknown codes are rejected.
    assert!(CountryCode::from_alpha2("ZZ").is_err());
}

#[test]
fn label_map_translates_raw_labels() {
    use elide_core::recognition::LabelMap;

    let map: LabelMap = [
        ("PER", LabelRef::new("PERSON")),
        ("LOC", LabelRef::new("LOCATION")),
    ]
    .into_iter()
    .collect();

    assert_eq!(map.get("PER"), Some(&LabelRef::new("PERSON")));
    assert!(map.contains("LOC"));
    assert!(map.get("ORG").is_none());
}

#[test]
fn recognizer_context_scopes_by_language_and_country() {
    use elide_core::recognition::{Context, Scope, Subject};

    let en_us = LanguageTag::parse("en-US").unwrap();
    let en = LanguageTag::parse("en").unwrap();
    let fr = LanguageTag::parse("fr").unwrap();

    // Primary-subtag matching: "en" matches "en-US".
    assert!(en.matches(&en_us));
    assert!(!en.matches(&fr));

    // Assertions live on the scope; the query methods live on the
    // context, which borrows the scope.
    let scope = Scope::new()
        .with_language(en_us.clone())
        .with_country(CountryCode::from_alpha2("US").unwrap());
    let ctx: Context<'_> = Context::new(&scope);
    // The language queries combine the scope's asserted languages with a
    // subject's detected ones; here the subject detected nothing.
    let subject = Subject::<Text>::new(TextData::new(""));

    // The asserted language is the primary one.
    assert_eq!(ctx.languages(&subject).primary(), Some(&en_us));

    // Country scope: empty always applies; matching applies, non-matching not.
    assert!(ctx.applies_to_country(&[]));
    assert!(ctx.applies_to_country(&[CountryCode::from_alpha2("US").unwrap()]));
    assert!(!ctx.applies_to_country(&[CountryCode::from_alpha2("GB").unwrap()]));

    // Language scope: a matching or empty scope applies, a mismatch does not.
    // The only language is the asserted en-US, so the asserted-OR-detected
    // `applies_to_language` and the asserted-only `applies_to_asserted_language`
    // agree here, each rule scope is checked through both.
    let en_scope = [en];
    let fr_scope = [fr];
    assert!(ctx.languages(&subject).apply_to(&[]));
    assert!(ctx.languages(&subject).apply_to(&en_scope));
    assert!(!ctx.languages(&subject).apply_to(&fr_scope));
    assert!(ctx.languages(&subject).asserted_apply_to(&[]));
    assert!(ctx.languages(&subject).asserted_apply_to(&en_scope));
    assert!(!ctx.languages(&subject).asserted_apply_to(&fr_scope));
}

#[test]
fn a_detected_language_never_filters() {
    use elide_core::recognition::{Context, Scope, Subject};

    let de = LanguageTag::parse("de").unwrap();
    let es = LanguageTag::parse("es").unwrap();

    // No asserted language; a detector reports Spanish with high confidence
    // onto the subject.
    let scope = Scope::new();
    let ctx: Context<'_> = Context::new(&scope);
    let mut subject = Subject::<Text>::new(TextData::new(""));
    subject.detect_language(LanguageClaim::detected(es, Confidence::clamped(0.9)));

    // A German-scoped rule still runs: detection is unreliable and must never
    // suppress a match, only a caller assertion filters by language.
    let de_scope = [de];
    assert!(ctx.languages(&subject).asserted_apply_to(&de_scope));
    // The old asserted-OR-detected filter WOULD suppress it (detected es ≠ de).
    assert!(!ctx.languages(&subject).apply_to(&de_scope));

    // `asserted` excludes the detected one, the caller asserted
    // nothing, so per-language context selection stays permissive rather than
    // keying on the (unreliable) detected `es`.
    assert!(ctx.languages(&subject).asserted().is_empty());
    assert_eq!(
        ctx.languages(&subject).ranked().len(),
        1,
        "detection is still recorded"
    );
}

#[test]
fn operator_trait_shape() {
    use elide_core::primitive::ComponentId;
    use elide_core::redaction::{LeakProfile, Operator, Treatment};

    /// A trivial `[LABEL]`-style replace operator, to exercise the
    /// trait shape and the pure `Replacement` model.
    #[derive(Component)]
    #[component(name = "replace", version = "1.0.0")]
    struct Replace;

    #[async_trait::async_trait]
    impl Operator<Text> for Replace {
        fn leak_profile(&self) -> LeakProfile {
            LeakProfile::Partial
        }

        async fn anonymize(
            &self,
            entity: &Entity<Text>,
            _data: &TextData,
        ) -> Result<Option<Treatment<Text>>> {
            // Pure: computes the replacement, mutates nothing.
            Ok(Some(Treatment::declared(
                self,
                TextReplacement::Replaced(format!("[{}]", entity.label().as_str())),
            )))
        }
    }

    let op = Replace;
    assert_eq!(op.id(), ComponentId::new("replace", "1.0.0"));
    assert_eq!(op.leak_profile(), LeakProfile::Partial);
    assert!(LeakProfile::Exposed < LeakProfile::Recoverable);
    assert!(LeakProfile::Recoverable < LeakProfile::Irrecoverable);

    // Both replacement variants are constructible.
    let _ = TextReplacement::Replaced("[PHONE_NUMBER]".into());
    let _ = TextReplacement::Removed;
}
