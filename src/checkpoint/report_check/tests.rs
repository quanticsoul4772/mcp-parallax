use super::*;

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
