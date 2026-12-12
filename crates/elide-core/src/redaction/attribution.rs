//! [`Attribution`]: the author-supplied "why" behind a redaction.

use hipstr::HipStr;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::audit::{AuditHash, AuditHasher};

/// Author-supplied rationale for a redaction: *under what authority* it was
/// made.
///
/// Where the matched selection rule answers *which rule fired*, an
/// `Attribution` answers *why the policy demanded it*, a compliance clause, an
/// internal policy, a data-handling rule. A policy author attaches it to a
/// selection rule (`Rule::because` in `elide-redaction`); the anonymizer
/// records it on the entity's [`Selected`] event so an audit can trace a change
/// back to the policy that demanded it.
///
/// The rationale takes one of two shapes, by how much structure the author has:
/// a [`Freeform`] label or a formal
/// [`Cited`] authority. Start one with
/// [`Attribution::freeform`] / [`Attribution::cited`], refine it with the
/// shape's `with_*` builder, and let it convert into an `Attribution`:
///
/// ```
/// # use elide_core::redaction::Attribution;
/// let attribution: Attribution =
///     Attribution::freeform("gdpr-art-17")
///         .with_description("right to erasure")
///         .into();
/// ```
///
/// [`Selected`]: crate::audit::AuditKind::Selected
/// [`Freeform`]: Attribution::Freeform
/// [`Cited`]: Attribution::Cited
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "kind", rename_all = "snake_case"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "The rationale for a redaction: under what authority it was made, tagged by \
        `kind`.\n\
        \n\
        Where the matched selection rule says which rule fired, an attribution says \
        why the policy demanded it: a compliance clause, an internal policy, a \
        data-handling rule. It is recorded on the entity's `selected` event, so an \
        audit can trace a change back to the policy behind it. It is either a \
        `freeform` label or a `cited` authority."
    )
)]
pub enum Attribution {
    /// A policy label and optional human description, with no formal citation.
    Freeform(FreeformAttribution),
    /// A citable authority, the citation within it, and an optional rationale.
    Cited(CitedAttribution),
}

/// A [`Freeform`] rationale: a policy label, no
/// citation.
///
/// It may carry a human description too.
///
/// [`Freeform`]: Attribution::Freeform
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "A freeform rationale: a policy label, with an optional description, and no \
        citation."
    )
)]
pub struct FreeformAttribution {
    /// The policy's name (e.g. `"gdpr-art-17"`, `"hipaa-safe-harbor"`).
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub name: HipStr<'static>,
    /// Human-readable description (e.g. `"right to erasure"`), when given.
    #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
    pub description: Option<HipStr<'static>>,
}

impl FreeformAttribution {
    /// A freeform attribution named `name`, with no description. Attach one with
    /// [`with_description`].
    ///
    /// [`with_description`]: Self::with_description
    pub fn new(name: impl Into<HipStr<'static>>) -> Self {
        Self {
            name: name.into(),
            description: None,
        }
    }

    /// Attach a human-readable `description`, consuming and returning `self`.
    #[must_use]
    pub fn with_description(mut self, description: impl Into<HipStr<'static>>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Fold this shape's identifying bytes into the audit hash: its
    /// discriminant byte, then each field. See [`Attribution::hash_into`].
    fn hash_into(&self, out: &mut AuditHasher) {
        out.byte(0);
        out.bytes(self.name.as_bytes());
        out.opt(self.description.as_ref().map(|s| s.as_bytes()));
    }
}

/// A [`Cited`] rationale: an authority and a citation in
/// it.
///
/// It may also carry a rationale for why the citation applies.
///
/// [`Cited`]: Attribution::Cited
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "A cited rationale: an authority and a citation in it, with an optional \
        reason why the citation applies."
    )
)]
pub struct CitedAttribution {
    /// The authority cited (e.g. `"GDPR"`, `"HIPAA"`, `"internal-policy"`).
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub authority: HipStr<'static>,
    /// The citation within that authority (e.g. `"Art. 17(1)"`, `"§164.514"`).
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub citation: HipStr<'static>,
    /// Why the citation applies here (e.g. `"data subject requested erasure"`),
    /// when given.
    #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
    pub rationale: Option<HipStr<'static>>,
}

impl CitedAttribution {
    /// A cited attribution: an `authority` and its `citation`, with no
    /// rationale. Attach one with [`with_rationale`].
    ///
    /// [`with_rationale`]: Self::with_rationale
    pub fn new(
        authority: impl Into<HipStr<'static>>,
        citation: impl Into<HipStr<'static>>,
    ) -> Self {
        Self {
            authority: authority.into(),
            citation: citation.into(),
            rationale: None,
        }
    }

    /// Attach the `rationale` for why the citation applies, returning `self`.
    #[must_use]
    pub fn with_rationale(mut self, rationale: impl Into<HipStr<'static>>) -> Self {
        self.rationale = Some(rationale.into());
        self
    }

    /// Fold this shape's identifying bytes into the audit hash: its
    /// discriminant byte, then each field. See [`Attribution::hash_into`].
    fn hash_into(&self, out: &mut AuditHasher) {
        out.byte(1);
        out.bytes(self.authority.as_bytes());
        out.bytes(self.citation.as_bytes());
        out.opt(self.rationale.as_ref().map(|s| s.as_bytes()));
    }
}

impl Attribution {
    /// Start a [`Freeform`] attribution named `name`.
    ///
    /// It returns a [`FreeformAttribution`] to refine (e.g.
    /// [`with_description`]) before it
    /// [converts] into an `Attribution`. So
    /// `Attribution::freeform("gdpr-art-17").with_description("right to
    /// erasure")` reads naturally where an `Attribution` is expected.
    ///
    /// [`Freeform`]: Attribution::Freeform
    /// [`with_description`]: FreeformAttribution::with_description
    /// [converts]: From
    pub fn freeform(name: impl Into<HipStr<'static>>) -> FreeformAttribution {
        FreeformAttribution::new(name)
    }

    /// Start a [`Cited`] attribution from an `authority`.
    ///
    /// The `citation` names the passage within it. Returns a
    /// [`CitedAttribution`] to refine (e.g.
    /// [`with_rationale`]) before it
    /// [converts] into an `Attribution`.
    ///
    /// [`Cited`]: Attribution::Cited
    /// [`with_rationale`]: CitedAttribution::with_rationale
    /// [converts]: From
    pub fn cited(
        authority: impl Into<HipStr<'static>>,
        citation: impl Into<HipStr<'static>>,
    ) -> CitedAttribution {
        CitedAttribution::new(authority, citation)
    }

    /// The attribution's digest: the bytes an audit event folds in for it,
    /// hashed on their own, for a record that names one outside a trail.
    pub fn digest(&self) -> AuditHash {
        let mut hasher = AuditHasher::new();
        self.hash_into(&mut hasher);
        hasher.finish()
    }

    /// Fold this attribution's identifying bytes into the audit hash,
    /// dispatching to the shape's own `hash_into`: a discriminant byte tags the
    /// kind, then each field, so any edit to the recorded rationale breaks the
    /// tamper-evident chain.
    pub(crate) fn hash_into(&self, out: &mut AuditHasher) {
        match self {
            Attribution::Freeform(freeform) => freeform.hash_into(out),
            Attribution::Cited(cited) => cited.hash_into(out),
        }
    }
}

impl From<FreeformAttribution> for Attribution {
    fn from(freeform: FreeformAttribution) -> Self {
        Attribution::Freeform(freeform)
    }
}

impl From<CitedAttribution> for Attribution {
    fn from(cited: CitedAttribution) -> Self {
        Attribution::Cited(cited)
    }
}

/// Fold an optional [`Attribution`] into `out`: a presence byte, then the
/// attribution's own bytes if present. Shared by every payload that carries one.
pub(crate) fn hash_opt(out: &mut AuditHasher, attribution: Option<&Attribution>) {
    match attribution {
        Some(attribution) => {
            out.byte(1);
            attribution.hash_into(out);
        }
        None => {
            out.byte(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hashed(a: &Attribution) -> AuditHash {
        let mut hasher = AuditHasher::new();
        a.hash_into(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn freeform_builder_sets_the_description() {
        let free = Attribution::freeform("p").with_description("d");
        assert_eq!(free.name, "p");
        assert_eq!(free.description.as_deref(), Some("d"));
        // The bare shorthand leaves it unset.
        assert!(Attribution::freeform("p").description.is_none());
    }

    #[test]
    fn cited_builder_sets_the_rationale() {
        let cited = Attribution::cited("GDPR", "Art. 17").with_rationale("why");
        assert_eq!(cited.authority, "GDPR");
        assert_eq!(cited.citation, "Art. 17");
        assert_eq!(cited.rationale.as_deref(), Some("why"));
        // The bare shorthand leaves it unset.
        assert!(Attribution::cited("GDPR", "Art. 17").rationale.is_none());
    }

    #[test]
    fn a_shape_converts_into_its_variant() {
        assert_eq!(
            Attribution::from(Attribution::freeform("p")),
            Attribution::Freeform(FreeformAttribution::new("p"))
        );
        assert_eq!(
            Attribution::from(Attribution::cited("a", "c")),
            Attribution::Cited(CitedAttribution::new("a", "c"))
        );
    }

    #[test]
    fn freeform_and_cited_never_collide_in_the_hash() {
        // The discriminant byte keeps the two shapes apart even if their text
        // were to line up, so a tamper cannot swap one shape for the other.
        let free: Attribution = Attribution::freeform("GDPR").into();
        let cited: Attribution = Attribution::cited("GDPR", "").into();
        assert_ne!(hashed(&free), hashed(&cited));
    }

    #[test]
    fn editing_the_description_changes_the_hash() {
        // The recorded rationale is attested: altering it after the fact must
        // break the tamper-evident chain.
        let a: Attribution = Attribution::freeform("p")
            .with_description("unlawful retention")
            .into();
        let b: Attribution = Attribution::freeform("p")
            .with_description("routine cleanup")
            .into();
        assert_ne!(hashed(&a), hashed(&b));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serialises_with_a_kind_tag_and_round_trips() {
        let cases: [Attribution; 2] = [
            Attribution::freeform("gdpr-art-17")
                .with_description("right to erasure")
                .into(),
            Attribution::cited("GDPR", "Art. 17(1)")
                .with_rationale("erasure requested")
                .into(),
        ];
        for a in cases {
            let json = serde_json::to_string(&a).unwrap();
            assert!(json.contains("\"kind\""), "tagged with a kind: {json}");
            assert_eq!(serde_json::from_str::<Attribution>(&json).unwrap(), a);
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn the_wire_shape_is_flat_and_internally_tagged() {
        // Newtype variants wrapping structs must still serialize flat (the
        // struct's fields hoisted alongside the `kind` tag), not nested under a
        // variant key, the wire contract other layers deserialize.
        let freeform: Attribution = Attribution::freeform("gdpr-art-17")
            .with_description("right to erasure")
            .into();
        assert_eq!(
            serde_json::to_string(&freeform).unwrap(),
            r#"{"kind":"freeform","name":"gdpr-art-17","description":"right to erasure"}"#,
        );
        let cited: Attribution = Attribution::cited("GDPR", "Art. 17(1)")
            .with_rationale("why")
            .into();
        assert_eq!(
            serde_json::to_string(&cited).unwrap(),
            r#"{"kind":"cited","authority":"GDPR","citation":"Art. 17(1)","rationale":"why"}"#,
        );
    }
}
