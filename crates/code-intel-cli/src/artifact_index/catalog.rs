//! Which committed runs may answer queries, and why the others may not.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::{IndexError, INDEX_SCHEMA};
use crate::run_commit;

/// Outcomes that make a run query authority.
const AUTHORITY: &[&str] = &["completed"];
/// A `domain_unknown` run finished every step with nothing failing; only a
/// verdict is open. Its evidence is as good for advice as a completed run's.
const ADVISORY: &[&str] = &["completed", "domain_unknown"];

/// Every fully validated, completed `repository.iteration` publication under
/// an authority root, per repository, plus the diagnostics for everything
/// refused (#264). The A08 v1 index is the latest-by-repository projection of
/// this catalog and stays the compatibility/authority document.
#[derive(Debug)]
pub(crate) struct SnapshotCatalog {
    /// Per repository, oldest to newest by run name; the last is what A08 v1
    /// selects as that repository's authority.
    pub(crate) admitted: BTreeMap<String, Vec<Value>>,
    /// Every refused publication, sorted by repository and run.
    pub(crate) diagnostics: Vec<Value>,
}

impl SnapshotCatalog {
    pub(crate) fn build(artifact_root: &Path) -> Result<Self, IndexError> {
        Self::scan(artifact_root, None, false, AUTHORITY)
    }

    /// Only what selecting an authority needs: runs are validated newest first
    /// and older ones are left unread once a repository has an admitted run.
    /// `only` limits the scan to one repository. Validating a run re-hashes
    /// every artifact it published, so reading the rest made each query cost
    /// as much as the whole history (#575).
    pub(crate) fn latest(artifact_root: &Path, only: Option<&str>) -> Result<Self, IndexError> {
        Self::scan(artifact_root, only, true, AUTHORITY)
    }

    /// The newest run fit for advice about `repo`, which may have no verdict.
    /// Never an authority: gates and the A08 index use `latest` and `build`.
    pub(crate) fn latest_advisory(artifact_root: &Path, repo: &str) -> Result<Self, IndexError> {
        Self::scan(artifact_root, Some(repo), true, ADVISORY)
    }

    fn scan(
        artifact_root: &Path,
        only: Option<&str>,
        latest_only: bool,
        outcomes: &[&str],
    ) -> Result<Self, IndexError> {
        let mut admitted: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let mut diagnostics = Vec::new();
        for repo in child_directories(artifact_root)? {
            let repo_name = file_name(&repo)?;
            if only.is_some_and(|only| only != repo_name) {
                continue;
            }
            for run in child_directories(&repo)?.into_iter().rev() {
                match inspect_run(&repo_name, &run, outcomes)? {
                    Ok(entry) => {
                        admitted.entry(repo_name.clone()).or_default().push(entry);
                        if latest_only {
                            break;
                        }
                    }
                    Err(diagnostic) => diagnostics.push(diagnostic),
                }
            }
        }
        for runs in admitted.values_mut() {
            runs.sort_by(|left, right| left["run"].as_str().cmp(&right["run"].as_str()));
        }
        diagnostics.sort_by(|left, right| {
            (left["repo"].as_str(), left["run"].as_str())
                .cmp(&(right["repo"].as_str(), right["run"].as_str()))
        });
        Ok(Self {
            admitted,
            diagnostics,
        })
    }

    /// The A08 v1 projection: one latest entry per repository.
    pub(crate) fn to_index(&self) -> Value {
        json!({
            "schema": INDEX_SCHEMA,
            "entries": self.admitted.values().filter_map(|runs| runs.last()).collect::<Vec<_>>(),
            "diagnostics": self.diagnostics,
        })
    }
}

/// One publication: its catalog entry, or the diagnostic that refuses it.
fn inspect_run(
    repo: &str,
    run: &Path,
    outcomes: &[&str],
) -> Result<Result<Value, Value>, IndexError> {
    let run_name = file_name(run)?;
    let refuse =
        |classification, reason: &str| Ok(Err(diagnostic(repo, &run_name, classification, reason)));
    if is_staging_name(&run_name) {
        return refuse(
            "staging",
            "run directory is staging and has no publication authority",
        );
    }
    let Ok((marker, manifest)) = run_commit::validate_committed_run(run) else {
        return if run.join("run-complete.json").is_file() {
            refuse(
                "forged",
                "completion marker or its manifest/Artifact Refs failed validation",
            )
        } else if run.join("objects").is_dir() {
            refuse("incomplete", "A07 completion marker is absent")
        } else {
            refuse("legacy", "legacy run has no A07 completion marker")
        };
    };
    let outcome = manifest["outcome"]
        .as_str()
        .expect("validated run manifest outcome");
    if !outcomes.contains(&outcome) {
        return refuse(
            "non_completed",
            &format!(
                "committed audit run outcome is {outcome}; only completed runs are query authority"
            ),
        );
    }
    if !is_repository_iteration(run, repo, &run_name, &marker, &manifest) {
        return refuse(
            "non_repository_iteration",
            "committed run has no uniquely verified repository.iteration provenance bound to its authority path",
        );
    }
    Ok(Ok(entry(repo, &run_name, &marker, &manifest)))
}

fn is_repository_iteration(
    run_root: &Path,
    repository_key: &str,
    publication_name: &str,
    marker: &Value,
    manifest: &Value,
) -> bool {
    let mut provenance = Vec::new();
    for node in manifest["nodes"].as_object().unwrap().values() {
        let Some(artifacts) = node["artifacts"].as_array() else {
            continue;
        };
        for reference in artifacts {
            if reference["artifactSchema"] == crate::artifact_ref::REPOSITORY_ITERATION_SCHEMA
                && reference["type"] == crate::artifact_ref::REPOSITORY_ITERATION_TYPE
            {
                provenance.push((node["status"].as_str(), reference));
            }
        }
    }
    let [(Some("succeeded"), reference)] = provenance.as_slice() else {
        return false;
    };
    let expected_snapshot = manifest["snapshotIdentity"].as_str().unwrap();
    let Ok(verified) = crate::artifact_ref::verify_inputs(
        &Value::Array(vec![(*reference).clone()]),
        Some(run_root),
        expected_snapshot,
    ) else {
        return false;
    };
    let Ok(payload) = serde_json::from_slice::<Value>(verified[0].bytes()) else {
        return false;
    };
    payload["runIdentity"] == manifest["runIdentity"]
        && payload["runIdentity"] == marker["runIdentity"]
        && payload["snapshotIdentity"] == manifest["snapshotIdentity"]
        && payload["snapshotIdentity"] == marker["snapshotIdentity"]
        && payload["snapshotIdentity"] == reference["consumedSnapshotIdentity"]
        && payload["repositoryKey"].as_str() == Some(repository_key)
        && payload["publicationName"].as_str() == Some(publication_name)
}

fn entry(repo: &str, run: &str, marker: &Value, manifest: &Value) -> Value {
    let mut refs = Vec::new();
    for node in manifest["nodes"].as_object().unwrap().values() {
        if let Some(artifacts) = node["artifacts"].as_array() {
            refs.extend(artifacts.iter().cloned());
        }
    }
    refs.sort_by(|left, right| left["path"].as_str().cmp(&right["path"].as_str()));
    json!({
        "repo": repo,
        "run": run,
        "runIdentity": marker["runIdentity"],
        "snapshotIdentity": marker["snapshotIdentity"],
        "outcome": manifest["outcome"],
        "manifest": marker["manifest"],
        "artifactRefs": refs,
    })
}

fn diagnostic(repo: &str, run: &str, classification: &str, reason: &str) -> Value {
    json!({"repo":repo,"run":run,"classification":classification,"reason":reason})
}

fn child_directories(root: &Path) -> Result<Vec<PathBuf>, IndexError> {
    let mut paths = Vec::new();
    let entries = fs::read_dir(root)
        .map_err(|error| IndexError::HostIo(format!("read artifact index directory: {error}")))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| IndexError::HostIo(format!("read artifact index entry: {error}")))?;
        let file_type = entry.file_type().map_err(|error| {
            IndexError::HostIo(format!("inspect artifact index entry: {error}"))
        })?;
        if file_type.is_dir() && !file_type.is_symlink() {
            paths.push(entry.path());
        }
    }
    paths.sort_by(|left, right| left.file_name().cmp(&right.file_name()));
    Ok(paths)
}

fn file_name(path: &Path) -> Result<String, IndexError> {
    path.file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| IndexError::Contract("artifact index path is not portable UTF-8".into()))
}

fn is_staging_name(name: &str) -> bool {
    name.starts_with('.') || name.starts_with("stage-") || name.contains("staging")
}
