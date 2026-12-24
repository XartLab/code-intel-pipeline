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
    assert!(search(Path::new("."), "?? -- !").is_err());
}

/// What a checkout holding just `files` answers.
fn answer(name: &str, files: &[(&str, &str)], query: &str) -> String {
    let root = std::env::temp_dir().join(format!("code-search-{}-{name}", std::process::id()));
    for (path, content) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    let answer = search(&root, query).unwrap();
    fs::remove_dir_all(&root).unwrap();
    answer
}

/// The first path in that answer.
fn leader(name: &str, files: &[(&str, &str)], query: &str) -> String {
    let answer = answer(name, files, query);
    answer.split(':').next().unwrap().to_string()
}

#[test]
fn passages_shrink_with_rank_and_the_rest_are_only_named() {
    let filler = "value = 1\n".repeat(30);
    let files = (0..20)
        .map(|index| {
            let hits = "# ledger rounding\n".repeat(20 - index);
            (format!("m{index:02}.py"), format!("{filler}{hits}{filler}"))
        })
        .collect::<Vec<_>>();
    let files = files
        .iter()
        .map(|(path, content)| (path.as_str(), content.as_str()))
        .collect::<Vec<_>>();
    let answer = answer("shrink", &files, "ledger rounding");
    let (passages, names) = answer.split_once("\n\nMore files, best first:\n").unwrap();
    let sizes = passages
        .split("\n\n")
        .map(|passage| passage.lines().count() - 1)
        .collect::<Vec<_>>();
    assert_eq!(sizes, [60, 40, 20, 20, 20, 20, 20, 20, 20, 20]);
    assert!(passages
        .split("\n\n")
        .all(|passage| passage.contains("ledger rounding")));
    assert_eq!(names.lines().count(), 5);
    assert!(!names.contains("ledger"));
}

#[test]
fn a_long_named_file_leaves_room_for_the_others() {
    let long = "timeout = 1\n".repeat(1000);
    let files = [
        ("src/config.py", long.as_str()),
        ("src/pool.py", "def release():\n    timeout = 2\n"),
    ];
    let answer = answer("room", &files, "timeout not released, see src/config.py");
    let passages = |path: &str| {
        answer
            .lines()
            .filter(|line| line.starts_with(path) && line.contains('-'))
            .count()
    };
    assert_eq!(passages("src/config.py:"), 5, "{answer}");
    assert_eq!(passages("src/pool.py:"), 1, "{answer}");
}

#[test]
fn a_shortened_passage_keeps_the_matching_lines_and_their_numbers() {
    assert_eq!(densest(&[0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0], 3), 2);
    assert_eq!(densest(&[1.0, 0.0, 0.0, 0.0, 3.0], 2), 3);
    // Two equal matches too far apart for one cut: the first, not the gap.
    assert_eq!(densest(&[0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0], 2), 0);
    assert_eq!(densest(&[0.0, 0.0], 2), 0);
    assert_eq!(densest(&[], 0), 0);
}

#[test]
fn a_search_without_a_match_says_how_much_it_covered() {
    let answer = answer("none", &[("a.py", "x = 1\n")], "ledger");
    assert_eq!(
        answer,
        "No match in 1 source files (0 skipped: not text, or over 1 MB)."
    );
}

#[test]
fn names_too_short_to_stem_are_searched_whole() {
    let files = [
        ("a.py", "radio = studio\n"),
        ("b.py", "import io\n"),
        ("c.py", "row.db_id = DB\n"),
    ];
    assert_eq!(leader("io", &files, "io"), "b.py");
    assert_eq!(leader("db", &files, "DB"), "c.py");
    assert_eq!(leader("db-id", &files, "db_id"), "c.py");
}

#[test]
fn the_code_leads_its_own_tests() {
    let files = [
        ("ledger.py", "def close(ledger):\n    ledger.total = 0\n"),
        (
            "tests/ledger.py",
            "def check(ledger):\n    ledger.total = 0\n    ledger.close()\n",
        ),
    ];
    assert_eq!(leader("tests", &files, "ledger total close"), "ledger.py");
}

#[test]
fn a_file_named_in_the_query_leads_whatever_the_path_style() {
    let files = [
        ("src/api/retry.py", "def attempt():\n    pass\n"),
        ("src/upload.py", "# upload failed, upload timeout\n"),
    ];
    for query in [
        "upload failed with a timeout in api/retry.py:12",
        r"upload failed with a timeout in C:\work\src\api\retry.py",
    ] {
        assert_eq!(
            leader("named", &files, query),
            "src/api/retry.py",
            "{query}"
        );
    }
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
            !answer
                .lines()
                .any(|line| line.starts_with(&format!("{file}:")))
        })
        .collect::<Vec<_>>();
    assert!(missed.len() <= 1, "{missed:#?}");
}

#[test]
fn a_named_symbol_leads_with_its_definition() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for query in ["validate_committed_run", "who calls validate_committed_run"] {
        let answer = search(&source, query).unwrap();
        let first = answer.split("\n\nrun_commit.rs:").next().unwrap();
        assert!(first.starts_with("run_commit.rs:"), "{query}");
        assert!(first.contains("validate_committed_run(root"), "{query}");
    }
}
