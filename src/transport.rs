use crate::{
    config::{validate_timeout, Config},
    ApiError, Compression, Error, HeaderMap, RawResponse, RequestOptions, RetryPolicy, VERSION,
};
use bytes::Bytes;
use reqwest::{header, Method};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fmt,
    time::{Duration, Instant},
};

// Bodies below this size fit in a single TCP segment, so compressing them
// saves no round trips and only costs CPU.
const MIN_COMPRESSED_BODY_LENGTH: usize = 1024;
// Large bodies, such as ones with image assets, are truncated so that each
// attempt logs a bounded line.
const MAX_LOGGED_BODY_LENGTH: usize = 4096;

/// A request body and the content type describing it.
pub(crate) struct Payload {
    pub content_type: header::HeaderValue,
    pub body: Vec<u8>,
}

impl Payload {
    pub fn json(body: Vec<u8>) -> Self {
        Self {
            content_type: header::HeaderValue::from_static("application/json"),
            body,
        }
    }
}

pub(crate) struct Prepared {
    pub method: Method,
    pub url: String,
    pub headers: HeaderMap,
    /// The body as sent: compressed once, then shared by every attempt.
    pub body: Option<Bytes>,
    /// The body before compression, which is what debug logging shows.
    logged_body: Option<Bytes>,
    pub timeout: Duration,
    pub retry: RetryPolicy,
}

#[cfg(feature = "zstd")]
fn compress(body: &[u8]) -> Result<Vec<u8>, Error> {
    zstd::bulk::compress(body, zstd::DEFAULT_COMPRESSION_LEVEL).map_err(|error| {
        Error::InvalidRequest(format!("Cannot compress the request body: {error}"))
    })
}

// Configuration resolution rejects zstd without the feature, so this is not reached.
#[cfg(not(feature = "zstd"))]
fn compress(_body: &[u8]) -> Result<Vec<u8>, Error> {
    Err(Error::Configuration(
        "zstd compression requires the `zstd` Cargo feature".into(),
    ))
}

pub(crate) fn prepare(
    config: &Config,
    method: Method,
    path: &str,
    payload: Option<Payload>,
    options: &RequestOptions,
) -> Result<Prepared, Error> {
    let timeout = options.timeout.unwrap_or(config.timeout);
    validate_timeout(timeout)?;
    let retry = options
        .retry
        .clone()
        .unwrap_or_else(|| config.retry.clone());
    retry.validate()?;
    let mut headers = config.headers.clone();
    headers.extend(options.headers.clone());
    headers.remove("x-typesafe-retry-count");
    headers.insert(header::AUTHORIZATION, config.authorization.clone());
    headers.insert(
        header::ACCEPT,
        header::HeaderValue::from_static("application/json"),
    );
    let identity = header::HeaderValue::from_str(&format!("typesafe-ai-rs/{VERSION}"))
        .expect("valid package version");
    headers.insert(header::USER_AGENT, identity.clone());
    headers.insert("x-typesafe-sdk", identity);
    headers.insert(
        "x-typesafe-runtime",
        header::HeaderValue::from_str(&format!(
            "rust ({}; {})",
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
        .expect("valid target identifiers"),
    );
    let (mut body, mut logged_body) = (None, None);
    if let Some(payload) = payload {
        headers.insert(header::CONTENT_TYPE, payload.content_type);
        let plain = Bytes::from(payload.body);
        let compressed = match config.compression {
            Compression::Zstd if plain.len() >= MIN_COMPRESSED_BODY_LENGTH => {
                headers.insert(
                    header::CONTENT_ENCODING,
                    header::HeaderValue::from_static("zstd"),
                );
                Some(Bytes::from(compress(&plain)?))
            }
            _ => None,
        };
        body = Some(compressed.unwrap_or_else(|| plain.clone()));
        logged_body = Some(plain);
    }
    Ok(Prepared {
        method,
        url: format!("{}{path}", config.base_url),
        headers,
        body,
        logged_body,
        timeout,
        retry,
    })
}

/// Encode a JSON request body.
pub(crate) fn encode_json(body: &Value) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(body)
        .map_err(|e| Error::InvalidRequest(format!("Cannot encode request as JSON: {e}")))
}

/// A body for debug logging, limited to its first `MAX_LOGGED_BODY_LENGTH` bytes.
struct LoggedBody<'a>(&'a [u8]);

impl fmt::Debug for LoggedBody<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shown = &self.0[..self.0.len().min(MAX_LOGGED_BODY_LENGTH)];
        write!(f, "{:?}", String::from_utf8_lossy(shown))?;
        if shown.len() < self.0.len() {
            write!(f, " (+{} bytes)", self.0.len() - shown.len())?;
        }
        Ok(())
    }
}

impl Prepared {
    pub fn headers(&self, attempt: u32) -> HeaderMap {
        let mut headers = self.headers.clone();
        if attempt > 0 {
            headers.insert(
                "x-typesafe-retry-count",
                header::HeaderValue::from_str(&attempt.to_string()).expect("valid retry count"),
            );
        }
        headers
    }

    pub fn retry_delay(&self, error: &Error, attempt: u32, started: Instant) -> Option<Duration> {
        if attempt >= self.retry.max_retries || !self.retry.should_retry(error) {
            return None;
        }
        let headers = match error {
            Error::Api(error) => Some(&error.headers),
            Error::ResponseValidation { response, .. } => Some(&response.headers),
            _ => None,
        };
        let delay = self.retry.delay(attempt, headers);
        if self
            .retry
            .timeout
            .is_some_and(|budget| started.elapsed().saturating_add(delay) >= budget)
        {
            return None;
        }
        Some(delay)
    }

    pub fn map_error(&self, error: reqwest::Error) -> Error {
        // reqwest error URLs can contain details supplied by a custom HTTP client.
        let error = error.without_url();
        if error.is_timeout() {
            Error::Timeout {
                timeout: self.timeout,
                source: error,
            }
        } else {
            Error::Connection(error)
        }
    }

    pub fn finish<T>(
        &self,
        raw: RawResponse,
        decode: impl Fn(RawResponse) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if !raw.status.is_success() {
            let body = if raw.body.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&raw.body).unwrap_or_else(|_| {
                    Value::String(String::from_utf8_lossy(&raw.body).into_owned())
                })
            };
            return Err(Error::Api(Box::new(ApiError::new(
                raw.status,
                body,
                raw.headers,
                Some(format!("{} {}", self.method, self.url)),
            ))));
        }
        decode(raw)
    }

    pub fn log_request(&self, config: &Config, headers: &HeaderMap, attempt: u32) {
        if config.log_level >= log::LevelFilter::Debug
            && log::log_enabled!(target: "typesafe_ai_rs", log::Level::Debug)
        {
            log::debug!(target: "typesafe_ai_rs", "{} {} attempt={} headers={:?} body={:?}", self.method, self.url, u64::from(attempt) + 1, redact_headers(headers), self.logged_body.as_deref().map(LoggedBody));
        }
    }

    pub fn log_response(&self, config: &Config, raw: &RawResponse, started: Instant) {
        if config.log_level >= log::LevelFilter::Info {
            log::info!(target: "typesafe_ai_rs", "{} {} status={} elapsed_ms={} request_id={}", self.method, self.url, raw.status.as_u16(), started.elapsed().as_millis(), raw.request_id().unwrap_or("-"));
        }
        if config.log_level >= log::LevelFilter::Debug
            && log::log_enabled!(target: "typesafe_ai_rs", log::Level::Debug)
        {
            log::debug!(target: "typesafe_ai_rs", "response headers={:?} body={:?}", redact_headers(&raw.headers), LoggedBody(&raw.body));
        }
    }
}

fn redact_headers(headers: &HeaderMap) -> BTreeMap<&str, String> {
    headers
        .iter()
        .map(|(name, value)| {
            let key = name.as_str();
            let secret = value.is_sensitive()
                || matches!(
                    key,
                    "authorization"
                        | "proxy-authorization"
                        | "api-key"
                        | "x-api-key"
                        | "cookie"
                        | "set-cookie"
                )
                || key.contains("token")
                || key.contains("secret");
            (
                key,
                if secret {
                    "[REDACTED]".into()
                } else {
                    value.to_str().unwrap_or("[binary]").into()
                },
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn secrets_are_redacted_including_custom_headers() {
        let mut headers = HeaderMap::new();
        for name in [
            "authorization",
            "x-refresh-token",
            "app-secret",
            "api-key",
            "set-cookie",
        ] {
            headers.insert(name, header::HeaderValue::from_static("private"));
        }
        headers.insert("x-request-id", header::HeaderValue::from_static("visible"));
        let safe = redact_headers(&headers);
        assert_eq!(safe["x-request-id"], "visible");
        assert!(!format!("{safe:?}").contains("private"));
    }
}
