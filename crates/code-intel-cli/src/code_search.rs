//! Keyword search over the live checkout: what `get_code_context` answers with
//! unless a caller asks for the CodeGraph engine (#575).
//!
//! It needs no download, no index and no setup, so it cannot be stale. Files
//! are cut into overlapping windows and ranked with BM25 over word stems;
//! identifiers named in the query also favour the line that defines them.
//! Nothing here decides a gate.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::{json, Value};

use crate::hardened_git;

const WINDOW_LINES: usize = 60;
const STRIDE_LINES: usize = 40;
const MAX_MATCHES: usize = 10;
const MAX_TEXT_CHARS: usize = 24_000;
const MAX_LINE_CHARS: usize = 400;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_FILES: usize = 50_000;
const STEM_CHARS: usize = 6;

/// Outranks any sum of term scores: the caller named this definition.
const DEFINITION_BONUS: f64 = 1000.0;

const SOURCE_EXTENSIONS: &[&str] = &[
    "astro", "bash", "c", "cc", "clj", "cpp", "cs", "cxx", "dart", "erl", "ex", "exs", "fs", "go",
    "gradle", "groovy", "h", "hpp", "hs", "java", "jl", "js", "jsx", "kt", "kts", "lua", "m",
    "mbt", "mjs", "ml", "mm", "nim", "php", "pl", "proto", "ps1", "py", "pyi", "r", "rb", "rs",
    "scala", "sh", "sol", "sql", "svelte", "swift", "tf", "ts", "tsx", "vue", "zig",
];

const STOP_WORDS: &[&str] = &[
    "after", "already", "and", "are", "before", "can", "does", "for", "from", "goes", "has",
    "have", "how", "into", "its", "many", "one", "that", "the", "this", "was", "what", "when",
    "where", "which", "who", "why", "with", "without",
];

const DEFINING_WORDS: &[&str] = &[
    "class",
    "const",
    "def",
    "enum",
    "fn",
    "fun",
    "func",
    "function",
    "interface",
    "macro_rules",
    "mod",
    "record",
    "static",
    "struct",
    "trait",
    "type",
    "union",
];

struct Query {
    terms: Vec<String>,
    identifiers: Vec<String>,
}

struct Window {
    file: usize,
    start: usize,
    counts: Vec<u32>,
    words: u32,
    defines: bool,
}

/// `Err` means the query itself has nothing to search for.
pub(crate) fn search(repo: &Path, text: &str) -> Result<Value, String> {
    let query =
        Query::parse(text).ok_or("query needs a word or identifier of three letters or more")?;
    let (mut files, mut truncated) = source_files(repo);
    truncated |= files.len() > MAX_FILES;
    files.truncate(MAX_FILES);

    let mut windows = Vec::new();
    let mut searched = 0;
    let mut skipped = 0;
    for (index, path) in files.iter().enumerate() {
        if let Some(content) = read_source(&repo.join(path)) {
            searched += 1;
            query.scan(index, path, &content, &mut windows);
        } else {
            skipped += 1;
        }
    }
    let matches = render(repo, &files, rank(&windows, query.terms.len()));
    Ok(json!({
        "schema": "code-intel-code-search.v1",
        "engine": "keyword",
        "query": text,
        "authority": "advisory",
        "filesSearched": searched,
        "filesSkipped": skipped,
        "fileLimitReached": truncated,
        "matches": matches,
    }))
}

impl Query {
    fn parse(text: &str) -> Option<Self> {
        let mut terms = BTreeSet::new();
        each_word(text, |word| {
            if !STOP_WORDS.contains(&word) {
                terms.insert(stem(word).to_string());
            }
        });
        let words = text
            .split(|c: char| !is_identifier_char(c))
            .filter(|word| word.len() > 2)
            .collect::<Vec<_>>();
        let identifiers = words
            .iter()
            .filter(|word| words.len() == 1 || looks_like_identifier(word))
            .map(|word| word.to_string())
            .collect();
        (!terms.is_empty()).then(|| Self {
            terms: terms.into_iter().collect(),
            identifiers,
        })
    }

    fn count(&self, text: &str, counts: &mut [u32]) -> u32 {
        let mut words = 0;
        each_word(text, |word| {
            words += 1;
            let word = stem(word);
            if let Some(term) = self.terms.iter().position(|term| term == word) {
                counts[term] += 1;
            }
        });
        words
    }

    fn scan(&self, file: usize, path: &str, content: &str, windows: &mut Vec<Window>) {
        let mut path_counts = vec![0; self.terms.len()];
        let path_words = self.count(path, &mut path_counts);
        let lines = content
            .lines()
            .map(|line| {
                let mut counts = vec![0; self.terms.len()];
                let words = self.count(line, &mut counts);
                (counts, words, self.is_definition(line))
            })
            .collect::<Vec<_>>();
        for start in (0..lines.len()).step_by(STRIDE_LINES) {
            let mut window = Window {
                file,
                start,
                counts: path_counts.clone(),
                words: path_words,
                defines: false,
            };
            for (counts, words, defines) in lines.iter().skip(start).take(WINDOW_LINES) {
                for (total, count) in window.counts.iter_mut().zip(counts) {
                    *total += count;
                }
                window.words += words;
                window.defines |= defines;
            }
            windows.push(window);
        }
    }

    /// The line introduces one of the named identifiers: `fn name`, `class Name`.
    fn is_definition(&self, line: &str) -> bool {
        if !self
            .identifiers
            .iter()
            .any(|name| line.contains(name.as_str()))
        {
            return false;
        }
        let words = line
            .split(|c: char| !is_identifier_char(c))
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>();
        words.windows(2).any(|pair| {
            DEFINING_WORDS.contains(&pair[0]) && self.identifiers.iter().any(|name| name == pair[1])
        })
    }
}

/// BM25, best first, keeping one window of any overlapping pair.
fn rank(windows: &[Window], terms: usize) -> Vec<&Window> {
    let total = windows.len() as f64;
    let average = windows.iter().map(|w| f64::from(w.words)).sum::<f64>() / total.max(1.0);
    let weights = (0..terms)
        .map(|term| {
            let containing = windows.iter().filter(|w| w.counts[term] > 0).count() as f64;
            (1.0 + (total - containing + 0.5) / (containing + 0.5)).ln()
        })
        .collect::<Vec<_>>();
    let mut scored = windows
        .iter()
        .filter_map(|window| {
            let length = 0.25 + 0.75 * f64::from(window.words) / average.max(1.0);
            let mut score = if window.defines {
                DEFINITION_BONUS
            } else {
                0.0
            };
            for (count, weight) in window.counts.iter().zip(&weights) {
                let count = f64::from(*count);
                score += weight * count * 2.2 / (count + 1.2 * length);
            }
            (score > 0.0).then_some((score, window))
        })
        .collect::<Vec<_>>();
    // The sort is stable, so equal scores keep path order.
    scored.sort_by(|left, right| right.0.total_cmp(&left.0));
    let mut chosen: Vec<&Window> = Vec::new();
    for (_, window) in scored {
        let overlaps = chosen.iter().any(|other| {
            other.file == window.file && other.start.abs_diff(window.start) < WINDOW_LINES
        });
        if !overlaps {
            chosen.push(window);
        }
        if chosen.len() == MAX_MATCHES {
            break;
        }
    }
    chosen
}

fn render(repo: &Path, files: &[String], chosen: Vec<&Window>) -> Vec<Value> {
    let Ok(root) = fs::canonicalize(repo) else {
        return Vec::new();
    };
    let mut budget = MAX_TEXT_CHARS;
    let mut matches = Vec::new();
    for window in chosen {
        let path = &files[window.file];
        // A tracked path can lead out of the checkout through a linked directory.
        let Some(content) = fs::canonicalize(repo.join(path))
            .ok()
            .filter(|resolved| resolved.starts_with(&root))
            .and_then(|resolved| read_source(&resolved))
        else {
            continue;
        };
        let lines = content
            .lines()
            .skip(window.start)
            .take(WINDOW_LINES)
            .map(|line| line.chars().take(MAX_LINE_CHARS).collect::<String>())
            .collect::<Vec<_>>();
        let text = lines.join("\n");
        let size = text.chars().count();
        if size > budget {
            continue;
        }
        budget -= size;
        matches.push(json!({
            "path": path,
            "startLine": window.start + 1,
            "endLine": window.start + lines.len(),
            "text": text,
        }));
    }
    matches
}

/// Tracked files plus new ones Git does not ignore; without Git, every source
/// file outside hidden and dependency directories. The flag reports an
/// incomplete listing.
fn source_files(repo: &Path) -> (Vec<String>, bool) {
    let listed = hardened_git::command(repo)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output()
        .ok()
        .filter(|output| output.status.success());
    if let Some(output) = listed {
        let paths = String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter(|path| is_source(path))
            .map(str::to_string)
            .collect::<BTreeSet<_>>();
        return (paths.into_iter().collect(), false);
    }
    let mut paths = BTreeSet::new();
    walk(repo, "", &mut paths);
    let full = paths.len() > MAX_FILES;
    (paths.into_iter().collect(), full)
}

fn walk(directory: &Path, prefix: &str, paths: &mut BTreeSet<String>) {
    for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
        let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else {
            continue;
        };
        let path = format!("{prefix}{name}");
        if kind.is_file() && is_source(&path) {
            paths.insert(path);
        } else if kind.is_dir()
            && !name.starts_with('.')
            && !matches!(name.as_str(), "node_modules" | "target" | "vendor" | "dist")
        {
            walk(&entry.path(), &format!("{path}/"), paths);
        }
        if paths.len() > MAX_FILES {
            return;
        }
    }
}

fn is_source(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            SOURCE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
        })
}

fn read_source(path: &Path) -> Option<String> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    (!bytes.contains(&0)).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

fn is_identifier_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `snake_case`, `camelCase` or `TypeName`; not an ordinary capitalised word.
fn looks_like_identifier(word: &str) -> bool {
    word.trim_matches('_').contains('_')
        || word
            .as_bytes()
            .windows(2)
            .any(|pair| pair[0].is_ascii_lowercase() && pair[1].is_ascii_uppercase())
}

fn stem(word: &str) -> &str {
    match word.char_indices().nth(STEM_CHARS) {
        Some((end, _)) => &word[..end],
        None => word,
    }
}

/// Lowercased words of three characters or more, with `camelCase` and
/// `snake_case` split. Chinese, Japanese and Korean text has no spaces, so
/// each pair of neighbouring characters counts as a word.
fn each_word(text: &str, mut visit: impl FnMut(&str)) {
    let mut word = String::new();
    let mut previous = ' ';
    for c in text.chars().chain([' ']) {
        let continues =
            (is_letter(c) && is_letter(previous) && !(previous.is_lowercase() && c.is_uppercase()))
                || (c.is_ascii_digit() && previous.is_ascii_digit());
        if !continues {
            if word.chars().nth(2).is_some() {
                visit(&word);
            }
            word.clear();
        }
        if is_letter(c) || c.is_ascii_digit() {
            word.extend(c.to_lowercase());
        } else if is_cjk(c) && is_cjk(previous) {
            visit(&format!("{previous}{c}"));
        }
        previous = c;
    }
}

fn is_letter(c: char) -> bool {
    c.is_alphabetic() && !is_cjk(c)
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        let mut words = Vec::new();
        each_word(text, |word| words.push(word.to_string()));
        words
    }

    #[test]
    fn words_split_identifiers_and_pair_chinese_characters() {
        assert_eq!(
            words("parseHttpUrl load_config2 of 256"),
            ["parse", "http", "url", "load", "config", "256"]
        );
        assert_eq!(words("读取配置"), ["读取", "取配", "配置"]);
        assert_eq!(words("Чтение файла"), ["чтение", "файла"]);
    }

    #[test]
    fn a_query_without_words_is_refused() {
        assert!(search(Path::new("."), "?? is it").is_err());
    }

    /// Questions that do not name the symbol, asked of this crate itself.
    #[test]
    fn plain_questions_find_the_file_that_answers_them() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let questions = [
            (
                "How is the share of unresolved imports turned into a banded score?",
                "hospital_score.rs",
            ),
            (
                "How many training steps fit into a time budget?",
                "perf_optimize/steps.rs",
            ),
            (
                "Where are special characters escaped before text goes into the HTML report?",
                "audit_report/render_html.rs",
            ),
            (
                "What happens when publishing fails after the analysis has already finished?",
                "authoritative_run/execution_kernel.rs",
            ),
            (
                "How is a worktree digest computed without loading all file contents at once?",
                "snapshot.rs",
            ),
            (
                "How is the prioritized list of what to fix first rendered?",
                "audit_report/render_html.rs",
            ),
        ];
        let missed = questions
            .iter()
            .filter(|(question, file)| {
                let answer = search(&source, question).unwrap();
                !answer["matches"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|found| found["path"] == *file)
            })
            .collect::<Vec<_>>();
        assert!(missed.len() <= 1, "{missed:#?}");
    }

    #[test]
    fn a_named_symbol_leads_with_its_definition() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for query in ["validate_committed_run", "who calls validate_committed_run"] {
            let answer = search(&source, query).unwrap();
            let first = &answer["matches"][0];
            assert_eq!(first["path"], "run_commit.rs", "{query}");
            assert!(
                first["text"]
                    .as_str()
                    .unwrap()
                    .contains("validate_committed_run(root"),
                "{query}"
            );
        }
    }
}
