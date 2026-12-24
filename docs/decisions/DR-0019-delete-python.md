# DR-0019: Delete all Python maintenance code; the Rust CLI is the only maintained implementation

Status: active
Date: 2026-12-21

Decision: Every Python file that maintains this repository is removed, and `code-intel` (Rust) takes over its work. That covers CI helpers, the skill bootstrap, repository and skill validation tests, the eval harness, and the one-off scripts. Python stays only as analysis input: `eval/fixtures/repo/sample.py` and `other.py` are fixtures that the Rust tool analyses, and they are not maintained code. Removal runs in phases (Order below). Each phase leaves CI green and the last phase deletes Python.

## Authority and scope

The owner decided this on 2026-12-21 ("把 Code Intel Pipeline 里面关于 Python 的东西全部删掉，只维护 Rust 版本"; for the replacement, "A 用 Rust 重写"). Tracked in #541.

This supersedes DR-0018 only where DR-0018 chose Python as the replacement for PowerShell:

- `.github/scripts/ci.py` as the shared CI helper ("only Python's standard library") — its work moves into `code-intel` subcommands.
- `test_repository_layout.py` as the enforcement point for the no-PowerShell rule — the same assertions move to a Rust test.

Everything else in DR-0018 stands: no PowerShell, no compatibility shims, no parity harnesses. Work that must stay in CI shell form uses `bash`, never Python.

It does not relax behavioural coverage. When a Python test is the only check of a behaviour that still exists, that behaviour gets a Rust test before the Python test is deleted.

## Why

- **Two runtimes.** 23 `.py` files plus `requirements-ci.txt` keep a second language, `setup-python` in five workflow steps and a second set of pinned versions alive. `orchestration/toolchain-versions.v1.json` reads the ast-grep version out of a line in `ci.py`.
- **Python is on the critical path.** `ci.py` (690 lines: `secret-guard`, `install-tool`) is called by `ci.yml`, `release.yml`, `pr-gate.yml` and `codegraph-conformance.yml`. `bootstrap.py` (819 lines) is the command in `SKILL.md`. `test_repository_layout.py` and `test_skill_package.py` gate CI, release and `factory/checks.sh`.
- **It contradicts the language direction.** AGENTS.md already says production CLI, orchestration, artifact and policy work is Rust. The Python parts were the exception DR-0018 introduced to get rid of PowerShell, and the owner has now closed that exception.

Counterfactual: keeping Python means every toolchain bump touches two ecosystems, and a Rust-only contributor cannot run or change the CI gates.

## Order (must hold)

1. **This record**, the DR index and the AGENTS.md language rule. No code.
2. **CI helpers:** `code-intel ci secret-guard` and `ci install-tool` (pinned tool downloads with checksum verification), then the four workflows call them and drop `setup-python`. `toolchain-versions` and its digest pins move to the new source in the same PR.
3. **Bootstrap:** the Rust `setup`/bootstrap path replaces `bootstrap.py`; `SKILL.md`, both READMEs, `tests/setup.rs` and the docs follow. The DR-0001 install-smoke gate must cover the change.
4. **Validation tests:** repository layout, skill package, skill attestation, YAML frontmatter, sentrux capability tests, runtime repowise fixture checks become Rust tests. `factory/checks.sh` and `factory/config.json` point at them.
5. **Eval and one-off scripts:** the eval harness, `http_capture_*`, `doctor_migration.py`, `Run-ScopedRepowiseDocs.py` and `test-scoped-repowise-validator.py` are ported or, if nothing still calls them, deleted with the reason recorded in the PR.
6. **Delete:** all remaining `.py` files except the two fixtures, and `requirements-ci.txt`. Re-sync the `orchestration/**/*.json` pins once, after every other edit, by literal string replacement (AGENTS.md).

Each step is its own PR (`Closes`/`Refs #541`). Steps 2-5 may run in parallel when they touch different files.

## Enforcement

- **During steps 2-5:** review convention, tracked in #541.
- **After step 6:** a Rust test asserts that the only tracked `*.py` files are under `eval/fixtures/`, that `requirements-ci.txt` and any `pyproject.toml`/`setup.py` do not exist, and that no file under `.github/` contains `setup-python` or a `python`/`python3` invocation.
- **Until then:** AGENTS.md forbids adding new `.py` files. This is convention only.
- **Verification host:** this checkout's host cannot compile (DR-0013); each step's Rust is verified in CI.
