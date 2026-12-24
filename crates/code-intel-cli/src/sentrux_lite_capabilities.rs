use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

#[path = "repository_files.rs"]
mod repository_files;

pub(super) fn provider_discovery_json() -> Result<Value, String> {
    Ok(json!({
        "provider":"sentrux",
        "mode":"builtin_lite",
        "available":true,
        "operations":["scan","health","dsm","git_stats","evolution","test_gaps","what_if","check_rules","check","gate","rescan"],
        "aliases":["pro_status","plugin_list","plugin_validate"],
        "explicitAuthorityOperations":["gate_save"],
        "lifecycleOperations":["session_start","session_end"]
    }))
}

fn git_command(repo: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .map_err(|error| format!("start git {}: {error}", args.join(" ")))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|error| format!("git output is not UTF-8: {error}"))
}

pub(super) fn git_stats_json(repo: &Path) -> Result<Value, String> {
    let count_output = match git_command(repo, &["rev-list", "--count", "HEAD"]) {
        Ok(output) => output,
        Err(reason) => {
            return Ok(json!({
                "commitCount":0,
                "recentCommits":[],
                "status":"unavailable",
                "reason":reason
            }))
        }
    };
    let count = count_output
        .trim()
        .parse::<u64>()
        .map_err(|error| format!("git commit count is invalid: {error}"))?;
    let recent_output = match git_command(repo, &["log", "-n", "20", "--format=%H%x09%aI"]) {
        Ok(output) => output,
        Err(reason) => {
            return Ok(json!({
                "commitCount":count,
                "recentCommits":[],
                "status":"unavailable",
                "reason":reason
            }))
        }
    };
    let recent = recent_output
        .lines()
        .filter_map(|line| {
            let (commit, authored_at) = line.split_once('\t')?;
            Some(json!({"commit":commit,"authoredAt":authored_at}))
        })
        .collect::<Vec<_>>();
    Ok(json!({"commitCount":count,"recentCommits":recent,"status":"ok"}))
}

pub(super) fn evolution_json(repo: &Path) -> Result<Value, String> {
    let recent_output = match git_command(repo, &["log", "-n", "20", "--format=%H%x09%aI%x09%an"]) {
        Ok(output) => output,
        Err(reason) => {
            return Ok(json!({
                "status":"unavailable",
                "windowCommits":0,
                "trend":"unknown",
                "recentCommits":[],
                "reason":reason
            }))
        }
    };
    let recent = recent_output
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            Some(json!({
                "commit":fields.next()?,
                "authoredAt":fields.next()?,
                "author":fields.next()?
            }))
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "status":"ok",
        "windowCommits":recent.len(),
        "trend":"observed",
        "recentCommits":recent
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_gaps_leave_ignored_directories_out() {
        let root = std::env::temp_dir().join(format!(
            "test-gaps-ignored-{}-{}",
            std::process::id(),
            module_path!().replace("::", "-")
        ));
        let _ = std::fs::remove_dir_all(&root);
        for path in [
            "src/lib.rs",
            "envs/lib/other.rs",
            "envs/tests/other_test.rs",
        ] {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "fn main() {}\n").unwrap();
        }
        std::fs::write(root.join(".gitignore"), "envs/\n").unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(init.success());
        let gaps = super::test_gaps_json(&root).unwrap();
        assert_eq!(gaps["sourceFiles"], 1);
        assert_eq!(gaps["testFiles"], 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn history_capabilities_are_auditable_without_git_history() {
        let repo = std::path::Path::new("this-path-does-not-contain-a-git-checkout");
        let stats =
            super::git_stats_json(repo).expect("missing git history is a valid lite result");
        let evolution =
            super::evolution_json(repo).expect("missing git history is a valid lite result");

        assert_eq!(stats["status"], "unavailable");
        assert_eq!(stats["commitCount"], 0);
        assert_eq!(evolution["status"], "unavailable");
        assert_eq!(evolution["windowCommits"], 0);
        assert_eq!(evolution["trend"], "unknown");
    }
}

pub(super) fn test_gaps_json(repo: &Path) -> Result<Value, String> {
    let mut source_files = 0_u64;
    let mut test_files = 0_u64;
    for path in repository_files::list(repo) {
        let extension = Path::new(&path)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        if !matches!(
            extension,
            "rs" | "py" | "js" | "ts" | "tsx" | "go" | "java" | "cs"
        ) {
            continue;
        }
        let path = path.to_ascii_lowercase();
        if path.contains("test") || path.contains("spec") {
            test_files += 1;
        } else {
            source_files += 1;
        }
    }
    Ok(json!({
        "status":"heuristic",
        "sourceFiles":source_files,
        "testFiles":test_files,
        "gapStatus":if test_files == 0 { "unknown" } else { "inventory_only" },
        "limitations":["This lite fallback inventories test files; it does not prove symbol-level test coverage."]
    }))
}
