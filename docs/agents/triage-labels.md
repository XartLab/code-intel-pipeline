# Triage labels

Every open issue carries exactly one category label and exactly one state label.
The state labels use the `triage` skill's canonical role names unchanged. GitHub
Issues is this repo's delivery SSOT (DR-0007), so these labels are the task state.

## Category

| Label | Use |
|---|---|
| `bug` | Existing behaviour is broken |
| `enhancement` | New capability or improvement |
| `documentation` | Documentation only |
| `chore` | Dependencies, build, CI, release, cleanup |

`documentation` and `chore` count as the `enhancement` category for the `triage` skill.

## State

| Triage role | Label | Meaning |
|---|---|---|
| `needs-triage` | `needs-triage` | A maintainer must evaluate it |
| `needs-info` | `needs-info` | Waiting on the reporter for details |
| `ready-for-agent` | `ready-for-agent` | Acceptance criteria complete; an agent can take it |
| `ready-for-human` | `ready-for-human` | Needs a human decision, credentials, money, or a live host |
| `wontfix` | `wontfix` | Rejected; applied when closing |

Do not treat a label as proof of scanner evidence. Before moving work to
`ready-for-agent`, link the artifact run, relevant report, verification command,
and stop condition.

## Modifiers and resolutions

| Label | Use |
|---|---|
| `blocked` | Waiting on something external; name the blocker in a comment and keep the state label |
| `epic` | Parent issue; the work happens in its sub-issues |
| `duplicate` | Closed in favour of another issue (Gitea; GitHub uses the duplicate close reason) |

## Workflow labels in this repo

| Label | Owner | Use |
|---|---|---|
| `claimed` | DR-0004 claim protocol | Added with a comment naming the branch and approach before work starts; removed when the PR merges or closes |
| `risk-accepted` | `pr-gate.yml` `change-risk` job | A human accepts a change-risk score at or above the block threshold |
| `agent-approved` | `pr-gate.yml` `agent-gate` job | A human approves a PR from an `agent/*`, `codex/*`, or `grok/*` branch |
| `wayfinder:*` | `/wayfinder` | Map and child-ticket types; only while an open map uses them |

Agents never add `risk-accepted` or `agent-approved`.
