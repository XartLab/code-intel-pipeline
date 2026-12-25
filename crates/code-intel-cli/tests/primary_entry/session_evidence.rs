use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;

use serde_json::{json, Value};

use super::{commit_fixture, latest_core_run, run_lite_json};
use crate::common;

/// Issue #595: a session reads a run once, and reads again as soon as another
/// one is published. The published objects are moved away in between, so an
/// answer can only come from what the session already verified.
#[test]
fn a_session_reads_a_run_once_and_notices_a_newer_one() {
    let tree = common::TempDir::new("session-evidence");
    let repo = tree.path().join("fixture-repo");
    let artifacts = tree.path().join("artifacts");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(&artifacts).unwrap();
    std::fs::write(repo.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
    commit_fixture(&repo, "fixture");
    assert_eq!(run_lite_json(&repo, &artifacts)["outcome"], "completed");
    let first = latest_core_run(&artifacts.join("fixture-repo"));

    let mut server = common::cli()
        .args(["serve", "--mcp", "--repo-path"])
        .arg(&repo)
        .arg("--artifact-root")
        .arg(&artifacts)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut output = BufReader::new(server.stdout.take().unwrap());
    let mut ask = |tool: &str, arguments: Value| {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                             "params":{"name":tool,"arguments":arguments}});
        writeln!(input, "{request}").unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["result"]["isError"], false, "{tool}: {response}");
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str::<Value>(text).unwrap()
    };
    let questions = [
        ("get_gate_verdict", json!({})),
        ("get_change_impact", json!({"changed":["src/lib.rs"]})),
        ("get_facts", json!({"limit":1})),
    ];

    let before = questions
        .clone()
        .map(|(tool, arguments)| ask(tool, arguments));
    std::fs::rename(first.join("objects"), tree.path().join("objects-away")).unwrap();
    let again = questions
        .clone()
        .map(|(tool, arguments)| ask(tool, arguments));
    assert_eq!(before, again);
    assert_eq!(again[0]["freshness"]["status"], "current");

    // The checkout is compared on every question, cached evidence or not.
    std::fs::write(repo.join("src/added.rs"), "pub fn added() {}\n").unwrap();
    let stale = ask("get_gate_verdict", json!({}));
    assert_eq!(stale["freshness"]["status"], "stale", "{stale}");

    std::fs::rename(tree.path().join("objects-away"), first.join("objects")).unwrap();
    assert_eq!(run_lite_json(&repo, &artifacts)["outcome"], "completed");
    let second = latest_core_run(&artifacts.join("fixture-repo"));
    assert_ne!(first, second);
    for (tool, arguments) in questions {
        let answer = ask(tool, arguments);
        assert_eq!(
            answer["run"].as_str(),
            second.file_name().unwrap().to_str(),
            "{tool}: {answer}"
        );
        assert_eq!(answer["freshness"]["status"], "current", "{tool}: {answer}");
    }

    drop(input);
    assert!(server.wait().unwrap().success());
}
