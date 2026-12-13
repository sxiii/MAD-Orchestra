# Creating agents

Part of the [README](../README.md); feature details in
[docs/features.md](features.md).



Every role is a directory under `agents/`:

```text
agents/<role>/AGENT.md          # base profile: Mission / Scope / Inputs /
                                # Output / Forbidden / Done when
agents/<role>/variants/*.md     # optional behavior variants
```

To add a role:

1. Create `agents/<role>/AGENT.md`. Follow the structure of the existing
   roles (`agents/manager/AGENT.md` is a good template): a one-paragraph
   **Mission**, concrete **Scope** bullets, **Inputs**, **Output**, an
   explicit **Forbidden** list, and a **Done when** criterion. The system
   prompt embeds this file, so keep it focused — it is prompt budget.
2. Add the role to `[chain] stages` in `project.toml` (string = sequential
   stage; array = parallel group).
3. Optional: add `agents/<role>/variants/<name>.md` files and select one
   per project with:
   ```toml
   [agents.<role>]
   variant = "<name>"
   ```

Variant rules:

- A variant may change style, strictness, and emphasis — it must **not**
  expand the role's scope or permissions. The `Forbidden` list in
  `AGENT.md` always wins over any variant text.
- Variants are prompt-only: adding or removing one never changes the
  database schema or CLI surface.

Checking your work:

```sh
./target/release/mad-orchestra validate   # config only, CI-friendly
./target/release/mad-orchestra doctor     # also loads agents/ and probes the engine
```

`doctor` warns about chain stages without an agent directory (the stage
gets skipped at runtime) and about `[agents.*]` entries that select an
unknown variant or no chain stage at all.

Ready-made `[agents.*]` presets for common workflows (local dev, CI,
release, incident) live in `profiles/` — merge the relevant fragments
into `project.toml`.

## Agent output contract

Every agent must return JSON matching:

```json
{
  "summary": "what this agent did",
  "next_hint": "optional hint for the next agent",
  "notes": [{ "to": "developer", "body": "..." }],
  "score": 0.85,
  "skip_next": ["tester"],
  "propose_agent": { "name": "security", "description": "Hunts vulns." }
}
```

Notes are delivered to addressed agents (and broadcasts with `"to": ""`);
`skip_next` makes the pipeline skip those stages next iteration;
`propose_agent` writes a draft to `proposals/` for human review.
