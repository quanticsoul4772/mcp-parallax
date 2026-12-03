# Quickstart: 074 Jev claim labels

1. **Build and rebuild.** After the 074 PR merges, the owner rebuilds the server. Research claims stay in `shadow` with the Jev key set, so every research run measures (D4).
2. **Collect tune runs.** Run research as usual. Check progress with:

   ```bash
   env -u ANTHROPIC_API_KEY PARALLAX_BACKEND=claude_cli PARALLAX_MODEL_RESEARCH_VERIFY=claude-sonnet-5-5      DATABASE_PATH="$APPDATA/Claude/parallax.db"      cargo run --release --example jev_backtest -- research-claims-074-threshold
   ```

   It prints each version's tune positives, the positives still needed and the estimated runs left. Once both versions have at least 59 tune positives, it writes the tune mark and prints `tune set fixed`; each version's tune result comes from `research-claims-074-confirm`.
3. **Collect confirmation runs.** Keep running research. Runs after the tune mark are confirmation runs.
4. **Confirm.** Run `research-claims-074-confirm` with the same environment. Below 59 confirmation positives for a version, it refuses and records nothing for that version. Otherwise it records one look per version and prints every term's pass or fail, with a breakdown by depth.
5. **Pin.** Only a version that passes every term can be pinned, by a later PR; if both pass, version 2.
