# Domain docs

How agents use this repo's domain documentation. This is a single-context repo:
one root glossary, no per-module context files.

## Before exploring, read these

- `CONTEXT.md` at the repo root: the glossary.
- `docs/decisions/`: DR records for live semantics (pin semantics, discovery precedence, gate scope). Start with its `README.md` table.
- `docs/adr/`: architecture decision records that touch the area you are about to change.
- `docs/project-management-support.md`: project-management intake and wiki boundary, when work may become an issue or wiki note.

If any of these is missing, proceed without flagging it. `/domain-modeling` creates them when a term or decision is actually resolved.

## Use the glossary's vocabulary

Name domain concepts with the `CONTEXT.md` term in issue titles, proposals, test names, and code. A term the glossary lists under `_Avoid_` is a synonym to replace. A concept with no entry is either invented language (reconsider it) or a real gap (note it for `/domain-modeling`).

## Flag decision conflicts

When your output contradicts a DR or ADR, say so explicitly instead of overriding it:

> _Contradicts ADR-0009 (atomic capability execution model), but worth reopening because…_

Contradicting an active DR requires an issue challenging the record before any implementation (`docs/decisions/README.md`).

## Obsidian/LLM wiki

An Obsidian/LLM wiki may mirror or index these docs, artifact summaries, and handoff notes. It is a project-management knowledge surface, not artifact authority.

If wiki content conflicts with repo-local docs or artifact reports, prefer `CONTEXT.md`, decision records, `summary.md`, `hospital.md`, `understanding.md`, and machine-readable artifact files until the source docs are deliberately updated.
