use super::*;

fn bootstrap(builtin: bool, external: bool, core: bool, pro: bool) -> Value {
    json!({
        "checks": {
            "tools": [
                {"name": "sentrux", "required": false, "found": external},
            ],
            "sentrux": {
                "builtin": {"found": builtin},
                "core": {"found": core},
                "pro": {"found": pro},
            },
        }
    })
}

#[test]
fn sentrux_row_uses_builtin_presence_even_with_legacy_external_probe_results() {
    for (builtin, external, expected) in [
        (true, false, ["present", "ready", "conforming"]),
        (true, true, ["present", "ready", "conforming"]),
        (false, true, ["missing", "unavailable", "not_evaluated"]),
    ] {
        let healthy_external = !builtin && external;
        let raw = bootstrap(builtin, external, healthy_external, healthy_external);
        let rows = provider_rows(&raw);
        let sentrux = rows.iter().find(|row| row["id"] == "sentrux").unwrap();
        assert_eq!(sentrux["presence"], expected[0]);
        assert_eq!(sentrux["readiness"], expected[1]);
        assert_eq!(sentrux["conformance"], expected[2]);
        assert_eq!(sentrux["admissibility"], "not_evaluated");
    }
}

fn bootstrap_weco(tool_found: bool, byok_configured: bool, account_configured: bool) -> Value {
    json!({
        "checks": {
            "tools": [
                {"name": "weco", "required": false, "found": tool_found},
            ],
            "weco": {"byokConfigured": byok_configured, "accountConfigured": account_configured},
        }
    })
}

fn weco_row(raw: &Value) -> Value {
    provider_rows(raw)
        .into_iter()
        .find(|row| row["id"] == "weco")
        .expect("weco row")
}

#[test]
fn weco_reports_missing_when_not_on_path() {
    let row = weco_row(&bootstrap_weco(false, false, false));
    assert_eq!(row["presence"], "missing");
    assert_eq!(row["readiness"], "unavailable");
}

/// Installed-but-unauthenticated must stay distinguishable from
/// not-installed via presence+readiness alone (#300) — an operator who
/// ran `pipx install weco` needs `presence:"present"` to tell them the
/// binary was found, even though the row itself carries no free-text
/// reason (see the `reason` comment above `provider_rows` — that string
/// lives in `checks.weco.reason`, not this schema-constrained row).
#[test]
fn weco_reports_present_but_unauthenticated_distinctly_from_missing() {
    let row = weco_row(&bootstrap_weco(true, false, false));
    assert_eq!(row["presence"], "present");
    assert_eq!(row["readiness"], "unavailable");
}

/// #301 research: BYOK alone is not sufficient -- weco's own account token
/// (`WECO_API_KEY`) is a second, independent gate its server-tracked run
/// loop always requires. A BYOK key with no account must stay unavailable.
#[test]
fn weco_stays_unavailable_with_byok_but_no_account_configured() {
    let row = weco_row(&bootstrap_weco(true, true, false));
    assert_eq!(row["presence"], "present");
    assert_eq!(row["readiness"], "unavailable");
}

#[test]
fn weco_is_ready_when_present_and_both_auth_gates_are_configured() {
    let row = weco_row(&bootstrap_weco(true, true, true));
    assert_eq!(row["presence"], "present");
    assert_eq!(row["readiness"], "ready");
}

/// #300 code review: the providerObservation schema
/// (code-intel-doctor-observation.v1.schema.json) sets
/// `additionalProperties: false` on exactly
/// `[id,presence,readiness,conformance,admissibility]` — a `reason` field
/// here would fail schema validation even though nothing in
/// `crates/code-intel-cli/tests/` currently exercises that check.
#[test]
fn weco_row_carries_no_field_outside_the_provider_observation_schema() {
    let row = weco_row(&bootstrap_weco(true, false, false));
    let mut keys: Vec<&str> = row
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "admissibility",
            "conformance",
            "id",
            "presence",
            "readiness"
        ]
    );
}
