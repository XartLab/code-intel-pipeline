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
    let cargo =
        "[package]\nname = \"x\"\nversion = \"0.7.2-beta.7\"\n[dependencies]\nversion = \"9\"\n";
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
