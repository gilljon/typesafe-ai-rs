# TypeSafe Rust SDK

[![crates.io](https://img.shields.io/crates/v/typesafe-ai-rs.svg)](https://crates.io/crates/typesafe-ai-rs)
[![docs.rs](https://docs.rs/typesafe-ai-rs/badge.svg)](https://docs.rs/typesafe-ai-rs)
[![CI](https://github.com/gilljon/typesafe-ai-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/gilljon/typesafe-ai-rs/actions/workflows/ci.yml)

An independent Rust client for the [TypeSafe AI System One API](https://docs.typesafe.ai/), maintained at [gilljon/typesafe-ai-rs](https://github.com/gilljon/typesafe-ai-rs).

Async and blocking clients, typed Noul/Choice/Score/Box questions and answers, image assets, model discovery, request compression, configurable retries, cancellation, and complete HTTP response metadata. The implementation tracks the official [Python SDK](https://github.com/typesafe-ai/typesafe-sdk-python) at version **0.7.6**; the [JavaScript SDK](https://github.com/typesafe-ai/typesafe-sdk-js) was last compared at 0.6.0. See [the parity notes](https://github.com/gilljon/typesafe-ai-rs/blob/main/docs/PARITY.md) for exact source revisions and deliberate Rust differences.

[Quick start](#quick-start) · [API reference](https://docs.rs/typesafe-ai-rs) · [Examples](https://github.com/gilljon/typesafe-ai-rs/tree/main/examples) · [Contributing](https://github.com/gilljon/typesafe-ai-rs/blob/main/CONTRIBUTING.md) · [Security](https://github.com/gilljon/typesafe-ai-rs/blob/main/SECURITY.md)

## Install

```sh
cargo add typesafe-ai-rs
cargo add tokio --features macros,rt-multi-thread
cargo add serde_json
```

The package is named `typesafe-ai-rs`, imported as `typesafe_ai_rs`.

Alternatively, install directly from the GitHub release:

```sh
cargo add typesafe-ai-rs --git https://github.com/gilljon/typesafe-ai-rs --tag v0.2.0
```

Rust 1.88 or newer is required.

| Cargo feature | Default | Effect |
| --- | --- | --- |
| `rustls-tls` | Yes | TLS through Rustls. |
| `zstd` | Yes | Compress large request bodies with zstd. |
| `native-tls` | No | TLS through the platform's native library. |
| `blocking` | No | The synchronous client. |
| `http2` | No | Negotiate HTTP/2 with servers that support it. |

To use native TLS, disable default features and enable `native-tls`, adding `zstd` to keep compression.

## Quick start

Set `TYPESAFE_API_KEY` to an API key from the [TypeSafe console](https://console.typesafe.ai/).

`Noul` returns the probability of yes, `Choice` selects a named label, and `Score` evaluates an ordered rubric.

```rust,no_run
use serde_json::json;
use typesafe_ai_rs::{Choice, Client, Noul, Question, Score, SystemOneRequest};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::new()?;
    let response = client
        .system_one(SystemOneRequest::new(
            json!({"document": "I was charged twice. Please fix this ASAP."}),
            [
                (
                    "billing",
                    Question::from(Noul::new("Is this about billing?")),
                ),
                (
                    "tone",
                    Choice::new([
                        ("calm", json!(null)),
                        ("frustrated", json!(null)),
                        ("angry", json!(null)),
                    ])
                    .instructions("What is the customer's tone?")
                    .into(),
                ),
                (
                    "urgency",
                    Score::new(["can wait", "this week", "today"])
                        .instructions("How urgent is this?")
                        .into(),
                ),
            ],
        ))
        .await?;

    println!("billing: {}", response.nouls()["billing"].noul);
    println!("tone: {}", response.choices()["tone"].choice);
    println!("urgency: {}", response.scores()["urgency"].score);
    println!("request ID: {:?}", response.request_id());
    Ok(())
}
```

Questions accept JSON instructions and descriptions. Omitted instructions and explicit JSON `null` remain distinct. Score criteria are an ordered, nonempty sequence, sent as an array on the wire. Score answers expose integer keys for their probabilities and legend. A one-level score rubric follows Python's validation; JavaScript requires two levels.

Some requests are rejected before they are sent, as in Python: a JSON `null` state, an empty set of questions, empty choice or score criteria, and a noul with neither instructions nor a described outcome.

## Blocking client

```sh
cargo add typesafe-ai-rs --features blocking
```

```rust,ignore
use typesafe_ai_rs::{blocking::Client, Noul, SystemOneRequest};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let response = Client::new()?.system_one(SystemOneRequest::new(
        "I was charged twice.",
        [("billing", Noul::new("Is this about billing?"))],
    ))?;
    println!("{}", response.nouls()["billing"].noul);
    Ok(())
}
```

Use the blocking client outside async runtimes, or in `tokio::task::spawn_blocking`. Clones share connection pools; dropping the last client releases its resources. `AsyncTypeSafeClient` and, with the feature enabled, `TypeSafeClient` are aliases matching Python's naming.

## Configuration and per-call options

Explicit configuration takes precedence over environment variables. Empty environment values are ignored. API keys have surrounding whitespace removed, such as the newline of a key file; keys that are empty or contain whitespace, control, or non-ASCII characters are rejected when the client is built.

| Environment variable | Default |
| --- | --- |
| `TYPESAFE_API_KEY` | Required |
| `TYPESAFE_BASE_URL` | `https://api.typesafe.ai` |
| `TYPESAFE_DEFAULT_MODEL` | `jev-latest` |
| `TYPESAFE_LOG_LEVEL` | `warn` |

```rust,no_run
use std::time::Duration;
use typesafe_ai_rs::{Client, Noul, RequestOptions, RetryPolicy, SystemOneRequest};

#[tokio::main]
async fn main() -> Result<(), typesafe_ai_rs::Error> {
    let client = Client::builder()
        .model("jev-latest")
        .timeout(Duration::from_secs(10))
        .retry(RetryPolicy {
            max_retries: 3,
            ..Default::default()
        })
        .build()?;

    let response = client
        .system_one_with_options(
            SystemOneRequest::new(
                "A support ticket",
                [("billing", Noul::new("About billing?"))],
            ),
            RequestOptions {
                timeout: Some(Duration::from_secs(5)),
                retry: Some(RetryPolicy::no_retries()),
                ..Default::default()
            },
        )
        .await?;
    println!("billing: {}", response.nouls()["billing"].noul);
    Ok(())
}
```

`default_headers` and per-call `headers` use `HeaderMap`. Per-call headers override defaults case-insensitively, except protected authentication and SDK protocol headers. A custom `reqwest::Client` (or `reqwest::blocking::Client`) can be supplied through `.http_client(...)` for proxy, TLS, and pool configuration. SDK request timeouts still apply. The default HTTP client does not follow redirects; custom clients control their own redirect behavior.

The default policy makes up to two retries for HTTP 408, 429, 5xx, connection errors, and timeouts. Exponential backoff starts at 500ms, caps at 5s, and subtracts up to 25% jitter. Server retry headers accept milliseconds, seconds, and HTTP dates. A 30s retry budget follows Python; the 60s retry-header cap follows JavaScript. The budget prevents scheduling another retry but does not interrupt an already-running attempt. Set `timeout: None` in `RetryPolicy` for JavaScript's unlimited total budget, or `max_retry_after: None` for Python's uncapped server delays. A per-call retry policy replaces the client's policy. Use struct update syntax to inherit selected settings. Custom HTTP statuses and an additional retry predicate are supported.

Request bodies of at least 1024 bytes are compressed with zstd when the `zstd` feature is enabled. Gateways and other API hosts may not accept compressed requests; build those clients with `.compression(Compression::None)`.

## Images and box questions

An `Image` is created from image file bytes, a file path, or base64 text. Each image has a unique reference, which is what it becomes when placed in `json!` content or formatted into text. The API replaces the reference with the image. A file is read once, by the first request that sends it.

A request only sends images it knows about. Attach an image to the request, and it is sent if its reference appears anywhere in the state, instructions, or criteria:

```rust,no_run
use serde_json::json;
use typesafe_ai_rs::{BoxQuestion, Client, HeaderMap, Image, Noul, SystemOneRequest};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The API currently requires image requests to opt in with this header.
    let mut headers = HeaderMap::new();
    headers.insert("typesafe-danger-zone-images", "true".parse()?);
    let client = Client::builder().default_headers(headers).build()?;

    let returned = Image::from_path("photos/returned.png");
    let response = client
        .system_one(
            SystemOneRequest::new(
                json!(["The customer returned this item:", returned]),
                [("damaged", Noul::new(format!("Is the item in {returned} damaged?")))],
            )
            .attach(&returned),
        )
        .await?;
    println!("damaged: {}", response.nouls()["damaged"].noul);

    // A box question locates what its instructions describe in the image.
    let response = client
        .system_one(
            SystemOneRequest::new(&returned, [("scratch", BoxQuestion::new("The scratch"))])
                .model("jev-preview")
                .attach(&returned),
        )
        .await?;
    if let Some(scratch) = response.boxes().get("scratch") {
        println!("{:?}, confidence {:?}", scratch.coordinates, scratch.confidence);
    }
    Ok(())
}
```

Box coordinates are fractions of the image's height and width, from zero to one. `BoxQuestion` is `Box` in the Python SDK, and `BoxAnswer::coordinates` is its `box` field; the Rust names avoid `std::boxed::Box` and the reserved word.

Alternatively, choose your own placeholder with `.asset("<photo>", &image)` and write `<photo>` in the content. A named image is always sent. To attach images to every call on a client for a while, hold the guard returned by `client.attach_assets([&image])`; this corresponds to Python's `with client.attach_assets(...)` block. A reference to an image that is neither named nor attached is sent as plain text, without the image.

Requests with images are sent as `multipart/form-data`, with each image's bytes in its own part. PNG and JPEG are labeled from their file signatures and other formats are sent as binary data, leaving format support to the API. The official documentation describes image support as opt-in at the time of writing, through the header shown above. To send an image held by an imaging library, encode it to PNG or JPEG bytes first; there is no counterpart to Python's `Image.from_pil`.

## Typed responses

`answers_as` deserializes the answers into your own type, with a field per question name, while the response keeps its model, usage, and HTTP metadata:

```rust,no_run
use serde::Deserialize;
use serde_json::Value;
use typesafe_ai_rs::{Choice, ChoiceAnswer, Client, Noul, NoulAnswer, Question, SystemOneRequest};

#[derive(Deserialize)]
struct Triage {
    billing: NoulAnswer,
    tone: ChoiceAnswer,
}

#[tokio::main]
async fn main() -> Result<(), typesafe_ai_rs::Error> {
    let response = Client::new()?
        .system_one(SystemOneRequest::new(
            "I was charged twice.",
            [
                ("billing", Question::from(Noul::new("Is this about billing?"))),
                ("tone", Choice::new([("calm", Value::Null), ("angry", Value::Null)]).into()),
            ],
        ))
        .await?;
    let triage: Triage = response.answers_as()?;
    println!("{} {}", triage.billing.noul, triage.tone.choice);
    println!("request ID: {:?}", response.request_id());
    Ok(())
}
```

This requires `serde` with its `derive` feature. A response that does not match is an `Error::ResponseValidation` whose `field_path` locates the invalid field. To deserialize the whole response body as your own type instead, skipping the SDK's response type, use `client.system_one_as::<T>(request)`. Together these correspond to Python's `response_model`.

## Models and metadata

```rust,no_run
use typesafe_ai_rs::Client;

#[tokio::main]
async fn main() -> Result<(), typesafe_ai_rs::Error> {
    let response = Client::new()?.models().list().await?;
    for model in &response.models {
        println!("{}: {}", model.name, model.description);
    }
    println!("request ID: {:?}", response.request_id());
    println!("HTTP status: {}", response.raw_http_response.status);
    Ok(())
}
```

Responses retain status, headers, and body bytes in `raw_http_response`; `.json()` and `.text()` inspect the full body. Required response fields are validated, unknown fields are ignored, and unknown answer kinds are skipped from typed answers while remaining available in the raw body.

## Errors and cancellation

Errors distinguish invalid configuration/requests, transport failures, timeout, cancellation, server errors, and malformed successful responses. API errors expose an `ApiErrorKind`, status, request ID, headers, body, and extracted server message. `Display` and `Debug` omit response bodies and secret headers; call `.message()` explicitly for server details.

```rust,no_run
use typesafe_ai_rs::{ApiErrorKind, Client, Error};

#[tokio::main]
async fn main() -> Result<(), Error> {
    match Client::new()?.models().list().await {
        Ok(response) => println!("{} models", response.models.len()),
        Err(Error::Api(error)) if error.kind() == ApiErrorKind::RateLimit => {
            eprintln!(
                "retry after {:?}; request {:?}",
                error.retry_after(),
                error.request_id(),
            );
        }
        Err(error) => return Err(error),
    }
    Ok(())
}
```

Pass a cloned `CancellationToken` in `RequestOptions::cancellation_token` and call `token.cancel()` from another task to cancel an async request or retry wait. Dropping an in-progress request future also cancels it. Cancellation is never retried. Blocking requests use timeouts and reject cancellation tokens.

## Forward compatibility and logging

Use `Question::Raw(json!(...))` for future question types/fields, and `.extra_body([("beam_width", json!(4))])` on a request for additional top-level fields. Extra body fields merge last and can override `state`, `model`, `questions`, or `assets`, matching Python. When `assets` is overridden, the request's images are neither read nor uploaded.

The SDK uses the `log` facade with target `typesafe_ai_rs`; install an application logger such as `env_logger` to receive output. `TYPESAFE_LOG_LEVEL` or `.log_level(...)` filters transport messages. `info` emits request summaries; `debug` adds bodies and redacted headers. Authorization, cookies, API keys, and headers containing `token` or `secret` are redacted. Bodies can contain application data and are deliberately not redacted at debug level. Each message shows at most the first 4096 bytes of a body, and shows a request body as it was before compression.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo test --no-default-features
cargo doc --all-features --no-deps
cargo package
```

Tests use local HTTP servers and need no TypeSafe API key. To run the examples from a checkout, set `TYPESAFE_API_KEY` and use:

```sh
cargo run --example async
cargo run --example models
cargo run --example blocking --features blocking
cargo run --example images -- path/to/photo.png
```

Live examples may consume API credits. See [contributing](https://github.com/gilljon/typesafe-ai-rs/blob/main/CONTRIBUTING.md) for bug reports and pull requests, [security](https://github.com/gilljon/typesafe-ai-rs/blob/main/SECURITY.md) for private vulnerability reports, and [release instructions](https://github.com/gilljon/typesafe-ai-rs/blob/main/docs/RELEASING.md) for registry publication.

MIT licensed. This project is independently maintained and is not an official TypeSafe SDK.
