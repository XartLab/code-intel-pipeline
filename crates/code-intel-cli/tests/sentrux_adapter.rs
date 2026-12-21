mod common;

use common::TempDir;
#[path = "support/sha256.rs"]
mod sha256;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Output;

fn sentrux(repo: &Path, operation: &str) -> Value {
    let output = common::cli()
        .args(["sentrux", operation])
        .arg(repo)
        .arg("--json")
        .output()
        .unwrap();
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "invalid {operation} JSON: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

// The admission claims below come from real public gate/check requests. No
// hand-authored pass verdict or copied implementation algorithm is a fixture.
fn case(root: &Path, quality_decline: bool) -> Value {
    let repo = root.join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::create_dir_all(repo.join(".sentrux")).unwrap();
    fs::write(repo.join("src/a.rs"), "pub fn alpha() {}\n").unwrap();
    fs::write(repo.join("src/b.rs"), "pub fn beta() {}\n").unwrap();
    fs::write(
        repo.join(".sentrux/rules.toml"),
        "[constraints]\nmax_cycles = 0\nno_god_files = false\n",
    )
    .unwrap();
    let saved = common::cli()
        .args(["sentrux", "--operation", "save_baseline", "--repo"])
        .arg(&repo)
        .output()
        .unwrap();
    assert!(
        saved.status.success(),
        "{}",
        String::from_utf8_lossy(&saved.stderr)
    );
    if quality_decline {
        let mut source = String::from("pub fn entry() {}\n");
        for i in 0..600 {
            source.push_str(&format!("// padding {i}\n"));
        }
        fs::write(repo.join("src/a.rs"), source).unwrap();
    }
    let gate = sentrux(&repo, "gate");
    let check = sentrux(&repo, "check");
    let snapshot = common::cli()
        .args(["snapshot", "identity", "--repo"])
        .arg(&repo)
        .args(["--working-tree-policy", "explicit_overlay"])
        .output()
        .unwrap();
    assert!(snapshot.status.success());
    let snapshot: Value = serde_json::from_slice(&snapshot.stdout).unwrap();
    let identity = &snapshot["snapshot"]["identity"];
    let rules = json!([
        {"kind":"sentrux_check","status":"evaluated","verdict":check["verdict"],"failure":{"kind":"none"}},
        {"kind":"sentrux_gate","status":"evaluated","verdict":gate["verdict"],"failure":{"kind":"none"}}
    ]);
    let mut advisories = gate["advisories"].as_array().unwrap().clone();
    for advisory in check["advisories"].as_array().unwrap() {
        if !advisories.contains(advisory) {
            advisories.push(advisory.clone());
        }
    }
    let gate_results = json!([{"kind":"sentrux_gate","admission":gate}, {"kind":"sentrux_check","admission":check}]);
    let effects = json!(["local_write", "process_spawn", "repo_read"]);
    let payload = json!({"schema":"code-intel-evidence-payload.v1","data":{"structuralEvidence":{
        "schema":"code-intel-structural-evidence-payload.v2", "gatePolicy":gate["policy"],
        "gateResults":gate_results, "advisories":advisories, "snapshotIdentity":identity,
        "provider":{"implementationId":"sentrux.command-adapter","rollbackIdentity":"external gate/check"},
        "provenance":{"sourceRevision":gate["current"]["sourceCommit"]},
        "effects":{"declared":effects,"observed":effects,"match":true},
        "completeness":"complete", "rules":rules
    }}});
    let bytes = serde_json::to_vec(&payload).unwrap();
    fs::write(root.join("payload.json"), &bytes).unwrap();
    json!({
        "schema":"code-intel-sentrux-provider-native.v2", "gatePolicy":gate["policy"],
        "gateResults":gate_results, "status":"complete",
        "implementation":{"id":"sentrux.command-adapter","version":"1.0.0","digest":"b".repeat(64)},
        "rollbackIdentity":"external gate/check", "sourceRevision":gate["current"]["sourceCommit"],
        "expectedSnapshotIdentity":identity, "sourceSnapshotIdentity":identity,
        "collectedAt":1940,"observedAt":1950,"declaredEffects":effects,"observedEffects":effects,
        "authoritativeRules":rules,"nativeFailure":{"kind":"none"},
        "payload":{"schema":"code-intel-artifact-ref.v1","artifactSchema":"code-intel-evidence-payload.v1","type":"observed.evidence.payload","path":"payload.json","sha256":sha256::sha256_hex(&bytes),"consumedSnapshotIdentity":identity}
    })
}

fn route(root: &Path, native: &Value) -> (i32, Value, String) {
    let request = root.join("native.json");
    fs::write(&request, serde_json::to_vec(native).unwrap()).unwrap();
    let output = common::cli()
        .args(["provider", "sentrux-adapt", "--request"])
        .arg(request)
        .arg("--artifact-root")
        .arg(root)
        .args(["--evaluated-at", "2000", "--max-age-seconds", "100"])
        .output()
        .unwrap();
    (
        output.status.code().unwrap(),
        serde_json::from_slice(&output.stdout).unwrap(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn replace_payload(root: &Path, native: &mut Value, change: impl FnOnce(&mut Value)) {
    let mut payload: Value =
        serde_json::from_slice(&fs::read(root.join("payload.json")).unwrap()).unwrap();
    change(&mut payload);
    let bytes = serde_json::to_vec(&payload).unwrap();
    fs::write(root.join("payload.json"), &bytes).unwrap();
    native["payload"]["sha256"] = json!(sha256::sha256_hex(&bytes));
}

fn capability_request(id: &str, snapshot: &Value, options: Value, inputs: Value) -> Value {
    let registry: Value =
        serde_json::from_str(include_str!("../../../orchestration/integrations.json")).unwrap();
    let declaration = registry["integrations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|integration| &integration["capabilityDeclaration"])
        .find(|declaration| declaration["id"] == id)
        .unwrap();
    json!({
        "schema":"code-intel-capability-request.v1", "capability":id, "contractVersion":1,
        "implementation":declaration["implementation"], "snapshot":snapshot,
        "options":options,"inputs":inputs,
        "effectPolicy":{"allowedEffects":declaration["allowedEffects"]}
    })
}

fn exec_capability(
    root: &Path,
    id: &str,
    request: Value,
    out: &Path,
    ambient: Option<&Path>,
) -> Output {
    let request_path = root.join("capability-request.json");
    fs::write(&request_path, serde_json::to_vec(&request).unwrap()).unwrap();
    let mut command = common::cli();
    command
        .args(["capability", "exec", id, "--request"])
        .arg(request_path)
        .arg("--out")
        .arg(out)
        .arg("--artifact-root")
        .arg(root)
        .arg("--manifest")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../orchestration/integrations.json"));
    if let Some(ambient) = ambient {
        let path = std::env::var_os("PATH").unwrap_or_default();
        command.env(
            "PATH",
            std::env::join_paths(
                std::iter::once(ambient.to_path_buf()).chain(std::env::split_paths(&path)),
            )
            .unwrap(),
        );
    }
    command.output().unwrap()
}

fn external_fixture(bin: &Path, typed: bool) {
    let binary = env!("CARGO_BIN_EXE_code-intel");
    #[cfg(windows)]
    let (name, output) = (
        "sentrux.cmd",
        if typed {
            format!("if \"%~1\"==\"gate\" goto typed\r\nif \"%~1\"==\"check\" goto typed\r\nexit /b 7\r\n:typed\r\n\"{binary}\" sentrux %*\r\nexit /b %errorlevel%\r\n")
        } else {
            "if \"%~1\"==\"gate\" echo Tier: pro\r\nexit /b 0\r\n".to_string()
        },
    );
    #[cfg(windows)]
    let script = format!("@echo off\r\necho %*>>\"%~dp0calls\"\r\n{output}");
    #[cfg(unix)]
    let (name, output) = (
        "sentrux",
        if typed {
            let binary = binary.replace('\'', "'\\''");
            format!("case \"$1\" in\n  gate|check) exec '{binary}' sentrux \"$@\" ;;\n  *) exit 7 ;;\nesac\n")
        } else {
            "[ \"$1\" != gate ] || echo 'Tier: pro'\nexit 0\n".to_string()
        },
    );
    #[cfg(unix)]
    let script = format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"${{0%/*}}/calls\"\n{output}");
    common::write_executable(bin, name, &script);
}

#[test]
fn explicit_a04_requires_typed_commands_from_its_selected_directory() {
    let scratch = TempDir::new("a04-explicit");
    let root = scratch.path();
    let repo = root.join("repo");
    let native = case(root, false);
    let snapshot_output = common::cli()
        .args(["snapshot", "identity", "--repo"])
        .arg(&repo)
        .args(["--working-tree-policy", "explicit_overlay", "--scope", "."])
        .output()
        .unwrap();
    assert!(snapshot_output.status.success());
    let snapshot =
        serde_json::from_slice::<Value>(&snapshot_output.stdout).unwrap()["snapshot"].clone();
    assert_eq!(snapshot["identity"], native["expectedSnapshotIdentity"]);
    let snapshot_output = exec_capability(
        root,
        "repo.snapshot",
        capability_request(
            "repo.snapshot",
            &snapshot,
            json!({"repoPath":repo}),
            json!([]),
        ),
        &root.join("snapshot"),
        None,
    );
    assert_eq!(
        snapshot_output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&snapshot_output.stdout)
    );
    let mut input =
        serde_json::from_slice::<Value>(&snapshot_output.stdout).unwrap()["artifacts"][0].clone();
    input["path"] = json!("snapshot/snapshot.json");

    let typed = root.join("typed");
    let legacy = root.join("legacy");
    let empty = root.join("empty");
    for dir in [&typed, &legacy, &empty] {
        fs::create_dir(dir).unwrap();
    }
    external_fixture(&typed, true);
    external_fixture(&legacy, false);
    let id = "provider.sentrux-adapt";
    let request = |prefix: &Path| {
        capability_request(
            id,
            &snapshot,
            json!({"repoPath": repo, "toolPathPrefix": prefix}),
            json!([input]),
        )
    };
    let missing = exec_capability(
        root,
        id,
        request(&empty),
        &root.join("missing"),
        Some(&typed),
    );
    assert!(!missing.status.success());
    let missing = String::from_utf8(missing.stdout).unwrap();
    assert!(
        missing.contains("Sentrux executable is absent from options.toolPathPrefix"),
        "{missing}"
    );
    assert!(
        !typed.join("calls").exists(),
        "A04 fell back to ambient Sentrux"
    );

    let out = root.join("typed-out");
    let output = exec_capability(root, id, request(&typed), &out, None);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["domainVerdict"], "pass");
    let calls = fs::read_to_string(typed.join("calls")).unwrap();
    for expected in ["gate . --json", "check . --json"] {
        assert!(
            calls.lines().any(|line| line.replace('"', "") == expected),
            "{calls}"
        );
    }
    for artifact in envelope["artifacts"].as_array().unwrap() {
        assert_eq!(artifact["consumedSnapshotIdentity"], snapshot["identity"]);
        let bytes = fs::read(out.join(artifact["path"].as_str().unwrap())).unwrap();
        assert_eq!(artifact["sha256"], sha256::sha256_hex(&bytes));
    }
    let payload: Value =
        serde_json::from_slice(&fs::read(out.join("sentrux-payload.json")).unwrap()).unwrap();
    let evidence = &payload["data"]["structuralEvidence"];
    assert_eq!(evidence["snapshotIdentity"], snapshot["identity"]);
    assert_eq!(
        evidence["provider"]["implementationId"],
        "sentrux.command-adapter"
    );
    assert_eq!(evidence["gatePolicy"], native["gatePolicy"]);
    assert_eq!(evidence["gateResults"], native["gateResults"]);
    let admission: Value =
        serde_json::from_slice(&fs::read(out.join("sentrux-admission.json")).unwrap()).unwrap();
    assert_eq!(admission["domainVerdict"], "observed");

    let out = root.join("legacy-out");
    let output = exec_capability(root, id, request(&legacy), &out, None);
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["domainVerdict"], "unknown", "{envelope}");
    let observation: Value =
        serde_json::from_slice(&fs::read(out.join("sentrux-command-observation.json")).unwrap())
            .unwrap();
    for command in observation["commands"].as_array().unwrap() {
        assert_eq!(command["exitCode"], 0);
        assert!(command["admission"].is_null());
    }
    let admission: Value =
        serde_json::from_slice(&fs::read(out.join("sentrux-admission.json")).unwrap()).unwrap();
    assert_eq!(admission["domainVerdict"], "unknown");
}

#[test]
fn real_quality_only_decline_is_admitted_as_advisory_not_a_hard_violation() {
    let root = TempDir::new("sentrux_adapter");
    let native = case(root.path(), true);
    let (code, result, stderr) = route(root.path(), &native);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(result["admission"]["domainVerdict"], "observed");
    assert_eq!(result["adapter"]["port"]["diagnosisEligible"], true);
    let port = &result["adapter"]["port"];
    assert_eq!(port["advisories"].as_array().unwrap().len(), 1);
    assert_eq!(port["advisories"][0]["rule"], "quality_degraded");
    for entry in port["gateResults"].as_array().unwrap() {
        assert_eq!(entry["admission"]["verdict"], "pass");
        assert_eq!(entry["admission"]["blockingViolations"], json!([]));
        let quality = entry["admission"]["comparisons"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["rule"] == "quality_degraded")
            .unwrap();
        assert!(quality["after"].as_f64().unwrap() < quality["before"].as_f64().unwrap());
        assert_eq!(quality["disposition"], "advisory");
        assert_eq!(quality["verdict"], "fail");
    }
    assert_eq!(result["engineeringFacts"], json!([]));
}

#[test]
fn external_exit_zero_rule_labels_cannot_replace_a_typed_policy_handshake() {
    let root = TempDir::new("sentrux_adapter");
    let mut native = case(root.path(), false);
    for entry in native["gateResults"].as_array_mut().unwrap() {
        entry["admission"] = Value::Null;
    }
    replace_payload(root.path(), &mut native, |payload| {
        payload["data"]["structuralEvidence"]["gateResults"] = json!([
            {"kind":"sentrux_gate","admission":null},{"kind":"sentrux_check","admission":null}
        ]);
        payload["data"]["structuralEvidence"]["completeness"] = json!("partial");
        for rule in payload["data"]["structuralEvidence"]["rules"]
            .as_array_mut()
            .unwrap()
        {
            rule["status"] = json!("not_evaluated");
            rule["verdict"] = json!("unknown");
            rule["failure"] = json!({"kind":"domain_unknown","message":"same-policy typed gate admission is unavailable"});
        }
    });
    let (code, result, stderr) = route(root.path(), &native);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(result["admission"]["domainVerdict"], "unknown");
    assert_eq!(result["adapter"]["port"]["diagnosisEligible"], false);
    assert_eq!(result["adapter"]["port"]["completeness"], "partial");
}

#[test]
fn missing_evaluation_or_crashed_provider_cannot_promote_a_complete_label() {
    for state in ["missing_gate", "not_evaluated", "crashed"] {
        let root = TempDir::new("sentrux_adapter");
        let mut native = case(root.path(), false);
        match state {
            "missing_gate" => native["authoritativeRules"]
                .as_array_mut()
                .unwrap()
                .retain(|rule| rule["kind"] != "sentrux_gate"),
            "not_evaluated" => {
                let rule = &mut native["authoritativeRules"][0];
                rule["status"] = json!("not_evaluated");
                rule["verdict"] = json!("unknown");
                rule["failure"] = json!({"kind":"domain_unknown","message":"provider did not evaluate this command"});
            }
            "crashed" => {
                native["status"] = json!("crashed");
                native["nativeFailure"] =
                    json!({"kind":"provider_unavailable","message":"provider process crashed"});
                native["authoritativeRules"] = json!([]);
                for result in native["gateResults"].as_array_mut().unwrap() {
                    result["admission"] = Value::Null;
                }
            }
            _ => unreachable!(),
        }
        let rules = native["authoritativeRules"].clone();
        let results = native["gateResults"].clone();
        replace_payload(root.path(), &mut native, |payload| {
            let evidence = &mut payload["data"]["structuralEvidence"];
            evidence["completeness"] = json!("partial");
            evidence["rules"] = rules;
            evidence["gateResults"] = results;
        });
        let (code, result, stderr) = route(root.path(), &native);
        assert_eq!(code, 0, "{state}: {stderr}");
        assert_eq!(result["admission"]["domainVerdict"], "unknown", "{state}");
        assert_eq!(
            result["adapter"]["port"]["diagnosisEligible"], false,
            "{state}"
        );
    }
}

#[test]
fn forged_missing_old_or_contradictory_policy_claims_are_rejected_at_public_route() {
    let root = TempDir::new("sentrux_adapter");
    let base = case(root.path(), false);
    let mut cases = Vec::new();
    let mut value = base.clone();
    value["observedEffects"] = json!(["repo_read"]);
    cases.push(value);
    let mut value = base.clone();
    value.as_object_mut().unwrap().remove("gatePolicy");
    cases.push(value);
    let mut value = base.clone();
    value["gatePolicy"]["sha256"] = json!("f".repeat(64));
    cases.push(value);
    let mut value = base.clone();
    value["schema"] = json!("code-intel-sentrux-provider-native.v1");
    cases.push(value);
    let mut value = base.clone();
    value["gateResults"][0]["admission"]["schema"] = json!("code-intel-sentrux-gate-result.v0");
    cases.push(value);
    let mut value = base.clone();
    value["gateResults"][0]["admission"]["measurement"]["evidenceProfile"] = json!("four-factor");
    cases.push(value);
    let mut value = base.clone();
    value["gateResults"][0]["admission"]["comparisons"][0]["verdict"] = json!("fail");
    cases.push(value);
    let mut value = base.clone();
    value["gateResults"][0]["admission"]["current"]["scope"] = json!("src");
    cases.push(value);
    let mut value = base.clone();
    value["gateResults"][0]["admission"]["current"]["sourceCommit"] = json!("foreign-revision");
    cases.push(value);
    let mut value = base.clone();
    value["implementation"]["id"] = json!("forged-provider");
    cases.push(value);
    let mut value = base.clone();
    value["authoritativeRules"][0]["verdict"] = json!("fail");
    cases.push(value);
    let mut value = base.clone();
    value["gateResults"][0]["admission"]["baseline"]["schema"] =
        json!("code-intel-sentrux-baseline.v5");
    cases.push(value);
    let mut value = base.clone();
    value["gateResults"][0]["admission"]["comparisons"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|comparison| comparison["rule"] == "cycles_increased")
        .unwrap()["after"] = json!(0.5);
    cases.push(value);
    let mut value = base.clone();
    value["gateResults"][0]["admission"]["comparisons"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|comparison| comparison["rule"] == "god_files_increased")
        .unwrap()["after"] = json!(["../escaped.rs"]);
    cases.push(value);
    let mut value = base.clone();
    value["gateResults"][0]["admission"]["comparisons"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|comparison| comparison["rule"] == "coupling_increased")
        .unwrap()["disposition"] = json!("advisory");
    cases.push(value);
    let mut value = base.clone();
    let quality = value["gateResults"][0]["admission"]["comparisons"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|comparison| comparison["rule"] == "quality_degraded")
        .unwrap();
    // Equal fractional values keep comparison/aggregate verdicts and empty
    // diagnostics coherent; only the integer measurement profile is forged.
    quality["before"] = json!(7777.5);
    quality["after"] = json!(7777.5);
    cases.push(value);
    for native in cases {
        let (code, result, _) = route(root.path(), &native);
        assert_eq!(code, 65, "{result}");
        assert_eq!(result["status"], "rejected");
        assert!(result["admission"].is_null());
    }
}

#[test]
fn stale_snapshot_and_digest_bound_payload_relabel_cannot_be_admitted() {
    let root = TempDir::new("sentrux_adapter");
    let base = case(root.path(), false);
    let mut native = base.clone();
    native["expectedSnapshotIdentity"] = json!("f".repeat(64));
    let (code, result, stderr) = route(root.path(), &native);
    assert_eq!(code, 65, "{stderr}");
    assert_eq!(result["status"], "rejected");
    assert!(result["admission"].is_null());
    let mut native = base;
    replace_payload(root.path(), &mut native, |payload| {
        payload["data"]["structuralEvidence"]["gatePolicy"]["policyVersion"] = json!(2);
    });
    assert_eq!(route(root.path(), &native).0, 65);
}

#[test]
fn secret_shaped_extra_input_is_rejected_without_echo() {
    let root = TempDir::new("sentrux_adapter");
    let mut native = case(root.path(), false);
    native["apiToken"] = json!("SENTINEL_DO_NOT_ECHO");
    let (code, result, stderr) = route(root.path(), &native);
    assert_eq!(code, 65);
    assert!(!format!("{result}{stderr}").contains("SENTINEL_DO_NOT_ECHO"));
}
