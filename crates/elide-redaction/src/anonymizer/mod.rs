//! The [`Anonymizer`], the "hide" engine.
//!
//! The redaction counterpart to the detection `Analyzer`: an ordered list of
//! selection rules plus its entry points. [`pick`] resolves each entity's
//! operator and records the decision as a [`Selected`] event on the entity's
//! audit trail, without touching the data, so the picks can be reviewed (and
//! the entities edited) first; [`anonymize`] resolves the configured operators,
//! records any decision not already on the trail, computes each
//! [`Replacement`], and applies the batch back into the target.
//!
//! [`pick`]: Anonymizer::pick
//! [`anonymize`]: Anonymizer::anonymize
//! [`Selected`]: elide_core::audit::AuditKind::Selected
//! [`Replacement`]: elide_core::modality::Modality::Replacement

mod registry;
mod rule;

use std::sync::Arc;

use elide_core::Result;
use elide_core::audit::AuditEvent;
use elide_core::audit::redaction::{Redacted, Selected};
use elide_core::entity::{Entity, LabelCatalog};
use elide_core::modality::{DataReader, DataWriter, Modality, ModalityLocation};
use elide_core::recognition::Scope;
use elide_core::redaction::{DynOperator, Redactions};

use self::registry::OperatorRegistry;
pub use self::rule::{MatchContext, Rule};

/// An operator stored in a [`Rule`], type-erased and shared.
pub(crate) type SharedOperator<M> = Arc<dyn DynOperator<M>>;

/// Boxed predicate over a [`MatchContext`], the matcher of a [predicate rule].
///
/// The context bundles the entity under test, the [`LabelCatalog`] (empty when
/// none was set), and the run [`Scope`], so a predicate can branch on the
/// entity, a label's tags or metadata, or request context (purpose, audience,
/// tags, languages, countries), reading whichever fields it needs.
///
/// [`Scope`]: elide_core::recognition::Scope
/// [predicate rule]: Rule::predicate
pub(crate) type Predicate<M> = Box<dyn Fn(&MatchContext<'_, M>) -> bool + Send + Sync>;

/// The hide engine: selects an operator per entity and computes its
/// replacement.
///
/// Generic over the [`Modality`] `M`. Selection is an *ordered list of*
/// [`Rule`]s, tried top to bottom with the first match winning. Add each rule
/// with [`with`] (or several with [`with_multiple`]); a rule binds an operator
/// to an exact label, a label tag (which needs a catalog, see
/// [`with_catalog`]), an arbitrary predicate, or a catch-all fallback, and
/// optionally carries a policy [`Attribution`]. [`anonymize`] resolves and runs
/// the operators, applying the replacements back into the target.
///
/// ```
/// # use elide_core::entity::{Entity, LabelCatalog, LabelRef};
/// # use elide_core::modality::text::{Text, TextDoc};
/// # use elide_core::primitive::ConfidenceThreshold;
/// # use elide_core::recognition::Scope;
/// # use elide_redaction::operators::{Keep, Mask, Remove, Replace};
/// # use elide_redaction::{Anonymizer, Rule};
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> elide_core::Result<()> {
/// let mut document = TextDoc::new("write to alice@example.com");
/// let mut entities = vec![Entity::stub("EMAIL_ADDRESS", 9..26)];
///
/// Anonymizer::<Text>::new()
///     .with_catalog(LabelCatalog::with_builtins())
///     // Order matters: a weak detection is kept as-is before any
///     // label or tag rule can fire.
///     .with(Rule::predicate(
///         |cx| !ConfidenceThreshold::BASELINE.passes(cx.entity.confidence()),
///         Keep,
///     ))
///     .with(Rule::label(LabelRef::new("EMAIL_ADDRESS"), Replace::default()))
///     .with(Rule::tag("financial", Mask::stars()))
///     .with(Rule::fallback(Remove))
///     .anonymize(&mut document, &mut entities, &Scope::default())
///     .await?;
///
/// assert_eq!(document.text(), "write to [EMAIL_ADDRESS]");
/// # Ok(())
/// # }
/// ```
///
/// [`with_multiple`]: Anonymizer::with_multiple
/// [`with_catalog`]: Anonymizer::with_catalog
/// [`anonymize`]: Anonymizer::anonymize
/// [`Attribution`]: elide_core::redaction::Attribution
/// [`with`]: Self::with
pub struct Anonymizer<M: Modality> {
    operators: OperatorRegistry<M>,
}

impl<M: Modality> Anonymizer<M> {
    /// An anonymizer with no rules.
    pub fn new() -> Self {
        Self {
            operators: OperatorRegistry::new(),
        }
    }

    /// Set the [`LabelCatalog`] that [tag rules] resolve label names in.
    ///
    /// Without it, tag rules never match.
    ///
    /// [tag rules]: Rule::tag
    #[must_use]
    pub fn with_catalog(mut self, catalog: LabelCatalog) -> Self {
        self.operators.set_catalog(catalog);
        self
    }

    /// Append a selection [`Rule`] to the ordered list.
    ///
    /// Rules are tried top to bottom, first match wins. Build a rule with one
    /// of the [`Rule`] constructors and optionally attribute it with
    /// [`Rule::because`]:
    ///
    /// ```
    /// # use elide_core::entity::LabelRef;
    /// # use elide_core::redaction::Attribution;
    /// # use elide_core::modality::text::Text;
    /// # use elide_redaction::operators::{Mask, Remove, Replace};
    /// # use elide_redaction::{Anonymizer, Rule};
    /// let gdpr = Attribution::freeform("gdpr-art-17");
    /// let anonymizer = Anonymizer::<Text>::new()
    ///     .with(Rule::label(LabelRef::new("EMAIL_ADDRESS"), Replace::default()).because(gdpr))
    ///     .with(Rule::tag("financial", Mask::stars()))
    ///     .with(Rule::fallback(Remove));
    /// ```
    #[must_use]
    pub fn with(mut self, rule: Rule<M>) -> Self {
        self.operators.push(rule);
        self
    }

    /// Append several [`Rule`]s in order, the batch counterpart to [`with`].
    ///
    /// Handy when a policy layer holds a `Vec<Rule<M>>`, or for a single
    /// logical rule that fans out across labels under one shared
    /// [`Attribution`]: build each entry with the same `.because(attr)` (a
    /// cheap clone) and add them together. Every entity a rule redacts records
    /// that rule's attribution, so the shared attribution is what a reviewer
    /// traces back to "which rule fired".
    ///
    /// ```
    /// # use elide_core::entity::LabelRef;
    /// # use elide_core::redaction::Attribution;
    /// # use elide_core::modality::text::Text;
    /// # use elide_redaction::operators::{Clamp, Mask, Remove};
    /// # use elide_redaction::{Anonymizer, Rule};
    /// let attr: Attribution = Attribution::freeform("hipaa-safe-harbor").into();
    /// let anonymizer = Anonymizer::<Text>::new().with_multiple([
    ///     Rule::label(LabelRef::new("date_of_birth"), Mask::stars()).because(attr.clone()),
    ///     Rule::label(LabelRef::new("age"), Clamp::new().with_ceiling(90.0, "90 or older"))
    ///         .because(attr.clone()),
    ///     Rule::label(LabelRef::new("person_name"), Remove).because(attr),
    /// ]);
    /// ```
    ///
    /// [`Attribution`]: elide_core::redaction::Attribution
    /// [`with`]: Self::with
    #[must_use]
    pub fn with_multiple(mut self, rules: impl IntoIterator<Item = Rule<M>>) -> Self {
        self.operators.extend(rules);
        self
    }

    /// Record each entity's operator *pick* on its audit trail, reading no
    /// data.
    ///
    /// The *decision* half of redaction, split out so the picks can be
    /// inspected (and the entities edited) before anything is applied.
    ///
    /// For each overlap cluster it resolves the winning operator (see the merge
    /// rule below) and records a [`Selected`] event, naming the operator, its
    /// leak profile, the rule that matched, and any policy attribution, on
    /// **every** entity the cluster covers, so a merged non-winner still shows
    /// why it will be hidden. No document data is touched. Entities whose label
    /// has no operator and no fallback get no pick; a suppressed entity (one
    /// detection dropped or a reviewer suppressed) is skipped entirely.
    ///
    /// Idempotent: re-running `pick`, or calling [`anonymize`] after it, does
    /// not stack a second identical [`Selected`] event; a decision that differs
    /// in operator, rule, or rationale records anew.
    ///
    /// `scope` is the caller-asserted request [`Scope`], passed to [predicate
    /// rules] via [`MatchContext::scope`] so the pick can branch on request
    /// context.
    ///
    /// **Overlapping entities are merged.** Where a set of entities overlap in
    /// the medium (a left-over nesting, or one a user re-introduced by editing
    /// the report), redacting each separately would write competing operators
    /// over the same bytes and corrupt the output. Instead the overlapping set
    /// resolves to *one* operator, the **safest** among them (the one whose
    /// output leaks least, highest [`LeakProfile`]); ties go to the wider span,
    /// then the earlier position, which then covers the union of their spans. A
    /// purely mechanical safety step: it makes no semantic choice about which
    /// *finding* is right, that is detection's job.
    ///
    /// [`anonymize`] records the same decisions and applies them.
    ///
    /// [`anonymize`]: Self::anonymize
    /// [`LeakProfile`]: elide_core::redaction::LeakProfile
    /// [`Scope`]: elide_core::recognition::Scope
    /// [`Selected`]: elide_core::audit::AuditKind::Selected
    /// [predicate rules]: Rule::predicate
    pub fn pick(&self, entities: &mut [Entity<M>], scope: &Scope) {
        for cluster in self.resolve_clusters(entities, scope) {
            cluster.record_selection(entities);
        }
    }

    /// Resolve each overlap cluster to its winning operator, dropping
    /// suppressed entities and clusters no rule covers, the shared decision
    /// behind [`pick`] and [`anonymize`].
    ///
    /// Operators are cloned out of the rule registry (config intact) so the
    /// borrow on `self` ends and the caller can mutate `entities` freely.
    ///
    /// [`pick`]: Self::pick
    /// [`anonymize`]: Self::anonymize
    fn resolve_clusters(&self, entities: &[Entity<M>], scope: &Scope) -> Vec<ResolvedCluster<M>> {
        // A suppressed entity is left alone: it contributes no operator
        // and does not extend the redacted span. (Where it overlaps a live
        // entity, the shared bytes still fall inside the live member's own span;
        // span-level redaction cannot spare those.) Exclude suppressed entities
        // from clustering entirely, so a suppressed span can never bridge two
        // live ones into a cluster that fails to coalesce once it is dropped.
        let live: Vec<usize> = (0..entities.len())
            .filter(|&i| !entities[i].is_suppressed())
            .collect();
        let mut resolved = Vec::new();
        for members in cluster_overlaps(entities, &live) {
            // Pick the safest operator among the members, the one that leaks
            // least; ties go to the wider span, then the earlier position,
            // then the lower entity id, so the pick never depends on the order
            // the entities are held in. `None` means no member had an
            // operator.
            let Some((winner, operator, selection)) = members
                .iter()
                .copied()
                .filter_map(|i| self.operators.resolve(&entities[i], scope).map(|r| (i, r)))
                .max_by(|(i, a), (j, b)| {
                    a.operator
                        .dyn_leak_profile()
                        .cmp(&b.operator.dyn_leak_profile())
                        .then_with(|| entities[*i].location().span_cmp(entities[*j].location()))
                        .then_with(|| {
                            entities[*j]
                                .location()
                                .position_cmp(entities[*i].location())
                        })
                        .then_with(|| entities[*j].id().cmp(&entities[*i].id()))
                })
                .map(|(i, r)| {
                    let mut selection =
                        Selected::new(r.operator.id(), r.operator.dyn_leak_profile(), r.matched_by);
                    if let Some(attribution) = r.attribution {
                        selection = selection.with_attribution(attribution.clone());
                    }
                    (i, Arc::clone(r.operator), selection)
                })
            else {
                continue;
            };
            resolved.push(ResolvedCluster {
                members,
                winner,
                operator,
                selection,
            });
        }
        resolved
    }

    /// Hide every entity, writing each overlap cluster's replacement into
    /// `target`.
    ///
    /// For each overlap cluster: resolve its winning operator from the rules,
    /// record that decision as a [`Selected`] event when it differs from the
    /// entity's latest one, read the union span from `target`, run the
    /// operator, and hand the batch to [`DataWriter::write_at`], then record a
    /// [`Redacted`] event on every covered entity. An operator that leaves its
    /// entity as it is (as [`Keep`] does) writes nothing, so its cluster gets
    /// no redaction: the selection alone records the decision.
    ///
    /// `target` is both the reader and the writer, typically a decoded codec
    /// document, and owns the *how* and *ordering* of applying the batch.
    /// Entities must already be in `target`'s coordinate system. `scope` is
    /// passed to the operator rules for scope-aware selection.
    ///
    /// To review the decisions first, call [`pick`], edit the entities, then
    /// `anonymize`. The operator's *configuration* lives in the rules, so this
    /// re-resolves the live configured operator rather than reading it from the
    /// audit: a reviewer overrides by editing the entity (suppress, retag), not
    /// by rewriting the pick. A decision an edit changed is recorded anew
    /// before it is applied, and each redaction names the selection event it
    /// applied. A suppressed entity is left alone.
    ///
    /// Returns whether anything was written: `false` when nothing was left to
    /// write (no entity given, all suppressed, or every operator left its
    /// entity as it is), in which case `target` is not written at all.
    ///
    /// [`Keep`]: crate::operators::Keep
    /// [`pick`]: Self::pick
    /// [`Redacted`]: elide_core::audit::AuditKind::Redacted
    /// [`Selected`]: elide_core::audit::AuditKind::Selected
    pub async fn anonymize<T>(
        &self,
        target: &mut T,
        entities: &mut [Entity<M>],
        scope: &Scope,
    ) -> Result<bool>
    where
        T: DataReader<M> + DataWriter<M> + ?Sized,
    {
        let clusters = self.resolve_clusters(entities, scope);
        let mut redactions = Redactions::new();
        // Buffer the (entity index, event) pairs and record them only after
        // `write_at` succeeds: the audit trail is the compliance artifact, so a
        // Redacted event must never claim an operator hid an entity while a
        // later error left the document unwritten.
        let mut pending: Vec<(usize, AuditEvent<M>)> = Vec::new();
        // Every decision is on the trail before anything runs, so a failed
        // read or operator leaves every decision recorded and no redaction.
        for cluster in &clusters {
            cluster.record_selection(entities);
        }
        for cluster in clusters {
            // Redact the union of every member's span. Clustering groups only
            // entities that coalesce, so the fold never hits `None`; a
            // singleton unions to itself.
            let location = cluster
                .members
                .iter()
                .map(|&i| entities[i].location().clone())
                .reduce(|acc, loc| {
                    acc.union(&loc)
                        .expect("cluster members coalesce by construction")
                })
                .expect("a cluster covers at least one entity");
            let data = target.read_at(&location).await?;
            // Run the operator against the *winning* entity, the one the
            // operator was resolved from, since operators may read its fields.
            // `None` leaves the span as it is: nothing is hidden, so the
            // members keep only their selection, and no redaction is recorded.
            let Some(treatment) = cluster
                .operator
                .dyn_anonymize(&entities[cluster.winner], &data)
                .await?
            else {
                continue;
            };

            // Stage a redaction event for every member, naming the selection
            // event it applies and the span the operator wrote, so each
            // entity's provenance reflects that this operator hid it there.
            for &i in &cluster.members {
                let selection = entities[i]
                    .audit()
                    .selection_event()
                    .expect("every member's selection is recorded above")
                    .hash();
                let event = AuditEvent::new(
                    entities[i].confidence(),
                    Redacted::new(selection, treatment.leak_profile, location.clone()),
                );
                pending.push((i, event));
            }
            redactions.push(location, treatment.replacement);
        }
        // The write is the point of no return: only once it lands do the audit
        // events become true, so record them here rather than in the loop.
        let wrote = !redactions.is_empty();
        if wrote {
            target.write_at(redactions).await?;
        }
        for (i, event) in pending {
            entities[i].record(event);
        }
        Ok(wrote)
    }
}

/// One overlap cluster resolved to the operator that will hide it: the covered
/// entity indices (in cluster order), the index of the entity that *won* the
/// operator selection, the live configured operator (cloned from the rules),
/// and the decision recorded as each member's [`Selected`] event. The shared
/// output of [`Anonymizer::pick`] and [`Anonymizer::anonymize`].
struct ResolvedCluster<M: Modality> {
    /// Every covered entity's index, in cluster order (not winner-first).
    members: Vec<usize>,
    /// The member the operator was resolved from, the safest span in the
    /// cluster. An operator that reads entity fields (`Replace`, `Encrypt`, …)
    /// must run against *this* entity, not `members[0]`.
    winner: usize,
    operator: SharedOperator<M>,
    selection: Selected,
}

impl<M: Modality> ResolvedCluster<M> {
    /// Record this cluster's decision on every member whose latest [`Selected`]
    /// event is not already it.
    ///
    /// Idempotent, so re-picking never stacks a duplicate; any change
    /// (operator, rule, rationale) records anew, so a member's latest selection
    /// event is the decision [`Anonymizer::anonymize`] applies.
    fn record_selection(&self, entities: &mut [Entity<M>]) {
        for &i in &self.members {
            if entities[i].audit().selection() == Some(&self.selection) {
                continue;
            }
            let event = AuditEvent::new(entities[i].confidence(), self.selection.clone());
            entities[i].record(event);
        }
    }
}

impl<M: Modality> Default for Anonymizer<M> {
    fn default() -> Self {
        Self::new()
    }
}

/// Group `candidates` (indices into `entities`) that redact as one span, by
/// single-linkage clustering: two entities join when they overlap *and* their
/// locations [coalesce] into one span.
///
/// Each group is a `Vec` of indices into `entities`. Disjoint entities each
/// form a singleton; a chain of pairwise links (A–B, B–C) lands in one group
/// even if A and C don't touch, and an entity bridging two existing groups
/// merges them. Two entities that overlap but can't coalesce (the same byte
/// range on different pages, say) stay in separate groups, so every group's
/// [`union`][coalesce] is well-defined, no member is ever dropped when the span
/// is computed.
///
/// Only the `candidates` participate: the caller passes the *live* entities, so
/// a suppressed entity never bridges two live ones into a cluster that then
/// fails to coalesce once it is dropped.
///
/// [coalesce]: ModalityLocation::union
fn cluster_overlaps<M: Modality>(entities: &[Entity<M>], candidates: &[usize]) -> Vec<Vec<usize>> {
    // Two entities link only if they overlap and coalesce into one span, so
    // every group folds to a single union with no member lost.
    let links = |a: &M::Location, b: &M::Location| a.overlaps(b) && a.union(b).is_some();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for &i in candidates {
        let location = entities[i].location();
        // Every existing group holding an entity this one links to. With more
        // than one, this entity bridges them, so they all merge.
        let hit: Vec<usize> = (0..groups.len())
            .filter(|&g| {
                groups[g]
                    .iter()
                    .any(|&other| links(entities[other].location(), location))
            })
            .collect();
        match hit.first().copied() {
            None => groups.push(vec![i]),
            Some(first) => {
                groups[first].push(i);
                // Remove the other bridged groups from the back so the lower
                // indices (including `first`) stay valid, folding each in.
                for &g in hit.iter().skip(1).rev() {
                    let merged = groups.remove(g);
                    groups[first].extend(merged);
                }
            }
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use elide_core::audit::recognition::Flagged;
    use elide_core::audit::redaction::RuleMatch;
    use elide_core::audit::review::{Manual, ManualIntent};
    use elide_core::audit::{AuditEvent, AuditKind};
    use elide_core::content::ContentClass;
    use elide_core::entity::LabelRef;
    use elide_core::modality::text::{Text, TextDoc};
    use elide_core::primitive::{ComponentId, Confidence};
    use elide_core::redaction::Attribution;

    use super::*;
    use crate::operators::{Keep, Mask, Remove, Replace};

    fn entity(label: &str, start: usize, end: usize) -> Entity<Text> {
        Entity::stub(label, start..end).with_confidence(Confidence::new(0.9).unwrap())
    }

    /// `pick` records one [`Selected`] event per entity, naming the winning
    /// operator, without reading or writing any data.
    #[tokio::test]
    async fn pick_records_one_selection_per_entity() {
        let mut entities = vec![entity("NAME", 0, 5), entity("URL", 10, 13)];
        let anonymizer = Anonymizer::new()
            .with(Rule::label(LabelRef::new("NAME"), Remove))
            .with(Rule::label(LabelRef::new("URL"), Replace::default()));

        anonymizer.pick(&mut entities, &Scope::default());

        // Each disjoint entity carries its own pick, and nothing is redacted.
        let names: Vec<_> = entities
            .iter()
            .map(|e| match e.audit().selection() {
                Some(s) => s.operator.name.to_string(),
                None => panic!("every entity records a Selection pick"),
            })
            .collect();
        assert_eq!(names, ["remove", "replace"]);
        assert!(
            entities.iter().all(|e| !e.is_redacted()),
            "pick never redacts"
        );
    }

    #[tokio::test]
    async fn pick_is_idempotent() {
        // The path that caused the duplicate: a consumer reviews the picks
        // (pick), then applies (anonymize, which picks again). Re-picking the
        // same operator must not stack a second identical Selected event.
        let mut target = TextDoc::new("alice");
        let mut entities = vec![entity("NAME", 0, 5)];
        let anonymizer = Anonymizer::new().with(Rule::label(LabelRef::new("NAME"), Remove));

        anonymizer.pick(&mut entities, &Scope::default());
        anonymizer
            .anonymize(&mut target, &mut entities, &Scope::default())
            .await
            .unwrap();

        let selections = entities[0]
            .audit()
            .events()
            .iter()
            .filter(|e| matches!(&e.kind, AuditKind::Selected(_)))
            .count();
        assert_eq!(selections, 1, "re-picking the same operator records once");
    }

    /// A decision that changes between `pick` and `anonymize`, even to the same
    /// operator under a different rule, is recorded anew before it is applied,
    /// and the redaction names the new selection.
    #[tokio::test]
    async fn anonymize_records_a_changed_decision_before_applying_it() {
        let mut target = TextDoc::new("alice");
        let mut entities = vec![entity("NAME", 0, 5)];
        Anonymizer::new()
            .with(Rule::label(LabelRef::new("NAME"), Remove))
            .pick(&mut entities, &Scope::default());

        Anonymizer::new()
            .with(Rule::fallback(Remove))
            .anonymize(&mut target, &mut entities, &Scope::default())
            .await
            .unwrap();

        let audit = entities[0].audit();
        let selections = audit
            .events()
            .iter()
            .filter(|e| matches!(&e.kind, AuditKind::Selected(_)))
            .count();
        assert_eq!(selections, 2, "the changed decision is recorded");
        let selection = audit.selection().expect("picked");
        assert_eq!(selection.matched_by, RuleMatch::Fallback);
        assert_eq!(audit.applied_selection(), Some(selection));
        let selection_at =
            audit.position(|k| matches!(k, AuditKind::Selected(s) if s == selection));
        let redaction_at = audit.position(|k| matches!(k, AuditKind::Redacted(_)));
        assert!(selection_at < redaction_at, "decided before applied");
    }

    /// A [scope-aware predicate] reading [`MatchContext::scope`] lets the
    /// *same* entity be picked differently per request `Scope`. Here an auditor
    /// keeps a wider prefix than a support agent, the pick's [`matched_by`]
    /// records which rule fired.
    ///
    /// [scope-aware predicate]: Rule::predicate
    /// [`matched_by`]: AuditKind::Selected
    #[tokio::test]
    async fn scope_predicate_picks_per_audience() {
        let anonymizer = Anonymizer::new()
            // Auditors: keep the leading 6. Anyone else: mask everything.
            .with(Rule::predicate(
                |cx| cx.scope.metadata.audience.iter().any(|a| a == "auditor"),
                Mask::stars().with_keep_prefix(6),
            ))
            .with(Rule::fallback(Mask::stars()));

        let mut for_auditor = vec![entity("PAYMENT_CARD", 0, 16)];
        let mut for_support = vec![entity("PAYMENT_CARD", 0, 16)];
        anonymizer.pick(&mut for_auditor, &Scope::new().with_audience(["auditor"]));
        anonymizer.pick(&mut for_support, &Scope::new().with_audience(["support"]));

        // One detection, two scopes → two different rules fire. The predicate
        // rule matched the auditor; the support agent fell through to the
        // fallback.
        assert_matches!(
                for_auditor[0].audit().selection(),
                Some(s) if matches!(s.matched_by, RuleMatch::Predicate), "auditor matches the scope predicate");
        assert_matches!(
                for_support[0].audit().selection(),
                Some(s) if matches!(s.matched_by, RuleMatch::Fallback), "support falls through to the fallback");
    }

    /// Overlapping entities are won by the safest operator, and the pick is
    /// recorded on *every* member of the cluster, mirroring the merge that
    /// `anonymize` applies.
    #[tokio::test]
    async fn pick_records_the_cluster_winner_on_every_member() {
        // NAME [0,5) → Replace (Partial); SSN [3,12) → Remove (Irrecoverable).
        let mut entities = vec![entity("NAME", 0, 5), entity("SSN", 3, 12)];
        let anonymizer = Anonymizer::new()
            .with(Rule::label(LabelRef::new("NAME"), Replace::default()))
            .with(Rule::label(LabelRef::new("SSN"), Remove));

        anonymizer.pick(&mut entities, &Scope::default());

        // Both merged entities record the same winning pick: the safest
        // operator, `erase`.
        for entity in &entities {
            match entity.audit().selection() {
                Some(s) => assert_eq!(s.operator.name, "remove", "safest operator wins"),
                None => panic!("every cluster member records the pick"),
            }
        }
    }

    /// `anonymize` applies each cluster's re-resolved live operator and records
    /// the redaction on every entity it covers.
    #[tokio::test]
    async fn anonymize_applies_the_picks() {
        let mut target = TextDoc::new("alice and bob");
        let mut entities = vec![entity("NAME", 0, 5), entity("NAME", 10, 13)];
        let anonymizer = Anonymizer::new().with(Rule::fallback(Remove));

        anonymizer
            .anonymize(&mut target, &mut entities, &Scope::default())
            .await
            .unwrap();
        // Each covered entity recorded the redaction.
        assert!(
            entities.iter().all(Entity::is_redacted),
            "each covered entity records its redaction",
        );
    }

    /// `anonymize` does both halves: every entity records a pick *and* a
    /// redaction, and the audit chain still verifies.
    #[tokio::test]
    async fn anonymize_picks_then_redacts() {
        let mut target = TextDoc::new("alice and bob");
        let mut entities = vec![entity("NAME", 0, 5), entity("NAME", 10, 13)];
        let anonymizer = Anonymizer::new().with(Rule::fallback(Remove));

        anonymizer
            .anonymize(&mut target, &mut entities, &Scope::default())
            .await
            .unwrap();

        for entity in &entities {
            assert!(entity.audit().selection().is_some(), "records the pick");
            assert!(entity.is_redacted(), "records the redaction");
            assert!(
                entity.audit().verify().is_ok(),
                "the audit chain still verifies"
            );
        }
    }

    /// `anonymize` reports whether it wrote: nothing to hide (no entity, or
    /// only a suppressed one) leaves the target untouched and reports `false`.
    #[tokio::test]
    async fn anonymize_reports_whether_it_wrote() {
        let anonymizer = Anonymizer::new().with(Rule::fallback(Remove));
        let scope = Scope::default();
        let mut target = TextDoc::new("alice and bob");

        let wrote = anonymizer.anonymize(&mut target, &mut [], &scope).await;
        assert!(!wrote.unwrap(), "no entity, no write");

        let mut suppressed = entity("NAME", 0, 5);
        suppressed.record_manual(Manual::new(
            "reviewer",
            ManualIntent::Suppress,
            suppressed.location().clone(),
        ));
        let wrote = anonymizer
            .anonymize(&mut target, &mut [suppressed], &scope)
            .await;
        assert!(!wrote.unwrap(), "a suppressed entity is not written");
        assert_eq!(target.text(), "alice and bob");

        let wrote = anonymizer
            .anonymize(&mut target, &mut [entity("NAME", 0, 5)], &scope)
            .await;
        assert!(wrote.unwrap(), "a live entity is written");
        assert_ne!(target.text(), "alice and bob");
    }

    /// An entity `Keep` covers is left as it is: nothing is written, nothing is
    /// redacted, and the selection of `Keep` is on its audit trail.
    #[tokio::test]
    async fn a_kept_entity_writes_nothing_and_is_audited() {
        let anonymizer = Anonymizer::new().with(Rule::fallback(Keep));
        let mut target = TextDoc::new("alice and bob");
        let mut entities = vec![entity("NAME", 0, 5)];

        let wrote = anonymizer
            .anonymize(&mut target, &mut entities, &Scope::default())
            .await
            .unwrap();

        assert!(!wrote, "keep writes nothing");
        assert_eq!(target.text(), "alice and bob");
        let selection = entities[0].audit().selection().expect("keep was picked");
        assert_eq!(selection.operator.name, "keep");
        assert!(!entities[0].is_redacted(), "nothing was hidden");
    }

    /// A reviewer-suppressed entity is left alone: `pick` records no pick for
    /// it, and `anonymize` records no redaction on it, while a co-located live
    /// entity is still picked and redacted.
    #[tokio::test]
    async fn a_suppressed_entity_is_not_picked_or_redacted() {
        let mut target = TextDoc::new("alice and bob");
        let live = entity("NAME", 0, 5);
        let mut suppressed = entity("NAME", 10, 13);
        let suppressed_id = suppressed.id();
        let live_id = live.id();
        // The reviewer marks the second detection as a false positive.
        suppressed.record_manual(
            Manual::new(
                "reviewer",
                ManualIntent::Suppress,
                suppressed.location().clone(),
            )
            .with_attribution(Attribution::freeform("false positive")),
        );
        let mut entities = vec![live, suppressed];

        let anonymizer = Anonymizer::new().with(Rule::fallback(Remove));

        anonymizer
            .anonymize(&mut target, &mut entities, &Scope::default())
            .await
            .unwrap();

        let of = |id| entities.iter().find(|e| e.id() == id).unwrap();
        assert!(
            of(live_id).audit().selection().is_some(),
            "the live entity is picked"
        );
        assert!(of(live_id).is_redacted(), "the live entity is redacted");
        assert!(
            of(suppressed_id).audit().selection().is_none(),
            "no pick for the suppressed entity",
        );
        assert!(
            !of(suppressed_id).is_redacted(),
            "the suppressed entity is left alone",
        );
        // The suppression itself is on the trail, with its attribution.
        let has_manual = of(suppressed_id).audit().events().iter().any(|e| {
            matches!(&e.kind, AuditKind::Manual(m)
                if m.attribution == Some(Attribution::freeform("false positive").into()))
        });
        assert!(
            has_manual,
            "the suppression is audited with its attribution"
        );
    }

    /// In an overlap cluster the operator runs against the *winning* entity,
    /// the safest, widest span, not `members[0]`. Two overlapping entities with
    /// different labels both resolve to `Replace`; the wider span wins, and its
    /// label is what the `{label}` template renders.
    #[tokio::test]
    async fn redact_runs_the_operator_against_the_cluster_winner() {
        let mut target = TextDoc::new("alice@example.com");
        // NAME [0,5) and EMAIL [0,17) overlap. Both -> Replace (leak profiles
        // tie), so the wider span (EMAIL) wins the tiebreak.
        let mut entities = vec![entity("NAME", 0, 5), entity("EMAIL", 0, 17)];
        let anonymizer = Anonymizer::new().with(Rule::fallback(Replace::new("[{label}]")));

        anonymizer
            .anonymize(&mut target, &mut entities, &Scope::default())
            .await
            .unwrap();

        // The whole span [0,17) is replaced by the winner's `{label}`. Had the
        // operator read `members[0]` (NAME) instead, the output would be
        // "[NAME]".
        assert_eq!(
            target.text(),
            "[EMAIL]",
            "the operator read the winning (wider) entity, not members[0]",
        );
    }

    /// A suppressed entity overlapping a live one contributes no operator and
    /// does not extend the redacted span, but it cannot spare the shared bytes:
    /// those fall inside the live member's own span and are still rewritten.
    /// This pins the behavior the `resolve_clusters` comment describes.
    #[tokio::test]
    async fn a_suppressed_overlapping_entity_contributes_nothing_but_shares_bytes() {
        let mut target = TextDoc::new("alice@example.com");
        let live = entity("EMAIL", 0, 17);
        let mut suppressed = entity("NAME", 0, 5); // overlaps the live span
        let live_id = live.id();
        let suppressed_id = suppressed.id();
        suppressed.record_manual(Manual::new(
            "reviewer",
            ManualIntent::Suppress,
            suppressed.location().clone(),
        ));
        let mut entities = vec![live, suppressed];

        // The suppressed NAME would win the tiebreak on span if it counted; if it
        // leaked in, the label would be NAME. It must not.
        let anonymizer = Anonymizer::new().with(Rule::fallback(Replace::new("[{label}]")));
        anonymizer
            .anonymize(&mut target, &mut entities, &Scope::default())
            .await
            .unwrap();

        let of = |id| entities.iter().find(|e| e.id() == id).unwrap();
        assert!(of(live_id).is_redacted(), "the live entity is redacted");
        assert!(
            !of(suppressed_id).is_redacted(),
            "the suppressed entity records no redaction",
        );
        // The redacted span is exactly the live entity's [0,17), the suppressed
        // one did not extend it, and the operator read the live entity, so the
        // whole string becomes the live label. A leaked NAME would read "[NAME]".
        assert_eq!(
            target.text(),
            "[EMAIL]",
            "suppressed entity contributed no operator or span",
        );
    }

    /// A suppressed entity that *bridges* two non-coalescible live spans must
    /// not merge them: it is excluded from clustering, so the two live spans
    /// stay in separate clusters and each redacts on its own, no panic at the
    /// union.
    #[tokio::test]
    async fn a_suppressed_bridge_does_not_merge_live_clusters() {
        // Live [0,5) and [10,15); suppressed [4,11) overlaps both but bridges
        // spans that do not coalesce with each other.
        let mut target = TextDoc::new("0123456789abcdef");
        let live_a = entity("A", 0, 5);
        let live_b = entity("B", 10, 15);
        let mut bridge = entity("BRIDGE", 4, 11);
        let (a_id, b_id, bridge_id) = (live_a.id(), live_b.id(), bridge.id());
        bridge.record_manual(Manual::new(
            "reviewer",
            ManualIntent::Suppress,
            bridge.location().clone(),
        ));
        let mut entities = vec![live_a, bridge, live_b];

        let anonymizer = Anonymizer::new().with(Rule::fallback(Remove));
        anonymizer
            .anonymize(&mut target, &mut entities, &Scope::default())
            .await
            .unwrap();

        let of = |id| entities.iter().find(|e| e.id() == id).unwrap();
        // Two separate redactions ([0,5) and [10,15)); the bridge is untouched.
        assert!(of(a_id).is_redacted(), "live A redacts on its own");
        assert!(of(b_id).is_redacted(), "live B redacts on its own");
        assert!(
            !of(bridge_id).is_redacted(),
            "the suppressed bridge is left alone"
        );
        // Each live span erased separately: [0,5) and [10,15) removed, leaving
        // the middle gap [5,10) and the tail [15,16).
        assert_eq!(target.text(), "56789f");
    }

    /// A flagged item merges like any other: a finding inside a kept comment
    /// takes the whole comment, over-redacting it rather than leaving it
    /// exposed.
    #[tokio::test]
    async fn a_finding_inside_a_kept_flagged_entity_takes_all_of_it() {
        let mut target = TextDoc::new("ask bob by Friday");
        let mut comment = entity("COMMENT", 0, 17);
        comment.record(AuditEvent::new(
            comment.confidence(),
            Flagged::new(
                ComponentId::new("t", "1"),
                "COMMENT",
                comment.location().clone(),
                ContentClass::Comment,
            ),
        ));
        let mut entities = vec![comment, entity("NAME", 4, 7)];
        let anonymizer = Anonymizer::new()
            .with(Rule::label(LabelRef::new("COMMENT"), Keep))
            .with(Rule::label(LabelRef::new("NAME"), Replace::new("[NAME]")));

        anonymizer
            .anonymize(&mut target, &mut entities, &Scope::default())
            .await
            .unwrap();

        assert_eq!(target.text(), "[NAME]");
    }

    /// A failed write records no redaction events: the audit trail is the
    /// compliance artifact, so it must never claim an operator hid an entity
    /// when the document was left unchanged.
    #[tokio::test]
    async fn a_failed_write_records_no_redaction_events() {
        let mut target = TextDoc::failing("alice and bob");
        let mut entities = vec![entity("NAME", 0, 5), entity("NAME", 10, 13)];
        let anonymizer = Anonymizer::new().with(Rule::fallback(Remove));

        let result = anonymizer
            .anonymize(&mut target, &mut entities, &Scope::default())
            .await;

        assert!(result.is_err(), "the write failed");
        assert!(
            entities.iter().all(|e| !e.is_redacted()),
            "no entity records a redaction the write never applied",
        );
    }
}
