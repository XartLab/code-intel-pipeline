//! Contract tests for `code-intel doctor bootstrap`.
//!
//! What is pinned here is what other components actually read: the
//! observation schema and `observation_only` authority the doctor capability
//! adapter checks, the `missing`/`ok` pair the installer parses, the
//! `checks.repo.*` fields the repo-config contract test asserts on, and the
//! exit code CI gates on.
mod common;

use common::TempDir;

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

fn pipeline_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("pipeline root")
}

fn doctor(args: &[&str]) -> (i32, Value, String) {
    let output = common::cli()
        .args(["doctor", "bootstrap", "--pipeline-root"])
        .arg(pipeline_root())
        .args(args)
        .output()
        .expect("run doctor bootstrap");
    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let value = serde_json::from_str::<Value>(&stdout).unwrap_or(Value::Null);
    (output.status.code().unwrap_or(-1), value, stderr)
}

#[test]
fn emits_one_observation_only_document_the_adapter_contract_accepts() {
    let repo_dir = TempDir::new("ok");
    let repo = repo_dir.path();
    fs::write(repo.join("README.md"), "fixture\n").unwrap();
    let (code, observation, stderr) = doctor(&[
        "--repo-path",
        repo.to_str().unwrap(),
        "--no-require-repowise",
        "--json",
    ]);

    assert!(stderr.is_empty(), "{stderr}");
    assert!(matches!(code, 0 | 1), "unexpected exit code {code}");
    assert_eq!(
        observation["schema"],
        "code-intel-doctor-bootstrap-observation.v1"
    );
    assert_eq!(observation["authority"], "observation_only");
    assert!(observation["ok"].is_boolean());
    assert!(observation["missing"].is_array());
    // The three pointers doctor_adapter reads out of the raw observation.
    assert!(observation.pointer("/checks/tools").unwrap().is_array());
    assert!(observation
        .pointer("/checks/sentrux/builtin/found")
        .unwrap()
        .is_boolean());
    assert!(observation
        .pointer("/checks/graphProvider/binaryFound")
        .unwrap()
        .is_boolean());
    assert_eq!(observation["checks"]["repo"]["exists"], json!(true));
}

#[test]
fn invocation_identity_is_cli_layer_unique_and_echoes_the_nonce() {
    let repo_dir = TempDir::new("identity");
    let repo = repo_dir.path();
    fs::write(repo.join("README.md"), "fixture\n").unwrap();
    let args = [
        "--repo-path",
        repo.to_str().unwrap(),
        "--no-require-repowise",
        "--json",
        "--nonce",
        "night-7",
    ];
    let (first_code, first, first_stderr) = doctor(&args);
    let (_, second, _) = doctor(&args);

    // Doctor's identity rides inside the observation, unlike the verdict
    // commands' stderr echo (#197) — stderr stays clean for envelope readers.
    assert!(first_stderr.is_empty(), "{first_stderr}");
    assert!(
        matches!(first_code, 0 | 1),
        "unexpected exit code {first_code}"
    );
    assert_eq!(first["invocationIdentity"]["nonce"], json!("night-7"));
    let first_id = first["invocationIdentity"]["id"].as_str().expect("id");
    let second_id = second["invocationIdentity"]["id"].as_str().expect("id");
    assert!(!first_id.is_empty());
    // Byte-identical argv, distinct identity: a replayed capture repeats the
    // id, a live rerun cannot.
    assert_ne!(first_id, second_id);
}

#[test]
fn nonce_without_a_value_fails_closed() {
    let (code, _, stderr) = doctor(&["--json", "--nonce"]);
    assert_eq!(code, 65);
    assert!(stderr.contains("--nonce requires a value"), "{stderr}");
}

#[test]
fn exit_code_tracks_ok_so_ci_gates_on_it() {
    let root_dir = TempDir::new("absent");
    let root = root_dir.path();
    let missing_repo = root.join("not-here");
    let (code, observation, _) = doctor(&[
        "--repo-path",
        missing_repo.to_str().unwrap(),
        "--no-require-repowise",
        "--json",
    ]);

    assert_eq!(code, 1);
    assert_eq!(observation["ok"], json!(false));
    assert!(observation["missing"]
        .as_array()
        .unwrap()
        .iter()
        .any(|value| value == "repo path"));
}

#[test]
fn configured_sentrux_path_is_resolved_through_a_reverse_repo_lookup() {
    let root_dir = TempDir::new("scope");
    let root = root_dir.path();
    let repo = root.join("ConfiguredRepo");
    let sentrux = repo.join("backend").join(".sentrux");
    fs::create_dir_all(&sentrux).unwrap();
    fs::write(sentrux.join("rules.toml"), b"").unwrap();
    fs::write(sentrux.join("baseline.json"), b"{}").unwrap();

    let config_path = root.join("pipeline.config.json");
    fs::write(
        &config_path,
        serde_json::to_vec_pretty(&json!({
            "repos": {
                "fixture": {
                    "path": format!("{}{}", repo.display(), std::path::MAIN_SEPARATOR),
                    "sentruxPath": "backend"
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let (_, observation, _) = doctor(&[
        "--config",
        config_path.to_str().unwrap(),
        "--repo-path",
        repo.join(".").to_str().unwrap(),
        "--no-require-repowise",
        "--json",
    ]);

    let expected = repo.join("backend").canonicalize().unwrap();
    let expected = expected
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();
    assert_eq!(
        observation["checks"]["repo"]["sentruxScope"],
        json!(expected)
    );
    assert_eq!(observation["checks"]["repo"]["sentruxRules"], json!(true));
    assert_eq!(
        observation["checks"]["repo"]["sentruxBaseline"],
        json!(true)
    );
}

#[test]
fn unparsable_config_is_a_domain_finding_not_a_crash() {
    let root_dir = TempDir::new("badconfig");
    let root = root_dir.path();
    let config_path = root.join("pipeline.config.json");
    fs::write(&config_path, b"{ not json").unwrap();

    let (code, observation, stderr) = doctor(&[
        "--config",
        config_path.to_str().unwrap(),
        "--repo-path",
        root.to_str().unwrap(),
        "--no-require-repowise",
        "--json",
    ]);

    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(code, 1);
    assert_eq!(observation["checks"]["config"]["found"], json!(true));
    assert_eq!(observation["checks"]["config"]["parsed"], json!(false));
    assert!(observation["missing"]
        .as_array()
        .unwrap()
        .iter()
        .any(|value| value
            .as_str()
            .is_some_and(|text| text.starts_with("pipeline config: invalid JSON"))));
}

/// Regression: an installed `code-intel` sits next to a copy of
/// `orchestration/integrations.json` that the installer places in its bin
/// directory, so deriving the pipeline root from the executable resolved that
/// bin directory and reported `pipeline script` / `pipeline config` missing —
/// which is exactly how CI's Doctor step failed on all four runners. Without
/// `--pipeline-root`, the checkout the caller is standing in must win.
#[test]
fn the_pipeline_root_defaults_to_the_checkout_the_caller_stands_in() {
    let root_dir = TempDir::new("cwd-root");
    let root = root_dir.path();
    let checkout = root.join("checkout");
    let bin = root.join("bin");
    // A decoy manifest beside the "installed" binary location, mirroring what
    // the installer writes.
    for dir in [&checkout, &bin] {
        fs::create_dir_all(dir.join("orchestration")).unwrap();
        fs::write(dir.join("orchestration").join("integrations.json"), b"{}").unwrap();
    }
    fs::write(checkout.join("pipeline.config.json"), b"{}").unwrap();
    fs::create_dir_all(checkout.join("crates")).unwrap();

    // No --pipeline-root, and the working directory is a subdirectory of the
    // checkout so the upward walk is exercised too.
    let nested = checkout.join("crates");
    let output = common::cli()
        .args(["doctor", "bootstrap", "--no-require-repowise", "--json"])
        .current_dir(&nested)
        .output()
        .expect("run doctor bootstrap");
    let observation: Value =
        serde_json::from_slice(&output.stdout).expect("observation is one JSON document");

    assert!(observation["checks"].get("pipelineScript").is_none());
    assert_eq!(observation["checks"]["config"]["found"], json!(true));
    let missing = observation["missing"].as_array().unwrap();
    for absent in ["pipeline script", "pipeline config"] {
        assert!(
            !missing.iter().any(|value| value == absent),
            "{absent} must not be reported when standing in the checkout: {missing:?}"
        );
    }
}

/// A release payload has the compiled `code-intel` binary in `bin/`, not in a
/// source checkout's `target/{release,debug}` directories. Doctor must report
/// that installed binary instead of describing a path every release install
/// necessarily lacks (issue #232).
#[test]
fn release_layout_reports_the_packaged_binary() {
    let release_dir = TempDir::new("release-layout");
    let release = release_dir.path();
    let repo_dir = TempDir::new("release-repo");
    let repo = repo_dir.path();
    let binary = release.join("bin").join("code-intel");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::write(release.join("pipeline.config.json"), b"{}").unwrap();
    fs::write(&binary, b"packaged binary").unwrap();
    let binary_path = binary.to_string_lossy().into_owned();

    let output = common::cli()
        .args(["doctor", "bootstrap", "--pipeline-root"])
        .arg(&release)
        .args([
            "--repo-path",
            repo.to_str().unwrap(),
            "--platform",
            "macos",
            "--no-require-repowise",
            "--json",
        ])
        .output()
        .expect("run doctor bootstrap against release layout");
    let observation: Value =
        serde_json::from_slice(&output.stdout).expect("observation is one JSON document");

    assert_eq!(
        observation["checks"]["graphProvider"]["binaryFound"],
        json!(true),
        "release layout must discover its packaged binary: {observation}"
    );
    assert_eq!(
        observation["checks"]["graphProvider"]["binaryPath"],
        json!(binary_path)
    );
}

/// Regression (F4): `orchestration/integrations.json` ships
/// `edit.ast-grep-plan` with a `runtimeAdapter`, and that adapter resolves
/// `ast-grep` through `tool_path` before shelling out to it. The doctor's
/// probe list was hardcoded without it, so a machine with no ast-grep got
/// `ok: true, missing: []` and only learned the truth at capability-exec
/// time as `Unavailable("start ast-grep: ...")`.
///
/// The manifest read is the point: this asserts the probe list against the
/// capability that actually needs the tool, so retiring `edit.ast-grep-plan`
/// relaxes the test instead of leaving a restated constant behind.
#[test]
fn the_probe_list_covers_the_external_tool_a_shipped_capability_shells_out_to() {
    let manifest: Value = serde_json::from_str(
        &fs::read_to_string(pipeline_root().join("orchestration/integrations.json"))
            .expect("read integrations manifest"),
    )
    .expect("integrations manifest is JSON");
    let ships_ast_grep_plan = manifest["integrations"]
        .as_array()
        .expect("integrations array")
        .iter()
        .any(|entry| entry["id"] == "edit.ast-grep-plan" && entry["runtimeAdapter"].is_string());
    assert!(
        ships_ast_grep_plan,
        "edit.ast-grep-plan is no longer a shipped runtime capability; drop this test rather than weakening it"
    );

    let repo_dir = TempDir::new("ast-grep");
    let repo = repo_dir.path();
    let (_, observation, _) = doctor(&[
        "--repo-path",
        repo.to_str().unwrap(),
        "--no-require-repowise",
        "--json",
    ]);
    let probed = observation["checks"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .find(|tool| tool["name"] == "ast-grep")
        .unwrap_or_else(|| {
            panic!(
                "doctor bootstrap never probes ast-grep: {}",
                observation["checks"]["tools"]
            )
        })
        .clone();
    // Optional, matching the `required: false` that
    // `orchestration/toolchain-versions.v1.json` already declares for it — the
    // fix is that the doctor reports on the tool, not that it starts failing.
    assert_eq!(probed["required"], json!(false));
    assert!(probed["found"].is_boolean());
}

#[test]
fn an_unknown_flag_fails_closed_without_emitting_an_observation() {
    let (code, observation, stderr) = doctor(&["--not-a-flag"]);
    assert_eq!(code, 65);
    assert_eq!(observation, Value::Null);
    assert!(stderr.contains("unknown argument for doctor bootstrap"));
}

#[test]
fn human_output_separates_external_sentrux_probes_from_builtin() {
    let scratch = TempDir::new("doctor-sentrux-human");
    let root = scratch.path();
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(root.join("pipeline.config.json"), "{}").unwrap();

    // Keep only the real required tools and the fixture on the child's PATH.
    let ambient_path = std::env::var_os("PATH").expect("locate git and rg");
    for tool in ["git", "rg"] {
        let name = format!("{tool}{}", std::env::consts::EXE_SUFFIX);
        let source = std::env::split_paths(&ambient_path)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(&name))
            .find(|candidate| candidate.is_file())
            .unwrap_or_else(|| panic!("{name} must be on PATH"));
        #[cfg(unix)]
        std::os::unix::fs::symlink(source, bin.join(&name)).unwrap();
        #[cfg(windows)]
        fs::copy(source, bin.join(&name)).unwrap();
    }
    let path = std::env::join_paths([&bin]).expect("fixture PATH");
    let run = |args: &[&str], require_pro: bool| {
        let mut command = common::cli_in(root);
        command
            .args(["doctor", "bootstrap", "--pipeline-root"])
            .arg(root)
            .args(["--no-require-repowise", "--nonce", "sentrux-fixture"])
            .args(args)
            .env("PATH", &path);
        if require_pro {
            command.env("SENTRUX_AUTO_PRO", "1");
        }
        let output = command.output().expect("run doctor bootstrap");
        (
            output.status.code(),
            String::from_utf8(output.stdout).expect("UTF-8 stdout"),
            String::from_utf8(output.stderr).expect("UTF-8 stderr"),
        )
    };

    let core_help = "Enforce architectural rules (fixture)";
    let core_error = "fixture core probe failed";
    let pro_status = "Tier: pro (fixture)";
    let free_status = "Tier: free (fixture)";
    let absent = "sentrux was not found on PATH";
    for (case, core, pro, core_output, pro_output, require_pro, strict_code) in [
        (
            "bad core", "FAILED", "OK", core_error, pro_status, false, 65,
        ),
        ("bad pro", "OK", "FAILED", core_help, free_status, true, 65),
        ("absent", "MISSING", "MISSING", absent, absent, false, 0),
        ("healthy", "OK", "OK", core_help, free_status, false, 0),
    ] {
        let fixture_present = case != "absent";
        if fixture_present {
            let core_exit = if core == "FAILED" { 7 } else { 0 };
            #[cfg(unix)]
            common::write_executable(
                &bin,
                "sentrux",
                &format!(
                    "#!/bin/sh\nif [ \"$1\" = check ]; then\n  echo '{core_output}' >&2\n  exit {core_exit}\nfi\necho '{pro_output}'\n"
                ),
            );
            #[cfg(windows)]
            common::write_executable(
                &bin,
                "sentrux.cmd",
                &format!(
                    "@echo off\r\nif \"%~1\"==\"check\" goto core\r\necho {pro_output}\r\nexit /b 0\r\n:core\r\n>&2 echo {core_output}\r\nexit /b {core_exit}\r\n"
                ),
            );
        }

        let (code, stdout, stderr) = run(&["--json"], require_pro);
        assert_eq!(code, Some(0), "{case}: {stdout}\n{stderr}");
        assert!(stderr.is_empty(), "{case}: {stderr}");
        let observation: Value = serde_json::from_str(&stdout).expect("one observation document");
        let checks = &observation["checks"];
        let external = checks["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "sentrux")
            .expect("external Sentrux tool observation");
        assert_eq!(external["found"], fixture_present, "{case}: {external}");
        assert_eq!(checks["sentrux"]["builtin"]["found"], true, "{case}");
        for (probe, state, detail) in [("core", core, core_output), ("pro", pro, pro_output)] {
            let observed = &checks["sentrux"][probe];
            assert_eq!(observed["found"], state == "OK", "{case}: {observed}");
            assert_eq!(observed["output"], detail, "{case}: {observed}");
        }
        assert_eq!(observation["ok"], true, "{case}");

        for (args, expected_code) in [
            (&[][..], 0),
            (&["--require-provider-conformance"][..], strict_code),
        ] {
            let (code, stdout, stderr) = run(args, require_pro);
            assert_eq!(code, Some(expected_code), "{case}: {stdout}\n{stderr}");
            if expected_code == 65 {
                assert!(
                    stderr
                        .contains("provider conformance failed: sentrux present but nonconforming"),
                    "{case}: {stderr}"
                );
            } else {
                assert!(stderr.is_empty(), "{case}: {stderr}");
            }
            assert_eq!(
                stdout.lines().next(),
                Some("Code intel doctor: OK"),
                "{case}"
            );
            assert!(
                stdout
                    .lines()
                    .any(|line| line.starts_with("Invocation identity: ")
                        && line.ends_with(" nonce=sentrux-fixture")),
                "{case}: {stdout}"
            );
            for (name, status, detail) in [
                ("sentrux-core", core, core_output),
                ("sentrux-pro", pro, pro_output),
                ("sentrux-builtin", "OK", ""),
            ] {
                let mut lines = stdout
                    .lines()
                    .filter(|line| line.split_whitespace().nth(1) == Some(name));
                let line = lines
                    .next()
                    .unwrap_or_else(|| panic!("{case}: missing {name} status\n{stdout}"));
                assert_eq!(
                    line.split_whitespace().next(),
                    Some(status),
                    "{case}: {line}"
                );
                if !detail.is_empty() {
                    assert!(line.contains(detail), "{case}: {line}");
                }
                assert_eq!(lines.next(), None, "{case}: duplicate {name} status");
            }
        }
        if fixture_present {
            #[cfg(unix)]
            fs::remove_file(bin.join("sentrux")).unwrap();
            #[cfg(windows)]
            fs::remove_file(bin.join("sentrux.cmd")).unwrap();
        }
    }
}
