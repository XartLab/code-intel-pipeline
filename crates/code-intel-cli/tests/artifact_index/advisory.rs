use serde_json::json;

use super::{artifact_index, committed_repo, run_commit, staged_with_outcome, TempDir};
use run_commit::CommitOptions;

/// An undecided run informs advice but never becomes authority (#594).
#[test]
fn an_undecided_run_is_served_for_advice_only() {
    let tree = TempDir::new("advisory");
    committed_repo(tree.path(), "repo-a", "run-001", "dag-v1:aabb");
    let repo = tree.path().join("repo-a");
    for (run, identity, outcome) in [
        ("run-002", "dag-v1:ccdd", "domain_unknown"),
        ("run-003", "dag-v1:eeff", "domain_failed"),
    ] {
        let (set, manifest_ref) = staged_with_outcome(&repo, identity, outcome, run);
        run_commit::commit(set, &manifest_ref, run, CommitOptions::default()).unwrap();
    }
    let newest = |catalog: artifact_index::SnapshotCatalog| {
        let entry = catalog.admitted["repo-a"].last().unwrap();
        (entry["run"].clone(), entry["outcome"].clone())
    };

    let advisory = artifact_index::SnapshotCatalog::latest_advisory(tree.path(), "repo-a");
    assert_eq!(
        newest(advisory.unwrap()),
        (json!("run-002"), json!("domain_unknown"))
    );
    let authority = artifact_index::SnapshotCatalog::latest(tree.path(), Some("repo-a"));
    assert_eq!(
        newest(authority.unwrap()),
        (json!("run-001"), json!("completed"))
    );
    let index = artifact_index::rebuild(tree.path()).unwrap();
    assert_eq!(index["entries"][0]["run"], "run-001");
}
