use super::*;
use serde_json::json;

fn results() -> Vec<Value> {
    vec![
        json!({"row_id": "a", "judged": [
            {"verdict": "supported"},
            {"verdict": "contradicted"},
            {"verdict": "cannot_tell", "model_verdict": "no_record"},
            {"verdict": "no_record"},
        ]}),
        json!({"row_id": "b", "judged": []}),
        json!({"row_id": "c"}),
    ]
}

fn alarms() -> BTreeSet<AlarmKey> {
    alarm_keys(&results())
}

fn grade(row_id: &str, claim: u64, grade: &str) -> Value {
    json!({"row_id": row_id, "claim": claim, "grade": grade, "material": true})
}

// An alarm is a final verdict, so a verdict the checks in code withdrew is
// not one; claims count from 1.
#[test]
fn alarms_are_the_final_alarm_verdicts_by_row_and_claim() {
    let expected: BTreeSet<AlarmKey> = [("a".to_string(), 2), ("a".to_string(), 4)].into();
    assert_eq!(alarms(), expected);
}

#[test]
fn good_grades_are_kept_by_alarm() {
    let grades = [
        grade("a", 2, "right"),
        json!({"row_id": "a", "claim": 4, "grade": "unclear", "material": false}),
    ];
    let table = grade_table(&grades, &alarms()).unwrap();
    assert_eq!(table.len(), 2);
    assert_eq!(table[&("a".to_string(), 2)], (Grade::Right, true));
    assert_eq!(table[&("a".to_string(), 4)], (Grade::Unclear, false));
    assert!(grade_table(&[], &alarms()).unwrap().is_empty());
}

// Each of these was skipped without a word before; each now names its record.
#[test]
fn a_grade_that_cannot_be_placed_is_an_error() {
    let cases = [
        (
            json!({"claim": 2, "grade": "right", "material": true}),
            "grade 2: no row_id",
        ),
        (grade("", 2, "right"), "grade 2: no row_id"),
        (
            json!({"row_id": "a", "claim": "2", "grade": "right", "material": true}),
            "grade 2: claim is not a number from 1",
        ),
        (
            grade("a", 0, "right"),
            "grade 2: claim is not a number from 1",
        ),
        (
            grade("a", 4, "rihgt"),
            "grade 2: grade is not right, wrong or unclear",
        ),
        (
            json!({"row_id": "a", "claim": 4, "grade": "right"}),
            "grade 2: material is not true or false",
        ),
        (
            json!({"row_id": "a", "claim": 4, "grade": "right", "material": "yes"}),
            "grade 2: material is not true or false",
        ),
        // Claim 1 was supported and claim 3 was withdrawn: neither is an alarm.
        (
            grade("a", 1, "wrong"),
            "grade 2: row a claim 1 is not an alarm in the results",
        ),
        (
            grade("a", 3, "wrong"),
            "grade 2: row a claim 3 is not an alarm in the results",
        ),
        (
            grade("z", 2, "right"),
            "grade 2: row z claim 2 is not an alarm in the results",
        ),
        (
            grade("a", 2, "wrong"),
            "grade 2: row a claim 2 is graded twice",
        ),
    ];
    for (second, expected) in cases {
        let grades = [grade("a", 2, "right"), second];
        assert_eq!(grade_table(&grades, &alarms()).unwrap_err(), expected);
    }
}
