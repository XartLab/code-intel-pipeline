//! `get_change_impact`: advice served from committed evidence, never a gate.

use serde_json::{json, Value};

use super::handlers::{expect_keys, load, optional_bool, required_string_array, verified};
use super::ServeContext;
use crate::change_impact;
use crate::committed_evidence::{self, CommittedEvidence};
use crate::project_context::ProjectError;

/// The mid-edit question the CLI refuses by design.
///
/// `change impact` fails closed when the committed snapshot is not current,
/// which is always true while an agent is typing — that refusal is what made
/// the pipeline invisible at write time (#58). Here the default is the
/// advisory answer, labelled with both snapshot identities, and `requireCurrent`
/// restores the strict behaviour for a caller that wants it.
pub(super) fn blast_radius(
    context: &ServeContext,
    arguments: &Value,
) -> Result<Value, ProjectError> {
    expect_keys(arguments, &["changed", "requireCurrent"])?;
    let changed = required_string_array(arguments, "changed")?;
    let require_current = optional_bool(arguments, "requireCurrent")?.unwrap_or(false);
    // The request is built before the evidence is loaded so a rejected path
    // costs an argument check rather than a full index rebuild — and so the
    // traversal guard is reachable in a test that has no committed run.
    let request = change_impact::ChangeImpactRequest::new(
        context.artifact_root.clone(),
        context.repo.clone(),
        context.repo_path.clone(),
        changed,
    )
    .map_err(ProjectError::from)?;
    let result = if require_current {
        change_impact::execute_committed(request, &load(context)?)
    } else {
        change_impact::execute_stale_advisory(request, &load_advisory(context)?)
    }
    .map_err(ProjectError::from)?;
    Ok(served_impact(result.into_value()))
}

/// The impact record as an agent reads it. The CLI's record also embeds the
/// raw Sentrux payloads, dependency matrix included, and the artifact refs
/// behind them, which outgrow a model's context (#585).
pub(super) fn served_impact(mut result: Value) -> Value {
    result["schema"] = json!("code-intel-mcp-change-impact.v1");
    if let Some(fields) = result.as_object_mut() {
        // `freshness` carries both snapshot identities.
        for repeated in [
            "evidenceRefs",
            "sentruxEvidenceRefs",
            "currentSnapshotIdentity",
            "recordedSnapshotIdentity",
            "snapshotIdentity",
        ] {
            fields.remove(repeated);
        }
    }
    for signal in ["testGap", "dsm", "whatIf"] {
        if let Some(fields) = result["testSelection"]["sentruxSignals"][signal].as_object_mut() {
            fields.remove("structuredData");
        }
    }
    if result["runOutcome"] == "domain_unknown" {
        if let Some(limitations) = result["limitations"].as_array_mut() {
            limitations.push(json!(
                "The quality gate of this run is undecided (domain_unknown). The impact comes from \
its file and import evidence; it says nothing about the gate."
            ));
        }
    }
    result
}

/// The newest run that may be undecided, or the last completed one when that
/// run is absent or belongs to another checkout.
fn load_advisory(context: &ServeContext) -> Result<CommittedEvidence, ProjectError> {
    committed_evidence::load_advisory(&context.artifact_root, &context.repo)
        .map_err(ProjectError::from)
        .and_then(|evidence| verified(context, evidence))
        .or_else(|_| load(context))
}
