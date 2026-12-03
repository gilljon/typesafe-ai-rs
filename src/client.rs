use crate::{
    assets::{self, AttachedAssets},
    config::{config_methods, Config, ConfigBuilder},
    transport::{self, Payload},
    types::decode_as,
    AssetAttachment, Error, Image, ListModelsResponse, RawResponse, RequestOptions,
    SystemOneRequest, SystemOneResponse,
};
use reqwest::Method;
use serde::de::DeserializeOwned;
use std::time::Instant;

/// Asynchronous TypeSafe client. Clone it to share a pooled HTTP connection manager.
#[derive(Clone)]
pub struct Client {
    config: Config,
    http: reqwest::Client,
    attached: AttachedAssets,
}

/// Construct an asynchronous client with environment fallbacks.
#[derive(Default)]
pub struct ClientBuilder {
    config: ConfigBuilder,
    http: Option<reqwest::Client>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientBuilder").finish_non_exhaustive()
    }
}

impl ClientBuilder {
    config_methods!();
    /// Use an existing HTTP client for custom proxy, TLS, and connection settings.
    /// SDK request timeouts still apply. Configure its redirect policy appropriately.
    pub fn http_client(mut self, client: reqwest::Client) -> Self {
        self.http = Some(client);
        self
    }
    /// Resolve configuration and build the client without making a network request.
    pub fn build(self) -> Result<Client, Error> {
        let config = self.config.resolve()?;
        let http = match self.http {
            Some(http) => http,
            None => reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(Error::Connection)?,
        };
        Ok(Client {
            config,
            http,
            attached: AttachedAssets::default(),
        })
    }
}

impl Client {
    /// Create a client using `TYPESAFE_*` environment variables.
    pub fn new() -> Result<Self, Error> {
        Self::builder().build()
    }
    /// Configure a client explicitly.
    pub fn builder() -> ClientBuilder {
        ClientBuilder::default()
    }
    /// The resolved default model.
    pub fn default_model(&self) -> &str {
        &self.config.model
    }
    /// The resolved API root.
    pub fn base_url(&self) -> &str {
        &self.config.base_url
    }
    /// Evaluate named questions about text or structured JSON state.
    pub async fn system_one(&self, request: SystemOneRequest) -> Result<SystemOneResponse, Error> {
        self.system_one_with_options(request, RequestOptions::default())
            .await
    }
    /// Evaluate questions with per-call timeout, retry, headers, or cancellation overrides.
    pub async fn system_one_with_options(
        &self,
        request: SystemOneRequest,
        options: RequestOptions,
    ) -> Result<SystemOneResponse, Error> {
        self.send_system_one(request, options, |raw| {
            SystemOneResponse::from_raw_with_log_level(raw, self.config.log_level)
        })
        .await
    }
    /// Evaluate questions and deserialize the whole response body as your own type.
    ///
    /// This is the counterpart of the Python SDK's `response_model`. Only `T` is
    /// validated, so the SDK's own response checks and HTTP metadata do not apply;
    /// a mismatch is an [`Error::ResponseValidation`] locating the invalid field.
    /// To keep the metadata and type only the answers, use
    /// [`SystemOneResponse::answers_as`].
    pub async fn system_one_as<T: DeserializeOwned>(
        &self,
        request: SystemOneRequest,
    ) -> Result<T, Error> {
        self.system_one_as_with_options(request, RequestOptions::default())
            .await
    }
    /// Like [`Self::system_one_as`], with per-call overrides.
    pub async fn system_one_as_with_options<T: DeserializeOwned>(
        &self,
        request: SystemOneRequest,
        options: RequestOptions,
    ) -> Result<T, Error> {
        self.send_system_one(request, options, decode_as).await
    }
    /// Attach images to calls made on this client until the returned guard is dropped.
    ///
    /// While attached, each call sends every attached image whose
    /// [reference](Image::reference) appears in its request. Clones of this client
    /// share attachments. To attach an image to a single request instead, use
    /// [`SystemOneRequest::attach`].
    ///
    /// ```no_run
    /// use typesafe_ai_rs::{Client, Image, Noul, SystemOneRequest};
    ///
    /// # async fn example() -> Result<(), typesafe_ai_rs::Error> {
    /// let client = Client::new()?;
    /// let photo = Image::from_path("photos/product.png");
    /// let attachment = client.attach_assets([&photo]);
    /// let response = client
    ///     .system_one(SystemOneRequest::new(
    ///         format!("Product: {photo}"),
    ///         [("damaged", Noul::new("Is the product damaged?"))],
    ///     ))
    ///     .await?;
    /// drop(attachment);
    /// # Ok(())
    /// # }
    /// ```
    pub fn attach_assets<'a>(
        &self,
        assets: impl IntoIterator<Item = &'a Image>,
    ) -> AssetAttachment {
        self.attached.attach(assets)
    }
    /// Access model discovery.
    pub fn models(&self) -> Models<'_> {
        Models(self)
    }

    async fn send_system_one<T>(
        &self,
        request: SystemOneRequest,
        options: RequestOptions,
        decode: impl Fn(RawResponse) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let encoded = request.encode(&self.config.model, &self.attached.snapshot())?;
        let payload = if encoded.assets.is_empty() {
            Payload::json(encoded.json)
        } else {
            // Reading image files is part of the call, so cancellation covers it too.
            let resolved = tokio::select! {
                biased;
                _ = cancelled(&options) => return Err(Error::Cancelled),
                resolved = assets::resolve(&encoded.assets) => resolved?,
            };
            assets::multipart(&encoded.json, &resolved)
        };
        self.send(
            Method::POST,
            "/v1/systemone",
            Some(payload),
            options,
            decode,
        )
        .await
    }

    async fn send<T>(
        &self,
        method: Method,
        path: &str,
        payload: Option<Payload>,
        options: RequestOptions,
        decode: impl Fn(RawResponse) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let request = transport::prepare(&self.config, method, path, payload, &options)?;
        let started = Instant::now();
        let mut attempt = 0;
        loop {
            let headers = request.headers(attempt);
            let attempt_started = Instant::now();
            request.log_request(&self.config, &headers, attempt);
            let mut builder = self
                .http
                .request(request.method.clone(), &request.url)
                .headers(headers)
                .timeout(request.timeout);
            if let Some(body) = &request.body {
                builder = builder.body(body.clone());
            }
            let operation = async {
                let response = builder.send().await.map_err(|e| request.map_error(e))?;
                let status = response.status();
                let headers = response.headers().clone();
                let body = response.bytes().await.map_err(|e| request.map_error(e))?;
                let raw = RawResponse {
                    status,
                    headers,
                    body,
                };
                request.log_response(&self.config, &raw, attempt_started);
                request.finish(raw, &decode)
            };
            let result = tokio::select! {
                biased;
                _ = cancelled(&options) => return Err(Error::Cancelled),
                result = operation => result,
            };
            match result {
                Ok(response) => return Ok(response),
                Err(error) => {
                    let Some(delay) = request.retry_delay(&error, attempt, started) else {
                        return Err(error);
                    };
                    if self.config.log_level >= log::LevelFilter::Info {
                        log::info!(target: "typesafe_ai_rs", "retry={} delay_ms={}", attempt + 1, delay.as_millis());
                    }
                    tokio::select! {
                        biased;
                        _ = cancelled(&options) => return Err(Error::Cancelled),
                        _ = tokio::time::sleep(delay) => {},
                    }
                    attempt += 1;
                }
            }
        }
    }
}

async fn cancelled(options: &RequestOptions) {
    match &options.cancellation_token {
        Some(token) => token.cancelled().await,
        None => std::future::pending::<()>().await,
    }
}

/// Models resource associated with an asynchronous client.
#[derive(Clone, Copy, Debug)]
pub struct Models<'a>(&'a Client);
impl Models<'_> {
    /// List available model cards with response metadata.
    pub async fn list(&self) -> Result<ListModelsResponse, Error> {
        self.list_with_options(RequestOptions::default()).await
    }
    /// List models with per-call request overrides.
    pub async fn list_with_options(
        &self,
        options: RequestOptions,
    ) -> Result<ListModelsResponse, Error> {
        self.0
            .send(
                Method::GET,
                "/v1/models",
                None,
                options,
                ListModelsResponse::from_raw,
            )
            .await
    }
}
