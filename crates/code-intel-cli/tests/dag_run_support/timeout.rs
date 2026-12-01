use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::common::{path_tool, write_executable, TempDir};

fn slow_inventory_rg(bin: &Path) {
    let rg = path_tool("rg");
    // Keep %0 bound to the script so markers land outside the leased repo.
    #[cfg(windows)]
    write_executable(bin, "rg.cmd", &format!(
        "@echo off\r\nsetlocal EnableExtensions DisableDelayedExpansion\r\n:scan\r\nif \"%~1\"==\"!**/target/**\" goto inventory\r\nif \"%~1\"==\"\" goto snapshot\r\nshift /1\r\ngoto scan\r\n:snapshot\r\n>>\"%~dp0snapshot-forwarded\" echo %*\r\n\"{}\" %*\r\nexit /b %errorlevel%\r\n:inventory\r\necho started>\"%~dp0inventory-started\"\r\nping.exe -n 9 127.0.0.1 >nul\r\nexit /b 0\r\n",
        rg.display()
    ));
    #[cfg(unix)]
    write_executable(bin, "rg", &format!(
        "#!/bin/sh\nfor arg do\n  if [ \"$arg\" = '!**/target/**' ]; then\n    printf started > \"${{0%/*}}/inventory-started\"\n    exec /bin/sleep 8\n  fi\ndone\nprintf '%s\\n' \"$@\" >> \"${{0%/*}}/snapshot-forwarded\"\nexec '{}' \"$@\"\n",
        rg.display().to_string().replace('\'', "'\\''")
    ));
}

fn await_run(command: &mut Command, root: &Path) -> (std::process::ExitStatus, Vec<u8>, Vec<u8>) {
    let stdout = root.join("execute.stdout");
    let stderr = root.join("execute.stderr");
    let mut child = command
        .stdout(Stdio::from(fs::File::create(&stdout).unwrap()))
        .stderr(Stdio::from(fs::File::create(&stderr).unwrap()))
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return (status, fs::read(stdout).unwrap(), fs::read(stderr).unwrap());
        }
        if Instant::now() >= deadline {
            #[cfg(windows)]
            let _ = Command::new("taskkill")
                .args(["/PID", &child.id().to_string(), "/T", "/F"])
                .output();
            let _ = child.kill();
            let _ = child.wait();
            panic!("run execute exceeded the test's 30-second deadline");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub(super) fn production_run_timeout_keeps_sibling_artifact_and_commits_manifest() {
    let root_dir = TempDir::new("dag-run-timeout");
    let root = root_dir.path();
    let repo = root.join("fixture-repo");
    let source = root.join("run-source");
    let authority = root.join("authority");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::create_dir_all(&authority).unwrap();
    fs::write(repo.join("README.md"), "fixture\n").unwrap();
    fs::write(repo.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    slow_inventory_rg(&bin);
    let built = Path::new(env!("CARGO_BIN_EXE_code-intel"));
    let binary = bin.join(built.file_name().unwrap());
    fs::copy(built, &binary).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let mut command = crate::common::cli_at(&binary);
    command
        .env("PATH", path)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["run", "execute", "--repo"])
        .arg(&repo)
        .arg("--out")
        .arg(&source)
        .arg("--authority-root")
        .arg(&authority)
        .args([
            "--final-name",
            "timeout-run",
            "--profile",
            "offline",
            "--skip-sentrux",
            "true",
            "--max-concurrency",
            "2",
            "--node-timeout",
            "4",
        ])
        .args(["--doctor-require-repowise", "false"]);
    let (status, stdout, stderr) = await_run(&mut command, root);
    assert_eq!(
        status.code(),
        Some(71),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
    assert!(bin.join("inventory-started").is_file());
    let forwarded = fs::read_to_string(bin.join("snapshot-forwarded")).unwrap();
    assert!(forwarded.contains("--files"), "{forwarded}");
    assert!(forwarded.contains("--no-ignore-exclude"), "{forwarded}");
    assert!(!forwarded.contains("!**/target/**"), "{forwarded}");
    let execution: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(execution["outcome"], "timeout");
    let timeouts = execution["failures"]["timeout"].as_array().unwrap();
    assert_eq!(timeouts.len(), 1);
    assert_eq!(timeouts[0]["node"], "inventory.rg");
    assert!(execution["failures"]["process"]
        .as_array()
        .unwrap()
        .is_empty());
    let manifest = &execution["manifest"];
    let timeout = &manifest["nodes"]["inventory.rg"];
    assert_eq!(timeout["status"], "timeout");
    let diagnostic = timeout["diagnostic"].as_str().unwrap();
    assert!(diagnostic.contains("inventory.rg"));
    assert!(diagnostic.contains("configured timeout limit: 4000ms"));
    assert!(diagnostic.contains("actual elapsed"));

    assert_eq!(manifest["nodes"]["repo.snapshot"]["status"], "succeeded");
    assert_eq!(manifest["nodes"]["doctor"]["status"], "succeeded");
    assert!(source.join("repo.snapshot/snapshot.json").is_file());
    let publication = PathBuf::from(execution["publication"]["path"].as_str().unwrap());
    assert!(publication.join("run-complete.json").is_file());
    let marker: Value =
        serde_json::from_slice(&fs::read(publication.join("run-complete.json")).unwrap()).unwrap();
    let published_manifest = publication.join(marker["manifest"]["path"].as_str().unwrap());
    let published: Value = serde_json::from_slice(&fs::read(published_manifest).unwrap()).unwrap();
    assert_eq!(published["nodes"]["inventory.rg"]["status"], "timeout");
}
