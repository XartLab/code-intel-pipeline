//! CI gate checks (`code-intel ci <check>`), ported from `.github/scripts/ci.py`
//! (DR-0019, #541). Each check is one workflow step's logic.
//!
//! Exit codes: 0 = pass, 1 = the check failed, 64 = usage error, 74 = I/O failure.
//! A failure also prints a `::error` workflow command so the checks API can read it.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

#[path = "content_contract/sha256.rs"]
mod content_sha256;

use content_sha256::sha256_hex;

const EXIT_FAILED: i32 = 1;
const EXIT_USAGE: i32 = 64;
const EXIT_IO: i32 = 74;

/// `(prefix, allowed byte class, minimum run length after the prefix)`.
/// Mirrors the four regular expressions the Python gate used.
const SECRET_PATTERNS: [(&str, &str, Class, usize); 4] = [
    ("sk-[A-Za-z0-9_-]{20,}", "sk-", Class::WordDash, 20),
    ("ghp_[A-Za-z0-9_]{20,}", "ghp_", Class::Word, 20),
    (
        "github_pat_[A-Za-z0-9_]{20,}",
        "github_pat_",
        Class::Word,
        20,
    ),
    ("AKIA[0-9A-Z]{16}", "AKIA", Class::UpperDigit, 16),
];

#[derive(Clone, Copy)]
enum Class {
    Word,
    WordDash,
    UpperDigit,
}

impl Class {
    fn accepts(self, byte: u8) -> bool {
        match self {
            Class::Word => byte.is_ascii_alphanumeric() || byte == b'_',
            Class::WordDash => byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-',
            Class::UpperDigit => byte.is_ascii_uppercase() || byte.is_ascii_digit(),
        }
    }
}

/// An error that carries the exit code it should end the process with.
struct Failure {
    code: i32,
    message: String,
}

impl Failure {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_FAILED,
            message: message.into(),
        }
    }
    fn usage(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_USAGE,
            message: message.into(),
        }
    }
    fn io(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_IO,
            message: message.into(),
        }
    }
}

fn finish(result: Result<(), Failure>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(failure) => {
            let encoded = failure
                .message
                .replace('%', "%25")
                .replace('\r', "")
                .replace('\n', "%0A");
            println!("::error title=code-intel ci::{encoded}");
            eprintln!("error: {}", failure.message);
            failure.code
        }
    }
}

/// Value of `--name <value>`; `Ok(None)` when the flag is absent.
fn flag_value<'a>(raw: &'a [String], name: &str) -> Result<Option<&'a str>, Failure> {
    let mut found = None;
    let mut index = 0;
    while index < raw.len() {
        if raw[index] == name {
            let value = raw
                .get(index + 1)
                .filter(|value| !value.starts_with("--"))
                .ok_or_else(|| Failure::usage(format!("{name} needs a value")))?;
            if found.replace(value.as_str()).is_some() {
                return Err(Failure::usage(format!("{name} given twice")));
            }
            index += 2;
        } else {
            index += 1;
        }
    }
    Ok(found)
}

fn reject_unknown(raw: &[String], known: &[&str]) -> Result<(), Failure> {
    let mut index = 0;
    while index < raw.len() {
        if !known.contains(&raw[index].as_str()) {
            return Err(Failure::usage(format!("unknown argument: {}", raw[index])));
        }
        index += 2;
    }
    Ok(())
}

fn repo_root(raw: &[String]) -> Result<PathBuf, Failure> {
    match flag_value(raw, "--repo")? {
        Some(path) => Ok(PathBuf::from(path)),
        None => std::env::current_dir()
            .map_err(|error| Failure::io(format!("resolve current directory: {error}"))),
    }
}

// ---------------------------------------------------------------- secret-guard

/// True when `text` holds `prefix` followed by at least `min` bytes of `class`.
fn has_run(text: &[u8], prefix: &str, class: Class, min: usize) -> bool {
    let prefix = prefix.as_bytes();
    let mut start = 0;
    while start + prefix.len() <= text.len() {
        if &text[start..start + prefix.len()] == prefix {
            let run = text[start + prefix.len()..]
                .iter()
                .take_while(|byte| class.accepts(**byte))
                .count();
            if run >= min {
                return true;
            }
        }
        start += 1;
    }
    false
}

fn skipped_path(name: &str) -> bool {
    name.starts_with("target/")
        || name.starts_with("artifacts/")
        || name.starts_with("cache/")
        || [".png", ".jpg", ".jpeg", ".gif", ".zip", ".exe"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

fn tracked_files(repo: &Path) -> Result<Vec<String>, Failure> {
    let output = Command::new("git")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .arg("-C")
        .arg(repo)
        .args(["ls-files", "-z"])
        .output()
        .map_err(|error| Failure::io(format!("run git ls-files: {error}")))?;
    if !output.status.success() {
        return Err(Failure::io(format!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect())
}

/// Scans tracked files and returns `(file count, hits)`.
fn scan_secrets(repo: &Path) -> Result<(usize, Vec<String>), Failure> {
    let files = tracked_files(repo)?;
    let mut hits = Vec::new();
    for name in &files {
        if skipped_path(name) {
            continue;
        }
        let Ok(bytes) = fs::read(repo.join(name)) else {
            continue;
        };
        for (label, prefix, class, min) in SECRET_PATTERNS {
            if has_run(&bytes, prefix, class, min) {
                hits.push(format!("{name} matches {label}"));
            }
        }
    }
    Ok((files.len(), hits))
}

pub(crate) fn run_secret_guard(raw: &[String]) -> i32 {
    finish((|| -> Result<(), Failure> {
        reject_unknown(raw, &["--repo"])?;
        let (count, hits) = scan_secrets(&repo_root(raw)?)?;
        if !hits.is_empty() {
            println!("{}", hits.join("\n"));
            return Err(Failure::failed("secret-like patterns found"));
        }
        println!("no secret-like patterns in {count} tracked files");
        Ok(())
    })())
}

// ----------------------------------------------------------------- release-tag

/// `v<major>.<minor>.<patch>[-<prerelease>]`; returns the part after `v`.
fn tag_version(tag: &str) -> Option<&str> {
    let version = tag.strip_prefix('v')?;
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let numbers: Vec<&str> = core.split('.').collect();
    let numeric = |part: &&str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if numbers.len() != 3 || !numbers.iter().all(numeric) {
        return None;
    }
    if let Some(pre) = pre {
        if pre.is_empty()
            || !pre
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return None;
        }
    }
    Some(version)
}

/// `-beta.N` or `-rc.N` at the end of the tag.
fn is_prerelease_tag(tag: &str) -> bool {
    let Some((head, number)) = tag.rsplit_once('.') else {
        return false;
    };
    !number.is_empty()
        && number.bytes().all(|byte| byte.is_ascii_digit())
        && (head.ends_with("-beta") || head.ends_with("-rc"))
}

/// First `version = "..."` line at the start of a line, like the Python gate.
fn cargo_version(cargo: &str) -> Option<&str> {
    cargo.lines().find_map(|line| {
        let rest = line
            .strip_prefix("version")?
            .trim_start()
            .strip_prefix('=')?;
        let rest = rest.trim_start().strip_prefix('"')?;
        rest.split_once('"').map(|(version, _)| version)
    })
}

fn git_step(repo: &Path, args: &[&str], what: &str) -> Result<(), Failure> {
    println!("+ git {}", args.join(" "));
    let status = Command::new("git")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .arg("-C")
        .arg(repo)
        .args(args)
        .status()
        .map_err(|error| Failure::io(format!("{what}: {error}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(Failure::failed(format!(
            "{what} failed with exit code {}",
            status
                .code()
                .map_or("signal".to_string(), |code| code.to_string())
        )))
    }
}

pub(crate) fn run_release_tag(raw: &[String]) -> i32 {
    finish((|| -> Result<(), Failure> {
        reject_unknown(raw, &["--tag", "--repo"])?;
        let tag = flag_value(raw, "--tag")?.ok_or_else(|| Failure::usage("--tag is required"))?;
        let repo = repo_root(raw)?;
        let version = tag_version(tag)
            .ok_or_else(|| Failure::failed(format!("unsupported release tag: {tag}")))?;
        let manifest = repo.join("crates/code-intel-cli/Cargo.toml");
        let cargo = fs::read_to_string(&manifest)
            .map_err(|error| Failure::io(format!("read {}: {error}", manifest.display())))?;
        let declared = cargo_version(&cargo);
        if declared != Some(version) {
            return Err(Failure::failed(format!(
                "release tag {tag} does not match Cargo package version {}",
                declared.unwrap_or("none")
            )));
        }
        if is_prerelease_tag(tag) {
            println!("pre-release tag {tag}: signed-tag gate skipped");
            return Ok(());
        }
        git_step(
            &repo,
            &[
                "config",
                "gpg.ssh.allowedSignersFile",
                ".github/allowed_signers",
            ],
            "git config",
        )?;
        git_step(
            &repo,
            &["verify-tag", tag],
            &format!("signature verification of {tag} (see docs/RELEASE_SIGNING.md)"),
        )
    })())
}

// ------------------------------------------------------------ verify-inventory

/// Exactly one zip, checksum sidecar and manifest per platform, with real digests.
fn verify_inventory(dir: &Path, tag: &str, commit: Option<&str>) -> Result<Vec<String>, Failure> {
    let read_dir = fs::read_dir(dir)
        .map_err(|error| Failure::io(format!("read {}: {error}", dir.display())))?;
    let mut names = Vec::new();
    let mut flat = true;
    for entry in read_dir {
        let entry =
            entry.map_err(|error| Failure::io(format!("read {}: {error}", dir.display())))?;
        flat &= entry
            .file_type()
            .map(|kind| !kind.is_dir())
            .unwrap_or(false);
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    if names.len() != 9 || !flat {
        return Err(Failure::failed(format!(
            "release inventory must be nine flat files, found {names:?}"
        )));
    }
    let mut verified = Vec::new();
    for target in ["windows", "macos", "linux"] {
        let zip_name = format!("code-intel-pipeline-{tag}-{target}.zip");
        let zip_path = dir.join(&zip_name);
        let sidecar = dir.join(format!("{zip_name}.sha256"));
        let manifest_path = dir.join(format!("{zip_name}.release-manifest.json"));
        for path in [&zip_path, &sidecar, &manifest_path] {
            if !path.is_file() {
                return Err(Failure::failed(format!(
                    "release asset is missing: {}",
                    path.display()
                )));
            }
        }
        let bytes = fs::read(&zip_path)
            .map_err(|error| Failure::io(format!("read {}: {error}", zip_path.display())))?;
        let digest = sha256_hex(&bytes);
        let expected = format!("{digest} *{zip_name}");
        let recorded = fs::read_to_string(&sidecar)
            .map_err(|error| Failure::io(format!("read {}: {error}", sidecar.display())))?;
        if recorded.trim() != expected {
            return Err(Failure::failed(format!(
                "checksum sidecar mismatch for {}: expected '{expected}'",
                zip_path.display()
            )));
        }
        let manifest: Value =
            serde_json::from_str(&fs::read_to_string(&manifest_path).map_err(|error| {
                Failure::io(format!("read {}: {error}", manifest_path.display()))
            })?)
            .map_err(|error| {
                Failure::failed(format!("{} is not JSON: {error}", manifest_path.display()))
            })?;
        let text = |key: &str| manifest.get(key).and_then(Value::as_str);
        let identity_ok = text("schema") == Some("code-intel-release-manifest.v1")
            && text("tag") == Some(tag)
            && text("zipSha256") == Some(digest.as_str())
            && commit.map_or(true, |commit| text("commit") == Some(commit));
        if !identity_ok {
            return Err(Failure::failed(format!(
                "release manifest identity/digest mismatch for {}",
                zip_path.display()
            )));
        }
        verified.push(format!("verified {zip_name} sha256={digest}"));
    }
    Ok(verified)
}

pub(crate) fn run_verify_inventory(raw: &[String]) -> i32 {
    finish((|| -> Result<(), Failure> {
        reject_unknown(raw, &["--dir", "--tag", "--commit"])?;
        let tag = flag_value(raw, "--tag")?.ok_or_else(|| Failure::usage("--tag is required"))?;
        let dir = flag_value(raw, "--dir")?.unwrap_or("dist");
        let commit = flag_value(raw, "--commit")?;
        for line in verify_inventory(Path::new(dir), tag, commit)? {
            println!("{line}");
        }
        Ok(())
    })())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(length: usize) -> String {
        "a1_".chars().cycle().take(length).collect()
    }

    #[test]
    fn secret_runs_need_the_minimum_length() {
        let key = |prefix: &str, length: usize| format!("x {prefix}{}", word(length));
        assert!(has_run(
            key("sk-", 20).as_bytes(),
            "sk-",
            Class::WordDash,
            20
        ));
        assert!(!has_run(
            key("sk-", 19).as_bytes(),
            "sk-",
            Class::WordDash,
            20
        ));
        assert!(has_run(key("ghp_", 20).as_bytes(), "ghp_", Class::Word, 20));
        let upper = format!("AKIA{}", "A".repeat(16));
        let lower = format!("AKIA{}", "a".repeat(16));
        assert!(has_run(upper.as_bytes(), "AKIA", Class::UpperDigit, 16));
        assert!(!has_run(lower.as_bytes(), "AKIA", Class::UpperDigit, 16));
    }

    #[test]
    fn dash_counts_only_for_the_sk_class() {
        let dashed = format!("sk-{}", "a-".repeat(10));
        assert!(has_run(dashed.as_bytes(), "sk-", Class::WordDash, 20));
        let dashed = format!("ghp_{}", "a-".repeat(10));
        assert!(!has_run(dashed.as_bytes(), "ghp_", Class::Word, 20));
    }

    #[test]
    fn generated_and_binary_paths_are_skipped() {
        for name in [
            "target/x",
            "artifacts/y",
            "cache/z",
            "a/b.png",
            "c.exe",
            "d.zip",
        ] {
            assert!(skipped_path(name), "{name}");
        }
        for name in ["src/target/x", "README.md", "x.PNG"] {
            assert!(!skipped_path(name), "{name}");
        }
    }

    #[test]
    fn release_tags_follow_the_cargo_version_shape() {
        assert_eq!(tag_version("v1.2.3"), Some("1.2.3"));
        assert_eq!(tag_version("v0.7.2-beta.7"), Some("0.7.2-beta.7"));
        for bad in [
            "1.2.3",
            "v1.2",
            "v1.2.x",
            "v1.2.3-",
            "v1.2.3-be ta",
            "v1.2.3.4",
        ] {
            assert_eq!(tag_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_beta_and_rc_tags_skip_the_signature_gate() {
        assert!(is_prerelease_tag("v0.7.2-beta.7"));
        assert!(is_prerelease_tag("v1.0.0-rc.1"));
        assert!(!is_prerelease_tag("v1.0.0"));
        assert!(!is_prerelease_tag("v1.0.0-alpha.1"));
        assert!(!is_prerelease_tag("v1.0.0-beta"));
        assert!(!is_prerelease_tag("v1.0.0-beta.x"));
    }

    #[test]
    fn cargo_version_reads_the_first_version_line() {
        let cargo = "[package]\nname = \"x\"\nversion = \"0.7.2-beta.7\"\n[dependencies]\nversion = \"9\"\n";
        assert_eq!(cargo_version(cargo), Some("0.7.2-beta.7"));
        assert_eq!(cargo_version("[package]\nname = \"x\"\n"), None);
    }

    #[test]
    fn flags_reject_missing_duplicate_and_unknown_values() {
        let args = |items: &[&str]| {
            items
                .iter()
                .map(|item| item.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            flag_value(&args(&["--tag", "v1"]), "--tag").ok().flatten(),
            Some("v1")
        );
        assert!(flag_value(&args(&["--tag"]), "--tag").is_err());
        assert!(flag_value(&args(&["--tag", "--dir"]), "--tag").is_err());
        assert!(flag_value(&args(&["--tag", "a", "--tag", "b"]), "--tag").is_err());
        assert!(reject_unknown(&args(&["--bogus", "x"]), &["--tag"]).is_err());
    }
}
