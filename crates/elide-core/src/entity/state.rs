//! [`EntityState`]: what an [`Entity`] says, as its trail records it.
//!
//! [`Entity`]: super::Entity

use std::ops::Range;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::{EntityCoRef, LabelRef};
#[cfg(feature = "serde")]
use crate::audit::AuditHash;
use crate::audit::review::ManualIntent;
use crate::audit::{AuditEvent, AuditKind};
use crate::modality::Modality;
use crate::primitive::{Confidence, LanguageTag};

/// What an entity says, read from its trail: set at its origin, and changed by
/// each later event on its line.
///
/// An [`Entity`] is its id, this state, and the trail it is read from; read it
/// with [`Entity::state`]. It changes only as the entity records events, so it
/// always agrees with the trail. It serializes as the entity's own form does
/// between its `id` and its `audit`, so a form defined elsewhere can flatten it
/// and carry every field the entity has.
///
/// [`Entity`]: super::Entity
/// [`Entity::state`]: super::Entity::state
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(bound = "M::Location: Serialize + for<'a> Deserialize<'a>")
)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        bound = "M: schemars::JsonSchema, M::Location: schemars::JsonSchema",
        rename = "{M}EntityState"
    )
)]
pub struct EntityState<M: Modality> {
    /// What kind of sensitive information this is (resolved via a
    /// [`LabelCatalog`]).
    ///
    /// [`LabelCatalog`]: super::LabelCatalog
    #[cfg_attr(
        feature = "schema",
        schemars(description = "What kind of sensitive information this is, by label id.")
    )]
    pub(crate) label: LabelRef,
    /// Location of the entity within the medium (fused, if it came from more
    /// than one detection).
    pub(crate) location: M::Location,
    /// Effective confidence in `0.0..=1.0`, the confidence of the trail's
    /// latest event.
    pub(crate) confidence: Confidence,
    /// Coreference identifier, if a recognizer resolved this entity as one
    /// mention of a cluster. Entities sharing an [`EntityCoRef`] denote the
    /// same real-world thing.
    #[cfg_attr(feature = "serde", serde(default))]
    pub(crate) coref: Option<EntityCoRef>,
    /// The language of this entity's surrounding text, when a recognizer
    /// resolved one. `None` when unknown or language-agnostic.
    #[cfg_attr(feature = "serde", serde(default))]
    #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "The language of the entity's surrounding text, when a recognizer \
            resolved one. Absent or `null` when unknown or language-agnostic."
        )
    )]
    pub(crate) language: Option<LanguageTag>,
    /// Byte range of the match in the *recognized text* it was found in (the
    /// OCR layout text, the audio transcript, or the text payload itself), the
    /// stable key back into that enrichment artifact, where the rich context
    /// lives (which OCR block, which speaker) that the geometric location
    /// cannot hold. `None` for entities not found via text recognition (e.g. a
    /// VLM box). An audit key, not a coordinate: redaction uses the location;
    /// an audit uses this with the artifact.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    #[cfg_attr(
        feature = "schema",
        schemars(
            description = "Byte range of the match in the recognized text it was found in (the OCR \
            layout text, the audio transcript, or the text itself): the key into \
            that enrichment artifact, which holds context the location cannot (which \
            OCR block, which speaker). Absent or `null` for an entity not found in \
            text, such as a vision model's box. An audit key, not a coordinate: \
            redaction uses the location."
        )
    )]
    pub(crate) recognized_range: Option<Range<usize>>,
}

impl<M: Modality> EntityState<M> {
    /// What kind of sensitive information the entity is.
    #[must_use]
    pub fn label(&self) -> &LabelRef {
        &self.label
    }

    /// Where the entity sits in its medium.
    #[must_use]
    pub fn location(&self) -> &M::Location {
        &self.location
    }

    /// The entity's confidence, the confidence of its trail's last event.
    #[must_use]
    pub fn confidence(&self) -> Confidence {
        self.confidence
    }

    /// The coreference cluster the entity is one mention of, if resolved.
    #[must_use]
    pub fn coref(&self) -> Option<&EntityCoRef> {
        self.coref.as_ref()
    }

    /// The language of the entity's surrounding text, if resolved.
    #[must_use]
    pub fn language(&self) -> Option<&LanguageTag> {
        self.language.as_ref()
    }

    /// Where the entity matched in the text it was recognized in, the key back
    /// into an OCR layout or a transcript.
    #[must_use]
    pub fn recognized_range(&self) -> Option<&Range<usize>> {
        self.recognized_range.as_ref()
    }

    /// An entity's state at its origin: `label` at `location`, with
    /// `confidence`, and nothing else known yet.
    pub(crate) fn new(label: LabelRef, location: M::Location, confidence: Confidence) -> Self {
        Self {
            label,
            location,
            confidence,
            coref: None,
            language: None,
            recognized_range: None,
        }
    }

    /// The state `event` starts an entity in, when it is a recognition or a
    /// reviewer's inclusion.
    pub(crate) fn originated(event: &AuditEvent<M>) -> Option<Self> {
        let (label, location, range) = match &event.kind {
            AuditKind::Pattern(p) => (&p.label, &p.location, &p.recognized_range),
            AuditKind::Model(m) => (&m.label, &m.location, &m.recognized_range),
            AuditKind::Flagged(f) => (&f.label, &f.location, &None),
            AuditKind::Included(i) => (&i.label, &i.location, &None),
            _ => return None,
        };
        let mut state = Self::new(label.clone(), location.clone(), event.confidence);
        state.recognized_range.clone_from(range);
        Some(state)
    }

    /// Take the effect of `event`, which follows the entity's origin on its
    /// line: a reviewer's relabel or relocation sets the field it names, a
    /// fusion the fused location, an annotation each field it sets, and every
    /// event the confidence. An event that starts an entity, a recognition or
    /// an inclusion, changes nothing else past the origin.
    pub(crate) fn apply(&mut self, event: &AuditEvent<M>) {
        match &event.kind {
            AuditKind::Manual(manual) => match &manual.intent {
                ManualIntent::Relabel { label } => self.label = label.clone(),
                ManualIntent::Relocate => self.location = manual.location.clone(),
                ManualIntent::Suppress | ManualIntent::Confirm => {}
            },
            AuditKind::Fused(fusion) => self.location = fusion.location.clone(),
            AuditKind::Annotated(annotation) => {
                if let Some(location) = &annotation.location {
                    self.location = location.clone();
                }
                if let Some(range) = &annotation.recognized_range {
                    self.recognized_range = Some(range.clone());
                }
                if let Some(language) = &annotation.language {
                    self.language = Some(language.clone());
                }
                if let Some(coref) = &annotation.coref {
                    self.coref = Some(coref.clone());
                }
            }
            _ => {}
        }
        self.confidence = event.confidence;
    }

    /// Whether `other` says the same as this state.
    #[cfg(feature = "serde")]
    pub(crate) fn agrees(&self, other: &Self) -> bool {
        self.label == other.label
            && self.location.digest() == other.location.digest()
            && self.confidence == other.confidence
            && self.coref == other.coref
            && self.language == other.language
            && self.recognized_range == other.recognized_range
    }
}

#[cfg(all(test, feature = "serde"))]
mod tests {
    use serde_json::Value;

    use crate::entity::Entity;
    use crate::modality::text::Text;

    /// The state serializes as the entity does between its `id` and its
    /// `audit`, so a form that flattens it carries every field the entity has.
    #[test]
    fn the_state_serializes_as_the_entity_does_without_id_and_audit() {
        let entity =
            Entity::<Text>::fixture("EMAIL_ADDRESS", 0..4).with_language("en".parse().unwrap());

        let Value::Object(mut whole) = serde_json::to_value(&entity).unwrap() else {
            panic!("an entity serializes as an object");
        };
        whole.remove("id");
        whole.remove("audit");
        let state = serde_json::to_value(entity.state()).unwrap();

        assert_eq!(state, Value::Object(whole));
    }
}
