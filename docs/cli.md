# CLI reference

Part of the [README](../README.md).

## Exit codes

The CLI exits `0` on success and `1` on any error (`error: …` on stderr).
The non-obvious cases:

| Command / flag | Exits non-zero when |
|---|---|
| `doctor` / `validate` | any check is an error (bad config, missing agent files, …) — or any warning with `--strict` |
| `doctor --engine-timeout` | the value is outside 1..=3600 (parse error) |
| `db integrity-check` | `PRAGMA integrity_check` reports problems |
| `db maintain` | the integrity check fails (bundle aborts before vacuum) |
| `db prune` | the required `--older-than`/`--keep-latest` is missing, the action flags conflict, or the cutoff reaches the `state` iteration anchor without `--force` (a prune that deletes the anchored iteration also resets the stale anchor, reported as `state_reset` in `--json`) |
| `db backup` | `--out <path>` is missing (or `--out` is passed for another action), or the destination can't be opened/written; with `--verify`, when the written copy fails `PRAGMA integrity_check`; with `--rotate`, when `n` is 0 or old backups can't be removed; with `--compress`, when the gzip step or the plain-copy cleanup fails |
| `serve` | the requested address/port cannot be bound, a `--token-file` is missing/empty, or `--port-file`/`--pid-file` is unwritable; `--rate-limit 0`; `--tls-cert`/`--tls-key` that cannot be read or parsed; `--socket` whose path cannot be bound (a stale socket file is replaced) |
| `export` | `--generated-at` is not RFC 3339 UTC, the iteration window is inverted, or section/range flags conflict |
| `runs` / `notes` / `scores` | the iteration window is inverted (`--since > --until`) — rejected up front instead of silently matching nothing; `runs --error-kind` with an unknown slug |
| `run` | the config or engine setup fails before any stage runs (stage failures themselves are recorded in the db and the run still exits 0 — even with `--stop-on-error`, which only halts the chain early); with `--exit-code-on-failure`, exit code `2` when any stage failed; `--only-iteration 0` is rejected (an iteration must be `>= 1`); `--stage-timeout 0`, `--stop-after-failures 0`, an empty `--label`, or `[model] timeout_secs = 0` are rejected up front; `--json-events` whose path cannot be created is reported on stderr (the run itself still completes) |

Any invalid flag combination exits non-zero via clap's parse error.

## `show --compare <ITER_A> <ITER_B>`

Side-by-side digest of two iterations: run counts and failures, optional
token totals (`--tokens`), note counts, per-role score deltas, and
per-role `ok`/`FAIL`/`absent` status transitions. Conflicts with the other
`show` filters and the `--markdown`/`--summary` render modes (`--json`
selects the comparison's own machine-readable shape, below).

`show --compare A B --json` emits:

```json
{
  "iterations": [1, 2],
  "runs": {
    "a": { "count": 3, "failed": 0, "prompt_tokens": 1200, "completion_tokens": 340 },
    "b": { "count": 3, "failed": 1, "prompt_tokens": 1500, "completion_tokens": 410 }
  },
  "notes": { "a": 2, "b": 1 },
  "scores": {
    "manager": { "a": 0.8, "b": 0.95, "delta": 0.15 }
  },
  "roles": {
    "manager": { "a": "ok", "b": "ok" },
    "tester": { "a": "ok", "b": "FAIL" }
  }
}
```

`a`/`b` map to the first/second iteration argument; `scores.<role>` entries
carry `null` when a role has no score in one of the iterations (and `delta`
is then `null`); `roles.<role>` is `"ok"` when every run of the role
succeeded, `"FAIL"` when any failed, `"absent"` when the role has no run at
that iteration.

## `runs --last-failure`

One-shot digest of the newest failed run, for CI alerting hooks. Honours the
narrowing filters (`--role`, `--iteration`, `--since`/`--until`, …) so a
per-role alert is possible; ignores pagination (it conflicts with
`--limit`/`--offset` and the other render modes).

Text output:

```
last failure: #42 iter3 stage0 manager [timeout]
  error: stage timed out after 5s (--stage-timeout)
```

`--json` emits `{"failed": {...}}` (or `{"failed": null}` when nothing
matches):

```json
{
  "failed": {
    "id": 42,
    "iteration": 3,
    "stage": 0,
    "role": "manager",
    "error": "stage timed out after 5s (--stage-timeout)",
    "error_kind": "timeout",
    "label": "exp-a"
  }
}
```

The process still exits 0 — this is a digest, not a gate; use
`runs --failed --json` + your CI logic (or `run --exit-code-on-failure`)
for gating.
