//! Question builders, request bodies, and typed API responses.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use bytes::Bytes;
use reqwest::header::HeaderMap;
use reqwest::StatusCode;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    assets::{self, Image},
    transport, Error,
};

/// JSON content accepted by the API, including text, objects, arrays, and null.
pub type Entry = Value;
/// Labels mapped to descriptions; use [`Value::Null`] for an undescribed label.
pub type ChoiceCriteria = BTreeMap<String, Value>;
/// Descriptions for the `true` and `false` outcomes of a noul.
pub type NoulCriteria = BTreeMap<String, Value>;
/// An ordered rubric whose positions are the integer score levels.
pub type ScoreCriteria = Vec<Value>;
/// Questions keyed by the names used to identify their answers.
pub type Questions = BTreeMap<String, Question>;

/// A yes/no question. Its answer is a probability between zero and one.
///
/// `Noul::default()` omits instructions; `Noul::new(Value::Null)` sends explicit null.
/// A request requires instructions or at least one described outcome in the criteria.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(tag = "type", rename = "noul")]
pub struct Noul {
    /// Optional question text or structured JSON; `Some(Value::Null)` sends null.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<Value>,
    /// Optional descriptions of the `true` and `false` outcomes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub criteria: Option<Value>,
}

impl Noul {
    /// Create a yes/no question with text or structured instructions.
    pub fn new(instructions: impl Into<Value>) -> Self {
        Self::default().instructions(instructions)
    }

    /// Set instructions, preserving an explicitly supplied JSON null.
    pub fn instructions(mut self, instructions: impl Into<Value>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }

    /// Describe the `true` and/or `false` outcomes. Nested JSON is preserved.
    pub fn criteria<K, V>(mut self, criteria: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: Into<String>,
        V: Into<Value>,
    {
        self.criteria = Some(Value::Object(json_map(criteria)));
        self
    }

    /// Send an explicit null criteria field instead of omitting it.
    pub fn null_criteria(mut self) -> Self {
        self.criteria = Some(Value::Null);
        self
    }
}

/// A question that selects among named alternatives.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename = "choice")]
pub struct Choice {
    /// Optional question text or structured JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<Value>,
    /// Named alternatives and their descriptions.
    pub criteria: ChoiceCriteria,
}

impl Choice {
    /// Create a choice from label-description pairs, such as `[("yes", "Accept"), ("no", "Reject")]`.
    pub fn new<K, V>(criteria: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: Into<String>,
        V: Into<Value>,
    {
        Self {
            instructions: None,
            criteria: criteria
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        }
    }

    /// Set instructions, preserving an explicitly supplied JSON null.
    pub fn instructions(mut self, instructions: impl Into<Value>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }
}

/// A question that assigns an expected score using an ordered rubric.
///
/// The rubric must contain at least one entry. This follows the Python SDK;
/// the JavaScript SDK currently requires at least two entries.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename = "score")]
pub struct Score {
    /// Optional question text or structured JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<Value>,
    /// Descriptions in score order, starting with level zero.
    pub criteria: ScoreCriteria,
}

impl Score {
    /// Create a score question from an ordered rubric, such as `["low", "high"]`.
    pub fn new<V: Into<Value>>(criteria: impl IntoIterator<Item = V>) -> Self {
        Self {
            instructions: None,
            criteria: criteria.into_iter().map(Into::into).collect(),
        }
    }

    /// Set instructions, preserving an explicitly supplied JSON null.
    pub fn instructions(mut self, instructions: impl Into<Value>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }
}

/// A question that locates what its instructions describe in the request's image.
///
/// This is `Box` in the Python SDK; the Rust name avoids shadowing `std::boxed::Box`.
/// Send the image as the request's state or reference it from the instructions;
/// see [`Image`].
#[derive(Clone, Debug, Default, Serialize)]
#[serde(tag = "type", rename = "box")]
pub struct BoxQuestion {
    /// What to locate, as text or structured JSON; optional.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<Value>,
}

impl BoxQuestion {
    /// Create a box question describing what to locate.
    pub fn new(instructions: impl Into<Value>) -> Self {
        Self::default().instructions(instructions)
    }

    /// Set instructions, preserving an explicitly supplied JSON null.
    pub fn instructions(mut self, instructions: impl Into<Value>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }
}

/// A typed question, or a raw JSON object for additional and future API fields.
#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum Question {
    Noul(Noul),
    Choice(Choice),
    Score(Score),
    Box(BoxQuestion),
    Raw(Value),
}

impl From<Noul> for Question {
    fn from(question: Noul) -> Self {
        Self::Noul(question)
    }
}

impl From<Choice> for Question {
    fn from(question: Choice) -> Self {
        Self::Choice(question)
    }
}

impl From<Score> for Question {
    fn from(question: Score) -> Self {
        Self::Score(question)
    }
}

impl From<BoxQuestion> for Question {
    fn from(question: BoxQuestion) -> Self {
        Self::Box(question)
    }
}

impl From<Value> for Question {
    fn from(question: Value) -> Self {
        Self::Raw(question)
    }
}

/// State and named questions to evaluate with System One.
#[derive(Clone, Debug, Serialize)]
pub struct SystemOneRequest {
    /// Text or structured JSON to evaluate; JSON null is rejected.
    pub state: Value,
    /// Nonempty questions keyed by answer name.
    pub questions: Questions,
    /// Optional model override; omitted values use the client's configured model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Additional JSON fields, merged after the standard fields as in the Python SDK.
    #[serde(flatten)]
    pub extra_body: Map<String, Value>,
    // Assets are uploaded as multipart parts rather than serialized with the request.
    #[serde(skip)]
    assets: Vec<(String, Image)>,
    #[serde(skip)]
    attached: Vec<Image>,
}

impl SystemOneRequest {
    /// Create a request from state and named questions.
    ///
    /// Arrays of pairs and maps are accepted. Convert mixed question types to
    /// [`Question`] using `.into()` or `Question::from(...)`.
    pub fn new<K, Q>(state: impl Into<Value>, questions: impl IntoIterator<Item = (K, Q)>) -> Self
    where
        K: Into<String>,
        Q: Into<Question>,
    {
        Self {
            state: state.into(),
            questions: questions
                .into_iter()
                .map(|(key, question)| (key.into(), question.into()))
                .collect(),
            model: None,
            extra_body: Map::new(),
            assets: Vec::new(),
            attached: Vec::new(),
        }
    }

    /// Override the client's model for this request.
    pub fn model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// Add fields that are merged last, including explicit nulls and overrides.
    ///
    /// An `assets` field replaces the SDK's own: images are then neither read nor uploaded.
    pub fn extra_body<K, V>(mut self, fields: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: Into<String>,
        V: Into<Value>,
    {
        self.extra_body.extend(json_map(fields));
        self
    }

    /// Send an image under `alias`, a placeholder such as `"<photo>"`.
    ///
    /// The API replaces the alias with the image wherever it appears as, or inside,
    /// a string in the state, instructions, or criteria. The image is always sent,
    /// even if the alias is unused. A repeated alias replaces the earlier image.
    ///
    /// A named image that is also placed directly in the content is sent once,
    /// under its alias. Formatted into longer text, its reference is kept, and the
    /// image is sent under both.
    pub fn asset(mut self, alias: impl Into<String>, image: &Image) -> Self {
        let alias = alias.into();
        match self.assets.iter_mut().find(|(name, _)| *name == alias) {
            Some((_, existing)) => *existing = image.clone(),
            None => self.assets.push((alias, image.clone())),
        }
        self
    }

    /// Make an image available by its [reference](Image::reference).
    ///
    /// The image is sent only if its reference appears in the request, for example
    /// after placing the image in `json!` content or formatting it into text.
    pub fn attach(mut self, image: &Image) -> Self {
        self.attached.push(image.clone());
        self
    }

    /// Validate the state and questions and resolve the model before an HTTP request is sent.
    ///
    /// The result is the JSON request as sent, without the `assets` field the
    /// client adds when it uploads images.
    pub fn prepare(&self, default_model: &str) -> Result<Value, Error> {
        if self.state.is_null() {
            return Err(Error::InvalidRequest("State is required.".into()));
        }
        if self.questions.is_empty() {
            return Err(Error::InvalidRequest(
                "At least one question is required.".into(),
            ));
        }
        let mut questions = Map::new();
        for (name, question) in &self.questions {
            let question = serde_json::to_value(question)
                .map_err(|error| Error::InvalidRequest(error.to_string()))?;
            validate_question(name, &question)?;
            questions.insert(name.clone(), question);
        }
        let mut body = Map::new();
        body.insert("state".into(), self.state.clone());
        body.insert("questions".into(), Value::Object(questions));
        body.insert(
            "model".into(),
            Value::String(self.model.as_deref().unwrap_or(default_model).into()),
        );
        body.extend(self.extra_body.clone());
        let mut body = Value::Object(body);
        if !self.assets.is_empty() {
            assets::alias_references(&mut body, &self.assets);
        }
        Ok(body)
    }

    /// Encode the request and list the assets to upload with it.
    ///
    /// The assets are those named with [`Self::asset`], then every attached image
    /// whose reference appears in the body. When there are any, the body names each
    /// one's upload part. None are listed when `extra_body` supplies `assets`.
    pub(crate) fn encode(
        &self,
        default_model: &str,
        client_attached: &[Image],
    ) -> Result<EncodedRequest, Error> {
        let mut body = self.prepare(default_model)?;
        let json = transport::encode_json(&body)?;
        if body.get("assets").is_some() {
            return Ok(EncodedRequest {
                json,
                assets: Vec::new(),
            });
        }
        let assets = assets::pending(
            &json,
            &self.assets,
            client_attached.iter().chain(&self.attached),
        );
        if assets.is_empty() {
            // The API rejects an empty `assets`, so it is left out.
            return Ok(EncodedRequest { json, assets });
        }
        body["assets"] = assets::entries(&assets);
        Ok(EncodedRequest {
            json: transport::encode_json(&body)?,
            assets,
        })
    }
}

/// An encoded System One request and the named assets to upload with it.
pub(crate) struct EncodedRequest {
    pub json: Vec<u8>,
    pub assets: Vec<(String, Image)>,
}

fn json_map<K, V>(entries: impl IntoIterator<Item = (K, V)>) -> Map<String, Value>
where
    K: Into<String>,
    V: Into<Value>,
{
    entries
        .into_iter()
        .map(|(key, value)| (key.into(), value.into()))
        .collect()
}

fn validate_question(name: &str, question: &Value) -> Result<(), Error> {
    let kind = question
        .get("type")
        .and_then(Value::as_str)
        .filter(|kind| !kind.is_empty());
    let Some(kind) = kind else {
        return Err(Error::InvalidRequest(format!(
            "Question {name:?} must be an object with a nonempty string \"type\"."
        )));
    };
    if matches!(kind, "choice" | "score") && question.get("criteria").is_none() {
        return Err(Error::InvalidRequest(format!(
            "Question {name:?} requires \"criteria\"."
        )));
    }
    if kind == "choice" {
        let criteria = question["criteria"].as_object().ok_or_else(|| {
            Error::InvalidRequest(format!(
                "Choice question {name:?} requires a map of labels to descriptions."
            ))
        })?;
        if criteria.is_empty() {
            return Err(Error::InvalidRequest(format!(
                "Choice question {name:?} has no criteria; at least one choice is required."
            )));
        }
    }
    if kind == "noul" {
        let criteria = question.get("criteria").filter(|value| !value.is_null());
        if criteria.is_some_and(|criteria| !criteria.is_object()) {
            return Err(Error::InvalidRequest(format!(
                "Noul question {name:?} criteria must be an object."
            )));
        }
        let has_instructions = question
            .get("instructions")
            .is_some_and(|value| !value.is_null());
        let describes_outcome = criteria
            .and_then(Value::as_object)
            .is_some_and(|criteria| criteria.values().any(|value| !value.is_null()));
        if !has_instructions && !describes_outcome {
            return Err(Error::InvalidRequest(format!(
                "Noul question {name:?} has neither instructions nor criteria; at least one is required."
            )));
        }
    }
    if kind == "score" {
        let criteria = question["criteria"].as_array().ok_or_else(|| {
            Error::InvalidRequest(format!(
                "Score question {name:?} requires a list of descriptions indexed by score from zero."
            ))
        })?;
        if criteria.is_empty() {
            return Err(Error::InvalidRequest(format!(
                "Score question {name:?} has no criteria; at least one score is required."
            )));
        }
    }
    Ok(())
}

/// The complete response before typed parsing, including unrecognized API fields.
#[derive(Clone)]
pub struct RawResponse {
    /// HTTP response status.
    pub status: StatusCode,
    /// Original response headers.
    pub headers: HeaderMap,
    /// Original response bytes, retained without rewriting the JSON.
    pub body: Bytes,
}

impl RawResponse {
    /// The `x-typesafe-request-id` header, when present and valid UTF-8.
    pub fn request_id(&self) -> Option<&str> {
        self.headers
            .get("x-typesafe-request-id")
            .and_then(|value| value.to_str().ok())
    }

    /// Decode the complete response body, including unknown API fields.
    pub fn json(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    /// Read the body as UTF-8, replacing invalid byte sequences.
    pub fn text(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.body)
    }
}

impl fmt::Debug for RawResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RawResponse")
            .field("status", &self.status)
            .field("request_id", &self.request_id())
            .field("body_bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// A yes/no answer, expressed as the probability of yes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoulAnswer {
    pub noul: f64,
}

/// The selected label, its confidence, and the probability of each label.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChoiceAnswer {
    pub choice: String,
    pub confidence: f64,
    pub probabilities: BTreeMap<String, f64>,
}

/// An expected score, which may fall between integer rubric levels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScoreAnswer {
    pub score: f64,
    pub confidence: f64,
    /// JSON string keys are converted to integer score levels on parsing.
    pub legend: BTreeMap<i64, Value>,
    pub probabilities: BTreeMap<i64, f64>,
}

/// A box's edges as fractions of the image's height (`top`, `bottom`) and width
/// (`left`, `right`), from zero to one.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoxCoordinates {
    /// Top edge, as a fraction of the image height from the top.
    pub top: f64,
    /// Bottom edge, as a fraction of the image height from the top.
    pub bottom: f64,
    /// Left edge, as a fraction of the image width from the left.
    pub left: f64,
    /// Right edge, as a fraction of the image width from the left.
    pub right: f64,
}

/// A located box with its confidence.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoxAnswer {
    /// The located box. This is the `box` field of the API response, renamed
    /// because `box` is a reserved word in Rust.
    #[serde(rename = "box")]
    pub coordinates: BoxCoordinates,
    /// Confidence from zero to one, or `None` when the model does not provide it.
    pub confidence: Option<f64>,
}

/// An answer identified by its `type` discriminator in the API response.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Answer {
    Noul(NoulAnswer),
    Choice(ChoiceAnswer),
    Score(ScoreAnswer),
    Box(BoxAnswer),
}

impl Answer {
    pub fn as_noul(&self) -> Option<&NoulAnswer> {
        match self {
            Self::Noul(answer) => Some(answer),
            _ => None,
        }
    }

    pub fn as_choice(&self) -> Option<&ChoiceAnswer> {
        match self {
            Self::Choice(answer) => Some(answer),
            _ => None,
        }
    }

    pub fn as_score(&self) -> Option<&ScoreAnswer> {
        match self {
            Self::Score(answer) => Some(answer),
            _ => None,
        }
    }

    pub fn as_box(&self) -> Option<&BoxAnswer> {
        match self {
            Self::Box(answer) => Some(answer),
            _ => None,
        }
    }
}

/// Token counts, when reported by the API.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

/// Answers keyed by question name, together with model and token usage metadata.
#[derive(Clone, Debug, Serialize)]
pub struct SystemOneResponse {
    pub model: String,
    pub usage: Usage,
    pub answers: BTreeMap<String, Answer>,
    #[serde(skip)]
    pub raw_http_response: RawResponse,
}

impl SystemOneResponse {
    /// Parse an HTTP response, skipping future answer types while retaining the raw body.
    /// Non-2xx statuses produce an API error before response validation.
    pub fn from_raw(raw: RawResponse) -> Result<Self, Error> {
        Self::from_raw_with_log_level(raw, log::LevelFilter::Warn)
    }

    pub(crate) fn from_raw_with_log_level(
        raw: RawResponse,
        log_level: log::LevelFilter,
    ) -> Result<Self, Error> {
        let body = parse_response_body(&raw)?;
        let model = required(&body, "model", "model", &raw)?;
        let usage_body = body
            .get("usage")
            .filter(|value| value.is_object())
            .ok_or_else(|| invalid_response(&raw, "usage"))?;
        let usage = Usage {
            input_tokens: optional(usage_body, "input_tokens", "usage.input_tokens", &raw)?,
            output_tokens: optional(usage_body, "output_tokens", "usage.output_tokens", &raw)?,
        };
        let answer_bodies = body
            .get("answers")
            .and_then(Value::as_object)
            .ok_or_else(|| invalid_response(&raw, "answers"))?;
        let mut answers = BTreeMap::new();
        for (name, value) in answer_bodies {
            let prefix = format!("answers.{name}");
            let kind: String = required(value, "type", &format!("{prefix}.type"), &raw)?;
            let answer = match kind.as_str() {
                "noul" => Answer::Noul(NoulAnswer {
                    noul: required(value, "noul", &format!("{prefix}.noul"), &raw)?,
                }),
                "choice" => Answer::Choice(ChoiceAnswer {
                    choice: required(value, "choice", &format!("{prefix}.choice"), &raw)?,
                    confidence: required(
                        value,
                        "confidence",
                        &format!("{prefix}.confidence"),
                        &raw,
                    )?,
                    probabilities: required(
                        value,
                        "probabilities",
                        &format!("{prefix}.probabilities"),
                        &raw,
                    )?,
                }),
                "score" => Answer::Score(ScoreAnswer {
                    score: required(value, "score", &format!("{prefix}.score"), &raw)?,
                    confidence: required(
                        value,
                        "confidence",
                        &format!("{prefix}.confidence"),
                        &raw,
                    )?,
                    legend: required(value, "legend", &format!("{prefix}.legend"), &raw)?,
                    probabilities: required(
                        value,
                        "probabilities",
                        &format!("{prefix}.probabilities"),
                        &raw,
                    )?,
                }),
                "box" => Answer::Box(BoxAnswer {
                    coordinates: required(value, "box", &format!("{prefix}.box"), &raw)?,
                    // Required but nullable: the model may not provide a confidence.
                    confidence: required(
                        value,
                        "confidence",
                        &format!("{prefix}.confidence"),
                        &raw,
                    )?,
                }),
                _ => {
                    if log_level >= log::LevelFilter::Warn {
                        log::warn!(target: "typesafe_ai_rs", "Ignoring answer {name:?} with unrecognized type {kind:?}");
                    }
                    continue;
                }
            };
            answers.insert(name.clone(), answer);
        }
        Ok(Self {
            model,
            usage,
            answers,
            raw_http_response: raw,
        })
    }

    pub fn request_id(&self) -> Option<&str> {
        self.raw_http_response.request_id()
    }

    /// Borrow all yes/no answers without cloning their contents.
    pub fn nouls(&self) -> BTreeMap<&str, &NoulAnswer> {
        self.answers
            .iter()
            .filter_map(|(name, answer)| answer.as_noul().map(|answer| (name.as_str(), answer)))
            .collect()
    }

    pub fn choices(&self) -> BTreeMap<&str, &ChoiceAnswer> {
        self.answers
            .iter()
            .filter_map(|(name, answer)| answer.as_choice().map(|answer| (name.as_str(), answer)))
            .collect()
    }

    pub fn scores(&self) -> BTreeMap<&str, &ScoreAnswer> {
        self.answers
            .iter()
            .filter_map(|(name, answer)| answer.as_score().map(|answer| (name.as_str(), answer)))
            .collect()
    }

    pub fn boxes(&self) -> BTreeMap<&str, &BoxAnswer> {
        self.answers
            .iter()
            .filter_map(|(name, answer)| answer.as_box().map(|answer| (name.as_str(), answer)))
            .collect()
    }

    /// Deserialize the response's `answers` into your own type, with one field per
    /// question name, for compile-time checked access to each answer.
    ///
    /// This reads the original response body, so fields can use the SDK's answer
    /// types or your own, including for answer types this SDK does not model.
    /// A mismatch is an [`Error::ResponseValidation`] locating the invalid field.
    ///
    /// ```
    /// use serde::Deserialize;
    /// use typesafe_ai_rs::{ChoiceAnswer, Error, NoulAnswer, SystemOneResponse};
    ///
    /// #[derive(Deserialize)]
    /// struct Triage {
    ///     billing: NoulAnswer,
    ///     tone: ChoiceAnswer,
    /// }
    ///
    /// fn triage(response: &SystemOneResponse) -> Result<Triage, Error> {
    ///     response.answers_as()
    /// }
    /// ```
    pub fn answers_as<T: DeserializeOwned>(&self) -> Result<T, Error> {
        let raw = &self.raw_http_response;
        let body = raw.json().map_err(|_| invalid_response(raw, "$"))?;
        let answers = body
            .get("answers")
            .ok_or_else(|| invalid_response(raw, "answers"))?;
        serde_path_to_error::deserialize(answers)
            .map_err(|error| invalid_response(raw, &field_path("answers", error.path())))
    }
}

/// Decode a successful response body as a caller-defined type.
pub(crate) fn decode_as<T: DeserializeOwned>(raw: RawResponse) -> Result<T, Error> {
    let mut deserializer = serde_json::Deserializer::from_slice(&raw.body);
    let decoded = match serde_path_to_error::deserialize(&mut deserializer) {
        Ok(decoded) => decoded,
        Err(error) => return Err(invalid_response(&raw, &field_path("", error.path()))),
    };
    // Like `serde_json::from_slice`, reject anything after the JSON value.
    if deserializer.end().is_err() {
        return Err(invalid_response(&raw, "$"));
    }
    Ok(decoded)
}

/// Join a serde path, such as `tone.choice` or `models[1].name`, onto a prefix.
/// The root of the response body is `$`.
fn field_path(prefix: &str, path: &serde_path_to_error::Path) -> String {
    let path = path.to_string();
    match (prefix, path.as_str()) {
        ("", ".") => "$".into(),
        (prefix, ".") => prefix.into(),
        ("", path) => path.into(),
        (prefix, path) if path.starts_with('[') => format!("{prefix}{path}"),
        (prefix, path) => format!("{prefix}.{path}"),
    }
}

/// Metadata for an available model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCard {
    pub name: String,
    pub description: String,
    pub release_date: String,
}

/// The Python SDK calls model cards `ModelMetadata`.
pub type ModelMetadata = ModelCard;

/// Models available to the account, with raw HTTP metadata.
#[derive(Clone, Debug, Serialize)]
pub struct ListModelsResponse {
    pub models: Vec<ModelCard>,
    #[serde(skip)]
    pub raw_http_response: RawResponse,
}

impl ListModelsResponse {
    /// Parse a model list and retain HTTP metadata. Non-2xx statuses are errors.
    pub fn from_raw(raw: RawResponse) -> Result<Self, Error> {
        let body = parse_response_body(&raw)?;
        let model_bodies = body
            .get("models")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid_response(&raw, "models"))?;
        let mut models = Vec::with_capacity(model_bodies.len());
        for (index, value) in model_bodies.iter().enumerate() {
            models.push(ModelCard {
                name: required(value, "name", &format!("models[{index}].name"), &raw)?,
                description: required(
                    value,
                    "description",
                    &format!("models[{index}].description"),
                    &raw,
                )?,
                release_date: required(
                    value,
                    "release_date",
                    &format!("models[{index}].release_date"),
                    &raw,
                )?,
            });
        }
        Ok(Self {
            models,
            raw_http_response: raw,
        })
    }

    pub fn request_id(&self) -> Option<&str> {
        self.raw_http_response.request_id()
    }
}

fn parse_response_body(raw: &RawResponse) -> Result<Value, Error> {
    if !raw.status.is_success() {
        let body = if raw.body.is_empty() {
            Value::Null
        } else {
            raw.json()
                .unwrap_or_else(|_| Value::String(raw.text().into_owned()))
        };
        return Err(crate::ApiError::new(raw.status, body, raw.headers.clone(), None).into());
    }
    raw.json().map_err(|_| invalid_response(raw, "$"))
}

fn required<T: DeserializeOwned>(
    body: &Value,
    key: &str,
    path: &str,
    raw: &RawResponse,
) -> Result<T, Error> {
    let value = body.get(key).ok_or_else(|| invalid_response(raw, path))?;
    serde_json::from_value(value.clone()).map_err(|_| invalid_response(raw, path))
}

fn optional<T: DeserializeOwned>(
    body: &Value,
    key: &str,
    path: &str,
    raw: &RawResponse,
) -> Result<Option<T>, Error> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|_| invalid_response(raw, path)),
    }
}

fn invalid_response(raw: &RawResponse, field_path: &str) -> Error {
    Error::ResponseValidation {
        field_path: field_path.into(),
        response: Box::new(raw.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn raw(body: Value) -> RawResponse {
        let mut headers = HeaderMap::new();
        headers.insert("x-typesafe-request-id", "req-42".parse().unwrap());
        RawResponse {
            status: StatusCode::OK,
            headers,
            body: serde_json::to_vec(&body).unwrap().into(),
        }
    }

    #[test]
    fn questions_preserve_omitted_null_and_nested_fields() {
        let request = SystemOneRequest::new(
            json!({"note": null}),
            [
                (
                    "omitted",
                    Question::from(Noul::default().criteria([("true", "spam")])),
                ),
                (
                    "explicit",
                    Noul::new(Value::Null)
                        .criteria([("true", json!("spam")), ("false", Value::Null)])
                        .into(),
                ),
                ("null_criteria", Noul::new("Spam?").null_criteria().into()),
                ("box", BoxQuestion::default().into()),
                (
                    "box_instructions",
                    BoxQuestion::new(json!(["The", null])).into(),
                ),
                (
                    "choice",
                    Choice::new([("yes", json!({"example": [null, true]}))]).into(),
                ),
                (
                    "score",
                    Score::new([Value::Null, json!(["high", {"note": null}])]).into(),
                ),
                ("future", json!({"type": "future", "custom": null}).into()),
            ],
        )
        .extra_body([("custom", Value::Null)]);
        assert_eq!(
            request.prepare("jev-latest").unwrap(),
            json!({
                "state": {"note": null},
                "model": "jev-latest",
                "custom": null,
                "questions": {
                    "omitted": {"type": "noul", "criteria": {"true": "spam"}},
                    "explicit": {"type": "noul", "instructions": null, "criteria": {"true": "spam", "false": null}},
                    "null_criteria": {"type": "noul", "instructions": "Spam?", "criteria": null},
                    "box": {"type": "box"},
                    "box_instructions": {"type": "box", "instructions": ["The", null]},
                    "choice": {"type": "choice", "criteria": {"yes": {"example": [null, true]}}},
                    "score": {"type": "score", "criteria": [null, ["high", {"note": null}]]},
                    "future": {"type": "future", "custom": null}
                }
            })
        );
    }

    #[test]
    fn invalid_question_structure_is_rejected_before_transport() {
        for question in [
            json!({}),
            json!({"type": ""}),
            json!({"type": 2}),
            json!({"type": "choice"}),
            json!({"type": "choice", "criteria": []}),
            json!({"type": "choice", "criteria": {}}),
            json!({"type": "score", "criteria": []}),
            json!({"type": "score", "criteria": {"0": "bad"}}),
            json!({"type": "noul"}),
            json!({"type": "noul", "instructions": null, "criteria": {}}),
            json!({"type": "noul", "criteria": {"true": null, "false": null}}),
            json!({"type": "noul", "instructions": "Spam?", "criteria": "spam"}),
            Value::Null,
        ] {
            assert!(
                matches!(
                    SystemOneRequest::new("state", [("q", question.clone())]).prepare("model"),
                    Err(Error::InvalidRequest(_))
                ),
                "{question} was accepted"
            );
        }
        for question in [
            Question::from(Noul::default()),
            Noul::new(Value::Null).null_criteria().into(),
            Choice::new(std::iter::empty::<(&str, Value)>()).into(),
        ] {
            assert!(SystemOneRequest::new("state", [("q", question)])
                .prepare("model")
                .is_err());
        }
        // Empty instructions are still instructions, and unknown types are left to the API.
        for question in [
            json!({"type": "noul", "instructions": "", "criteria": {}}),
            json!({"type": "noul", "instructions": [], "criteria": {"true": null}}),
            json!({"type": "box"}),
            json!({"type": "future", "criteria": []}),
        ] {
            assert!(SystemOneRequest::new("state", [("q", question)])
                .prepare("model")
                .is_ok());
        }
        assert!(SystemOneRequest::new("state", Questions::new())
            .prepare("model")
            .is_err());
        // A null state is rejected, though `extra_body` can still replace the state.
        let question = [("q", Noul::new("Spam?"))];
        assert!(matches!(
            SystemOneRequest::new(Value::Null, question.clone()).prepare("model"),
            Err(Error::InvalidRequest(message)) if message == "State is required."
        ));
        assert!(SystemOneRequest::new("state", question)
            .extra_body([("state", Value::Null)])
            .prepare("model")
            .is_ok());
        assert!(
            SystemOneRequest::new("state", [("q", Score::new(["only"]))])
                .prepare("model")
                .is_ok()
        );
    }

    #[test]
    fn model_override_and_extra_body_follow_python_merge_semantics() {
        let request = SystemOneRequest::new("state", [("q", Noul::new("question"))])
            .model("override")
            .extra_body([("model", json!("extra")), ("state", Value::Null)]);
        let body = request.prepare("default").unwrap();
        assert_eq!(body["model"], "extra");
        assert!(body["state"].is_null());
    }

    #[test]
    fn typed_answers_preserve_score_levels_and_raw_unknown_answers() {
        let body = json!({"model": "test", "usage": {"input_tokens": 2, "billing_units": 7}, "answers": {
            "spam": {"type": "noul", "noul": 0.9},
            "tone": {"type": "choice", "choice": "calm", "confidence": 0.8, "probabilities": {"calm": 0.8}},
            "quality": {"type": "score", "score": 0.4, "confidence": 0.8,
                "legend": {"0": {"examples": ["low", null]}, "1": null}, "probabilities": {"0": 0.6, "1": 0.4}},
            "dog": {"type": "box", "box": {"top": 0.1, "bottom": 0.6, "left": 0.25, "right": 0.75},
                "confidence": 0.9, "extra": {"k": [1.0]}},
            "cat": {"type": "box", "box": {"top": 0.0, "bottom": 1.0, "left": 0.0, "right": 1.0}, "confidence": null},
            "future": {"type": "aurora", "value": 3}
        }});
        let response = SystemOneResponse::from_raw(raw(body.clone())).unwrap();
        assert_eq!(response.request_id(), Some("req-42"));
        let boxes = response.boxes();
        assert_eq!(boxes.len(), 2);
        assert_eq!(
            boxes["dog"].coordinates,
            BoxCoordinates {
                top: 0.1,
                bottom: 0.6,
                left: 0.25,
                right: 0.75
            }
        );
        assert_eq!(boxes["dog"].confidence, Some(0.9));
        assert_eq!(boxes["cat"].confidence, None);
        assert_eq!(response.answers["dog"].as_box(), Some(boxes["dog"]));
        assert!(response.answers["dog"].as_noul().is_none());
        assert_eq!(
            serde_json::to_value(&response).unwrap()["answers"]["cat"],
            json!({"type": "box", "box": {"top": 0.0, "bottom": 1.0, "left": 0.0, "right": 1.0}, "confidence": null})
        );
        assert_eq!(response.nouls()["spam"].noul, 0.9);
        assert_eq!(response.choices()["tone"].choice, "calm");
        assert_eq!(response.scores()["quality"].probabilities[&1], 0.4);
        assert_eq!(
            response.scores()["quality"].legend[&0],
            json!({"examples": ["low", null]})
        );
        assert_eq!(response.usage.output_tokens, None);
        assert!(!response.answers.contains_key("future"));
        assert_eq!(response.raw_http_response.json().unwrap(), body);
        let exported = serde_json::to_value(&response).unwrap();
        assert!(exported.get("raw_http_response").is_none());
        assert_eq!(exported["answers"]["spam"]["type"], "noul");
        assert!(exported["usage"].get("billing_units").is_none());
    }

    #[test]
    fn malformed_responses_report_field_paths_and_keep_http_metadata() {
        for (answers, path) in [
            (json!({"n": {"type": "noul"}}), "answers.n.noul"),
            (
                json!({"c": {"type": "choice", "choice": "a", "probabilities": {}}}),
                "answers.c.confidence",
            ),
            (
                json!({"s": {"type": "score", "score": 1, "confidence": 1, "legend": {"x": "bad"}, "probabilities": {}}}),
                "answers.s.legend",
            ),
            (json!({"n": "not an object"}), "answers.n.type"),
            (
                json!({"b": {"type": "box", "box": {"top": 0.1, "bottom": 0.6, "left": 0.2}, "confidence": 0.9}}),
                "answers.b.box",
            ),
            (
                json!({"b": {"type": "box", "box": {"top": 0.1, "bottom": 0.6, "left": 0.2, "right": 0.7}}}),
                "answers.b.confidence",
            ),
        ] {
            let error = SystemOneResponse::from_raw(raw(
                json!({"model": "test", "usage": {}, "answers": answers}),
            ))
            .unwrap_err();
            match error {
                Error::ResponseValidation {
                    field_path,
                    response,
                } => {
                    assert_eq!(field_path, path);
                    assert_eq!(response.request_id(), Some("req-42"));
                }
                error => panic!("unexpected error: {error}"),
            }
        }
    }

    fn field_path<T: std::fmt::Debug>(result: Result<T, Error>) -> String {
        match result {
            Err(Error::ResponseValidation {
                field_path,
                response,
            }) => {
                assert_eq!(response.request_id(), Some("req-42"));
                field_path
            }
            other => panic!("expected a response validation error, got {other:?}"),
        }
    }

    #[test]
    fn answers_deserialize_into_caller_types_and_locate_invalid_fields() {
        #[derive(Debug, Deserialize)]
        struct Tone {
            choice: String,
            probabilities: BTreeMap<String, f64>,
        }
        #[derive(Debug, Deserialize)]
        struct Known {
            spam: NoulAnswer,
            tone: Tone,
            quality: ScoreAnswer,
            missing: Option<NoulAnswer>,
            future: Value,
        }
        #[derive(Debug, Deserialize)]
        struct WrongType {
            #[allow(dead_code)]
            spam: ChoiceAnswer,
        }
        #[derive(Debug, Deserialize)]
        struct WrongValue {
            #[allow(dead_code)]
            tone: BTreeMap<String, f64>,
        }
        let response = SystemOneResponse::from_raw(raw(json!({
            "model": "test", "usage": {},
            "answers": {
                "spam": {"type": "noul", "noul": 0.98, "explanation": "spammy"},
                "tone": {"type": "choice", "choice": "friendly", "confidence": 0.9,
                    "probabilities": {"friendly": 0.9, "hostile": 0.1}},
                "quality": {"type": "score", "score": 1.7, "confidence": 0.8,
                    "legend": {"0": "bad", "2": "good"}, "probabilities": {"0": 0.2, "2": 0.8}},
                "future": {"type": "aurora", "value": 3}
            }
        })))
        .unwrap();
        let known: Known = response.answers_as().unwrap();
        assert_eq!(known.spam.noul, 0.98);
        assert_eq!(known.tone.choice, "friendly");
        assert_eq!(known.tone.probabilities["hostile"], 0.1);
        assert_eq!(known.quality.legend[&2], "good");
        assert!(known.missing.is_none());
        // Answer types the SDK skips remain available to caller-defined types.
        assert_eq!(known.future["value"], 3);
        assert!(!response.answers.contains_key("future"));
        // serde reports a missing field at the object that lacks it.
        assert_eq!(
            field_path(response.answers_as::<WrongType>()),
            "answers.spam"
        );
        assert_eq!(
            field_path(response.answers_as::<WrongValue>()),
            "answers.tone.choice"
        );
        assert_eq!(field_path(response.answers_as::<Vec<Value>>()), "answers");
    }

    #[test]
    fn whole_responses_decode_as_caller_types_and_locate_invalid_fields() {
        #[derive(Debug, Deserialize)]
        struct KnownAnswers {
            spam: NoulAnswer,
        }
        #[derive(Debug, Deserialize)]
        struct KnownResponse {
            model: String,
            answers: KnownAnswers,
        }
        // Unlike `SystemOneResponse`, a caller-defined type decides what is required.
        let known: KnownResponse = decode_as(raw(
            json!({"model": "test", "answers": {"spam": {"type": "noul", "noul": 0.98}}}),
        ))
        .unwrap();
        assert_eq!(known.model, "test");
        assert_eq!(known.answers.spam.noul, 0.98);
        assert_eq!(
            field_path(decode_as::<KnownResponse>(raw(
                json!({"model": "test", "answers": {"spam": {"type": "noul", "noul": "0.98"}}})
            ))),
            "answers.spam.noul"
        );
        assert_eq!(
            field_path(decode_as::<Vec<ModelCard>>(raw(json!([
                {"name": "a", "description": "A", "release_date": "2026-09-14"},
                {"name": 2, "description": "B", "release_date": "2026-09-14"}
            ])))),
            "[1].name"
        );
        let mut malformed = raw(json!({}));
        for body in [
            "not json",
            "{\"model\": \"test\", \"answers\": {\"spam\": {\"noul\": 1}}} trailing",
        ] {
            malformed.body = body.into();
            assert_eq!(
                field_path(decode_as::<KnownResponse>(malformed.clone())),
                "$"
            );
        }
    }

    fn encoded(request: &SystemOneRequest, client_attached: &[Image]) -> (Value, Vec<String>) {
        let encoded = request.encode("model", client_attached).unwrap();
        (
            serde_json::from_slice(&encoded.json).unwrap(),
            encoded.assets.into_iter().map(|(name, _)| name).collect(),
        )
    }

    #[test]
    fn requests_send_named_assets_and_attached_images_they_reference() {
        let questions = [("q", Noul::new("Is it damaged?"))];
        let (photo, listing, unused) = (
            Image::from_bytes(b"a".as_slice()),
            Image::from_bytes(b"b".as_slice()),
            Image::from_bytes(b"c".as_slice()),
        );

        // Without assets the body is plain JSON with no `assets` field.
        let (body, pending) = encoded(&SystemOneRequest::new("text", questions.clone()), &[]);
        assert!(body.get("assets").is_none());
        assert!(pending.is_empty());

        // A named asset is always sent; attached images only when referenced.
        let request =
            SystemOneRequest::new(json!(["Compare <photo> with", listing]), questions.clone())
                .asset("<photo>", &unused)
                .asset("<photo>", &photo)
                .attach(&listing)
                .attach(&unused);
        let (body, pending) = encoded(&request, &[]);
        assert_eq!(pending, ["<photo>", listing.reference()]);
        assert_eq!(
            body["state"],
            json!(["Compare <photo> with", listing.reference()])
        );
        assert_eq!(
            body["assets"],
            json!({
                "<photo>": {"type": "image", "part": "asset-0"},
                listing.reference(): {"type": "image", "part": "asset-1"},
            })
        );
        // The public JSON form does not include the upload parts.
        assert!(request.prepare("model").unwrap().get("assets").is_none());
        assert!(serde_json::to_value(&request)
            .unwrap()
            .get("assets")
            .is_none());

        // An unattached image is sent as text; a client attachment makes it an asset.
        let request =
            SystemOneRequest::new("text", [("q", Noul::new(format!("Is {photo} damaged?")))]);
        assert!(encoded(&request, &[]).1.is_empty());
        let (body, pending) = encoded(&request, &[unused.clone(), photo.clone()]);
        assert_eq!(pending, [photo.reference()]);
        assert_eq!(
            body["questions"]["q"]["instructions"],
            format!("Is {photo} damaged?")
        );
    }

    #[test]
    fn extra_body_assets_replace_the_sdk_assets() {
        let photo = Image::from_path("missing.png");
        for assets in [
            Value::Null,
            json!({}),
            json!({"<photo>": {"type": "image"}}),
        ] {
            let request = SystemOneRequest::new(&photo, [("q", Noul::new("Is it damaged?"))])
                .asset("<photo>", &photo)
                .attach(&photo)
                .extra_body([("assets", assets.clone())]);
            let (body, pending) = encoded(&request, &[]);
            assert!(pending.is_empty());
            assert_eq!(body["assets"], assets);
            assert_eq!(body["state"], "<photo>");
        }
        // Without a name, the image keeps its reference.
        let request = SystemOneRequest::new(&photo, [("q", Noul::new("Is it damaged?"))])
            .attach(&photo)
            .extra_body([("assets", json!({}))]);
        assert_eq!(encoded(&request, &[]).0["state"], photo.reference());
    }

    #[test]
    fn named_images_placed_in_content_are_sent_once_under_their_alias() {
        let (photo, other) = (
            Image::from_bytes(b"a".as_slice()),
            Image::from_bytes(b"b".as_slice()),
        );
        let request = SystemOneRequest::new(
            json!(["Compare <photo> with", photo, {"nested": [photo, other]}]),
            [
                (
                    "q",
                    Question::from(Noul::new(json!(["Is it damaged?", photo]))),
                ),
                (
                    "c",
                    Choice::new([("same", &photo), ("other", &other)]).into(),
                ),
            ],
        )
        .asset("<photo>", &photo)
        .asset("<again>", &photo)
        .attach(&other);
        let (body, pending) = encoded(&request, &[]);
        // The first alias stands in for the image; other images keep their reference.
        assert_eq!(pending, ["<photo>", "<again>", other.reference()]);
        assert_eq!(
            body["state"],
            json!(["Compare <photo> with", "<photo>", {"nested": ["<photo>", other.reference()]}])
        );
        assert_eq!(
            body["questions"]["q"]["instructions"],
            json!(["Is it damaged?", "<photo>"])
        );
        assert_eq!(
            body["questions"]["c"]["criteria"],
            json!({"same": "<photo>", "other": other.reference()})
        );
        assert_eq!(request.prepare("model").unwrap()["state"], body["state"]);
    }

    #[test]
    fn model_list_errors_identify_the_nested_missing_field() {
        let error = ListModelsResponse::from_raw(raw(json!({"models": [
            {"name": "test", "description": "Test", "release_date": "2026-09-14"},
            {"name": "test", "release_date": "2026-09-14"}
        ]})))
        .unwrap_err();
        match error {
            Error::ResponseValidation { field_path, .. } => {
                assert_eq!(field_path, "models[1].description")
            }
            error => panic!("unexpected error: {error}"),
        }
    }

    #[test]
    fn public_parsers_reject_error_statuses_even_with_success_shaped_bodies() {
        let mut response = raw(json!({"model": "test", "usage": {}, "answers": {}, "models": []}));
        response.status = StatusCode::BAD_REQUEST;
        for error in [
            SystemOneResponse::from_raw(response.clone()).unwrap_err(),
            ListModelsResponse::from_raw(response).unwrap_err(),
        ] {
            assert!(matches!(error, Error::Api(_)));
            assert_eq!(error.status(), Some(StatusCode::BAD_REQUEST));
            assert_eq!(error.request_id(), Some("req-42"));
        }
    }
}
