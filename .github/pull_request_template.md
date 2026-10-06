## Summary

<!-- What changed and why, in one short paragraph. -->

## Linked issue

<!-- Closes #N / Fixes #N for the issue this PR delivers, Refs #N for partial work, or "none".
     The issue must carry `claimed` and a comment naming this branch (DR-0004). -->

## Validation

<!-- Commands you ran and their results. CI (`code-intel-ci`) runs the full cargo suite:
     fmt --check, check --locked, test -p code-intel --locked, release build, install-smoke.
     Do not run cargo on an isolation-excluded host (DR-0013); say where the focused tests ran. -->

- [ ] Focused `cargo test -p code-intel --locked --test <name>` on a non-isolated host, or "CI only" with the reason
- [ ] `code-intel lint hardcoded-paths` (write Windows user-directory variables only in `$env:` form)
- [ ] Pins in `orchestration/**/*.json` that cover changed files re-synced once, after all other edits, by literal string replacement (or "no pinned files touched")
- [ ] Install-class fix: reproduction added to the install-smoke gate in this PR (DR-0001), or "not install-class"

## Risk and rollback

<!-- What could break and how to revert. "Docs only" is a valid answer.
     Agent branches (agent/*, codex/*, grok/*) need a human to add `agent-approved`;
     a blocking change-risk score needs a human to add `risk-accepted`. -->
