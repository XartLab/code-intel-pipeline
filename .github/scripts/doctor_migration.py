"""Verify installed doctor contracts and committed v1/v2 reads for #532."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

from ci import EXE, ROOT, fail, read_json, run, sha256

BASE = "f5943e6bae3f809044badd557e2277028fc2e8c1"
BOOTSTRAP = "skills/code-intel-pipeline/scripts/bootstrap.py"
HISTORICAL_RUN = ROOT / "tests/fixtures/doctor-observation-v1.zip"
HISTORICAL_RUN_SHA = "e55713fb0536da451f7bac6e9e8dbf5ea58d33ccbd5e6c258859524896d48b52"
RAW_SCHEMA = "code-intel-doctor-bootstrap-observation.v2"


def checked_document(command: list[str], **kwargs) -> dict:
    completed = run(command, capture_output=True, timeout=120, **kwargs)
    if completed.returncode != 0:
        fail(f"exit {completed.returncode}: {completed.stdout[-2000:]}\n{completed.stderr[-2000:]}")
    print("exit 0", flush=True)
    return json.loads(completed.stdout)


def verify_raw(observation: dict) -> None:
    if observation.get("schema") != RAW_SCHEMA:
        fail(f"unexpected raw bootstrap schema: {observation.get('schema')}")
    checks = observation["checks"]
    if checks["sentrux"] != {"builtin": {"found": True}, "external": {"status": "not_probed"}}:
        fail(f"unexpected Sentrux observation: {checks['sentrux']}")
    if any(tool["name"] == "sentrux" for tool in checks["tools"]):
        fail("raw bootstrap described external Sentrux as a probed tool")


def verify_install(report: dict, digest: str, pair: str, *, tools_missing: bool) -> Path:
    setup = report["setup"]
    doctor = setup["doctor"]
    verify_raw(doctor["observation"])
    if (
        report["status"] != "installed"
        or report["sha256"] != digest
        or setup["schema"] != "code-intel-setup.v1"
        or setup["ok"] is not True
        or doctor["ok"] is not (not tools_missing)
        or not any(action["name"] == "binary" and action["status"] == "installed" for action in setup["actions"])
        or report["missing_tools"] != doctor["installHints"]
        or not isinstance(doctor["installHints"], list)
        or not isinstance(setup["pathRefresh"], str)
        or not setup["pathRefresh"]
        or report["path_refresh"] != setup["pathRefresh"]
    ):
        fail(f"unexpected installation report for {pair}")
    if tools_missing and not any(hint["tool"] == "rg" and hint["install"] for hint in doctor["installHints"]):
        fail("baseline bootstrap did not forward the candidate's missing-rg install hint")
    print(f"{pair} package sha256={digest} setup=v1 raw=v2 doctor.ok={doctor['ok']} "
          f"actions={len(setup['actions'])} installHints={len(doctor['installHints'])} pathRefresh=present")
    return Path(report["release_root"])


def verify_read(binary: Path, authority: Path, repo: str, name: str, version: str) -> None:
    schema = f"code-intel-doctor-observation.{version}"
    query = checked_document([
        str(binary), "artifact", "query", "--artifact-root", str(authority), "--repo", repo,
        "--type", "doctor.observation", "--artifact-schema", schema,
    ])
    matches = query["matches"]
    if query["run"] != name or query["authority"]["status"] != "committed" or len(matches) != 1:
        fail(f"candidate did not verify the committed {name} observation: {query}")
    reference = matches[0]["artifactRef"]
    payload_path = authority / repo / name / reference["path"]
    payload = read_json(payload_path)
    if (
        reference["artifactSchema"] != schema
        or payload["schema"] != schema
        or payload["bootstrap"]["schema"] != f"code-intel-doctor-bootstrap-observation.{version}"
        or not payload["bootstrap"]["ready"]
        or payload["snapshotIdentity"] != reference["consumedSnapshotIdentity"]
        or reference["consumedSnapshotIdentity"] != query["snapshotIdentity"]
        or sha256(payload_path) != reference["sha256"]
    ):
        fail(f"committed {name} failed schema, snapshot or content verification")
    print(f"verified {name} {schema} sha256={reference['sha256']} snapshot={query['snapshotIdentity']}")


def verify_migration(zip_path: Path, report_path: Path, tag: str) -> None:
    digest = sha256(zip_path)
    release_root = verify_install(read_json(report_path), digest, "candidate script + candidate package", tools_missing=False)
    binary = release_root / "bin" / f"code-intel{EXE}"
    doctor = checked_document(["code-intel", "doctor", "bootstrap", "--repo-path", ".", "--no-require-repowise", "--json"])
    verify_raw(doctor)
    if doctor["ok"] is not True or not doctor["invocationIdentity"]["id"]:
        fail("installed doctor bootstrap did not report readiness and invocation identity")
    print("installed doctor bootstrap raw=v2 ok=true builtin=true external=not_probed")

    with tempfile.TemporaryDirectory(prefix="doctor-migration-") as directory:
        work = Path(directory)
        authority = work / "authority"
        if sha256(HISTORICAL_RUN) != HISTORICAL_RUN_SHA:
            fail("historical v1 run archive differs from its captured bytes")
        with zipfile.ZipFile(HISTORICAL_RUN) as archive:
            archive.extractall(authority)
        verify_read(binary, authority, "doctor-fixture", "historical-v1", "v1")

        repo = work / "doctor-candidate"
        (repo / "src").mkdir(parents=True)
        (repo / "src/lib.rs").write_text("pub fn fixture() {}\n", encoding="utf-8")
        execution = checked_document([
            str(binary), "run", "execute", "--repo", str(repo), "--out", str(work / "staging"),
            "--authority-root", str(authority), "--final-name", "candidate-v2", "--profile", "offline",
            "--doctor-require-repowise", "false", "--manifest", str(release_root / "orchestration/integrations.json"),
        ])
        if execution["publication"]["status"] != "committed":
            fail("candidate run was not committed")
        verify_read(binary, authority, repo.name, "candidate-v2", "v2")

        script = work / "baseline-bootstrap.py"
        script.write_bytes(subprocess.check_output(["git", "show", f"{BASE}:{BOOTSTRAP}"], cwd=ROOT))
        print(f"baseline script commit={BASE} sha256={sha256(script)}")
        home = work / "home"
        home.mkdir()
        empty_path = work / "empty-path"
        empty_path.mkdir()
        environment = {name: value for name, value in os.environ.items() if not name.startswith("CODE_INTEL_")}
        environment.update({"HOME": str(home), "USERPROFILE": str(home), "LOCALAPPDATA": str(home / "AppData"),
                            "XDG_CONFIG_HOME": str(home / ".config"), "XDG_DATA_HOME": str(home / ".local/share"),
                            "PATH": str(empty_path)})
        prior_script = checked_document([
            sys.executable, str(script), "--local-asset", str(zip_path), "--version", tag,
            "--repo-path", str(ROOT), "--install-root", str(work / "release"), "--json",
        ], env=environment)
        verify_install(prior_script, digest, "fixed baseline script + candidate package", tools_missing=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--zip", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--tag", required=True)
    arguments = parser.parse_args()
    verify_migration(arguments.zip.resolve(), arguments.report.resolve(), arguments.tag)


if __name__ == "__main__":
    main()
