//! Explicit, advisory CodeGraph boundary. Rust owns input identity, cache
//! freshness and A04 admission; the installed engine owns all graph semantics.
pub(crate) mod bundle;
mod parser;
mod process;
mod scope;
mod storage;
#[path = "../tool_path.rs"]
mod tool_path;

use std::fs;
use std::path::Path;
use std::process::Output;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use parser::Request;
use process::Engine;

pub(crate) const INSTALL_COMMAND: &str = "code-intel provider codegraph install";

/// Set to `off` to keep default runs from touching the index.
const REFRESH_VARIABLE: &str = "CODE_INTEL_CODEGRAPH_REFRESH";
/// Everything a default run may spend on the index, over all engine calls.
const REFRESH_BUDGET: Duration = Duration::from_secs(300);

/// Bring the repository's index up to date, building it when `sync` cannot.
/// `Ok(false)` means there is no engine on this machine.
pub(crate) fn refresh(
    repo: &Path,
    artifact_root: Option<&Path>,
    quiet: bool,
) -> Result<bool, String> {
    if std::env::var_os(REFRESH_VARIABLE).is_some_and(|value| value == "off") {
        return Ok(true);
    }
    let until = Instant::now() + REFRESH_BUDGET;
    let run_operation = |operation: &str| {
        let mut raw = vec![
            operation.into(),
            "--repo".into(),
            repo.to_string_lossy().into_owned(),
        ];
        if let Some(root) = artifact_root {
            raw.extend([
                "--artifact-root".into(),
                root.to_string_lossy().into_owned(),
            ]);
        }
        let mut request = Request::parse(&raw).map_err(|error| error.message)?;
        request.until = Some(until);
        Ok::<_, String>(run(&request))
    };
    let (code, status) = run_operation("status")?;
    if code == 69 {
        return Ok(false);
    }
    if code != 0 {
        return Err(first_diagnostic(&status));
    }
    if status["cache"]["usable"] == true {
        return Ok(true);
    }
    // A database without a binding is an index that did not finish, or one the
    // user built. Retrying it on every run could cost the whole budget each time.
    if status["cache"]["binding"] == "unbound" {
        return Err(format!(
            "the existing index is incomplete or was not built by code-intel; run: {}",
            command("index", repo)
        ));
    }
    if !quiet {
        eprintln!("Updating the code index for get_code_context...");
    }
    if status["cache"]["binding"] == "stale" && run_operation("sync")?.0 == 0 {
        return Ok(true);
    }
    match run_operation("index")? {
        (0, _) => Ok(true),
        // The engine failed or ran out of time; an explicit run has no budget.
        (70, result) => Err(format!(
            "{}; run: {}",
            first_diagnostic(&result),
            command("index", repo)
        )),
        (_, result) => Err(first_diagnostic(&result)),
    }
}

fn first_diagnostic(result: &Value) -> String {
    result["diagnostics"][0]
        .as_str()
        .unwrap_or("CodeGraph failed without a diagnostic")
        .to_string()
}

/// One command, so it runs unchanged in every shell.
fn command(operation: &str, repo: &Path) -> String {
    if operation == "install" {
        return INSTALL_COMMAND.into();
    }
    let repo = repo.to_string_lossy();
    format!(
        "code-intel provider codegraph {operation} --repo \"{}\"",
        repo.trim_start_matches(r"\\?\")
    )
}

pub(crate) fn run_raw(raw: &[String]) -> i32 {
    if raw == ["install"] {
        return match bundle::install() {
            Ok(bundle::Installed::Now(path) | bundle::Installed::Already(path)) => {
                println!("CodeGraph {}: {}", bundle::VERSION, path.display());
                0
            }
            Err(error) => {
                eprintln!("{error}");
                69
            }
        };
    }
    let request = match Request::parse(raw) {
        Ok(request) => request,
        Err(error) => {
            let mut result = envelope(raw.first().map(String::as_str).unwrap_or(""));
            reject(&mut result, &error);
            println!("{result}");
            return error.code;
        }
    };
    let (code, result) = run(&request);
    println!("{result}");
    code
}

pub(crate) fn explore(repo: &Path, query: &str, artifact_root: &Path) -> Result<Value, String> {
    let request = Request::parse(&[
        "explore".into(),
        "--repo".into(),
        repo.to_string_lossy().into_owned(),
        "--query".into(),
        query.into(),
        "--artifact-root".into(),
        artifact_root.to_string_lossy().into_owned(),
    ])
    .map_err(|error| error.message)?;
    let mut result = envelope(&request.operation);
    match execute(&request, &mut result) {
        Ok(()) => {
            result["status"] = json!("ok");
            result["exitCode"] = json!(0);
            Ok(result)
        }
        Err(error) => Err(match error.fix {
            Some(operation) => format!("{}; run: {}", error.message, command(operation, repo)),
            None => error.message,
        }),
    }
}

fn envelope(operation: &str) -> Value {
    json!({"schema":"code-intel-codegraph-result.v1","status":"rejected","operation":operation,
        "provider":{"id":"codegraph.cli","implementation":null,"executable":null,"launcher":null},
        "repository":null,"scope":["."],"snapshot":null,"cache":{"usable":false,"binding":"missing"},
        "authority":"advisory","completeness":"partial","domainVerdict":"unknown","engineeringFacts":[],
        "result":null,"rawOutput":null,"admission":null,"artifactRoot":null,"diagnostics":[]})
}

fn run(request: &Request) -> (i32, Value) {
    let mut result = envelope(&request.operation);
    match execute(request, &mut result) {
        Ok(()) => {
            result["status"] = json!("ok");
            result["exitCode"] = json!(0);
            (0, result)
        }
        Err(error) => {
            reject(&mut result, &error);
            (error.code, result)
        }
    }
}

fn reject(result: &mut Value, error: &Failure) {
    result["status"] = json!(match error.code {
        69 => "unavailable",
        70 | 74 => "failed",
        _ => "rejected",
    });
    result["result"] = Value::Null;
    result["admission"] = Value::Null;
    result["cache"]["usable"] = json!(false);
    if let Some(raw) = &error.raw {
        result["rawOutput"] = raw.clone();
    }
    result["diagnostics"] = json!([error.message]);
    result["exitCode"] = json!(error.code);
}

fn execute(request: &Request, result: &mut Value) -> Result<(), Failure> {
    let repo = fs::canonicalize(&request.repo)
        .map_err(|e| Failure::io(format!("resolve repository: {e}")))?;
    if !repo.is_dir() {
        return Err(Failure::usage("--repo must be an existing directory"));
    }
    result["repository"] = json!(repo);
    for path in request.file.iter().chain(request.changed.iter()) {
        storage::check_source_path(&repo, path)?;
    }
    let root = storage::resolve_root(request.artifact_root.as_deref(), &repo)?;
    result["artifactRoot"] = json!(root);
    // Missing providers have unavailable semantics before cache admission.
    let engine = Engine::discover(&repo, request.until)?;
    result["provider"] = engine.identity.clone();
    let cache = storage::cache_path(&repo)?;
    if request.operation == "index" {
        storage::initialize_cache(&cache)?;
    }
    if request.writes_index() {
        storage::hide_cache(&repo, &cache)?;
    }
    let document = crate::snapshot::build_for_dag(&repo, "explicit_overlay", &[".".into()])
        .map_err(Failure::contract)?;
    let snapshot = &document["snapshot"];
    let identity = snapshot["identity"]
        .as_str()
        .ok_or_else(|| Failure::contract("snapshot builder returned no identity"))?;
    result["snapshot"] = snapshot.clone();
    let lease = crate::snapshot::begin_consumption(&repo, snapshot).map_err(Failure::contract)?;
    let inventory = lease.inventory_mirror_files();
    if inventory
        .keys()
        .any(|path| path.starts_with(".codegraph/") && path != ".codegraph/.gitignore")
    {
        return Err(Failure::contract("cache database/metadata appears in source snapshot; ignore .codegraph cache entries before use"));
    }
    if request.operation != "status" {
        scope::validate_configuration(&repo, &inventory)?;
        if request.operation == "node"
            && request
                .file
                .as_ref()
                .is_some_and(|file| !inventory.contains_key(file))
        {
            return Err(Failure::contract(
                "node --file is outside the hashed regular-file source snapshot",
            ));
        }
    }
    if !cache.is_dir() {
        if request.operation == "status" {
            result["diagnostics"] = json!(["No local CodeGraph cache; unusable until explicit index. No ancestor cache was queried."]);
            lease.verify_after(&repo).map_err(Failure::contract)?;
            return Ok(());
        }
        return Err(
            Failure::contract("no local CodeGraph cache; explicit index is required")
                .fixed_by("index"),
        );
    }
    let _lock = storage::CacheLock::acquire(&cache)?;
    // index may repair malformed/unbound caches; every other operation must
    // diagnose the marker rather than silently repairing it.
    let marker = if request.operation == "index" {
        None
    } else {
        match storage::read_marker(&cache) {
            Ok(marker) => marker,
            Err(error) if request.operation == "status" => {
                result["cache"] = json!({"usable":false,"binding":"invalid"});
                result["diagnostics"] = json!([error.message]);
                None
            }
            Err(error) => {
                result["cache"]["binding"] = json!("invalid");
                return Err(error.fixed_by("index"));
            }
        }
    };
    // Decide the database state before any writer runs: a dangling symlink at
    // this path must be refused here, not after `initial_index` has written.
    let database = match storage::database_state(&cache)? {
        storage::DatabaseState::Absent => None,
        storage::DatabaseState::Regular => Some(storage::database_identity(&cache)?),
    };
    let compatible = marker.as_ref().is_some_and(|marker| {
        marker["repository"] == json!(repo)
            && marker["provider"] == engine.identity
            && marker["scope"] == json!(["."])
    });
    let database_matches = marker
        .as_ref()
        .is_some_and(|marker| Some(&marker["database"]) == database.as_ref());
    let current = compatible
        && database_matches
        && marker
            .as_ref()
            .is_some_and(|marker| marker["snapshot"] == *snapshot);
    if result["cache"]["binding"] != "invalid" {
        result["cache"] = json!({"usable":current,"binding":if database.is_none() { "missing" } else if marker.is_none() { "unbound" } else if current { "current" } else { "stale" },"boundSnapshot":marker.as_ref().map(|marker| &marker["snapshot"])});
    }
    if request.operation == "sync" && (!compatible || !database_matches) {
        return Err(Failure::contract("sync requires an existing bound index with unchanged provider/database identity; explicit index is required for unbound or externally modified caches"));
    }
    if !request.writes_index() && request.operation != "status" && !current {
        return Err(Failure::contract("CodeGraph cache is unbound, stale or missing; run explicit sync for source changes or index to bind/rebuild").fixed_by(
            if compatible && database_matches {
                "sync"
            } else {
                "index"
            },
        ));
    }
    if request.operation == "status" && database.is_none() {
        result["diagnostics"] =
            json!(["No local CodeGraph database; cache is unusable until explicit index."]);
        lease.verify_after(&repo).map_err(Failure::contract)?;
        return Ok(());
    }
    if request.operation == "status" && !current {
        result["diagnostics"].as_array_mut().unwrap().push(json!("Provider status is diagnostic only; this cache is unusable for Pipeline queries until explicit index/sync binds the exact source snapshot."));
    }
    if request.writes_index() {
        storage::invalidate(&cache)?;
    }
    let args = request.argv(&repo);
    let started = now()?;
    let initial = request.operation == "index" && database.is_none();
    let output = if initial {
        engine.initial_index(&repo)?
    } else {
        engine.invoke(&repo, &args)?
    };
    result["rawOutput"] = raw_output(
        &output,
        if request.json_output() {
            "json"
        } else {
            "text"
        },
    )?;
    if !output.status.success() {
        return Err(Failure::process("CodeGraph operation failed", &output));
    }
    lease.verify_after(&repo).map_err(Failure::contract)?;
    let completed = now()?.max(started);
    if request.writes_index() {
        let indexed_database = storage::database_identity(&cache)?;
        let notes = engine.check_written_index(&repo, request.operation == "sync")?;
        result["diagnostics"] = json!(notes);
        let indexed_files = engine.indexed_files(&repo)?;
        scope::validate_indexed_files(&repo, &inventory, &indexed_files)?;
        lease.verify_after(&repo).map_err(Failure::contract)?;
        if indexed_database != storage::database_identity(&cache)? {
            return Err(Failure::contract("CodeGraph database changed during indexed scope validation; no binding was published"));
        }
        let marker = json!({"schema":"code-intel-codegraph-snapshot-binding.v1","repository":repo,"scope":["."],"snapshot":snapshot,"provider":engine.identity,"database":indexed_database,"boundAt":completed});
        if let Err(error) = storage::publish_marker(&cache, &marker).and_then(|_| {
            lease.verify_after(&repo).map_err(Failure::contract)?;
            if marker["database"] != storage::database_identity(&cache)? {
                return Err(Failure::contract(
                    "CodeGraph database changed while publishing its binding",
                ));
            }
            Ok(())
        }) {
            storage::invalidate(&cache)?;
            return Err(error);
        }
        result["cache"] = json!({"usable":true,"binding":"current","boundSnapshot":snapshot});
    } else if database.as_ref() != Some(&storage::database_identity(&cache)?) {
        result["cache"]["binding"] = json!("stale");
        return Err(Failure::contract(
            "CodeGraph database changed while reading; explicit index/sync is required",
        ));
    }
    let stdout = result["rawOutput"]["stdout"].as_str().unwrap();
    let raw = if request.json_output() {
        crate::capability::reject_duplicate_json_keys_within(stdout, 64 * 1024 * 1024)
            .map_err(Failure::contract)?;
        let value: Value = serde_json::from_str(stdout).map_err(|e| {
            Failure::contract(format!(
                "provider promised JSON but emitted malformed/non-JSON output: {e}"
            ))
        })?;
        if !value.is_array() && !value.is_object() {
            return Err(Failure::contract(
                "provider JSON must be an object or array",
            ));
        }
        value
    } else {
        json!(stdout)
    };
    result["result"] = raw;
    result["exitCode"] = json!(0);
    if request.writes_index() || request.operation == "status" {
        return Ok(());
    }
    let provenance = json!({"collectionId":format!("codegraph-{identity}-{started}-{completed}-{}",std::process::id()),
        "command":serde_json::to_string(&engine.invocation(&args)).map_err(|e| Failure::contract(e.to_string()))?,"startedAt":started,"completedAt":completed});
    let mut uncertainty = json!(["Upstream language support is finite; unsupported source is not complete evidence.",
        "Static relationships, dynamic dispatch, confidence/provenance and upstream truncation remain partial; absence is not proof.",
        "Affected tests are candidates, not an authoritative test selection or delivery gate."]);
    if request.operation == "affected" && !request.cross_tier {
        uncertainty.as_array_mut().unwrap().push(json!("Any dependents reached only across a process boundary (HTTP client to route, job to consumer, event to handler) are not included; pass --cross-tier to follow them."));
    }
    let payload = json!({"schema":"code-intel-evidence-payload.v1","data":{"codegraph":{"schema":"code-intel-codegraph-observation.v1",
        "operation":request.operation,"repository":repo,"scope":["."],"snapshot":snapshot,"provider":engine.identity,
        "authority":"advisory","completeness":"partial","uncertainty":uncertainty,"result":result["result"],"rawOutput":result["rawOutput"],"provenance":provenance}}});
    let reference = storage::persist_payload(&root, identity, &payload)?;
    let provider = json!({"id":"codegraph.cli","implementation":engine.identity["implementation"]});
    let observation = json!({"schema":"code-intel-observed-evidence.v1","provider":provider,
        "source":{"endpointIdentity":format!("{}#.codegraph",repo.display())},"consumedSnapshotIdentity":identity,
        "observedAt":completed,"completeness":"partial","claimedComplete":false,"payload":reference,"provenance":provenance,"failure":{"kind":"none"}});
    let admission_request = json!({"schema":"code-intel-evidence-admissibility-request.v1","expectedSnapshotIdentity":identity,
        "policy":{"evaluatedAt":completed,"maxAgeSeconds":300},"observation":observation});
    let admission = crate::admissibility::validate_for_consumer(&admission_request, &root)
        .map_err(Failure::contract)?;
    if admission.result()["domainVerdict"] != "unknown" {
        return Err(Failure::contract(
            "partial CodeGraph evidence unexpectedly gained fact authority",
        ));
    }
    lease.verify_after(&repo).map_err(Failure::contract)?;
    if database.as_ref() != Some(&storage::database_identity(&cache)?) {
        return Err(Failure::contract(
            "CodeGraph database changed before evidence publication",
        ));
    }
    result["admission"] = admission.result().clone();
    result["uncertainty"] = uncertainty;
    Ok(())
}

fn now() -> Result<u64, Failure> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .map_err(|e| Failure::new(70, format!("system clock precedes Unix epoch: {e}")))
}

fn raw_output(output: &Output, format: &str) -> Result<Value, Failure> {
    let decoded = std::str::from_utf8(&output.stdout)
        .and_then(|stdout| std::str::from_utf8(&output.stderr).map(|stderr| (stdout, stderr)));
    let (stdout, stderr) = decoded.map_err(|error| Failure {
        code: 65, message: format!("provider output is not UTF-8: {error}"),
        raw: Some(json!({"stdout":String::from_utf8_lossy(&output.stdout),"stderr":String::from_utf8_lossy(&output.stderr),"stdoutBytes":output.stdout,"stderrBytes":output.stderr,"format":"bytes","exitCode":output.status.code()})),
        fix: None,
    })?;
    Ok(json!({"stdout":stdout,"stderr":stderr,"format":format,"exitCode":output.status.code()}))
}

pub(super) struct Failure {
    code: i32,
    message: String,
    raw: Option<Value>,
    /// The operation that resolves this refusal, when one is known to.
    fix: Option<&'static str>,
}
impl Failure {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            raw: None,
            fix: None,
        }
    }
    fn fixed_by(mut self, operation: &'static str) -> Self {
        self.fix = Some(operation);
        self
    }
    fn usage(message: impl Into<String>) -> Self {
        Self::new(64, message)
    }
    fn contract(message: impl Into<String>) -> Self {
        Self::new(65, message)
    }
    fn unavailable(message: impl Into<String>) -> Self {
        Self::new(69, message)
    }
    fn io(message: impl Into<String>) -> Self {
        Self::new(74, message)
    }
    fn process(message: impl Into<String>, output: &Output) -> Self {
        Self {
            code: 70,
            message: message.into(),
            raw: Some(raw_output(output, "text").unwrap_or_else(|error| error.raw.unwrap())),
            fix: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{command, INSTALL_COMMAND};
    use std::path::Path;

    #[test]
    fn suggested_commands_are_single_and_quote_the_repository() {
        assert_eq!(command("install", Path::new("/repo")), INSTALL_COMMAND);
        assert_eq!(
            command("sync", Path::new(r"\\?\D:\my repo")),
            r#"code-intel provider codegraph sync --repo "D:\my repo""#
        );
    }
}
