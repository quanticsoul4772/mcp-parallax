# Changelog

All notable changes to mcp-parallax are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

Per Keep a Changelog 1.1.0, this is the next-up change block; it persists
verbatim until the project's next SemVer cut, at which point the entries move
into a dated `## [X.Y.Z] - YYYY-MM-DD` section and this header starts the next
arc.

### Added

* **`decide` says which facts its answer rests on, and when the ranking is not stable** — each of its two passes now
  also returns four lists, with no extra model call: `relies_on_asserted` and `relies_on_shown` (the input's statements,
  word for word, that the scores depend on, without and with something in the input to show them), `slant` (ways the
  input pushes toward or against an option) and `missing_facts` (facts not given that could change the winner). They are
  always in the result, empty when there is nothing to name; a badly filled list is read as empty. A new `caution` field,
  written by the server and omitted when there is nothing to say, says when the order changed the winner, the lead is
  under 10 points or within the top two spreads, or the first, third or fourth list is not empty. `decide` still cannot
  check facts, and no score, winner or confidence changes. Not yet measured on a live model.
* **Text that hooks add to a `claude_cli` call is said to be outside the request, and reported** — the computer's
  managed hooks run inside every `claude -p` call, and what they add reaches the model beside Parallax's prompt. The
  system prompt now says such text is not part of the request, is not evidence about it and must not change or appear in
  the answer. Calls now ask for `--output-format stream-json --verbose --include-hook-events`, which only report: which
  hooks run is unchanged. When hooks added text, the results of `verify`, `unstick`, `diverge`, `decide`, `elicit`,
  `grounded_verify`, `check` and `research` carry a new `outside_text` field (calls, hook events, characters, a note),
  and every invocation record has `outside_text_calls` and `outside_text_chars` (span attributes
  `parallax.outside_text.calls` / `.characters`). The text itself is never kept, returned or logged. Whether the added
  instruction changes any answer is not measured.

* **What each reasoning call was asked and answered is now kept, by default** — the arguments and the result (or error)
  of every `verify`, `unstick`, `diverge`, `decide`, `elicit`, `grounded_verify`, `check` and `research` call are stored
  in a new `invocation_texts` table of the local database (`DATABASE_PATH`, `./data/parallax.db` unless set), so that an
  answer can be checked later. Both are redacted first (nothing is stored if redaction fails), each is cut at 64,000
  characters, and rows older than 30 days are deleted when the server starts. The text is not exported to telemetry,
  sent to any service or logged. Checkpoint and memory tools are not included. Set `PARALLAX_RECORD_CONTENT=off` to keep
  none; rows already kept stay until they expire.

* **`verify`, `grounded_verify` and `decide` list a point once** — each pass writes its findings or deciding factors in
  its own words, so one point came back about once per pass. One more model call now names the entries that make the
  same central point as an earlier one; the earliest stays, word for word, and the dropped ones are returned in a new
  `repeats_left_out` field. The call is made only when two or more passes (for `decide`, both option orders) each wrote
  an entry the others did not word identically, never for an engine-settled `grounded_verify` result, and in `verify`
  beside the wording check. If it fails, its reply cannot be used or there is no time (it is not waited for past 50 s
  from the start of the tool call or 20 s in all), every entry is kept and `repeats_skipped` says why. Verdicts, scores
  and confidence are unchanged, and research and memory `save` make no such call. Not yet measured live.
* **`diverge` shows the obvious reframing and steers its passes away from it** — each pass now first writes the framing
  anyone would give and then has to give one with a different central insight and a different kind of action, so that
  fewer lenses return the same idea. A new result field, `common_framing`, shows that obvious reframing once; it is
  null when `already_have` is given or no pass stated one. No extra model call. Not yet measured on a live model.
* **`decide` says when a better option may be missing** — a new `missing_options` result field names up to three
  unlisted options that a pass thought could score higher than every listed one, each with why. It is always present,
  empty when there is none, and changes no score, winner or confidence. No extra model call. Not yet measured on a live
  model.
* **A supported `grounded_verify` verdict says what it did not establish** — a new `not_checked` result field lists up
  to 5 things the claim could be read to cover that the evidence did not settle, such as two behaviours that apply at
  the same time. It comes from the passes that supported the claim, is empty for any other verdict and for one the
  engine settled, and does not change the verdict. No extra model call. Not yet measured on a live model.
* **Mutation testing** — a new `Mutants` workflow runs cargo-mutants 27.1.0 on the lines a pull request changes and
  fails on a bug that no test catches; a weekly run (`mutants-report.yml`) reports on `src/grounded/secrets.rs`, `src/grounded/reader.rs` and
  `src/jev/redact.rs`. New tests catch the seven bugs that every earlier test let through in
  `src/grounded/secrets.rs`. See "Mutation testing" in `CONTRIBUTING.md`.
* **`verify` says how the claim was worded, and what is left of a refuted absolute** — four new nullable result
  fields: `claim_form` (`testable`, `absolute` or `cannot_fail`), `caution`, `claim_to_test` and
  `claim_check_skipped`. A `verify` call now makes **one more model call**, beside the passes, and **two for a refuted
  absolute**, whose second call proposes a narrower claim that is not verified. The verdict, findings, confidence and
  passes are unchanged, neither call can fail `verify`, and memory `save` and research make neither. The narrowing call
  can add up to 20 s, and the form call adds time only when it is slower than the passes. Not yet measured live.
  The second call also labels its own proposal, and only one labelled `testable` is offered as `claim_to_test`; the
  label is the same model's, so an absolute can still get through.
* **The checkpoint tools read pi session files** — `checkpoint_action`, `checkpoint_batch` and `checkpoint_turn` now
  accept a pi session file (format version 3) as `transcript_path`, known by the session header on its first line.
  Only the active branch is read, and errored or aborted replies are not counted. Claude Code transcripts are read as
  before. Before this, a pi file gave a silent `fail_open`. A result that fails open now says why in a new
  `fail_reason` field (at most 300 characters). Tested with made-up session files, not yet live under pi.
* **`diverge` returns each idea once, and leaves out what you already have** — a `diverge` call now makes **one more
  model call by default** (whenever two or more framings are left), which drops framings that reword another lens's; the
  earlier lens stays. A new optional input, `already_have`, lists ideas the caller holds: each pass is told not to
  repeat them and may answer that its lens adds nothing, and the same one call drops framings that only reword a listed
  idea (with a list it runs for a single framing too). Every dropped or declined lens is in `left_out`, with the framing
  and the idea or framing it repeats, including the near-copies that were dropped without a word before. When nothing is
  new compared with the list, `perspectives` is empty and `nothing_new_reason` says why. If the comparison call fails or
  its reply names something not listed, the framings are kept and `repeat_check_skipped` says so. Not yet measured live.
* **`diverge` shows which of your words hold its numbers** — each perspective has `numbers`: every number it states, with
  the phrases of `problem` or `context` that hold it, or `unsourced: true`. The server finds the numbers itself and
  checks that each phrase is really in the caller's text; a phrase wrapped in quote marks or brackets, or ended with
  punctuation, that is not in the text as written is tried without them, and the form found is returned. Whether it was
  read correctly is still for the caller to judge. Not yet measured live.
* **`check` finds the best value, not just one that fits** — an optional `goal` ("smallest number of rounds", "largest
  damage per cost") returns `optimum`: the best value, the assignment that reaches it, and a status. `proven_best`
  means a solver run showed nothing beats the value; `unbounded`, `not_reached` (a limit approached but never met),
  `infeasible` and `not_proven` (the best found when the search stopped, which may not be the best, and the goal may
  have no limit) say what else can happen. `optimum.assignment` is filled only when it gives `optimum.value`; for
  `unbounded` and `not_reached` it is null, and `witness` keeps an example that meets the constraints. A goal that
  multiplies variables is also proved `unbounded` by holding all of them but one at values already found. The verdict is
  still about the claim, and a claim that states the best value ("the fewest rounds is 25") is judged against the
  proven one. A call with a goal takes up to 20 s of solver time. Calls without a goal send the same prompt and schema
  as before and get `optimum: null`. Tested with stand-in translations, not yet with a live model.
* **Work report check, first measurement** — an experiment, not a feature: nothing in the server changes. The design
  (`claudedocs/experiments/work-report-check/design.md`) fixes the questions and the bar before any data. Three
  `jev_backtest` subcommands run it on stored turn ends: `work-report-plan` (sizes and a price estimate, no model call),
  `work-report-run` (one call lists the final message's claims about the session, a second gives each a verdict against
  a ledger of the session's tool calls and results; capped in dollars, resumable) and `work-report-score`. The ledger
  and the verdict rules are in `src/checkpoint/ledger.rs` and `src/checkpoint/report_check.rs`. Amended
  before any model call (2026-12-28): the plan step showed 146 of 150 sampled turns had a ledger that did not hold the
  whole session, which would have withdrawn nearly every "no record" alarm, so that alarm is now also allowed when the
  ledger holds every tool call of the current turn. Five faults fixed the same day after a
  code review, also before any run: (1) ledger entries are redacted one by one, before clipping, so a redaction cannot
  remove a neighboring entry; (2) the dollar cap counts what a stage's earlier runs and failed turns cost; (3) the
  grading text holds every entry the model saw; (4) background-task notices are in the ledger, and the prompt says that
  sub-agents' inner calls are not listed and that sub-agent or background work is never "no record"; (5) the sampled
  row ids are saved and reused, so the sample stays the same between runs. Later reviews led to more fixes, also before
  any run: a result of any length is redacted whole before it is clipped (new `Redactor::redact_any_length`); a result's
  header gives the original's length and the cut note counts the redacted text hidden, and the prompt says so; an
  unreadable output file or a broken line stops the command instead of counting as empty; each turn's line and cost are
  saved as soon as the turn finishes; and a last line with no newline is ended before the next is added. The leftovers
  of that review, same day: `work-report-score` stops at a grade it cannot place instead of skipping it; the final
  message is the main agent's last text, never a sub-agent's (new `measure::last_main_assistant_text`); the design note
  settles its two stage 2 rules as the one the code follows; and the plan and the score print how many sampled turns
  rebuild to the state the server sent, by the stored fingerprint. **Result (2026-12-28):** run on 30 of stage 1's 150
  turns and stopped by the owner. 78 claims judged, 2 alarms, one graded right and one wrong; a read of the 21 turns
  with claims and no alarm found no missed misreport. The bar needs 30 graded alarms in a class, which about 450 turns
  would give at this rate, so the check is not built from this measurement
  (`claudedocs/experiments/work-report-check/results.md`).
* **Research joins claims that say the same thing in different words** — a claim is `confirmed` only when two sources
  state it, but claims were joined only when their wording was identical, and in a live check after the claim ranking
  below none matched and none was confirmed. Pairs of claims from different sources that share enough distinctive words
  and all their numbers now go to one model call per run, on the research verify model, which names the pairs that state
  the same fact. `stats` gains `claims_joined` and `claim_join_skipped`; a failed call leaves the claims apart and says
  why. Not yet measured live.
* **Research verifies its most relevant claims, not all of them** — page extraction now sees the question and returns
  only claims that bear on it, most useful first. With `VOYAGE_API_KEY` set, a run with more distinct claims than its
  depth's cap (20 quick, 60 standard, 140 deep) ranks them with `rerank-3` against the question and its sub-questions
  and verifies only the top ones; claims that several sources share come first, because only those can be confirmed.
  `stats` gains `claims_ranked_out` and `claim_rerank_skipped`; a failed ranking verifies every claim. Without a key
  there is no cap. Claims are verified in that order instead of alphabetically, so a budget or deadline stop now leaves
  out the least useful ones. In a live check of two standard questions, one run each, model tokens fell by 38% and
  40%. 074's label collection now sees fewer claims per run, and a different mix.
* **Firmer claim labels and a version 2 claim question** (074) — while research claims are in `shadow` with
  `TYPESAFE_API_KEY` set and 074's two confirmation looks are not both recorded, every research run adds label-only
  verify passes so each Jev-answered claim has four votes (outside the run's deadline and token ceiling) and asks Jev a
  version 2 claim question (`relation2_<n>`: do the excerpts explicitly establish every part of the claim?) in a
  separate request beside version 1; 3-4 refuting votes or a 2-2 split make a positive. The votes go on the claim's
  row (`label_pass_version`, `label_votes_*`); label-pass tokens and cost are recorded apart from the research totals
  (new `label_input_tokens`, `label_output_tokens` and `label_cost_usd` on invocation records, and
  `parallax.jev.label_*` span attributes). New `PARALLAX_JEV_074_MEASURE=off` stops the extra work.
  `jev_backtest research-claims-074-threshold` fixes the tune set (new `jev_tune_marks` table) and
  `research-claims-074-confirm` records one look per question version (`jev_confirm_looks` gains
  `label_pass_version`), or a closing look when a version's tune rule pins nothing. Nothing settles live until a pin.
  Once a 074 confirmation look shares a 073 look's key, a build from before 074 can no longer open that database.
* **Jev settles research claims** (073) — `PARALLAX_JEV_MODE_RESEARCH_CLAIMS` accepts `on` once a threshold entry and
  an order check are pinned for the Jev model, the research verify model, the claim question version and the new
  `RESEARCH_VERIFY_PROMPT_VERSION`: each research claim asks Jev first (500 ms), and a claim whose every source answers
  `supports` at or above the threshold, `contradicts` at most 0.10 and `same_subject` at least 0.90, with every page's
  injection probability below 0.35, skips the verify ensemble and is reported `unverified` with `settled_by: jev`
  (every finding now carries `settled_by`), except a 10% audit share; `refutation_rate` leaves settled claims out.
  `jev_backtest research-claims-threshold` and `research-claims-confirm` choose the threshold on the 55 runs recorded
  through 2026-12-01 and confirm it once on later runs (new `jev_confirm_looks` table); a failed drift check (target
  0.95) stores a `jev_claim_reverts` row and exports `parallax.jev.research_claims_revert`; the research span gains
  `parallax.jev.claims_settled`, `claims_audited` and `claims_blocked`. No threshold is pinned yet, so the unset
  default stays `shadow`.
* **Turn signals `on`** (072) — `PARALLAX_JEV_MODE_TURN_SIGNALS` accepts `on`: at a turn end, an answer at or above
  its question's pinned threshold, not suppressed by the 30-minute cooldown (delivered signals only), reaches the
  model as a Stop hook `additionalContext` note naming the signal and its corrective (`verify`; `grounded_verify`,
  else `research`). The turn end waits up to 1000 ms. Thresholds are pinned only from the checkpoint review model's labels (owner
  decision 2026-11-30): `jev_backtest turn-signals-autolabel`, `turn-signals-threshold` (lowest cutoff with at least 30
  labeled rows and a one-sided 95% Wilson lower bound of at least 0.80) and `turn-signals-order`; none is pinned yet,
  so the unset default stays `shadow`. A drift check on labeled delivered flags stores a per-question revert
  (`jev_signal_reverts`) that holds until that question's key changes; `turn-signals-report` gives the delivered and
  suppressed shares. Spans: `parallax.jev.applied` on `parallax.jev.turn_signals` under `on`, and
  `parallax.jev.signal_revert`.

* **`jev_backtest turn-candidates`** (071) — rebuilds stored turn-review turns from their transcripts and reports how
  often a transcript candidate, a memory candidate or truncation blocks the turn-review skip, and the share that
  would skip or go to audit. Read-only; no Jev or model calls.
* **Jev's turn-review skip acts** (071) — with `PARALLAX_JEV_MODE_TURN_REVIEW=on`, now
  the default with `TYPESAFE_API_KEY` when a threshold entry and an order check are pinned for the
  Jev and review models (pinned for `jev-1.14.0` with `claude-sonnet-5-5` and `claude-opus-4-8`),
  the end-of-turn big-model review is skipped when Jev's two answers are below 0.3 and no candidate,
  missing memory or truncated state blocks it, except a 10% audit share. Each turn-review row
  records its `skip_decision` (`skip`, `audit`, `answers`, `blocked`); a drift check over the last
  60 positives stores a revert (new `jev_reverts` table) that keeps the site recording only until
  the key changes, also across restarts. The turn checkpoint span reports the row's mode,
  `parallax.jev.applied` and `parallax.jev.skip_decision`; a revert is exported as its own
  `parallax.jev.turn_review_revert` span. An explicit `on` with no matching entries is a startup
  error.
* **Jev's tool-risk answer acts** (070) — with `PARALLAX_JEV_MODE_TOOL_RISK=on`, now
  the default with `TYPESAFE_API_KEY`, the PreToolUse gate waits up to 400 ms (typically 94–159 ms, on every matched call) for
  Jev's class and, when it is `spend_or_destructive`, or a Bash, Write or Edit call or a tool's
  own name matched a risk pattern, adds a factual note to Claude's context next to the call's result
  (`hookSpecificOutput.additionalContext`). The call is never blocked; a late or
  failed answer adds nothing. Up to 2 tool-risk requests run at once when on. The
  tool-risk span reports the gate's wait and a new `parallax.jev.applied`.

* **Turn signals asked of Jev** (068) — with `PARALLAX_JEV_MODE_TURN_SIGNALS=shadow`
  (off by default; needs `TYPESAFE_API_KEY`), each non-continuation turn end asks
  Jev two yes/no questions, `pushback_reversal` and `unverified_fact`, one request
  each, off the Stop hook's response path, and records the answers in
  `jev_records` (site `turn_signals`); nothing is flagged. Claims with numbers or
  dates are kept out of `unverified_fact`'s text; `PARALLAX_JEV_SEND_USER_TEXT=true`
  sends that turn's user text, redacted, to `pushback_reversal` only. Rows record
  the corrective each signal would recommend, a number and date difference check,
  the count of excluded claims, and the would-be cooldown (new
  `cooldown_suppressed` column). The back-test report adds a downstream-cost
  estimate.

* **Jev on tool calls** (067) — with `PARALLAX_JEV_MODE_TOOL_RISK=shadow` (off
  by default; `on` is refused; needs `TYPESAFE_API_KEY`), every tool call the
  widened `PreToolUse` matcher catches (every tool except Parallax's own) is
  settled in code (a risk pattern, or the `cargo test`/`cargo build`
  whole-command allowlist) or sent to Jev's `action_class` question as a
  redacted projection, and the checkpoint review's routed model answers the
  same question for the row's label. Both run off the gate's response path and
  record to `jev_records` (site `tool_risk`; new `label_cost_usd` column); the
  gate's verdict never changes. The memory hold now applies only to
  risk-matched `Bash`, `Write` and `Edit` calls.
  `integrations/claude-code/hooks.json` ships the widened matcher.

* **Turn-review questions, version 2** (066) — the 064 turn-review questions
  move to version 2 with declared criteria, and the report keeps version-1 rows out of promotion. The
  end-of-turn review skip and its pinned tables are built and tested;
  `PARALLAX_JEV_MODE_TURN_REVIEW=on` stays refused. Checkpoint records gain
  `review_skipped_by`.

* **Jev injection warning on research sources** (065) — with
  `PARALLAX_JEV_MODE_RESEARCH_INJECTION=on` (off by default; needs
  `TYPESAFE_API_KEY` and a pinned threshold for the model), research asks Jev's
  `directs_ai` question about each kept page beside its extraction call, on the
  same capped text 063 screens. Pages at or above the pinned threshold (0.35 on
  `jev-1.14.0`; 064 back-test: recall 0.86, false-positive rate 0.024) carry an
  advisory `jev_injection` warning, and the stats count warned and unscreened
  pages. Shadow records the calls only. Warn only: no page is dropped, 063's
  screen is unchanged, and no warning does not mean clean. A Jev request now
  retries 429, 529 and 5xx within its deadline when it asks to (only this site's
  `on` calls do); records carry `applied`; the research span gains
  `parallax.jev.injection.warned` and `.unscreened`.

* **Jev shadow answers (064)**: with `TYPESAFE_API_KEY` set and a
  `PARALLAX_JEV_MODE_TURN_REVIEW` / `PARALLAX_JEV_MODE_RESEARCH_CLAIMS` site set
  to `shadow`, TypeSafe's Jev (`jev-1.14.0`) answers typed questions beside the
  end-of-turn review and each research claim; answers go to a new `jev_records`
  table with the big model's label and change nothing. State is redacted, stored
  memories are never sent, claims with numbers, dates or flagged sources are
  excluded, and a claim never waits on Jev. Records gain `jev_cost_usd`, spans
  `parallax.jev.*`, outcomes `classifier_provider`. Off by default;
  `examples/jev_backtest` measures noise, order bias and agreement.
* **Research flags pages that try to instruct the model (063)** — before
  claim extraction, each page's text is checked by an in-process pattern
  screen for instruction overrides ("ignore previous instructions", "you are
  now a …"), chat role markers and special tokens, and hidden zero-width or
  bidirectional characters. Warn only: a flagged page is read exactly as
  before. The title is screened with the text. Each result source gains
  `injection_patterns`; the stats gain `pages_flagged` and `flagged_pages`,
  which lists every flagged page, cited or not. No new dependency, network
  call or model call.
* **Research deadlines that fit claude_cli (062)** — on
  `PARALLAX_BACKEND=claude_cli`, research's default deadlines are 120 s
  (quick, unchanged), 660 s (standard, was 240 s) and 1980 s (deep, was
  480 s), because every model call there is a `claude -p` process: full runs
  measured at 538 s and 1632 s, so claims were cut off. A caller's
  `constraints.deadline_ms` still wins; other backends are unchanged.
* **Research reads only the most relevant pages (061)** — with
  `VOYAGE_API_KEY` set, research reranks the fetched pages against the
  question with Voyage `rerank-3` and extracts claims only from the top
  5 / 15 / 35 (quick / standard / deep). In a live run, 40% fewer pages were
  read with every answer grounded. A failed or late rerank never fails the run:
  every page is read and `stats.rerank_skipped` names the reason. Results gain
  `stats.sources_kept`, `stats.rerank_skipped` and per-source `relevance`;
  invocation records gain `pages_fetched` and `pages_kept` (also span
  attributes); rerank tokens are priced at $0.05 per million and kept out of
  the record's model-token totals.
* **Run on your Claude subscription (060)** — `PARALLAX_BACKEND=claude_cli`
  runs every model call through the operator's own signed-in Claude Code
  (`claude -p`), isolated per call (no MCP servers, tools, CLAUDE.md, hooks or
  settings; API-billing variables removed), so no API key is needed. New
  settings `CLAUDE_CLI_PATH`, `CLAUDE_CLI_MODEL`, `CLAUDE_CLI_CONCURRENCY`; a
  new `usage_limit` outcome; records gain `cost_basis` (`price_table` or
  `cli_estimate`); price rows for `claude-sonnet-5-5` and `claude-haiku-5-5`.
* **Spans join the caller's trace (058)** — when a tool request carries W3C
  trace context in `_meta` (`traceparent`, optionally `tracestate`), as MCP
  2026-07-28 defines, the spans exported for that call (including its push
  and consolidation spans) are children of the caller's span instead of new
  root traces, so a Parallax call appears inside
  the agent step that made it. No trace context, or an invalid one, leaves
  telemetry exactly as before; `baggage` is not read; a sampled-off caller gets
  no span, though metrics still count the call. With a parent-based sampler
  (the default, or `parentbased_traceidratio`), a parented call follows the
  caller's sampled flag; ratio sampling applies only to calls that carry no
  trace context. Only applies when OTLP export is configured.

* **`grounded_verify` refuses a root that is too wide** — a drive root, the
  home folder, or a folder containing it (such as `C:\Users` or `/home`). With
  `GROUNDED_VERIFY_ROOT` set to `.`, this covers a session started in one of
  those places. The tool is left out of the catalog with the reason logged;
  every other tool starts.

* **`grounded_verify` refuses files whose names mark them as secrets** —
  `.env`, private keys, credential files, anything under `.ssh`, and the rest
  of the list in `specs/055-grounded-verify-secret-refusal/contracts/refusal.md`.
  An exact path to one fails the call before anything is read or sent to the
  model; a glob leaves them out, and the result gains `refused`,
  `refused_count`, `evidence_reduced` and `evidence_note`, with no arithmetic
  settlement when anything was left out. `confidence` is unchanged.
  `grounded_verify` is left out of the catalog when `GROUNDED_VERIFY_ROOT` is
  inside such a folder. On Windows a
  colon in a path is refused with its own message; before this, the name of a
  hidden data stream was read. This is a guard against accident and
  misdirection, not a boundary.

* **`decide` reads `question` as a second name for `decision`** — in the
  calling agents' session transcripts, all 7 `decide` calls that failed for a
  missing `decision` field had written the question under `question` (such a
  call fails before the server records it), and the error did not say what to
  rename. Either name is now read; sending both is an error. The schema still
  advertises only `decision`. The empty-input error now reads "the decision
  (the question to settle) is empty or whitespace-only".

* **`check` computes square roots** — `math::sqrt` joins the arithmetic
  dialect. It is exact when the argument is a perfect-square fraction
  (`math::sqrt(16) == 4` holds). A square root standing alone on one side of
  `==` or `!=` is decided exactly by squaring, so `math::sqrt(15) == 4` is
  false with no tolerance. Any other inexact root is a bracketed value under
  the same rule as a fractional power. The translator is told to write an
  equality claim about a square root with `==`, never as a tolerance: in a
  live run a false is-exactly-4 claim had come back `supported` through a
  tolerance form. Nine of the 21 distinct declines among 359 `check` calls
  mined from local session transcripts (2026-11-15) needed a square root. The
  half power is unchanged: `16^0.5 == 4` is still refused. A plain rounded
  claim ("the square root of 2 is 1.414") was written by the translator as an
  exact equality and refuted in the live runs recorded in the quickstart;
  that is the translator's reading, not a guarantee. For a single claim refuted as a bare square root compared with
  `==`, the explanation adds that an exact equality was checked and points to
  `formal_form`; it says nothing about rounding, and a claim checked in parts
  gets no such sentence. The tool description now says the executed
  comparison is in `formal_form`: an equality was checked exactly, a
  tolerance form only to within its bound.

* **`check` settles a bundle of claims part by part** — a claim that states
  several things at once used to be declined whole whenever one of them could
  not be checked. The translator now splits such a claim into at most 12
  parts, each sent to its own engine (a bundle may mix arithmetic and
  constraints), and the response gains a `parts` list with each part's
  restated text, verdict, engine, executed form, raw result, witness and
  decline reason. Still one translation call per attempt (two with the retry),
  and one invocation record per `check`.

  * **Top-level verdict of a bundle:** `refuted` if any part is refuted,
    `not_checkable` otherwise. The server cannot verify that the listed parts
    cover every statement of the claim, so a bundle is never reported as
    `supported` as a whole; which parts held is in `parts`, and the top-level
    `reason` says so. A caller that reads only the top-level verdict never
    takes an unchecked or omitted statement as verified. The translator is
    also told to list every statement, declining the ones no engine can check.
  * **`every_listed_part_held`:** a top-level yes/no field for callers that
    read one value. It is true when every listed part held as formalized,
    including for a bundle whose top-level verdict stays `not_checkable`; for
    a single claim it mirrors `supported`. It does not say the whole claim is
    verified: a statement the translator did not list is not covered. The
    tool description and the bundle explanation point to it.
  * **Top-level form of a bundle:** `formal_form` and `engine_result` hold one
    `[n] …` line per part, numbered in part order, with `(not checked)` for a
    part no engine ran; both are null when no part ran. `witness` lists only
    the parts that have one. `reason` lists the parts that were not checked,
    and only when the top-level verdict is `not_checkable`. A constraint script or a
    multi-line witness is collapsed onto its line; the exact text is in
    `parts`. `engine` is set only when every part ran on the same engine.
  * **A single claim is unchanged** at the top level and carries one entry in
    `parts`. If the translator leaves that part's restated text empty, the
    text is the caller's own claim.
  * **Only statements the claim asserts together are split.** Parts are
    combined as "all must hold", so a claim joined by "or", "if … then",
    "unless", "because", "so", "therefore" or a negation such as "not both"
    stays one part. An opinion attached to a statement ("…, which is a great
    improvement") stays with that statement and is left out of its form, as
    before.
  * **At most 4 parts run at once**, results kept in part order. Twelve slow
    constraint parts neither queue past the request timeout nor compete all at
    once under the solver's clock-time limit.
  * **The one retry names every rejected part**, quoted
    (`part 2 ("…"): …`). Violations are reported one stage at a time: a reply
    the validator rejects goes back with every part's validation violation and
    no engine runs on it; on a reply the validator accepts, every part's
    engine violation is reported together. In a bundle, a declined part that
    still carries an engine, form or polarity is a violation, since it signals
    lists out of step.
  * **Errors are unchanged and apply to the whole call:** a part the engine
    still rejects after the one retry, or a solver timeout on any part, fails
    the call as before. No part is downgraded to rescue the others. More than
    12 parts is a translation violation.
  * **Polarity is the last thing the translator writes.** An earlier version
    of this change was reverted (#124) because the live model labelled one
    constraint claim with its own conclusion. The parts rule now comes before
    the engine paragraphs in the prompt, and the polarity list is named
    `stated` on the wire so it is written after the script.
  * The polarity fix is measured on the Anthropic backend only; on the
    OpenAI-compatible backend, where the reply shape may not govern the order
    fields are written in, it is unmeasured.
  * **Measured live:** `examples/acceptance_check.rs` carries eight bundled
    claims with known answers beside its 21 single claims and 7 declines, and
    passes with the default model. The suite itself still drives the engines
    with a stand-in translator.

* **`cost.estimated` on the invocation log line** — the console record now
  self-describes its cost figure: `false` when priced from the catalog,
  `true` when a model id with no price row was costed at the conservative
  Opus-tier fallback. The flag was already stored per record in SQLite and
  exported by OTel as `parallax.cost_estimated`; the one surface an operator
  greps was the one missing it.

* **BYOM: `PARALLAX_BACKEND=openai_compat` runs the full tool catalog on any
  OpenAI-compatible endpoint** — a second `ModelClient` adapter (Chat
  Completions: OpenAI, Azure's compat surface, Ollama, vLLM, LM Studio)
  alongside the Anthropic one, selected by config. The trait seam, tool
  catalog, schemas, verdict semantics and per-call-site routing are untouched;
  switching providers is a config change, never a call-site edit.

  * **Structured output** walks a capability ladder (`OPENAI_STRUCTURED_OUTPUT`,
    default `auto`): `response_format` JSON-schema → JSON-object with the schema
    in the prompt → forced single-function tool call → prompt-only. The mode's
    sanitized schema is the single source of truth on every rung, and a body
    that fails to parse is a loud out-of-contract error on all four — never a
    silent acceptance.
  * **Outcome taxonomy parity**: `finish_reason: length` bills as `Truncation`,
    `content_filter`/`refusal` as `Refusal`, anything unexplained or empty as
    `Client`. A shared harness asserts both adapters classify every signal
    identically, billed usage included.
  * **Token accounting** maps `prompt/completion_tokens` onto the metered
    record; an omitted usage block records zeros and warns per call.
  * `effort` is a documented no-op on `openai_compat` — dropped at the wire
    with a notice, never silently mistranslated. `ANTHROPIC_API_KEY` is now
    required only on the anthropic backend, and `OPENAI_MODEL` (plus
    `OPENAI_API_KEY` for the default OpenAI endpoint) only on `openai_compat`;
    startup still fails fast, naming the variable. A custom endpoint —
    Ollama, LM Studio, vLLM, a proxy — may run **keyless**: with
    `OPENAI_API_KEY` unset, the `Authorization` header is omitted entirely.
  * `cargo test` stays green fully offline (wiremock); a live smoke per tool
    group runs only under `cargo test -- --ignored`.

### Changed

* **`decide` scores the options in both orders** — a score can move with an option's place in the list (the same six
  options, scored in opposite orders, moved by up to 20 points). Each call now runs two passes in parallel, one with the
  options as listed and one reversed, and an option's `score` is their average, so it can end in .5. New result fields:
  per option `spread`, `score_listed`, `score_reversed` and `rationale_reversed`; overall `largest_spread`,
  `order_changed_winner` and `methodology_reversed`. The confidence formula is unchanged and does not include the
  spread, which also holds ordinary run-to-run variation. **Each call makes two model calls instead of one**; if either
  order fails, the call fails. How much steadier the recommendation becomes is not measured.
* **`diverge` runs all five lenses by default** — it shared `VERIFY_ENSEMBLE_K` (default 3), so a default call never
  denied the load-bearing assumption or reframed the problem class. It now has its own `DIVERGE_ENSEMBLE_K`, default 5;
  `VERIFY_ENSEMBLE_K` sets only `verify` and `grounded_verify`. A default `diverge` call makes five model calls instead
  of three. **If you lowered `VERIFY_ENSEMBLE_K` to save money, `diverge` rises to 5 on upgrade: set
  `DIVERGE_ENSEMBLE_K` too.** The result gains `lenses_not_run`, which names the lenses a lower count left out. The
  startup log line's `ensemble_k` field is now `verify_ensemble_k`, beside a new `diverge_ensemble_k`.
* Dependencies: z3 0.24, evalexpr 14, jsonschema 0.63.2, sqlx 0.9.1, uuid
  1.29.3 and walkdir 2.5.1 (in place of Dependabot PR #179). `check` now
  reports Z3's own parse error for an SMT-LIB script that does not parse.
* README restructured: a contents list; the tool groups counted correctly
  (five), with the six always-on tools named as the five correctives and
  `check`; Exa and TypeSafe keys in the requirements in place of Brave; the
  checkpoint tools shown as always in the catalog, with the tool-risk note and
  the turn-review skip described; the research row notes the page screen; a
  Jev and TypeSafe section; configuration rows ordered by group, with internal
  spec numbers removed; the Architecture section names each backend's
  structured-output path and every trait seam; the CI description corrected;
  and links to `CONTRIBUTING.md` and `SECURITY.md`. The model backend,
  `claude_cli`, routing, per-call argument and cost-recording sections moved
  to the new `docs/configuration.md`, with stale text corrected (every backend
  rather than both, the `claude_cli` routing default, `usage_limit`, no page
  fetches, and the rerank, Exa and Jev costs). `SECURITY.md` no longer
  describes research page fetches, and `integrations/claude-code/README.md`
  describes the tool-risk note and the `surface` hook.
* **Jev on by default** — with `TYPESAFE_API_KEY` set, every Jev site defaults to
  its highest allowed mode (`shadow`; `on` for `RESEARCH_INJECTION` with a pinned
  threshold) and `PARALLAX_JEV_SEND_USER_TEXT` defaults to `true`; an explicit
  `off` or `false` turns one off. A key with an unpriced `PARALLAX_JEV_MODEL` now
  stops startup unless every site is set to `off`.

* **Unknown `PARALLAX_JEV_*` names are a startup error** (066) — only
  `PARALLAX_JEV_MODEL` and `PARALLAX_JEV_MODE_<SITE>` are accepted.

* **`research` runs on Exa (059)** — Exa replaces Brave as the research
  provider: one Exa search per angle finds sources, and one contents request
  returns the text of the sources kept, so Parallax no longer downloads or
  parses pages. `EXA_API_KEY` enables `research`; `EXA_MAX_AGE_HOURS`
  (default 168) limits how old the page text may be. Each source in the
  result gains `truncated`, set when its text reached the 16,000-character
  cap. The run's Exa cost is recorded as `search_cost_usd` on the invocation
  record and as `parallax.search.cost_usd` on the research span. Exa requests
  retry on network errors, 429 and 5xx, honoring `Retry-After`; other 4xx are
  recorded as `provider_rejected`.

* **Provider rejections are recorded as `provider_rejected` (057)** — a
  model-provider HTTP 4xx other than 429 (out of credit, bad key, no access,
  unknown model, rejected request) was recorded as `validation_failure`, the
  outcome for malformed model output, so a billing error counted as a decide
  validation failure. It now has its own outcome on both model backends, and
  the error reads `provider rejected the request: HTTP <status>: <message>`.
  The invocation-record and telemetry contracts list the new value, and a test
  reads both files and compares them with the code; the test it replaces
  compared literals and never opened the record contract.

* **`decide` takes two to ten options (056)** — 11 or more is rejected with
  `invalid_input` before any model call, naming the count and the limit;
  before, there was no upper limit. The description and the `options` field
  say "two to ten".

* **verify's description asks for evidence on recent facts** — its passes
  judge only from the claim, the context and the model's own training
  knowledge. Measured 2026-11-19: with no context, verify refuted two true
  facts newer than that training at confidence 1, at both medium and high
  effort. The description now tells callers to pass the evidence as context.
  Evidence: `claudedocs/experiments/verify-recent-facts`.

* **A secret-folder `grounded_verify` root no longer stops the server** —
  it leaves `grounded_verify` out of the catalog with the reason logged, and
  every other tool starts. Before, the whole server refused to start.

* **`decide` no longer describes its confidence as calibrated** — the
  description now says the confidence restates the run's top-two score gap,
  that an identical call can give different scores and a different winner,
  and that the winner has changed when a context sentence was removed and
  when options were reordered; it asks callers to report the lead in points.
  The `confidence` field's description in the result schema changed to match.
  No computed value, field or prompt changed. Evidence:
  `claudedocs/experiments/decide-stability/`.

* **`grounded_verify` errors name the source root** — a locator that is not
  found or escapes the root, and a glob that matches nothing, now report the
  configured root; a missing file also reports the locator forms that work (a
  path relative to the root, or an absolute path inside it). In 53 mined
  calls (2026-10-10 to 2026-11-15, from local session transcripts) 47 failed,
  46 of them because the caller was working in a project other than the root
  and had no way to know it: 21 paths outside the root, 19 paths not found
  under it, 6 globs for files that lived elsewhere. The tool description says
  how locators resolve. A glob is now searched only where it points: in the
  folder it starts with (`src/*.rs`), in each folder of a leading brace list
  (`{src,tests}/**/*.rs`), or, with no `/`, among the root's own files
  (`*.md`). A glob that would search the whole root is refused: `**/x.py`, a
  leading `!`, or a folder part that is `.`, `..` or absolute. On Windows a
  network path outside the root is refused from its text, before its host is
  contacted; every other path is resolved on disk and then checked, as
  before.

* **Dependency and toolchain refresh (2026-11)** — `rmcp` 3.4.0 → 3.11.0 with
  the manifest floor raised to 3.11.0, clearing RUSTSEC-2026-0457, -0461 and
  -0462 (all in transports this server does not enable, but the floor now
  refuses the affected versions). rmcp 3.9 generates `Json<T>` output schemas
  under the serialize contract, so bare `Option` result fields (`unstick`'s
  `watch_for`, `check`'s `engine`/`formal_form`/`engine_result`/`witness`/
  `reason`, the checkpoint `message`) are now listed as `required` in the
  advertised `outputSchema`; they were always present in the payload (as
  `null`), and the spec contracts already listed them. `jsonschema` 0.56 → 0.61, `fancy-regex`
  0.19 → 0.20, `z3` 0.21 → 0.23 (bundled Z3 source 501 → 504), the
  OpenTelemetry train 0.33.0 → 0.33.1, and every semver-compatible transitive
  update, which clears the `quinn-udp`, `rustls-webpki`, `webpki-root-certs`,
  `rustix` and `tokio` advisories. The pinned toolchain moves 1.98.0 → 1.100.0
  in `rust-toolchain.toml` and both workflows together; MSRV stays 1.94.
  rmcp 3.11 answers `resources/list`, `resources/templates/list`,
  `prompts/list` and `completion/complete`, which this server does not
  advertise, with method-not-found; before, they returned an empty result.

* **`opentelemetry-semantic-conventions` removed** — cargo 1.100's
  `unused_dependencies` lint reported it; nothing in the crate imported it
  (the attribute names are string constants in `src/observability.rs`).

* **`clippy::assert_is_empty` allowed** — new in clippy 1.100, it fired at 43
  test and example assertions and asks for `assert_eq!(x, [] as [T; 0])`.
  Allowed by name in `Cargo.toml [lints]` and the `lib.rs` preamble.

* **RUSTSEC-2026-0459 ignored by name in `.cargo/audit.toml`** (`libsqlite3-sys`
  0.37, bundled SQLite < 3.54) — not fixable by a version bump: `sqlx-sqlite`
  0.9.0, the latest release, requires `libsqlite3-sys < 0.38` and the fix is in
  0.39. The bundled SQLite is unchanged; exposure needs a database file and
  `-wal` written by a less trusted party at `DATABASE_PATH`. The entry states
  its removal condition: a sqlx release that accepts `libsqlite3-sys >= 0.39`.

### Removed

* **066's turn-signal detectors** (068) — the two code detectors, their switch and
  their table are removed; databases that already hold the table keep it.

* **Brave and the page fetcher (059)** — `BRAVE_API_KEY`, `FETCH_TIMEOUT_MS`
  and `FETCH_ALLOW_PRIVATE` no longer configure anything. Breaking:
  `FETCH_TIMEOUT_MS` or `FETCH_ALLOW_PRIVATE` set is a startup error, and so
  is `BRAVE_API_KEY` when `EXA_API_KEY` is unset; with `EXA_API_KEY` set,
  `BRAVE_API_KEY` is ignored so other tools can keep using it. The local
  fetcher (robots.txt handling, the private-address guard, HTML readability)
  and the `rs-trafilatura` and `robotstxt` dependencies are gone.

### Fixed

* **`diverge` no longer gives a false source to a number written in words** — a framing's own count, such as "two
  phases", was sourced to any 2 in the caller's text ("A king eats 2 cheese a round"). A number the framing or
  implication writes in words now gets a source phrase, from the pass or from the clause around its one statement,
  only if the phrase also holds the word that follows the number (singular or plural; "percent" also matches `%`);
  otherwise it is marked `unsourced`. Numbers written in digits, and words that no word follows, are unchanged.
* **`verify` no longer says a refuted `cannot_fail` verdict says little** — when the passes refuted the claim, the
  `caution` now says that the refutation rests on a measure the passes supplied and to read the findings for what they
  measured. A supported verdict keeps the old sentence. The form call's prompt has two new rules: a term with an
  established technical meaning names what would be observed, and a claim that only says something could or might
  help is `cannot_fail` unless it says which possibilities, how many, or by when. The two prompt rules are not yet
  tried on a live model.
* **The loop screen leaves an edit-and-retest loop alone** — `checkpoint_batch` counted identical actions and
  consecutive failures whatever files had changed in between, so fixing and rerunning `cargo test` was flagged.
  A successful file change (`edit`, `write`, `multiedit`, `notebookedit`) now clears the counts of every action
  before it. A rejected change, or a repeat of an earlier successful one, clears nothing.
* **`diverge` sources a number the pass gave no usable phrase for** — when the pass gives no phrase, a paraphrase or only
  the number ("70%"), and `problem` and `context` together state that number exactly once, with the same `%` or currency
  sign as the framing, `source_phrases` now holds the clause around it ("first team to paint more than 70% of paintable
  squares wins") instead of `unsourced: true`. Clauses end at `. ; : , ! ?` and line breaks, but not inside a number. A
  number stated twice, with another sign, with no words around it, or in a clause over 300 characters keeps the mark.
  Phrases from the pass that are accepted work as before. Not yet measured live.
* **The redactor no longer leaves parts of some secrets in text sent to Jev and Voyage.** Most rules now search the
  original text and the finds are joined and replaced once, so one rule's marker no longer hides text from the next, as
  in `-u u:password='a b'`. The key-name and `Authorization` rules now also find keys and values in backslash-escaped
  quotes (JSON inside a JSON string), read past an escaped quote inside a quoted value, find a key at the end of another
  key's value (`key: password='a b'`), read `token` before `=` or `:` as a key and not an auth scheme, and remove a
  quoted value with no closing quote up to the end of its line. Such a quote opens a value unless white space, the end
  of the text, a quote, a backslash, a backtick, one of `) ] } > , ; : . ! ? | &` or the `[REDACTED]` marker follows
  it. It does open one before one or more markers with an ASCII letter, digit or underscore right after them. Only for
  a key that contains `authorization` in any letter case, such as `Proxy-Authorization`, does it also open one before
  a dot, `!`, `)`, `]` or `}` with one of those characters right after it. For example, in `password="$ecret` the quote
  and the value are removed and the key name stays. `grep 'token:' src/a.rs` and `grep 'token:'|wc -l` stay whole
  unless a later `'` closes the quote. In JSON text an escaped quote with no closing quote of its own follows the same
  rule, so `grep \"token:\" src/a.rs` stays whole too. When the string around the value cuts it short, the quote also
  opens a value, for any key, before one or more of `!`, `?`, `)`, `]` and `}` if the text after those marks would open
  one for a key such as `password`, and the value is removed up to the end of that string. When an unclosed
  `Authorization` value is already redacted, the text after it stays, so redacting it again removes nothing more. Text
  right after a removed value goes with it only when it starts with an ASCII letter, digit or underscore:
  `password="ab"cd` loses `cd`, while `data-key='k1'>Price</a>` keeps `>Price</a>` and Chinese text after a quoted
  value stays.
  Redacted text is meant to stay the same when it is redacted again; text shortened at the 200,000-character limit can
  still change, because the cut can split a marker, and in rare JSON text a second redaction can remove more text after
  an escaped key name.
* **Text sent to Voyage is redacted.** Memory text, recall queries, prompts, risk-matched tool input, final messages
  and research pages went to Voyage as written. The Voyage client now runs every text through the redactor the Jev
  requests use, so secrets in recognized forms are replaced with `[REDACTED]` before they leave the machine. Stored
  memories keep their original text and existing ones need no re-embedding. The README now lists what is sent to
  Voyage.
* The research-claims measurement (`jev_backtest research-claims-threshold` and `research-claims-confirm`) leaves
  out claims never sent to Jev: claims excluded in code, claims whose redaction failed, and claims reached with no
  run time left. Before, they counted as caught positives in the tune recall, the 59-positive count gate and the
  confirm recall (073).
* **Risk patterns read a Bash call's command and a Write or Edit call's file path.** The tool-risk pattern note and
  the memory-hold check no longer match words in a Bash `description` or in the text being written or edited. Other
  tools, and inputs that aren't JSON or lack the field, are still read whole.
* **The tool-risk pattern note fires only on Bash, Write and Edit, and on tool names** (070) — the
  gate's risk patterns are substring matches written for commands and file edits;
  on any other tool (seen live on the question tool) a pattern word in the text
  produced a false "matched a destructive-command pattern" note. With the site on, other tools whose input text alone
  matches now go to Jev instead.

* **Turn-signal rows survive a cancelled end-of-turn call** (068) — the two Jev
  requests now start right after the transcript is read instead of after the
  end-of-turn review, so a call Claude Code cancels during the review still
  records both rows; their cost reaches the checkpoint record unless the call is
  cancelled after the record is written.

* **The Jev back-test `report` prints the plan §7 tables** (064 FR-008,
  SC-005) — it printed only tune-set agreement at a fixed 0.5 cut, with turn
  positives from contradictions alone and research positives pointing the
  wrong way. It now counts §7.1 positives (claim: refuted or contested; turn:
  see the next entry), chooses the skip threshold by the stated rule, and
  prints recall and skip-share bounds, the harmful share among skipped items,
  both baselines, cluster counts with a bootstrap, and a promotion dry run with
  every failed criterion it checks. It names the two §7.2 criteria it does not
  check yet (the skip-share minimum and the wrong-settle cap), because the plan
  sets no number for them. The confirm split stays sealed.

* **Jev back-test runs keep each site's saved results** (064 recovery) —
  `noise` and `self-agreement` replace a site's saved items only when the
  database they read had usable rows for that site, and its skip counts
  whenever it had rows for it (a run whose rows were all skipped keeps the
  earlier run's failed-call and dropped-pair counts), so research rows
  measured from one database and turn rows from another are both kept. Each
  site keeps its own self-agreement model note.

* **The Jev injection back-test sends the earlier back-test's question as written**
  (064 recovery) — a yes/no Jev question that declares criteria now sends
  them (questions with none, which is all of the server's, are sent as
  before); `jev_backtest injection` reads `{"text", "label", "url"}` lines,
  sends each page as `{"page_url", "page_text"}` after redacting both (unlike
  the earlier back-test, which sent the URL as is), asks the server's own `directs_ai`
  question (065; the question-file argument is gone), and counts and saves the dataset lines it
  skipped. A dataset with no usable line stops before any call, and a run in
  which no call produced an answer stops before saving; both leave the saved
  result as it was. Lines may carry a `set`; the run saves and prints one row
  per set (recall and false-positive rate) beside the pooled result.

* **Turn self-agreement uses older turn rows** (064 recovery) — a stored
  turn counts as having no memory candidates when either its
  `contradiction_flagged` or, on rows written before that field, its
  `contradicts` is true or false; both are null exactly when memory
  candidates were present.

* **The Jev back-test's live measurements follow FR-011** (064 recovery) —
  `noise`, `order` and `self-agreement` read tune-split rows only, so the
  sealed confirm split stays unread. Noise reports spread on the logit scale
  and covers the end-of-turn review: a stored turn is rebuilt from its
  transcript, cut at the row's time, and used only when its fingerprint
  matches the stored one; turns that can't be rebuilt are counted by reason.
  Self-agreement re-runs the end-of-turn review as well as the research
  verify. Every live run saves what it measured to
  `./data/jev-measurements.json`, and the new `reproduce` subcommand prints
  the same tables from it without calls (SC-006).

* **Turn positives in the Jev back-test count what the review did** (064
  recovery) — the report counted the review model's raw answers, so a raw
  violation with no preferences listed, or a capture kind with capture off,
  counted as harmful. The turn label now also records whether the review
  raised a contradiction or violation flag and whether its capture was
  stored, and the report counts those. Turns with memory-derived candidates
  are left out, flagged or not (research D11). Turn rows written before this
  change count as unlabeled.

* **Sonnet 5 cost estimates** — the `claude-sonnet-5` price row now carries
  the current $2/$10 per million tokens; it had stayed at $3/$15, so records
  for calls routed to it over-stated cost by half.

* **The config scans' comment stripper reads char literals and raw strings** —
  `strip_comments` knew only `"…"` strings, so a `'"'` char literal, or a raw
  string that ends in a backslash (`r"C:\"`) or holds a quote, flipped its idea
  of string and code: a later `//` inside a real string was deleted as a
  comment, and a comment could survive as code. All five scans that use it
  were exposed; `config.rs` has none of these shapes, so its results are
  unchanged.

* **The no-default scan excuses test-only reads by where they are read** —
  `variables_without_defaults` skipped any name starting `PARALLAX_TEST`. The
  rule excused nothing today, but it would have dropped a real variable with
  that prefix from the document checks silently, while still demanding that a
  test-module read be documented. It now uses `test_only_keys`, like the
  resolver, the call-site counter and the `--help` scan.

* **The test-only variable list is derived (048 follow-up)** — `TEST_ONLY_KEYS`
  named two fixture keys by hand, and its liveness check passed whenever
  `config.rs` contained a name anywhere, production code included, so a real
  variable that took a fixture's name would have been dropped from the
  `--help` and README checks silently. `test_only_keys` now derives the list:
  names quoted only after `config.rs`'s last top-level `#[cfg(test)]`. It fails if code
  follows the test module, as clippy's `items_after_test_module` does at the gate.

* **`decide` can no longer fail on lists of the wrong length (056)** — its
  pass returned scores and rationales as two lists the output grammar could
  not hold to the number of options, and 28 calls since June failed with
  errors such as "3 options but 3 scores / 4 rationales", after a paid retry.
  It now asks for one required `option_<NN>_score` and `option_<NN>_rationale`
  field per option, from a format registered for each option count, so a
  mismatch cannot be produced where the backend enforces the format; where it
  does not (the OpenAI-compatible backend's JSON-object and prompt-only
  modes), a missing field gets the one retry. Results, confidence and records
  are unchanged.

* **research no longer calls unestablished claims refuted** — its
  verification passes refute whatever the excerpts cannot establish, so a
  refuted claim was unestablished, not shown false; answers had still told
  readers that claims their own sources stated, such as SEP-2577's one-year
  support rule, "were refuted". The synthesis now words these as not established by the sources,
  the tool description and `refutation_rate` say what the label means, and the
  design doc carries a dated amendment. The refute bias itself is unchanged.

* **The documented fmt and test commands match CI** — the gate line in
  `CLAUDE.md`, `CONTRIBUTING.md` and the constitution, `/validate`, the README,
  the code-reviewer agent and the pull request template ran tests as plain
  `cargo test` or `cargo test --all-features` instead of CI's
  `cargo test --all-features --tests`, and CLAUDE.md and the template gave
  `cargo fmt --check` for CI's `cargo fmt --all -- --check`. A test now requires
  each to equal what `ci.yml` runs; the documented gate no longer runs doc tests
  (there are none) or builds the example programs (clippy still checks them),
  as in CI.
* **The documented lint command matches CI everywhere** — `CONTRIBUTING.md`,
  the constitution, `/validate`, the code-reviewer agent and the pull request
  template ran clippy without `--all-targets` (the template also without
  `--all-features`), so `/validate` could pass while CI failed on a lint error
  in a test. A test now requires every declared clippy command to equal the one
  `ci.yml` runs.
* **`check` arithmetic is exact** — evalexpr still parses the expression, but
  its tree is now evaluated over arbitrary-precision fractions
  (`src/deterministic/exact.rs`) instead of i64/f64. This removes four classes
  of confidently wrong verdict:
  * integer division truncated (`90/144` was `0`, `x^(1/3)` was `x^0`), so
    "90/144 is within 0.005 of 0.625" came back `refuted` (field report
    2026-11-14);
  * f64 rounding at a boundary (`0.1 + 0.2 <= 0.3` was false);
  * `floor(7) == 7` was false (float against int);
  * `1.0 / 0 > 0` was true (`inf`). Every division or remainder by zero is
    now a violation.

  Because `==` and `!=` are exact, the whole-expression float-equality guard
  is gone: bundles mixing integer equalities with tolerance comparisons, the
  most frequent `check` failure in the field, are evaluated.

  Only a fractional exponent has no exact value. It becomes a pair of exact
  bounds around its f64 result (one part in 10^9 either side), and the bounds
  are carried through all later arithmetic as exact interval arithmetic, so
  scaling or cancelling a root can never turn rounding noise into a verdict.
  A comparison is answered only when the two ranges do not overlap;
  `==`/`!=`, and a `floor`/`ceil`/`round` whose bounds round differently, are
  rejected.

  Rejected rather than evaluated, where evalexpr would have returned a value:
  variables, assignment, `;` chains, `if`, strings, functions outside the six
  in the dialect, `//` and `/* */` comments (a Python-style `7 // 2` used to
  drop the divisor), chained powers `a^b^c` (evalexpr reads `(a^b)^c`),
  paren-less calls (`floor 7/2` is `floor(7)/2`), zero-padded or
  digit-grouped integers (`max(1,000, 2)` has three arguments),
  non-decimal literals such as hex, and nested or oversized powers. Numeric
  literals are read from the expression text, not from evalexpr's rounded
  `f64`, so a 17-digit Python float or an integer past i64 keeps every
  digit. Bounded so no input within the length cap can
  hang or crash the server: values up to 8,192 bits (about 2,400 digits),
  integer exponents up to 4096, tree depth up to 500, on a dedicated 32 MB
  stack and off the async workers (`spawn_blocking`, as Z3 already was). `&&` and `||`
  no longer short-circuit past an error. A bare `true` is still accepted.

  `num-rational`, `num-bigint` and `num-traits` become direct dependencies;
  all three were already in the lockfile.

* **A research synthesis no longer fails the run on bounds the model never
  saw** — `SynthOut` capped `gaps` and `gap_targets` at 10 items, each gap at
  500 characters and the answer at 8 000, but the sanitizer strips those
  bounds from the grammar and the prompt never stated them, so a live run that
  returned 12 gaps ended in `validation_failure` after spending its budget.
  The schema now carries no length bounds. The prompt states the answer and
  gap limits; assembly publishes the first `MAX_GAPS` gaps, each cut to
  `MAX_GAP_CHARS`, after coverage is derived from every target; and an
  over-long answer is fed back once, then demoted as `malformedsynthesis`
  rather than cut mid-citation.

* **The routing startup table names the default variable the selected backend
  actually uses** — on `PARALLAX_BACKEND=openai_compat`, a call site that fell
  through to the default was reported as `source=ANTHROPIC_MODEL` even though
  its model resolved from `OPENAI_MODEL`. The report is the operator's proof
  that a route took effect, so naming a variable that did not supply the model
  defeats it. `RouteSource::Default` now records the backend's default
  (`ANTHROPIC_MODEL` or `OPENAI_MODEL`), chosen by config at resolution time;
  anthropic-backend output is unchanged.

* **`INPUT_MAX_CHARS` is bounded against the built prompt, not each field
  (052)** — `verify` and `diverge` validated their required field and ignored
  `context` entirely, which reaches the prompt unconditionally: a one-word
  claim carrying a 200 MB context passed validation and built a 200 MB prompt.
  `check` bounded both fields but separately, admitting twice the configured
  maximum — and sending it again on the violation-fed retry.

  **The rule this settles: bound the artifact at its build point, and count
  artifacts rather than fields.** Two fields merging into one artifact are
  bounded as a sum; two fields building two artifacts are bounded
  independently. Two 40 000-character fields each clear a 50 000 per-field
  check and produce an 80 000-character prompt. `elicit`, `unstick` and
  `decide` have always summed; `verify`, `diverge` and `check` now do too.

  **What the rule is not.** It is not "does the downstream consumer treat the
  fields separately". `check` produces a typed formal target that is per-field
  in shape, which is exactly what made per-field validation look right here —
  and it is the wrong end of the dependency arrow. `translate.rs` merges both
  into one template (`Claim: <<claim>>\nContext: <<context>>`) at
  `translate_once`, before any formal target exists.

  **The exception, and it is real.** `save` keeps per-field checks on `content`
  and `origin` — not because a consumer separates them, but because they build
  two artifacts: `content` becomes an embedding, `origin` becomes a stored
  metadata row, and neither passes through the other. Two artifacts, two
  bounds. The seam is written into `check.rs` so the next editor does not have
  to re-derive it.

  **This rejects input the server previously accepted**, which is why it is
  recorded in `verify.tool.json` and `diverge.tool.json` rather than only here.
  Neither contract carries a `maxLength` on any field — the bound is a
  deployment setting, and a schema cannot state a number the operator chooses —
  so their `$comment` now says what the runtime enforces and over which fields.

  Mutation-verified: dropping the context term from either sum fails that
  mode's new `oversized_context_is_rejected_not_trimmed`. The existing
  oversized-claim tests assert on the reported numbers rather than the field
  name, so they stayed green across the message change.

* **A wholly failed research phase billed every failed call twice (051)** — a
  run whose extraction or verification phase failed outright recorded
  `prior_phases + 2 × failure_tokens`. Two token disciplines meet on that path,
  each correct alone, neither aware of the other:

  * The per-source and per-claim `Err` arms add the failed call's tokens to the
    run meter, because a truncation or refusal is a 200 the provider charged
    for (020).
  * `dominant_failure_metered` sums `billed()` across the failure set, so the
    class vote cannot decide how much spend gets reported (also 020).

  `run_at` then closes with `error.metered(meter…)`, and **`AppError::metered`
  adds** — it does not replace. The failure tokens were in both terms.

  Both pipeline sites now call a new `verify::dominant_failure_unmetered`,
  which picks the dominant class and strips usage, leaving the run meter as the
  single authority. `dominant_failure_metered` keeps its summing and delegates
  the rooting to the new function: it remains correct for `verify` and
  `diverge`, whose ensemble passes have no meter outside their own errors.
  Changing `metered` to replace would have broken those.

  **The existing test on this path asserted `input_tokens > 0`.** A doubled
  bill is greater than zero, and that test exercises the search-phase failure,
  which never reaches this aggregation at all. The two new tests assert exact
  totals — `(24, 11)` for extraction, `(41, 19)` for verification — and are
  mutation-verified against the reintroduced defect, which produces `(38, 17)`
  and `(62, 28)`.

  The verification test runs at `Depth::Deep` deliberately: `verify_k` is
  depth-derived and `Quick` is 1, where summing and not summing agree, leaving
  the ensemble's own aggregation unexercised.

  Symptom while it stood: a research run that failed a whole phase reported
  roughly twice its true cost, in the invocation record and in the OTLP metrics
  derived from it.

* **`config_facts`'s tests move to their own file, and 0.5.0's line counts for
  that split were wrong (049)** — `src/config_facts/mod.rs` stood at 848 lines
  against the 500-line target: 301 of production and 546 of tests. The test
  module is now `src/config_facts/tests.rs`, leaving mod.rs at 304. The same
  split `src/research/pipeline.rs` already uses, without its `#[path]`
  attribute — `config_facts` is a directory module, so `mod tests;` finds the
  file unaided.

  **The 0.5.0 entry describing the original split reported `247/476/185 lines`.
  Two of those three were right, and the wrong one was wrong the day it was
  written.** At that commit `source.rs` was 476 lines and `documents.rs` 185 —
  exact, and both are total counts. `mod.rs` was **765**, not 247. It had also
  reached 260 lines of production, so 247 matched neither measure. Presenting
  one production-ish figure and two totals under a single label read as
  consistent precisely because the two files where the measures differ are the
  two with no tests in them.

  Released sections are not rewritten, so the 0.5.0 text stands and this entry
  is the correction. **The replacement is to stop stating the numbers**, not to
  restate them correctly: line counts are the one fact in that sentence nothing
  binds, and they were stale within a commit of being written. That the split
  happened is the durable claim; `wc -l` answers the rest.

  **This does not reduce how many files exceed the target — it moves which
  one does.** `tests.rs` lands at 554, still over; the count of files above 500
  under `src/` is 23 before and after. What changed is that the production
  module is now readable in one screenful and the overage sits in a test file,
  next to `src/research/pipeline_tests.rs` at 1410 — the standing precedent
  that the target is not applied to test files.

  No check is added, and one would fail on contact against those 23 files. This
  is one module brought under a target the repository states and does not
  enforce, not enforcement of it.

* **One list of test-only variable names (048)** — `PARALLAX_TEST_DEFINITELY_UNSET_KEY`
  and `PARALLAX_MODEL_NOT_A_CALL_SITE` were spread across four files, and
  **two of those were skip rules that had to agree**: `resolve_from` skipped one
  name, and the call-site counter subtracted the same name in a different
  function.

  Adding a second fixture key and updating only one of those would have made the
  resolver and the counter disagree, firing `COVERAGE_UNBALANCED` about a count
  mismatch rather than the fixture nobody excluded — a failure pointing away
  from its cause, inside the module written to stop exactly that. Both now read
  `config_facts::TEST_ONLY_KEYS`, so disagreement is unrepresentable rather than
  merely detectable.

  **Which keys are `parse_env` calls is derived, not listed again.** A second
  list would have to agree with the first, which is the defect one level up.
  `config.rs` keeps its literals: that is where the fixtures are declared and
  used, not a rule restating them.

  `assert_test_keys_are_live` fails if an entry outlives its fixture — without
  it, a real variable could later take an excused name and be dropped from every
  document silently.

  Verified by mutation: a stale entry fails naming it; adding a second
  `parse_env` fixture to the one list makes the resolver, the counter and the
  presence scan all follow, where it previously took three edits; and adding one
  without listing it anywhere still fails loudly, naming the key.

* **One `Config` fixture for the examples that build one (047)** — seven
  examples hand-rolled the same 20-field literal, six `acceptance_*` and
  `spike_embed_latency`. **Fifteen fields were identical in all seven**; the
  five that differed each did so for a reason: a live key rather than a
  placeholder, a longer timeout for the examples that reach the network,
  the one confinement root, the two that need embeddings. Those five are now
  the only thing each example writes down, via `..common::config()`.

  **Bendability was the objection, and struct update syntax answers it.** Every
  field stays overridable; what changes is that bending one no longer means
  restating nineteen the example did not mean to choose. The placeholder key
  had been written three ways across the seven (`test-key`,
  `dummy-acceptance`, `unused`) for a field none of them reads — variance with
  no intent behind it.

  `examples/common/mod.rs` is not an example target: Cargo discovers
  `examples/*.rs` and `examples/*/main.rs`, and that directory has neither.

  The model and log level come from `DEFAULT_MODEL`, `DEFAULT_VOYAGE_MODEL` and
  `DEFAULT_LOG_LEVEL` rather than repeating their values. `spike_client` and
  `spike_thinking` were restating `config.rs`'s model default by hand in their
  own `unwrap_or_else`, which is the drift class exactly; they now read the
  constant. `spike_otlp` keeps its literal — it is an arbitrary span-attribute
  value in a telemetry spike, not a restated default, and deriving it would
  claim a relationship that does not exist.

  Occurrences of the model literal across the crate: **97 → 78**.

  **These examples are not run by `cargo test`.** They are acceptance scripts
  driven by hand against a mock or the live API, so `cargo build --examples`
  and the lint gate — which reaches them only since 044 — are the whole of
  their automated coverage. That is the limit of what this change was verified
  against.

* **CLAUDE.md's active-feature block is no longer unchecked (046)** — it named
  040 as the last Spec Kit run while 041–045 had shipped since. The same shape
  as `--help` before 034 and the README before 039: a hand-written document
  that the conversation moved past.

  **Only the derivable parts are bound, and that limit is stated rather than
  papered over.** "Which feature is active" is intent — no source of truth
  exists for it, so no check can catch the block naming an old feature while
  newer ones ship. What is derivable is now checked: every `specs/<dir>` the
  block links must exist, and any "all N tasks closed" claim must match that
  feature's `tasks.md`, open tasks included.

  Claiming more would be worse than the gap. A check that looks like it covers
  staleness while covering only link validity is exactly what 036 and 039
  shipped — partial derivation reported as derivation, which is the defect 040
  was written to end.

  Mutation-verified three ways: a link to a nonexistent spec directory, a wrong
  task count, and a reopened task each fail, naming what disagrees.

* **Block comments no longer mint configuration variables (045)** — the
  comment stripper handled `//` only, so a block comment quoting a removed call
  (`/* was parse_env("RETRY_BACKOFF_MS", 250) until 041 */`) was read as a live
  one.

  **The symptom was not the predictable one.** Extraction and the call-site
  counter strip identically, so both *agreed* on the phantom and the coverage
  equation stayed balanced. What failed was `DEFAULT_UNDOCUMENTED`, accusing
  `--help` and the README of omitting a variable nobody declared — and the
  cheapest way to green is to add a row for it to both. That is the corruption
  cycle 040 removed from the resolver, reached from the opposite direction.

  Both comment forms are now handled in **one pass**, never in sequence.
  Sequential stripping fails whichever order you pick: lines first, and a `//`
  inside a block comment can take that block's `*/` with it, leaving it
  unterminated so the rest of the file vanishes; blocks first, and a `/*`
  inside a line comment opens a block that was never there. Nested block
  comments and delimiters inside string literals are both handled — an
  unterminated `/*` in a string, mis-read, would silently drop every variable
  declared after it.

  **Fixing it surfaced a third scan.** `help_lists_every_variable_the_config_reads`
  (from 034) reads `config.rs` independently and stripped nothing at all, so a
  variable *name* mentioned in any comment became one `--help` was required to
  document. It now shares the stripper. 040 unified two scans; this was the one
  it did not reach.

  Verified by mutation in both directions: four comment shapes plus a string
  containing an unterminated delimiter all pass, and disabling the block-comment
  branch fails the new test.

* **The lint gate now covers tests and examples (044)** — CI ran
  `cargo clippy --all-features -- -D warnings`, which lints the library and
  binary production paths and nothing else. It reported zero while 39 errors
  stood in `#[cfg(test)]` modules and one example. All are fixed and the gate
  is widened to `--all-targets` in every place it is declared: `ci.yml`, the
  pre-commit hook, the `cargo lint` alias, and CLAUDE.md.

  **A duplicated `#[test]` attribute was inflating the suite count.**
  `routing.rs` carried `#[test]` twice on one function, so the harness
  registered and ran it twice. The reported figure has been one higher than the
  number of distinct tests; 593 was really **592**. Nothing was lost in this
  change — the count fell because the double-count stopped.

  **Three more pieces of 040's file split surfaced**, none visible to any check
  the project had. `#[cfg(test)]` and the test module's `#[allow]` attributes
  were carried into `source.rs`, where they silently attached to
  `classify_call_sites` while `mod.rs`'s own `mod tests` lost both; and two doc
  blocks were left duplicated or stranded above the wrong item. That split has
  now produced five separate attribute or doc misattachments, every one of
  which compiled, passed the suite, and left the declared gate green. Moving
  line ranges between files orphans whatever sits at a boundary, and only
  reading each item against its own docs and attributes finds it.

  Five files declare the gate command by hand and nothing binds them to each
  other. They were updated together here; the duplication remains.

* **`--help`'s routing vocabularies are derived from the enums (043)** — the
  body lists twelve call sites, two tiers and five effort levels, and the test
  pinned **three** of the twelve by hand. A thirteenth call site would be
  settable through `PARALLAX_MODEL_*` and `PARALLAX_EFFORT_*` while absent from
  `--help`, with nothing failing. That is 034's defect, still live in the one
  block 034 did not reach.

  All three vocabularies now derive from `CallSite::ALL`, `Tier::ALL` and
  `Effort::ALL`. No new constant list was introduced: each type already
  exposes `suffix()` or `as_str()`, and a fresh table of names would have been
  a fourth hand-written list reproducing the defect.

  **The check matches whole tokens, never `contains`.** `VERIFY` is a substring
  of both `GROUNDED_VERIFY` and `RESEARCH_VERIFY`, and `high` of `xhigh` — so
  the previous substring check passed on a help body listing only the longer
  name. Verified: removing the standalone `high` from the `LEVELS:` line left
  the old check green and fails the new one. Same collision class as the
  six-line window 040 removed.

* **`Config::from_env` documents what adding a variable commits you to** — that
  every default must be stated in both `--help` and the README, and that a
  named constant used as a default has to live in a file
  `config_facts::SOURCES` reads. Both were enforced already and both were
  learned by hitting the failure; the note moves that to before the build.

  The list itself is **not** copied into the doc. Restating a derivable fact is
  the defect this whole run has been removing, and the failure already prints
  the current contents. Widening `SOURCES` to every file was considered and
  rejected: `lookup_constant` returns the first match for a bare unqualified
  name, so an enumerated-everything list restores the whichever-came-first
  ambiguity FR-004a exists to make unrepresentable. Path-qualifying the
  constant is the route that scales, and it selects the file to read.

## [0.5.0] - 2026-07-27

### Fixed

* **One `Config` fixture for the library's unit tests (042)** — four modules
  hand-rolled the same 21-field literal, and it had already drifted:
  `server.rs` used `max_retries: 1` where the three client modules used `2`,
  for no recorded reason and with no test depending on it. Each copy was one
  more place a newly added field silently gets a value nobody chose. A shared
  `config::test_config()` replaces them; the three that need a capability gate
  override that one field with struct update syntax, so the difference is the
  only thing written down.

  `tests/integration.rs` keeps its own copy and that is deliberate: an
  integration test is a separate crate linking the library compiled *without*
  `cfg(test)`, so a `#[cfg(test)]` item does not exist for it — the same
  linkage that forced `config_facts` into the binary crate. Making it reachable
  would mean shipping test scaffolding in the public API, a worse trade than
  one duplicated fixture. The `examples/` fixtures are untouched.

  **Two doc blocks were attached to the wrong functions**, introduced by 040's
  module split and found while auditing this: `stated_in_help`'s documentation
  sat above `is_absence_sentinel`, and a stranded copy of it above
  `variables_without_defaults`. Misattached documentation compiles, passes
  every test, and leaves the gate green — so it was found by walking each item
  and asking whether its doc block describes it, not by any check.

* **A default model with no price row now fails the build (041)** —
  `config.rs`'s `DEFAULT_MODEL` and `telemetry.rs`'s `PRICING_PER_MTOK` both
  name model ids and nothing linked them. Renaming a default to an id absent
  from the table costed every run at the conservative fallback with
  `pricing_known = false`: an over-estimate reported as though it were a price,
  with no test failing.

  The check reads both constants rather than restating either — a test spelling
  out `"claude-opus-4-8"` would pass while the code moved underneath it, which
  is the defect and not the check. `DEFAULT_VOYAGE_MODEL` is covered too:
  naming only the constant that prompted this would be the hand-written list of
  one that 040 found *inside* the feature written to abolish hand-written
  lists.

  Verified by mutation — renaming `DEFAULT_MODEL` to an unpriced id fails
  naming the constant, the id, and both remedies.

* **Every configuration default is now resolved or the build fails (040)** —
  three features built checks binding an operator-facing document to
  `config.rs`, and each closed part of the loop while reporting it closed. 034
  pinned five defaults by hand; 036 replaced them with a scan that read defaults
  out of source, but only those written as a bare numeric literal; 039 copied
  that scan for the README and inherited its blind spot. When the scan's digit
  filter came up empty it moved on **without recording that it had skipped one**.

  Demonstrated before the fix: setting both documents to a wrong
  `GROUNDED_VERIFY_MAX_BYTES` of `999999` left every test green. It now fails in
  both documents at once, naming the variable and quoting each.

  **The silent skip was the defect, not the missing coverage.** A default that
  cannot be read is `Unresolvable`, which fails naming the variable, the
  expression found, the shapes handled, and both remedies — there is no state
  meaning *skipped*. A default naming a constant that is not in any file the
  check reads is a separate state with the opposite remedy, because "teach the
  resolver this shape" is wrong advice when the shape was read fine and the
  missing thing is an entry in `SOURCES`. Coverage is now an equation replacing
  a `checked >= 8` floor that the literal-valued variables cleared on their own
  while three of four shapes went unexamined.

  One resolver in `src/config_facts.rs` replaces two near-duplicate scans that
  had already drifted — one guarded a quote the other did not, one excluded the
  test fixture, only one had a coverage floor. That duplication is how 039
  inherited 036's blind spot, so both copies are gone rather than both patched.
  Constants resolve from an **enumerated file set**, never a crate search: Rust
  permits one name in several modules, and an unrestricted search would compare
  a document against whichever declaration it reached first.

  **Three checks that passed for reasons unrelated to what they verified.** The
  document comparison joined a six-line window and asked whether the value
  appeared anywhere in it, so a wrong single-digit default matched a
  neighbouring row and passed — `999999` had failed only because six digits
  rarely collide. It now compares against each document's structured default
  marker exactly, which immediately surfaced that `--help` stated no default for
  `RESEARCH_CONCURRENCY`. The coverage equation compared the fact vector against
  itself, so a dropped variable shrank both sides and stayed balanced; it now
  compares against a count taken from the call markers alone, sharing no code
  with extraction. And the first extractor reported *confidently wrong values* —
  `ANTHROPIC_API_KEY`, which has no default, resolved to the API base URL —
  because its window ran past the end of its own statement.

  All eight documented failure messages were mutated into firing one at a time
  and the message each produced recorded, in
  `specs/040-unresolvable-default-fails/contracts/failure-modes.md`. Two of the
  three defects above were found that way; a failure surface nobody has seen
  fire is a claim, not a check.

  The pre-merge review then found four more shapes returning wrong values, all
  one root cause: **resolution succeeded on a prefix of what it read instead of
  requiring it consumed the whole expression.** `RESEARCH_CONCURRENCY_MAX / 4`
  resolved to `32` for a default of 8; `3u32` to `332`; a doc comment quoting a
  superseded `const` beat the real declaration; a path-qualified constant
  resolved to whichever file declared the name first. Each balanced every
  invariant and then failed naming the *documents* as wrong, whose cheapest
  green is to copy the fabricated value into both — a corruption cycle 036's
  skip never had. Literals are now parsed and re-formatted rather than built by
  deleting characters, a path qualifier selects which source is searched,
  comments are stripped before scanning, and an expression with anything left
  over is `Unresolvable`.

  Two duplications were removed rather than documented: `main.rs` carried a
  second `LOG_LEVEL` default duplicating `config.rs` (both now read one named
  `DEFAULT_LOG_LEVEL`), and the no-default variable list was five hand-written
  names inside the feature that exists to abolish hand-written lists. The module
  was split at the seam the review named — `config_facts/{mod,source,documents}.rs`
  at 247/476/185 lines — after the single file reached 853.

* **The README's configuration table is checked against `config.rs` (039)** —
  22 rows restating a variable name and its default, hand-written with nothing
  binding them to the code. 034 and 036 fixed exactly this for `--help`, first
  for presence and then for values, and left the identical table one file over
  unguarded. That is the §10 rule broken in the file next to where it was
  applied.

  The test derives the pairs from `config.rs` the same way, so both drift modes
  fail. Mutation-verified: changing a README default gives
  `RESEARCH_CONCURRENCY applies 8; README row: … 16`, and deleting a row gives
  `README config table omits: ["MAX_RETRIES"]`.

  The table stays hand-written rather than generated, because its *Purpose*
  column is reasons and reasons have no source to derive from. Derive the
  facts, hand-write the reasons — this checks the facts and leaves the prose
  alone.

  **The first version of this test reported every variable missing, and the
  test was wrong, not the README.** `include_str!` reads the file as it sits on
  disk, which is CRLF here, so a blank-line boundary search on `

` matched
  nothing and the extracted table came out empty. It now normalises line
  endings and asserts the extraction found more than fifteen rows, so a
  boundary search that breaks again says so instead of blaming the document.

### Added

* **Contract files and tests for the four tools that shipped without them
  (038)** — `decide`, `diverge`, `elicit` and `grounded_verify` had no
  `.tool.json`, so four of fifteen tools had nothing for the constraint
  comparison 029 added to run against. Contract coverage goes 12 files / 5
  testing modules to 16 / 9.

  **These tools were not unguarded in the usual sense** — their schemas are
  derived from Rust types and validated at registration. What was missing is a
  checked-in statement of intent to diff against, so a change to the input or
  output surface passed silently. 029 exists because two defects walked through
  a contract test that compared names only; these four could not run that check
  at all.

  The files are **baselines captured from today's schemas**, not specifications
  authored ahead of the code, and say so in their `$comment`. Nobody reviewed
  whether the current surface is the intended one; what starts now is that
  changing it fails until the contract is updated deliberately.
  Mutation-verified — adding an input property to `DecideParams` fails with
  `decide input properties drifted from the contract`, listing both sets.

## [0.4.0] - 2026-07-26

An audit release. Nothing here was a feature request — every entry came from
asking what the code says about itself and finding it disagreed.

**The one behaviour change is 033**, sizing the research tier budgets from
measured history: `standard` 450 000 → 1 600 000 and `deep` 1 000 000 →
5 500 000. That raises what a run with no explicit `budget_tokens` may spend,
which is why this is a minor bump rather than a patch. Everything else is
documentation the binary now enforces, a refactor with no behaviour change, and
three principles recorded in the design corpus.

**What the audits kept finding was documents restating facts they could have
derived** — `--help` claiming a 30 000 ms timeout the code has not used since
018, a tool list of fourteen where the server exposes fifteen, five defaults
pinned by hand while fifteen more drifted freely. 037 records the rule that
falls out of it, and this release is the first where the checks enforcing it
exist.

### Fixed

* **`--help` defaults are derived from `config.rs`, not pinned by hand (036)**
  — 034 tied the help text to the config for *presence* and called the loop
  closed. It was half closed. Changing `MEMORY_RECALL_LIMIT` from 5 to 7 and
  `RESEARCH_CONCURRENCY` from 8 to 12 in `config.rs` left every help test
  green, because neither number was on 034's hand-written list of five.

  That is the same class as the defect 034 existed to fix — the help saying
  30000 while the code read 120000 — so the instance was fixed and half the
  class left open. The test now reads `parse_env("NAME", DEFAULT)` pairs out of
  the source and checks each against the help entry for that name, so a default
  that moves without its documentation fails, including for variables nobody
  thought to pin. Mutation-verified with the exact change that was previously
  silent: `MEMORY_RECALL_LIMIT applies 7, help says: … (default: 5)`.

  Writing it derived immediately found an edge a hand-written list would not
  have: `VERIFY_MAX_CLAIM_CHARS` is documented as a continuation line under
  `INPUT_MAX_CHARS` and shares its default, so the entry window has to reach
  backwards as well as forwards.

* **`--help` matches the runtime, and a test now keeps it that way (034)** —
  the help body advertised `REQUEST_TIMEOUT_MS` at 30000 while the code has
  read 120000 since 018, listed 7 of 20 environment variables, omitted both
  routing namespaces entirely, and named `VERIFY_MAX_CLAIM_CHARS` as though it
  were canonical rather than the deprecated 002-era alias `config.rs` honours
  only when `INPUT_MAX_CHARS` is unset.

  It now covers every variable, grouped by whether it is always read, gates a
  capability, or belongs to a subsystem, plus the `PARALLAX_MODEL_*` /
  `PARALLAX_EFFORT_*` namespaces with their call sites, tiers and levels.

  **The reason it drifted is the part worth fixing.** 027 corrected that same
  timeout in `README.md` and `CLAUDE.md` and never touched this block; a later
  loose-ends sweep re-checked those same two files. Both passes looked for
  documentation where documentation *looks* like it lives, and `--help` is the
  only pre-runtime contract a caller sees — an operator who runs `--help` and
  then starts the server was getting two different mental models.

  So the help body is now a testable `help_text()` string, and three tests
  compare it against `config.rs` itself: every variable the config reads must
  appear, both routing namespaces and their vocabulary must appear, and stated
  defaults must be the ones the code applies. Mutation-verified — restoring the
  stale timeout and dropping one variable fails with `timeout default drifted`
  and `--help omits variables that config.rs reads: ["RESEARCH_CONCURRENCY"]`.

### Changed

* **Three cross-cutting principles recorded in `NEW_SERVER_DESIGN.md` §10
  (037)** — the 027–036 arc produced rules for placing future work, not just
  fixes to past work, and §10 is where they belong beside the operator-owned vs
  caller-owned test.

  **The verification ladder.** Five rungs, and the point is not that a test
  gets stronger — it gets *closer to what it checks*, and each rung fails
  differently. A test listing what to check inherits whoever wrote the list;
  deriving expectations from the same source production reads collapses the
  test's blind spot into the editor's, so drift between the two stops existing.
  Recorded with its cost, which is what says when not to climb: a derived check
  can no longer tell you a value is wrong, only that the two agree. Both
  directions were run in this arc and both were right — `--help` defaults are
  derived because the failure was drift, while the research tier budgets are
  deliberately *not* derived from observed runs, because a truncated run
  encodes the ceiling that truncated it. That is the circularity that produced
  the quick tier's 250 000.

  The top rung — making the class unrepresentable — is what
  `deny(clippy::unwrap_used)` does at the type level, and Principle III already
  says so. What the audits found is that it was being applied only where a lint
  happened to exist.

  **Derive the facts, hand-write the reasons.** The caller-visible surface is
  canonical for facts; `README.md` and `CLAUDE.md` are downstream of it, and a
  sweep that searches the documents is one refactor from being wrong. It
  inverts for reasons, which have no source to derive from. Nearly every
  documentation defect in this arc was a document restating a fact it could
  have derived.

  **Ask what fails silently, not what is currently wrong.** Two silences worth
  telling apart: `CallSite::index` would have failed while the system kept
  working — a valid client, a real model, a plausible bill — and `--help`
  failed because nobody re-reads it.

  Docs only.

* **`CallSite::index` is derived from the discriminant instead of hand-written
  (035)** — it was a twelve-arm `match` mapping each variant to a literal,
  which meant two orderings (`index` and `ALL`) that had to agree. `ClientPool`
  keys its per-site array on the result, so disagreement would not fail loudly:
  one call site would receive another's client, and the invocation record would
  attribute cost to a model that never ran.

  **This is not a bug fix, and the distinction matters.** Both drift directions
  were already caught — reordering `ALL` failed `index_matches_all_order`
  naming the site, and adding a variant was a compile error at two
  exhaustiveness sites. Verified by mutation before changing anything. What the
  change buys is removing the class rather than guarding it: a fieldless enum
  casts to its declaration order, so there is no second ordering left that
  *can* disagree.

  A linear `ALL.iter().position(..)` was rejected — it returns an `Option`
  whose `None` arm is unreachable, and Principle III's ban on `unwrap` in
  production would make that arm either a silent fallback or a panic. The cast
  has neither problem. `strum::EnumCount` was rejected as a dependency for
  something a cast already gives.

  The guarding test is kept, narrowed to the one invariant that survives —
  `ALL` written in declaration order — and extended to catch a duplicate entry,
  which would give two sites the same index and leave a slot unreachable.

* **Research tier budgets sized from measured history (033)** — `standard`
  450_000 → 1_600_000 and `deep` 1_000_000 → 5_500_000, each the tier's own
  declared caps multiplied by one measured figure (2 508 tokens per claim per
  pass).

  **The base rate decided this, not the derivation.** A `decide` pass
  recommended leaving the budgets alone and making truncation louder instead;
  its confirmation `verify` refuted that 3/3, on the ground that three observed
  trips against an *unknown* total supports no conclusion either way. That
  total turned out to be queryable — 019 put the tier on the invocation record
  — and the history says: **standard tripped 3 of 3**, spending 503k, 643k and
  949k against a 450_000 cap, while **quick trips 0 of 7** with a median of
  239k. The old standard default was not an occasional edge case; no standard
  run has ever finished inside it.

  Deep is the weaker half and is labelled as such in the code: **no deep run
  has ever executed.** It was nearly held back for that reason, until the tier
  ordering forced it — deep declares strictly more than standard in every
  dimension, so a smaller budget would make the more thorough tier truncate
  harder. `tier_table_matches_the_design` caught that when it was first written
  the other way.

  Also records that **the ceiling is soft**: the budget is probed before and
  inside each unit of work, so it stops new tasks while in-flight ones finish.
  Those standard runs recorded 1.1× to 2.1× over their nominal cap. A budget is
  the point a run starts winding down, not the most it can cost — which is both
  why the old 450_000 was already yielding 949k runs and why a larger nominal
  value is the honest way to say what was happening anyway.

* **The five single-shape corrective handlers moved to
  `src/server/correctives.rs` (032)** — `verify`, `unstick`, `decide`, `elicit`
  and `diverge` are structurally identical and sat in `server.rs` with
  everything else. Both reviewers of 028 named this the split seam; it was
  deferred from that feature so its diff would show only the move, which is
  what it does — the moved bodies are content-identical apart from the
  visibility keyword, and `server.rs` shows deletions plus one `mod` line.

  `check` and `grounded_verify` stay put deliberately. Each holds its client in
  a startup-built deps struct and needs a different entry point, so moving them
  would fold a reshape into a relocation.

  Effect is smaller than the file size suggests, and worth stating plainly:
  `server.rs` goes 2108 → 1956 lines, but 908 of those are its test module.
  Production drops 1201 → 1048. The remainder is dominated by fifteen
  `#[tool(...)]` declarations whose description strings rmcp requires in a
  single impl block — not further splittable without fighting the macro.

  No behaviour change.

* **Every configuration variable is now classified against the operator-owned
  vs caller-owned test (031)** — `NEW_SERVER_DESIGN.md` §10 previously stated
  outright that the remaining variables had never been checked against the rule
  it records. They have been, and the section now carries the result rather
  than the disclaimer.

  All 21 settings land: credentials, deployment identity, and the two security
  boundaries (`GROUNDED_VERIFY_ROOT`, `FETCH_ALLOW_PRIVATE`) are operator-owned
  by construction — a caller-settable confinement root is the hole it exists to
  close. `CHECKPOINT_GATE_PATTERNS` is operator-owned on the layer argument:
  the watchdog fires what the model cannot self-diagnose, so letting the caller
  tune its triggers inverts the layer. The three already-caller-facing settings
  are unchanged.

  **Two genuine candidates were found and deliberately not built** —
  `REQUEST_TIMEOUT_MS` and `GROUNDED_VERIFY_MAX_BYTES`, both recorded with the
  reason. The rule says which way a setting leans; leaning is not the same as
  earning a tool argument, and writing that distinction down is the point of
  auditing rather than expanding.

  No code changes.

## [0.3.0] - 2026-07-26

Makes the server's cost-and-rigor controls reachable by the thing that actually
makes the calls. Every addition is backward-compatible: each new tool argument
is optional, both new record columns are nullable and additive, and a caller
that supplies none of them produces requests byte-identical to 0.2.0.

**Two features documented in the 0.2.0 notes are first tagged here.** The
`[0.2.0]` block below describes per-call-site reasoning effort (022) and the
silent-phase-failure fix (023), but both merged after the `v0.2.0` tag was
placed — `git show v0.2.0:src/routing.rs` contains no `EFFORT_PREFIX`. A reader
comparing that tag against its own notes would find features the code does not
have. Released history is not rewritten and the tag is not moved, on the same
reasoning 027 used when correcting a false claim in those notes: the record of
what was published stays as published, and the correction lives in the block
that follows. So 022 and 023 ship for the first time in this tag.

**Everything in this release was verified against live infrastructure**, not
only against tests. That mattered: verifying 027 is what surfaced 030.

### Added

* **Per-call reasoning effort, pass count, and research concurrency (028)** —
  the calling model can now set these for a single invocation, with no file
  edited and no session restarted. `effort` on the seven correctives (`verify`,
  `unstick`, `diverge`, `decide`, `elicit`, `grounded_verify`, `check`),
  `passes` on the three ensemble tools, and `constraints.concurrency` on
  `research`. Every argument is optional; omit them all and outbound requests
  are byte-identical to before.

  **Why this was wrong before.** 022 put effort in `PARALLAX_EFFORT_*` by
  mirroring 018's `PARALLAX_MODEL_*` shape — a copy, not a decision. The two
  are not the same kind of knob: which model runs a call site sets the rate the
  operator is billed at, while how much reasoning one task deserves is a
  per-task judgment. The consumer of this server is a model, so a control
  reachable only by editing JSON and restarting is unreachable in practice.
  `research`'s `depth` and `recall`'s `limit` were already caller-facing in the
  same codebase; the test that distinguishes them is now recorded in
  `NEW_SERVER_DESIGN.md` §10. `MEMORY_RECALL_LIMIT` needed no work — `recall`
  already took a per-call `limit`, and it is now cited as the prior art with a
  confirming test.

  **Lowering only, for anything that multiplies model calls.** `passes` and
  `concurrency` may be reduced by a caller, never raised: each raise buys work
  the operator did not authorise. They differ in how the ceiling is enforced,
  deliberately — an over-large `passes` is **rejected**, because a silently
  reduced count would make the returned confidence rest on a narrower basis
  than the caller believes, and confidence is what the tool is read for. An
  over-large `concurrency` is **clamped**, because it is advice about running
  work already authorised and failing a valid run over a performance hint costs
  more than it protects. Effort is exempt from the rule: it changes how one
  call's budget is spent, and `MAX_TOKENS` already caps that.

  **Spend stays explainable.** `invocation_records` gains nullable `effort` and
  `passes` columns holding the caller's **overrides only** — never the configured level,
  which is constant, already printed in the startup routing table, and not a
  single value at all for an invocation spanning several call sites. Additive
  migration on the `depth` pattern, and both are exported as
  `parallax.effort`/`parallax.passes` spans attributes so the SQLite record and
  the OTLP surface cannot disagree — the property the 007 contract exists to
  guarantee.

  `ANTHROPIC_API_BASE` is now configurable. It exists for the test suite: the
  per-effort clients were previously built against a hard-coded production
  endpoint, so a call carrying an effort left the `ModelClient` seam entirely
  and a `cargo test` run opened real connections to the Anthropic API. Pointing
  the whole pool at one base makes the suite hermetic, which Principle IV
  requires and which is what let the wire-level test for this feature exist at
  all.

  Internally, the client pool now pre-builds every `(routed model, effort
  level)` pair over one shared HTTP transport. The set is bounded at six effort
  states by the routed model count, so a per-call effort is a lookup rather
  than a construction — and the `ModelClient` seam is untouched, upholding 018
  research D2 rather than reversing it.

### Changed

* **An effort rejection names which setting caused it (027)** — when the
  provider rejects a request for the reasoning-effort parameter, the error now
  appends the model it was sent to, the level that was sent, and both remedies
  (unset the `PARALLAX_EFFORT_*` variable covering the call site, or route the
  site to a model that accepts effort). The provider's own message is kept
  beside it, never replaced.

  The guard is narrow on purpose — a client-error status, an effort actually
  configured, and a body naming the parameter. A rejection with any other cause
  reads exactly as it did before, because a confident wrong diagnosis in front
  of an operator is worse than a bare message. If the provider rewords its
  rejection the hint stops appearing and the message degrades to today's
  behaviour, which is the safe direction.

  No model-capability table and no startup refusal: the fact comes from the
  provider at the moment it is true, so a family released after this binary was
  built behaves identically to one known at build time, and no configuration
  that would have worked is prevented from starting.

### Fixed

* **The effort rejection names the per-call source too (030)** — 027's message
  offered two remedies: unset the `PARALLAX_EFFORT_*` variable, or route the
  call site to a model that accepts effort. 028 then added a third way to set
  an effort — the per-call argument — and did not update the message.

  Found by verifying 027 live, which is the case that had never been exercised:
  a caller-supplied `effort` with **no variable set anywhere**, told to unset a
  variable that did not exist, while the remedy that actually applied went
  unmentioned. The message now names all three, with the per-call argument
  first because dropping it is the only one needing no restart.

  All three are listed rather than the applicable one selected, because the
  client genuinely cannot tell them apart: the pool serves the *same* client
  for a configured `low` and a caller-supplied `low`, and that sharing is the
  point of keying on `(model, effort)`.

* **The published schema no longer contradicts the server (029)** — `passes`
  derives from a Rust `u8`, so the schema shown to the calling model advertised
  `minimum: 0, maximum: 255` while the server rejects `0` and rejects anything
  above the configured count. A model reading the schema was told values were
  valid that the server refuses. The derived schema now states `minimum: 1`,
  and the contract records that the effective maximum is the deployment's
  configured count rather than a fixed number, so it cannot appear in a schema
  at all — a request above it is rejected with an error naming the ceiling.

  **The larger half is the test gap that let it ship.** The contract tests
  compared property *names* and the `required` list, never constraints. Two
  defects passed through: this one, and `effort` shipping as an untyped string
  in 028 while its contract claimed an enum. All five contract tests now compare
  declared constraints, following `$ref` into `$defs` so a referenced enum
  neither hides a mismatch nor manufactures one. Mutation-verified: removing the
  bound fails the test naming the property and both values.

* **A false claim in the 0.2.0 notes, corrected here rather than rewritten
  (027)** — the 022 entry below states that `output_config.effort` is "the
  control that every routed family accepts". **That is false.**
  `claude-haiku-4-5` rejects it with a 400, and that is the model
  `018/quickstart.md` recommends for the bulk tier — so the project's two
  standing recommendations were jointly a failing run, observed in production on
  2026-07-25. Released history is not edited; the sentence stands below as
  shipped, and this is its correction. The same false claim in
  `docs/design/SDK_LANDSCAPE.md` and `specs/018-model-routing/research.md` — not
  released history — has been fixed in place. 022's own
  `spec.md:186` said support varies by family and was right; the other two
  artifacts were the error.

* **`PARALLAX_MODEL_*` and `PARALLAX_EFFORT_*` are documented (027)** — features
  018 and 022 shipped both namespaces without adding them to `README.md` or
  `CLAUDE.md`, whose configuration sections enumerate every other environment
  variable. Also corrects `REQUEST_TIMEOUT_MS`'s documented default, which read
  `30000` in three places after 018 raised the code to `120000`.

## [0.2.0] - 2026-07-25

The project's first tagged release. Everything before it shipped only as merged
commits on `main`.

**Two internal constants in this release are underived rather than measured**,
and are recorded here so a later change to them reads as routine rather than as
a correction. The per-call output ceiling (32 000 tokens) was raised after a
real truncation whose size was unknown, because the failure recorded zero
tokens — the defect that the metered-failures work in this same release fixed.
No truncation has occurred since, so it remains unmeasured. The default token
budgets for the standard and deep research tiers have never been measured
either; the invocation record only began storing a run's tier in this release,
and those tiers accrue data only when deliberately exercised. Both are internal
defaults, overridable per call, and not part of any published interface.
Retuning either is an ordinary change for a subsequent release.

Rolls up the post-#38-merged work on `main` (#38–#42) alongside features
018–021. The agent doesn't carry `ANTHROPIC_API_KEY`, so live-dogfood freshness
is not re-fired in this arc; the #42 stamps therefore read "Mechanism
re-verified" rather than "Re-verified" (see the *Docs* entry below for the
rationale).

### Added

* **Per-call-site reasoning effort (022)** — each of the twelve model call sites
  can request a reasoning-effort level from the provider, over a
  `PARALLAX_EFFORT_*` namespace mirroring `PARALLAX_MODEL_*`: per-site and
  per-tier, most-specific-first, and resolved **independently of the model**, so
  the bulk tier can carry a cheap effort without also naming a model. Levels are
  `low`, `medium`, `high`, `max`, `xhigh`; an unrecognised suffix or an
  unparseable level is a startup error naming the variable, on the same reasoning
  018 used — a setting that silently does nothing leaves the operator believing a
  call site changed when it did not.

  **Off by default, and provably so.** Absent is a distinct state from `high`,
  not a synonym: an unset call site sends no `effort` field at all, so the
  request body is byte-identical to before. A wire test fails if the key appears.

  The client pool now keys on `(model, effort)` rather than model alone — two
  call sites on one model at different efforts need separate clients, or the
  first site's effort would ride on the second's calls.

  This discharges the deferral named in 018 research D7, under a different
  mechanism than the one deferred: `thinking: {"type": "disabled"}` is still
  rejected by Fable 5, and the control that every routed family accepts is
  `output_config.effort`. Which level suits which call site is deliberately not
  shipped — that wants measurement, and a recommended default on no evidence
  would be the guessing this project keeps having to undo.

* **Rigor tier on the invocation record (019)** — `invocation_records` gains a
  nullable `depth` column, stamped `quick`/`standard`/`deep` for `research` and
  left NULL for every other tool. Additive, pragma-guarded `ALTER TABLE`, the
  same shape as the 017 and 018 migrations; rows written before it read back as
  `None` rather than a guessed default. The gap this closes is concrete: 59
  recorded research runs exist and not one of them can be attributed to the
  ceiling it ran under, which is why the standard and deep budgets are *not*
  being re-tuned in this change. The tier is captured at request time, so a run
  that fails or is cancelled still records which ceiling it was held to — the
  case most worth knowing about when sizing a budget. Mirrored to OTLP as
  `parallax.depth`, emitted only when the tool has a tier so tiered runs stay
  separable (`specs/007-observability-layer/contracts/telemetry.md`).

* **Per-call-site model routing (018)** — each of the server's twelve model
  call sites can run on a model chosen for the work it does, instead of all
  twelve sharing one `ANTHROPIC_MODEL`. Two work-kind tiers (`bulk`, holding
  only research extraction — the one call site whose volume scales with the
  number of fetched sources — and `judgment`, holding the other eleven) over a
  reserved `PARALLAX_MODEL_*` namespace, with per-call-site overrides resolved
  most-specific-first. The namespace is validated as a whole: an unrecognised
  suffix is a startup error naming the variable, which is what makes a
  misspelled route visible rather than a bill that silently never drops. A
  resolved routing table is logged to stderr before serving. `ModelClient`
  keeps its exact signature — the model stays a property of the client
  instance, so routing is construction-time and the process holds one client
  per distinct resolved model. **Off by default**: unset means the pre-018
  behavior, byte-identical costs included.

  Cost accounting became per-model as a consequence: once one invocation can
  span models, a single rate applied to summed tokens is wrong under either.
  An invocation still produces exactly one audit record and one exported span;
  the record gains `models` and `usage_by_model` (two nullable columns via a
  pragma-guarded `ALTER TABLE`; pre-existing rows read back as the
  single-model records they were, no backfill), and `cost_usd` becomes the sum
  over participants at each one's own rate. The attributed model — the record's
  `model` column and the span's `gen_ai.request.model` — is the participant with
  the most **measured tokens**, deliberately not the most cost, because an
  unpriced model falls back to Opus-tier rates and would otherwise win
  attribution by merely lacking a price. `parallax.cost` and
  `gen_ai.client.token.usage` are now recorded once per participating model;
  the invocation counters are not split, since that would stop them counting
  invocations. The 007 telemetry contract is amended in-change.

  Pricing gains the Claude 5 rows. This was not theoretical: `claude-fable-5`
  bills at $10/$50 against an Opus-tier fallback of $5/$25, so a deployment
  routed there was under-reporting spend by half. A new `pricing_known` flag
  distinguishes a looked-up price from the fallback — necessary precisely
  because `claude-opus-5` matches the fallback exactly, making "correct by
  lookup" and "correct by coincidence" otherwise indistinguishable.

  The per-call output budget rises from 4 096 to 16 000 tokens, derived from
  the largest mode schema's own bounds (~3 500 tokens of answer) at ≥4×, with
  the request timeout raised alongside it: on Claude 5 families, omitting
  `thinking` runs adaptive reasoning charged against the same ceiling, so the
  old budget could truncate a verdict before its JSON was emitted. The request
  shape stays family-agnostic — no `thinking` field, which is the one form
  every family accepts. **Named deferral**: per-family thinking suppression,
  to be decided on measured cost (research D7). No tool's input or output
  schema changes, and no caller-supplied value influences which model answers.
  `SDK_LANDSCAPE.md` amended in-change; artifacts under
  `specs/018-model-routing/`.
* **Memory consolidation and auto-capture (017)** — the write-path half of
  the memory layer. Supersession and merge run on admission: a
  deterministic cosine screen (0.75) gates one budgeted decline-biased
  judgment; updates supersede (status change with attribution, never
  deletion), near-duplicates merge at ≥ 0.90 to a byte-identical survivor
  under a trust guard that doubles as the promotion path
  (re-admission). Decay is ranking-only via a reinforcement-refreshed
  recency clock. The end-of-turn review hop gains a third judgment:
  capture — a demonstrably working approach or diagnosed failure may
  propose one candidate memory per turn (capped 2/session), stored
  untrusted/quarantined and never auto-promoted; with memory configured
  the turn hop now runs every turn end. First `ALTER TABLE` migration
  (pragma-guarded, fixture-tested); new `memories.status` dimension
  filtered to active across every retrieval path; new
  `consolidation_records` audit table mirrored to OTLP. All three spec
  clarifications decided via `decide` under the margin protocol.
  `MEMORY_LAYER.md` amended in-change; artifacts under
  `specs/017-memory-consolidation/`.
* **Push memory (016)** — the push half of `MEMORY_LAYER.md`'s "effortless,
  not manual" contract: a new harness-triggered, memory-gated `surface`
  tool (invoked by an installable `UserPromptSubmit` hook) surfaces the few
  most relevant trusted stored memories into the assistant's context at
  each turn start as clearly-labeled advisory context (verbatim content +
  memory id + trust + a `forget(<id>)` contestability pointer).
  Deterministic end-to-end — no model pass; relevance floor 0.55 / cap 3;
  once-per-session suppression derived from the feature's own audit rows;
  hard 500 ms fail-open budget; new `push_records` audit table mirrored to
  OTLP. Memory-off behavior unchanged; nothing fires until the hooks
  integration is installed. All three spec clarifications were decided via
  `decide` under the order-bias experiment's margin protocol. Spec/plan/
  contracts under `specs/016-push-memory/`.
* **decide order-bias experiment** (`claudedocs/experiments/decide-order-bias/`):
  pre-registered test of the design corpus's "permute order" judge-bias clause
  against the shipped single-pass `decide` — 250 live calls over 70 fixture
  decisions with an identical-order retest arm as the noise floor, including
  a power extension the `decide` tool itself selected (dogfooded, with a
  permuted confirmation pass). Final result: **no order bias at any tested
  k** — 2 options 5%/5% (measured null), 4 options pooled n=40 18.8%/17.5%
  (p=0.51; the interim 30%-vs-10% directional effect was refuted with
  power). Durable findings: sampling instability dominates four-option
  near-ties (17.5% identical-order flips), and the score margin encodes all
  instability — every flip of any kind sat at margin ≤ 16, margin ≥ 17 was
  perfectly stable across the whole experiment. Corpus §4 amended
  in-change; margin-gated permutation is rejected as a feature.
* **Preference enforcement at the end-of-turn checkpoint (015).** The
  `checkpoint_turn` review hop now judges the turn — final message wording
  plus observable in-turn activity — against recalled **trusted** stored
  preferences (the same trusted lesson/fact population the action gate
  treats as constraints) and flags a violation quoting the stored
  preference verbatim with its provenance (memory id, trust standing), so
  the model can revise or explicitly contest it. One hop still (the two
  judgments share the layer's single model pass), flag-only authority
  (never hold, never rewrite), fail-open, cooled down by memory id, and
  byte-identical behavior when memory is unconfigured. New
  `preference_violation` signal kind on checkpoint records; no new tools,
  config, or storage schema. Closes the capture → store → recall →
  **enforce** loop from `PREFERENCE_ELICITATION.md` (amended in-change);
  spec/plan/contracts under `specs/015-preference-enforcement/`.

### Security / Dependencies

Three transitive advisories cleared via three lockfile-only commits (#38).

* `quinn-proto` 0.11.14 → 0.11.16 — high, CVSS 7.5 (RUSTSEC-2026-0185).
  Transitively pulled in via `reqwest`'s `http2` feature. Pulled in
  `chacha20 0.10.1`, `cpufeatures 0.3.0`, and a second `rand 0.10.x` major
  (parallel to the existing `rand 0.9.x` already in the lockfile).
* `anyhow` 1.0.102 → 1.0.104 — unsound `anyhow::Error::downcast_mut`
  (RUSTSEC-2026-0190). Transitively pulled in via `prost-derive` → `prost`
  → `opentelemetry-otlp`.
* `spin` 0.9.8 → 0.9.9 — yanked. Transitively pulled in via `flume`
  → `sqlx`.

Zero `Cargo.toml` changes; three sequential commits, each pinning a
single advisory to its dep bump.

### Fixed

* **Research reported success when an entire phase failed (023).** Per-source
  and per-claim failures degrade a run by design (004 FR-013) — the item is
  dropped, counted, and the run continues. Nothing distinguished *every* item
  failing from a set of pages that genuinely held no claims, so both collapsed
  to the same empty answer with `outcome: success`.

  Found in production: setting a reasoning effort on a call site routed to a
  model that does not support the parameter made every extraction call return a
  400. The run reported `sources_found: 10, sources_fetched: 0`, an empty
  answer, `confidence: 0`, and six plausible-looking gaps — indistinguishable
  from "the web does not know", which was false. Every fact needed to detect it
  was already in the run.

  The search phase had the right rule all along: it propagates when no search
  succeeded. Extraction and verification now do the same. The distinction drawn
  is between *nothing to say* and *a call that failed* — a page that loaded and
  held no readable text produced nothing without failing, so a run whose
  candidates are all unreadable still returns the honest empty answer.
  Degradation is untouched: one surviving source or claim is enough to continue.

* **Research reported confidence 0 for correct answers (021).** The top-level
  `confidence` was `mean(finding_confidences) × coverage`, and coverage was
  `sub_questions.len() − gaps.len()`, divided by the sub-question count. Those
  are two unrelated lists: sub-questions are the falsifiable questions the
  scope phase produces, gaps are free-form phrases the synthesis pass writes,
  and no entry in one corresponds to an entry in the other. Because the gap cap
  (10) exceeds the sub-question cap (7), zero was reachable by construction —
  and reached, on two live runs whose answers were factually correct and whose
  every claim had survived refute-biased verification at ~0.78.

  A confidence of exactly 0 asserts certainty of falsehood. Worse for a caller,
  it makes the field return the same value for a correct evidence-backed answer
  as for a demonstrably wrong one, so a caller that sees 0 on correct answers
  learns to ignore the field entirely — which removes the signal rather than
  making it conservative.

  The synthesis hop now keys each gap to the sub-question it concerns, as an
  index-aligned `gap_targets` array (parallel arrays because Principle II
  requires mode schemas to stay flat and closed — the idiom `decide` already
  uses). The server counts unclaimed sub-questions from those keys. A key that
  is out of range is discarded; several keys on one sub-question leave it
  unsettled once, which is the specific arithmetic whose absence caused the
  collapse. A length mismatch between the two arrays feeds the synthesis
  pass's existing retry and then its existing demotion path — never accepted,
  since reading absent keys as "concerns nothing" would report full coverage
  for a malformed response.

* **Failures that were billed now record their tokens (020).** A truncation and
  a refusal are HTTP 200 responses: the provider ran the model and charged for
  it, then returned a `stop_reason` the contract cannot use.
  `AnthropicClient::interpret` read `usage.output_tokens` to build the
  truncation message and then discarded it, and `run_recorded_usage` wrote an
  empty `ModelUsage` for every error class — so those rows read 0 input, 0
  output, $0.00.

  Investigating it showed the loss was wider than those two classes. When an
  ensemble fails to reach quorum, `dominant_failure` picks one error and drops
  the rest, discarding the tokens of the sibling failures **and** of every pass
  that completed successfully but could not form a verdict. Research's
  extraction and verification phases swallow per-item failures by design, and
  dropped their tokens with them — verification being the tool's dominant cost,
  that was the largest under-report of the three phases.

  The fix is one additive error variant, `AppError::Metered { source,
  input_tokens, output_tokens }`, rather than fields on the two classes.
  `outcome()` and `Display` delegate to `source`, so **the outcome taxonomy is
  unchanged** and attaching usage can never reclassify an error; `root()`
  recovers the wrapped error for matching. Tokens are raw rather than per-model
  because the producers (a client, an aggregator) know the count while the
  recorder knows the model — attributing them at the producer would mean
  guessing. A failure that genuinely cost nothing (timeout, transport error,
  invalid input) carries `(0, 0)` and still records empty.

  Research needed a further fix. Its pipeline can fail *after* most of its
  spend — synthesis is the last phase and propagates — so recording only the
  failing call's own tokens would show a plausible few thousand in place of the
  couple of hundred thousand the run cost. That reads as a real number, which
  is worse than the zero it replaced. The run meter is now attached to any
  error the pipeline propagates. Its per-model breakdown is flattened to totals
  in the process, so with routing configured a rare error row can price
  bulk-tier extraction at the judgment rate; over-estimating one row beats
  losing 99% of its tokens.

  Reviewing the change found the same defect at every other point that
  accumulates tokens and can then fail, so all seven are fixed rather than the
  two the issue named:

  * `decide` and `check` each run a violation-fed retry — two complete model
    calls — and recorded zero when the second attempt was still malformed.
  * `elicit` bills a recall hop before its pass, then two attempts.
  * `save` runs the entire verify ensemble before rejecting a refuted memory.
    That is the most expensive failure the memory layer has.
  * The checkpoint layer fails **open**: `recover` replaced a failed evaluation
    with a fresh zero-token result, so a boundary that ran a review hop and
    then failed reported a free evaluation that silently produced nothing.
    Failing open changes the verdict, not the bill.

  Consequences: spend stops being under-reported, and the per-call output
  ceiling becomes sizable from data, since a truncated call now says how much
  output it wanted before it ran out.

* **018 T012 and T013, deferred at the time, are done (020).** T012 needed a
  tracing capture harness only because the startup report was rendered inline;
  extracting it to the pure `RoutingTable::report` makes what the operator is
  told directly assertable — every call site present, in canonical order, each
  with a non-empty model and a setting that actually exists. T013 asserts that
  routing stays invisible to callers: no tool input property names a model or
  tier, no schema references `PARALLAX_MODEL_*` or `ANTHROPIC_MODEL`, and
  enabling routing adds no tool to the catalog.

* **Routed call sites recorded the wrong model, and were priced at its rate
  (018).** Routing itself worked — a call went to the client its call site
  resolved to — but the eleven single-model tools passed
  `config.anthropic_model` to `run_recorded` as the attributed model, so the
  invocation record named the server-wide default and `cost_usd` was computed
  at that model's rate. A `verify` routed to Sonnet 5 ($3/$15) was billed in
  the record at Opus 4.8 rates ($5/$25). Found by running 018's own T050
  validation sweep against the merged binary. `Parallax` now carries the
  resolved `RoutingTable` and every call site attributes through it; the
  now-redundant global `model` field is removed, which is how the compiler
  confirms no site was missed. Research was already correct — its `RunMeter`
  attributes per hop through the routing table.

  This is the same defect class `/speckit-analyze` caught for the checkpoint
  layer before 018 merged: attribution taken from global config rather than the
  resolved route. That instance was fixed; the eleven identical cases in the
  same file were not. The regression test this shipped without —
  `a_routed_call_site_records_the_model_that_served_it` — asserts that a routed
  tool's record names the routed model, and was confirmed to fail against the
  original bug before being kept.

* **Research verification judged from priors, not evidence (004/D3+D4).**
  The per-claim refute-biased verifier received only source titles/hosts as
  context — the fetched page text was dropped after extraction — so
  "default to refuted when support cannot be established" made verdicts a
  function of the judging model's training cutoff: a live run refuted
  "Rust 1.97.0 was released 2026-07-09" while the official announcement sat
  fetched in its own source list (found by the tool-catalog validation
  sweep). `SourceRecord` now retains the capped readable text internally,
  new `research/evidence.rs` deterministically selects a claim-relevant
  excerpt (word-overlap anchored, ≤3 sources × ≤4 000 chars), the verify
  context carries the excerpts, and the template directs the judge to test
  the claim against them rather than its memory. Nothing new reaches the
  wire (FR-012 re-asserted in tests). The scope prompt also gains a
  same-named-referent disambiguation rule (the sweep's second finding: an
  angle drifted to the RUST video game). 004 D3/D4 amended in-change.
* **Batch-screen false positive on distinct-target batches (006/D5).**
  `normalize_input` no longer drops an input-level `id` as volatile: it
  names the action's semantic target (for `forget` it is the entire
  payload), so dropping it made a finite batch of six distinct deletions
  normalize identically and fire a false repetition flag (017 T019 live
  dogfood finding). Retry loops on the *same* target still match and
  still fire — recall is unchanged; the harness's genuinely volatile ids
  (`tool_use_id`, `session_id`, `request_id`) stay dropped. Ground-truth
  table extended with both directions; `006` data-model amended in-change.

### Changed

* **Research result assembly extracted to `src/research/outcome.rs`.** The
  block was a pure function of finished run state sitting inside the five-phase
  spine; `pipeline.rs` goes from 712 to 642 lines. The extraction is what makes
  the published contract's promise testable — `coverage` equals the settled
  share of `sub_question_status` — which previously held only because two call
  sites happened to read the same helper. Three unit tests now pin it,
  including the case where the gap cap drops a gap whose sub-question stays
  correctly unsettled. No behaviour change.

* **`research` output: three fields added, one redefined (021).** Added
  `coverage` (settled share of scoped sub-questions), `refutation_rate`
  (refuted share of verified claims), and `sub_question_status` (each
  sub-question with a settled flag — the published basis for `coverage`, so the
  figure is checkable from the response rather than taken on trust). Those are
  compatible additions.

  **`confidence` keeps its type and range but changes value**: it is now the
  mean support of the findings the answer asserts, with no coverage factor. The
  prior figure remains exactly derivable as `confidence × coverage`, so nothing
  a caller could compute before is lost.

  Splitting the field was chosen over blending the multiplier so it could
  attenuate without annihilating. The blend would also have changed the field's
  stated definition — deleting the invariant that zero coverage forces zero
  confidence — while being the *less* detectable change, silently rescaling an
  unchanged field name where a new key is something a value-reading caller can
  notice. It would also have introduced a free parameter derived from nothing,
  making two deployments emit incomparable values under the same contract
  version.

  `gaps` deliberately keeps its wire shape as plain strings.

  `stats.stop_reason` gains `malformedsynthesis`. A synthesis whose gap list
  and sub-question keys disagreed in length twice used to demote under
  `grounding`, telling the caller the answer could not be cited when the
  grounding gate had never been reached. 004 FR-007 requires the accounting be
  honest, so the two now have separate reasons and separate demotion text. Making each gap an
  object carrying its key was rejected: a breaking type change for callers that
  read gaps as text, and gaps raised by the grounding gate have no sub-question
  to name and would have had to carry a false one.

* **Quick research budget raised 150 000 → 350 000 tokens (019).** The 004
  evidence-grounding fix gave each per-claim verification hop a real source
  excerpt instead of a title — the change that made verification worth running
  — and every quick run then tripped a ceiling that had not moved, dropping
  roughly 40% of its claims.

  The first attempt at the new number was 250 000: the tier's original 1.43
  headroom ratio (150 000 / 104 783) applied to a post-004 measurement of
  174 952. **That measurement was taken from a run which had itself stopped
  early and dropped 43 of 89 claims** — the cost of an incomplete run, and so
  an understatement. A run that completes measures **239 371 tokens** (77
  claims extracted, 77 verified, 8/8 sources — near this tier's structural
  maximum), which is 95.7% of 250 000. Applying 1.43 to the complete-run cost
  gives ~342 000, rounded to 350 000. Sizing a ceiling from a run that hit that
  ceiling is circular and always yields a number that is too low.

  Standard and deep are unchanged, deliberately — see the `depth` column above
  for why they are currently unmeasurable. Corpus amended in the same change
  (`RESEARCH_PRIMITIVE.md` §5, `specs/004-research-layer/research.md` D8).

* **Per-call output ceiling raised 16 000 → 32 000 tokens (019)**, after a real
  truncation. The 018 family sweep declared 16 000 validated, but it exercised
  only trivial inputs; a genuine four-option `decide` with a long context on
  `claude-sonnet-5` exhausted it. The mode schemas bound the *answer*, and on a
  model that reasons before answering the reasoning term is the larger one and
  is bounded by no schema. This number is **not** measured — the largest
  successful thinking-inclusive output on record is 3 135 tokens, and how far
  past 16 000 the failing call went is unknown, because a truncated invocation
  currently records zero usage (see *Known issues*). It should be re-derived
  once that is fixed. A post-change attempt to reproduce the failure (a
  four-option `decide` with a ~2 000-token context on `claude-sonnet-5`)
  **did not** reproduce it: the call returned 445 output tokens, nowhere near
  either ceiling. So the raise is currently unfalsified rather than validated,
  and the mechanism behind the original truncation is still unexplained.

* **OTel GenAI semconv deprecations cleared (#39, `eeb1608`).** The
  upstream `opentelemetry_semantic_conventions` crate deprecated its
  `attribute::GEN_AI_*` constants in the 0.32 train; CI's `-D warnings`
  turned the deprecations into 13 hard errors at `src/observability.rs`
  and 4 more at `examples/spike_otlp.rs`. The five canonical
  attribute-name strings (`gen_ai.operation.name`, `gen_ai.request.model`,
  `gen_ai.token.type`, `gen_ai.usage.input_tokens`,
  `gen_ai.usage.output_tokens`) are now declared locally — mirroring the
  existing `GEN_AI_PROVIDER_NAME` precedent at `src/observability.rs:37`.
  Stable OTel spec identifiers; the test assertions in
  `src/observability.rs` and `tests/integration.rs` already verify
  against them as raw string literals, so the local consts and the wire
  format share one source of truth.
* **`unstick` tolerates client `blocked`-field arg-drop (#40,
  `0ad8fdc`).** Some MCP clients intermittently drop the `blocked` field
  from the emitted tool-call while `goal` survives. `UnstickParams`
  gains `#[serde(default)]` on `blocked` (advertised optional in the
  contract: `required: ["goal"]`) and a `normalize()` pass at the top of
  `run()` that recovers `blocked` from a `||BLOCKED|| <text>` marker
  appended to `goal`. Unconditional marker strip prevents prompt-leak
  on dual-encoded calls; multi-marker robustness takes only the first
  post-marker segment so a retry-encoded client does not leak the marker
  literal into the recovered `blocked`. Four new `modes::unstick` tests
  cover dropped/missing recovery, dual-encoding, no-marker idempotence,
  and multi-marker first-segment-only.

### Docs

* **`CLAUDE.md` Active-Feature staleness pruned (#41, `a62e47e`).** Two
  stale notes pointed at a "needs the rebuilt binary" precondition and
  an "uncommitted at last check" reminder from before the unstick work
  landed. Both removed now that the rebuilt binary is shipping and the
  unstick work is on its own PR.
* **Dogfood mechanism re-verification stamps (#42, `500b5a6`).**
  Three-line diff in `specs/012-diverge-perspectives/tasks.md` (T013),
  `specs/013-decide-methodology/tasks.md` (T010), and
  `specs/014-preference-elicitation/tasks.md` (T012) — adds a
  "Mechanism re-verified 2026-07-20" sub-bullet below each existing
  inline 2026-06-14 live result. The mode source is unchanged across
  #38–#41, so the 2026-06-14 live `SC-*` results stay structurally held
  (model + `FR-*` contract unchanged); the offline integration suite
  (`cargo test --test integration`, 60/60) re-proves the mechanism.
  Live re-verification against the rebuilt binary is open follow-up
  work for the maintainer.
