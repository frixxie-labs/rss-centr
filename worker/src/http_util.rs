use reqwest::{RequestBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;
use thiserror::Error;

/// Longest part of an error response body kept in error messages.
const MAX_ERROR_BODY_CHARS: usize = 500;

/// A failed request to the backend or another HTTP service.
#[derive(Debug, Error)]
pub(crate) enum HttpError {
    #[error("failed to {action}: {source}")]
    Send {
        action: String,
        source: reqwest::Error,
    },
    #[error("{action} failed with status {status}: {body}")]
    Status {
        action: String,
        status: StatusCode,
        body: String,
    },
    #[error("failed to decode response to {action}: {source}")]
    Decode {
        action: String,
        source: reqwest::Error,
    },
}

/// Sends `request`, turning transport failures and non-2xx responses into
/// errors. Error responses include (a prefix of) the response body.
pub(crate) async fn send(request: RequestBuilder, action: &str) -> Result<Response, HttpError> {
    let response = request.send().await.map_err(|source| HttpError::Send {
        action: action.to_string(),
        source,
    })?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.text().await.unwrap_or_default();
    Err(HttpError::Status {
        action: action.to_string(),
        status,
        body: truncate_chars(&body, MAX_ERROR_BODY_CHARS).to_string(),
    })
}

/// Like [`send`], then decodes the JSON response body.
pub(crate) async fn send_json<T: DeserializeOwned>(
    request: RequestBuilder,
    action: &str,
) -> Result<T, HttpError> {
    send(request, action)
        .await?
        .json()
        .await
        .map_err(|source| HttpError::Decode {
            action: action.to_string(),
            source,
        })
}

pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> &str {
    text.char_indices()
        .nth(max_chars)
        .map_or(text, |(index, _)| &text[..index])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_truncate_chars_respects_char_boundaries() {
        assert_eq!(truncate_chars("blåbær", 3), "blå");
        assert_eq!(truncate_chars("kort", 10), "kort");
        assert_eq!(truncate_chars("", 0), "");
    }
}
