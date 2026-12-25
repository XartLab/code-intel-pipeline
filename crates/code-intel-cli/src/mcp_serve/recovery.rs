//! The next step an agent is told to take, chosen so that taking it helps.

use super::ServeContext;
use crate::committed_evidence;
use crate::project_context::ProjectError;

/// The refusal plus the step that actually clears it. Re-running the pipeline
/// fixes neither a bad argument nor a missing tool.
pub(super) fn explain(context: &ServeContext, error: &ProjectError) -> String {
    let message = error.message();
    if message.contains("start ast-grep") {
        return format!(
            "{message}; ast-grep is not installed: npm install -g @ast-grep/cli, then retry"
        );
    }
    if error.exit_code() == 64 || message.contains("; run: code-intel provider codegraph ") {
        return message.to_string();
    }
    let evidence_refused = [
        "no committed authoritative run",
        "identity mismatch",
        "snapshot to be current",
    ]
    .iter()
    .any(|reason| message.contains(reason));
    if evidence_refused && stays_undecided(context) {
        let path = shell_path(context);
        return format!(
            "{message}; this repository has no structural baseline, so another --mode normal run \
ends the same way. Either skip the structural gate: code-intel {path} --mode lite; or, if the \
user accepts the current structure as the baseline: code-intel sentrux --operation save_baseline \
--repo {path}, then code-intel {path} --mode normal"
        );
    }
    format!("{message}; rerun: {}", rerun_command(context))
}

/// The command is meant to be run, so it is spelled the way a shell accepts.
///
/// `repo_path` is canonicalized, which on Windows yields the `\\?\` verbatim
/// prefix. Handing an agent a command it cannot paste is worse than handing it
/// none — it will invent one.
pub(super) fn rerun_command(context: &ServeContext) -> String {
    format!("code-intel {} --mode normal", shell_path(context))
}

fn shell_path(context: &ServeContext) -> String {
    let path = context.repo_path.display().to_string();
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
    if path.contains(' ') {
        format!("\"{path}\"")
    } else {
        path.to_string()
    }
}

/// The cheapest run that refreshes this evidence and can finish.
pub(super) fn minimal_rerun(context: &ServeContext) -> String {
    if stays_undecided(context) {
        format!("code-intel {} --mode lite", shell_path(context))
    } else {
        rerun_command(context)
    }
}

/// Without a structural baseline every normal run ends undecided, so once the
/// newest run did, repeating it changes nothing (#594).
fn stays_undecided(context: &ServeContext) -> bool {
    !context.repo_path.join(".sentrux/baseline.json").exists()
        && committed_evidence::load_advisory(&context.artifact_root, &context.repo)
            .is_ok_and(|newest| newest.entry["outcome"] == "domain_unknown")
}
