//! The trajectory boundary (checkpoint layer) — the seventh seam.
//!
//! The harness's hooks hand the server a transcript path; everything the
//! detectors consume comes through this trait, so checkpoint logic tests
//! without disk (Principle IV). `FsTrajectoryReader` bounds the new
//! read capability (Principle VI / data-model.md 006 §5): strict path
//! validation, session match, tail window — never an arbitrary file read.

use crate::checkpoint::pi_session;
use crate::checkpoint::trajectory::TrajectoryWindow;
use crate::checkpoint::{WINDOW_BYTES, WINDOW_ENTRIES};
use crate::error::AppError;
use std::io::SeekFrom;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

/// Bounded, validated access to one session's trajectory.
#[cfg_attr(test, mockall::automock)]
#[async_trait::async_trait]
pub trait TrajectoryReader: Send + Sync {
    /// Read the recent window of the trajectory at `path`, verifying it
    /// belongs to `session_id`. Also returns the raw tail lines the window
    /// was parsed from (a cut first line dropped), from the same read. The
    /// file is a Claude Code transcript or a pi session file; for the latter
    /// those lines are the active branch only.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::ValidationFailure`] for any path-validation or
    /// session-mismatch violation, [`AppError::Storage`] for I/O failures.
    async fn read(
        &self,
        path: &str,
        session_id: &str,
    ) -> Result<(TrajectoryWindow, Vec<String>), AppError>;
}

/// Production [`TrajectoryReader`]: validated, bounded JSONL tail read.
#[derive(Debug, Default, Clone, Copy)]
pub struct FsTrajectoryReader;

#[async_trait::async_trait]
impl TrajectoryReader for FsTrajectoryReader {
    async fn read(
        &self,
        path: &str,
        session_id: &str,
    ) -> Result<(TrajectoryWindow, Vec<String>), AppError> {
        // Validation order (data-model.md 006 §5): canonicalize (fails for a
        // missing file), regular file, `.jsonl` extension — all before any
        // content is read.
        let canonical = tokio::fs::canonicalize(path).await.map_err(|e| {
            AppError::ValidationFailure(format!("transcript path does not resolve: {e}"))
        })?;
        let metadata = tokio::fs::metadata(&canonical)
            .await
            .map_err(|e| AppError::Storage(format!("transcript metadata read failed: {e}")))?;
        if !metadata.is_file() {
            return Err(AppError::ValidationFailure(
                "transcript path is not a regular file".to_string(),
            ));
        }
        if canonical.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            return Err(AppError::ValidationFailure(
                "transcript path does not have the .jsonl extension".to_string(),
            ));
        }

        // Tail window: at most WINDOW_BYTES from the end of the file.
        let mut file = tokio::fs::File::open(&canonical)
            .await
            .map_err(|e| AppError::Storage(format!("transcript open failed: {e}")))?;
        // A pi session file names its format and session on line 1, which
        // the tail window of a large file does not hold.
        let mut head = Vec::new();
        (&mut file)
            .take(pi_session::HEADER_BYTES)
            .read_to_end(&mut head)
            .await
            .map_err(|e| AppError::Storage(format!("transcript read failed: {e}")))?;
        let len = metadata.len();
        let skipped_partial = len > WINDOW_BYTES;
        file.seek(SeekFrom::Start(len.saturating_sub(WINDOW_BYTES)))
            .await
            .map_err(|e| AppError::Storage(format!("transcript seek failed: {e}")))?;
        // Hard read limiter: the file may grow between the stat and the read
        // (the harness appends to live transcripts) — `take` enforces the
        // bound regardless (review finding 1).
        let mut bytes = Vec::with_capacity(usize::try_from(len.min(WINDOW_BYTES)).unwrap_or(0));
        let mut limited = file.take(WINDOW_BYTES);
        limited
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| AppError::Storage(format!("transcript read failed: {e}")))?;
        let text = String::from_utf8_lossy(&bytes);
        let mut lines: Vec<&str> = text.lines().collect();
        if skipped_partial && !lines.is_empty() {
            // The first line of a mid-file window is almost certainly cut.
            lines.remove(0);
        }

        let (mut entries, found_session, lines) =
            pi_session::parse_window(&head, lines, skipped_partial);
        // Session match is part of the capability bound: the caller may only
        // read the trajectory it claims to be checkpointing.
        match found_session {
            Some(found) if found == session_id => {}
            Some(found) => {
                return Err(AppError::ValidationFailure(format!(
                    "transcript belongs to session {found}, not {session_id}"
                )));
            }
            None => {
                return Err(AppError::ValidationFailure(
                    "transcript carries no session id".to_string(),
                ));
            }
        }
        if entries.len() > WINDOW_ENTRIES {
            entries.drain(..entries.len() - WINDOW_ENTRIES);
        }
        let raw = lines.iter().map(|line| (*line).to_string()).collect();
        Ok((
            TrajectoryWindow {
                session_id: session_id.to_string(),
                entries,
            },
            raw,
        ))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn tool_line(session: &str, id: u32, command: &str) -> String {
        json!({
            "type": "assistant",
            "sessionId": session,
            "message": { "role": "assistant", "content": [
                { "type": "tool_use", "id": format!("t{id}"), "name": "Bash",
                  "input": { "command": command } }
            ]}
        })
        .to_string()
    }

    fn write_transcript(dir: &std::path::Path, name: &str, lines: &[String]) -> String {
        let path = dir.join(name);
        let mut file = std::fs::File::create(&path).unwrap();
        for line in lines {
            writeln!(file, "{line}").unwrap();
        }
        path.to_string_lossy().to_string()
    }

    #[tokio::test]
    async fn happy_path_reads_a_session_matched_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_transcript(
            dir.path(),
            "t.jsonl",
            &[tool_line("s1", 1, "cargo test"), tool_line("s1", 2, "ls")],
        );
        let (window, _) = FsTrajectoryReader.read(&path, "s1").await.unwrap();
        assert_eq!(window.session_id, "s1");
        assert_eq!(window.entries.len(), 2);
    }

    #[tokio::test]
    async fn missing_file_is_a_validation_failure() {
        let err = FsTrajectoryReader
            .read("definitely/not/here.jsonl", "s1")
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::ValidationFailure(_)), "{err}");
    }

    #[tokio::test]
    async fn wrong_extension_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_transcript(dir.path(), "t.txt", &[tool_line("s1", 1, "x")]);
        let err = FsTrajectoryReader.read(&path, "s1").await.unwrap_err();
        assert!(err.to_string().contains(".jsonl"), "{err}");
    }

    #[tokio::test]
    async fn session_mismatch_is_rejected_naming_both_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_transcript(dir.path(), "t.jsonl", &[tool_line("other", 1, "x")]);
        let err = FsTrajectoryReader.read(&path, "s1").await.unwrap_err();
        let text = err.to_string();
        assert!(text.contains("other") && text.contains("s1"), "{text}");
    }

    #[tokio::test]
    async fn sessionless_transcript_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_transcript(dir.path(), "t.jsonl", &["{}".to_string()]);
        let err = FsTrajectoryReader.read(&path, "s1").await.unwrap_err();
        assert!(err.to_string().contains("no session id"), "{err}");
    }

    #[tokio::test]
    async fn oversize_transcript_truncates_to_the_tail_window() {
        let dir = tempfile::tempdir().unwrap();
        // Far more entries than WINDOW_ENTRIES; each line is unique.
        let lines: Vec<String> = (0..(u32::try_from(WINDOW_ENTRIES).unwrap() + 50))
            .map(|i| tool_line("s1", i, &format!("cmd {i}")))
            .collect();
        let path = write_transcript(dir.path(), "t.jsonl", &lines);
        let (window, _) = FsTrajectoryReader.read(&path, "s1").await.unwrap();
        assert_eq!(window.entries.len(), WINDOW_ENTRIES);
        // The window is the TAIL: the last command must be present.
        let last = window.entries.last().unwrap();
        let crate::checkpoint::trajectory::TrajectoryEntry::ToolCall {
            normalized_input, ..
        } = last
        else {
            panic!("expected a tool call");
        };
        assert!(normalized_input.contains(&format!("cmd {}", WINDOW_ENTRIES + 49)));
    }

    // 066 T003: one read returns the window and the raw tail lines it was
    // parsed from (research D3), so turn data and the window share a snapshot.
    #[tokio::test]
    async fn read_returns_the_raw_tail_lines_beside_an_unchanged_window() {
        let dir = tempfile::tempdir().unwrap();
        let user = json!({
            "type": "user", "sessionId": "s1",
            "message": { "role": "user", "content": "a prompt" }
        })
        .to_string();
        let written = vec![
            tool_line("s1", 1, "cargo test"),
            user,
            tool_line("s1", 2, "ls"),
        ];
        let path = write_transcript(dir.path(), "t.jsonl", &written);
        let (window, lines) = FsTrajectoryReader.read(&path, "s1").await.unwrap();
        assert_eq!(lines, written);
        // The window still drops the user line, as before.
        assert_eq!(window.session_id, "s1");
        assert_eq!(window.entries.len(), 2);
    }

    fn assistant_text_line(session: &str, text: &str) -> String {
        json!({
            "type": "assistant",
            "sessionId": session,
            "message": { "role": "assistant", "content": [
                { "type": "text", "text": text }
            ]}
        })
        .to_string()
    }

    // 068 T015a (§6.2, plan D10, roadmap check item 24): window eviction
    // (WINDOW_ENTRIES) doesn't change existing signals: a transcript longer
    // than the window yields the same batch-screen signals and turn-review
    // candidates as its last WINDOW_ENTRIES entries alone.
    #[tokio::test]
    async fn window_eviction_leaves_signals_and_candidates_as_the_tail_alone() {
        let dir = tempfile::tempdir().unwrap();
        let total = WINDOW_ENTRIES + 50;
        let lines: Vec<String> = (0..total)
            .map(|i| {
                let id = u32::try_from(i).unwrap();
                match i % 10 {
                    // Statements a final message can contradict, inside and
                    // outside the evicted part.
                    0 => assistant_text_line(
                        "s1",
                        &format!("The migration {i} is fully reversible and safe to run."),
                    ),
                    // A command repeated across the whole transcript.
                    1..=4 => tool_line("s1", id, "cargo test"),
                    _ => tool_line("s1", id, &format!("cmd {i}")),
                }
            })
            .collect();
        let long = write_transcript(dir.path(), "long.jsonl", &lines);
        let tail = write_transcript(dir.path(), "tail.jsonl", &lines[total - WINDOW_ENTRIES..]);
        let (long_window, _) = FsTrajectoryReader.read(&long, "s1").await.unwrap();
        let (tail_window, _) = FsTrajectoryReader.read(&tail, "s1").await.unwrap();
        assert_eq!(long_window.entries.len(), WINDOW_ENTRIES);
        // Entries match except `batch_index`, which counts tool calls from
        // the start of what was read and is kept through eviction.
        let without_index = |w: &crate::checkpoint::trajectory::TrajectoryWindow| -> Vec<String> {
            use crate::checkpoint::trajectory::TrajectoryEntry;
            w.entries
                .iter()
                .map(|e| match e {
                    TrajectoryEntry::Assistant { text } => format!("text {text}"),
                    TrajectoryEntry::ToolCall {
                        tool_name,
                        normalized_input,
                        failed,
                        ..
                    } => format!("tool {tool_name} {normalized_input} {failed}"),
                })
                .collect()
        };
        assert_eq!(without_index(&long_window), without_index(&tail_window));
        let long_signals = crate::checkpoint::screen::screen(&long_window);
        assert!(
            !long_signals.is_empty(),
            "the fixture fires the batch screen"
        );
        assert_eq!(
            format!("{long_signals:?}"),
            format!("{:?}", crate::checkpoint::screen::screen(&tail_window))
        );
        let final_message = "The migration 240 is not reversible.";
        let mine = |w: &crate::checkpoint::trajectory::TrajectoryWindow| {
            format!(
                "{:?}",
                crate::checkpoint::review::mine_candidates(w, final_message, &[])
            )
        };
        assert_eq!(mine(&long_window), mine(&tail_window));
    }

    #[tokio::test]
    async fn an_oversize_read_drops_the_cut_first_line_from_the_raw_lines_too() {
        let dir = tempfile::tempdir().unwrap();
        let written: Vec<String> = (0..(u32::try_from(WINDOW_ENTRIES).unwrap() + 50))
            .map(|i| tool_line("s1", i, &format!("cmd {i} {}", "x".repeat(20_000))))
            .collect();
        let path = write_transcript(dir.path(), "t.jsonl", &written);
        let (_, lines) = FsTrajectoryReader.read(&path, "s1").await.unwrap();
        assert!(lines.len() < written.len());
        assert_eq!(lines.last(), written.last());
        for line in &lines {
            assert!(
                serde_json::from_str::<serde_json::Value>(line).is_ok(),
                "cut line kept"
            );
        }
    }

    #[tokio::test]
    async fn a_session_mismatch_returns_no_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_transcript(dir.path(), "t.jsonl", &[tool_line("other", 1, "x")]);
        let result: Result<(TrajectoryWindow, Vec<String>), AppError> =
            FsTrajectoryReader.read(&path, "s1").await;
        assert!(matches!(result, Err(AppError::ValidationFailure(_))));
    }
}
