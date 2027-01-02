use super::RuntimeFailureKind;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

enum CredentialReplacement {
    WholeMatch,
    LabeledValue,
    WhitespaceLabeledValue,
    SchemeValue,
    Captured { bare_shape: bool },
    DiagnosticLine,
}

struct CredentialPattern {
    regex: Regex,
    replacement: CredentialReplacement,
}

fn credential_patterns() -> &'static [CredentialPattern] {
    static PATTERNS: LazyLock<Vec<CredentialPattern>> = LazyLock::new(|| {
        vec![
            CredentialPattern {
                regex: Regex::new(
                    r"(?s)-----BEGIN [^-]*PRIVATE KEY-----.*",
                )
                .unwrap(),
                replacement: CredentialReplacement::WholeMatch,
            },
            // `\b` is Unicode-aware, so a label next to CJK text has no word
            // boundary. ASCII boundaries are explicit instead: consume one
            // leading non-ASCII-alphanumeric byte and use capture group 1 as
            // the label start.
            CredentialPattern {
                regex: Regex::new(r"(?im)(?:^|[^A-Za-z0-9_])(cookie|set-cookie)(\s*:\s*)([^\r\n]+)").unwrap(),
                replacement: CredentialReplacement::LabeledValue,
            },
            CredentialPattern {
                regex: Regex::new(
                    r"(?i)(?:^|[^A-Za-z0-9_])(authorization|proxy-authorization|cookie|set-cookie|bearer|basic|password|secret|token(?:[_-]?file)?|credentials?|api[_ -]?key|private[_ -]?key|signature|sig)(?:[^A-Za-z0-9_]|$)[^\r\n]*",
                )
                .unwrap(),
                replacement: CredentialReplacement::DiagnosticLine,
            },
            CredentialPattern {
                regex: Regex::new(
                    r#"(?i)(?:^|[^A-Za-z0-9_])(authorization|proxy-authorization|password|secret|token(?:[_-]?file)?|credentials?|api[_ -]?key|private[_ -]?key|signature|sig)(\s*["']?\s*[:=]\s*["']?(?:bearer\s+|basic\s+)?)([^\s,;&"']+)"#,
                )
                .unwrap(),
                replacement: CredentialReplacement::LabeledValue,
            },
            CredentialPattern {
                regex: Regex::new(
                    r#"(?i)(?:^|[^A-Za-z0-9_])(password|token|api[_ -]?key|secret)(\s+is\s+)([^\s,;&"']+)"#,
                )
                .unwrap(),
                replacement: CredentialReplacement::WhitespaceLabeledValue,
            },
            CredentialPattern {
                regex: Regex::new(
                    r#"(?i)(?:^|[^A-Za-z0-9_])(password|token|api[_ -]?key|secret)(\s+)([^\s,;&"']+)"#,
                )
                .unwrap(),
                replacement: CredentialReplacement::WhitespaceLabeledValue,
            },
            CredentialPattern {
                regex: Regex::new(r#"(?i)(?:^|[^A-Za-z0-9_])(bearer|basic)(\s+)([^\s,;&"']+)"#).unwrap(),
                replacement: CredentialReplacement::SchemeValue,
            },
            CredentialPattern {
                regex: Regex::new(
                    r"(?:^|[^A-Za-z0-9_-])((?:glpat-[A-Za-z0-9_-]{8,}|sk-[A-Za-z0-9][A-Za-z0-9_-]{7,}|gh[pousr]_[A-Za-z0-9]{8,}|github_pat_[A-Za-z0-9_]{8,}|xox[baprs]-[A-Za-z0-9-]{8,}|AKIA[A-Za-z0-9]{8,}|ASIA[A-Za-z0-9]{8,}|AIza[A-Za-z0-9_-]{8,}))",
                )
                .unwrap(),
                replacement: CredentialReplacement::Captured { bare_shape: false },
            },
            CredentialPattern {
                regex: Regex::new(
                    r"(?:^|[^A-Za-z0-9_-])(eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+)",
                )
                .unwrap(),
                replacement: CredentialReplacement::Captured { bare_shape: false },
            },
            CredentialPattern {
                regex: Regex::new(r"(?:^|[^A-Za-z0-9_+./=~-])([A-Za-z0-9_+./=~-]{24,})")
                    .unwrap(),
                replacement: CredentialReplacement::Captured { bare_shape: true },
            },
        ]
    });
    &PATTERNS
}

struct RedactionRange {
    start: usize,
    end: usize,
    prefix: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RedactionPolicy {
    UserVisible,
    Diagnostic,
}

fn word_like_hyphenated(text: &str) -> bool {
    let segments: Vec<&str> = text.split('-').collect();
    if segments.len() < 2 {
        return false;
    }
    segments.iter().all(|segment| {
        if segment.is_empty() {
            return false;
        }
        if segment.chars().all(|ch| ch.is_ascii_digit()) {
            return true;
        }
        if segment.chars().all(|ch| ch.is_ascii_alphabetic()) {
            return segment
                .chars()
                .any(|ch| matches!(ch.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u'));
        }
        segment.len() <= 3
            && segment.chars().all(|ch| ch.is_ascii_alphanumeric())
            && segment.chars().any(|ch| ch.is_ascii_digit())
    })
}

fn bare_credential_shape(text: &str) -> bool {
    if text.len() < 24 || text.starts_with('/') || text.contains("://") {
        return false;
    }
    if word_like_hyphenated(text) {
        return false;
    }
    if text.len() >= 32 && text.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return true;
    }
    let uppercase = text.chars().any(|ch| ch.is_ascii_uppercase());
    let lowercase = text.chars().any(|ch| ch.is_ascii_lowercase());
    let digit = text.chars().any(|ch| ch.is_ascii_digit());
    if text.len() >= 24 && lowercase && digit && text.chars().all(|ch| ch.is_ascii_alphanumeric()) {
        return true;
    }
    let alphanumeric = text.chars().filter(|ch| ch.is_ascii_alphanumeric()).count();
    let symbols = text.len() - alphanumeric;
    uppercase && lowercase && digit && alphanumeric >= 20 && symbols * 5 <= text.len()
}

/// Without a delimiter the next word is usually prose ("token has expired"), so only a value
/// that does not look like a word counts as a credential.
fn whitespace_value_is_credential(value: &str) -> bool {
    let value = value.trim_end_matches(['.', ':', '!', '?', ')']);
    let letter = value.chars().any(|ch| ch.is_ascii_alphabetic());
    let digit = value.chars().any(|ch| ch.is_ascii_digit());
    let mixed_case = value.chars().any(|ch| ch.is_ascii_lowercase())
        && value.chars().skip(1).any(|ch| ch.is_ascii_uppercase());
    value.len() >= 20 || mixed_case || (digit && (letter || value.len() >= 6))
}

fn scheme_value_is_credential(value: &str) -> bool {
    let uppercase = value.chars().any(|ch| ch.is_ascii_uppercase());
    let lowercase = value.chars().any(|ch| ch.is_ascii_lowercase());
    let digit = value.chars().any(|ch| ch.is_ascii_digit());
    (uppercase && lowercase && digit)
        || (lowercase && digit && value.len() >= 8)
        || value.len() >= 20
}

fn line_end(input: &str, from: usize) -> usize {
    input[from..]
        .find(|ch| ch == '\r' || ch == '\n')
        .map(|offset| from + offset)
        .unwrap_or(input.len())
}

fn redaction_ranges(input: &str, policy: RedactionPolicy) -> Vec<RedactionRange> {
    let mut ranges = Vec::new();
    for pattern in credential_patterns() {
        for captures in pattern.regex.captures_iter(input) {
            let diagnostic = policy == RedactionPolicy::Diagnostic;
            match pattern.replacement {
                CredentialReplacement::WholeMatch => {
                    let whole = captures.get(0).expect("regex match");
                    ranges.push(RedactionRange {
                        start: whole.start(),
                        end: whole.end(),
                        prefix: String::new(),
                    });
                }
                CredentialReplacement::LabeledValue
                | CredentialReplacement::WhitespaceLabeledValue
                | CredentialReplacement::SchemeValue => {
                    let (Some(label), Some(separator), Some(value)) =
                        (captures.get(1), captures.get(2), captures.get(3))
                    else {
                        continue;
                    };
                    if !diagnostic
                        && matches!(
                            pattern.replacement,
                            CredentialReplacement::WhitespaceLabeledValue
                        )
                        && !whitespace_value_is_credential(value.as_str())
                    {
                        continue;
                    }
                    if !diagnostic
                        && matches!(pattern.replacement, CredentialReplacement::SchemeValue)
                        && !scheme_value_is_credential(value.as_str())
                    {
                        continue;
                    }
                    ranges.push(RedactionRange {
                        start: label.start(),
                        end: if diagnostic {
                            line_end(input, value.end())
                        } else {
                            value.end()
                        },
                        prefix: format!("{}{}", label.as_str(), separator.as_str()),
                    });
                }
                CredentialReplacement::Captured { bare_shape } => {
                    let Some(secret) = captures.get(1) else {
                        continue;
                    };
                    if bare_shape && !diagnostic && !bare_credential_shape(secret.as_str()) {
                        continue;
                    }
                    ranges.push(RedactionRange {
                        start: secret.start(),
                        end: secret.end(),
                        prefix: String::new(),
                    });
                }
                CredentialReplacement::DiagnosticLine => {
                    if diagnostic {
                        let whole = captures.get(0).expect("regex match");
                        let start = captures
                            .get(1)
                            .map(|label| label.start())
                            .unwrap_or(whole.start());
                        ranges.push(RedactionRange {
                            start,
                            end: whole.end(),
                            prefix: String::new(),
                        });
                    }
                }
            }
        }
    }
    ranges.sort_by_key(|range| (range.start, std::cmp::Reverse(range.end)));
    ranges
}

fn redact_credentials_with_policy(input: &str, policy: RedactionPolicy) -> String {
    let ranges = redaction_ranges(input, policy);
    let keep_labels = policy == RedactionPolicy::UserVisible;
    if ranges.is_empty() {
        return input.to_owned();
    }
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0;
    let mut previous: Option<(usize, usize)> = None;
    for range in ranges {
        if range.start < cursor || previous == Some((range.start, range.end)) {
            continue;
        }
        result.push_str(&input[cursor..range.start]);
        if keep_labels {
            result.push_str(&range.prefix);
        }
        result.push_str("[redacted]");
        cursor = range.end;
        previous = Some((range.start, range.end));
    }
    result.push_str(&input[cursor..]);
    result
}

/// Remove credential material while preserving the surrounding explanation.
/// This is the only credential recognizer; diagnostics add their own path and
/// truncation policy on top instead of recognizing secrets again.
pub fn redact_credentials(input: &str) -> String {
    redact_credentials_with_policy(input, RedactionPolicy::UserVisible)
}

/// Diagnostics drop credential labels as well as their values and continue to
/// the end of the credential line. This stricter rendering uses the same
/// recognizer rather than a second credential scanner.
pub fn redact_credentials_for_diagnostic(input: &str) -> String {
    redact_credentials_with_policy(input, RedactionPolicy::Diagnostic)
}

/// Failure explanations may quote a gateway response. Credentials that arrived
/// in that response are upstream data too, so remove them before the text is
/// stored in a transcript or notice.
pub fn sanitize_upstream_failure_text(text: &str) -> String {
    redact_credentials(text)
}

/// External error explanations may echo user input or identify an account.
/// Accept only the explanation field at the caller; discard embedded payloads.
pub fn sanitize_upstream_explanation(text: &str) -> String {
    static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)[a-z0-9.!#$%&'*+/=?^_`{|}~-]+@[a-z0-9.-]+\.[a-z]{2,}").unwrap()
    });
    static BODY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b(?:request body|request payload|prompt|messages|input|payload)\s*[:=]\s*(?:\{|\[|```|"[^"\n]{80,})|\{\s*"(?:messages|input|prompt)"\s*:|\[\s*\{\s*"role"\s*:"#).unwrap()
    });
    let text = BODY.find(text).map_or(text, |found| &text[..found.start()]);
    let clean = redact_credentials_for_diagnostic(text);
    let clean = EMAIL.replace_all(&clean, "[redacted]");
    let text: String = clean
        .chars()
        .filter(|ch| !ch.is_control() || ch.is_whitespace())
        .take(600)
        .collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn http_status_in_text(text: &str) -> Option<u64> {
    static STATUS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(?:\bhttp(?:/[0-9.]+)?[\s:=]+(?:status[\s:=]+)?|\bstatus[\s:=]+|状态[\s:=：]*)([0-9]{3})(?:[^0-9]|$)",
        )
        .unwrap()
    });
    STATUS
        .captures_iter(text)
        .filter_map(|capture| capture[1].parse().ok())
        .find(|status| http_status_failure_kind(*status).is_some())
}

/// Structured provider statuses win over explanatory text. Only statuses with
/// a distinct product meaning classify a failure; the rest remain `Other`.
pub fn http_status_failure_kind(status: u64) -> Option<RuntimeFailureKind> {
    match status {
        401 | 403 => Some(RuntimeFailureKind::Unauthorized),
        404 => Some(RuntimeFailureKind::ModelUnavailable),
        429 => Some(RuntimeFailureKind::RateLimited),
        529 => Some(RuntimeFailureKind::ServerOverloaded),
        _ => None,
    }
}

fn ascii_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    for part in text.split(|ch: char| !ch.is_ascii_alphanumeric()) {
        let mut start = 0;
        let mut previous_lower_or_digit = false;
        for (index, ch) in part.char_indices() {
            let boundary = ch.is_ascii_uppercase() && previous_lower_or_digit;
            if boundary {
                words.push(part[start..index].to_ascii_lowercase());
                start = index;
            }
            previous_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        }
        if start < part.len() {
            words.push(part[start..].to_ascii_lowercase());
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

fn contains_phrase(words: &[String], phrase: &[&str]) -> bool {
    words
        .windows(phrase.len())
        .any(|window| window.iter().map(String::as_str).eq(phrase.iter().copied()))
}

/// Classify only explicit upstream wording. Unknown causes stay `Other`; the
/// detail text remains the source of truth instead of inventing a reason.
pub fn classify_upstream_failure_text(text: &str) -> RuntimeFailureKind {
    let words = ascii_words(text);
    let has = |phrase: &[&str]| contains_phrase(&words, phrase);
    if has(&["server", "overloaded"]) || has(&["overloaded"]) {
        return RuntimeFailureKind::ServerOverloaded;
    }
    if has(&["usage", "limit", "exceeded"])
        || has(&["usage", "limit", "reached"])
        || has(&["usage", "limit", "is", "reached"])
        || has(&["quota", "exceeded"])
        || has(&["quota", "exhausted"])
        || has(&["quota", "has", "been", "exhausted"])
        || has(&["insufficient", "quota"])
        || has(&["exceeded", "your", "current", "quota"])
        || has(&["daily", "quota"])
    {
        return RuntimeFailureKind::QuotaExceeded;
    }
    if has(&["rate", "limit", "exceeded"])
        || has(&["rate", "limited"])
        || has(&["rate", "limit"])
        || has(&["too", "many", "requests"])
        || http_status_in_text(text) == Some(429)
    {
        return RuntimeFailureKind::RateLimited;
    }
    if has(&["authentication", "failed"])
        || has(&["unauthorized"])
        || has(&["invalid", "credentials"])
        || matches!(http_status_in_text(text), Some(401 | 403))
    {
        return RuntimeFailureKind::Unauthorized;
    }
    if has(&["model", "not", "found"])
        || has(&["no", "such", "model"])
        || has(&["model", "unavailable"])
        || (http_status_in_text(text) == Some(404) && has(&["model"]))
    {
        return RuntimeFailureKind::ModelUnavailable;
    }
    if has(&["context", "window", "exceeded"])
        || has(&["context", "length", "exceeded"])
        || has(&["input", "too", "large"])
    {
        return RuntimeFailureKind::InputTooLarge;
    }
    RuntimeFailureKind::Other
}

/// Codex reports a structured cause in `codexErrorInfo`; keep all readers on
/// this one interpretation instead of rechecking strings downstream.
pub fn codex_failure_kind(error: &Value) -> RuntimeFailureKind {
    let info = &error["codexErrorInfo"];
    if info == "serverOverloaded" {
        return RuntimeFailureKind::ServerOverloaded;
    }
    if info == "rateLimitExceeded" || codex_http_status_is(info, 429) {
        return RuntimeFailureKind::RateLimited;
    }
    if info == "usageLimitExceeded" {
        return RuntimeFailureKind::QuotaExceeded;
    }
    if info == "unauthorized" || codex_http_status_is(info, 401) {
        return RuntimeFailureKind::Unauthorized;
    }
    if info == "modelNotFound" || codex_http_status_is(info, 404) {
        return RuntimeFailureKind::ModelUnavailable;
    }
    if info == "contextWindowExceeded" {
        return RuntimeFailureKind::InputTooLarge;
    }
    classify_upstream_failure_text(&error.to_string())
}

const HTTP_VARIANTS: [&str; 4] = [
    "httpConnectionFailed",
    "responseStreamConnectionFailed",
    "responseStreamDisconnected",
    "responseTooManyFailedAttempts",
];

fn codex_http_status_is(info: &Value, status: u64) -> bool {
    HTTP_VARIANTS
        .iter()
        .any(|variant| info[variant]["httpStatusCode"] == status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upstream_text_is_classified_only_from_explicit_causes() {
        assert_eq!(
            classify_upstream_failure_text("authentication_failed"),
            RuntimeFailureKind::Unauthorized
        );
        assert_eq!(
            classify_upstream_failure_text("daily quota exhausted"),
            RuntimeFailureKind::QuotaExceeded
        );
        assert_eq!(
            classify_upstream_failure_text("Provider rate limit reached"),
            RuntimeFailureKind::RateLimited
        );
        assert_eq!(
            classify_upstream_failure_text("rateLimitExceeded"),
            RuntimeFailureKind::RateLimited
        );
        assert_eq!(
            classify_upstream_failure_text("generateLimitReached"),
            RuntimeFailureKind::Other
        );
        assert_eq!(
            classify_upstream_failure_text("gateway rejected the request"),
            RuntimeFailureKind::Other
        );
        assert_eq!(
            classify_upstream_failure_text("generate limit reached"),
            RuntimeFailureKind::Other
        );
        assert_eq!(
            classify_upstream_failure_text("每日额度已用完"),
            RuntimeFailureKind::Other
        );
        assert_eq!(
            sanitize_upstream_failure_text("每日额度已用完"),
            "每日额度已用完"
        );
    }

    #[test]
    fn upstream_explanation_preserves_validation_and_removes_echoed_json() {
        for (input, expected) in [
            (
                "Invalid input: tools.3.name is too long",
                "Invalid input: tools.3.name is too long",
            ),
            (
                "messages: at least one message is required",
                "messages: at least one message is required",
            ),
            (
                "messages.3.content: Input should be a valid list",
                "messages.3.content: Input should be a valid list",
            ),
            (
                r#"Tool schema invalid. input: {"messages":[{"content":"private-canary"}]}"#,
                "Tool schema invalid.",
            ),
        ] {
            assert_eq!(sanitize_upstream_explanation(input), expected);
        }
    }

    #[test]
    fn upstream_explanation_redacts_echoed_body_and_limits_visible_text() {
        let text = "Quota exhausted. Account test@example.invalid. Bearer sk-syntheticsecret123\nRequest body: {\"messages\":[{\"content\":\"private request canary\"}]}";
        let clean = sanitize_upstream_explanation(text);
        assert!(clean.contains("Quota exhausted"));
        assert!(!clean.contains("test@example.invalid"));
        assert!(!clean.contains("sk-syntheticsecret123"));
        assert!(!clean.contains("private request canary"));
        let long = sanitize_upstream_explanation(&"额度已经用完。".repeat(1000));
        assert_eq!(long.chars().count(), 600);
    }

    #[test]
    fn bare_credentials_are_redacted_without_erasing_the_reason() {
        let cases = [
            ("invalid key sk-ant-secret-123", "invalid key [redacted]"),
            ("API key expired", "API key expired"),
            ("token limit exceeded", "token limit exceeded"),
            ("每日额度已用完", "每日额度已用完"),
            (
                "Authorization: Bearer header-secret api_key=key-secret",
                "Authorization: Bearer [redacted] api_key=[redacted]",
            ),
            (
                r#"upstream said {"apiKey":"json-secret"}"#,
                r#"upstream said {"apiKey":"[redacted]"}"#,
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(sanitize_upstream_failure_text(input), expected);
        }
    }

    #[test]
    fn user_visible_redaction_preserves_identifiers_paths_and_reason_words() {
        let failures = [
            (
                "model claude-sonnet-4-5-20250929 not found",
                "model claude-sonnet-4-5-20250929 not found",
            ),
            (
                "write failed: disk-full / task-queue is full",
                "write failed: disk-full / task-queue is full",
            ),
            (
                "region asia-northeast1 unavailable",
                "region asia-northeast1 unavailable",
            ),
            (
                "no such file /Users/me/projects/velune/config.toml",
                "no such file /Users/me/projects/velune/config.toml",
            ),
            (
                "basic plan does not include this model",
                "basic plan does not include this model",
            ),
            (
                "model DeepSeek-R1-Distill-Qwen-32B is unavailable",
                "model DeepSeek-R1-Distill-Qwen-32B is unavailable",
            ),
            (
                "GET https://gateway.example/v1/models/claude-sonnet-4-5-20250929 failed",
                "GET https://gateway.example/v1/models/claude-sonnet-4-5-20250929 failed",
            ),
            ("password is hunter2", "password is [redacted]"),
            (
                "password hunter2 then more",
                "password [redacted] then more",
            ),
            ("token abc123", "token [redacted]"),
            ("token abCd then more", "token [redacted] then more"),
            (
                "Your authentication token has been invalidated. Please try signing in again.",
                "Your authentication token has been invalidated. Please try signing in again.",
            ),
            ("API key not found", "API key not found"),
            ("The API key is invalid.", "The API key is invalid."),
            ("token is expired", "token is expired"),
            ("token usage is too high", "token usage is too high"),
            ("API key: hunter2", "API key: [redacted]"),
            ("token limit exceeded", "token limit exceeded"),
            ("token expired", "token expired"),
            ("password expired", "password expired"),
            ("Cookie: a=1; session=hunter2secret", "Cookie: [redacted]"),
            (
                "诊断Cookie: a=1; session=hunter2secret",
                "诊断Cookie: [redacted]",
            ),
        ]
        .iter()
        .filter_map(|(input, expected)| {
            let actual = sanitize_upstream_failure_text(input);
            (actual != *expected).then(|| format!("{input:?}: got {actual:?}, want {expected:?}"))
        })
        .collect::<Vec<_>>();
        assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    }

    #[test]
    fn unlabelled_long_values_require_a_credential_shape() {
        for secret in [
            "5cdWs0/9kHVq4I+Bz2OeCanary987",
            "x7Qz9Lm2Vp4Rt8Yw6Ns3Kj5H",
            "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4",
            "hunter2hunter2hunter2hunter2",
        ] {
            assert_eq!(
                sanitize_upstream_failure_text(&format!("invalid key {secret}")),
                "invalid key [redacted]",
                "{secret}"
            );
        }
        for text in [
            "model claude-sonnet-4-5-20250929 not found",
            "model DeepSeek-R1-Distill-Qwen-32B is unavailable",
            "write failed: disk-full / task-queue is full",
            "region asia-northeast1 unavailable",
            "no such file /Users/me/projects/velune/config.toml",
            "basic plan does not include this model",
        ] {
            assert!(
                !sanitize_upstream_failure_text(text).contains("[redacted]"),
                "{text}"
            );
        }
    }

    #[test]
    fn credential_recognition_covers_prefixed_jwt_and_unlabelled_values() {
        for secret in [
            "glpat-Canary987",
            "ghp_Canary987",
            "github_pat_Canary987",
            "AKIACanary987",
            "eyJabc.eyJxyz.signature",
            "5cdWs0/9kHVq4I+Bz2OeCanary987",
        ] {
            let clean = sanitize_upstream_failure_text(&format!("invalid key {secret}"));
            assert_eq!(clean, "invalid key [redacted]", "{secret}");
        }
    }

    #[test]
    fn status_text_requires_http_context_and_complete_digits() {
        assert_eq!(
            classify_upstream_failure_text("HTTP status 429"),
            RuntimeFailureKind::RateLimited
        );
        assert_eq!(
            classify_upstream_failure_text("HTTP 401"),
            RuntimeFailureKind::Unauthorized
        );
        assert_eq!(
            classify_upstream_failure_text("HTTP/1.1 429"),
            RuntimeFailureKind::RateLimited
        );
        assert_eq!(
            classify_upstream_failure_text("HTTP/2 401"),
            RuntimeFailureKind::Unauthorized
        );
        assert_eq!(
            classify_upstream_failure_text("HTTP 500 upstream; status 429"),
            RuntimeFailureKind::RateLimited
        );
        for text in [
            "request 84291 rejected",
            "after 14012ms",
            "status 14290",
            "request 84291 with HTTP status 500",
        ] {
            assert_eq!(
                classify_upstream_failure_text(text),
                RuntimeFailureKind::Other,
                "{text}"
            );
        }
    }

    #[test]
    fn codex_structured_causes_stay_distinct() {
        assert_eq!(
            codex_failure_kind(&json!({"codexErrorInfo":"usageLimitExceeded"})),
            RuntimeFailureKind::QuotaExceeded
        );
        assert_eq!(
            codex_failure_kind(
                &json!({"codexErrorInfo":{"httpConnectionFailed":{"httpStatusCode":401}}})
            ),
            RuntimeFailureKind::Unauthorized
        );
    }
}
