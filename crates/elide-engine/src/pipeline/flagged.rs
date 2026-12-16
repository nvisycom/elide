//! Hidden content selected by what it is, and the rule that erases it.
//!
//! A format surfaces hidden content it keeps as a stream of its kind, or as
//! segments (chunks) of their own kind, each labelled when the format knows
//! what the whole segment is. The document's [`EffectiveContentPolicy`] then
//! decides which segments are entities, the same way whatever the modality:
//!
//! - under [`Flag`](ContentDisposition::Flag), every segment of the kind,
//!   labelled by its own label or its kind's reserved label;
//! - under [`Scan`](ContentDisposition::Scan), each labelled segment whose label
//!   the scope's catalog declares, since the label is what the segment is,
//!   whatever a recognizer finds in it;
//! - visible content, and content of a kind stripped at decode, makes none.
//!
//! The selection reads the chunks the analyzer reads, once: a [`Selecting`]
//! stream hands them on to it.

use std::cell::Cell;

use elide_codec::TypedStream;
use elide_core::audit::recognition::Flagged;
use elide_core::content::{ContentDisposition, ContentKind, EffectiveContentPolicy};
use elide_core::entity::{Entity, LabelRef};
use elide_core::modality::text::Text;
use elide_core::modality::{Chunk, ChunkReader, Modality, repeated_id};
use elide_core::primitive::Confidence;
use elide_core::recognition::Scope;
use elide_core::redaction::{Attribution, Operator};
use elide_core::{Error, Result};
use elide_redaction::operators::Remove;
use elide_redaction::{MatchContext, Rule};

/// The attribution the erase rule records on what it erases.
const FLAGGED_ATTRIBUTION: &str = "flagged-hidden-content";

/// How a modality erases flagged hidden content no caller rule covers.
///
/// Every pipeline's anonymizer ends in its modality's [`erase_rule`], so a
/// flagged segment is hidden content the policy chose to redact, not kept
/// merely because the caller's rules name none of its labels. A caller rule
/// matching it still wins, [`Keep`] included. Text, a table, and audio remove
/// it; an image, which cannot lose its pixels, covers it. A modality with no
/// rule, the default, would keep it unredacted, so flagging content in it is
/// refused.
///
/// [`erase_rule`]: Self::erase_rule
/// [`Keep`]: elide_redaction::operators::Keep
pub trait EraseFlagged: Modality {
    /// The rule erasing each flagged entity no earlier rule covers.
    ///
    /// It matches an entity whose trail [is flagged]; `None` for a modality
    /// with no operator that erases a whole segment.
    ///
    /// [is flagged]: elide_core::audit::AuditLog::is_flagged
    fn erase_rule() -> Option<Rule<Self>> {
        None
    }
}

impl EraseFlagged for Text {
    fn erase_rule() -> Option<Rule<Self>> {
        Some(erasing(Remove))
    }
}

#[cfg(feature = "tabular")]
impl EraseFlagged for elide_core::modality::tabular::Tabular {
    fn erase_rule() -> Option<Rule<Self>> {
        Some(erasing(Remove))
    }
}

#[cfg(feature = "audio")]
impl EraseFlagged for elide_audio::modality::Audio {
    fn erase_rule() -> Option<Rule<Self>> {
        Some(erasing(Remove))
    }
}

#[cfg(feature = "image")]
impl EraseFlagged for elide_image::modality::Image {
    fn erase_rule() -> Option<Rule<Self>> {
        Some(erasing(elide_redaction::operators::Cover::default()))
    }
}

/// The rule erasing each flagged entity of modality `M` with `operator`.
fn erasing<M: Modality>(operator: impl Operator<M> + 'static) -> Rule<M> {
    Rule::predicate(
        |cx: &MatchContext<'_, M>| cx.entity.audit().is_flagged(),
        operator,
    )
    .because(Attribution::freeform(FLAGGED_ATTRIBUTION))
}

/// A stream as the analyzer reads it, its chunks read at most once.
///
/// The chunks the selection read are handed to the analyzer, so the stream is
/// not read again.
pub(super) struct Selecting<'a, 's, M: Modality> {
    stream: &'a TypedStream<'s, M>,
    read: Cell<Option<Vec<Chunk<M>>>>,
}

impl<M: Modality> ChunkReader<M> for Selecting<'_, '_, M> {
    fn chunks(&self) -> Result<Vec<Chunk<M>>> {
        match self.read.take() {
            Some(chunks) => Ok(chunks),
            None => self.stream.chunks(),
        }
    }

    fn lift(&self, chunk: &Chunk<M>, entity: Entity<M>) -> Option<Entity<M>> {
        self.stream.lift(chunk, entity)
    }
}

/// `stream` as the analyzer reads it, and one entity per segment of it that
/// `policy` selects, each covering the whole segment where it is in the
/// stream.
///
/// A segment is present or it is not, nothing probabilistic to weigh, so each
/// entity carries [`Confidence::MAX`].
///
/// # Errors
///
/// - Returns the stream's decode error.
/// - [`ErrorKind::MalformedInput`] if two segments share an id: a redaction or
///   a review addressing one by its id would reach the other.
/// - [`ErrorKind::CapabilityUnavailable`] if a segment is selected in a
///   modality with no [`erase_rule`](EraseFlagged::erase_rule), so it would be
///   kept unredacted.
///
/// [`ErrorKind::CapabilityUnavailable`]: elide_core::ErrorKind::CapabilityUnavailable
/// [`ErrorKind::MalformedInput`]: elide_core::ErrorKind::MalformedInput
pub(super) fn select<'a, 's, M: EraseFlagged>(
    stream: &'a TypedStream<'s, M>,
    scope: &Scope,
    policy: EffectiveContentPolicy,
) -> Result<(Selecting<'a, 's, M>, Vec<Entity<M>>)> {
    let kind = stream.kind();
    // Nothing to select, so the analyzer reads the stream itself: the policy
    // keeps no hidden content, or the stream is visible content of a modality
    // whose chunks never say otherwise.
    if !policy.keeps_hidden() || (kind.is_visible() && !M::SEGMENTED) {
        let selecting = Selecting {
            stream,
            read: Cell::new(None),
        };
        return Ok((selecting, Vec::new()));
    }
    let flagged_by = stream.id();
    let chunks = stream.chunks()?;
    if let Some(twice) = repeated_id(chunks.iter().filter_map(|chunk| chunk.id.as_deref())) {
        return Err(Error::malformed(format!(
            "{flagged_by} names two segments `{twice}`"
        )));
    }
    let entities: Vec<_> = chunks
        .iter()
        .filter_map(|chunk| {
            let kind = chunk.kind_in(kind);
            let label = selected(policy, scope, kind, chunk.label.as_ref())?;
            let location = stream
                .locate(chunk, M::segment_location(chunk))
                .unwrap_or_else(|| chunk.location.clone());
            let mut flagged = Flagged::new(flagged_by.clone(), label, location, kind);
            if let Some(id) = &chunk.id {
                flagged = flagged.with_segment(id.clone());
            }
            Some(Entity::new(Confidence::MAX, flagged))
        })
        .collect();
    if !entities.is_empty() && M::erase_rule().is_none() {
        return Err(Error::capability_unavailable(format!(
            "{flagged_by} flags hidden content in {}, which has no rule to erase it",
            M::NAME
        )));
    }
    let selecting = Selecting {
        stream,
        read: Cell::new(Some(chunks)),
    };
    Ok((selecting, entities))
}

/// The label a segment of `kind`, labelled `label` by its format, is an
/// entity of under `policy`, or `None` when it is not one.
fn selected(
    policy: EffectiveContentPolicy,
    scope: &Scope,
    kind: ContentKind,
    label: Option<&LabelRef>,
) -> Option<LabelRef> {
    if kind.is_visible() {
        return None;
    }
    match policy.disposition(kind) {
        ContentDisposition::Flag => Some(label.cloned().unwrap_or_else(|| kind.label())),
        ContentDisposition::Scan => label.filter(|label| scope.catalog.contains(label)).cloned(),
        ContentDisposition::Strip => None,
    }
}

#[cfg(test)]
mod tests {
    use elide_core::content::{ContentKind, HiddenContentPolicy};
    use elide_core::entity::LabelCatalog;

    use super::*;

    fn has_rule<M: EraseFlagged>() -> bool {
        M::erase_rule().is_some()
    }

    #[test]
    fn every_modality_that_can_erase_has_the_rule() {
        assert!(has_rule::<Text>());
        #[cfg(feature = "tabular")]
        assert!(has_rule::<elide_core::modality::tabular::Tabular>());
        #[cfg(feature = "image")]
        assert!(has_rule::<elide_image::modality::Image>());
        #[cfg(feature = "audio")]
        assert!(has_rule::<elide_audio::modality::Audio>());
    }

    fn resolved(policy: &HiddenContentPolicy) -> EffectiveContentPolicy {
        policy.resolve(|_| true)
    }

    #[test]
    fn a_flagged_class_selects_every_segment_by_its_label_or_its_kind() {
        let policy = resolved(&HiddenContentPolicy::default().with_kinds(
            [
                ContentKind::Properties,
                ContentKind::CustomData,
                ContentKind::Transport,
            ],
            ContentDisposition::Flag,
        ));
        let scope = Scope::default();
        let person = LabelRef::from("person_name");
        assert_eq!(
            selected(policy, &scope, ContentKind::Properties, Some(&person)),
            Some(person)
        );
        assert_eq!(
            selected(policy, &scope, ContentKind::Properties, None),
            Some(ContentKind::Properties.label())
        );
        assert_eq!(selected(policy, &scope, ContentKind::Comment, None), None);
    }

    #[test]
    fn a_scanned_class_selects_a_segment_whose_label_the_catalog_declares() {
        let policy = resolved(
            &HiddenContentPolicy::default()
                .with_kind(ContentKind::Comment, ContentDisposition::Scan),
        );
        let person = LabelRef::from("person_name");
        let empty = Scope::default();
        assert_eq!(
            selected(policy, &empty, ContentKind::Comment, Some(&person)),
            None
        );
        let declared = Scope::default().with_catalog(LabelCatalog::with_builtins());
        assert_eq!(
            selected(policy, &declared, ContentKind::Comment, Some(&person)),
            Some(person)
        );
        assert_eq!(
            selected(policy, &declared, ContentKind::Comment, None),
            None
        );
    }

    #[test]
    fn visible_content_is_never_flagged() {
        let policy = resolved(&HiddenContentPolicy::default());
        let person = LabelRef::from("person_name");
        assert_eq!(
            selected(
                policy,
                &Scope::default(),
                ContentKind::FormField,
                Some(&person)
            ),
            None
        );
    }
}
