# Agent library

This directory holds the agent definitions used by the repo-root
`project.toml` workspace: one directory per role, each with a base
profile and selectable variants.

## Layout

```text
agents/<role>/AGENT.md          # base role profile (mission/scope/forbidden)
agents/<role>/variants/*.md     # selectable behavior variants
```

A variant changes *how* a role behaves (style, strictness, emphasis) but
never *what* it is allowed to do — the `Forbidden` list in `AGENT.md`
always wins. For example, `developer/hotfix` still may not deploy, and
`scorer/strict` still may not issue a release verdict.

## Roles

- `manager` - planning and task decomposition only.
- `developer` - minimal implementation only.
- `tester` - independent testing and evidence only.
- `deployer` - deployment, smoke checks, and rollback only.
- `verifyer` - formal pass/fail/blocked verdict only.
- `scorer` - numeric rubric-based scoring only.
- `critic` - risks, design flaws, and test gaps only.

## Ready-made profiles

See `profiles/` for `[agents.*]` fragments to merge into `project.toml`
for local development, CI, release, and incident work.