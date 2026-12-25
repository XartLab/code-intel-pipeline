//! `code-intel serve --mcp` — the agent-native query surface (#54, and the
//! third proposal of the write-path audit in #58).
//!
//! Committed evidence remains the audit plane. Live code context adds advisory
//! answers while an agent writes code: keyword search by default, CodeGraph
//! when asked for; preview capabilities retain their separate registered effects.
//!
//! The boundary is structural, not a convention: this server owns no
//! authority. It re-reads what `run commit` published, re-verifies the digests
//! through `committed_evidence`, and re-uses the same request types the CLI
//! parsers build — so a query that arrives over stdio traverses exactly the
//! guards a query typed at a shell does. Preview capabilities are checked against
//! their declarations before execution; CodeGraph context requires an explicitly
//! indexed current snapshot and never indexes implicitly. It writes local
//! evidence artifacts, not source. Gate verdicts remain in the CLI and CI paths.

use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use crate::project_context::{ProjectContext, ProjectError, ProjectSelector, RepositoryBinding};

mod code_context;
mod handlers;
mod impact;
mod tools;

#[cfg(test)]
mod served_impact_tests;
#[cfg(test)]
mod tests;

/// The MCP revisions this server implements — deliberately just one.
///
/// `2025-03-26` and earlier require a server to accept JSON-RPC *batches*: a
/// top-level array of requests answered by an array of responses. This
/// transport answers one object per line and has no batch dispatch, so
/// advertising those revisions would promise something a client could hang
/// waiting for. `2025-06-18` removed batching, which is exactly why it is the
/// one revision this framing can honestly claim.
///
/// A client asking for anything else is answered with this revision, which is
/// what the specification prescribes: the client then decides whether it can
/// proceed. That is a visible negotiation failure rather than a silent one.
const PROTOCOL_VERSION: &str = "2025-06-18";
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[PROTOCOL_VERSION];

const USAGE: &str = "usage: serve --mcp [--repo-path <checkout>] [--repo <name>] [--artifact-root <root>] [--manifest <integrations.json>]";

const INSTRUCTIONS: &str = "Committed Code Intel evidence plus live search of this checkout. \
Use get_code_context to find the code that answers a question; it needs no setup. \
Ask get_gate_verdict before trusting a green tree, get_change_impact before editing files, and \
plan_structural_edit before a mechanical multi-file rewrite. \
Partial/unknown and stale-advisory answers are advice, never gate authority.";

/// How long startup may hold back the first answer. Finding this checkout among
/// the committed runs reads every repository's newest one, which can outlast a
/// client's connection timeout (Claude Code allows 30 seconds). Most installs
/// finish well inside this, so the handshake still names the binding.
const STARTUP_GRACE: Duration = Duration::from_secs(5);

/// Where a served answer came from and which checkout it is being compared
/// against. Resolved once at startup so no per-call argument can redirect the
/// server at another repository — the client chooses tools, never targets.
#[derive(Debug)]
pub(super) struct ServeContext {
    pub(super) project: ProjectContext,
    pub(super) repo_path: PathBuf,
    pub(super) repo: String,
    pub(super) artifact_root: PathBuf,
    pub(super) manifest: Option<PathBuf>,
    pub(super) binding: RepositoryBinding,
}

/// What the server knows about its repository when a message arrives.
#[derive(Clone, Copy)]
pub(super) enum Startup<'a> {
    Pending(&'a Path),
    Ready(&'a ServeContext),
    Failed(&'a Path, &'a ProjectError),
}

impl<'a> From<&'a ServeContext> for Startup<'a> {
    fn from(context: &'a ServeContext) -> Self {
        Self::Ready(context)
    }
}

/// The context being resolved on its own thread, and its result once known.
struct Resolution {
    repo_path: PathBuf,
    pending: Receiver<Result<ServeContext, ProjectError>>,
    done: Option<Result<ServeContext, ProjectError>>,
}

impl Resolution {
    fn start(arguments: ServeArguments) -> Self {
        // `resolve` reports a path that cannot be read; this copy only serves
        // the search that does not depend on its result.
        let repo_path = arguments.repo_path.clone().unwrap_or_else(|| ".".into());
        let repo_path = fs::canonicalize(&repo_path).unwrap_or(repo_path);
        let (sender, pending) = mpsc::channel();
        thread::spawn(move || {
            // The receiver is gone only when the client already disconnected.
            let _ = sender.send(arguments.resolve());
        });
        Self {
            repo_path,
            pending,
            done: None,
        }
    }

    fn wait(&mut self, limit: Duration) {
        if self.done.is_none() {
            self.done = match self.pending.recv_timeout(limit) {
                Ok(result) => Some(result),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => Some(Err(ProjectError::host_io(
                    "resolving the repository stopped unexpectedly",
                ))),
            };
        }
    }

    fn state(&self) -> Startup<'_> {
        match &self.done {
            None => Startup::Pending(&self.repo_path),
            Some(Ok(context)) => Startup::Ready(context),
            Some(Err(error)) => Startup::Failed(&self.repo_path, error),
        }
    }
}

pub(crate) fn run_raw(raw: &[String]) -> i32 {
    let refuse = |error: &ProjectError| {
        eprintln!("{}", error.message());
        error.exit_code()
    };
    let mut resolution = match parse(raw) {
        Ok(arguments) => Resolution::start(arguments),
        Err(error) => return refuse(&error),
    };
    resolution.wait(STARTUP_GRACE);
    // Evidence that belongs to another checkout is refused tool by tool, so
    // that searching this one still works; a bad invocation ends the server.
    match resolution.state() {
        Startup::Failed(_, error) if error.kind() != "contract" => return refuse(error),
        _ => {}
    }
    let stdin = io::stdin();
    let stdout = io::stdout();
    match serve(&mut resolution, &mut stdin.lock(), &mut stdout.lock()) {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("{message}");
            74
        }
    }
}

#[derive(Debug)]
struct ServeArguments {
    repo_path: Option<PathBuf>,
    repo: Option<String>,
    artifact_root: Option<PathBuf>,
    manifest: Option<PathBuf>,
}

impl ServeArguments {
    fn resolve(self) -> Result<ServeContext, ProjectError> {
        let repo_path = match self.repo_path {
            Some(path) => path,
            None => env::current_dir().map_err(|error| {
                ProjectError::host_io(format!("resolve working directory: {error}"))
            })?,
        };
        let project = ProjectContext::resolve(
            ProjectSelector::new(repo_path)
                .with_repo(self.repo)
                .with_artifact_root(self.artifact_root),
        )?;
        let binding = project.binding()?;
        Ok(ServeContext {
            repo_path: project.repo_path().to_path_buf(),
            repo: project.repo().to_string(),
            artifact_root: project.artifact_root().to_path_buf(),
            project,
            manifest: self.manifest,
            binding,
        })
    }
}

fn parse(raw: &[String]) -> Result<ServeArguments, ProjectError> {
    let mut transport = false;
    let mut repo_path: Option<PathBuf> = None;
    let mut repo: Option<String> = None;
    let mut artifact_root: Option<PathBuf> = None;
    let mut manifest: Option<PathBuf> = None;
    let mut index = 0;
    while index < raw.len() {
        let flag = raw[index].as_str();
        if flag == "--mcp" {
            if transport {
                return Err(ProjectError::usage("duplicate --mcp"));
            }
            transport = true;
            index += 1;
            continue;
        }
        if !matches!(
            flag,
            "--repo-path" | "--repo" | "--artifact-root" | "--manifest"
        ) {
            return Err(ProjectError::usage(format!(
                "unknown serve argument: {flag}\n{USAGE}"
            )));
        }
        let value = raw
            .get(index + 1)
            .filter(|value| !value.is_empty() && !value.starts_with("--"))
            .ok_or_else(|| ProjectError::usage(format!("{flag} requires one value")))?;
        match flag {
            "--repo-path" => set_once(&mut repo_path, PathBuf::from(value), flag)?,
            "--repo" => set_once(&mut repo, value.clone(), flag)?,
            "--artifact-root" => set_once(&mut artifact_root, PathBuf::from(value), flag)?,
            "--manifest" => set_once(&mut manifest, PathBuf::from(value), flag)?,
            _ => unreachable!("serve flags are matched above"),
        }
        index += 2;
    }
    if !transport {
        return Err(ProjectError::usage(format!(
            "serve requires a transport\n{USAGE}"
        )));
    }
    Ok(ServeArguments {
        repo_path,
        repo,
        artifact_root,
        manifest,
    })
}

fn set_once<T>(slot: &mut Option<T>, value: T, flag: &str) -> Result<(), ProjectError> {
    if slot.replace(value).is_some() {
        Err(ProjectError::usage(format!("duplicate {flag}")))
    } else {
        Ok(())
    }
}

/// The stdio transport: newline-delimited JSON-RPC, one message per line.
///
/// A malformed line is answered and the session continues. Only a broken pipe
/// or an unreadable stdin ends the loop with a host-IO exit, because a client
/// that disconnects mid-session is the normal way this process dies.
fn serve(
    resolution: &mut Resolution,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<(), String> {
    let mut line = String::new();
    loop {
        line.clear();
        let read = input
            .read_line(&mut line)
            .map_err(|error| format!("read MCP stdin: {error}"))?;
        if read == 0 {
            return Ok(());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        resolution.wait(if needs_evidence(trimmed) {
            Duration::MAX
        } else {
            Duration::ZERO
        });
        let Some(response) = handle_line(resolution.state(), trimmed) else {
            continue;
        };
        writeln!(
            output,
            "{}",
            serde_json::to_string(&response).expect("MCP response serializes")
        )
        .map_err(|error| format!("write MCP stdout: {error}"))?;
        output
            .flush()
            .map_err(|error| format!("flush MCP stdout: {error}"))?;
    }
}

fn needs_evidence(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|message| {
        message["method"] == "tools/call" && !code_context::is_live_search(&message["params"])
    })
}

/// One request in, at most one response out.
///
/// `None` means the message was a notification. JSON-RPC forbids answering
/// those, and a client that receives an unsolicited response for
/// `notifications/initialized` treats the session as broken.
pub(super) fn handle_line<'a>(startup: impl Into<Startup<'a>>, line: &str) -> Option<Value> {
    let message: Value = match serde_json::from_str(line) {
        Ok(message) => message,
        Err(error) => {
            return Some(failure(
                Value::Null,
                -32700,
                &format!("parse error: {error}"),
            ))
        }
    };
    // A batch is refused out loud. It has no `id` of its own, so falling
    // through to the notification branch below would drop it silently and
    // leave the client waiting for responses that are never coming — the exact
    // hang that advertising a batching revision would have caused.
    if message.is_array() {
        return Some(failure(
            Value::Null,
            -32600,
            "invalid request: JSON-RPC batches are not supported; this server speaks MCP \
             2025-06-18, which sends messages individually",
        ));
    }
    let id = message.get("id").filter(|id| !id.is_null()).cloned()?;
    let Some(method) = message["method"].as_str() else {
        return Some(failure(id, -32600, "invalid request: no method"));
    };
    Some(dispatch(startup.into(), id, method, &message["params"]))
}

fn dispatch(startup: Startup<'_>, id: Value, method: &str, params: &Value) -> Value {
    match method {
        "initialize" => success(id, initialize_result(startup, params)),
        "ping" => success(id, json!({})),
        "tools/list" => success(id, json!({ "tools": tools::descriptors() })),
        "tools/call" => match startup {
            Startup::Ready(context) => tools_call(context, id, params),
            Startup::Pending(root) | Startup::Failed(root, _)
                if code_context::is_live_search(params) =>
            {
                let arguments = params.get("arguments").cloned();
                let answer =
                    code_context::live_search(root, &arguments.unwrap_or_else(|| json!({})));
                success(
                    id,
                    match answer {
                        Ok(payload) => tool_result(&payload, false),
                        Err(error) => {
                            tool_error(&params["name"], error.message().to_string(), &error)
                        }
                    },
                )
            }
            Startup::Failed(_, error) => success(
                id,
                tool_error(&params["name"], error.message().to_string(), error),
            ),
            Startup::Pending(_) => failure(id, -32603, "the repository is still being resolved"),
        },
        // Declared empty rather than unimplemented: a client that probes these
        // during handshake should see "this server has none", not an error it
        // may surface to the user as a failed connection.
        "resources/list" => success(id, json!({ "resources": [] })),
        "resources/templates/list" => success(id, json!({ "resourceTemplates": [] })),
        "prompts/list" => success(id, json!({ "prompts": [] })),
        other => failure(id, -32601, &format!("method not found: {other}")),
    }
}

fn initialize_result(startup: Startup<'_>, params: &Value) -> Value {
    let binding = match startup {
        Startup::Ready(context) => context.binding.describe(&context.repo, &context.repo_path),
        Startup::Failed(_, error) => json!({"status": "degraded", "reason": error.message()}),
        Startup::Pending(_) => json!({
            "status": "pending",
            "reason": "still reading committed runs; tools that need them wait for the result",
        }),
    };
    let requested = params["protocolVersion"]
        .as_str()
        .unwrap_or(PROTOCOL_VERSION);
    let negotiated = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
        requested
    } else {
        PROTOCOL_VERSION
    };
    json!({
        "protocolVersion": negotiated,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "code-intel", "version": env!("CARGO_PKG_VERSION")},
        "instructions": INSTRUCTIONS,
        "repositoryBinding": binding,
    })
}

/// A tool that refuses is a *result* with `isError`, not a JSON-RPC error.
///
/// The distinction is load-bearing for an agent: a JSON-RPC error is a
/// transport fault it should retry or report, while `isError` is an answer it
/// should read — "no committed run exists yet", "that path escapes the
/// repository". Collapsing the two would train agents to treat a refusal as a
/// broken server. Only an unknown tool name is a protocol error.
fn tools_call(context: &ServeContext, id: Value, params: &Value) -> Value {
    let Some(name) = params["name"].as_str() else {
        return failure(
            id,
            -32602,
            "invalid params: tools/call requires a tool name",
        );
    };
    if !tools::is_registered(name) {
        return failure(id, -32602, &format!("unknown tool: {name}"));
    }
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    match handlers::call(context, name, &arguments) {
        Ok(payload) => success(id, tool_result(&payload, false)),
        Err(error) => {
            let message = recovery(context, &error);
            success(id, tool_error(&params["name"], message, &error))
        }
    }
}

fn tool_error(tool: &Value, message: String, error: &ProjectError) -> Value {
    tool_result(
        &json!({
            "schema": "code-intel-mcp-tool-error.v1",
            "tool": tool,
            "error": message,
            "projectError": error.to_value(),
        }),
        true,
    )
}

/// The refusal plus the step that actually clears it. Re-running the pipeline
/// fixes neither a bad argument nor a missing tool.
fn recovery(context: &ServeContext, error: &ProjectError) -> String {
    let message = error.message();
    if message.contains("start ast-grep") {
        return format!(
            "{message}; ast-grep is not installed: npm install -g @ast-grep/cli, then retry"
        );
    }
    if error.exit_code() == 64 || message.contains("; run: code-intel provider codegraph ") {
        return message.to_string();
    }
    if let Some(step) = handlers::missing_baseline_step(context, message) {
        return format!("{message}; {step}");
    }
    format!("{message}; rerun: {}", handlers::rerun_command(context))
}

/// A payload that is itself text reaches the agent as it is, not quoted.
fn tool_result(payload: &Value, is_error: bool) -> Value {
    let text = match payload {
        Value::String(text) => text.clone(),
        _ => serde_json::to_string(payload).expect("tool payload serializes"),
    };
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": is_error,
    })
}

fn success(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn failure(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}
