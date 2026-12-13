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
| `db prune` | the required `--older-than`/`--keep-latest` is missing, the action flags conflict, or the cutoff reaches the `state` iteration anchor without `--force` |
| `db backup` | `--out <path>` is missing (or `--out` is passed for another action), or the destination can't be opened/written; with `--verify`, when the written copy fails `PRAGMA integrity_check`; with `--rotate`, when `n` is 0 or old backups can't be removed; with `--compress`, when the gzip step or the plain-copy cleanup fails |
| `serve` | the requested address/port cannot be bound, a `--token-file` is missing/empty, or `--port-file`/`--pid-file` is unwritable |
| `export` | `--generated-at` is not RFC 3339 UTC, the iteration window is inverted, or section/range flags conflict |
| `runs` / `notes` / `scores` | the iteration window is inverted (`--since > --until`) — rejected up front instead of silently matching nothing |
| `run` | the config or engine setup fails before any stage runs (stage failures themselves are recorded in the db and the run still exits 0 — even with `--stop-on-error`, which only halts the chain early); with `--exit-code-on-failure`, exit code `2` when any stage failed |

Any invalid flag combination exits non-zero via clap's parse error.
