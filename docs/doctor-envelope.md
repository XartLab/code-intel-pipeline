# Doctor envelope contract

`code-intel doctor bootstrap --repo-path . --no-require-repowise --json`
checks environment readiness. `code-intel doctor --json` reports `ok`,
`artifactRoot`, and `artifactRootExists` for the artifact directory.

## Bootstrap and setup

Bootstrap checks the Sentrux engine linked into the running CLI. The text
output lists `sentrux-builtin` and marks `sentrux-external` as `NOT PROBED`.
The JSON output uses `code-intel-doctor-bootstrap-observation.v2` and keeps
`invocationIdentity`, including the caller's `--nonce` if supplied.
`checks.sentrux.builtin.found` reports the linked engine. The fixed value
`checks.sentrux.external.status = "not_probed"` means bootstrap neither looks
for nor starts external Sentrux. Bootstrap v2 drops `checks.sentrux.core`,
`checks.sentrux.pro`, and the Sentrux row in `checks.tools`. For tools the
command still looks up, such as Repowise, `found: false` means lookup failed.
`checks.graphProvider` continues to report where the packaged CLI was found.

`code-intel setup --json` keeps the `code-intel-setup.v1` envelope and nests
bootstrap v2 at `doctor.observation`. Readers select the nested contract by
`doctor.observation.schema`. `actions` determine the top-level `ok` and exit
code. `doctor.ok`, `missing`, `installHints`, and `pathRefresh` remain available.
`code-intel setup --skip-doctor --json` reports `doctor.skipped = true`.

## Snapshot-bound A01 observations

`code-intel capability exec doctor` consumes one verified A03
`repository.snapshot` Artifact Ref. It writes `doctor.observation` using
`code-intel-doctor-observation.v2` in both the payload and `artifactSchema`.
The A01 request still uses `contractVersion: 1`, and the result still uses
`code-intel-capability-result.v1`. The new payload
binds `bootstrap.schema` to raw bootstrap v2 and stores a digest of the
environment policy. It excludes paths and command output.

The `sentrux` provider row describes the built-in engine. Its
presence/readiness/conformance fields are `present/ready/conforming` when
available, and `missing/unavailable/not_evaluated` when unavailable.
`admissibility` remains `not_evaluated` and `engineeringFacts` remains empty.
Bootstrap and manifest readiness are independent. A valid observation stays
available on a completed domain failure with `exitCode: 10`. Invalid Artifact
Refs and unreadable manifests fail the capability contract or runtime.

The candidate reader accepts the published [v1 schema](../orchestration/schemas/code-intel-doctor-observation.v1.schema.json)
and [v2 schema](../orchestration/schemas/code-intel-doctor-observation.v2.schema.json).
The reader checks the Artifact Ref schema, payload schema, nested bootstrap
version, content digest and snapshot binding before admitting the observation.

## Migrate callers

| Existing caller | Replacement |
| --- | --- |
| `code-intel doctor bootstrap --require-provider-conformance --json` | `code-intel doctor bootstrap --repo-path . --no-require-repowise --json`. Read `ok`, `checks.sentrux.builtin.found` and `checks.sentrux.external.status`. Use `--require-repowise` if the caller needs Repowise. |
| `SENTRUX_AUTO_PRO` | Remove the setting. Use `code-intel sentrux gate <scope> --json` for the native structural gate. |
| Explicit external gate/check | `code-intel capability exec provider.sentrux-adapt --request <request.json> --out <staging-dir> --artifact-root <snapshot-root>`. Set `options.toolPathPrefix` to the external tool directory and pass a verified A03 snapshot. The external process must return matching typed gate/check results. |
| `code-intel run execute --profile strict` | Keep `--profile strict` and the existing structural policy and baseline. |
| Published v0.7.1 installer copies | Keep the v0.7.1 script paired with the v0.7.1 package. For a release with native setup, use the `skills/code-intel-pipeline/scripts/bootstrap.py` shipped with that release, pinned with `--version <tag>`, or run `code-intel setup --release-root <extracted-release> --json`. |

New bootstrap binaries reject `--require-provider-conformance` with exit 65,
an argument error on stderr, and empty stdout. The in-repo CI caller, bundled
Python installer, and committed artifact readers use the new contract. Copies
of scripts and unregistered callers outside the repository may still require
the old fields or flag. The migration inventory covers the fixed main tree,
published assets, and accessible GitHub code-search results, with no complete
inventory of private repositories or local automation.

Before writing v2 into a shared authority root, deploy a reader that accepts
both versions for every caller of that root. Keep older CLI and installer
versions paired with their own packages and use separate authority roots until
their readers are upgraded. Existing v1 objects are read in place.

## Migration evidence

The `tests/fixtures/doctor-observation-v1.zip` archive contains an unmodified
committed offline run from the Windows package built at `f5943e6bae3f809044badd557e2277028fc2e8c1`.
The producer package SHA-256 is `063c536d359f16ab894d4b70e52257a4602205739f096ba4f877a013da0339bb`.
The original reader queried `historical-v1` successfully and returned doctor
object `e32e6726c421524e4b94f4ac3968b289e79b19fcb203d326dcf72522b725c966`.
Candidate CI queries this archive and a separate v2 run through the installed
candidate binary. [Fixed-main CI](https://github.com/XartLab/code-intel-pipeline/actions/runs/46686646168)

The published v0.7.1 Windows ZIP hashes to
`72b56bffacda177c39467158b8265ec0d5760805c42a18a85c947a6b0ae85ed4`.
Its bundled installer script is byte-identical to the script at the release
commit `4cb97bae95796c0756a56b1075238b61d7bc4d16` and the ZIP contains the four
legacy entry points that script checks. The tagged release jobs passed their
package validation and the Windows job passed portable install and doctor.
The raw job logs are unavailable. The old script/package comparison is
read-only historical evidence. [Release](https://github.com/XartLab/code-intel-pipeline/releases/tag/v0.7.1) · [Tagged release CI](https://github.com/XartLab/code-intel-pipeline/actions/runs/31242088261)

The candidate CI step `Installed doctor and observation migration` installs
the candidate package with the candidate Python script and with the fixed-main
Python script. It checks the package digest, setup v1, nested bootstrap v2,
actions, `installHints`, and `pathRefresh`. The fixed-main script case uses a
controlled PATH with missing `rg` to check the install hint reaches the caller.
The PR verification record identifies the candidate SHA and per-platform job
results. Operator deployment and public release are separate operations.
