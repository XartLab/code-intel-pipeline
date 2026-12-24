//! Install-topology coverage (DR-0001). An extracted release invoked by
//! absolute path, with only `git` and `rg` on PATH (no Python, no PowerShell,
//! the release's bin directory not on PATH), must pass doctor bootstrap (#396).
//! Checkout tests always have `target/` builds and Python, so only this gate
//! sees that regression. CI points `CODE_INTEL_SMOKE_BIN` at the installed
//! release's `bin/` after the packaged install and runs it with `--ignored`.

mod common;

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn locate_on_path(name: &str) -> PathBuf {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(&exe))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| panic!("{name} must be on PATH for this smoke"))
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create copy");
    for entry in fs::read_dir(from).expect("read tree").flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy file");
        }
    }
}

/// PATH exposing only `git` and `rg`: the minimal host the native core path
/// claims to need (#396). On Unix the tools are symlinked into a fresh
/// directory, because standard runners keep `git` in `/usr/bin` next to
/// `python3`. On Windows `git.exe` locates its install relative to itself, so
/// the real directories are used and must not expose Python or PowerShell.
fn git_and_rg_only_path(scratch: &Path) -> OsString {
    let tools = [locate_on_path("git"), locate_on_path("rg")];
    #[cfg(unix)]
    {
        let dir = scratch.join("path");
        fs::create_dir_all(&dir).expect("create isolated PATH dir");
        for tool in &tools {
            let link = dir.join(tool.file_name().expect("tool file name"));
            std::os::unix::fs::symlink(tool, &link)
                .unwrap_or_else(|error| panic!("link {}: {error}", tool.display()));
        }
        dir.into_os_string()
    }
    #[cfg(not(unix))]
    {
        let _ = scratch;
        let dirs: Vec<PathBuf> = tools
            .iter()
            .map(|tool| tool.parent().expect("tool dir").to_path_buf())
            .collect();
        for dir in &dirs {
            for forbidden in ["python.exe", "python3.exe", "pwsh.exe"] {
                assert!(
                    !dir.join(forbidden).is_file(),
                    "{} also provides {forbidden}; cannot build a python/pwsh-free PATH",
                    dir.display()
                );
            }
        }
        env::join_paths(dirs).expect("join git/rg PATH")
    }
}

#[test]
#[ignore = "DR-0001 topology gate; CI sets CODE_INTEL_SMOKE_* after packaged install"]
fn packaged_doctor_is_ready_without_python_pwsh_or_bin_on_path() {
    let bin = PathBuf::from(
        env::var("CODE_INTEL_SMOKE_BIN")
            .expect("CODE_INTEL_SMOKE_BIN must point at the installed release bin directory"),
    );
    let binary = bin.join(if cfg!(windows) {
        "code-intel.exe"
    } else {
        "code-intel"
    });
    assert!(
        binary.is_file(),
        "installed binary missing: {}",
        binary.display()
    );

    let scratch_dir = common::TempDir::new("install-smoke-396");
    let scratch = scratch_dir.path();
    let fixture = scratch.join("repo");
    fs::create_dir_all(&fixture).expect("create fixture repo");
    fs::write(fixture.join("main.py"), "print('hi')\n").expect("write fixture source");
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(&fixture)
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&[
        "-c",
        "user.name=smoke",
        "-c",
        "user.email=smoke@example.invalid",
        "commit",
        "-qm",
        "fixture",
    ]);

    // Absolute-path invocation, bin directory NOT on PATH, no Python or
    // PowerShell anywhere on PATH: the clean-package topology from #396.
    let output = Command::new(&binary)
        .args(["doctor", "bootstrap", "--repo-path"])
        .arg(&fixture)
        .args(["--no-require-repowise", "--json"])
        .current_dir(&fixture)
        .env("PATH", git_and_rg_only_path(scratch))
        .env_remove("CODE_INTEL_HOME")
        .output()
        .unwrap_or_else(|error| panic!("launch {}: {error}", binary.display()));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap_or_else(|error| {
        panic!(
            "doctor did not emit JSON ({error}):\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    let missing = report["missing"].as_array().cloned().unwrap_or_default();
    assert!(
        report["ok"] == true && missing.is_empty() && output.status.success(),
        "packaged doctor must be ready with only git + rg (#396); exit {:?}, missing {missing:?}:\n{stdout}",
        output.status.code()
    );
    assert_eq!(
        report["schema"],
        "code-intel-doctor-bootstrap-observation.v2"
    );
    assert_eq!(report["checks"]["sentrux"]["builtin"]["found"], true);
    assert_eq!(
        report["checks"]["sentrux"]["external"]["status"],
        "not_probed"
    );
}

#[test]
#[ignore = "DR-0001 topology gate; CI sets CODE_INTEL_SMOKE_* after packaged install"]
fn packaged_sentrux_gate_honors_ignore_test_dependencies() {
    let bin = PathBuf::from(
        env::var("CODE_INTEL_SMOKE_BIN")
            .expect("CODE_INTEL_SMOKE_BIN must point at the installed release bin directory"),
    );
    let binary = bin.join(if cfg!(windows) {
        "code-intel.exe"
    } else {
        "code-intel"
    });
    assert!(
        binary.is_file(),
        "installed binary missing: {}",
        binary.display()
    );
    let scratch_dir = common::TempDir::new("install-smoke-394");
    let scratch = scratch_dir.path();
    let repo = scratch.join("repo");
    fs::create_dir_all(repo.join("src")).expect("create src");
    fs::create_dir_all(repo.join("tests")).expect("create tests");
    fs::create_dir_all(repo.join(".sentrux")).expect("create .sentrux");
    fs::write(
        repo.join("src/app.py"),
        "import os\n\ndef run():\n    pass\n",
    )
    .expect("app.py");
    fs::write(
        repo.join("tests/test_app.py"),
        "import app\n\ndef test_run():\n    pass\n",
    )
    .expect("test_app.py");
    let rules = |value: bool| {
        fs::write(
            repo.join(".sentrux/rules.toml"),
            format!("[constraints]\nignore_test_dependencies = {value}\n"),
        )
        .expect("write rules");
    };
    let gate = |operation: &str| -> (bool, serde_json::Value) {
        let output = Command::new(&binary)
            .args(["sentrux", "--operation", operation, "--repo"])
            .arg(&repo)
            .arg("--json")
            .current_dir(&repo)
            .env_remove("CODE_INTEL_HOME")
            .output()
            .unwrap_or_else(|error| panic!("launch {}: {error}", binary.display()));
        let value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "sentrux {operation} did not emit JSON ({error}):\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status.success(), value)
    };
    let rule_names = |result: &serde_json::Value| -> Vec<String> {
        result["blockingViolations"]
            .as_array()
            .map(|violations| {
                violations
                    .iter()
                    .filter_map(|violation| violation["rule"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };

    rules(true);
    assert!(gate("save_baseline").0, "save_baseline failed");
    let saved = fs::read(repo.join(".sentrux/baseline.json")).expect("read baseline");
    fs::write(
        repo.join("tests/test_app.py"),
        "import app\nimport sys\nimport json\nimport re\nimport time\n\ndef test_run():\n    pass\n",
    )
    .expect("add test imports");
    let (success, result) = gate("gate");
    assert!(
        success,
        "test-only imports must pass with the policy on: {result}"
    );
    assert_eq!(result["verdict"], "pass");

    fs::write(
        repo.join("src/app.py"),
        "import os\nimport sys\n\ndef run():\n    pass\n",
    )
    .expect("add production import");
    let (success, result) = gate("gate");
    assert!(!success, "a production import must fail: {result}");
    assert!(rule_names(&result).contains(&"coupling_increased".to_string()));

    rules(false);
    let (success, result) = gate("gate");
    assert!(!success, "a flipped policy must fail closed: {result}");
    assert!(rule_names(&result).contains(&"baseline_engine_mismatch".to_string()));
    assert!(!rule_names(&result).contains(&"coupling_increased".to_string()));
    assert_eq!(
        fs::read(repo.join(".sentrux/baseline.json")).expect("read baseline"),
        saved
    );
}

/// The copy `setup` installs, not the extracted release: it has no release
/// above it, and an agent that was already running never sees the persisted
/// `CODE_INTEL_HOME`. A first run must still work, and must say what to do
/// about the missing structural baseline.
#[test]
#[ignore = "DR-0001 topology gate; CI sets CODE_INTEL_SMOKE_* after packaged install"]
fn installed_copy_completes_a_first_run_without_code_intel_home() {
    let exe = if cfg!(windows) {
        "code-intel.exe"
    } else {
        "code-intel"
    };
    let release_bin = PathBuf::from(
        env::var("CODE_INTEL_SMOKE_BIN")
            .expect("CODE_INTEL_SMOKE_BIN must point at the installed release bin directory"),
    );
    let scratch_dir = common::TempDir::new("install-smoke-mvp");
    let home = scratch_dir.path().join("home");
    let repo = scratch_dir.path().join("repo");
    fs::create_dir_all(&home).expect("create home");
    fs::create_dir_all(repo.join("src")).expect("create repo");
    fs::write(
        repo.join("src/app.js"),
        "const { load } = require('./load');\n\nfunction run() {\n  return load();\n}\n\nmodule.exports = { run };\n",
    )
    .expect("app.js");
    fs::write(
        repo.join("src/load.js"),
        "function load() {\n  return 1;\n}\n\nmodule.exports = { load };\n",
    )
    .expect("load.js");
    let run_in = |repo: &Path, binary: &Path, args: &[&str]| {
        let output = Command::new(binary)
            .args(args)
            .current_dir(repo)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("LOCALAPPDATA", home.join("AppData/Local"))
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("CODE_INTEL_HOME")
            .env_remove("CODE_INTEL_INTEGRATIONS_MANIFEST")
            .output()
            .unwrap_or_else(|error| panic!("launch {}: {error}", binary.display()));
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let run = |binary: &Path, args: &[&str]| run_in(&repo, binary, args);
    let commit_in = |repo: &Path| {
        for args in [
            vec!["init", "-q"],
            vec!["add", "."],
            vec![
                "-c",
                "user.name=smoke",
                "-c",
                "user.email=smoke@example.invalid",
                "commit",
                "-qm",
                "fixture",
            ],
        ] {
            let status = Command::new("git")
                .args(&args)
                .current_dir(repo)
                .status()
                .expect("run git");
            assert!(status.success(), "git {args:?} failed");
        }
    };
    commit_in(&repo);

    let (code, stdout, stderr) = run(
        &release_bin.join(exe),
        &[
            "setup",
            "--no-modify-path",
            "--no-skills",
            "--no-mcp",
            "--skip-doctor",
            "--json",
        ],
    );
    assert_eq!(code, Some(0), "setup:\n{stdout}\n{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("setup JSON");
    let installed = PathBuf::from(report["paths"]["bin"].as_str().unwrap()).join(exe);

    let (code, stdout, stderr) = run(&installed, &["."]);
    assert_eq!(code, Some(20), "first run:\n{stdout}\n{stderr}");
    assert!(stdout.contains("[UNKNOWN]"), "{stdout}");
    assert!(stdout.contains("--operation save_baseline"), "{stdout}");

    let (code, stdout, stderr) = run(
        &installed,
        &["sentrux", "--operation", "save_baseline", "--repo", "."],
    );
    assert_eq!(code, Some(0), "save_baseline:\n{stdout}\n{stderr}");
    commit_in(&repo);
    let (code, stdout, stderr) = run(&installed, &["."]);
    assert_eq!(code, Some(0), "second run:\n{stdout}\n{stderr}");
    assert!(stdout.contains("[PASS]"), "{stdout}");

    // Other repositories' history must not hold up the handshake (#575). Real
    // clients keep stdin open and give up after about 30 seconds.
    for other in 0..8 {
        let other = scratch_dir.path().join(format!("other-{other}"));
        copy_tree(&repo.join("src"), &other.join("src"));
        copy_tree(&repo.join(".sentrux"), &other.join(".sentrux"));
        // Its own content gives it its own lineage, so it is a repository of
        // its own to the startup lookup, not a clone of the first.
        fs::write(other.join("NAME"), other.display().to_string()).expect("name repository");
        commit_in(&other);
        let (code, stdout, stderr) = run_in(&other, &installed, &["."]);
        assert_eq!(code, Some(0), "other repository:\n{stdout}\n{stderr}");
    }
    // Trailing bytes stand in for an older version. Only Windows locks a
    // running program, and only Windows still runs a binary changed this way.
    if cfg!(windows) {
        let mut older = fs::read(&installed).expect("read installed binary");
        older.extend(b"older version");
        fs::write(&installed, older).expect("age the installed binary");
    }
    let started = std::time::Instant::now();
    let mut server = Command::new(&installed)
        .args(["serve", "--mcp"])
        .current_dir(&repo)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env_remove("XDG_DATA_HOME")
        .env_remove("CODE_INTEL_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the installed MCP server");
    let mut stdin = server.stdin.take().unwrap();
    let mut answers = BufReader::new(server.stdout.take().unwrap()).lines();
    let mut ask = |request: &str| {
        writeln!(stdin, "{request}").expect("write request");
        answers.next().expect("an answer").expect("read answer")
    };
    let hello = ask(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
    assert!(
        hello.contains("verified") || hello.contains("pending"),
        "{hello}"
    );
    let waited = started.elapsed();
    assert!(waited.as_secs() < 20, "initialize took {waited:?}");
    let found = ask(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_code_context","arguments":{"query":"load"}}}"#,
    );
    assert!(found.contains("src/load.js"), "{found}");
    println!(
        "initialize {waited:?}, get_code_context {:?}",
        started.elapsed()
    );

    let (code, stdout, stderr) = run(
        &release_bin.join(exe),
        &[
            "setup",
            "--no-modify-path",
            "--no-skills",
            "--no-mcp",
            "--skip-doctor",
        ],
    );
    assert_eq!(code, Some(0), "upgrade while in use:\n{stdout}\n{stderr}");
    assert!(
        fs::read(&installed).unwrap() == fs::read(release_bin.join(exe)).unwrap(),
        "the running binary was not replaced"
    );
    drop(stdin);
    server.wait().expect("server exits with its client");
}
