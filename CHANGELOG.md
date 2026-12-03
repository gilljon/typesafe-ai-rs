# Changelog

## v0.2.0

Brings the client up to the official Python SDK 0.7.6. See the
[parity notes](docs/PARITY.md) for what was compared and what differs in Rust.

### Breaking changes

- A JSON null `state` is rejected before the request is sent. `extra_body` can still
  replace the state.
- A noul question needs instructions or at least one described outcome, raw noul
  criteria must be an object, and choice criteria must not be empty. In particular,
  `Noul::default()` on its own is no longer a valid question.
- API keys have surrounding whitespace removed. Keys containing whitespace, control
  characters, or non-ASCII characters are rejected when the client is built.
- Large request bodies are compressed with zstd by default. Use
  `.compression(Compression::None)` for API hosts that do not accept compressed requests,
  or disable the new default `zstd` Cargo feature.
- `Question` and `Answer` have a new `Box` variant, and `SystemOneRequest` has private
  fields, so it is built with `SystemOneRequest::new` rather than a struct literal.
- reqwest is upgraded to 0.13, which changes the type accepted by `.http_client(...)`.

### Features

- `BoxQuestion` questions and `BoxAnswer` answers, with `SystemOneResponse::boxes()`.
- `Image` assets from bytes, file paths, and base64 text, uploaded as
  `multipart/form-data`. Name an image with `SystemOneRequest::asset`, or attach it by
  reference with `SystemOneRequest::attach` or `Client::attach_assets`.
- Request compression with zstd for bodies of at least 1024 bytes, through the `zstd`
  Cargo feature (enabled by default) and the `Compression` client option.
- Typed responses: `SystemOneResponse::answers_as` deserializes the answers into your
  own type, and `Client::system_one_as` deserializes the whole response.
- An `http2` Cargo feature that enables HTTP/2.

### Fixes

- Debug logging shows at most 4096 bytes of each request and response body.

## v0.1.0

- Initial independent Rust SDK targeting the official Python and JavaScript 0.6.0 clients.
- Async and optional blocking System One and model discovery APIs.
- Typed Noul, Choice, and Score questions and responses, raw JSON extensions, and complete HTTP response metadata.
- Configurable retries and timeouts, async cancellation, typed errors, and redacted logging.
