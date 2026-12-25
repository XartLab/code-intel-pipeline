use serde_json::{json, Value};

use super::{commit_fixture, mcp_session, run_lite_json};
use crate::common;

fn payload(response: &Value) -> Value {
    serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

enum Before {
    Nothing,
    CompletedThenCommit,
    CompletedThenEdit,
}

/// Issue #594: every normal run of a repository without a structural baseline
/// ends undecided. Its import evidence still answers impact questions, and the
/// refusals that remain must not ask for the same run again.
#[test]
fn a_run_without_a_baseline_answers_impact_and_names_the_way_out() {
    assert_undecided_run_is_useful("undecided-run", Before::Nothing);
}

/// The last completed run is of an earlier commit, so it matches nothing here.
#[test]
fn an_undecided_run_answers_when_the_completed_one_is_of_an_older_commit() {
    assert_undecided_run_is_useful("undecided-after-commit", Before::CompletedThenCommit);
}

/// The last completed run matches this commit but not the edited files.
#[test]
fn an_undecided_run_answers_when_the_completed_one_predates_an_edit() {
    assert_undecided_run_is_useful("undecided-after-edit", Before::CompletedThenEdit);
}

fn assert_undecided_run_is_useful(label: &str, before: Before) {
    let tree = common::TempDir::new(label);
    let root = tree.path();
    let repo = root.join("fixture-repo");
    let artifacts = root.join("artifacts");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(&artifacts).unwrap();
    std::fs::write(repo.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
    commit_fixture(&repo, "fixture");
    if !matches!(before, Before::Nothing) {
        assert_eq!(run_lite_json(&repo, &artifacts)["outcome"], "completed");
        std::fs::write(repo.join("src/added.rs"), "pub fn added() {}\n").unwrap();
    }
    if matches!(before, Before::CompletedThenCommit) {
        commit_fixture(&repo, "a later commit");
    }

    let output = common::cli()
        .arg("run")
        .arg(&repo)
        .args(["--mode", "normal", "--json"])
        .env("CODE_INTEL_ARTIFACT_ROOT", &artifacts)
        .output()
        .unwrap();
    let run: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(run["outcome"], "domain_unknown", "{run}");
    assert_eq!(output.status.code(), Some(20));

    let call = |id: u64, tool: &str, arguments: Value| {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
               "params":{"name":tool,"arguments":arguments}})
    };
    let answers = mcp_session(
        &repo,
        &artifacts,
        &[
            call(1, "get_change_impact", json!({"changed":["src/lib.rs"]})),
            call(
                2,
                "get_change_impact",
                json!({"changed":["src/lib.rs"],"requireCurrent":true}),
            ),
            call(3, "get_gate_verdict", json!({})),
        ],
    );

    assert_eq!(answers[0]["result"]["isError"], false, "{}", answers[0]);
    let impact = payload(&answers[0]);
    assert_eq!(impact["runOutcome"], "domain_unknown", "{impact}");
    assert_eq!(impact["changed"][0]["inInventory"], true, "{impact}");
    assert!(
        impact["limitations"].to_string().contains("undecided"),
        "{impact}"
    );

    // Anything a gate could lean on still needs a decided run.
    let assert_way_out = |refused: &Value| {
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        let error = payload(refused)["error"].as_str().unwrap().to_string();
        for step in ["--mode lite", "sentrux --operation save_baseline --repo"] {
            assert!(error.contains(step), "{error}");
        }
        assert!(!error.contains("rerun:"), "{error}");
    };
    assert_way_out(&answers[1]);
    if matches!(before, Before::CompletedThenEdit) {
        // The older completed run still answers, and says that it is stale.
        let verdict = payload(&answers[2]);
        assert_eq!(verdict["runOutcome"], "completed", "{verdict}");
        assert_eq!(verdict["freshness"]["status"], "stale", "{verdict}");
        let rerun = verdict["minimalRerunCommand"].as_str().unwrap();
        assert!(rerun.ends_with("--mode lite"), "{rerun}");
    } else {
        assert_way_out(&answers[2]);
    }
}
