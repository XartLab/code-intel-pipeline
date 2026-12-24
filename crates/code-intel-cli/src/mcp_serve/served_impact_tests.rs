use serde_json::json;

use super::handlers;

/// The raw Sentrux payloads grow with the repository, not with the change.
#[test]
fn served_impact_keeps_the_answer_and_drops_the_raw_payloads() {
    let identity = "a".repeat(64);
    let raw = json!({
        "status": "degraded",
        "limitations": ["provider timed out"],
        "structuredData": {"edges": vec!["x"; 1000]},
    });
    let summary = json!({"status": "degraded", "limitations": ["provider timed out"]});
    let served = handlers::served_impact(json!({
        "schema": "code-intel-change-impact.v1",
        "snapshotIdentity": identity,
        "recordedSnapshotIdentity": identity,
        "currentSnapshotIdentity": identity,
        "freshness": {"status": "stale-advisory", "recordedIdentity": identity},
        "evidenceRefs": [raw],
        "sentruxEvidenceRefs": [raw],
        "sentruxEvidence": {"status": "advisory"},
        "impact": {"files": [{"path": "src/a.rs"}]},
        "testSelection": {
            "files": ["tests/a.rs"],
            "commands": ["cargo test --test a"],
            "sentruxSignals": {
                "status": "available",
                "testGap": raw,
                "dsm": raw,
                "whatIf": raw,
                "whatIfFailingScenarioCount": 1,
                "candidateTestImpact": "retains_graph_candidates",
                "limitations": ["provider timed out"],
            },
        },
        "limitations": ["heuristic"],
    }));
    assert_eq!(
        served,
        json!({
            "schema": "code-intel-mcp-change-impact.v1",
            "freshness": {"status": "stale-advisory", "recordedIdentity": identity},
            "sentruxEvidence": {"status": "advisory"},
            "impact": {"files": [{"path": "src/a.rs"}]},
            "testSelection": {
                "files": ["tests/a.rs"],
                "commands": ["cargo test --test a"],
                "sentruxSignals": {
                    "status": "available",
                    "testGap": summary,
                    "dsm": summary,
                    "whatIf": summary,
                    "whatIfFailingScenarioCount": 1,
                    "candidateTestImpact": "retains_graph_candidates",
                    "limitations": ["provider timed out"],
                },
            },
            "limitations": ["heuristic"],
        })
    );
}
