# Quickstart: Jev turn signals on (072)

## 1. Label a sample (owner)

```bash
DATABASE_PATH="$APPDATA/Claude/parallax.db" cargo run --release --example jev_backtest -- turn-signals-sample 30
# mark each line's "correct" as true or false in data/turn-signals-sample.jsonl
DATABASE_PATH="$APPDATA/Claude/parallax.db" cargo run --release --example jev_backtest -- turn-signals-labels data/turn-signals-sample.jsonl
DATABASE_PATH="$APPDATA/Claude/parallax.db" cargo run --release --example jev_backtest -- turn-signals-threshold
```

The last command prints, per question, the cutoff chosen by the fixed rule (lowest cutoff from 0.50 in 0.05 steps with at least 30 labeled rows at or above it and a one-sided 95% Wilson lower bound of at least 0.80 on the share correct), or "unpinned" with the reason.

## 2. Pin (a later PR)

Copy a printed cutoff into `TURN_SIGNAL_THRESHOLDS` with its order-check entry; the full gate binds both. After merge and rebuild, the unset mode with the key becomes `on` for that question.

## 3. Check it live

At a turn end with a pinned question's answer at or above its cutoff, the transcript shows "Stop hook feedback" naming the signal and its corrective; the row is `applied`. A second yes for the same signal in the same session within 30 minutes is not delivered.

## 4. Drift

Each month, label delivered flags with `turn-signals-sample --delivered-only` and `turn-signals-labels`; with 60 labeled delivered rows for a question, the check runs on import, and a failed check stores a revert that keeps that question recorded-only until its key changes.
