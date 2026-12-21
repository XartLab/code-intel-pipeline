//! Binary-level coverage for `code-intel ci <check>` (DR-0019, #541): the CI gate
//! checks that replaced `.github/scripts/ci.py`.
mod common;

use common::TempDir;
#[path = "../src/content_contract/sha256.rs"]
mod content_sha256;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use content_sha256::sha256_hex;

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn tracked_repo(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new("ci-checks-repo");
    let repo = dir.path();
    git(repo, &["init", "--quiet"]);
    for (name, body) in files {
        let path = repo.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    git(repo, &["add", "."]);
    dir
}

fn run(dir: &Path, args: &[&str]) -> Output {
    common::cli_in(dir).arg("ci").args(args).output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn secret_guard_passes_a_clean_repository() {
    let repo = tracked_repo(&[
        ("README.md", "nothing here\n"),
        ("src/a.rs", "fn main() {}\n"),
    ]);
    let output = run(repo.path(), &["secret-guard"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(stdout(&output).contains("no secret-like patterns in 2 tracked files"));
}

#[test]
fn secret_guard_names_each_matching_file_and_pattern() {
    let leaked = format!("token = \"ghp_{}\"\n", "a".repeat(24));
    let repo = tracked_repo(&[("config.toml", leaked.as_str()), ("ok.txt", "fine\n")]);
    let output = run(repo.path(), &["secret-guard"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = stdout(&output);
    assert!(
        text.contains("config.toml matches ghp_[A-Za-z0-9_]{20,}"),
        "{text}"
    );
    assert!(!text.contains("ok.txt"), "{text}");
    assert!(
        text.contains("::error title=code-intel ci::secret-like patterns found"),
        "{text}"
    );
}

#[test]
fn secret_guard_ignores_generated_and_binary_paths() {
    let leaked = format!("sk-{}\n", "b".repeat(30));
    let repo = tracked_repo(&[
        ("target/out.txt", leaked.as_str()),
        ("logo.png", leaked.as_str()),
    ]);
    let output = run(repo.path(), &["secret-guard"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
}

#[test]
fn secret_guard_outside_a_repository_is_an_io_failure() {
    let dir = TempDir::new("ci-checks-norepo");
    let output = run(
        dir.path(),
        &["secret-guard", "--repo", dir.path().to_str().unwrap()],
    );
    assert_eq!(output.status.code(), Some(74), "{output:?}");
}

fn cargo_repo(version: &str) -> TempDir {
    let dir = TempDir::new("ci-checks-cargo");
    let manifest = dir.path().join("crates/code-intel-cli/Cargo.toml");
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    fs::write(
        manifest,
        format!("[package]\nname = \"code-intel\"\nversion = \"{version}\"\n"),
    )
    .unwrap();
    dir
}

#[test]
fn release_tag_accepts_a_prerelease_that_matches_cargo() {
    let repo = cargo_repo("1.2.3-beta.4");
    let output = run(repo.path(), &["release-tag", "--tag", "v1.2.3-beta.4"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(stdout(&output).contains("signed-tag gate skipped"));
}

#[test]
fn release_tag_rejects_a_version_mismatch_and_a_malformed_tag() {
    let repo = cargo_repo("1.2.3-beta.4");
    let mismatch = run(repo.path(), &["release-tag", "--tag", "v1.2.4-beta.4"]);
    assert_eq!(mismatch.status.code(), Some(1), "{mismatch:?}");
    assert!(stdout(&mismatch).contains("does not match Cargo package version 1.2.3-beta.4"));
    let malformed = run(repo.path(), &["release-tag", "--tag", "1.2.3"]);
    assert_eq!(malformed.status.code(), Some(1), "{malformed:?}");
    assert!(stdout(&malformed).contains("unsupported release tag: 1.2.3"));
}

#[test]
fn release_tag_requires_the_tag_flag() {
    let repo = cargo_repo("1.2.3");
    let output = run(repo.path(), &["release-tag"]);
    assert_eq!(output.status.code(), Some(64), "{output:?}");
}

const TAG: &str = "v0.0.0-smoketest";
const COMMIT: &str = "0123456789abcdef";

fn write_release(dir: &Path, tamper: Option<&str>) {
    for target in ["windows", "macos", "linux"] {
        let name = format!("code-intel-pipeline-{TAG}-{target}.zip");
        let zip = format!("zip bytes for {target}").into_bytes();
        let digest = sha256_hex(&zip);
        fs::write(dir.join(&name), &zip).unwrap();
        let sidecar_digest = if tamper == Some(target) {
            sha256_hex(b"other")
        } else {
            digest.clone()
        };
        fs::write(
            dir.join(format!("{name}.sha256")),
            format!("{sidecar_digest} *{name}\n"),
        )
        .unwrap();
        let manifest = serde_json::json!({
            "schema": "code-intel-release-manifest.v1",
            "tag": TAG,
            "zipSha256": digest,
            "commit": COMMIT,
        });
        fs::write(
            dir.join(format!("{name}.release-manifest.json")),
            manifest.to_string(),
        )
        .unwrap();
    }
}

#[test]
fn verify_inventory_accepts_a_consistent_release() {
    let dir = TempDir::new("ci-checks-release");
    write_release(dir.path(), None);
    let dist = dir.path().to_str().unwrap();
    let output = run(
        dir.path(),
        &[
            "verify-inventory",
            "--dir",
            dist,
            "--tag",
            TAG,
            "--commit",
            COMMIT,
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let text = stdout(&output);
    for target in ["windows", "macos", "linux"] {
        assert!(
            text.contains(&format!(
                "verified code-intel-pipeline-{TAG}-{target}.zip sha256="
            )),
            "{text}"
        );
    }
}

#[test]
fn verify_inventory_rejects_a_checksum_sidecar_that_does_not_match() {
    let dir = TempDir::new("ci-checks-release-bad");
    write_release(dir.path(), Some("macos"));
    let dist = dir.path().to_str().unwrap();
    let output = run(
        dir.path(),
        &["verify-inventory", "--dir", dist, "--tag", TAG],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(stdout(&output).contains("checksum sidecar mismatch"));
}

#[test]
fn verify_inventory_rejects_a_wrong_commit_and_an_incomplete_directory() {
    let dir = TempDir::new("ci-checks-release-commit");
    write_release(dir.path(), None);
    let dist = dir.path().to_str().unwrap();
    let wrong = run(
        dir.path(),
        &[
            "verify-inventory",
            "--dir",
            dist,
            "--tag",
            TAG,
            "--commit",
            "deadbeef",
        ],
    );
    assert_eq!(wrong.status.code(), Some(1), "{wrong:?}");
    assert!(stdout(&wrong).contains("release manifest identity/digest mismatch"));

    fs::remove_file(
        dir.path()
            .join(format!("code-intel-pipeline-{TAG}-linux.zip")),
    )
    .unwrap();
    let missing = run(
        dir.path(),
        &["verify-inventory", "--dir", dist, "--tag", TAG],
    );
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    assert!(stdout(&missing).contains("nine flat files"));
}
