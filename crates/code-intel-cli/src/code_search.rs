//! Keyword search over the live checkout: what `get_code_context` answers with
//! unless a caller asks for the CodeGraph engine (#575).
//!
//! It needs no download, no index and no setup, so it cannot be stale. Files
//! are cut into overlapping windows and ranked with BM25 over word stems and
//! whole identifiers. Defining an identifier the query names, or being a file
//! it names, counts for more; a test counts for less than the code it tests.
//! The answer is text, not JSON: an agent pays for every escaped line break,
//! and for as long as the answer stays in its context. Nothing here decides a
//! gate.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::{hardened_git, impact_graph};

const WINDOW_LINES: usize = 60;
const STRIDE_LINES: usize = 40;
/// Lines shown of the best passage, the second, and each one after that.
const PASSAGE_LINES: [usize; 3] = [WINDOW_LINES, 40, 20];
const MAX_PASSAGES: usize = 10;
/// A long file the query names must not fill the answer by itself.
const MAX_PASSAGES_PER_FILE: usize = 5;
/// Files named after the passages, without their text.
const MAX_MORE_FILES: usize = 5;
const MAX_TEXT_CHARS: usize = 24_000;
const MAX_LINE_CHARS: usize = 400;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_FILES: usize = 50_000;
const STEM_CHARS: usize = 6;

/// A query word in the path counts as this many in the text.
const PATH_WEIGHT: u32 = 3;
/// Shares of the best text score, added for a definition or a file the query
/// names. A pasted issue names many, so neither may outrank everything else.
const DEFINITION_BONUS: f64 = 0.5;
const NAMED_FILE_BONUS: f64 = 0.5;
const TEST_FILE_FACTOR: f64 = 0.5;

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
    /// Word stems, counted first in every `counts`.
    terms: Vec<String>,
    /// Names matched whole, counted after the stems.
    identifiers: Vec<String>,
    /// Paths or bare file names mentioned in the query.
    files: Vec<String>,
}

struct Window {
    file: usize,
    start: usize,
    counts: Vec<u32>,
    words: u32,
    defines: bool,
    named: bool,
    test: bool,
}

/// `Err` means the query itself has nothing to search for.
pub(crate) fn search(repo: &Path, text: &str) -> Result<String, String> {
    let query = Query::parse(text).ok_or("query needs a word or an identifier")?;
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
    let (ranked, weights) = rank(&windows, query.width());
    let mut answer = render(repo, &files, &query, &ranked, &weights);
    if answer.is_empty() {
        answer.push(format!(
            "No match in {searched} source files ({skipped} skipped: not text, or over 1 MB)."
        ));
    }
    if truncated {
        answer.push(format!(
            "Only the first {MAX_FILES} source files were searched."
        ));
    }
    Ok(answer.join("\n\n"))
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
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>();
        let only_one = words.iter().filter(|word| word.len() > 2).count() == 1;
        // `DB` or `io` alone leaves no stem, so the word itself is searched.
        let identifiers = words
            .iter()
            .filter(|word| {
                terms.is_empty() || (word.len() > 2 && (only_one || looks_like_identifier(word)))
            })
            .map(|word| word.to_string())
            .collect::<BTreeSet<_>>();
        let files = text
            .split(|c: char| !(is_identifier_char(c) || "./\\-".contains(c)))
            .map(|name| name.replace('\\', "/"))
            .map(|name| name.trim_matches(['.', '/']).to_string())
            .filter(|name| is_source(name))
            .collect::<BTreeSet<_>>();
        (!terms.is_empty() || !identifiers.is_empty()).then(|| Self {
            terms: terms.into_iter().collect(),
            identifiers: identifiers.into_iter().collect(),
            files: files.into_iter().collect(),
        })
    }

    fn width(&self) -> usize {
        self.terms.len() + self.identifiers.len()
    }

    /// The query names this file, by its path or by any tail of it.
    fn names(&self, path: &str) -> bool {
        let is_tail = |long: &str, short: &str| {
            long.strip_suffix(short)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
        };
        self.files
            .iter()
            .any(|name| is_tail(path, name) || is_tail(name, path))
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
        let mut path_counts = vec![0; self.width()];
        let path_words = self.count(path, &mut path_counts);
        for count in &mut path_counts {
            *count *= PATH_WEIGHT;
        }
        let (named, test) = (self.names(path), impact_graph::test_file(path));
        let lines = content
            .lines()
            .map(|line| {
                let mut counts = vec![0; self.width()];
                let words = self.count(line, &mut counts);
                let defines = self.count_identifiers(line, &mut counts[self.terms.len()..]);
                (counts, words, defines)
            })
            .collect::<Vec<_>>();
        for start in (0..lines.len()).step_by(STRIDE_LINES) {
            let mut window = Window {
                file,
                start,
                counts: path_counts.clone(),
                words: path_words,
                defines: false,
                named,
                test,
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

    /// The weight of the different query words on each line.
    fn line_scores(&self, lines: &[&str], weights: &[f64]) -> Vec<f64> {
        lines
            .iter()
            .map(|line| {
                let mut counts = vec![0; self.width()];
                self.count(line, &mut counts);
                self.count_identifiers(line, &mut counts[self.terms.len()..]);
                let present = counts.iter().zip(weights).filter(|(count, _)| **count > 0);
                present.map(|(_, weight)| weight).sum()
            })
            .collect()
    }

    /// Counts whole identifiers. True when the line introduces one of them:
    /// `fn name`, `class Name`.
    fn count_identifiers(&self, line: &str, counts: &mut [u32]) -> bool {
        if !self
            .identifiers
            .iter()
            .any(|name| line.contains(name.as_str()))
        {
            return false;
        }
        let mut defines = false;
        let mut previous = "";
        for word in line
            .split(|c: char| !is_identifier_char(c))
            .filter(|word| !word.is_empty())
        {
            if let Some(index) = self.identifiers.iter().position(|name| name == word) {
                counts[index] += 1;
                defines |= DEFINING_WORDS.contains(&previous);
            }
            previous = word;
        }
        defines
    }
}

/// Matching windows by BM25, best first, and what each query word weighs.
fn rank(windows: &[Window], terms: usize) -> (Vec<&Window>, Vec<f64>) {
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
        .map(|window| {
            let length = 0.25 + 0.75 * f64::from(window.words) / average.max(1.0);
            let mut score = 0.0;
            for (count, weight) in window.counts.iter().zip(&weights) {
                let count = f64::from(*count);
                score += weight * count * 2.2 / (count + 1.2 * length);
            }
            (score, window)
        })
        .collect::<Vec<_>>();
    let best = scored.iter().map(|(score, _)| *score).fold(1.0, f64::max);
    for (score, window) in &mut scored {
        if window.defines {
            *score += best * DEFINITION_BONUS;
        }
        if window.named {
            *score += best * NAMED_FILE_BONUS;
        }
        if window.test {
            *score *= TEST_FILE_FACTOR;
        }
    }
    scored.retain(|(score, _)| *score > 0.0);
    // The sort is stable, so equal scores keep path order.
    scored.sort_by(|left, right| right.0.total_cmp(&left.0));
    let ranked = scored.into_iter().map(|(_, window)| window).collect();
    (ranked, weights)
}

/// The best passages, shorter as they rank lower, then more files by name.
fn render(
    repo: &Path,
    files: &[String],
    query: &Query,
    ranked: &[&Window],
    weights: &[f64],
) -> Vec<String> {
    let mut passages: Vec<&Window> = Vec::new();
    let mut more: Vec<&Window> = Vec::new();
    for window in ranked {
        if passages.len() < MAX_PASSAGES {
            let same_file = passages.iter().filter(|other| other.file == window.file);
            let overlaps = same_file
                .clone()
                .any(|other| other.start.abs_diff(window.start) < WINDOW_LINES);
            if !overlaps && same_file.count() < MAX_PASSAGES_PER_FILE {
                passages.push(window);
            }
        } else if more.len() == MAX_MORE_FILES {
            break;
        } else if !passages
            .iter()
            .chain(&more)
            .any(|other| other.file == window.file)
        {
            more.push(window);
        }
    }

    let mut budget = MAX_TEXT_CHARS;
    let mut answer = Vec::new();
    let mut names = Vec::new();
    for (rank, window) in passages.into_iter().enumerate() {
        let path = &files[window.file];
        let Some(content) = read_inside(repo, path) else {
            continue;
        };
        let lines = content
            .lines()
            .skip(window.start)
            .take(WINDOW_LINES)
            .collect::<Vec<_>>();
        let keep = PASSAGE_LINES[rank.min(PASSAGE_LINES.len() - 1)].min(lines.len());
        let skip = densest(&query.line_scores(&lines, weights), keep);
        let first = window.start + skip + 1;
        let mut passage = format!("{path}:{first}-{}", first + keep - 1);
        for line in &lines[skip..skip + keep] {
            passage.push('\n');
            passage.extend(line.trim_end().chars().take(MAX_LINE_CHARS));
        }
        let size = passage.chars().count();
        if size > budget {
            names.push(format!("{path}:{first}"));
            continue;
        }
        budget -= size;
        answer.push(passage);
    }
    names.extend(
        more.iter()
            .map(|window| format!("{}:{}", files[window.file], window.start + 1)),
    );
    if !names.is_empty() {
        answer.push(format!("More files, best first:\n{}", names.join("\n")));
    }
    answer
}

/// Where the `keep` neighbouring lines with the highest sum start. Moving the
/// cut a little often changes nothing; the middle of the first such run keeps
/// the matches off its edges.
fn densest(scores: &[f64], keep: usize) -> usize {
    let sums = scores
        .windows(keep.max(1))
        .map(|lines| lines.iter().sum::<f64>())
        .collect::<Vec<_>>();
    let best = sums.iter().copied().fold(0.0, f64::max);
    let first = sums.iter().position(|sum| *sum == best).unwrap_or(0);
    let run = sums.iter().skip(first).take_while(|sum| **sum == best);
    first + run.count().saturating_sub(1) / 2
}

/// A tracked path can lead out of the checkout through a linked directory.
fn read_inside(repo: &Path, path: &str) -> Option<String> {
    let root = fs::canonicalize(repo).ok()?;
    let resolved = fs::canonicalize(repo.join(path)).ok()?;
    resolved
        .starts_with(root)
        .then(|| read_source(&resolved))
        .flatten()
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
mod tests;
