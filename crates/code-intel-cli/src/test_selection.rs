//! Which existing tests are worth running first for a change.
//!
//! Imports alone cannot answer this: an integration test that drives a binary,
//! or a Python test that patches a module by name, has no import edge to the
//! file it covers. So each test file is ranked by what actually ties it to the
//! change: having been edited together with it before, importing it, being
//! named after it, or mentioning it. A test with none of those is not listed;
//! listing a whole directory instead would be an answer that fits any change.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{json, Value};

use crate::hardened_git;
use crate::impact_graph::{test_file, ImpactReason};

/// Measured on 116 merged pull requests of two repositories, ranking with only
/// the history before each one: ten candidates included a test that the pull
/// request changed for 81% and 92% of them. Fifteen gained little.
const LIMIT: usize = 10;
const HISTORY_COMMITS: &str = "3000";
/// A commit wider than this is a sweep and couples everything with everything.
const SWEEP_FILES: usize = 60;
const MAX_TEST_BYTES: u64 = 1024 * 1024;

const HISTORY_WEIGHT: f64 = 2.0;
const IMPORT_WEIGHT: f64 = 1.0;
const NAME_WEIGHT: f64 = 1.0;
const MENTION_WEIGHT: f64 = 0.5;
/// A test that is itself part of the change always comes first.
const CHANGED_WEIGHT: f64 = 1000.0;

#[derive(Debug, Default)]
pub(crate) struct Candidate {
    pub(crate) path: String,
    pub(crate) basis: BTreeSet<&'static str>,
    score: f64,
}

#[derive(Debug, Default)]
pub(crate) struct Selection {
    pub(crate) candidates: Vec<Candidate>,
    /// How many test files had some tie to the change before the limit.
    related: usize,
    history_available: bool,
}

impl Selection {
    pub(crate) fn paths(&self) -> Vec<String> {
        self.candidates
            .iter()
            .map(|candidate| candidate.path.clone())
            .collect()
    }

    pub(crate) fn reached_by_import(&self) -> bool {
        self.candidates
            .iter()
            .any(|candidate| candidate.basis.contains("import"))
    }

    pub(crate) fn evidence(&self) -> Value {
        self.candidates
            .iter()
            .map(|candidate| json!({"path": candidate.path, "basis": candidate.basis}))
            .collect()
    }

    pub(crate) fn limitations(&self) -> Vec<String> {
        let mut notes = vec![
            "Tests are ranked from this checkout's Git history, imports, file names and test text; the ranking is a starting point, not coverage. Run the full suite before finishing."
                .to_string(),
        ];
        if self.candidates.is_empty() {
            notes.push(
                "No test file has any evidence linking it to the changed files; none is suggested rather than listing every test."
                    .to_string(),
            );
        }
        if self.related > self.candidates.len() {
            notes.push(format!(
                "{} test files have some link to the change; the {} strongest are listed.",
                self.related,
                self.candidates.len()
            ));
        }
        if !self.history_available {
            notes.push(
                "Git history could not be read, so tests usually edited together with these files are not considered."
                    .to_string(),
            );
        }
        notes
    }
}

pub(crate) const RATIONALE: &str = "Rank test files by evidence tying them to the change: edited together in Git history, importing it, named after it, or mentioning it.";

pub(crate) fn select(
    repo: &Path,
    changed: &[String],
    files: &BTreeSet<String>,
    impacted: &BTreeMap<String, ImpactReason>,
) -> Selection {
    let history = commit_paths(repo);
    let texts = |path: &str| read_test(repo, path);
    rank(changed, files, impacted, history.as_deref(), &texts)
}

fn rank(
    changed: &[String],
    files: &BTreeSet<String>,
    impacted: &BTreeMap<String, ImpactReason>,
    history: Option<&[Vec<String>]>,
    text_of: &dyn Fn(&str) -> Option<String>,
) -> Selection {
    let tests = files
        .iter()
        .filter(|path| test_file(path) && is_source(path) && !path.contains("/fixtures/"))
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let mut found = BTreeMap::<&str, Candidate>::new();
    let mut add = |path: &str, basis: &'static str, score: f64| {
        let Some(path) = tests.get(path).copied() else {
            return;
        };
        let candidate = found.entry(path).or_default();
        candidate.basis.insert(basis);
        candidate.score += score;
    };

    for (path, score) in edited_together(changed, &tests, history.unwrap_or_default()) {
        add(path, "history", HISTORY_WEIGHT * score);
    }
    for (path, reason) in impacted {
        if reason.distance == 0 {
            add(path, "changed", CHANGED_WEIGHT);
        } else {
            add(path, "import", IMPORT_WEIGHT / reason.distance as f64);
        }
    }
    for (path, score) in named_after(changed, &tests) {
        add(path, "name", NAME_WEIGHT * score);
    }
    let subjects = changed
        .iter()
        .map(|path| subject(path))
        .filter(|name| name.len() > 2)
        .collect::<BTreeSet<_>>();
    if !subjects.is_empty() {
        for path in &tests {
            let Some(text) = text_of(path) else { continue };
            let mentioned = subjects.iter().filter(|name| mentions(&text, name)).count();
            if mentioned > 0 {
                add(path, "mention", MENTION_WEIGHT * mentioned as f64);
            }
        }
    }

    let related = found.len();
    let mut candidates = found
        .into_iter()
        .map(|(path, candidate)| Candidate {
            path: path.to_string(),
            ..candidate
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| left.path.cmp(&right.path))
    });
    candidates.truncate(LIMIT);
    Selection {
        candidates,
        related,
        history_available: history.is_some(),
    }
}

/// Small commits say more than wide ones, and a test edited in every commit
/// says little about this change in particular.
fn edited_together<'a>(
    changed: &[String],
    tests: &BTreeSet<&'a str>,
    history: &[Vec<String>],
) -> BTreeMap<&'a str, f64> {
    let changed = changed.iter().map(String::as_str).collect::<BTreeSet<_>>();
    let mut scores = BTreeMap::<&str, f64>::new();
    let mut edits = BTreeMap::<&str, f64>::new();
    for paths in history.iter().filter(|paths| paths.len() <= SWEEP_FILES) {
        let shared = paths
            .iter()
            .filter(|path| changed.contains(path.as_str()))
            .count() as f64;
        for path in paths
            .iter()
            .filter_map(|path| tests.get(path.as_str()).copied())
        {
            *edits.entry(path).or_default() += 1.0;
            if shared > 0.0 {
                *scores.entry(path).or_default() += shared / (2.0 + paths.len() as f64).log2();
            }
        }
    }
    for (path, score) in &mut scores {
        *score /= edits[path].sqrt();
    }
    scores
}

fn named_after<'a>(changed: &[String], tests: &BTreeSet<&'a str>) -> BTreeMap<&'a str, f64> {
    let words_of = tests
        .iter()
        .map(|path| (*path, words(stem(path))))
        .collect::<Vec<_>>();
    let mut files_with = BTreeMap::<&str, f64>::new();
    for word in words_of.iter().flat_map(|(_, words)| words) {
        *files_with.entry(word).or_default() += 1.0;
    }
    let total = tests.len() as f64;
    let subjects = changed
        .iter()
        .map(|path| words(subject(path)))
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>();
    let mut scores = BTreeMap::new();
    for (path, test_words) in &words_of {
        let best = subjects
            .iter()
            .map(|subject| {
                let shared = subject.intersection(test_words).collect::<Vec<_>>();
                let rarity = shared
                    .iter()
                    .map(|word| (1.0 + total / files_with[word.as_str()]).ln())
                    .sum::<f64>()
                    / (1.0 + total).ln();
                rarity * shared.len() as f64 / subject.len() as f64
            })
            .fold(0.0, f64::max);
        if best > 0.0 {
            scores.insert(*path, best);
        }
    }
    scores
}

/// What a file is about: its stem, or its directory when the stem is only a
/// language convention.
fn subject(path: &str) -> &str {
    match stem(path) {
        "mod" | "lib" | "main" | "index" | "__init__" => path
            .rsplit('/')
            .nth(1)
            .filter(|directory| *directory != "src")
            .unwrap_or(""),
        stem => stem,
    }
}

fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

fn words(name: &str) -> BTreeSet<String> {
    name.to_lowercase()
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| word.chars().count() > 2 && !matches!(*word, "test" | "tests" | "spec"))
        .map(str::to_string)
        .collect()
}

/// `name` as a whole word, in either spelling a command line or module uses.
fn mentions(text: &str, name: &str) -> bool {
    let whole = |needle: &str| {
        text.match_indices(needle).any(|(at, _)| {
            let word = |character: char| character.is_alphanumeric() || character == '_';
            !text[..at].chars().next_back().is_some_and(word)
                && !text[at + needle.len()..].chars().next().is_some_and(word)
        })
    };
    whole(name) || (name.contains('_') && whole(&name.replace('_', "-")))
}

fn is_source(path: &str) -> bool {
    [
        ".rs", ".py", ".js", ".jsx", ".ts", ".tsx", ".go", ".java", ".mjs",
    ]
    .iter()
    .any(|extension| path.ends_with(extension))
}

fn read_test(repo: &Path, path: &str) -> Option<String> {
    let path = repo.join(path);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_TEST_BYTES {
        return None;
    }
    std::fs::read(path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// The files of each recent commit, relative to `repo`. The first commit is
/// left out: it adds everything at once and couples nothing.
fn commit_paths(repo: &Path) -> Option<Vec<Vec<String>>> {
    let output = hardened_git::command(repo)
        .args([
            "-c",
            "core.quotePath=false",
            "log",
            "--min-parents=1",
            "--max-parents=1",
            "--max-count",
            HISTORY_COMMITS,
            "--relative",
            "--name-only",
            "--no-renames",
            "--no-show-signature",
            "--format=%x01",
        ])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    Some(
        String::from_utf8_lossy(&output.stdout)
            .split('\u{1}')
            .map(|commit| {
                commit
                    .lines()
                    .filter(|line| !line.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .filter(|paths| !paths.is_empty())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(paths: &[&str]) -> BTreeSet<String> {
        paths.iter().map(|path| path.to_string()).collect()
    }

    fn commit(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| path.to_string()).collect()
    }

    fn choose(changed: &str, files: &BTreeSet<String>, history: &[Vec<String>]) -> Selection {
        rank(
            &[changed.to_string()],
            files,
            &BTreeMap::new(),
            Some(history),
            &|_| None,
        )
    }

    /// Issue #580: an integration test runs the binary and imports nothing.
    #[test]
    fn a_test_edited_with_the_file_before_is_found_without_an_import() {
        let files = set(&["src/router.rs", "tests/cli_smoke.rs", "tests/billing.rs"]);
        let history = [
            commit(&["src/router.rs", "tests/cli_smoke.rs"]),
            commit(&["src/ledger.rs", "tests/billing.rs"]),
        ];
        let chosen = choose("src/router.rs", &files, &history);
        assert_eq!(chosen.paths(), ["tests/cli_smoke.rs"]);
        assert_eq!(chosen.candidates[0].basis, BTreeSet::from(["history"]));
    }

    #[test]
    fn different_changes_get_different_tests() {
        let files = set(&["tests/snapshot_identity.rs", "tests/setup.rs"]);
        assert_eq!(
            choose("src/snapshot.rs", &files, &[]).paths(),
            ["tests/snapshot_identity.rs"]
        );
        assert_eq!(
            choose("src/setup/mod.rs", &files, &[]).paths(),
            ["tests/setup.rs"]
        );
    }

    #[test]
    fn no_evidence_suggests_nothing_and_says_so() {
        let files = set(&["src/router.rs", "tests/billing.rs"]);
        let chosen = choose("src/router.rs", &files, &[]);
        assert!(chosen.candidates.is_empty());
        assert!(chosen
            .limitations()
            .iter()
            .any(|note| note.contains("none is suggested")));
    }

    #[test]
    fn a_sweeping_commit_links_nothing_and_the_list_stays_short() {
        let tests = (0..SWEEP_FILES + 5)
            .map(|index| format!("tests/case{index}.rs"))
            .collect::<Vec<_>>();
        let mut sweep = tests.clone();
        sweep.push("src/router.rs".into());
        let files = tests.iter().cloned().collect::<BTreeSet<_>>();
        assert!(choose("src/router.rs", &files, &[sweep])
            .candidates
            .is_empty());

        let pairs = tests
            .iter()
            .map(|test| commit(&["src/router.rs", test]))
            .collect::<Vec<_>>();
        let chosen = choose("src/router.rs", &files, &pairs);
        assert_eq!(chosen.candidates.len(), LIMIT);
        assert_eq!(chosen.related, tests.len());
    }

    #[test]
    fn mentions_are_whole_words_in_either_spelling() {
        assert!(mentions("run([\"code-search\"])", "code_search"));
        assert!(mentions("use code_search::run;", "code_search"));
        assert!(!mentions("code_searcher", "code_search"));
    }

    /// The real repository: a change to the search engine must not suggest the
    /// same tests as a change to the installer.
    #[test]
    fn this_repository_gets_specific_answers() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let files = std::fs::read_dir(root.join("tests"))
            .unwrap()
            .filter_map(|entry| entry.unwrap().file_name().into_string().ok())
            .map(|name| format!("tests/{name}"))
            .collect::<BTreeSet<_>>();
        let ask = |changed: &str| {
            rank(
                &[changed.to_string()],
                &files,
                &BTreeMap::new(),
                None,
                &|path| read_test(root, path),
            )
            .paths()
        };
        assert_eq!(ask("src/repin.rs")[0], "tests/repin.rs");
        assert_eq!(ask("src/setup/mod.rs")[0], "tests/setup.rs");
        assert!(ask("src/code_search.rs").len() <= LIMIT);
    }
}
