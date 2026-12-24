//! The files that belong to a repository, for steps that count or inspect them.
//!
//! Walking the directory instead reads everything Git ignores too. A checkout
//! with virtual environments and worktrees inside it held 1.2 million files
//! for 3 800 tracked ones, which cost minutes and counted other people's code.

use std::{fs, path::Path};

#[path = "hardened_git.rs"]
mod hardened_git;

/// Without Git nothing says what is ignored, so these are left out by name.
const DEPENDENCY_DIRS: &[&str] = &[
    ".git",
    ".venv",
    "__pycache__",
    "node_modules",
    "target",
    "venv",
];

/// Paths relative to `repo`, with `/` separators and sorted: tracked files plus
/// new ones Git does not ignore. Links, submodules and deleted files are left
/// out. Without Git, every file outside dependency directories.
pub(crate) fn list(repo: &Path) -> Vec<String> {
    let mut files = listed_by_git(repo).unwrap_or_else(|| {
        let mut files = Vec::new();
        walk(repo, "", &mut files);
        files
    });
    files.sort();
    files.dedup();
    files
}

/// `None` when Git cannot answer, or answers nothing because `repo` lies in a
/// directory that an outer repository ignores.
fn listed_by_git(repo: &Path) -> Option<Vec<String>> {
    let output = hardened_git::command(repo)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output()
        .ok()
        .filter(|output| output.status.success() && !output.stdout.is_empty())?;
    Some(
        String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter(|path| !path.is_empty())
            .filter(|path| {
                fs::symlink_metadata(repo.join(path)).is_ok_and(|metadata| metadata.is_file())
            })
            .map(str::to_string)
            .collect(),
    )
}

fn walk(directory: &Path, prefix: &str, files: &mut Vec<String>) {
    for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
        let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else {
            continue;
        };
        let path = format!("{prefix}{name}");
        if kind.is_file() {
            files.push(path);
        } else if kind.is_dir() && !DEPENDENCY_DIRS.contains(&name.as_str()) {
            walk(&entry.path(), &format!("{path}/"), files);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_directories_are_left_out() {
        let root = std::env::temp_dir().join(format!(
            "repository-files-{}-{}",
            std::process::id(),
            module_path!().replace("::", "-")
        ));
        let _ = fs::remove_dir_all(&root);
        for directory in ["src", ".envs/lib", ".venv/lib"] {
            fs::create_dir_all(root.join(directory)).unwrap();
            fs::write(root.join(directory).join("a.py"), "x = 1\n").unwrap();
        }
        assert_eq!(list(&root), [".envs/lib/a.py", "src/a.py"]);

        let git = |args: &[&str]| {
            let output = hardened_git::command(&root).args(args).output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        fs::write(root.join(".gitignore"), ".envs/\n.venv/\n").unwrap();
        git(&["add", "-A"]);
        fs::write(root.join("src/new.py"), "y = 2\n").unwrap();
        assert_eq!(list(&root), [".gitignore", "src/a.py", "src/new.py"]);
        fs::remove_file(root.join("src/a.py")).unwrap();
        assert_eq!(list(&root), [".gitignore", "src/new.py"]);
        let _ = fs::remove_dir_all(root);
    }
}
