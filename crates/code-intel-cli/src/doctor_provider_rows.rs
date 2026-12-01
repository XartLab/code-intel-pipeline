//! Provider presence, readiness and conformance rows projected from bootstrap.

use serde_json::{json, Value};

/// Local JSON accessors. `doctor_adapter` has identical two-line helpers, but
/// importing them would create a module import cycle between these two files,
/// and `.sentrux/rules.toml` gates `max_cycles = 0` for good reasons.
fn string<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or_default()
}

fn boolean(value: &Value, field: &str) -> bool {
    value[field].as_bool().unwrap_or(false)
}

pub(crate) fn provider_rows(raw: &Value) -> Vec<Value> {
    let empty = Vec::new();
    let tools = raw
        .pointer("/checks/tools")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let tool_present = |name: &str| {
        tools
            .iter()
            .any(|tool| string(tool, "name") == name && boolean(tool, "found"))
    };
    let sentrux_builtin = raw
        .pointer("/checks/sentrux/builtin/found")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut rows = vec![
        json!({"id":"repowise","presence":if tool_present("repowise") {"present"} else {"missing"},"readiness":if tool_present("repowise") {"ready"} else {"unavailable"},"conformance":"not_evaluated","admissibility":"not_evaluated"}),
        json!({
            "id": "sentrux",
            "presence": if sentrux_builtin { "present" } else { "missing" },
            "readiness": if sentrux_builtin { "ready" } else { "unavailable" },
            "conformance": if sentrux_builtin { "conforming" } else { "not_evaluated" },
            "admissibility": "not_evaluated",
        }),
    ];
    // weco (#300): optional external perf-optimize engine, PATH presence plus
    // BYOK auth. The human-readable reason for "unavailable" lives in
    // `checks.weco.reason` (doctor_bootstrap::mod.rs), not here — this row
    // feeds the `providerObservation` schema
    // (orchestration/schemas/code-intel-doctor-observation.v2.schema.json),
    // which sets `additionalProperties: false` and has no `reason` property.
    // presence + readiness already disambiguate the two "unavailable" causes
    // for any caller that wants to derive one.
    let weco_present = tool_present("weco");
    let weco_byok = raw
        .pointer("/checks/weco/byokConfigured")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // #301 research: weco's optimization loop is server-tracked and always
    // needs its own account token, independent of (and in addition to) BYOK.
    let weco_account = raw
        .pointer("/checks/weco/accountConfigured")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let weco_ready = weco_present && weco_byok && weco_account;
    rows.push(json!({
        "id":"weco",
        "presence":if weco_present {"present"} else {"missing"},
        "readiness":if weco_ready {"ready"} else {"unavailable"},
        "conformance":"not_evaluated",
        "admissibility":"not_evaluated"
    }));
    // Discovery reports plugin presence without inspecting the plugin contents.
    rows.extend(
        raw.pointer("/checks/assistancePlugins")
            .and_then(Value::as_array)
            .unwrap_or(&empty)
            .iter()
            .map(|plugin| {
                let found = boolean(plugin, "found");
                json!({
                    "id": format!("assistance:{}", string(plugin, "candidateId")),
                    "presence": if found {"present"} else {"missing"},
                    "readiness": if found {"ready"} else {"unavailable"},
                    "conformance": "not_evaluated",
                    "admissibility": "not_evaluated"
                })
            }),
    );
    rows
}

#[cfg(test)]
#[path = "doctor_provider_rows_tests.rs"]
mod tests;
