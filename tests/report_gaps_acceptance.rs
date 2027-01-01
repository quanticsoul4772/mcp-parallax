//! Acceptance: the file reader and the redactor pin down what the mutation
//! report found unpinned. Each test fails for at least one change to
//! `src/grounded/reader.rs` or `src/jev/redact.rs` that every earlier test let
//! through.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mcp_parallax::grounded::reader::SystemSourceReader;
use mcp_parallax::jev::redact::Redactor;
use mcp_parallax::traits::source::{CheckFailure, SourceReader};
use tempfile::TempDir;

/// Reads `a.txt`, holding `text`, under a size limit of `limit` bytes.
fn read(text: &str, limit: usize, range: Option<(u32, u32)>) -> Result<String, String> {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("a.txt"), text).unwrap();
    let reader = SystemSourceReader::new(dir.path().to_str().unwrap(), limit).unwrap();
    let message = |failure: CheckFailure| match failure {
        CheckFailure::Other(error) => error.to_string(),
        CheckFailure::Refused(_) => panic!("a.txt was refused as a secret"),
    };
    let checked = reader.check("a.txt").map_err(message)?;
    reader
        .read_checked(&checked, range.map(|r| r.0), range.map(|r| r.1))
        .map(|content| content.text)
        .map_err(message)
}

fn redacted(text: &str) -> String {
    let out = Redactor::new(Vec::new()).redact(text).unwrap();
    out.as_str().to_string()
}

/// Joins its parts, so no secret-shaped literal sits in this file.
fn cat(parts: &[&str]) -> String {
    parts.concat()
}

/// An `authorization` key with `value` in quotes.
fn authorization(value: &str) -> String {
    format!("authorization: \"{value}\"")
}

#[test]
fn a_file_of_exactly_the_size_limit_is_read() {
    assert_eq!(read("abcde", 5, None), Ok("abcde".to_string()));
}

#[test]
fn a_range_that_ends_before_it_starts_is_refused_as_invalid() {
    for (start, end) in [(2, 1), (3, 1)] {
        let error = read("one\ntwo\nthree", 100, Some((start, end))).unwrap_err();
        let expected = format!("invalid line range {start}..={end}");
        assert!(error.contains(&expected), "{error}");
    }
}

#[test]
fn the_last_line_can_be_read_on_its_own() {
    let got = read("one\ntwo\nthree", 100, Some((3, 3)));
    assert_eq!(got, Ok("three".to_string()));
}

#[test]
fn a_scheme_word_with_no_space_after_it_is_part_of_the_credential() {
    let value = cat(&["Bearer", "abc123def"]);
    assert_eq!(
        redacted(&authorization(&value)),
        authorization("[REDACTED]")
    );
}

#[test]
fn only_the_word_token_before_a_separator_is_a_key_and_not_a_scheme() {
    // `token =...` is a key with its value: nothing of it is kept as a scheme.
    let token_key = cat(&["token ", "=abc123def"]);
    assert_eq!(
        redacted(&authorization(&token_key)),
        authorization("[REDACTED]")
    );
    let token_scheme = cat(&["token ", "abc123def"]);
    assert_eq!(
        redacted(&authorization(&token_scheme)),
        authorization("token [REDACTED]")
    );
    let other_scheme = cat(&["Basic ", "=abc123def"]);
    assert_eq!(
        redacted(&authorization(&other_scheme)),
        authorization("Basic [REDACTED]")
    );
}

#[test]
fn a_value_cut_short_inside_escaped_text_ends_before_the_outer_quote() {
    // Opened by a quote with two backslashes, ended by one with a single one.
    let value = cat(&["abc", "def123"]);
    let text = format!(r#"password=\\"{value}\" tail"#);
    assert_eq!(redacted(&text), r#"password=[REDACTED]\" tail"#);
}

#[test]
fn a_quoted_scheme_with_no_credential_is_replaced_as_one_value() {
    assert_eq!(
        redacted(&authorization("Bearer ")),
        "authorization: [REDACTED]"
    );
}

#[test]
fn a_random_run_of_exactly_twenty_characters_is_redacted() {
    let run = cat(&["a1b2c3d4e5", "f6g7h8i9j0"]);
    assert_eq!(redacted(&format!("id {run} end")), "id [REDACTED] end");
}

#[test]
fn a_run_with_no_letter_is_left_as_it_is() {
    // Twenty characters, over the entropy bar, but digits and symbols only.
    let text = format!("range {} end", cat(&["0123456789", "+/=-_98765"]));
    assert_eq!(redacted(&text), text);
}
