//! Image assets, their references, and multipart request bodies.

use std::{
    collections::HashMap,
    fmt,
    hash::{BuildHasher, Hasher, RandomState},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
};

use base64::{engine::general_purpose::STANDARD, Engine};
use bytes::Bytes;
use reqwest::header::HeaderValue;
use serde::{Serialize, Serializer};
use serde_json::{json, Value};

use crate::{transport::Payload, Error};

// The API detects image formats itself. These signatures only label upload
// parts; an unrecognized image is still sent, as generic binary data.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG_SIGNATURE: &[u8] = b"\xff\xd8\xff";
const UNKNOWN_CONTENT_TYPE: &str = "application/octet-stream";

const REFERENCE_PREFIX: &[u8] = b"<image:";
const REFERENCE_DIGITS: usize = 32;
const REFERENCE_LENGTH: usize = REFERENCE_PREFIX.len() + REFERENCE_DIGITS + 1;

/// An image sent with a request, backed by image file bytes or a path to an image file.
///
/// Every image has a unique [reference](Image::reference), which is also what
/// `Display` and serialization produce. The API replaces the reference with the
/// image wherever it appears as, or inside, a string in the request's state,
/// instructions, or criteria.
///
/// An image is only sent by a request that knows about it: name it with
/// [`SystemOneRequest::asset`](crate::SystemOneRequest::asset), or attach it with
/// [`SystemOneRequest::attach`](crate::SystemOneRequest::attach) or
/// [`Client::attach_assets`](crate::Client::attach_assets). A reference to any
/// other image is sent as plain text, without the image.
///
/// Clones are the same asset: they share one reference and one copy of the data.
/// A path is read once, on first use, and reused by every later request.
///
/// ```
/// use serde_json::json;
/// use typesafe_ai_rs::{Image, Noul, SystemOneRequest};
///
/// let photo = Image::from_path("photos/product.png");
/// let request = SystemOneRequest::new(
///     json!(["Here is what came back:", photo]),
///     [("damaged", Noul::new(format!("Is the product in {photo} damaged?")))],
/// )
/// .attach(&photo);
/// ```
#[derive(Clone)]
pub struct Image(Arc<Inner>);

/// An asset referenced from request content. Images are the only kind currently supported.
pub type Asset = Image;

struct Inner {
    reference: String,
    source: Source,
    resolved: OnceLock<Resolved>,
}

enum Source {
    Bytes(Bytes),
    Path(PathBuf),
}

/// An image with its data read and its format identified.
#[derive(Clone, Debug)]
pub(crate) struct Resolved {
    pub content_type: &'static str,
    pub data: Bytes,
}

impl Image {
    /// Create an image from image file bytes, such as the contents of a PNG or JPEG file.
    pub fn from_bytes(data: impl Into<Bytes>) -> Self {
        Self::new(Source::Bytes(data.into()))
    }

    /// Create an image from a path to an image file.
    ///
    /// The file is read when the image is first sent, not when it is created.
    pub fn from_path(path: impl Into<PathBuf>) -> Self {
        Self::new(Source::Path(path.into()))
    }

    /// Create an image from base64-encoded image file bytes.
    ///
    /// ASCII whitespace, such as the line breaks of wrapped base64, is ignored.
    /// The text is decoded immediately, so invalid text fails before any request.
    pub fn from_base64(data: impl AsRef<[u8]>) -> Result<Self, Error> {
        let data = data.as_ref();
        let text: Vec<u8> = data
            .iter()
            .copied()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect();
        if text.is_empty() || !text.is_ascii() {
            return Err(Error::InvalidRequest(
                "Image data must contain non-empty ASCII base64 text.".into(),
            ));
        }
        STANDARD
            .decode(&text)
            .map(Self::from_bytes)
            .map_err(|_| Error::InvalidRequest("Image data must contain valid base64 text.".into()))
    }

    /// The unique reference to this image, for using it inside text.
    pub fn reference(&self) -> &str {
        &self.0.reference
    }

    fn new(source: Source) -> Self {
        Self(Arc::new(Inner {
            reference: format!("<image:{}>", random_hex()),
            source,
            resolved: OnceLock::new(),
        }))
    }

    /// Read and validate the image once, reading a path with blocking file I/O.
    #[cfg(any(feature = "blocking", test))]
    fn resolve_blocking(&self) -> Result<Resolved, String> {
        if let Some(resolved) = self.0.resolved.get() {
            return Ok(resolved.clone());
        }
        let data = match &self.0.source {
            Source::Bytes(data) => data.clone(),
            Source::Path(path) => std::fs::read(path)
                .map(Bytes::from)
                .map_err(|error| read_error(path, &error))?,
        };
        self.store(data)
    }

    /// Read and validate the image once, reading a path without blocking the runtime.
    async fn resolve(&self) -> Result<Resolved, String> {
        if let Some(resolved) = self.0.resolved.get() {
            return Ok(resolved.clone());
        }
        let data = match &self.0.source {
            Source::Bytes(data) => data.clone(),
            Source::Path(path) => tokio::fs::read(path)
                .await
                .map(Bytes::from)
                .map_err(|error| read_error(path, &error))?,
        };
        self.store(data)
    }

    // Only a successful read is kept, so a failure can be retried by a later request.
    fn store(&self, data: Bytes) -> Result<Resolved, String> {
        if data.is_empty() {
            return Err("Image data is empty.".into());
        }
        let content_type = if data.starts_with(PNG_SIGNATURE) {
            "image/png"
        } else if data.starts_with(JPEG_SIGNATURE) {
            "image/jpeg"
        } else {
            UNKNOWN_CONTENT_TYPE
        };
        Ok(self
            .0
            .resolved
            .get_or_init(|| Resolved { content_type, data })
            .clone())
    }
}

/// The image's reference, so that an image can be formatted into text.
impl fmt::Display for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reference())
    }
}

// Image contents are application data and are omitted, like request bodies elsewhere.
impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("Image");
        match &self.0.source {
            Source::Bytes(data) => debug.field("bytes", &data.len()),
            Source::Path(path) => debug.field("path", path),
        };
        debug.finish_non_exhaustive()
    }
}

/// Images compare by identity: equal contents do not make two images the same asset.
impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Image {}

/// An image serializes as its reference, so it can be placed in `json!` content.
impl Serialize for Image {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.reference())
    }
}

impl From<&Image> for Value {
    fn from(image: &Image) -> Self {
        Value::String(image.reference().to_owned())
    }
}

impl From<Image> for Value {
    fn from(image: Image) -> Self {
        Value::from(&image)
    }
}

/// 128 unpredictable bits as lowercase hex.
///
/// `RandomState` is keyed from operating-system randomness and every instance
/// uses a different key, which avoids a dependency for references and boundaries.
fn random_hex() -> String {
    let word = || RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", word(), word())
}

fn read_error(path: &Path, error: &std::io::Error) -> String {
    format!(
        "Image file {:?} could not be read: {error}.",
        path.display().to_string()
    )
}

fn is_reference(candidate: &[u8]) -> bool {
    candidate.len() == REFERENCE_LENGTH
        && candidate.starts_with(REFERENCE_PREFIX)
        && candidate.ends_with(b">")
        && candidate[REFERENCE_PREFIX.len()..REFERENCE_LENGTH - 1]
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Replace every string that is exactly a named image's reference with the
/// image's first alias, so that a named image placed directly in the content is
/// sent once, under its name. References inside longer text are left alone.
pub(crate) fn alias_references(value: &mut Value, named: &[(String, Image)]) {
    match value {
        Value::String(text) if is_reference(text.as_bytes()) => {
            if let Some((alias, _)) = named
                .iter()
                .find(|(_, image)| image.reference() == text.as_str())
            {
                text.clone_from(alias);
            }
        }
        Value::Array(items) => {
            for item in items {
                alias_references(item, named);
            }
        }
        Value::Object(fields) => {
            for (_, field) in fields.iter_mut() {
                alias_references(field, named);
            }
        }
        _ => {}
    }
}

/// The assets a request sends: the named ones, then every known image whose
/// reference appears in the encoded JSON `body`, in order of appearance.
///
/// References are JSON-safe ASCII, so one scan of the encoded body finds them
/// in every string. Text that merely looks like a reference is left alone.
pub(crate) fn pending<'a>(
    body: &[u8],
    named: &'a [(String, Image)],
    attached: impl IntoIterator<Item = &'a Image>,
) -> Vec<(String, Image)> {
    let known: HashMap<&str, &Image> = attached
        .into_iter()
        .chain(named.iter().map(|(_, image)| image))
        .map(|image| (image.reference(), image))
        .collect();
    let mut pending = named.to_vec();
    if known.is_empty() {
        return pending;
    }
    for candidate in body.windows(REFERENCE_LENGTH) {
        if !is_reference(candidate) {
            continue;
        }
        let reference = std::str::from_utf8(candidate).expect("references are ASCII");
        if let Some(image) = known.get(reference) {
            if !pending.iter().any(|(name, _)| name == reference) {
                pending.push((reference.to_owned(), (*image).clone()));
            }
        }
    }
    pending
}

fn part_name(index: usize) -> String {
    format!("asset-{index}")
}

/// The request's `assets` field. Each asset's part is named by its position, so
/// the body can name the part before the asset is read.
pub(crate) fn entries(pending: &[(String, Image)]) -> Value {
    Value::Object(
        pending
            .iter()
            .enumerate()
            .map(|(index, (name, _))| {
                (
                    name.clone(),
                    json!({"type": "image", "part": part_name(index)}),
                )
            })
            .collect(),
    )
}

fn check_alias(name: &str) -> Result<(), Error> {
    if name.trim().is_empty() {
        return Err(Error::InvalidRequest(
            "Asset aliases must be non-empty strings.".into(),
        ));
    }
    Ok(())
}

fn asset_error(name: &str, message: String) -> Error {
    Error::InvalidRequest(format!("Asset {name:?}: {message}"))
}

/// Read each asset with blocking file I/O, naming the first failing alias in errors.
#[cfg(feature = "blocking")]
pub(crate) fn resolve_blocking(pending: &[(String, Image)]) -> Result<Vec<Resolved>, Error> {
    pending
        .iter()
        .map(|(name, image)| {
            check_alias(name)?;
            image
                .resolve_blocking()
                .map_err(|message| asset_error(name, message))
        })
        .collect()
}

/// Read each asset without blocking the runtime, naming the first failing alias in errors.
pub(crate) async fn resolve(pending: &[(String, Image)]) -> Result<Vec<Resolved>, Error> {
    let mut resolved = Vec::with_capacity(pending.len());
    for (name, image) in pending {
        check_alias(name)?;
        resolved.push(
            image
                .resolve()
                .await
                .map_err(|message| asset_error(name, message))?,
        );
    }
    Ok(resolved)
}

fn push_part(
    body: &mut Vec<u8>,
    boundary: &str,
    disposition: &str,
    content_type: &str,
    content: &[u8],
) {
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; {disposition}\r\nContent-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(content);
    body.extend_from_slice(b"\r\n");
}

/// A `multipart/form-data` body (RFC 7578): the JSON `request` part, followed by
/// each asset's bytes as the part its `assets` entry names.
///
/// The API requires each part to be claimed by exactly one asset, so an image
/// sent under several names has a part per name.
pub(crate) fn multipart(request: &[u8], assets: &[Resolved]) -> Payload {
    // A random boundary is practically certain not to occur in the content.
    let boundary = random_hex();
    let content_length: usize = assets.iter().map(|asset| asset.data.len()).sum();
    let mut body = Vec::with_capacity(request.len() + content_length + 256 * (assets.len() + 1));
    push_part(
        &mut body,
        &boundary,
        "name=\"request\"",
        "application/json",
        request,
    );
    for (index, asset) in assets.iter().enumerate() {
        let name = part_name(index);
        push_part(
            &mut body,
            &boundary,
            &format!("name=\"{name}\"; filename=\"{name}\""),
            asset.content_type,
            &asset.data,
        );
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Payload {
        content_type: HeaderValue::from_str(&format!("multipart/form-data; boundary={boundary}"))
            .expect("a hexadecimal boundary is a valid header value"),
        body,
    }
}

type Holds = HashMap<String, (Image, usize)>;

/// A client's attached assets, keyed by reference and shared by its clones.
#[derive(Clone, Default)]
pub(crate) struct AttachedAssets(Arc<Mutex<Holds>>);

impl AttachedAssets {
    fn lock(&self) -> MutexGuard<'_, Holds> {
        // The map stays consistent if a holder panics, so a poisoned lock is still usable.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn attach<'a>(&self, assets: impl IntoIterator<Item = &'a Image>) -> AssetAttachment {
        let mut holds = self.lock();
        let references = assets
            .into_iter()
            .map(|image| {
                holds
                    .entry(image.reference().to_owned())
                    .or_insert_with(|| (image.clone(), 0))
                    .1 += 1;
                image.reference().to_owned()
            })
            .collect();
        AssetAttachment {
            attached: self.clone(),
            references,
        }
    }

    pub fn snapshot(&self) -> Vec<Image> {
        self.lock()
            .values()
            .map(|(image, _)| image.clone())
            .collect()
    }
}

/// Keeps assets attached to a client until it is dropped.
///
/// Returned by [`Client::attach_assets`](crate::Client::attach_assets). Overlapping
/// attachments may hold the same asset; it stays attached until the last one is dropped.
#[must_use = "assets are detached as soon as the attachment is dropped"]
pub struct AssetAttachment {
    attached: AttachedAssets,
    references: Vec<String>,
}

impl Drop for AssetAttachment {
    fn drop(&mut self) {
        let mut holds = self.attached.lock();
        for reference in &self.references {
            if let Some((_, count)) = holds.get_mut(reference) {
                *count -= 1;
                if *count == 0 {
                    holds.remove(reference);
                }
            }
        }
    }
}

impl fmt::Debug for AssetAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AssetAttachment")
            .field("assets", &self.references.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage data";
    const JPEG: &[u8] = b"\xff\xd8\xffimage data";

    #[test]
    fn references_are_unique_and_displayed_but_not_debugged() {
        let image = Image::from_bytes(PNG);
        let reference = image.reference();
        assert!(is_reference(reference.as_bytes()));
        assert_eq!(reference.len(), REFERENCE_LENGTH);
        assert_ne!(reference, Image::from_bytes(PNG).reference());
        assert_eq!(image.to_string(), reference);
        assert_eq!(serde_json::to_value(&image).unwrap(), reference);
        assert_eq!(Value::from(&image), reference);
        assert!(!format!("{image:?}").contains("<image:"));
        // Clones are the same asset; equal contents are not.
        assert_eq!(image, image.clone());
        assert_ne!(image, Image::from_bytes(PNG));
    }

    #[test]
    fn formats_are_identified_from_signatures() {
        for (data, content_type) in [
            (PNG, "image/png"),
            (JPEG, "image/jpeg"),
            (b"GIF89a image data".as_slice(), UNKNOWN_CONTENT_TYPE),
        ] {
            let resolved = Image::from_bytes(data).resolve_blocking().unwrap();
            assert_eq!(resolved.content_type, content_type);
            assert_eq!(resolved.data, data);
        }
        assert_eq!(
            Image::from_bytes(Vec::new())
                .resolve_blocking()
                .unwrap_err(),
            "Image data is empty."
        );
    }

    #[test]
    fn base64_ignores_whitespace_and_rejects_invalid_text() {
        // "iVBORw0KGgo=" is the PNG signature.
        let image = Image::from_base64("iVBO\r\nRw0K Ggo=\n").unwrap();
        assert_eq!(image.resolve_blocking().unwrap().data, PNG_SIGNATURE);
        assert_eq!(
            Image::from_base64(b"iVBORw0KGgo=")
                .unwrap()
                .resolve_blocking()
                .unwrap()
                .content_type,
            "image/png"
        );
        for (data, message) in [
            ("", "non-empty ASCII base64"),
            (" \n", "non-empty ASCII base64"),
            ("iVBORw0KGgo\u{e9}", "non-empty ASCII base64"),
            ("!!!!iVBORw0KGgo=", "valid base64"),
            ("iVBORw0", "valid base64"),
        ] {
            match Image::from_base64(data) {
                Err(Error::InvalidRequest(error)) => assert!(error.contains(message), "{error}"),
                other => panic!("unexpected result for {data:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn pending_lists_named_assets_then_known_references_in_order() {
        let (named, first, second, unknown) = (
            Image::from_bytes(PNG),
            Image::from_bytes(PNG),
            Image::from_bytes(JPEG),
            Image::from_bytes(PNG),
        );
        let body =
            format!("{{\"state\":\"{second} then {first}, {second} again, {named}, {unknown}\"}}");
        let named_assets = [("<photo>".to_owned(), named.clone())];
        let pending = pending(body.as_bytes(), &named_assets, [&first, &second]);
        let names: Vec<_> = pending.iter().map(|(name, _)| name.as_str()).collect();
        // A named image whose reference also appears in text is sent under both keys.
        assert_eq!(
            names,
            [
                "<photo>",
                second.reference(),
                first.reference(),
                named.reference()
            ]
        );
        assert_eq!(pending[1].1, second);
        assert_eq!(
            entries(&pending)["<photo>"],
            json!({"type": "image", "part": "asset-0"})
        );
        assert_eq!(entries(&pending)[first.reference()]["part"], "asset-2");
    }

    #[test]
    fn multipart_body_has_a_request_part_and_one_part_per_asset() {
        let assets = [
            Image::from_bytes(PNG).resolve_blocking().unwrap(),
            Image::from_bytes(JPEG).resolve_blocking().unwrap(),
        ];
        let payload = multipart(b"{}", &assets);
        let content_type = payload.content_type.to_str().unwrap();
        let boundary = content_type
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap();
        let mut expected = Vec::new();
        for (head, content) in [
            (
                "name=\"request\"\r\nContent-Type: application/json",
                b"{}".as_slice(),
            ),
            (
                "name=\"asset-0\"; filename=\"asset-0\"\r\nContent-Type: image/png",
                PNG,
            ),
            (
                "name=\"asset-1\"; filename=\"asset-1\"\r\nContent-Type: image/jpeg",
                JPEG,
            ),
        ] {
            expected.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; {head}\r\n\r\n")
                    .as_bytes(),
            );
            expected.extend_from_slice(content);
            expected.extend_from_slice(b"\r\n");
        }
        expected.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        assert_eq!(payload.body, expected);
    }

    #[test]
    fn overlapping_attachments_hold_an_asset_until_the_last_is_dropped() {
        let attached = AttachedAssets::default();
        let (outer, inner) = (Image::from_bytes(PNG), Image::from_bytes(JPEG));
        let first = attached.attach([&outer]);
        let second = attached.attach([&outer, &inner]);
        assert_eq!(attached.snapshot().len(), 2);
        drop(first);
        assert_eq!(attached.snapshot().len(), 2);
        drop(second);
        assert!(attached.snapshot().is_empty());
    }
}
