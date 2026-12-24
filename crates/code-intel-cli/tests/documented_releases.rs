//! Every release the documentation tells a user to install must exist (#566):
//! `v0.7.2-beta.7` was in every install command for months without having been
//! published.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

const REPOSITORY: &str = "XartLab/code-intel-pipeline";
const DOCUMENTS: &[&str] = &[
    "README.md",
    "README.en.md",
    "docs/public-beta.md",
    "docs/configs-release.md",
    "docs/release-provenance-runbook.md",
    "skills/code-intel-pipeline/SKILL.md",
];
/// What precedes a tag in a command or link that downloads it. A version named
/// in prose is history or a floor, not an instruction.
const MARKERS: &[&str] = &[
    "--version ",
    "--tag ",
    "releases/tag/",
    "releases/download/",
    "code-intel-pipeline-",
];

fn documented_tags(text: &str) -> Vec<String> {
    let mut tags = Vec::new();
    for marker in MARKERS {
        for (at, _) in text.match_indices(marker) {
            let rest = &text[at + marker.len()..];
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-')))
                .unwrap_or(rest.len());
            if let Some(tag) = leading_tag(&rest[..end]) {
                tags.push(tag);
            }
        }
    }
    tags
}

/// `v1.2.3`, `v1.2.3-beta.4` or `configs-v1.2.3`, without what follows it in an
/// asset name (`-windows.zip`).
fn leading_tag(word: &str) -> Option<String> {
    let line = if word.starts_with("configs-") {
        "configs-v"
    } else {
        "v"
    };
    let version = word.strip_prefix(line)?;
    let mut parts = version.split('-');
    let core = parts.next()?.trim_end_matches('.');
    let numbers: Vec<_> = core.split('.').collect();
    let numeric = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if numbers.len() != 3 || !numbers.iter().all(|part| numeric(part)) {
        return None;
    }
    let prerelease = parts.next().and_then(|part| {
        let (kind, numbers) = part.split_once('.')?;
        let numbers = numbers
            .split('.')
            .take_while(|number| numeric(number))
            .collect::<Vec<_>>()
            .join(".");
        (matches!(kind, "alpha" | "beta" | "rc") && !numbers.is_empty())
            .then(|| format!("-{kind}.{numbers}"))
    });
    Some(format!("{line}{core}{}", prerelease.unwrap_or_default()))
}

fn all_documented() -> BTreeMap<String, Vec<&'static str>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = BTreeMap::<String, Vec<_>>::new();
    for document in DOCUMENTS {
        let text = fs::read_to_string(root.join(document))
            .unwrap_or_else(|error| panic!("read {document}: {error}"));
        for tag in documented_tags(&text) {
            let documents = found.entry(tag).or_default();
            if !documents.contains(document) {
                documents.push(*document);
            }
        }
    }
    found
}

#[test]
fn tags_are_read_from_commands_and_asset_names_only() {
    assert_eq!(
        documented_tags(
            "needs v9.9.9 or newer\nbootstrap.py --version v0.7.2-beta.8 --channel prerelease\n\
             code-intel-pipeline-v0.7.1-windows.zip code-intel-pipeline-v0.7.0-beta.6.1-linux.zip\n\
             --tag configs-v0.1.0. --version <tag> /releases/tag/v1.0.0"
        ),
        [
            "v0.7.2-beta.8",
            "configs-v0.1.0",
            "v1.0.0",
            "v0.7.1",
            "v0.7.0-beta.6.1"
        ]
    );
    assert!(!all_documented().is_empty());
    let pending = pending_configs_tag();
    assert_eq!(leading_tag(&pending), Some(pending.clone()));
}

/// The `configs-v*` line publishes this version when it reaches main.
fn pending_configs_tag() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/version.json");
    let document: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    format!("configs-v{}", document["configsVersion"].as_str().unwrap())
}

/// A release pull request documents the version it is about to publish, so
/// that one (binary or configs) may be missing on a pull request. The scheduled run sets
/// `REQUIRE_CURRENT_RELEASE` and accepts no exception, which is what catches a
/// version that was documented and then never published.
#[test]
#[ignore = "asks github.com; the documented-releases workflow runs it"]
fn documented_releases_are_published() {
    let strict = std::env::var_os("REQUIRE_CURRENT_RELEASE").is_some_and(|value| value == "true");
    let pending = [
        concat!("v", env!("CARGO_PKG_VERSION")).to_string(),
        pending_configs_tag(),
    ];
    let client = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .new_agent();
    let mut missing = Vec::new();
    for (tag, documents) in all_documented() {
        // Answers for published releases only; a draft or a bare tag is a 404.
        let url = format!("https://api.github.com/repos/{REPOSITORY}/releases/tags/{tag}");
        let mut request = client.get(&url).header("User-Agent", "documented-releases");
        if let Ok(token) = std::env::var("GH_TOKEN") {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        match request.call() {
            Ok(_) => println!("{tag}: published"),
            Err(ureq::Error::StatusCode(404)) if !strict && pending.contains(&tag) => {
                println!("{tag}: not published yet; this checkout is that version");
            }
            Err(ureq::Error::StatusCode(404)) => {
                missing.push(format!("{tag} ({})", documents.join(", ")));
            }
            Err(error) => panic!("ask for {tag}: {error}"),
        }
    }
    assert!(
        missing.is_empty(),
        "documented but never published: {}; publish the release or correct the document",
        missing.join("; ")
    );
}
