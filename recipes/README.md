# Goose recipes for MAD-Orchestra

Source-of-truth copies of the Goose recipes that automate work on this repo.

⚠️ The Goose scheduler runs the **copy in its store**
(`~/.local/share/goose/scheduled_recipes/`), not the file here — `goose
schedule add` copies the recipe into the store at add time. So after editing
a recipe here, either re-add it (`goose schedule add ... --recipe-source
recipes/<name>.yaml`) or sync the store copy manually.

## mad-orchestra-improve.yaml

Autonomous improvement agent, scheduled every 7 minutes. Flow:

1. **Step 0** — busy check (`pgrep` for an active pipeline run, engine
   health probe); if idle, commit any leftover changes from an earlier
   session as a baseline ("baseline: leftover changes from an earlier
   session") before starting new work.
2. **Steps 1–4** — review TODO.md/ARCHITECTURE.md/README.md, record new
   improvement ideas, implement ≥3 small items with tests
   (`cargo fmt` / `clippy -D warnings` / `test` must pass), finalize docs.
3. **Step 5 (mandatory)** — final commit + push, with push verified
   (`git status -sb` clean & in sync, `git log origin/main..HEAD` empty).
   Git conflicts are resolved by the agent itself (both sides' intent kept,
   checks re-run); committing conflict markers is forbidden (grep guard).
4. **Failure path** — if tests fail and cannot be fixed, revert everything
   and leave the tree untouched.