//! `get_code_context`: keyword search of the live checkout by default, the
//! CodeGraph engine when the caller asks for it.

use std::path::Path;

use serde_json::{json, Value};

use super::handlers::{expect_keys, optional_text, required_text};
use super::ServeContext;
use crate::project_context::ProjectError;

pub(super) fn answer(context: &ServeContext, arguments: &Value) -> Result<Value, ProjectError> {
    if arguments["engine"] != "codegraph" {
        return live_search(&context.repo_path, arguments);
    }
    expect_keys(arguments, &["query", "engine"])?;
    let query = required_text(arguments, "query")?;
    crate::codegraph_provider::explore(&context.repo_path, &query, &context.artifact_root)
        .map(served_exploration)
        .map_err(ProjectError::contract)
}

/// The one tool call that reads only the checkout, so it neither waits for
/// committed evidence nor fails with it.
pub(super) fn is_live_search(params: &Value) -> bool {
    params["name"] == "get_code_context" && params["arguments"]["engine"] != "codegraph"
}

pub(super) fn live_search(repo_path: &Path, arguments: &Value) -> Result<Value, ProjectError> {
    expect_keys(arguments, &["query", "engine"])?;
    let query = required_text(arguments, "query")?;
    match optional_text(arguments, "engine")?.as_deref() {
        None | Some("keyword") => crate::code_search::search(repo_path, &query)
            .map(Value::String)
            .map_err(ProjectError::usage),
        Some(other) => Err(ProjectError::usage(format!(
            "engine must be keyword or codegraph, got {other}"
        ))),
    }
}

/// `explore` as an agent reads it. The raw engine output repeats `result`, and
/// the admission record is audit material that is already on disk under
/// `artifactRoot`; together they were four fifths of the answer (#575).
fn served_exploration(mut result: Value) -> Value {
    if let Some(fields) = result.as_object_mut() {
        fields.remove("rawOutput");
    }
    result["admission"] = json!({
        "status": result["admission"]["status"],
        "domainVerdict": result["admission"]["domainVerdict"],
    });
    result
}
