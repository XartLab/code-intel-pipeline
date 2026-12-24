//! Registering `code-intel serve --mcp` with the coding agents on this machine.
//!
//! Each agent's own CLI writes its own config, so setup never edits a file
//! another program owns. An existing `code-intel` entry is left alone: it may
//! be the user's. An agent that is absent, or that refuses the registration,
//! is reported with the command to run and never fails the installation.

use std::path::Path;
use std::process::{Command, Output, Stdio};

use super::Action;

#[path = "../tool_path.rs"]
mod tool_path;

const SERVER: &str = "code-intel";

pub(super) fn register(binary: &Path) -> Vec<Action> {
    let binary = binary.display().to_string();
    vec![
        // `claude mcp add` refuses to replace an entry, so no lookup is needed.
        register_with("claude", &["mcp", "add", "--scope", "user"], None, &binary),
        // `codex mcp add` overwrites silently, so look first.
        register_with(
            "codex",
            &["mcp", "add"],
            Some(&["mcp", "get", SERVER]),
            &binary,
        ),
    ]
}

fn register_with(agent: &str, add: &[&str], lookup: Option<&[&str]>, binary: &str) -> Action {
    let name = format!("mcp:{agent}");
    let mut args = add.to_vec();
    args.extend([SERVER, "--", binary, "serve", "--mcp"]);
    let manual = format!(
        "{agent} {} {SERVER} -- \"{binary}\" serve --mcp",
        add.join(" ")
    );
    let Some(program) = tool_path::locate(agent, None) else {
        return Action::skipped(&name, &format!("{agent} is not on PATH"), Some(manual));
    };
    let present = format!("{agent} already has a {SERVER} MCP server");
    if let Some(lookup) = lookup {
        match run(&program, lookup) {
            Ok(output) if output.status.success() => {
                return Action::already_present(&name, &present);
            }
            Ok(output)
                if String::from_utf8_lossy(&output.stderr).contains("No MCP server named") => {}
            // Unknown whether an entry exists, and adding could replace it.
            _ => {
                return Action::skipped(
                    &name,
                    &format!("{agent} could not say whether {SERVER} is already registered"),
                    Some(manual),
                );
            }
        }
    }
    match run(&program, &args) {
        Ok(output) if output.status.success() => {
            Action::installed(&name, &format!("{binary} serve --mcp"))
        }
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains("already exists") {
                return Action::already_present(&name, &present);
            }
            Action::skipped(
                &name,
                &format!("{agent} mcp add {}: {}", output.status, stderr.trim()),
                Some(manual),
            )
        }
        Err(error) => Action::skipped(&name, &format!("run {agent}: {error}"), Some(manual)),
    }
}

fn run(program: &Path, args: &[&str]) -> std::io::Result<Output> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
}
