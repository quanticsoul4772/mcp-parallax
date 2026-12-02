# Quickstart: Jev settles research claims (073)

Commands run from the repository root in Git Bash. `DB` below is the server database, `parallax.db` in the Claude folder under the Windows application data folder:

```bash
DB=<path to the server database>
```

## 1. Rebuild after merge

```bash
cargo build --release
```

Restart the Claude Code session so the MCP server loads the new binary. With `TYPESAFE_API_KEY` set and no threshold pinned, research claims stay in `shadow` and keep recording.

## 2. Fill the confirmation set

Run research questions as usual; every research run recorded after `CLAIMS_TUNE_CUTOFF` (2026-12-01T22:57:55Z) goes to the confirmation set. At about 4 positives per run, about 15 runs reach the 59 positives the count gate needs.

## 3. Choose the threshold on the tune set

```bash
env -u ANTHROPIC_API_KEY PARALLAX_BACKEND=claude_cli DATABASE_PATH="$DB" \
  cargo run --release --example jev_backtest -- research-claims-threshold
```

Prints the lowest supports threshold in 0.50 to 1.00 (step 0.05) whose recall lower bound reaches 0.95 on the 55 tune runs, with contradicts 0.10, same_subject 0.90 and injection 0.35 fixed, or "unpinned" with the reason. Reads only the tune runs; writes nothing.

## 4. The confirmation look

```bash
env -u ANTHROPIC_API_KEY PARALLAX_BACKEND=claude_cli DATABASE_PATH="$DB" \
  cargo run --release --example jev_backtest -- research-claims-confirm
```

- Fewer than 59 confirmation positives: the look is refused, nothing is recorded, and the command prints how many more positives are needed. Go back to step 2.
- Otherwise the single look runs, is recorded in `jev_confirm_looks`, and prints each rule term (recall bound, wrong-settle cap, skip-share minimum, baselines, cluster count) with pass or fail. A second look at the same key is refused.

## 5. Pin

Only if every term passed: a separate PR adds the threshold and its order-check entry to `src/jev/policy/settle.rs`. After that PR merges and the binary is rebuilt, the unset mode is `on` with the key.

## 6. Modes

- Unset: `on` with the key and a pinned threshold, `shadow` with the key otherwise, `off` without the key.
- `PARALLAX_JEV_MODE_RESEARCH_CLAIMS=off` turns the site off; `shadow` records only.
- `on` without a pinned threshold is a startup error naming the variable.

## 7. Drift

A failed drift check stores a revert in `jev_reverts` (site `research_claims`); the site records only until the pinned key changes, and the server logs the stored revert at startup.
