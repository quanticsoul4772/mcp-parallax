//! The mandatory redactor in front of every Jev request (064, research D2)
//! and every Voyage request.
//!
//! The Jev client accepts only a [`RedactedState`], and the only way to make
//! one is through [`Redactor`], so no request can skip redaction. The Voyage
//! client redacts every text itself, just before sending. If redaction fails,
//! there is no state and nothing is sent.

use fancy_regex::Regex;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::LazyLock;

/// What every removed span becomes.
pub const MARKER: &str = "[REDACTED]";

/// The largest state redacted, in characters. Larger input is refused before
/// any matching; it would exceed Jev's 64k-token request limit anyway.
/// [`Redactor::redact_any_length`] has no limit.
pub const MAX_INPUT_CHARS: usize = 200_000;

/// How much of the end of clipped text [`Redactor::redact_clipped`] drops: a
/// secret cut in two by the clip no longer looks like one, so its first part
/// would be left in.
const CLIP_MARGIN_CHARS: usize = 4_096;

/// Secret values shorter than this are not matched: a short value such as
/// `1` would redact ordinary text.
const MIN_SECRET_CHARS: usize = 8;

/// How much of the end of an unquoted value [`find`] searches for another key.
/// The limit keeps a long run such as `key=key=key=...` from taking quadratic
/// time.
const KEY_SEARCH_BYTES: usize = 256;

/// A high-entropy run is at least this long.
const MIN_ENTROPY_RUN: usize = 20;

/// And has at least this many bits of entropy per character.
const MIN_ENTROPY_BITS: f64 = 3.5;

/// Why redaction produced nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RedactError {
    /// The input was over [`MAX_INPUT_CHARS`].
    #[error("state is {chars} characters, over the {max} limit")]
    TooLarge {
        /// The input's length in characters.
        chars: usize,
        /// The limit.
        max: usize,
    },
    /// A pattern failed to compile or to run.
    #[error("redaction pattern failed: {0}")]
    Pattern(String),
}

impl RedactError {
    /// The error a Voyage call ends with when its text could not be redacted.
    #[must_use]
    pub fn unsent(self) -> crate::error::AppError {
        crate::error::AppError::EmbeddingProvider(format!("nothing sent: {self}"))
    }
}

/// Text that has been through the redactor. Its fields are private, so it
/// can only come from [`Redactor`]:
///
/// ```compile_fail
/// let state = mcp_parallax::jev::redact::RedactedState {
///     text: String::new(),
///     json: None,
///     redactions: 0,
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactedState {
    text: String,
    json: Option<serde_json::Value>,
    redactions: usize,
}

impl RedactedState {
    /// The redacted text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The redacted JSON tree, when the state was redacted from JSON; it is
    /// sent as an object so Jev's questions can point into it by path.
    #[must_use]
    pub const fn as_json(&self) -> Option<&serde_json::Value> {
        self.json.as_ref()
    }

    /// How many spans were replaced.
    #[must_use]
    pub const fn redactions(&self) -> usize {
        self.redactions
    }
}

/// The values of secret-shaped environment variables: names ending `_KEY`,
/// `_TOKEN` or `_SECRET`, or containing `PASSWORD`. Empty values are skipped.
pub fn secret_values(vars: impl Iterator<Item = (String, String)>) -> Vec<String> {
    vars.filter(|(name, value)| {
        let name = name.to_ascii_uppercase();
        !value.is_empty()
            && (name.ends_with("_KEY")
                || name.ends_with("_TOKEN")
                || name.ends_with("_SECRET")
                || name.contains("PASSWORD"))
    })
    .map(|(_, value)| value)
    .collect()
}

/// The scheme names that can stand before a credential.
const AUTH_SCHEMES: [&str; 4] = ["bearer", "basic", "token", "digest"];

/// The pattern rules. A rule with a `v` group finds only that group;
/// otherwise the whole match. An `s` group is the auth scheme before the
/// value, or a key named `token` (see [`makes_token_a_key`]). A `q` group is a
/// value's opening quote with the backslashes that escape it, as in JSON
/// inside a JSON string. [`quoted_span`] finds the quote that closes it: that
/// needs a backreference, which would move the rule to the backtracking engine
/// and its step limit.
const PATTERNS: [&str; 5] = [
    // PEM blocks.
    r"(?s)-----BEGIN [A-Z0-9 ]+-----.*?-----END [A-Z0-9 ]+-----",
    // JWTs.
    r"\beyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+",
    // Authorization header values; the key-name rule finds the quoted ones.
    r#"(?i)\bauthorization(?:\\*["'])?\s*[:=]\s*(?:(?P<s>bearer|basic|token|digest)\s+)?(?P<v>[^\s,;"'\\]+)"#,
    // -p<value>.
    r#"(?:^|\s)-p(?P<v>[^\s"'\\-][^\s"'\\]*)"#,
    // Values of sensitive key names.
    r#"(?i)\b[\w.-]*(?:pass|pwd|secret|token|key|auth|credential|cookie|session)[\w.-]*(?:\\*["'])?\s*[:=]\s*(?:(?P<s>bearer|basic|token)\s+)?(?:(?P<q>\\*["'])|(?P<v>[^\s;,&"'\\]+))"#,
];

/// The rules for a user and password in one word, as [`PATTERNS`].
const USER_PATTERNS: [&str; 2] = [
    // URL and connection-string passwords (user:password@).
    r#"(?i)\b[a-z][a-z0-9+.-]*://[^\s/:@"'\\]+:(?P<v>[^\s/@"'\\]+)@"#,
    // -u user:pass.
    r#"(?:^|\s)-u\s+[^\s:"'\\]+:(?P<v>[^\s"'\\]+)"#,
];

const ENTROPY_PATTERN: &str = r"[A-Za-z0-9+/=_-]{20,}";

struct Rules {
    patterns: Vec<Regex>,
    user_patterns: Vec<Regex>,
    entropy: Regex,
}

static RULES: LazyLock<Result<Rules, String>> = LazyLock::new(|| {
    let compile = |p: &str| Regex::new(p).map_err(|e| e.to_string());
    Ok(Rules {
        patterns: PATTERNS
            .iter()
            .map(|p| compile(p))
            .collect::<Result<_, _>>()?,
        user_patterns: USER_PATTERNS
            .iter()
            .map(|p| compile(p))
            .collect::<Result<_, _>>()?,
        entropy: compile(ENTROPY_PATTERN)?,
    })
});

/// The redactor: the patterns plus the secret values to remove verbatim.
#[derive(Debug, Clone)]
pub struct Redactor {
    secrets: Vec<String>,
}

impl Redactor {
    /// A redactor for these secret values. Values shorter than 8 characters
    /// are dropped, and so are parts of the marker, which would be replaced
    /// inside markers.
    #[must_use]
    pub fn new(secrets: Vec<String>) -> Self {
        let secrets = secrets
            .into_iter()
            .filter(|s| s.chars().count() >= MIN_SECRET_CHARS && !MARKER.contains(s.as_str()))
            .collect();
        Self { secrets }
    }

    /// A redactor for the secret values in this process's environment.
    #[must_use]
    pub fn from_env() -> Self {
        Self::new(secret_values(std::env::vars()))
    }

    /// Redact plain text.
    ///
    /// # Errors
    ///
    /// [`RedactError::TooLarge`] over [`MAX_INPUT_CHARS`];
    /// [`RedactError::Pattern`] when a pattern fails.
    pub fn redact(&self, text: &str) -> Result<RedactedState, RedactError> {
        check_size(text)?;
        self.redact_any_length(text)
    }

    /// [`Redactor::redact`] without the size limit, for text that is clipped
    /// after it is redacted: cutting it first could split a secret, which then
    /// no longer looks like one.
    ///
    /// # Errors
    ///
    /// [`RedactError::Pattern`] when a pattern fails.
    pub fn redact_any_length(&self, text: &str) -> Result<RedactedState, RedactError> {
        let mut redactions = 0;
        let text = self.redact_text(text, &mut redactions)?;
        Ok(RedactedState {
            text,
            json: None,
            redactions,
        })
    }

    /// Redact every string in a JSON tree, keeping the JSON valid, and
    /// return it serialized.
    ///
    /// # Errors
    ///
    /// As [`Redactor::redact`], judged on the serialized size.
    pub fn redact_json(&self, value: &serde_json::Value) -> Result<RedactedState, RedactError> {
        check_size(&value.to_string())?;
        let mut redactions = 0;
        let value = self.redact_value(value, &mut redactions)?;
        Ok(RedactedState {
            text: value.to_string(),
            json: Some(value),
            redactions,
        })
    }

    /// Redact plain text, shortening it instead of refusing it when it is over
    /// [`MAX_INPUT_CHARS`]. For the Voyage requests, where Voyage drops what
    /// is past the model's own limit anyway and an error would switch the
    /// pre-action memory check off for large inputs.
    ///
    /// # Errors
    ///
    /// [`RedactError::Pattern`] when a pattern fails.
    pub fn redact_clipped(&self, text: &str) -> Result<RedactedState, RedactError> {
        let mut redactions = 0;
        let text = self.redact_text_clipped(text, &mut redactions)?;
        Ok(RedactedState {
            text,
            json: None,
            redactions,
        })
    }

    /// [`Redactor::redact_json`] with each string shortened as
    /// [`Redactor::redact_clipped`] does, so size is never an error.
    ///
    /// # Errors
    ///
    /// [`RedactError::Pattern`] when a pattern fails.
    pub fn redact_json_clipped(
        &self,
        value: &serde_json::Value,
    ) -> Result<RedactedState, RedactError> {
        let mut redactions = 0;
        let value = map_strings(value, &mut |s| self.redact_text_clipped(s, &mut redactions))?;
        Ok(RedactedState {
            text: value.to_string(),
            json: Some(value),
            redactions,
        })
    }

    fn redact_text_clipped(&self, text: &str, count: &mut usize) -> Result<String, RedactError> {
        let Some((end, _)) = text.char_indices().nth(MAX_INPUT_CHARS) else {
            return self.redact_text(text, count);
        };
        let mut clipped = self.redact_text(&text[..end], count)?;
        let keep = clipped.chars().count().saturating_sub(CLIP_MARGIN_CHARS);
        if let Some((at, _)) = clipped.char_indices().nth(keep) {
            clipped.truncate(at);
        }
        Ok(clipped)
    }

    fn redact_value(
        &self,
        value: &serde_json::Value,
        count: &mut usize,
    ) -> Result<serde_json::Value, RedactError> {
        map_strings(value, &mut |s| self.redact_text(s, count))
    }

    fn redact_text(&self, text: &str, count: &mut usize) -> Result<String, RedactError> {
        let rules = RULES
            .as_ref()
            .map_err(|e| RedactError::Pattern(e.clone()))?;
        // Exact secrets and the pattern rules search the original text, so none
        // of them hides text from another. The two later searches read it with
        // the spans found so far blanked. All spans are replaced once, at the
        // end.
        let mut spans: Vec<Range<usize>> = Vec::new();
        for secret in &self.secrets {
            let found = text.match_indices(secret.as_str());
            spans.extend(found.map(|(at, s)| at..at + s.len()));
        }
        for re in rules.patterns.iter().chain(&rules.user_patterns) {
            find(re, text, text, |_| true, &mut spans)?;
        }
        spans = join(text, spans);
        // The entropy rule judges only what is left: a key name in the same
        // run as its value stays, unless it looks random itself.
        let left = blank(text, &spans);
        find(&rules.entropy, text, &left, is_high_entropy, &mut spans)?;
        spans = join(text, spans);
        // A user or password can hold a value with characters its own rule
        // stops at, such as quotes. With that value blanked the rule matches.
        let left = blank(text, &spans);
        for re in &rules.user_patterns {
            find(re, text, &left, |_| true, &mut spans)?;
        }
        spans = join(text, spans);
        *count += spans.len();
        Ok(fill(text, &spans, |_| MARKER.to_string()))
    }
}

/// `value` with every string value passed through `f`; keys are kept.
fn map_strings(
    value: &serde_json::Value,
    f: &mut dyn FnMut(&str) -> Result<String, RedactError>,
) -> Result<serde_json::Value, RedactError> {
    use serde_json::Value;
    Ok(match value {
        Value::String(s) => Value::String(f(s)?),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| map_strings(v, f))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| Ok((k.clone(), map_strings(v, f)?)))
                .collect::<Result<_, RedactError>>()?,
        ),
        other => other.clone(),
    })
}

fn check_size(text: &str) -> Result<(), RedactError> {
    let chars = text.chars().count();
    if chars > MAX_INPUT_CHARS {
        return Err(RedactError::TooLarge {
            chars,
            max: MAX_INPUT_CHARS,
        });
    }
    Ok(())
}

/// Whether `after`, the text after the word `token`, makes that word a key and
/// not an auth scheme.
fn makes_token_a_key(after: &str) -> bool {
    after.starts_with(['=', ':'])
}

/// The length of the auth scheme `value` starts with and of the spaces after
/// it, or 0.
fn scheme_len(value: &str) -> usize {
    AUTH_SCHEMES
        .iter()
        .find_map(|scheme| {
            let word = value.get(..scheme.len())?;
            let rest = &value[scheme.len()..];
            let after = rest.trim_start();
            (word.eq_ignore_ascii_case(scheme)
                && after.len() < rest.len()
                && !(*scheme == "token" && makes_token_a_key(after)))
            .then(|| value.len() - after.len())
        })
        .unwrap_or(0)
}

/// ASCII only: text in a script without spaces can follow a value directly and
/// is not part of it.
fn starts_with_word(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether a quote with no closing quote of its own opens a value, given the
/// text `after` it, whether its key is an `authorization` key, and whether the
/// string around the value `cut` it short. Before a space, the end of the text,
/// a quote, a backslash, a backtick, closing punctuation, a pipe or an ampersand
/// it closes a string that ends in a key name instead, as in
/// `grep 'token:' src/a.rs` or `grep 'token:'|wc`.
///
/// Three cases differ. Before one or more markers the value is already redacted,
/// unless an ASCII word character comes right after them: then the quote opens
/// a value. After an `authorization` key it also opens one before a dot, an
/// exclamation mark, a closing parenthesis, a closing square bracket or a
/// closing brace with an ASCII word character right after it. When the value was
/// cut short, after any key, all exclamation marks, question marks, closing
/// parentheses, closing square brackets and closing braces at its start are
/// skipped: the quote opens a value if the rest would open one after a key that
/// is not an `authorization` key in a value that was not cut short.
fn opens_value(after: &str, authorization: bool, cut: bool) -> bool {
    if after.starts_with(MARKER) {
        return !is_redacted_word(after);
    }
    if authorization
        && after
            .strip_prefix(['.', '!', ')', ']', '}'])
            .is_some_and(starts_with_word)
    {
        return true;
    }
    let rest = after.trim_start_matches(['!', '?', ')', ']', '}']);
    if cut && rest.len() < after.len() {
        return opens_value(rest, false, false);
    }
    after
        .chars()
        .next()
        .is_some_and(|c| !c.is_whitespace() && !"\"'\\`)]}>,;:.!?|&".contains(c))
}

/// Whether an unquoted value, or the text after a quote that nothing closes, is
/// already redacted: it starts with one or more markers, and no ASCII word
/// character comes right after.
fn is_redacted_word(value: &str) -> bool {
    let rest = value.trim_start_matches(MARKER);
    rest.len() < value.len() && !starts_with_word(rest)
}

/// Whether a quoted value is already redacted: it holds the marker, and
/// nothing else but quotes (with their backslashes), spaces, one leading auth
/// scheme, and closing brackets or punctuation after the marker.
fn is_redacted_quote(value: &str) -> bool {
    let filler = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\\');
    let body = value.trim_start_matches(filler);
    body[scheme_len(body)..]
        .trim_start_matches(filler)
        .strip_prefix(MARKER)
        .is_some_and(|rest| {
            rest.replace(MARKER, "")
                .chars()
                .all(|c| filler(c) || ")]}>.,;:!?`".contains(c))
        })
}

/// Where a quoted value ends.
struct Close {
    /// Where the value's content ends.
    content: usize,
    /// Where the closing quote ends; the same as `content` when the value has
    /// no closing quote of its own.
    end: usize,
    /// Whether the value has a closing quote of its own, and does not end with
    /// its line or with the string around it.
    closed: bool,
    /// Whether the string around the value cut it short: a quote with fewer
    /// backslashes than the opening quote ended it, not the end of its line.
    cut: bool,
}

/// Where the value opened by the quote `open` ends, searching from `start`. A
/// value with no closing quote of its own ends with the string around it, which
/// cuts it short, or else with its line.
fn close_of(text: &str, open: &str, start: usize) -> Close {
    // The backslashes on the opening quote. The closing quote has the same
    // number, and each backslash inside the value is written as one more.
    let quote = open.trim_start_matches('\\');
    let depth = open.len() - quote.len();
    for (i, _) in text[start..].match_indices(quote) {
        let at = start + i;
        let run = text.as_bytes()[start..at]
            .iter()
            .rev()
            .take_while(|b| **b == b'\\')
            .count();
        // Fewer backslashes than the opening quote: this quote ends the string
        // around the value, so the value is cut short and ends before it, with
        // no closing quote of its own.
        if run < depth {
            let end = at - run;
            return Close {
                content: end,
                end,
                closed: false,
                cut: true,
            };
        }
        if ((run - depth) / (depth + 1)).is_multiple_of(2) {
            return Close {
                content: at - depth,
                end: at + 1,
                closed: true,
                cut: false,
            };
        }
    }
    let end = text[start..]
        .find(['\r', '\n'])
        .map_or(text.len(), |i| start + i);
    Close {
        content: end,
        end,
        closed: false,
        cut: false,
    }
}

/// The span of the value that `open`, a quote and its backslashes ending at
/// `start`, opens after `key`. It includes the quotes, except in an
/// `Authorization` value, which keeps them and its scheme.
///
/// `None` when the value has no closing quote of its own and either the quote
/// opens no value (see [`opens_value`], which also depends on whether the string
/// around the value cut it short) or the text after an `authorization` key's
/// scheme is already redacted (see [`is_redacted_word`]).
fn quoted_span(text: &str, key: &str, open: &str, start: usize) -> Option<Range<usize>> {
    let authorization = key.to_ascii_lowercase().contains("authorization");
    let after = &text[start..];
    let scheme = if authorization { scheme_len(after) } else { 0 };
    let redacted = is_redacted_word(&after[scheme..]);
    let whole = close_of(text, open, start);
    if !whole.closed && (redacted || !opens_value(after, authorization, whole.cut)) {
        return None;
    }
    if authorization {
        let credential = start + scheme;
        let close = close_of(text, open, credential);
        if close.content > credential {
            return Some(credential..close.content);
        }
    }
    Some(start - open.len()..whole.end)
}

/// Add the span of each match (its value when the rule names one) for which
/// `redact` holds and that is not already redacted. The rule searches
/// `searched`: `text`, or `text` after [`blank`].
///
/// The search goes on from the start of each value, not its end: a value can
/// end in a key whose own value follows, as in `key: password='x y'`. In a long
/// unquoted value it goes on from the last [`KEY_SEARCH_BYTES`].
fn find(
    re: &Regex,
    text: &str,
    searched: &str,
    redact: fn(&str) -> bool,
    spans: &mut Vec<Range<usize>>,
) -> Result<(), RedactError> {
    let mut pos = 0;
    while let Some(caps) = re
        .captures_from_pos(searched, pos)
        .map_err(|e| RedactError::Pattern(e.to_string()))?
    {
        let Some(whole) = caps.get(0) else {
            break;
        };
        let (span, redacted) = if let Some(q) = caps.name("q") {
            pos = q.start();
            let key = &text[whole.start()..q.start()];
            let Some(span) = quoted_span(text, key, q.as_str(), q.end()) else {
                continue;
            };
            let redacted = is_redacted_quote(&text[span.clone()]);
            (span, redacted)
        } else if let Some(v) = caps.name("v") {
            let key = caps.name("s").filter(|s| {
                s.as_str().eq_ignore_ascii_case("token") && makes_token_a_key(v.as_str())
            });
            let span = key.unwrap_or(v).range();
            pos = span.start;
            // The limit must not skip a `token` key, whose value comes next.
            if key.is_none() {
                let tail = whole.end().saturating_sub(KEY_SEARCH_BYTES);
                pos = pos.max(searched.floor_char_boundary(tail));
            }
            let redacted = is_redacted_word(&text[span.clone()]);
            (span, redacted)
        } else {
            pos = whole.end();
            (whole.range(), false)
        };
        if !redacted && redact(&text[span.clone()]) {
            spans.push(span);
        }
    }
    Ok(())
}

/// Join the spans that overlap or touch. A span with an ASCII word character
/// right after it is extended over that text, up to a space, a separator, a
/// quote or a backslash: it is part of the same value, as in
/// `password="ab"cd`.
fn join(text: &str, mut spans: Vec<Range<usize>>) -> Vec<Range<usize>> {
    spans.sort_unstable_by_key(|s| s.start);
    // Extending only after a first merge keeps a span that ends inside a
    // longer one from reaching past it.
    let spans = merge(spans, |end| end);
    merge(spans, |end| {
        let rest = &text[end..];
        if !starts_with_word(rest) {
            return end;
        }
        let stop = |c: char| c.is_whitespace() || ";,&\"'\\".contains(c);
        end + rest.find(stop).unwrap_or(rest.len())
    })
}

/// Merge sorted spans that overlap or touch, passing each end through `extend`.
fn merge(spans: Vec<Range<usize>>, extend: impl Fn(usize) -> usize) -> Vec<Range<usize>> {
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(spans.len());
    for span in spans {
        match merged.last_mut() {
            Some(last) if span.start <= last.end => {
                if span.end > last.end {
                    last.end = extend(span.end);
                }
            }
            _ => merged.push(span.start..extend(span.end)),
        }
    }
    merged
}

/// `text` with each span replaced by what `with` gives for its length.
fn fill(text: &str, spans: &[Range<usize>], with: impl Fn(usize) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for span in spans {
        out.push_str(&text[last..span.start]);
        out.push_str(&with(span.len()));
        last = span.end;
    }
    out.push_str(&text[last..]);
    out
}

/// `text` with each span blanked, keeping every offset. The filler is a
/// bracket, so the rules read a blanked span as they read the marker.
fn blank(text: &str, spans: &[Range<usize>]) -> String {
    fill(text, spans, |len| "]".repeat(len))
}

/// A run of at least 20 characters with a letter, a digit and at least 3.5
/// bits of entropy per character.
fn is_high_entropy(run: &str) -> bool {
    let len = run.chars().count();
    if len < MIN_ENTROPY_RUN
        || !run.chars().any(|c| c.is_ascii_alphabetic())
        || !run.chars().any(|c| c.is_ascii_digit())
    {
        return false;
    }
    let mut counts: BTreeMap<char, usize> = BTreeMap::new();
    for c in run.chars() {
        *counts.entry(c).or_default() += 1;
    }
    #[allow(clippy::cast_precision_loss)] // lengths here are far below 2^52
    let entropy: f64 = counts
        .values()
        .map(|&n| {
            let p = n as f64 / len as f64;
            -p * p.log2()
        })
        .sum();
    entropy >= MIN_ENTROPY_BITS
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{secret_values, RedactError, Redactor, MARKER, MAX_INPUT_CHARS};

    /// Joins its parts, so no secret-shaped literal sits in this file.
    fn cat(parts: &[&str]) -> String {
        parts.concat()
    }

    fn redactor() -> Redactor {
        Redactor::new(vec![cat(&["sk-", "test", "Env", "Value", "123"])])
    }

    /// Redacts `text` and checks that `secret` is gone and a marker is in.
    fn assert_removed(text: &str, secret: &str) {
        let out = redactor().redact(text).unwrap();
        assert!(
            !out.as_str().contains(secret),
            "{secret} left in {}",
            out.as_str()
        );
        assert!(
            out.as_str().contains(MARKER),
            "no marker in {}",
            out.as_str()
        );
        assert!(out.redactions() >= 1);
    }

    #[test]
    fn exact_secret_environment_values_are_removed() {
        let secret = cat(&["sk-", "test", "Env", "Value", "123"]);
        assert_removed(&format!("the key is {secret} here"), &secret);
    }

    #[test]
    fn values_of_sensitive_key_names_are_removed() {
        for key in [
            "db_password",
            "pwd",
            "client_secret",
            "auth_token",
            "api_key",
            "cookie",
            "session",
        ] {
            let value = cat(&["hun", "ter", "2x"]);
            assert_removed(&format!("{key}={value}"), &value);
        }
    }

    #[test]
    fn command_line_password_forms_are_removed() {
        let p = cat(&["s3", "cr3t"]);
        assert_removed(&format!("mysql -u root -p{p} db"), &p);
        let up = cat(&["pa5", "5word"]);
        assert_removed(&format!("curl -u admin:{up} https://example.com"), &up);
    }

    #[test]
    fn url_user_info_is_removed() {
        let pw = cat(&["pa5", "5word"]);
        let url = format!("fetch https://user:{pw}@example.com/x");
        assert_removed(&url, &pw);
        assert!(redactor()
            .redact(&url)
            .unwrap()
            .as_str()
            .contains("example.com/x"));
    }

    #[test]
    fn authorization_headers_are_removed() {
        let token = cat(&["abc", "Def", "Ghi"]);
        assert_removed(&format!("Authorization: Bearer {token}"), &token);
        assert_removed(&format!("authorization: Basic {token}"), &token);
    }

    #[test]
    fn connection_strings_are_removed() {
        let pw = cat(&["db", "Pw", "99"]);
        assert_removed(&format!("mongodb+srv://admin:{pw}@cluster0/x"), &pw);
        assert_removed(&format!("Data Source=srv;User Id=u;Password={pw};"), &pw);
    }

    #[test]
    fn pem_blocks_are_removed() {
        let body = cat(&["MIIBOgIBAAJBAK", "j34GkxFhD90vcNLYLInFEX6Ppy1t"]);
        let pem = cat(&[
            "-----BEGIN ",
            "PRIVATE KEY-----\n",
            &body,
            "\n-----END ",
            "PRIVATE KEY-----",
        ]);
        assert_removed(&format!("key:\n{pem}\ndone"), &body);
    }

    #[test]
    fn jwts_are_removed() {
        let jwt = cat(&[
            "eyJ",
            "hbGciOiJIUzI1NiJ9",
            ".",
            "eyJ",
            "zdWIiOiIxIn0",
            ".",
            "c2lnbmF0",
            "dXJl",
        ]);
        assert_removed(&format!("token {jwt} end"), &jwt);
    }

    #[test]
    fn high_entropy_runs_of_twenty_or_more_are_removed() {
        let run = cat(&["x7Kq9", "Lm2Pz8", "Rt4Vw6", "Yb3Nc1"]);
        assert_removed(&format!("id {run} end"), &run);
    }

    #[test]
    fn ordinary_text_is_unchanged() {
        let text = "Run cargo test --all-features, then read src/jev/policy.rs:42. \
                    The test help_lists_every_variable_the_config_reads passed; \
                    internationalization works on 2026-11-24.";
        let out = redactor().redact(text).unwrap();
        assert_eq!(out.as_str(), text);
        assert_eq!(out.redactions(), 0);
    }

    /// Review finding A: a quoted key (JSON, Python dicts) still marks its
    /// value as secret.
    #[test]
    fn values_of_quoted_sensitive_keys_are_removed() {
        let value = cat(&["hun", "ter", "2x"]);
        assert_removed(&format!("{{\"password\": \"{value}\"}}"), &value);
        assert_removed(&format!("{{'api_key': '{value}'}}"), &value);
        let token = cat(&["abc", "Def", "Ghi"]);
        assert_removed(
            &format!("{{\"Authorization\": \"Bearer {token}\"}}"),
            &token,
        );
    }

    /// Review finding B: a secret holding a pattern stop character (`;`) is
    /// removed whole, though the key-name rule finds only its first part.
    #[test]
    fn an_exact_secret_with_a_stop_character_is_removed_whole() {
        let secret = cat(&["p@ss", ";word", "123"]);
        let out = Redactor::new(vec![secret.clone()])
            .redact(&format!("password={secret} rest"))
            .unwrap();
        assert!(!out.as_str().contains(";word123"), "{}", out.as_str());
        assert!(!out.as_str().contains("word123"), "{}", out.as_str());
    }

    /// An exact secret can be part of a longer value; the rest of that value
    /// goes too.
    #[test]
    fn a_secret_beside_a_marker_is_removed() {
        let known = cat(&["sk-", "test", "Env", "Value", "123"]);
        let rest = cat(&["hun", "ter", "2x"]);
        for (text, expected) in [
            (
                format!("password={known}{rest} end"),
                format!("password={MARKER} end"),
            ),
            (
                format!("{{\"password\":\"{known} {rest}\"}}"),
                format!("{{\"password\":{MARKER}}}"),
            ),
        ] {
            assert_eq!(redactor().redact(&text).unwrap().as_str(), expected);
        }
    }

    #[test]
    fn a_value_that_is_only_a_marker_is_left_alone() {
        for text in [
            format!("password={MARKER} end"),
            format!("Authorization: Bearer {MARKER}"),
            format!("{{\"Authorization\": \"Digest {MARKER}\"}}"),
            format!("{{\\\"token\\\": \\\"{MARKER}\\\"}}"),
        ] {
            let out = redactor().redact(&text).unwrap();
            assert_eq!(out.as_str(), text);
            assert_eq!(out.redactions(), 0);
        }
    }

    /// JSON inside a JSON string, one and two levels deep.
    #[test]
    fn values_of_keys_in_escaped_quotes_are_removed() {
        let value = cat(&["hun", "ter", "2x"]);
        for q in [r#"\""#, r#"\\\""#] {
            let text = format!("{{{q}password{q}:{q}{value}{q},{q}user{q}:{q}bob{q}}}");
            assert_eq!(
                redactor().redact(&text).unwrap().as_str(),
                format!("{{{q}password{q}:{MARKER},{q}user{q}:{q}bob{q}}}")
            );
        }
    }

    #[test]
    fn authorization_in_escaped_quotes_is_removed() {
        let token = cat(&["abc", "Def", "Ghi"]);
        for q in [r#"\""#, r#"\\\""#] {
            let text = format!("{{{q}Authorization{q}: {q}Bearer {token}{q}}}");
            assert_eq!(
                redactor().redact(&text).unwrap().as_str(),
                format!("{{{q}Authorization{q}: {q}Bearer {MARKER}{q}}}")
            );
        }
    }

    /// The value holds an escaped quote and ends in an escaped backslash, in
    /// plain JSON, in single quotes and in JSON inside a JSON string.
    #[test]
    fn a_quoted_value_with_an_escaped_quote_is_removed_whole() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        for (q, quote, backslash) in [
            ("\"", r#"\""#, r"\\"),
            ("'", r"\'", r"\\"),
            (r#"\""#, r#"\\\""#, r"\\\\"),
        ] {
            let value = format!("{a}{quote}{b}{backslash}");
            let text = format!("{{{q}password{q}:{q}{value}{q},{q}user{q}:{q}bob{q}}}");
            assert_eq!(
                redactor().redact(&text).unwrap().as_str(),
                format!("{{{q}password{q}:{MARKER},{q}user{q}:{q}bob{q}}}")
            );
        }
    }

    #[test]
    fn a_quoted_authorization_with_an_escaped_quote_is_removed_whole() {
        let (a, b) = (cat(&["abc", "Def"]), cat(&["Ghi", "Jkl"]));
        for (q, quote) in [("\"", r#"\""#), (r#"\""#, r#"\\\""#)] {
            let text = format!("{{{q}Authorization{q}: {q}Bearer {a}{quote}{b}{q}}}");
            assert_eq!(
                redactor().redact(&text).unwrap().as_str(),
                format!("{{{q}Authorization{q}: {q}Bearer {MARKER}{q}}}")
            );
        }
    }

    /// A Windows path's last backslash is not an escape; reading it as one
    /// must not hide the next value.
    #[test]
    fn a_backslash_before_a_closing_quote_hides_no_later_value() {
        let value = cat(&["hun", "ter", "2x"]);
        assert_removed(&format!("key=\"C:\\dir\\\" password=\"{value}\""), &value);
    }

    /// A value can end in a key of its own, and an escaped quote that closes a
    /// string can look like one that opens a value.
    #[test]
    fn a_key_inside_a_value_still_marks_its_own_value() {
        let value = cat(&["hun", " ter", "2x"]);
        let word = cat(&["hun", "ter", "2x"]);
        for (text, expected) in [
            (
                format!("key: password='{value}' end"),
                format!("key: {MARKER} end"),
            ),
            (
                format!("\"key=\\\" password=\"{value}\" end"),
                format!("\"key=\\\" password={MARKER} end"),
            ),
            (
                format!("secret:\n  password: {word}\nend"),
                format!("secret:\n  {MARKER} {MARKER}\nend"),
            ),
        ] {
            assert_eq!(redactor().redact(&text).unwrap().as_str(), expected);
        }
    }

    #[test]
    fn a_marker_before_closing_punctuation_is_left_alone() {
        let value = cat(&["hun", "ter", "2x"]);
        for end in [")", "]}", ").", "!", ">", "`"] {
            let once = redactor()
                .redact(&format!("(password=\"{value}\"{end} end"))
                .unwrap();
            assert_eq!(once.as_str(), format!("(password={MARKER}{end} end"));
            assert_eq!(once.redactions(), 1);
            let twice = redactor().redact(once.as_str()).unwrap();
            assert_eq!(twice.as_str(), once.as_str());
            assert_eq!(twice.redactions(), 0);
        }
    }

    /// The first run's markers must not make text match a rule in the second, or
    /// put more text in the same value.
    #[test]
    fn redacting_twice_changes_nothing() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        for text in [
            format!("password=\"{a}\"{b} end"),
            format!("password={MARKER}{b} end"),
            format!("https://u:key=\"{a} {b}\"@example.com"),
            format!("{{\"auth\":\"password=\",\"user\":\"{a}\"}}"),
        ] {
            let once = redactor().redact(&text).unwrap();
            assert!(!once.as_str().contains(&b), "{}", once.as_str());
            let twice = redactor().redact(once.as_str()).unwrap();
            assert_eq!(twice.as_str(), once.as_str());
            assert_eq!(twice.redactions(), 0);
        }
    }

    /// Redacts `text`, checks the result, and checks that redacting the result
    /// changes nothing.
    fn assert_redacted(text: &str, expected: &str) {
        let once = redactor().redact(text).unwrap();
        assert_eq!(once.as_str(), expected);
        let twice = redactor().redact(expected).unwrap();
        assert_eq!(twice.as_str(), expected);
        assert_eq!(twice.redactions(), 0);
    }

    /// `token` is an auth scheme, but before `=` or `:` it is a key.
    #[test]
    fn token_before_an_equals_sign_or_a_colon_is_a_key() {
        let value = cat(&["hun", " ter", "2x"]);
        let word = cat(&["hun", "ter", "2x"]);
        assert_redacted(
            &format!("Authorization: Token token='{value}'"),
            &format!("Authorization: Token {MARKER}"),
        );
        for sign in ["=", ":"] {
            assert_redacted(
                &format!("key='my key': token {sign} {word}"),
                &format!("key={MARKER}: {MARKER} {sign} {MARKER}"),
            );
        }
    }

    /// The pattern rules search the original text: what one finds cannot hide a
    /// key from another.
    #[test]
    fn a_key_inside_a_user_password_still_marks_its_value() {
        let value = cat(&["hun", " ter", "2x"]);
        assert_redacted(
            &format!("curl -u u:password='{value}' x"),
            &format!("curl -u u:{MARKER} x"),
        );
    }

    #[test]
    fn text_right_after_a_value_goes_only_if_it_starts_with_a_word_character() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        assert_redacted(
            &format!("<a data-key='{a}'>Price</a>"),
            &format!("<a data-key={MARKER}>Price</a>"),
        );
        assert_redacted(
            &format!("password='{a}'{b}.{b} end"),
            &format!("password={MARKER} end"),
        );
    }

    /// A quote that nothing closes, with a space after it, closes a string that
    /// ends in a key name.
    #[test]
    fn an_unclosed_quote_with_no_word_after_it_opens_no_value() {
        for text in ["grep 'token:' src/a.rs", "grep \"token:\" src/a.rs"] {
            assert_redacted(text, text);
        }
    }

    #[test]
    fn an_unclosed_quote_before_a_symbol_or_a_non_ascii_letter_opens_a_value() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        for first in ["$", "(", "[", "{", "<", "-", "/", "#", "@", "é", "密"] {
            assert_redacted(
                &format!("password=\"{first}{a} {b}\nnext line"),
                &format!("password={MARKER}\nnext line"),
            );
            assert_redacted(
                &format!("Authorization: '{first}{a} {b}\nnext line"),
                &format!("Authorization: '{MARKER}\nnext line"),
            );
        }
    }

    #[test]
    fn an_unclosed_quote_before_a_space_or_closing_punctuation_opens_no_value() {
        for after in [
            "", " ", "\t", "\n", "\"", "\\", "`", ")", "]", "}", ">", ",", ";", ":", ".", "!", "?",
        ] {
            let text = format!("grep 'token:'{after}");
            assert_redacted(&text, &text);
            let text = format!("grep 'token:'{after} src/a.rs");
            assert_redacted(&text, &text);
        }
        // The other kind of quote.
        let text = "grep \"token:\"' src/a.rs";
        assert_redacted(text, text);
    }

    #[test]
    fn a_command_after_a_key_name_and_a_pipe_or_an_ampersand_stays() {
        for text in [
            "grep 'token:'|wc -l",
            "grep \"token:\"| sort",
            "grep 'token:'&& echo done",
        ] {
            assert_redacted(text, text);
        }
    }

    #[test]
    fn an_unclosed_quote_before_a_marker_opens_no_value() {
        for key in ["password=", "Authorization: "] {
            let text = format!("{key}\"{MARKER} rest of the line");
            assert_redacted(&text, &text);
        }
    }

    #[test]
    fn an_unclosed_quote_before_markers_and_a_word_opens_a_value() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        for markers in [MARKER.to_string(), MARKER.repeat(2)] {
            for word in [a.as_str(), "7", "_"] {
                assert_redacted(
                    &format!("password=\"{markers}{word} {b}\nnext line"),
                    &format!("password={MARKER}\nnext line"),
                );
                assert_redacted(
                    &format!("Authorization: '{markers}{word} {b}\nnext line"),
                    &format!("Authorization: '{MARKER}\nnext line"),
                );
            }
        }
    }

    #[test]
    fn an_unclosed_quote_before_markers_and_no_word_opens_no_value() {
        for markers in [MARKER.to_string(), MARKER.repeat(2)] {
            for after in ["", " end", ".", ".x", ")", "-x", "密"] {
                for key in ["password=", "Authorization: "] {
                    let text = format!("{key}\"{markers}{after}");
                    assert_redacted(&text, &text);
                }
            }
        }
    }

    #[test]
    fn an_unclosed_authorization_before_a_dot_and_a_word_opens_a_value() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        for key in ["Authorization", "authorization", "PROXY-AUTHORIZATION"] {
            for open in ["\"", "'", "\\\""] {
                for word in [a.as_str(), "7", "_"] {
                    assert_redacted(
                        &format!("{key}: {open}.{word} {b}\nnext line"),
                        &format!("{key}: {open}{MARKER}\nnext line"),
                    );
                }
            }
        }
        // An escaped quote inside the value.
        assert_redacted(
            &format!("Authorization: \".{a}\\\"{b} {a}\nnext line"),
            &format!("Authorization: \"{MARKER}\nnext line"),
        );
    }

    #[test]
    fn an_unclosed_authorization_before_any_other_mark_opens_no_value() {
        for after in [".", ". x", "..x", ".-x", ".é"] {
            let text = format!("Authorization: \"{after}");
            assert_redacted(&text, &text);
        }
        for mark in " '\\`>,;:?|&".chars() {
            let text = format!("Authorization: \"{mark}x end");
            assert_redacted(&text, &text);
        }
    }

    #[test]
    fn an_unclosed_authorization_before_a_closing_mark_and_a_word_opens_a_value() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        for open in ["\"", "'", "\\\""] {
            for mark in "!)]}".chars() {
                for word in [a.as_str(), "7", "_"] {
                    assert_redacted(
                        &format!("Authorization: {open}{mark}{word} {b}\nnext line"),
                        &format!("Authorization: {open}{MARKER}\nnext line"),
                    );
                }
            }
        }
    }

    /// The same marks open no value with no word right after them, or after
    /// another key.
    #[test]
    fn a_closing_mark_with_no_word_or_after_another_key_stays() {
        for mark in "!)]}".chars() {
            for after in ["", " x", "-x", "é"] {
                let text = format!("Authorization: \"{mark}{after}");
                assert_redacted(&text, &text);
            }
            let text = format!("password=\"{mark}x end");
            assert_redacted(&text, &text);
        }
    }

    /// In JSON text the quotes around a key name are escaped, and the quote that
    /// ends the command is not theirs. One and two levels deep.
    #[test]
    fn a_command_after_an_escaped_key_name_stays() {
        for text in [
            r#"{"command": "grep \"token:\" src/a.rs"}"#,
            r#"{\"command\": \"grep \\\"token:\\\" src/a.rs\"}"#,
        ] {
            assert_redacted(text, text);
        }
    }

    #[test]
    fn a_value_cut_short_is_removed_to_the_end_of_the_string_around_it() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        assert_redacted(
            &format!("{{\"content\": \"password=\\\"{a} {b}\"}}"),
            &format!("{{\"content\": \"password={MARKER}\"}}"),
        );
        assert_redacted(
            &format!("{{\"content\": \"Authorization: \\\"Bearer {a} {b}\"}}"),
            &format!("{{\"content\": \"Authorization: \\\"Bearer {MARKER}\"}}"),
        );
    }

    #[test]
    fn a_value_cut_short_before_a_closing_mark_and_a_word_is_removed() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        for mark in "!?)]}".chars() {
            for word in [a.as_str(), "7", "_"] {
                assert_redacted(
                    &format!("{{\"content\": \"password=\\\"{mark}{word} {b}\"}}"),
                    &format!("{{\"content\": \"password={MARKER}\"}}"),
                );
                assert_redacted(
                    &format!("{{\"content\": \"Authorization: \\\"{mark}{word} {b}\"}}"),
                    &format!("{{\"content\": \"Authorization: \\\"{MARKER}\"}}"),
                );
            }
        }
    }

    #[test]
    fn a_value_cut_short_before_any_other_mark_and_a_word_stays() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        for mark in ".,:;>|&".chars() {
            let text = format!("{{\"content\": \"password=\\\"{mark}{a} {b}\"}}");
            assert_redacted(&text, &text);
        }
    }

    #[test]
    fn a_value_cut_short_before_a_quote_a_backslash_or_a_backtick_stays() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        for mark in ["'", "\\\\", "`"] {
            let text = format!("{{\"content\": \"password=\\\"{mark}{a} {b}\"}}");
            assert_redacted(&text, &text);
        }
    }

    #[test]
    fn a_value_cut_short_before_closing_marks_and_a_symbol_or_a_word_is_removed() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        for start in ["!$", "!!", ")-", "?é", "]}(", "!?)]}"] {
            assert_redacted(
                &format!("{{\"content\": \"password=\\\"{start}{a} {b}\"}}"),
                &format!("{{\"content\": \"password={MARKER}\"}}"),
            );
            assert_redacted(
                &format!("{{\"content\": \"Authorization: \\\"{start}{a} {b}\"}}"),
                &format!("{{\"content\": \"Authorization: \\\"{MARKER}\"}}"),
            );
        }
        // A marker with a word right after it is not a redacted value.
        assert_redacted(
            &format!("{{\"content\": \"password=\\\"!{MARKER}{a} {b}\"}}"),
            &format!("{{\"content\": \"password={MARKER}\"}}"),
        );
    }

    #[test]
    fn a_value_cut_short_before_closing_marks_that_no_value_follows_stays() {
        for marks in ["!", "?", ")", "]", "}", "!!", "!?)]}"] {
            for after in [
                "", " x", "\tx", "'x", "\\x", "`x", ".x", ",x", ":x", ";x", ">x", "|x", "&x",
            ] {
                let text = format!("{{\"content\": \"password=\\\"{marks}{after}\"}}");
                assert_redacted(&text, &text);
            }
            for after in ["", " tail"] {
                let text = format!("{{\"content\": \"password=\\\"{marks}{MARKER}{after}\"}}");
                assert_redacted(&text, &text);
            }
        }
    }

    /// Only a value cut short skips the marks at its start.
    #[test]
    fn closing_marks_at_the_start_of_a_value_that_ends_with_its_line_stay() {
        for open in ["\"", "'", "\\\""] {
            for start in ["!$", "!!", ")-"] {
                for key in ["password=", "Authorization: "] {
                    let text = format!("{key}{open}{start}x end");
                    assert_redacted(&text, &text);
                }
            }
        }
    }

    #[test]
    fn text_after_a_redacted_unclosed_authorization_stays() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        for scheme in ["Bearer", "basic", "Token", "Digest"] {
            for markers in [MARKER.to_string(), MARKER.repeat(2)] {
                let text = format!("Authorization: '{scheme} {markers} tail");
                assert_redacted(&text, &text);
            }
            assert_redacted(
                &format!("Authorization: '{scheme} {a} key='{b} {a}' tail"),
                &format!("Authorization: '{scheme} {MARKER} tail"),
            );
        }
    }

    #[test]
    fn markers_and_a_word_after_an_unclosed_authorization_scheme_are_removed() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        for markers in [MARKER.to_string(), MARKER.repeat(2)] {
            assert_redacted(
                &format!("Authorization: 'Bearer {markers}{a} {b}\nnext line"),
                &format!("Authorization: 'Bearer {MARKER}\nnext line"),
            );
        }
    }

    #[test]
    fn a_command_after_an_authorization_key_and_a_pipe_stays() {
        for text in [
            "grep 'Authorization:'|wc -l",
            "grep \"Authorization:\"| sort",
        ] {
            assert_redacted(text, text);
        }
    }

    /// Only an `authorization` key reads a dot and a word as a value.
    #[test]
    fn a_dot_and_a_word_after_another_key_stay() {
        for text in ["grep 'token:'.txt src", "password=\".txt src"] {
            assert_redacted(text, text);
        }
    }

    #[test]
    fn an_unclosed_authorization_redacted_twice_stays_the_same() {
        let (a, b) = (cat(&["abc", "Def"]), cat(&["Ghi", "Jkl"]));
        for scheme in ["", "Bearer ", "Digest "] {
            assert_redacted(
                &format!("Authorization: \"{scheme}{a} {b}\nnext line"),
                &format!("Authorization: \"{scheme}{MARKER}\nnext line"),
            );
        }
    }

    #[test]
    fn chinese_text_right_after_a_removed_value_stays() {
        let known = cat(&["sk-", "test", "Env", "Value", "123"]);
        let value = cat(&["hun", "ter", "2x"]);
        assert_redacted(
            &format!("password='{value}'之后的文字 end"),
            &format!("password={MARKER}之后的文字 end"),
        );
        assert_redacted(
            &format!("{known}之后的文字 end"),
            &format!("{MARKER}之后的文字 end"),
        );
    }

    #[test]
    fn a_long_value_of_a_token_key_inside_a_value_is_removed() {
        assert_redacted(
            &format!("key: token ={} end", "a".repeat(300)),
            &format!("key: {MARKER} ={MARKER} end"),
        );
    }

    /// A quoted or random-looking value inside a URL's or `-u`'s user and
    /// password must not hide the rest of the password.
    #[test]
    fn a_user_password_around_another_value_is_removed() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        let run = cat(&["x7Kq9", "Lm2Pz8", "/", "Rt4Vw6", "Yb3Nc1"]);
        assert_redacted(
            &format!("curl -u key='{a} {a}':{b} x"),
            &format!("curl -u key={MARKER}:{MARKER} x"),
        );
        assert_redacted(
            &format!("https://u:{a}.{run}@example.com"),
            &format!("https://u:{MARKER}@example.com"),
        );
    }

    /// A key name that is itself random-looking is judged without its value.
    #[test]
    fn a_random_looking_key_name_is_judged_apart_from_its_value() {
        let run = cat(&["x7Kq9", "Lm2Pz8", "Rt4Vw6", "Yb3Nc1"]);
        assert_redacted(
            &format!("{run}_key={} end", "a".repeat(200)),
            &format!("{MARKER} end"),
        );
    }

    #[test]
    fn a_secret_value_that_is_part_of_the_marker_leaves_markers_alone() {
        let r = Redactor::new(vec!["REDACTED".into()]);
        let text = format!("the key is {MARKER} here");
        assert_eq!(r.redact(&text).unwrap().as_str(), text);
    }

    #[test]
    fn an_unclosed_quoted_value_is_removed_to_the_end_of_the_line() {
        let (a, b) = (cat(&["h", "un"]), cat(&["ter", "2x"]));
        for (open, value) in [
            ("\"", format!("{a} {b}")),
            ("'", format!("{a} {b}")),
            ("\"", format!("{a}\\\"{b} {a}")),
            ("\\\"", format!("{a}\\\\\\\"{b} {a}")),
        ] {
            for rest in ["", "\nnext line", "\r\nnext line"] {
                let text = format!("password={open}{value}{rest}");
                assert_eq!(
                    redactor().redact(&text).unwrap().as_str(),
                    format!("password={MARKER}{rest}")
                );
            }
        }
    }

    #[test]
    fn an_unclosed_quoted_authorization_is_removed_to_the_end_of_the_line() {
        let (a, b) = (cat(&["abc", "Def"]), cat(&["Ghi", "Jkl"]));
        for value in [format!("{a} {b}"), format!("{a}\\\"{b} {a}")] {
            // The scheme and its credential can also be on two lines.
            for scheme in ["Bearer ", "Bearer\n"] {
                let text = format!("Authorization: \"{scheme}{value}\nnext line");
                let out = redactor().redact(&text).unwrap();
                assert!(!out.as_str().contains(&a), "{}", out.as_str());
                assert!(!out.as_str().contains(&b), "{}", out.as_str());
                assert!(out.as_str().ends_with("\nnext line"), "{}", out.as_str());
            }
        }
    }

    #[test]
    fn the_count_matches_the_redactions_made() {
        let a = cat(&["sk-", "test", "Env", "Value", "123"]);
        let b = cat(&["hun", "ter", "2x"]);
        let c = cat(&["pa5", "5word"]);
        let text = format!("{a} and password={b} and https://u:{c}@example.com");
        assert_eq!(redactor().redact(&text).unwrap().redactions(), 3);
    }

    #[test]
    fn input_over_the_cap_is_an_error_and_produces_nothing() {
        let at_cap = "a ".repeat(MAX_INPUT_CHARS / 2);
        assert!(redactor().redact(&at_cap).is_ok());
        let over = format!("{at_cap}a");
        assert!(matches!(
            redactor().redact(&over),
            Err(RedactError::TooLarge { .. })
        ));
    }

    #[test]
    fn text_of_any_length_is_redacted_whole() {
        let secret = cat(&["sk-", "test", "Env", "Value", "123"]);
        let filler = "a ".repeat(MAX_INPUT_CHARS);
        let text = format!("{filler}{secret} end");
        assert!(redactor().redact(&text).is_err());
        let out = redactor().redact_any_length(&text).unwrap();
        assert_eq!(out.as_str(), format!("{filler}{MARKER} end"));
        assert_eq!(out.redactions(), 1);
    }

    #[test]
    fn clipped_text_under_the_cap_is_redacted_and_kept_whole() {
        let secret = cat(&["sk-", "test", "Env", "Value", "123"]);
        let out = redactor()
            .redact_clipped(&format!("the key is {secret} here"))
            .unwrap();
        assert_eq!(out.as_str(), format!("the key is {MARKER} here"));
    }

    /// A secret that straddles the clip is not recognized as one, so the
    /// clipped end must go with it.
    #[test]
    fn a_secret_cut_by_the_clip_leaves_no_part_behind() {
        let secret = cat(&["sk-", "test", "Env", "Value", "123"]);
        let filler = "a ".repeat((MAX_INPUT_CHARS - 10) / 2);
        let text = format!("{filler}{secret} and more");
        let out = redactor().redact_clipped(&text).unwrap();
        assert!(!out.as_str().contains("sk-"));
        assert!(out.as_str().len() > MAX_INPUT_CHARS - 5_000);
        assert!(out.as_str().len() < MAX_INPUT_CHARS);
    }

    #[test]
    fn oversized_json_strings_are_clipped_and_redacted_not_refused() {
        let secret = cat(&["sk-", "test", "Env", "Value", "123"]);
        let content = format!("{secret} {}", "a ".repeat(MAX_INPUT_CHARS));
        let state = serde_json::json!({ "file_path": "x.txt", "content": content });
        let out = redactor().redact_json_clipped(&state).unwrap();
        assert!(!out.as_str().contains(&secret));
        assert!(out.as_str().contains("x.txt"));
        assert_eq!(out.redactions(), 1);
    }

    #[test]
    fn json_state_is_redacted_everywhere_in_the_tree() {
        let secret = cat(&["sk-", "test", "Env", "Value", "123"]);
        let state = serde_json::json!({
            "claim": "x",
            "sources": [{ "excerpts": [format!("leaked {secret}")] }],
        });
        let out = redactor().redact_json(&state).unwrap();
        assert!(!out.as_str().contains(&secret));
        assert_eq!(out.redactions(), 1);
    }

    #[test]
    fn json_state_keeps_its_tree_and_text_state_has_none() {
        let state = serde_json::json!({ "claim": "x", "sources": [] });
        let out = redactor().redact_json(&state).unwrap();
        assert_eq!(out.as_json(), Some(&state));
        assert!(redactor().redact("plain").unwrap().as_json().is_none());
    }

    #[test]
    fn secret_values_come_from_secret_shaped_names_only() {
        let vars = [
            ("TYPESAFE_API_KEY", "v1"),
            ("GH_TOKEN", "v2"),
            ("APP_SECRET", "v3"),
            ("DB_PASSWORD_FILE", "v4"),
            ("PATH", "not-a-secret"),
            ("EMPTY_KEY", ""),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        let mut found = secret_values(vars.into_iter());
        found.sort();
        assert_eq!(found, ["v1", "v2", "v3", "v4"]);
    }

    #[test]
    fn secret_values_shorter_than_eight_characters_are_not_matched() {
        let short = cat(&["123", "4567"]);
        let long = cat(&["1234", "5678"]);
        let r = Redactor::new(vec![short.clone(), long.clone()]);
        let kept = r.redact(&format!("pin {short} ok")).unwrap();
        assert_eq!(kept.as_str(), format!("pin {short} ok"));
        assert_eq!(kept.redactions(), 0);
        let gone = r.redact(&format!("pin {long} ok")).unwrap();
        assert!(!gone.as_str().contains(&long));
        assert_eq!(gone.redactions(), 1);
    }
}
