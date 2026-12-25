//! A directory that is known to accept new children before work depends on it.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::ensure_directory;

/// `ensure_directory`, plus proof that new directories can be made inside the
/// result. An existing directory reached through a link onto another volume
/// passes `ensure_directory` and still refuses every new child (#593), so the
/// path returned is the real one whenever only that one works.
pub(crate) fn writable_directory(path: &Path) -> std::io::Result<PathBuf> {
    writable_directory_with(path, create_probe_directory)
}

fn writable_directory_with(
    path: &Path,
    probe: impl Fn(&Path) -> std::io::Result<()>,
) -> std::io::Result<PathBuf> {
    let directory = ensure_directory(path)?;
    if probe(&directory).is_ok() {
        return Ok(directory);
    }
    let resolved = fs::canonicalize(&directory)?;
    probe(&resolved)?;
    Ok(resolved)
}

/// The leading dot keeps a probe left behind by a killed process out of the
/// run index, which reads such names as staging.
fn create_probe_directory(directory: &Path) -> std::io::Result<()> {
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let probe = directory.join(format!(
        ".write-probe-{}-{nanos}-{sequence}",
        std::process::id()
    ));
    fs::create_dir(&probe)?;
    let _ = fs::remove_dir(&probe);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writable_directory_keeps_the_given_path_and_leaves_nothing_behind() {
        let dir = crate::test_support::unique_temp_dir("writable-directory");
        let target = dir.join("fixture-repo");

        assert_eq!(writable_directory(&target).unwrap(), target);
        assert_eq!(writable_directory(&target).unwrap(), target);
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    /// Issue #593: the directory exists, and only its real path accepts new
    /// children. The link quirk cannot be produced on demand (see
    /// `artifacts_tests.rs`), so the probe stands in for it.
    #[test]
    fn writable_directory_switches_to_the_real_path_when_the_given_one_refuses_children() {
        let dir = crate::test_support::unique_temp_dir("writable-directory-real-path");
        fs::create_dir_all(dir.join("side")).unwrap();
        fs::create_dir_all(dir.join("fixture-repo")).unwrap();
        let given = dir.join("side").join("..").join("fixture-repo");
        let real = fs::canonicalize(&given).unwrap();
        let refused = || std::io::Error::from(std::io::ErrorKind::AlreadyExists);

        let only_real = |path: &Path| if path == real { Ok(()) } else { Err(refused()) };
        let resolved = writable_directory_with(&given, only_real);
        assert_eq!(resolved.unwrap(), real);
        assert!(writable_directory_with(&given, |_| Err(refused())).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
