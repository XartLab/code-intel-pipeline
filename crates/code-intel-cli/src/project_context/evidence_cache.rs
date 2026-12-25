//! The committed evidence a long-lived session has already read and verified.
//!
//! Reading a run hashes and validates everything it published, tens of
//! megabytes for a full analysis, and an MCP session used to repeat that for
//! every question (#595). A committed run never changes, so the verified bytes
//! are kept until the repository's set of published runs does.

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use serde_json::Value;

use super::{ProjectContext, ProjectError};
use crate::committed_evidence::{self, CommittedEvidence, EvidenceError};

/// Every run directory with the size and time of its completion marker, which
/// is written last. A new, removed or replaced publication changes this.
type Published = Vec<(OsString, Option<(u64, Option<SystemTime>)>)>;

#[derive(Default)]
struct Slots {
    published: Option<Published>,
    authority: Option<Arc<CommittedEvidence>>,
    advisory: Option<Arc<CommittedEvidence>>,
}

impl Slots {
    /// Whether reading again could select another run although the listing is
    /// the same. A newer run whose marker is there but which failed validation
    /// may only have been unreadable for a moment, by a scanner's lock say, so
    /// the older run chosen in its place must not be kept.
    fn is_settled(&self, passed_over: &[Value]) -> bool {
        passed_over.iter().all(|run| {
            match run["classification"].as_str() {
                Some("staging" | "non_completed") => true,
                // No marker: publishing one changes the listing.
                Some("incomplete" | "legacy") => self.published.as_ref().is_some_and(|runs| {
                    runs.iter().any(|(name, marker)| {
                        name.to_str() == run["run"].as_str() && marker.is_none()
                    })
                }),
                _ => false,
            }
        })
    }
}

#[derive(Default)]
pub(super) struct EvidenceCache {
    slots: Mutex<Slots>,
}

impl fmt::Debug for EvidenceCache {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("EvidenceCache")
    }
}

impl ProjectContext {
    /// The newest completed run: what every verdict and strict query rests on.
    pub(crate) fn authority_evidence(&self) -> Result<Arc<CommittedEvidence>, ProjectError> {
        self.evidence
            .authority(&self.artifact_root, &self.repo)
            .map_err(ProjectError::from)
    }

    /// The newest run fit for advice, whose verdict may still be open (#594).
    pub(crate) fn advisory_evidence(&self) -> Result<Arc<CommittedEvidence>, ProjectError> {
        self.evidence
            .advisory(&self.artifact_root, &self.repo)
            .map_err(ProjectError::from)
    }
}

impl EvidenceCache {
    /// The newest completed run, as `committed_evidence::load` selects it.
    pub(super) fn authority(
        &self,
        artifact_root: &Path,
        repo: &str,
    ) -> Result<Arc<CommittedEvidence>, EvidenceError> {
        let mut slots = self.current(artifact_root, repo);
        if let Some(evidence) = &slots.authority {
            return Ok(evidence.clone());
        }
        let (evidence, passed_over) = committed_evidence::select_authority(artifact_root, repo)?;
        let evidence = Arc::new(evidence);
        if slots.is_settled(&passed_over) {
            // Unless a newer run was passed over for its outcome, advice comes
            // from this run too.
            if passed_over
                .iter()
                .all(|run| run["classification"] != "non_completed")
            {
                slots.advisory = Some(evidence.clone());
            }
            slots.authority = Some(evidence.clone());
        }
        Ok(evidence)
    }

    /// The newest run fit for advice, as `committed_evidence::select_advisory`
    /// selects it. An undecided run never enters the authority slot.
    pub(super) fn advisory(
        &self,
        artifact_root: &Path,
        repo: &str,
    ) -> Result<Arc<CommittedEvidence>, EvidenceError> {
        let mut slots = self.current(artifact_root, repo);
        if let Some(evidence) = &slots.advisory {
            return Ok(evidence.clone());
        }
        let (evidence, passed_over) = committed_evidence::select_advisory(artifact_root, repo)?;
        let evidence = Arc::new(evidence);
        if slots.is_settled(&passed_over) {
            if evidence.entry["outcome"] == "completed" {
                slots.authority = Some(evidence.clone());
            }
            slots.advisory = Some(evidence.clone());
        }
        Ok(evidence)
    }

    /// The slots, emptied first when the published runs are not the ones they
    /// were filled from. The listing is taken before any read, so a run that is
    /// published meanwhile is noticed by the next question.
    fn current(&self, artifact_root: &Path, repo: &str) -> MutexGuard<'_, Slots> {
        let published = published_runs(&artifact_root.join(repo));
        let mut slots = self.slots.lock().unwrap_or_else(|poisoned| {
            self.slots.clear_poison();
            let mut slots = poisoned.into_inner();
            *slots = Slots::default();
            slots
        });
        if published.is_none() || slots.published != published {
            *slots = Slots {
                published,
                ..Slots::default()
            };
        }
        slots
    }
}

/// `None` when the runs cannot be listed; nothing is reused then.
fn published_runs(repository: &Path) -> Option<Published> {
    let mut runs = Vec::new();
    for entry in fs::read_dir(repository).ok()? {
        let entry = entry.ok()?;
        let marker = fs::metadata(entry.path().join("run-complete.json"))
            .ok()
            .map(|marker| (marker.len(), marker.modified().ok()));
        runs.push((entry.file_name(), marker));
    }
    runs.sort();
    Some(runs)
}
