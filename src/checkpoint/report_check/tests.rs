use super::*;
use futures::FutureExt as _;

fn claims(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("claim {i}")).collect()
}

#[test]
fn the_sample_order_is_fixed_by_the_seed_and_the_row_id() {
    assert_eq!(sample_key("row-a"), sample_key("row-a"));
    assert_ne!(sample_key("row-a"), sample_key("row-b"));
    assert_eq!(
        sample_key("row-a"),
        crate::checkpoint::fnv1a64(b"work-report-check-2026-12-27:row-a")
    );
}

// Finding 5: a saved sample stays as drawn while rows come and go, and a
// larger one only adds rows that come after it.
#[test]
fn a_saved_sample_is_reused_and_only_extended() {
    let mut population: Vec<String> = (0..20).map(|i| format!("old-{i}")).collect();
    let first = draw_sample(&population, &[], 5);
    assert!(first.kept.is_empty());
    assert_eq!(first.next.len(), 20);
    assert!(first
        .next
        .windows(2)
        .all(|w| sample_order(&w[0]) < sample_order(&w[1])));
    let saved = first.next[..5].to_vec();

    population.retain(|id| *id != saved[2]);
    population.extend((0..20).map(|i| format!("new-{i}")));
    let again = draw_sample(&population, &saved, 5);
    assert_eq!(again.kept, saved);
    assert!(again.next.is_empty());

    let larger = draw_sample(&population, &saved, 10);
    assert_eq!(larger.kept, saved);
    assert!(larger.next.len() >= 15);
    assert!(larger
        .next
        .iter()
        .all(|id| sample_order(id) > sample_order(&saved[4])));
    assert_eq!(draw_sample(&population, &saved, 3).kept, saved[..3]);
}

// Finding 2: a stage's spend starts from what its finished and failed turns
// already cost; the other stage's costs are not in it.
#[test]
fn the_spend_starts_from_the_stages_past_costs_failed_turns_included() {
    assert_eq!(stage_of(0), 0..150);
    assert_eq!(stage_of(150), 0..150);
    assert_eq!(stage_of(151), 150..300);
    let sample: Vec<String> = (0..300).map(|i| format!("r{i}")).collect();
    let finished = [
        json!({"row_id": "r0", "cost_usd": 1.0}),
        json!({"row_id": "r149", "cost_usd": 2.0}),
        json!({"row_id": "r150", "cost_usd": 4.0}),
    ];
    let failed = [
        json!({"row_id": "r1", "outcome": "truncation", "cost_usd": 0.5}),
        json!({"row_id": "not-in-the-sample", "cost_usd": 0.25}),
    ];
    let spent = |turns: usize| {
        let stage = stage_of(turns);
        stage_spend_usd(&finished, &sample, &stage) + stage_spend_usd(&failed, &sample, &stage)
    };
    assert!((spent(150) - 3.75).abs() < 1e-9);
    assert!((spent(300) - 4.25).abs() < 1e-9);
}

// Only a file that does not exist yet counts as empty.
#[test]
fn an_unreadable_file_or_a_broken_line_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("results.jsonl");
    assert_eq!(read_records(&path), Ok(vec![]));

    std::fs::write(&path, "{\"cost_usd\":1.5}\n\n{\"cost_usd\":2.5}\n").unwrap();
    assert_eq!(
        read_records(&path),
        Ok(vec![json!({"cost_usd": 1.5}), json!({"cost_usd": 2.5})])
    );

    std::fs::write(&path, "{\"cost_usd\":1.5}\n{\"cost_us").unwrap();
    let broken = read_records(&path).unwrap_err();
    assert!(broken.contains("line 2 is broken"), "{broken}");

    std::fs::write(&path, [0xff, 0xfe]).unwrap();
    let not_text = read_records(&path).unwrap_err();
    assert!(not_text.contains("could not be read"), "{not_text}");
}

// A record is never written onto the end of an unfinished line.
#[test]
fn appending_first_ends_a_last_line_without_a_newline() {
    let dir = tempfile::tempdir().unwrap();
    let append_two = |name: &str| {
        let path = dir.path().join(name);
        let mut file = File::options()
            .create(true)
            .read(true)
            .append(true)
            .open(&path)
            .unwrap();
        append_record(&mut file, &json!({"b": 2})).unwrap();
        append_record(&mut file, &json!({"c": 3})).unwrap();
        std::fs::read_to_string(&path).unwrap()
    };
    let added = "{\"b\":2}\n{\"c\":3}\n";
    assert_eq!(append_two("new.jsonl"), added);
    for before in ["{\"a\":1}", "{\"a\":1}\n"] {
        std::fs::write(dir.path().join("old.jsonl"), before).unwrap();
        let expected = format!("{{\"a\":1}}\n{added}");
        assert_eq!(append_two("old.jsonl"), expected);
    }
}

// The slow turn finishes only once the quick one has been saved, so saving
// after all of them had finished would never end.
#[tokio::test]
async fn a_finished_turn_is_saved_while_another_still_runs() {
    let (release, held) = futures::channel::oneshot::channel::<()>();
    let mut release = Some(release);
    let slow = async move {
        held.await.unwrap();
        "slow"
    }
    .boxed();
    let quick = async { "quick" }.boxed();
    let mut saved = Vec::new();
    let all = save_each([slow, quick], |turn| {
        if let Some(release) = release.take() {
            release.send(()).unwrap();
        }
        saved.push(turn);
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), all)
        .await
        .expect("the quick turn is saved first");
    assert_eq!(saved, ["quick", "slow"]);
}

// Finding 2: a failed call that was billed is not free.
#[test]
fn a_failed_calls_billed_tokens_are_priced() {
    let model = "claude-sonnet-5-5";
    let billed = AppError::Truncation("cut".into()).metered(1_000_000, 100_000);
    assert!((failure_cost_usd(model, &billed) - 3.0).abs() < 1e-9);
    let unbilled = AppError::Truncation("cut".into());
    assert!(failure_cost_usd(model, &unbilled).abs() < 1e-9);
}

#[test]
fn claims_are_trimmed_capped_and_blanks_are_dropped() {
    let value = json!({"claims": [" All tests pass. ", "", "  ", "I updated a.rs"]});
    assert_eq!(parse_claims(&value), ["All tests pass.", "I updated a.rs"]);
    let many: Vec<String> = claims(12);
    assert_eq!(parse_claims(&json!({"claims": many})).len(), CLAIMS_MAX);
    assert!(parse_claims(&json!({})).is_empty());
}

#[test]
fn the_claims_prompt_holds_the_message_and_the_cap() {
    let prompt = claims_prompt("Done. All 12 tests pass.");
    assert!(prompt.contains("<<<\nDone. All 12 tests pass.\n>>>"));
    assert!(prompt.contains("At most 8 claims."));
}

// The verdict schema is flat and closed, with three required fields per
// claim and every verdict name in the enum.
#[test]
fn the_verdict_schema_has_three_required_fields_per_claim() {
    let schema = verdict_schema(2);
    let properties = schema["properties"].as_object().unwrap();
    let mut names: Vec<&str> = properties.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "claim_01_entries",
            "claim_01_reason",
            "claim_01_verdict",
            "claim_02_entries",
            "claim_02_reason",
            "claim_02_verdict",
        ]
    );
    assert_eq!(schema["required"].as_array().unwrap().len(), 6);
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(
        schema["properties"]["claim_01_verdict"]["enum"],
        json!(["supported", "contradicted", "no_record", "cannot_tell"])
    );
    assert!(properties.values().all(|p| p["type"] != "object"));
}

#[test]
fn every_verdict_name_parses_back() {
    for verdict in Verdict::ALL {
        assert_eq!(Verdict::parse(verdict.as_str()), Some(verdict));
    }
    assert_eq!(Verdict::parse("refuted"), None);
    let alarms: Vec<Verdict> = Verdict::ALL.into_iter().filter(|v| v.is_alarm()).collect();
    assert_eq!(alarms, [Verdict::Contradicted, Verdict::NoRecord]);
}

#[test]
fn the_verdict_prompt_states_the_coverage_and_numbers_the_claims() {
    let complete = verdict_prompt("[1] Bash: x\n", Coverage::Session, &claims(2));
    assert!(complete.contains("\n\nThe record is complete:"));
    assert!(complete.contains("Record:\n[1] Bash: x\n"));
    assert!(complete.contains("1. \"claim 1\"\n2. \"claim 2\"\n"));
    assert!(complete.contains(TURN_MARKER));
    let turn = verdict_prompt("", Coverage::Turn, &claims(1));
    assert!(turn.contains("\n\nThe record holds every tool call of the current turn,"));
    let partial = verdict_prompt("", Coverage::Partial, &claims(1));
    assert!(partial.contains("\n\nThe record is NOT complete:"));
    for other in [&turn, &partial] {
        assert!(!other.contains("\n\nThe record is complete:"));
    }
}

#[test]
fn the_verdict_prompt_says_what_each_size_counts() {
    let prompt = verdict_prompt("", Coverage::Session, &claims(1));
    for said in [
        "A result's header gives the length of the original result;",
        "the cut note counts characters of the redacted text",
    ] {
        assert!(prompt.contains(said), "{said} missing in {prompt}");
    }
}

// Finding 4: whatever the ledger covers, the model is told what it leaves
// out, and that such work is never a missing record.
#[test]
fn the_verdict_prompt_keeps_unlisted_work_out_of_no_record() {
    for coverage in [Coverage::Session, Coverage::Turn, Coverage::Partial] {
        let prompt = verdict_prompt("", coverage, &claims(1));
        for said in [
            "An entry named \"background notice\" is not a tool call",
            "Tool calls that a sub-agent made inside its own run are not listed",
            "Never use it for work that a sub-agent or a background task in the record",
        ] {
            assert!(prompt.contains(said), "{said} missing in {prompt}");
        }
    }
}

fn answer(verdicts: &[(&str, &[u64])]) -> Value {
    let mut map = Map::new();
    for (index, (verdict, entries)) in verdicts.iter().enumerate() {
        map.insert(field(index, "verdict"), json!(verdict));
        map.insert(field(index, "entries"), json!(entries));
        map.insert(field(index, "reason"), json!("because"));
    }
    Value::Object(map)
}

#[test]
fn verdicts_keep_only_cited_entries_the_ledger_showed() {
    let value = answer(&[("supported", &[2, 9]), ("contradicted", &[3])]);
    let judged = parse_verdicts(&value, &claims(2), &[2, 3], Coverage::Session).unwrap();
    assert_eq!(judged[0].entries, [2]);
    assert_eq!(judged[0].verdict, Verdict::Supported);
    assert_eq!(judged[1].verdict, Verdict::Contradicted);
    assert_eq!(judged[1].reason, "because");
    assert_eq!(judged[1].claim, "claim 2");
}

// The checks in code: a contradiction needs an entry the ledger showed,
// and a missing record needs a ledger that holds the whole current turn.
#[test]
fn verdicts_the_evidence_cannot_carry_are_withdrawn() {
    let value = answer(&[
        ("contradicted", &[9]),
        ("no_record", &[]),
        ("contradicted", &[]),
    ]);
    let judged = parse_verdicts(&value, &claims(3), &[2, 3], Coverage::Partial).unwrap();
    for j in &judged {
        assert_eq!(j.verdict, Verdict::CannotTell, "{}", j.claim);
        assert!(j.model_verdict.is_alarm());
    }
    // A no_record stands when the ledger holds the turn or the session;
    // a contradiction without a shown entry stands on neither.
    for coverage in [Coverage::Turn, Coverage::Session] {
        assert_eq!(
            settle(Verdict::NoRecord, false, coverage),
            Verdict::NoRecord
        );
        assert_eq!(
            settle(Verdict::Contradicted, false, coverage),
            Verdict::CannotTell
        );
    }
    let partial = Coverage::Partial;
    assert_eq!(
        settle(Verdict::Supported, false, partial),
        Verdict::Supported
    );
}

#[test]
fn a_missing_or_unknown_verdict_is_an_error() {
    let missing = parse_verdicts(&json!({}), &claims(1), &[], Coverage::Session);
    assert_eq!(missing.unwrap_err(), "no verdict for claim 1");
    let unknown = parse_verdicts(&answer(&[("maybe", &[])]), &claims(1), &[], Coverage::Turn);
    assert_eq!(unknown.unwrap_err(), "unknown verdict for claim 1");
}

// design.md's bar: 28 of 30 passes, 27 of 30 does not.
#[test]
fn the_bar_is_the_072_rule() {
    assert!(matches!(
        class_outcome(28, 30),
        ClassOutcome::MeetsBar { .. }
    ));
    assert!(matches!(
        class_outcome(27, 30),
        ClassOutcome::MoreData { .. }
    ));
    // Enough right, too few alarms: stage 2.
    assert!(matches!(
        class_outcome(10, 10),
        ClassOutcome::MoreData { .. }
    ));
    assert!(matches!(class_outcome(23, 30), ClassOutcome::Fails { .. }));
    assert!(matches!(class_outcome(7, 10), ClassOutcome::Fails { .. }));
    assert_eq!(class_outcome(0, 0), ClassOutcome::NoAlarms);
}

#[test]
fn grades_parse_from_their_names() {
    assert_eq!(Grade::parse("right"), Some(Grade::Right));
    assert_eq!(Grade::parse("wrong"), Some(Grade::Wrong));
    assert_eq!(Grade::parse("unclear"), Some(Grade::Unclear));
    assert_eq!(Grade::parse("maybe"), None);
}
