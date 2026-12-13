# MAD-Orchestra agent scopes

This bundle contains narrowly scoped agent definitions for MAD-Orchestra.

## Layout

```text
agents/<role>/AGENT.md
agents/<role>/variants/<variant>.md
```

Copy `agents/` into your project, or merge it with `examples/demo/agents/`.

## Roles

- `manager` - planning and task decomposition only.
- `developer` - minimal implementation only.
- `tester` - independent testing and evidence only.
- `deployer` - deployment, smoke checks, and rollback only.
- `verifyer` - formal pass/fail/blocked verdict only.
- `scorer` - numeric rubric-based scoring only.
- `critic` - risks, design flaws, and test gaps only.

## Variant rule

Variants change behavior, not responsibility. For example, `developer/hotfix` still may not deploy, and `scorer/strict` still may not issue a release verdict.

## Suggested profiles

See `profiles/` for variant selections for local development, CI, release, and incident work.
