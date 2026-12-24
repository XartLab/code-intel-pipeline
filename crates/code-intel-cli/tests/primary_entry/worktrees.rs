use std::process::Command;

use super::{commit_fixture, run_lite_json};
use crate::common;

/// Issue #578: with runs recorded for several worktrees of one repository, its
/// main checkout could no longer be analyzed.
#[test]
fn the_main_checkout_runs_when_several_worktrees_have_runs() {
    let tree = common::TempDir::new("worktree-keys");
    let root = tree.path();
    let repo = root.join("main-checkout");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(repo.join(".sentrux")).unwrap();
    std::fs::write(repo.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
    std::fs::write(
        repo.join(".sentrux/rules.toml"),
        "[constraints]\nmax_cycles = 0\nmax_coupling = \"F\"\nmax_cc = 100\nno_god_files = false\n",
    )
    .unwrap();
    for operation in ["save_baseline", "check"] {
        let output = common::cli()
            .args(["sentrux", "--operation", operation, "--repo"])
            .arg(&repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    commit_fixture(&repo, "fixture");

    // Each worktree is recorded under its own name, as machines that analyzed
    // them separately have it.
    let artifacts = root.join("artifacts");
    std::fs::create_dir_all(&artifacts).unwrap();
    for name in ["worktree-a", "worktree-b"] {
        let worktree = root.join(name);
        let added = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["worktree", "add", "--quiet", "--detach"])
            .arg(&worktree)
            .output()
            .unwrap();
        assert!(
            added.status.success(),
            "{}",
            String::from_utf8_lossy(&added.stderr)
        );
        let separate = root.join(format!("artifacts-{name}"));
        assert_eq!(run_lite_json(&worktree, &separate)["outcome"], "completed");
        std::fs::rename(separate.join(name), artifacts.join(name)).unwrap();
    }

    let query = || {
        let output = common::cli()
            .arg("query")
            .arg(&repo)
            .args(["--kind", "evidence", "--json"])
            .env("CODE_INTEL_ARTIFACT_ROOT", &artifacts)
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    // Not analyzed yet: the worktrees' evidence is not handed out for it.
    let before = query();
    assert!(!before.contains("ambiguous"), "{before}");
    assert!(!before.contains("\"matches\""), "{before}");
    assert!(
        before.contains("no committed authoritative run"),
        "{before}"
    );

    let run = run_lite_json(&repo, &artifacts);
    assert_eq!(run["outcome"], "completed", "{run}");
    let answer: serde_json::Value = serde_json::from_str(&query()).unwrap();
    assert_eq!(answer["repo"], "main-checkout", "{answer}");
    assert_eq!(answer["freshness"]["status"], "current", "{answer}");

    // Its own record now exists next to theirs and keeps being the one used.
    assert_eq!(run_lite_json(&repo, &artifacts)["outcome"], "completed");
    let answer: serde_json::Value = serde_json::from_str(&query()).unwrap();
    assert_eq!(answer["repo"], "main-checkout", "{answer}");
}
