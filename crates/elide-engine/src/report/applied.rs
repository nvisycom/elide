//! [`AppliedReport`]: a report once it has been applied to its document, the
//! record of what was redacted.

use elide_core::audit::AuditHash;
use uuid::Uuid;

use super::detected::Report;
use super::parts::Parts;
use crate::certificate::Certificate;
use crate::schema::digest;

/// A [`Report`] applied to its document: the record of what was redacted.
///
/// Returned by [`anonymize_with`] and [`anonymize`]. Its entities carry their
/// full trails, recognition through redaction, and it is read-only: a review
/// or a second apply would make the trails say what the document does not, so
/// neither takes one.
///
/// It serializes as a report does, and a [`Schema`] reads it back against its
/// own [digest](Self::digest), which no report's digest matches, so a stored
/// record is never restored as a report to review again.
///
/// [`anonymize_with`]: crate::Orchestrator::anonymize_with
/// [`anonymize`]: crate::Orchestrator::anonymize
/// [`Schema`]: crate::schema::Schema
#[must_use = "an applied report is the record of what was redacted"]
pub struct AppliedReport(pub(crate) Report);

impl AppliedReport {
    /// The identity of the report it was applied from.
    #[must_use]
    pub fn id(&self) -> Uuid {
        self.0.id()
    }

    /// A digest of the record, what a [`Schema`](crate::schema::Schema) checks it
    /// against when it is read back.
    ///
    /// It covers what a [report's digest](Report::digest) does, under another
    /// name, so the two never match.
    #[must_use]
    pub fn digest(&self) -> AuditHash {
        digest(self)
    }

    /// The [source](elide_codec::Document::source) of the document it was
    /// applied to.
    #[must_use]
    pub fn source(&self) -> AuditHash {
        self.0.source()
    }

    /// Every part of the record, to read.
    pub fn parts(&self) -> Parts<'_> {
        self.0.parts()
    }

    /// The record's [`Certificate`]: what it withheld from its document, and
    /// why.
    pub fn certificate(&self) -> Certificate {
        let mut certificate = Certificate::new(self.id(), self.digest(), self.source());
        for (id, entities) in &self.0.parts {
            entities.certify(id, &mut certificate);
        }
        for item in self.parts().stripped() {
            certificate.strip(item);
        }
        certificate.decisions.sort_by_key(|decision| decision.at);
        certificate
    }
}
