mod common;

use common::TempDir;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

fn manifest_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("orchestration")
        .join("integrations.json")
}

fn declaration(id: &str) -> Value {
    let registry: Value =
        serde_json::from_slice(&fs::read(manifest_path()).expect("read registry"))
            .expect("parse registry");
    registry["integrations"]
        .as_array()
        .expect("integrations")
        .iter()
        .find_map(|integration| {
            (integration
                .pointer("/capabilityDeclaration/id")
                .and_then(Value::as_str)
                == Some(id))
            .then(|| integration["capabilityDeclaration"].clone())
        })
        .expect("registered declaration")
}

fn snapshot(repo: &Path) -> Value {
    let output = common::cli()
        .args(["snapshot", "identity", "--repo"])
        .arg(repo)
        .args(["--working-tree-policy", "explicit_overlay", "--scope", "."])
        .output()
        .expect("snapshot identity");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice::<Value>(&output.stdout).expect("snapshot JSON")["snapshot"].clone()
}

fn request(capability: &str, snapshot: &Value, options: Value, inputs: Value) -> Value {
    let declaration = declaration(capability);
    json!({
        "schema":"code-intel-capability-request.v1",
        "capability":capability,
        "contractVersion":1,
        "implementation":declaration["implementation"],
        "snapshot":snapshot,
        "options":options,
        "inputs":inputs,
        "effectPolicy":{"allowedEffects":declaration["allowedEffects"]}
    })
}

fn exec(
    request: &Value,
    capability: &str,
    request_path: &Path,
    out: &Path,
    artifact_root: Option<&Path>,
) -> std::process::Output {
    fs::write(request_path, serde_json::to_vec(request).unwrap()).expect("write request");
    let mut command = common::cli();
    command
        .args(["capability", "exec", capability, "--request"])
        .arg(request_path)
        .arg("--out")
        .arg(out)
        .arg("--manifest")
        .arg(manifest_path());
    if let Some(root) = artifact_root {
        command.arg("--artifact-root").arg(root);
    }
    command.output().expect("capability exec")
}

#[test]
fn doctor_cli_emits_one_envelope_and_snapshot_bound_redacted_observation() {
    let root_dir = TempDir::new("doctor_envelope");
    let root = root_dir.path();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("README.md"), "fixture\n").unwrap();
    let snapshot = snapshot(&repo);

    let snapshot_out = root.join("snapshot");
    let snapshot_result = exec(
        &request(
            "repo.snapshot",
            &snapshot,
            json!({"repoPath":repo}),
            json!([]),
        ),
        "repo.snapshot",
        &root.join("snapshot-request.json"),
        &snapshot_out,
        None,
    );
    assert_eq!(snapshot_result.status.code(), Some(0));
    let snapshot_envelope: Value = serde_json::from_slice(&snapshot_result.stdout).unwrap();
    let mut input = snapshot_envelope["artifacts"][0].clone();
    input["path"] = json!("snapshot/snapshot.json");

    let doctor_out = root.join("doctor");
    let doctor_result = exec(
        &request(
            "doctor",
            &snapshot,
            json!({"repoPath":repo,"requireRepowise":false}),
            json!([input]),
        ),
        "doctor",
        &root.join("doctor-request.json"),
        &doctor_out,
        Some(&root),
    );
    assert_eq!(
        doctor_result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&doctor_result.stdout)
    );
    let text = String::from_utf8(doctor_result.stdout).unwrap();
    let mut stream = serde_json::Deserializer::from_str(&text).into_iter::<Value>();
    let envelope = stream.next().unwrap().unwrap();
    assert!(
        stream.next().is_none(),
        "stdout must contain exactly one JSON result"
    );
    assert_eq!(envelope["capability"], "doctor");
    assert_eq!(envelope["status"], "completed");
    assert_eq!(envelope["schema"], "code-intel-capability-result.v1");
    assert_eq!(envelope["verdict"], "pass");
    assert_eq!(envelope["domainVerdict"], "pass");
    assert_eq!(
        envelope["artifacts"][0]["artifactSchema"],
        "code-intel-doctor-observation.v2"
    );
    assert_eq!(envelope["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(
        envelope["artifacts"][0]["consumedSnapshotIdentity"],
        snapshot["identity"]
    );
    let observation_text = fs::read_to_string(doctor_out.join("doctor-observation.json")).unwrap();
    let observation: Value = serde_json::from_str(&observation_text).unwrap();
    assert_eq!(observation["schema"], "code-intel-doctor-observation.v2");
    assert_eq!(
        observation["bootstrap"]["schema"],
        "code-intel-doctor-bootstrap-observation.v2"
    );
    assert_eq!(observation["engineeringFacts"], json!([]));
    assert!(!observation_text.to_ascii_lowercase().contains("password="));
}

#[test]
fn doctor_cli_fails_closed_without_verified_snapshot_input() {
    let root_dir = TempDir::new("doctor_envelope");
    let root = root_dir.path();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let snapshot = snapshot(&repo);
    let out = root.join("doctor");
    let output = exec(
        &request("doctor", &snapshot, json!({"repoPath":repo}), json!([])),
        "doctor",
        &root.join("request.json"),
        &out,
        None,
    );
    assert_eq!(output.status.code(), Some(65));
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["status"], "failed");
    assert_eq!(envelope["verdict"], "unknown");
    assert!(envelope["artifacts"].as_array().unwrap().is_empty());
    assert!(!out.exists());
}

#[test]
fn doctor_readiness_failures_preserve_independent_snapshot_bound_observations() {
    let scratch = TempDir::new("doctor-domain-failures");
    let root = scratch.path();
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    fs::write(repo.join("README.md"), "fixture\n").unwrap();
    let snapshot = snapshot(&repo);
    let input = snapshot_artifact(root, &repo, &snapshot);

    let invalid_config = root.join("invalid-config.json");
    fs::write(&invalid_config, "{").unwrap();
    let mut drift: Value = serde_json::from_slice(&fs::read(manifest_path()).unwrap()).unwrap();
    let doctor = drift["integrations"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry.pointer("/capabilityDeclaration/id") == Some(&json!("doctor")))
        .unwrap();
    doctor["capabilityDeclaration"]["implementation"]["adapter"] = json!("doctor.envelope.drifted");
    let drift_path = root.join("integrations-drift.json");
    fs::write(&drift_path, serde_json::to_vec(&drift).unwrap()).unwrap();

    for (option, path, bootstrap_ready, manifest_ready, cause) in [
        (
            "configPath",
            invalid_config,
            false,
            true,
            "bootstrap readiness failed",
        ),
        (
            "manifestPath",
            drift_path,
            true,
            false,
            "manifest reconciliation failed",
        ),
    ] {
        let mut options = json!({"repoPath":repo,"requireRepowise":false});
        options[option] = json!(path);
        let out = root.join(option);
        let result = exec(
            &request("doctor", &snapshot, options, json!([input])),
            "doctor",
            &root.join("doctor-request.json"),
            &out,
            Some(root),
        );
        assert_eq!(
            result.status.code(),
            Some(10),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        assert!(result.stderr.is_empty());
        let envelope: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(envelope["status"], "completed");
        assert_eq!(envelope["verdict"], "fail");
        assert_eq!(envelope["exitCode"], 10);
        assert_eq!(envelope["domainVerdict"], "fail");
        assert_eq!(envelope["artifacts"].as_array().unwrap().len(), 1);
        let diagnostic = envelope["diagnostics"].to_string();
        assert!(diagnostic.contains(cause), "{diagnostic}");
        assert_eq!(
            diagnostic.contains("bootstrap readiness failed"),
            !bootstrap_ready
        );
        assert_eq!(
            diagnostic.contains("manifest reconciliation failed"),
            !manifest_ready
        );
        let artifact = &envelope["artifacts"][0];
        assert_eq!(
            artifact["artifactSchema"],
            "code-intel-doctor-observation.v2"
        );
        assert_eq!(artifact["consumedSnapshotIdentity"], snapshot["identity"]);
        let observation_text = fs::read_to_string(out.join("doctor-observation.json")).unwrap();
        let observation: Value = serde_json::from_str(&observation_text).unwrap();
        assert_eq!(observation["snapshotIdentity"], snapshot["identity"]);
        assert_eq!(
            observation["diagnostics"],
            json!({"bootstrapReady": bootstrap_ready, "manifestReady": manifest_ready})
        );
        assert_eq!(observation["manifest"]["reconciled"], manifest_ready);
        assert_eq!(
            observation["manifest"]["findingCount"].as_u64().unwrap() > 0,
            !manifest_ready
        );
        assert_eq!(observation["engineeringFacts"], json!([]));
        assert!(!observation_text.contains(root.to_string_lossy().as_ref()));
        let mut verified_ref = artifact.clone();
        verified_ref["path"] = json!(format!("{option}/doctor-observation.json"));
        let accepted = exec(
            &request(
                "inventory.rg",
                &snapshot,
                json!({"repoPath":repo}),
                json!([verified_ref]),
            ),
            "inventory.rg",
            &root.join("verify-request.json"),
            &root.join(format!("verify-{option}")),
            Some(root),
        );
        assert_eq!(
            accepted.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&accepted.stdout)
        );
    }
}

fn snapshot_artifact(root: &Path, repo: &Path, snapshot: &Value) -> Value {
    let result = exec(
        &request(
            "repo.snapshot",
            snapshot,
            json!({"repoPath":repo}),
            json!([]),
        ),
        "repo.snapshot",
        &root.join("snapshot-request.json"),
        &root.join("snapshot"),
        None,
    );
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    let mut artifact =
        serde_json::from_slice::<Value>(&result.stdout).unwrap()["artifacts"][0].clone();
    artifact["path"] = json!("snapshot/snapshot.json");
    artifact
}

#[test]
fn a01_never_starts_ambient_or_prefixed_sentrux() {
    let scratch = TempDir::new("doctor-sentrux-launch");
    let root = scratch.path();
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    fs::write(repo.join("README.md"), "fixture\n").unwrap();
    let snapshot = snapshot(&repo);
    let input = snapshot_artifact(root, &repo, &snapshot);
    for (name, healthy) in [
        ("absent", None),
        ("healthy", Some(true)),
        ("broken", Some(false)),
    ] {
        for prefix in [false, true] {
            let case = root.join(format!("{name}-{prefix}"));
            let bin = case.join("bin");
            let explicit = case.join("prefix");
            fs::create_dir_all(&bin).unwrap();
            fs::create_dir(&explicit).unwrap();
            common::copy_path_tools(&bin, &["git", "rg"]);
            let marker =
                common::sentrux_probe_fixture(if prefix { &explicit } else { &bin }, healthy);
            let mut options = json!({"repoPath":repo,"requireRepowise":false});
            if prefix {
                options["toolPathPrefix"] = json!(explicit);
            }
            let req = case.join("request.json");
            let out = case.join("doctor");
            fs::write(
                &req,
                serde_json::to_vec(&request("doctor", &snapshot, options, json!([input]))).unwrap(),
            )
            .unwrap();
            let result = common::cli_in(root)
                .args(["capability", "exec", "doctor", "--request"])
                .arg(&req)
                .arg("--out")
                .arg(&out)
                .arg("--manifest")
                .arg(manifest_path())
                .arg("--artifact-root")
                .arg(root)
                .env("PATH", &bin)
                .env("SENTRUX_AUTO_PRO", "1")
                .output()
                .unwrap();
            assert!(
                !marker.exists(),
                "A01 started {name} Sentrux (explicit prefix={prefix})"
            );
            assert_eq!(
                result.status.code(),
                Some(0),
                "{name}: {}\n{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            let envelope: Value = serde_json::from_slice(&result.stdout).unwrap();
            assert_eq!(envelope["status"], "completed");
            assert_eq!(envelope["verdict"], "pass");
            assert_eq!(envelope["domainVerdict"], "pass");
            let observation: Value =
                serde_json::from_slice(&fs::read(out.join("doctor-observation.json")).unwrap())
                    .unwrap();
            assert_eq!(
                observation["bootstrap"]["schema"],
                "code-intel-doctor-bootstrap-observation.v2"
            );
            assert_eq!(
                observation["diagnostics"],
                json!({"bootstrapReady": true,"manifestReady": true})
            );
            assert!(observation["tools"]
                .as_array()
                .unwrap()
                .iter()
                .all(|tool| tool["name"] != "sentrux"));
            let sentrux = observation["providers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == "sentrux")
                .unwrap();
            assert_eq!(
                sentrux,
                &json!({"id":"sentrux","presence":"present","readiness":"ready","conformance":"conforming","admissibility":"not_evaluated"})
            );
        }
    }
}
