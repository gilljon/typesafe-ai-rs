use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use serde_json::{json, Value};
use typesafe_ai_rs::{
    BoxQuestion, CancellationToken, Choice, Client, ClientBuilder, Compression, Error, Image,
    LogLevel, Noul, Question, RequestOptions, RetryPolicy, Score, SystemOneRequest,
};
use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};

// Only format identification happens in the SDK; the API validates image contents.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage data";
const JPEG: &[u8] = b"\xff\xd8\xffimage data";
const GIF: &[u8] = b"GIF89a image data";

fn builder(base_url: &str) -> ClientBuilder {
    Client::builder()
        .api_key("test-api-key")
        .base_url(base_url)
        .log_level(LogLevel::Off)
        .retry(RetryPolicy::no_retries())
}

fn client(base_url: &str) -> Client {
    builder(base_url)
        .compression(Compression::None)
        .build()
        .unwrap()
}

async fn server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(path("/v1/systemone"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"model": "vision", "usage": {}, "answers": {}})),
        )
        .mount(&server)
        .await;
    server
}

fn questions() -> [(&'static str, Noul); 1] {
    [("q", Noul::new("Is it damaged?"))]
}

fn split<'a>(haystack: &'a [u8], needle: &[u8]) -> Vec<&'a [u8]> {
    let mut chunks = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index + needle.len() <= haystack.len() {
        if haystack[index..].starts_with(needle) {
            chunks.push(&haystack[start..index]);
            index += needle.len();
            start = index;
        } else {
            index += 1;
        }
    }
    chunks.push(&haystack[start..]);
    chunks
}

/// A `multipart/form-data` body split into `(name, headers, content)` parts.
fn multipart_parts(content_type: &str, body: &[u8]) -> Vec<(String, String, Vec<u8>)> {
    let boundary = content_type
        .strip_prefix("multipart/form-data; boundary=")
        .expect("a multipart content type");
    let chunks = split(body, format!("--{boundary}").as_bytes());
    assert_eq!(chunks[0], b"");
    assert_eq!(chunks[chunks.len() - 1], b"--\r\n");
    chunks[1..chunks.len() - 1]
        .iter()
        .map(|chunk| {
            let chunk = chunk
                .strip_prefix(b"\r\n")
                .and_then(|chunk| chunk.strip_suffix(b"\r\n"))
                .expect("parts are delimited by CRLF");
            let end = chunk
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .expect("part headers end with a blank line");
            let head = String::from_utf8(chunk[..end].to_vec()).unwrap();
            let name = head
                .split("name=\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .expect("a part name")
                .to_owned();
            (name, head, chunk[end + 4..].to_vec())
        })
        .collect()
}

/// A decoded upload: the JSON request, and each asset's content type and bytes by name.
struct Upload {
    body: Value,
    assets: BTreeMap<String, (String, Vec<u8>)>,
    /// Asset names in the order of their parts.
    order: Vec<String>,
}

fn upload(content_type: &str, body: &[u8]) -> Upload {
    let mut parts = multipart_parts(content_type, body);
    let (name, head, content) = parts.remove(0);
    assert_eq!(name, "request");
    assert_eq!(
        head,
        "Content-Disposition: form-data; name=\"request\"\r\nContent-Type: application/json"
    );
    let body: Value = serde_json::from_slice(&content).unwrap();
    // Each part is claimed by exactly one asset.
    let mut named = BTreeMap::new();
    for (name, entry) in body["assets"].as_object().expect("an assets object") {
        assert_eq!(entry["type"], "image");
        assert_eq!(entry.as_object().unwrap().len(), 2);
        let previous = named.insert(entry["part"].as_str().unwrap().to_owned(), name.clone());
        assert!(previous.is_none(), "a part is claimed twice");
    }
    assert_eq!(named.len(), parts.len());
    let mut assets = BTreeMap::new();
    let mut order = Vec::new();
    for (index, (part, head, content)) in parts.into_iter().enumerate() {
        assert_eq!(part, format!("asset-{index}"));
        let prefix = format!(
            "Content-Disposition: form-data; name=\"{part}\"; filename=\"{part}\"\r\nContent-Type: "
        );
        let content_type = head.strip_prefix(&prefix).expect("asset part headers");
        let name = named.remove(&part).expect("an asset naming the part");
        order.push(name.clone());
        assets.insert(name, (content_type.to_owned(), content));
    }
    Upload {
        body,
        assets,
        order,
    }
}

fn request_upload(request: &wiremock::Request) -> Upload {
    assert!(!request.headers.contains_key("content-encoding"));
    upload(
        request.headers["content-type"].to_str().unwrap(),
        &request.body,
    )
}

async fn uploads(server: &MockServer) -> Vec<Upload> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(request_upload)
        .collect()
}

fn asset(upload: &Upload, name: &str) -> (String, Vec<u8>) {
    upload.assets[name].clone()
}

// Calls with assets must stay usable from spawned tasks.
fn assert_send<T: Send>(_: &T) {}

fn temp_file(name: &str) -> PathBuf {
    let directory =
        std::env::temp_dir().join(format!("typesafe-ai-rs-tests-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    directory.join(name)
}

#[tokio::test]
async fn named_assets_are_uploaded_as_one_multipart_part_per_name() {
    let server = server().await;
    let image = Image::from_bytes(PNG);
    // "/9j/aW1hZ2UgZGF0YQ==" is the JPEG fixture.
    let jpeg = Image::from_base64("/9j/aW1hZ2Ug\r\nZGF0YQ==").unwrap();
    let state = json!({"photos": ["<a>", "Compare <b> with <c> and <d>."]});
    let request = SystemOneRequest::new(state.clone(), questions())
        .asset("<a>", &image)
        .asset("<b>", &image)
        .asset("<c>", &jpeg)
        .asset("<d>", &Image::from_bytes(GIF));
    client(&server.uri()).system_one(request).await.unwrap();

    let uploads = uploads(&server).await;
    let upload = &uploads[0];
    assert_eq!(upload.body["state"], state);
    assert_eq!(upload.body["model"], "jev-latest");
    assert_eq!(
        upload.body["questions"],
        json!({"q": {"type": "noul", "instructions": "Is it damaged?"}})
    );
    assert_eq!(upload.order, ["<a>", "<b>", "<c>", "<d>"]);
    // An image under several names has a part per name.
    assert_eq!(asset(upload, "<a>"), ("image/png".into(), PNG.to_vec()));
    assert_eq!(asset(upload, "<b>"), ("image/png".into(), PNG.to_vec()));
    assert_eq!(asset(upload, "<c>"), ("image/jpeg".into(), JPEG.to_vec()));
    // Unrecognized formats are still sent; format support is left to the API.
    assert_eq!(
        asset(upload, "<d>"),
        ("application/octet-stream".into(), GIF.to_vec())
    );
}

#[tokio::test]
async fn attached_images_are_sent_once_under_their_reference_wherever_they_appear() {
    let server = server().await;
    let (returned, listing, unused) = (
        Image::from_bytes(PNG),
        Image::from_bytes(JPEG),
        Image::from_bytes(GIF),
    );
    let questions: [(&str, Question); 5] = [
        (
            "same",
            Noul::new(json!(["Is it the item in this photo?", listing])).into(),
        ),
        (
            "condition",
            Choice::new([("new", Value::from(&returned)), ("used", Value::Null)]).into(),
        ),
        (
            "damage",
            Score::new([json!("none"), json!({"example": [returned]})]).into(),
        ),
        (
            "where",
            BoxQuestion::new(format!("The scratch visible in {returned}")).into(),
        ),
        (
            "raw",
            json!({"type": "noul", "instructions": returned, "criteria": {"true": listing}}).into(),
        ),
    ];
    let state = json!([{"role": "user", "msg": ["Here is what came back:", returned]}]);
    let request = SystemOneRequest::new(state, questions)
        .attach(&returned)
        .attach(&listing)
        .attach(&unused);
    client(&server.uri()).system_one(request).await.unwrap();

    let uploads = uploads(&server).await;
    let upload = &uploads[0];
    let (r, l) = (returned.reference(), listing.reference());
    // Each image is sent once, under its reference; unreferenced attachments are not sent.
    assert_eq!(upload.assets.len(), 2);
    assert_eq!(asset(upload, r), ("image/png".into(), PNG.to_vec()));
    assert_eq!(asset(upload, l), ("image/jpeg".into(), JPEG.to_vec()));
    assert_eq!(
        upload.body["state"],
        json!([{"role": "user", "msg": ["Here is what came back:", r]}])
    );
    assert_eq!(
        upload.body["questions"],
        json!({
            "same": {"type": "noul", "instructions": ["Is it the item in this photo?", l]},
            "condition": {"type": "choice", "criteria": {"new": r, "used": null}},
            "damage": {"type": "score", "criteria": ["none", {"example": [r]}]},
            "where": {"type": "box", "instructions": format!("The scratch visible in {r}")},
            "raw": {"type": "noul", "instructions": r, "criteria": {"true": l}},
        })
    );
}

#[tokio::test]
async fn an_image_can_be_the_whole_state_and_combine_with_named_assets() {
    let server = server().await;
    let (inline, named) = (Image::from_bytes(JPEG), Image::from_bytes(PNG));
    let client = client(&server.uri());
    client
        .system_one(SystemOneRequest::new(&inline, questions()).attach(&inline))
        .await
        .unwrap();
    // A named image whose reference also appears in text is sent under both keys.
    client
        .system_one(
            SystemOneRequest::new(
                json!([format!("Compare <listing> and {named} with"), inline]),
                questions(),
            )
            .asset("<listing>", &named)
            .attach(&inline),
        )
        .await
        .unwrap();

    // Placed directly in the content, a named image is sent once, under its name.
    let request = SystemOneRequest::new(
        json!(["Compare <listing> with", named]),
        [("q", Noul::new(json!(["Is it damaged?", named])))],
    )
    .asset("<listing>", &named);
    let future = client.system_one(request);
    assert_send(&future);
    future.await.unwrap();

    let uploads = uploads(&server).await;
    assert_eq!(uploads[0].body["state"], inline.reference());
    assert_eq!(uploads[0].order, [inline.reference()]);
    assert_eq!(
        uploads[1].order,
        ["<listing>", named.reference(), inline.reference()]
    );
    assert_eq!(asset(&uploads[1], "<listing>").1, PNG);
    assert_eq!(asset(&uploads[1], named.reference()).1, PNG);
    assert_eq!(asset(&uploads[1], inline.reference()).1, JPEG);
    assert_eq!(uploads[2].order, ["<listing>"]);
    assert_eq!(
        uploads[2].body["state"],
        json!(["Compare <listing> with", "<listing>"])
    );
    assert_eq!(
        uploads[2].body["questions"]["q"]["instructions"],
        json!(["Is it damaged?", "<listing>"])
    );
}

#[tokio::test]
async fn requests_without_referenced_assets_stay_json_and_unknown_references_stay_text() {
    let server = server().await;
    let (attached, unattached) = (Image::from_bytes(PNG), Image::from_bytes(PNG));
    // Only known references are matched: text that merely looks like one is left alone.
    let state = format!("Look at {unattached} and <image:{}>", "0".repeat(32));
    client(&server.uri())
        .system_one(SystemOneRequest::new(state.clone(), questions()).attach(&attached))
        .await
        .unwrap();
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests[0].headers["content-type"], "application/json");
    let body: Value = requests[0].body_json().unwrap();
    // The API rejects an empty `assets`, so it is left out.
    assert!(body.get("assets").is_none());
    assert_eq!(body["state"], state);
}

#[tokio::test]
async fn client_attachments_apply_until_dropped_and_are_scoped_to_the_client() {
    let server = server().await;
    let (outer, inner) = (Image::from_bytes(PNG), Image::from_bytes(JPEG));
    let client = client(&server.uri());
    let other = self::client(&server.uri());
    let request = || SystemOneRequest::new(format!("{outer} {inner}"), questions());

    let outer_attachment = client.attach_assets([&outer]);
    let inner_attachment = client.attach_assets([&inner, &outer]);
    // Clones share attachments; a separately built client does not.
    client.clone().system_one(request()).await.unwrap();
    other.system_one(request()).await.unwrap();
    drop(outer_attachment);
    // An overlapping attachment holds the image until the last one is dropped.
    client.system_one(request()).await.unwrap();
    drop(inner_attachment);
    client.system_one(request()).await.unwrap();

    let requests = server.received_requests().await.unwrap();
    let sent: Vec<Vec<String>> = requests
        .iter()
        .map(|request| {
            if request.headers["content-type"] == "application/json" {
                Vec::new()
            } else {
                request_upload(request).order
            }
        })
        .collect();
    let both = vec![outer.reference().to_owned(), inner.reference().to_owned()];
    assert_eq!(sent, [both.clone(), vec![], both, vec![]]);
}

#[tokio::test]
async fn invalid_assets_fail_before_the_network_and_name_the_first_failing_alias() {
    let server = server().await;
    let client = client(&server.uri());
    let missing = Image::from_path("missing.png");
    let named = |alias: &str, image: &Image| {
        SystemOneRequest::new("<photo>", questions()).asset(alias, image)
    };
    let cases = [
        (
            named("", &Image::from_bytes(PNG)),
            "non-empty strings".to_owned(),
        ),
        (
            named("  ", &Image::from_bytes(PNG)),
            "non-empty strings".to_owned(),
        ),
        (
            named("<photo>", &Image::from_bytes(Vec::new())),
            "Asset \"<photo>\": Image data is empty.".to_owned(),
        ),
        (
            named("<photo>", &missing),
            "Asset \"<photo>\": Image file \"missing.png\" could not be read".to_owned(),
        ),
        (
            SystemOneRequest::new("<ok> <missing> <empty>", questions())
                .asset("<ok>", &Image::from_bytes(PNG))
                .asset("<missing>", &missing)
                .asset("<empty>", &Image::from_bytes(Vec::new())),
            "Asset \"<missing>\": Image file \"missing.png\"".to_owned(),
        ),
        (
            SystemOneRequest::new(json!({"photos": [missing]}), questions()).attach(&missing),
            format!(
                "Asset {:?}: Image file \"missing.png\" could not be read",
                missing.reference()
            ),
        ),
    ];
    for (request, expected) in cases {
        match client.system_one(request).await {
            Err(Error::InvalidRequest(message)) => {
                assert!(message.contains(&expected), "{message}")
            }
            other => panic!("expected an invalid request for {expected}, got {other:?}"),
        }
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn image_paths_are_read_when_first_sent_and_reused_afterwards() {
    let server = server().await;
    let client = client(&server.uri());
    let path = temp_file("read-once.png");
    let _ = std::fs::remove_file(&path);
    let image = Image::from_path(&path);
    let request = || SystemOneRequest::new("<photo>", questions()).asset("<photo>", &image);

    // A failed read is not remembered: the file is read when the request is sent.
    assert!(matches!(
        client.system_one(request()).await,
        Err(Error::InvalidRequest(_))
    ));
    std::fs::write(&path, PNG).unwrap();
    client.system_one(request()).await.unwrap();
    // Later requests reuse the first read, even after the file changes.
    std::fs::write(&path, JPEG).unwrap();
    client.system_one(request()).await.unwrap();
    std::fs::remove_file(&path).unwrap();
    client.system_one(request()).await.unwrap();

    let uploads = uploads(&server).await;
    assert_eq!(uploads.len(), 3);
    for upload in &uploads {
        assert_eq!(asset(upload, "<photo>"), ("image/png".into(), PNG.to_vec()));
    }
}

#[tokio::test]
async fn extra_body_assets_are_sent_as_given_without_reading_images() {
    let server = server().await;
    let image = Image::from_path("missing.png");
    let assets =
        json!({"<photo>": {"type": "image", "format": "png", "data_base64": "raw-override"}});
    client(&server.uri())
        .system_one(
            SystemOneRequest::new(&image, questions())
                .asset("<photo>", &image)
                .attach(&image)
                .extra_body([("assets", assets.clone())]),
        )
        .await
        .unwrap();
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests[0].headers["content-type"], "application/json");
    let body: Value = requests[0].body_json().unwrap();
    assert_eq!(body["assets"], assets);
    assert_eq!(body["state"], "<photo>");
}

#[tokio::test]
async fn the_same_upload_is_sent_again_on_retry() {
    let server = MockServer::start().await;
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = attempts.clone();
    Mock::given(path("/v1/systemone"))
        .respond_with(move |_: &wiremock::Request| {
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                ResponseTemplate::new(500).set_body_json(json!({"message": "try again"}))
            } else {
                ResponseTemplate::new(200)
                    .set_body_json(json!({"model": "vision", "usage": {}, "answers": {}}))
            }
        })
        .expect(2)
        .mount(&server)
        .await;
    let path = temp_file("retry.png");
    std::fs::write(&path, PNG).unwrap();
    let image = Image::from_path(&path);
    client(&server.uri())
        .system_one_with_options(
            SystemOneRequest::new("<photo>", questions()).asset("<photo>", &image),
            RequestOptions {
                retry: Some(RetryPolicy {
                    max_retries: 1,
                    backoff_initial: Duration::ZERO,
                    ..RetryPolicy::default()
                }),
                ..RequestOptions::default()
            },
        )
        .await
        .unwrap();
    std::fs::remove_file(&path).unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests[0].body, requests[1].body);
    assert_eq!(
        requests[0].headers["content-type"],
        requests[1].headers["content-type"]
    );
    assert_eq!(requests[1].headers["x-typesafe-retry-count"], "1");
    assert_eq!(asset(&request_upload(&requests[1]), "<photo>").1, PNG);
}

#[tokio::test]
async fn cancellation_is_observed_before_reading_images() {
    let server = server().await;
    let token = CancellationToken::new();
    token.cancel();
    let result = client(&server.uri())
        .system_one_with_options(
            SystemOneRequest::new("<photo>", questions())
                .asset("<photo>", &Image::from_path("missing.png")),
            RequestOptions {
                cancellation_token: Some(token),
                ..RequestOptions::default()
            },
        )
        .await;
    assert!(matches!(result, Err(Error::Cancelled)));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[cfg(feature = "zstd")]
#[tokio::test]
async fn uploads_are_compressed_whole_by_default() {
    let server = server().await;
    // Large enough to cross the compression threshold on its own.
    let mut data = PNG.to_vec();
    data.extend(std::iter::repeat_n(7, 4096));
    let image = Image::from_bytes(data.clone());
    builder(&server.uri())
        .build()
        .unwrap()
        .system_one(SystemOneRequest::new(&image, questions()).attach(&image))
        .await
        .unwrap();
    let requests = server.received_requests().await.unwrap();
    let request = &requests[0];
    assert_eq!(request.headers["content-encoding"], "zstd");
    assert!(request.body.len() < data.len());
    let body = zstd::decode_all(&request.body[..]).unwrap();
    let upload = upload(request.headers["content-type"].to_str().unwrap(), &body);
    assert_eq!(
        asset(&upload, image.reference()),
        ("image/png".into(), data)
    );
}

#[cfg(feature = "blocking")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocking_client_uploads_named_and_attached_images() {
    let server = server().await;
    let url = server.uri();
    let path = temp_file("blocking.jpg");
    std::fs::write(&path, JPEG).unwrap();
    let image_path = path.clone();
    let references = tokio::task::spawn_blocking(move || {
        let client = typesafe_ai_rs::blocking::Client::builder()
            .api_key("blocking-key")
            .base_url(url)
            .compression(Compression::None)
            .build()
            .unwrap();
        let (named, attached) = (Image::from_path(image_path), Image::from_bytes(PNG));
        let request = || {
            SystemOneRequest::new(format!("Compare <photo> with {attached}"), questions())
                .asset("<photo>", &named)
        };
        {
            let _attachment = client.attach_assets([&attached]);
            client.system_one(request()).unwrap();
        }
        // The attachment ended with its scope, so the reference is now plain text.
        client.system_one(request()).unwrap();
        let missing = Image::from_path("missing.png");
        let error = client
            .system_one(SystemOneRequest::new("<photo>", questions()).asset("<photo>", &missing))
            .unwrap_err();
        assert!(
            matches!(&error, Error::InvalidRequest(message) if message.starts_with("Asset \"<photo>\": Image file \"missing.png\"")),
            "{error:?}"
        );
        attached.reference().to_owned()
    })
    .await
    .unwrap();
    std::fs::remove_file(&path).unwrap();

    let uploads = uploads(&server).await;
    assert_eq!(uploads.len(), 2);
    assert_eq!(uploads[0].order, ["<photo>", references.as_str()]);
    assert_eq!(
        asset(&uploads[0], "<photo>"),
        ("image/jpeg".into(), JPEG.to_vec())
    );
    assert_eq!(asset(&uploads[0], &references).1, PNG);
    assert_eq!(uploads[1].order, ["<photo>"]);
}
