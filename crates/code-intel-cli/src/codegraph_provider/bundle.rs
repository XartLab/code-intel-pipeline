//! The reviewed CodeGraph engine, installed by `code-intel` for itself.
//!
//! The archives come from the npm registry, but trust does not: size and
//! SHA-512 of every platform package are pinned here, so a changed registry
//! answer fails instead of installing. Nothing from the package is executed
//! during installation, and the user's own npm packages are never touched.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha512};

use crate::doctor_bootstrap::paths;

pub(crate) const VERSION: &str = "1.6.7";
/// Upper bound on what one archive may unpack to; the largest is 310 MB.
const MAX_UNPACKED: u64 = 512 * 1024 * 1024;
const DOWNLOAD_DEADLINE: Duration = Duration::from_secs(900);

#[derive(Clone, Copy)]
pub(crate) struct Package {
    name: &'static str,
    pub size: u64,
    sha512: &'static str,
}

const PACKAGES: [Package; 6] = [
    Package { name: "codegraph-win32-x64", size: 56_216_613, sha512: "dec26883a807e839ff69080ae85bacee96c7d2bf3e8c60b32088e98910f24d6645b38089d0c5ffcc3f4b4b77e6cc0dab4f273851fae8a6f487088576d1d3c75b" },
    Package { name: "codegraph-win32-arm64", size: 52_155_093, sha512: "b27efc5320d6c18bb2d47b0f1656a4b1ba7d7e3757a780e997ec8f0f6d9efa55c51f6b1e688a84246bcaa98849bb11ddfab9d8bf255a9366cd516fa72c32109a" },
    Package { name: "codegraph-linux-x64", size: 65_992_493, sha512: "f5aafb8920dc4f0bcf097cc1d946117ec67e8beb0b4ac4393f4dcfcd7b3164a01e90749f19c1d323e8fd7d529d4242b33a1eb2ed9531467090b400dc2e81e7e4" },
    Package { name: "codegraph-linux-arm64", size: 65_822_203, sha512: "0bcb95a1af0d8d3330df8fe85c88624630a7a176faec13c64637cba654645ed957b4d73e699e0755678ebfc56b487d26c7c755a991af1f018e6178995915eb11" },
    Package { name: "codegraph-darwin-x64", size: 61_789_602, sha512: "8464f2e9b746f11579ce5cfae201d73633289358bd008331c3e24109595a6df50f64394c0c19fcddabdcb49e68a8b3f8c1202bd10148ae7064134f24b26bd8a2" },
    Package { name: "codegraph-darwin-arm64", size: 60_805_833, sha512: "8565a3e7fa73e69994d950251872296055370079d55830da940b389266a49bac21bed9ff2edc0aa7c5b639adcb7b0c824da91ccb069837de38760a85e8a825a8" },
];

pub(crate) enum Installed {
    Now(PathBuf),
    Already(PathBuf),
}

/// The package for the platform this binary was built for, if upstream has one.
pub(crate) fn package() -> Option<Package> {
    let os = match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    let name = format!("codegraph-{os}-{arch}");
    PACKAGES.into_iter().find(|package| package.name == name)
}

fn directory() -> PathBuf {
    let platform = match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        _ => "linux",
    };
    paths::data_root(platform, &paths::home_directory())
        .join("engines")
        .join(format!("codegraph-{VERSION}"))
}

fn launcher(root: &Path) -> PathBuf {
    root.join("bin").join(if cfg!(windows) {
        "codegraph.cmd"
    } else {
        "codegraph"
    })
}

/// The launcher `install` put in place. The directory appears by one rename
/// after a complete, verified extraction, so its presence is the proof.
pub(crate) fn installed_launcher() -> Option<PathBuf> {
    Some(launcher(&directory())).filter(|path| path.is_file())
}

pub(crate) fn install() -> Result<Installed, String> {
    if let Some(path) = installed_launcher() {
        return Ok(Installed::Already(path));
    }
    let package = package().ok_or("CodeGraph publishes no engine for this platform")?;
    let destination = directory();
    let engines = destination
        .parent()
        .ok_or("engine directory has no parent")?;
    // One installer at a time; the lock ends with its process.
    let _lock = fs::create_dir_all(engines)
        .and_then(|()| fs::File::create(engines.join(".lock")))
        .and_then(|file| file.lock().map(|()| file))
        .map_err(|error| format!("lock {}: {error}", engines.display()))?;
    if let Some(path) = installed_launcher() {
        return Ok(Installed::Already(path));
    }
    // stderr, so `--json` output stays one document.
    eprintln!(
        "Downloading the CodeGraph {VERSION} engine ({} MB)...",
        package.size / 1_000_000
    );
    let archive = download(&package)?;
    install_archive(&archive, &package, &destination)?;
    Ok(Installed::Now(launcher(&destination)))
}

fn download(package: &Package) -> Result<Vec<u8>, String> {
    let url = format!(
        "https://registry.npmjs.org/@colbymchenry/{name}/-/{name}-{VERSION}.tgz",
        name = package.name
    );
    let client = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_global(Some(DOWNLOAD_DEADLINE))
        .build()
        .new_agent();
    let response = client
        .get(&url)
        .call()
        .map_err(|error| format!("download {url}: {error}"))?;
    let mut bytes = Vec::with_capacity(package.size as usize);
    // One byte over the pinned size is enough to know the archive is wrong.
    response
        .into_body()
        .into_reader()
        .take(package.size + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("download {url}: {error}"))?;
    Ok(bytes)
}

fn install_archive(bytes: &[u8], package: &Package, destination: &Path) -> Result<(), String> {
    verify(bytes, package)?;
    let parent = destination
        .parent()
        .ok_or("engine directory has no parent")?;
    // A fixed name, so the next install clears what a killed one left.
    let staging = parent.join(".codegraph-staging");
    let _ = fs::remove_dir_all(&staging);
    let result = unpack(bytes, &staging).and_then(|()| {
        if !launcher(&staging).is_file() {
            return Err("the CodeGraph archive has no launcher".to_string());
        }
        if destination.exists() {
            fs::remove_dir_all(destination)
                .map_err(|error| format!("replace {}: {error}", destination.display()))?;
        }
        fs::rename(&staging, destination)
            .map_err(|error| format!("install {}: {error}", destination.display()))
    });
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn verify(bytes: &[u8], package: &Package) -> Result<(), String> {
    let digest = Sha512::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    if bytes.len() as u64 != package.size || digest != package.sha512 {
        return Err(format!(
            "{} {VERSION} does not match the reviewed archive; nothing was installed",
            package.name
        ));
    }
    Ok(())
}

/// Unpack `package/**` into `root`: regular files and directories only.
fn unpack(bytes: &[u8], root: &Path) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("unpack CodeGraph: {error}");
    fs::create_dir_all(root).map_err(failed)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    let mut unpacked = 0u64;
    for entry in archive.entries().map_err(failed)? {
        let mut entry = entry.map_err(failed)?;
        let path = entry.path().map_err(failed)?.into_owned();
        let relative = path
            .strip_prefix("package")
            .ok()
            .filter(|path| {
                path.components()
                    .all(|part| matches!(part, Component::Normal(_)))
            })
            .ok_or_else(|| format!("unpack CodeGraph: unexpected path {}", path.display()))?;
        let kind = entry.header().entry_type();
        if !kind.is_file() && !kind.is_dir() {
            return Err(format!(
                "unpack CodeGraph: {} is not a regular file",
                path.display()
            ));
        }
        unpacked = unpacked.saturating_add(entry.size());
        if unpacked > MAX_UNPACKED {
            return Err("unpack CodeGraph: archive is larger than expected".into());
        }
        let target = root.join(relative);
        if kind.is_dir() {
            fs::create_dir_all(&target).map_err(failed)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(failed)?;
        }
        // Keeps the execute bit of the launcher and the bundled Node.
        entry.unpack(&target).map_err(failed)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(entries: &[(&str, tar::EntryType)]) -> Vec<u8> {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut builder = tar::Builder::new(encoder);
        for (path, kind) in entries {
            let mut header = tar::Header::new_gnu();
            // Written raw: the builder itself refuses the paths under test.
            header.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
            header.set_entry_type(*kind);
            header.set_mode(0o755);
            header.set_size(if kind.is_file() { 4 } else { 0 });
            header.set_cksum();
            let body: &[u8] = if kind.is_file() { b"body" } else { b"" };
            builder.append(&header, body).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn pinned(bytes: &[u8]) -> Package {
        let digest = Sha512::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        Package {
            name: "codegraph-test",
            size: bytes.len() as u64,
            sha512: Box::leak(digest.into_boxed_str()),
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("code-intel-bundle-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    const LAUNCHER: &str = if cfg!(windows) {
        "package/bin/codegraph.cmd"
    } else {
        "package/bin/codegraph"
    };

    #[test]
    fn every_pin_is_a_sha512_and_this_platform_has_one() {
        for package in PACKAGES {
            assert_eq!(package.sha512.len(), 128, "{}", package.name);
            assert!(package.sha512.bytes().all(|byte| byte.is_ascii_hexdigit()));
        }
        assert!(package().is_some());
    }

    #[test]
    fn a_verified_archive_replaces_an_incomplete_install() {
        let root = scratch("ok");
        let destination = root.join("engine");
        fs::create_dir_all(destination.join("leftover")).unwrap();
        let bytes = archive(&[(LAUNCHER, tar::EntryType::Regular)]);
        install_archive(&bytes, &pinned(&bytes), &destination).unwrap();
        assert!(launcher(&destination).is_file());
        assert!(!destination.join("leftover").exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_changed_archive_installs_nothing() {
        let root = scratch("changed");
        let bytes = archive(&[(LAUNCHER, tar::EntryType::Regular)]);
        let package = pinned(&bytes);
        let mut changed = bytes.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert!(install_archive(&changed, &package, &root.join("engine")).is_err());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn escaping_paths_and_links_are_refused_and_leave_nothing() {
        for entry in [
            ("package/../../escape", tar::EntryType::Regular),
            ("outside", tar::EntryType::Regular),
            ("/package/absolute", tar::EntryType::Regular),
            ("package/link", tar::EntryType::Symlink),
            ("package/hard", tar::EntryType::Link),
        ] {
            let root = scratch("unsafe");
            let bytes = archive(&[(LAUNCHER, tar::EntryType::Regular), entry]);
            let result = install_archive(&bytes, &pinned(&bytes), &root.join("engine"));
            assert!(result.is_err(), "{}", entry.0);
            assert_eq!(fs::read_dir(&root).unwrap().count(), 0, "{}", entry.0);
            fs::remove_dir_all(root).unwrap();
        }
    }
}
