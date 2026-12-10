//! Why GitHub refused a write. Its 422 "Validation Failed" says why only in `errors` (seen live:
//! "Review Can not approve your own pull request"), so a refusal names those reasons.

use review_core::ProviderError;
use serde_json::Value;

/// `error` as a local message that starts with `what` and names GitHub's reasons, when it is a
/// 422 with any; else `error` unchanged.
pub(crate) fn with_reasons(error: ProviderError, what: &str) -> ProviderError {
    let ProviderError::Status { status: 422, body, .. } = &error else {
        return error;
    };
    let reasons = reasons(body);
    if reasons.is_empty() {
        return error;
    }
    ProviderError::Local(format!("{what}: {}.", reasons.join("; ")))
}

/// The `errors` of a GitHub error body: plain strings, or objects with a `message`, else with the
/// `field` and the `code` it failed with.
fn reasons(body: &str) -> Vec<String> {
    let Ok(parsed) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let errors = parsed.get("errors").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    errors.iter().filter_map(reason).collect()
}

fn reason(error: &Value) -> Option<String> {
    if let Some(text) = error.as_str() {
        return Some(text.trim_end_matches('.').to_owned());
    }
    let text = |key| error.get(key).and_then(Value::as_str);
    match (text("message"), text("field"), text("code")) {
        (Some(message), Some(field), _) if !message.contains(field) => {
            Some(format!("{field} {}", message.trim_end_matches('.')))
        }
        (Some(message), ..) => Some(message.trim_end_matches('.').to_owned()),
        (None, Some(field), Some(code)) => Some(format!("{field}: {code}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(body: &str) -> ProviderError {
        ProviderError::Status { status: 422, body: body.to_owned(), path: String::new() }
    }

    #[test]
    fn names_every_kind_of_reason() {
        let body = r#"{"message":"Validation Failed","errors":[
            "Review Can not approve your own pull request",
            {"resource":"PullRequestReviewComment","field":"pull_request_review_thread.line","code":"custom","message":"could not be resolved"},
            {"message":"pull_request_review_thread.start_line must be part of the same hunk as the line."},
            {"resource":"PullRequestReviewComment","field":"side","code":"invalid"}
        ]}"#;
        let ProviderError::Local(message) = with_reasons(refused(body), "Not taken") else {
            panic!("a local message");
        };
        assert_eq!(
            message,
            "Not taken: Review Can not approve your own pull request; \
             pull_request_review_thread.line could not be resolved; \
             pull_request_review_thread.start_line must be part of the same hunk as the line; \
             side: invalid."
        );
    }

    #[test]
    fn keeps_errors_without_reasons() {
        let error = with_reasons(refused(r#"{"message":"Validation Failed"}"#), "Not taken");
        assert_eq!(error.status(), Some(422));
        let error = with_reasons(
            ProviderError::Status { status: 404, body: "{}".to_owned(), path: String::new() },
            "Not taken",
        );
        assert_eq!(error.status(), Some(404));
    }
}
