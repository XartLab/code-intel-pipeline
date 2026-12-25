//! Reverse-import impact graph, shared by the authoritative `change impact`
//! route and the working-tree `edit impact` route.
//!
//! These functions were always independent of the evidence layer — they take
//! a file set and a list of import records and return reachability. Keeping
//! them inside `change_impact` would have forced the working-tree route to
//! either restate the traversal or inherit the committed-run prerequisite it
//! exists to avoid.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use serde_json::Value;

#[derive(Clone)]
pub(crate) struct ReverseEdge {
    pub(crate) importer: String,
    pub(crate) confidence: &'static str,
}

/// The one file each trailing part of an extensionless path names, or `None`
/// when several files share it. Built once per graph: looking every import up
/// by scanning all files took seconds on a repository of a few thousand (#595).
struct SuffixIndex<'a>(HashMap<&'a str, Option<&'a str>>);

impl<'a> SuffixIndex<'a> {
    fn new(files: &'a BTreeSet<String>) -> Self {
        let mut index = HashMap::new();
        for path in files {
            let stem = path.rsplit_once('.').map_or(path.as_str(), |pair| pair.0);
            let parts = stem.match_indices('/').map(|(at, _)| &stem[at + 1..]);
            for suffix in std::iter::once(stem).chain(parts) {
                index
                    .entry(suffix)
                    .and_modify(|owner| *owner = None)
                    .or_insert(Some(path.as_str()));
            }
        }
        Self(index)
    }

    fn only_match(&self, suffix: &str) -> Option<&'a str> {
        self.0.get(suffix).copied().flatten()
    }
}

pub(crate) fn reverse_import_graph(
    imports: &[Value],
    files: &BTreeSet<String>,
) -> Result<(BTreeMap<String, Vec<ReverseEdge>>, usize, usize), String> {
    let mut reverse: BTreeMap<String, Vec<ReverseEdge>> = BTreeMap::new();
    let mut resolved = 0;
    let mut unresolved = 0;
    let suffixes = SuffixIndex::new(files);
    for import in imports {
        let (Some(importer), Some(target)) = (import["file"].as_str(), import["target"].as_str())
        else {
            return Err(
                "code_evidence.imports entries must carry string file and target fields"
                    .to_string(),
            );
        };
        if let Some((target, confidence)) = resolve_import(importer, target, files, &suffixes) {
            reverse.entry(target).or_default().push(ReverseEdge {
                importer: importer.to_string(),
                confidence,
            });
            resolved += 1;
        } else {
            unresolved += 1;
        }
    }
    for edges in reverse.values_mut() {
        edges.sort_by(|left, right| left.importer.cmp(&right.importer));
        edges.dedup_by(|left, right| left.importer == right.importer);
    }
    Ok((reverse, resolved, unresolved))
}

fn resolve_import(
    importer: &str,
    target: &str,
    files: &BTreeSet<String>,
    suffixes: &SuffixIndex,
) -> Option<(String, &'static str)> {
    let target = target.replace('\\', "/");
    let mut candidates = Vec::new();
    if target.starts_with('.') {
        let parent = importer.rsplit_once('/').map(|pair| pair.0).unwrap_or("");
        candidates.push(join_relative(parent, &target)?);
    } else if let Some(rest) = target.strip_prefix("crate::") {
        candidates.push(format!("src/{}", rest.replace("::", "/")));
    } else {
        candidates.push(target.replace("::", "/").replace('.', "/"));
    }
    for base in &candidates {
        for candidate in path_candidates(base) {
            if files.contains(&candidate) {
                return Some((candidate, "high"));
            }
        }
    }
    let token = candidates.last()?.trim_matches('/');
    suffixes
        .only_match(token)
        .map(|only| (only.to_string(), "medium"))
}

fn join_relative(parent: &str, target: &str) -> Option<String> {
    let mut components = parent
        .split('/')
        .filter(|component| !component.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    for component in target.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            value => components.push(value.to_string()),
        }
    }
    Some(components.join("/"))
}

fn path_candidates(base: &str) -> Vec<String> {
    let mut values = vec![base.to_string()];
    if base
        .rsplit('/')
        .next()
        .is_some_and(|name| !name.contains('.'))
    {
        for extension in ["rs", "py", "js", "jsx", "ts", "tsx", "go", "java"] {
            values.push(format!("{base}.{extension}"));
            values.push(format!("{base}/index.{extension}"));
        }
        values.push(format!("{base}/mod.rs"));
        values.push(format!("{base}/__init__.py"));
    }
    values
}

pub(crate) struct ImpactReason {
    pub(crate) distance: usize,
    pub(crate) reason: &'static str,
    pub(crate) via: Option<String>,
    pub(crate) confidence: &'static str,
}

pub(crate) fn impacted_files(
    changed: &[String],
    files: &BTreeSet<String>,
    reverse: &BTreeMap<String, Vec<ReverseEdge>>,
) -> BTreeMap<String, ImpactReason> {
    let mut impacted = BTreeMap::new();
    let mut queue = VecDeque::new();
    for path in changed {
        if files.contains(path) {
            impacted.insert(
                path.clone(),
                ImpactReason {
                    distance: 0,
                    reason: "changed",
                    via: None,
                    confidence: "high",
                },
            );
            queue.push_back(path.clone());
        }
    }
    while let Some(target) = queue.pop_front() {
        let distance = impacted[&target].distance + 1;
        for edge in reverse.get(&target).into_iter().flatten() {
            if impacted.contains_key(&edge.importer) {
                continue;
            }
            impacted.insert(
                edge.importer.clone(),
                ImpactReason {
                    distance,
                    reason: "reverse_import",
                    via: Some(target.clone()),
                    confidence: edge.confidence,
                },
            );
            queue.push_back(edge.importer.clone());
        }
    }
    impacted
}

pub(crate) fn test_commands(
    repo: &std::path::Path,
    changed: &[String],
    tests: &[String],
    include_unit_tests: bool,
) -> (Vec<String>, Vec<String>) {
    let mut commands = BTreeSet::new();
    let mut limitations = Vec::new();
    rust_test_commands(
        repo,
        changed,
        tests,
        include_unit_tests,
        &mut commands,
        &mut limitations,
    );
    let python = tests
        .iter()
        .filter(|path| path.ends_with(".py"))
        .cloned()
        .collect::<Vec<_>>();
    if !python.is_empty() {
        let runner = if repo.join("uv.lock").is_file() {
            "uv run pytest"
        } else {
            limitations.push(
                "No uv.lock was found at the repository root; Python tests use the active interpreter."
                    .to_string(),
            );
            "python -m pytest"
        };
        commands.insert(format!(
            "{runner} {}",
            python
                .iter()
                .map(|path| shell_arg(path))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    let javascript = tests
        .iter()
        .filter(|path| {
            [".js", ".jsx", ".ts", ".tsx"]
                .iter()
                .any(|extension| path.ends_with(extension))
        })
        .cloned()
        .collect::<Vec<_>>();
    if !javascript.is_empty() {
        let package_manager = declared_package_manager(repo);
        let runner = match package_manager {
            Some("bun") => "bun test",
            Some("pnpm") => "pnpm test --",
            Some("yarn") => "yarn test",
            Some("npm") => "npm test --",
            _ if repo.join("bun.lock").is_file() || repo.join("bun.lockb").is_file() => "bun test",
            _ if repo.join("pnpm-lock.yaml").is_file() => "pnpm test --",
            _ if repo.join("yarn.lock").is_file() => "yarn test",
            _ => {
                if !repo.join("package-lock.json").is_file() {
                    limitations.push(
                        "No supported JavaScript package-manager declaration or lockfile was found at the repository root; npm is an advisory fallback."
                            .to_string(),
                    );
                }
                "npm test --"
            }
        };
        commands.insert(format!(
            "{runner} {}",
            javascript
                .iter()
                .map(|path| shell_arg(path))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    if tests.iter().any(|path| path.ends_with(".go")) {
        commands.insert("go test ./...".to_string());
    }
    if tests.iter().any(|path| path.ends_with(".java")) {
        commands.insert("mvn test".to_string());
    }
    (commands.into_iter().collect(), limitations)
}

fn rust_test_commands(
    repo: &std::path::Path,
    changed: &[String],
    tests: &[String],
    include_unit_tests: bool,
    commands: &mut BTreeSet<String>,
    limitations: &mut Vec<String>,
) {
    if include_unit_tests && rust_source_test_commands(repo, changed, commands) {
        limitations.push(
            "No suggested Rust test imports the changed files; one command runs the changed modules' unit tests, with a module-name filter for fast feedback. Run the package or workspace suite for completion."
                .to_string(),
        );
    }
    let mut manifests: BTreeMap<String, (BTreeSet<String>, bool)> = BTreeMap::new();
    let mut missing_manifest = false;
    for test in tests.iter().filter(|path| path.ends_with(".rs")) {
        let Some(manifest) = nearest_manifest(repo, test) else {
            missing_manifest = true;
            continue;
        };
        // A test module under `src/` runs with its crate's unit tests.
        if rust_source_test_commands(repo, std::slice::from_ref(test), commands) {
            continue;
        }
        let target = cargo_integration_target(repo, &manifest, test);
        let selection = manifests.entry(manifest).or_default();
        if let Some(target) = target {
            selection.0.insert(target);
        } else {
            selection.1 = true;
        }
    }
    for (manifest, (targets, broad)) in manifests {
        let mut command = format!("cargo test --manifest-path {}", shell_arg(&manifest));
        if broad {
            limitations.push(format!(
                "At least one Rust candidate under {manifest} is not a Cargo integration-test target of its own{}",
                if targets.is_empty() {
                    "; the command falls back to the package test suite."
                } else {
                    " and is left out of the command."
                }
            ));
        }
        for target in targets {
            command.push_str(&format!(" --test {}", shell_arg(&target)));
        }
        commands.insert(command);
    }
    if missing_manifest {
        commands.insert("cargo test".to_string());
        limitations.push(
            "At least one Rust candidate has no discoverable Cargo.toml; cargo test from the repository root is an advisory fallback."
                .to_string(),
        );
    }
}

fn rust_source_test_commands(
    repo: &std::path::Path,
    changed: &[String],
    commands: &mut BTreeSet<String>,
) -> bool {
    let mut added = false;
    for source in changed.iter().filter(|path| path.ends_with(".rs")) {
        let Some(manifest) = nearest_manifest(repo, source) else {
            continue;
        };
        let manifest_dir = std::path::Path::new(&manifest)
            .parent()
            .unwrap_or(std::path::Path::new(""));
        let Ok(relative) = std::path::Path::new(source).strip_prefix(manifest_dir) else {
            continue;
        };
        if !relative.starts_with("src") {
            continue;
        }
        let crate_root = repo.join(manifest_dir);
        let mut command = format!("cargo test --manifest-path {}", shell_arg(&manifest));
        let has_lib = crate_root.join("src/lib.rs").is_file();
        let has_bin = crate_root.join("src/main.rs").is_file();
        if has_lib {
            command.push_str(" --lib");
        }
        if has_bin {
            command.push_str(" --bins");
        }
        if !has_lib && !has_bin {
            continue;
        }
        let stem = relative.file_stem().and_then(|stem| stem.to_str());
        let filter = match stem {
            Some("lib" | "main") | None => None,
            Some("mod") => relative
                .parent()
                .and_then(std::path::Path::file_name)
                .and_then(|name| name.to_str()),
            other => other,
        };
        if let Some(filter) = filter {
            command.push(' ');
            command.push_str(&shell_arg(filter));
        }
        commands.insert(command);
        added = true;
    }
    added
}

fn nearest_manifest(repo: &std::path::Path, test: &str) -> Option<String> {
    let mut directory = repo.join(test).parent()?.to_path_buf();
    loop {
        let manifest = directory.join("Cargo.toml");
        if manifest.is_file() {
            return manifest
                .strip_prefix(repo)
                .ok()
                .map(|path| path.to_string_lossy().replace('\\', "/"));
        }
        if directory == repo || !directory.pop() || !directory.starts_with(repo) {
            return None;
        }
    }
}

fn cargo_integration_target(repo: &std::path::Path, manifest: &str, test: &str) -> Option<String> {
    let manifest_dir = std::path::Path::new(manifest)
        .parent()
        .unwrap_or(std::path::Path::new(""));
    let relative = std::path::Path::new(test).strip_prefix(manifest_dir).ok()?;
    let parts = relative
        .components()
        .map(|part| part.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()?;
    match parts.as_slice() {
        ["tests", file] if file.ends_with(".rs") => std::path::Path::new(file)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_string),
        ["tests", directory, "main.rs"] => Some((*directory).to_string()),
        // A submodule kept beside its target: `tests/api/errors.rs` for `tests/api.rs`.
        ["tests", directory, ..]
            if repo
                .join(manifest_dir)
                .join("tests")
                .join(format!("{directory}.rs"))
                .is_file() =>
        {
            Some((*directory).to_string())
        }
        _ => None,
    }
}

fn declared_package_manager(repo: &std::path::Path) -> Option<&'static str> {
    let manifest = std::fs::read_to_string(repo.join("package.json")).ok()?;
    let value: Value = serde_json::from_str(&manifest).ok()?;
    let declared = value["packageManager"].as_str()?;
    ["bun", "pnpm", "yarn", "npm"]
        .into_iter()
        .find(|manager| declared == *manager || declared.starts_with(&format!("{manager}@")))
}

fn shell_arg(value: &str) -> String {
    if value
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || "_+-./:".contains(character))
    {
        value.to_string()
    } else if cfg!(windows) {
        format!("'{}'", value.replace('\'', "''"))
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

pub(crate) fn test_file(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.contains("test.")
        || file.contains("_test.")
        || file.contains("spec.")
        || path.starts_with("test/")
        || path.starts_with("tests/")
        || path.starts_with("spec/")
        || path.contains("/test/")
        || path.contains("/tests/")
        || path.contains("/spec/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_suffix_index_agrees_with_comparing_every_file() {
        let files = [
            ".gitignore",
            "README",
            "app/core/store.py",
            "app/store.py",
            "docs/.keep",
            "lib/v1.2/client",
            "src/core/store.rs",
            "src/restore.rs",
            "web/api.client.ts",
        ]
        .map(str::to_string)
        .into_iter()
        .collect::<BTreeSet<_>>();
        let index = SuffixIndex::new(&files);
        let answers = [
            ("", None),
            ("README", Some("README")),
            ("api.client", Some("web/api.client.ts")),
            ("app/core/store", Some("app/core/store.py")),
            ("client", None),
            ("core/store", None),
            ("lib/v1", Some("lib/v1.2/client")),
            ("missing", None),
            ("restore", Some("src/restore.rs")),
            ("store", None),
        ];
        for (token, expected) in answers {
            let compared = files
                .iter()
                .filter(|path| {
                    let stem = path.rsplit_once('.').map(|pair| pair.0).unwrap_or(path);
                    stem == token || stem.ends_with(&format!("/{token}"))
                })
                .collect::<Vec<_>>();
            let compared = match compared.as_slice() {
                [only] => Some(only.as_str()),
                _ => None,
            };
            assert_eq!(index.only_match(token), compared, "{token}");
            assert_eq!(compared, expected, "{token}");
        }
    }

    /// Issue #595: most imports name an external package, and each of those
    /// used to be compared with every file. The bound is far above what this
    /// takes and far below what the comparison took.
    #[test]
    fn unresolved_imports_do_not_scan_every_file() {
        let files = (0..4_000)
            .map(|index| format!("services/area{}/module_{index}.py", index % 40))
            .collect::<BTreeSet<_>>();
        let imports = (0..40_000)
            .map(|index| {
                serde_json::json!({
                    "file": "services/area0/module_0.py",
                    "target": format!("vendor.package_{index}"),
                })
            })
            .collect::<Vec<_>>();
        let started = std::time::Instant::now();
        let (reverse, resolved, unresolved) = reverse_import_graph(&imports, &files).unwrap();
        assert!(reverse.is_empty());
        assert_eq!((resolved, unresolved), (0, 40_000));
        assert!(started.elapsed() < std::time::Duration::from_secs(15));
    }

    fn temp_repo(name: &str) -> std::path::PathBuf {
        let repo =
            std::env::temp_dir().join(format!("code-intel-impact-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        repo
    }

    #[test]
    fn rust_commands_target_the_owning_cargo_integration_tests() {
        let repo = temp_repo("rust-targets");
        std::fs::create_dir_all(repo.join("crates/app/tests")).unwrap();
        std::fs::write(repo.join("crates/app/Cargo.toml"), "[package]\n").unwrap();
        std::fs::write(repo.join("crates/app/tests/api.rs"), "mod errors;\n").unwrap();

        let (commands, limitations) = test_commands(
            &repo,
            &["crates/app/src/lib.rs".to_string()],
            &[
                "crates/app/tests/api/errors.rs".to_string(),
                "crates/app/tests/cli/main.rs".to_string(),
            ],
            false,
        );

        assert_eq!(
            commands,
            ["cargo test --manifest-path crates/app/Cargo.toml --test api --test cli"]
        );
        assert!(limitations.is_empty());
        assert_eq!(shell_arg("tests/a & b.rs"), "'tests/a & b.rs'");
        let _ = std::fs::remove_dir_all(repo);
    }

    #[test]
    fn rust_changes_without_an_import_run_unit_tests_and_the_ranked_targets() {
        let repo = temp_repo("rust-source-fallback");
        std::fs::create_dir_all(repo.join("crates/app/src")).unwrap();
        std::fs::write(repo.join("crates/app/Cargo.toml"), "[package]\n").unwrap();
        std::fs::write(repo.join("crates/app/src/main.rs"), "fn main() {}\n").unwrap();

        let (commands, limitations) = test_commands(
            &repo,
            &["crates/app/src/impact_graph.rs".to_string()],
            &["crates/app/tests/api.rs".to_string()],
            true,
        );

        assert_eq!(
            commands,
            [
                "cargo test --manifest-path crates/app/Cargo.toml --bins impact_graph",
                "cargo test --manifest-path crates/app/Cargo.toml --test api"
            ]
        );
        assert!(limitations[0].contains("fast feedback"));
        let _ = std::fs::remove_dir_all(repo);
    }

    #[test]
    fn repository_evidence_selects_python_and_typescript_runners() {
        let repo = temp_repo("language-runners");
        std::fs::write(repo.join("uv.lock"), "").unwrap();
        std::fs::write(
            repo.join("package.json"),
            r#"{"packageManager":"pnpm@10.0.0"}"#,
        )
        .unwrap();

        let (commands, limitations) = test_commands(
            &repo,
            &[],
            &[
                "tests/test_api.py".to_string(),
                "src/app.test.ts".to_string(),
            ],
            false,
        );

        assert_eq!(
            commands,
            [
                "pnpm test -- src/app.test.ts",
                "uv run pytest tests/test_api.py"
            ]
        );
        assert!(limitations.is_empty());
        let _ = std::fs::remove_dir_all(repo);
    }
}
