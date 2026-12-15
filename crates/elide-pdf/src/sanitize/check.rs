//! The output check: an encoded document is a rebuild, and is checked as one.
//!
//! It is therefore in the normal form, and rebuilding it again, under the same
//! policy, drops nothing.

use elide_core::content::EffectiveContentPolicy;
use elide_core::{Error, Result};
use lopdf::Document;

use super::{Builder, normal};
use crate::pdf::{Pdf, Read};

/// Whether the document is a rebuild under `policy`: it is in the normal form,
/// and rebuilding it again under `policy` drops nothing, so it holds nothing of
/// a class the policy strips. What the codec runs on an encoded PDF before
/// returning it.
///
/// # Errors
///
/// [`ErrorKind::Sanitization`] naming what breaks the normal form or a rebuild
/// would drop, or as [`Rebuild`].
///
/// [`ErrorKind::Sanitization`]: elide_core::ErrorKind::Sanitization
/// [`Rebuild`]: super::Rebuild
pub(crate) struct Check {
    /// What hidden content the document may hold.
    pub(crate) policy: EffectiveContentPolicy,
}

impl Default for Check {
    /// The check that the document holds no hidden content.
    fn default() -> Self {
        Self {
            policy: EffectiveContentPolicy::strip_all(),
        }
    }
}

impl Read for Check {
    type Output = ();

    fn read(self, pdf: &Pdf) -> Result<Self::Output> {
        check(pdf.doc(), self.policy)
    }
}

/// The [`Check`] of `doc` under `policy`.
pub(super) fn check(doc: &Document, policy: EffectiveContentPolicy) -> Result<()> {
    normal::verify(doc)?;
    let mut rebuild = Builder::new(doc, policy);
    rebuild.run()?;
    if rebuild.stripped.is_empty() && rebuild.residue == 0 {
        return Ok(());
    }
    let mut items: Vec<String> = rebuild
        .stripped
        .iter()
        .map(|entry| entry.class.to_string())
        .collect();
    if rebuild.residue > 0 {
        items.push(format!("{} unmodelled entries", rebuild.residue));
    }
    Err(Error::sanitization(format!(
        "encoded PDF still carries content a rebuild drops: {}",
        items.join(", ")
    )))
}
