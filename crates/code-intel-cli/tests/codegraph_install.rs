//! The path a new user takes: install the engine, analyze a repository, ask
//! through MCP. Kept apart from `codegraph_provider.rs`, whose contracts run
//! against whatever engine is on PATH.

mod common;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};

struct Project {
    _dir: common::TempDir,
    root: PathBuf,
    repo: PathBuf,
    artifacts: PathBuf,
}

impl Project {
    fn new() -> Self {
        let dir = common::TempDir::new("codegraph install");
        let root = dir.path().to_path_buf();
        let repo = root.join("source repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(
            repo.join("leaf.ts"),
            "export function graph_leaf(): number { return 17; }\n",
        )
        .unwrap();
        git(&repo, &["init", "--quiet"]);
        git(&repo, &["config", "user.name", "CodeGraph Contract"]);
        git(
            &repo,
            &["config", "user.email", "codegraph@example.invalid"],
        );
        git(&repo, &["config", "core.autocrlf", "false"]);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "--quiet", "-m", "contract project"]);
        Self {
            _dir: dir,
            artifacts: root.join("evidence artifacts"),
            root,
            repo,
        }
    }
}

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(repo)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

#[test]
#[ignore = "downloads the pinned engine from the npm registry; CI runs --ignored"]
fn installed_engine_is_indexed_by_a_default_run_and_leaves_git_status_clean() {
    let project = Project::new();
    let home = project.root.join("home");
    fs::create_dir_all(&home).unwrap();
    let isolate = |command: &mut Command| {
        command
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("LOCALAPPDATA", home.join("AppData/Local"))
            .env_remove("XDG_DATA_HOME")
            .env_remove("CODE_INTEL_CODEGRAPH_BIN");
    };
    let mut install = common::cli_in(&project.root);
    install.args(["provider", "codegraph", "install"]);
    isolate(&mut install);
    let output = install.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // What earlier versions wrote; it used to stay visible in `git status`.
    fs::create_dir_all(project.repo.join(".codegraph")).unwrap();
    fs::write(
        project.repo.join(".codegraph/.gitignore"),
        "# CodeGraph data files — local to each machine, not for committing.\n# Ignore everything in .codegraph/ except this file itself, so transient\n# files (the database, daemon.pid, sockets, logs) never show up in git.\n*\n!.gitignore\n",
    )
    .unwrap();
    let default_run = |refresh: &str| {
        let mut run = common::cli_in(&project.root);
        run.arg(&project.repo)
            .args(["--mode", "lite", "--artifact-root"])
            .arg(&project.artifacts)
            .env("CODE_INTEL_CODEGRAPH_REFRESH", refresh);
        isolate(&mut run);
        let output = run.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(!stderr.contains("Note: the CodeGraph index"), "{stderr}");
        output.status.code()
    };
    let exit = default_run("");

    let mut explore = common::cli_in(&project.root);
    explore
        .args(["provider", "codegraph", "explore", "--query", "graph_leaf"])
        .arg("--repo")
        .arg(&project.repo)
        .arg("--artifact-root")
        .arg(&project.artifacts);
    isolate(&mut explore);
    let output = explore.output().unwrap();
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(0), "{value:#}");
    assert_eq!(value["admission"]["status"], "admitted", "{value:#}");
    assert!(value["result"].as_str().unwrap().contains("return 17"));
    // The reviewed engine wins over the one CI installs on PATH.
    let executable = PathBuf::from(value["provider"]["executable"].as_str().unwrap());
    assert!(
        executable.starts_with(fs::canonicalize(&home).unwrap()),
        "{}",
        executable.display()
    );
    let status = Command::new("git")
        .current_dir(&project.repo)
        .args(["status", "--porcelain"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&status.stdout), "");

    // A first run creates the cache after its snapshot; its own result must
    // still be current when it finishes (issue #579).
    fs::remove_dir_all(project.repo.join(".codegraph")).unwrap();
    assert_eq!(default_run(""), exit);
    assert!(project.repo.join(".codegraph/.gitignore").is_file());
    let query = common::cli_in(&project.root)
        .arg("query")
        .arg(&project.repo)
        .args(["--kind", "evidence", "--json"])
        .env("CODE_INTEL_ARTIFACT_ROOT", &project.artifacts)
        .output()
        .unwrap();
    let query = String::from_utf8_lossy(&query.stdout).into_owned();
    let query: Value = serde_json::from_str(&query).unwrap_or_else(|_| panic!("{query}"));
    assert_eq!(query["freshness"]["status"], "current", "{query:#}");

    // A stale index is refused with the one command that updates it.
    fs::write(
        project.repo.join("leaf.ts"),
        "export function graph_leaf(): number { return 23; }\n",
    )
    .unwrap();
    assert_eq!(default_run("off"), exit);
    let ask = || {
        let mut serve = common::cli_in(&project.root);
        serve
            .args(["serve", "--mcp", "--repo-path"])
            .arg(&project.repo)
            .arg("--artifact-root")
            .arg(&project.artifacts)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        isolate(&mut serve);
        let mut child = serve.spawn().unwrap();
        let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"get_code_context","arguments":{"query":"graph_leaf","engine":"codegraph"}}});
        writeln!(child.stdin.take().unwrap(), "{call}").unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    let refused = ask();
    assert!(
        refused.contains("run: code-intel provider codegraph sync --repo"),
        "{refused}"
    );
    assert_eq!(default_run(""), exit);
    let answered = ask();
    assert!(answered.contains("return 23"), "{answered}");
    assert!(!answered.contains("rawOutput"), "{answered}");
}
