//! Tool and plugin presence probing for the doctor bootstrap.
//!
//! Every function here reports what it observed and never fails: the absence
//! of an optional overlay is the observation, not an error. Tool lookup goes
//! through the shared `tool_path` resolver so presence-checking here and
//! path-resolution at real launch sites cannot drift apart.

use std::path::Path;

use serde_json::{json, Value};

use super::paths::display;

#[path = "../tool_path.rs"]
mod tool_path;

pub(super) fn probe_tool(name: &str, required: bool, prefix: Option<&Path>) -> Value {
    let found = tool_path::locate(name, prefix);
    json!({
        "name": name,
        "required": required,
        "found": found.is_some(),
        "source": found.as_deref().map(display).unwrap_or_default()
    })
}

/// `python` falls back to `python3`.
/// The reported `name` stays `python` so the `missing` list wording does not
/// change with which interpreter happened to be installed.
pub(super) fn probe_python(required: bool, prefix: Option<&Path>) -> Value {
    let found =
        tool_path::locate("python", prefix).or_else(|| tool_path::locate("python3", prefix));
    // The native core path executes no Python (#396), so Python is only
    // required when the caller demands the Python-based Repowise provider;
    // that keeps strict required-provider outcomes unchanged.
    json!({
        "name": "python",
        "required": required,
        "found": found.is_some(),
        "source": found.as_deref().map(display).unwrap_or_default()
    })
}

/// Assistance candidates are Claude Code plugin assets, not PATH binaries, so
/// `locate` would never see them and the doctor would stay blind to a routing
/// target the catalog names. Presence is the directory the harness unpacks a
/// marketplace plugin into. A machine with no catalog or no Claude Code installation is a
/// valid machine: it simply produces no rows, or rows that are all absent.
pub(super) fn probe_assistance_plugins(catalog_path: &Path, home: &Path) -> Vec<Value> {
    let Ok(bytes) = std::fs::read(catalog_path) else {
        return Vec::new();
    };
    let Ok(catalog) = serde_json::from_slice::<Value>(&bytes) else {
        return Vec::new();
    };
    let root = home.join(".claude").join("plugins").join("cache");
    let empty = Vec::new();
    catalog["entries"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter_map(|entry| {
            let candidate = entry.pointer("/candidate/id")?.as_str()?;
            let plugin = entry.pointer("/install/plugin")?.as_str()?;
            let marketplace = entry.pointer("/install/marketplace")?.as_str()?;
            let path = root.join(marketplace).join(plugin);
            let found = path.is_dir();
            Some(json!({
                "candidateId": candidate,
                "name": format!("{plugin}@{marketplace}"),
                "found": found,
                "source": if found { display(&path) } else { String::new() }
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_tool_is_a_found_false_observation() {
        let probe = probe_tool("__code_intel_absent_tool__", true, None);
        assert_eq!(probe["found"], json!(false));
        assert_eq!(probe["required"], json!(true));
        assert_eq!(probe["source"], json!(""));
    }
}
