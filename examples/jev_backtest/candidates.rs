//! 071 T016: how often each condition blocks the turn-review skip on stored
//! turns. Read-only: rebuilds tune-split turns from their transcripts and runs
//! the server's own transcript-candidate miner; no Jev or model calls.

use crate::live::turn_rows;
use mcp_parallax::checkpoint::review;
use mcp_parallax::storage::jev::JevRecord;
use mcp_parallax::storage::SqliteStorage;

/// The 071 skip thresholds both answers must be below.
const THRESHOLD: f64 = 0.3;

/// One stored turn's skip blockers and answers.
#[allow(clippy::struct_excessive_bools)] // four independent per-turn facts the counter tallies
pub struct TurnFacts {
    /// The transcript miner found at least one candidate pair.
    pub transcript_candidate: bool,
    /// The turn had a memory-derived candidate (its label's `contradicts` is null).
    pub memory_candidate: bool,
    /// The state sent to Jev was truncated.
    pub truncated: bool,
    /// Both Jev answers were below the thresholds.
    pub below: bool,
}

/// Counts over a set of turns.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CandidateCounts {
    pub turns: u32,
    pub transcript: u32,
    pub memory: u32,
    pub truncated: u32,
    /// No blocker and both answers below: the turn would skip or go to audit.
    pub would_skip: u32,
}

pub fn count_turn_facts(facts: &[TurnFacts]) -> CandidateCounts {
    let mut c = CandidateCounts::default();
    for f in facts {
        c.turns += 1;
        c.transcript += u32::from(f.transcript_candidate);
        c.memory += u32::from(f.memory_candidate);
        c.truncated += u32::from(f.truncated);
        c.would_skip +=
            u32::from(!f.transcript_candidate && !f.memory_candidate && !f.truncated && f.below);
    }
    c
}

fn both_below(row: &JevRecord) -> bool {
    let answer = |id: &str| {
        row.questions_json
            .as_array()
            .and_then(|qs| qs.iter().find(|q| q["id"] == id))
            .and_then(|q| q["answer"].as_f64())
    };
    matches!(
        (answer("contradiction"), answer("capture_worthy")),
        (Some(c), Some(w)) if c < THRESHOLD && w < THRESHOLD
    )
}

fn share(n: u32, of: u32) -> String {
    if of == 0 {
        "n/a".into()
    } else {
        format!("{:.0}%", f64::from(n) * 100.0 / f64::from(of))
    }
}

/// Rebuild up to `limit` tune-split turns and report each blocker's share.
pub async fn turn_candidates(storage: &SqliteStorage, limit: usize) {
    let (turns, skips) = turn_rows(storage, limit, |_| Ok(())).await;
    let facts: Vec<TurnFacts> = turns
        .iter()
        .map(|(row, turn)| TurnFacts {
            transcript_candidate: !review::mine_candidates(&turn.window, &turn.final_message, &[])
                .is_empty(),
            memory_candidate: row
                .label_json
                .as_ref()
                .is_some_and(|l| l["contradicts"].is_null()),
            truncated: row.truncated,
            below: both_below(row),
        })
        .collect();
    let c = count_turn_facts(&facts);
    println!("turns rebuilt: {}", c.turns);
    println!(
        "transcript candidate: {} ({})",
        c.transcript,
        share(c.transcript, c.turns)
    );
    println!(
        "memory candidate: {} ({})",
        c.memory,
        share(c.memory, c.turns)
    );
    println!(
        "truncated: {} ({})",
        c.truncated,
        share(c.truncated, c.turns)
    );
    println!(
        "would skip or go to audit (no blocker, both answers < {THRESHOLD}): {} ({})",
        c.would_skip,
        share(c.would_skip, c.turns)
    );
    for (reason, n) in &skips {
        println!("not rebuilt, {reason}: {n}");
    }
}

#[cfg(test)]
mod tests {
    use super::{count_turn_facts, CandidateCounts, TurnFacts};

    const fn facts(transcript: bool, memory: bool, truncated: bool, below: bool) -> TurnFacts {
        TurnFacts {
            transcript_candidate: transcript,
            memory_candidate: memory,
            truncated,
            below,
        }
    }

    // A turn would skip (or go to audit) only with no blocker and both Jev
    // answers below their thresholds.
    #[test]
    fn only_turns_with_no_blocker_and_both_answers_below_count_as_would_skip() {
        let counts = count_turn_facts(&[
            facts(false, false, false, true),
            facts(true, false, false, true),
            facts(false, true, false, true),
            facts(false, false, true, true),
            facts(false, false, false, false),
        ]);
        assert_eq!(
            counts,
            CandidateCounts {
                turns: 5,
                transcript: 1,
                memory: 1,
                truncated: 1,
                would_skip: 1,
            }
        );
    }
}
