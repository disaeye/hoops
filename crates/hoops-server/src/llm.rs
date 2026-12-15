//! Multi-protocol decision model gateway, persistent configuration store,
//! and `hoops_core::DecisionProvider` implementation.
//!
//! Supported protocols:
//! - `systemone`: TypeSafe / Jev / Bailian / Ollama / vLLM / SGLang `POST /v1/systemone`
//! - `openai`: OpenAI Chat Completions `POST /v1/chat/completions` (structured JSON)
//! - `openai_decisions`: OpenAI Decisions `POST /v1/decisions`
//! - `gemini`: Google Gemini `POST /v1beta/models/{model}:generateContent` (JSON mode)
//! - `anthropic`: Anthropic Messages `POST /v1/messages` (forced `tool_use`)
//! - `openai_compatible`: Generic OpenAI-compatible gateway

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use hoops_core::decision::TeamSide;
use hoops_core::{
    CourtObservation, DecisionInput, DecisionKind, DecisionOutput, DecisionProvider,
    DecisionProviderError, DecisionSource, LegalAction, ObservedPlayer,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelProtocol {
    Systemone,
    Openai,
    OpenaiDecisions,
    Gemini,
    Anthropic,
    OpenaiCompatible,
}

impl ModelProtocol {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Systemone => "systemone",
            Self::Openai => "openai",
            Self::OpenaiDecisions => "openai_decisions",
            Self::Gemini => "gemini",
            Self::Anthropic => "anthropic",
            Self::OpenaiCompatible => "openai_compatible",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelProfileConfig {
    pub id: String,
    pub name: String,
    pub protocol: ModelProtocol,
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    pub model_id: String,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_temperature")]
    pub temperature: f32,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    #[serde(default)]
    pub extra_headers: BTreeMap<String, String>,
}

fn default_timeout_ms() -> u64 {
    8_000
}

fn default_temperature() -> f32 {
    0.15
}

fn default_max_tokens() -> u32 {
    256
}

/// Safe public representation returned by REST APIs (never leaks raw API key).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelProfilePublic {
    pub id: String,
    pub name: String,
    pub protocol: ModelProtocol,
    pub base_url: String,
    pub has_api_key: bool,
    pub api_key_masked: String,
    pub model_id: String,
    pub timeout_ms: u64,
    pub temperature: f32,
    pub max_tokens: u32,
    pub extra_headers: BTreeMap<String, String>,
}

impl ModelProfileConfig {
    pub fn to_public(&self) -> ModelProfilePublic {
        ModelProfilePublic {
            id: self.id.clone(),
            name: self.name.clone(),
            protocol: self.protocol,
            base_url: self.base_url.clone(),
            has_api_key: !self.api_key.trim().is_empty(),
            api_key_masked: mask_api_key(&self.api_key),
            model_id: self.model_id.clone(),
            timeout_ms: self.timeout_ms,
            temperature: self.temperature,
            max_tokens: self.max_tokens,
            extra_headers: self.extra_headers.clone(),
        }
    }
}

pub fn mask_api_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "****".to_string();
    }
    let prefix: String = chars[..4].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}****{suffix}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelTestResult {
    pub ok: bool,
    pub protocol: ModelProtocol,
    pub endpoint_url: String,
    pub model_id: String,
    pub http_status: Option<u16>,
    pub latency_ms: u64,
    pub selected_action: Option<String>,
    pub confidence: Option<f64>,
    pub probabilities: Option<BTreeMap<String, f64>>,
    pub rationale: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub error: Option<String>,
}

/// Persistent thread-safe store for configured decision model profiles.
pub struct ModelStore {
    path: PathBuf,
    profiles: RwLock<BTreeMap<String, ModelProfileConfig>>,
}

impl ModelStore {
    pub fn open(data_dir: &Path) -> Self {
        let path = data_dir.join("models.json");
        let profiles = if let Ok(raw) = std::fs::read_to_string(&path) {
            serde_json::from_str::<Vec<ModelProfileConfig>>(&raw)
                .unwrap_or_default()
                .into_iter()
                .map(|p| (p.id.clone(), p))
                .collect()
        } else {
            BTreeMap::new()
        };
        Self {
            path,
            profiles: RwLock::new(profiles),
        }
    }

    pub fn list_public(&self) -> Vec<ModelProfilePublic> {
        self.profiles
            .read()
            .unwrap()
            .values()
            .map(ModelProfileConfig::to_public)
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<ModelProfileConfig> {
        self.profiles.read().unwrap().get(id).cloned()
    }

    pub fn upsert(&self, mut config: ModelProfileConfig) -> Result<ModelProfilePublic, String> {
        if config.name.trim().is_empty() {
            return Err("name is required".to_string());
        }
        if config.base_url.trim().is_empty() {
            return Err("base_url is required".to_string());
        }
        if config.model_id.trim().is_empty() {
            return Err("model_id is required".to_string());
        }
        if config.id.trim().is_empty() {
            config.id = format!("model_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        }
        config.timeout_ms = config.timeout_ms.clamp(1_000, 120_000);
        config.max_tokens = config.max_tokens.clamp(32, 4096);

        let public = {
            let mut guard = self.profiles.write().unwrap();
            // Preserve existing API key on update if caller omitted it.
            if config.api_key.trim().is_empty() {
                if let Some(prev) = guard.get(&config.id) {
                    config.api_key = prev.api_key.clone();
                }
            }
            let pub_view = config.to_public();
            guard.insert(config.id.clone(), config);
            self.persist_locked(&guard)?;
            pub_view
        };
        Ok(public)
    }

    pub fn delete(&self, id: &str) -> Result<bool, String> {
        let mut guard = self.profiles.write().unwrap();
        let removed = guard.remove(id).is_some();
        if removed {
            self.persist_locked(&guard)?;
        }
        Ok(removed)
    }

    fn persist_locked(&self, map: &BTreeMap<String, ModelProfileConfig>) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let list: Vec<&ModelProfileConfig> = map.values().collect();
        let bytes = serde_json::to_vec_pretty(&list).map_err(|e| e.to_string())?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// Resolve the full HTTP endpoint URL for each supported protocol.
pub fn resolve_endpoint_url(config: &ModelProfileConfig) -> String {
    let base = config.base_url.trim().trim_end_matches('/');
    match config.protocol {
        ModelProtocol::Systemone => {
            if base.ends_with("/systemone") {
                base.to_string()
            } else if base.ends_with("/v1") {
                format!("{base}/systemone")
            } else {
                format!("{base}/v1/systemone")
            }
        }
        ModelProtocol::OpenaiDecisions => {
            if base.ends_with("/decisions") {
                base.to_string()
            } else if base.ends_with("/v1") {
                format!("{base}/decisions")
            } else {
                format!("{base}/v1/decisions")
            }
        }
        ModelProtocol::Openai | ModelProtocol::OpenaiCompatible => {
            if base.ends_with("/chat/completions") {
                base.to_string()
            } else if base.ends_with("/v1") {
                format!("{base}/chat/completions")
            } else {
                format!("{base}/v1/chat/completions")
            }
        }
        ModelProtocol::Gemini => {
            if base.contains(":generateContent") {
                base.to_string()
            } else if base.ends_with("/v1beta") || base.ends_with("/v1") {
                format!("{base}/models/{}:generateContent", config.model_id.trim())
            } else {
                format!(
                    "{base}/v1beta/models/{}:generateContent",
                    config.model_id.trim()
                )
            }
        }
        ModelProtocol::Anthropic => {
            if base.ends_with("/messages") {
                base.to_string()
            } else if base.ends_with("/v1") {
                format!("{base}/messages")
            } else {
                format!("{base}/v1/messages")
            }
        }
    }
}

/// Exhaustive per-domain tactical guidance included in model prompts.
/// Having no wildcard arm ensures adding a new `DecisionKind` fails to compile
/// in `hoops-server` until its model prompt guidance is explicitly wired.
pub const fn domain_guidance(kind: DecisionKind) -> &'static str {
    match kind {
        DecisionKind::PlayCall => "Select the offensive play call best suited to score, clock, and matchups.",
        DecisionKind::DefenseScheme => "Select the defensive coverage scheme best suited to opponent spacing and threats.",
        DecisionKind::Substitution => "Select the optimal active lineup substitution considering stamina, fouls, and matchups.",
        DecisionKind::GameManagement => "Select the coaching game-management action (timeout, challenge, or foul strategy).",
        DecisionKind::OnBallDecision => "Select the ball-handler action balancing shot quality, passing lanes, and shot clock.",
        DecisionKind::OffBallDecision => "Select the off-ball intent (spacing, cutting, screening, rolling/popping, or glass/transition).",
        DecisionKind::DefensiveDecision => "Select the defensive intent (pressure, screen coverage, help/rotation, closeout, contest, or box out).",
        DecisionKind::RefereeCall => "Adjudicate the subjective gray-zone contact or coach challenge based on rules and officiating strictness.",
    }
}

/// Build the protocol-specific JSON request payload from a sanitized `DecisionInput`.
pub fn build_protocol_payload(config: &ModelProfileConfig, input: &DecisionInput) -> Value {
    let clean = input.sanitized_for_model();
    match config.protocol {
        ModelProtocol::Systemone => {
            let mut criteria = serde_json::Map::new();
            for action in &clean.legal_actions {
                criteria.insert(action.id.clone(), Value::String(action.description.clone()));
            }
            json!({
                "model": config.model_id,
                "state": clean.observation,
                "questions": {
                    "action": {
                        "type": "choice",
                        "instructions": clean.instruction,
                        "criteria": Value::Object(criteria)
                    }
                }
            })
        }
        ModelProtocol::OpenaiDecisions => {
            let choices: Vec<Value> = clean
                .legal_actions
                .iter()
                .map(|a| {
                    json!({
                        "value": a.id,
                        "description": a.description
                    })
                })
                .collect();
            json!({
                "model": config.model_id,
                "input": serde_json::to_string(&clean.observation).unwrap_or_default(),
                "questions": [
                    {
                        "type": "choice",
                        "name": "action",
                        "instructions": clean.instruction,
                        "choices": choices
                    }
                ]
            })
        }
        ModelProtocol::Openai | ModelProtocol::OpenaiCompatible => {
            let allowed_ids: Vec<&str> =
                clean.legal_actions.iter().map(|a| a.id.as_str()).collect();
            let system_prompt = format!("You are a basketball tactical decision engine. {} Respond ONLY with a valid JSON object: {{\"action_id\": \"<one of legal_actions.id>\", \"rationale\": \"<short reason>\"}}.", domain_guidance(clean.kind));
            let user_prompt = serde_json::to_string(&clean).unwrap_or_default();
            json!({
                "model": config.model_id,
                "temperature": config.temperature,
                "max_tokens": config.max_tokens,
                "response_format": {
                    "type": "json_schema",
                    "json_schema": {
                        "name": "basketball_decision",
                        "strict": true,
                        "schema": {
                            "type": "object",
                            "properties": {
                                "action_id": { "type": "string", "enum": allowed_ids },
                                "rationale": { "type": "string" }
                            },
                            "required": ["action_id", "rationale"],
                            "additionalProperties": false
                        }
                    }
                },
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_prompt }
                ]
            })
        }
        ModelProtocol::Gemini => {
            let allowed_ids: Vec<&str> =
                clean.legal_actions.iter().map(|a| a.id.as_str()).collect();
            let prompt = format!(
                "You are a basketball tactical decision engine. Choose strictly one action_id from legal_actions and return JSON {{\"action_id\": string, \"rationale\": string}}.\nInput:\n{}",
                serde_json::to_string(&clean).unwrap_or_default()
            );
            json!({
                "contents": [
                    { "role": "user", "parts": [{ "text": prompt }] }
                ],
                "generationConfig": {
                    "temperature": config.temperature,
                    "maxOutputTokens": config.max_tokens,
                    "responseMimeType": "application/json",
                    "responseSchema": {
                        "type": "OBJECT",
                        "properties": {
                            "action_id": { "type": "STRING", "enum": allowed_ids },
                            "rationale": { "type": "STRING" }
                        },
                        "required": ["action_id", "rationale"]
                    }
                }
            })
        }
        ModelProtocol::Anthropic => {
            let allowed_ids: Vec<&str> =
                clean.legal_actions.iter().map(|a| a.id.as_str()).collect();
            let user_prompt = serde_json::to_string(&clean).unwrap_or_default();
            json!({
                "model": config.model_id,
                "max_tokens": config.max_tokens,
                "temperature": config.temperature,
                "system": "You are a basketball tactical decision engine. Always call emit_decision with a valid action_id from legal_actions.",
                "tools": [
                    {
                        "name": "emit_decision",
                        "description": "Emit the selected legal basketball action.",
                        "input_schema": {
                            "type": "object",
                            "properties": {
                                "action_id": { "type": "string", "enum": allowed_ids },
                                "rationale": { "type": "string" }
                            },
                            "required": ["action_id", "rationale"]
                        }
                    }
                ],
                "tool_choice": { "type": "tool", "name": "emit_decision" },
                "messages": [
                    { "role": "user", "content": user_prompt }
                ]
            })
        }
    }
}

pub struct ParsedModelDecision {
    pub action_id: String,
    pub confidence: Option<f64>,
    pub probabilities: Option<BTreeMap<String, f64>>,
    pub rationale: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

/// Parse the protocol-specific JSON response into a unified `ParsedModelDecision`.
pub fn parse_protocol_response(
    protocol: ModelProtocol,
    body: &Value,
) -> Result<ParsedModelDecision, String> {
    match protocol {
        ModelProtocol::Systemone => {
            let answer = body
                .get("answers")
                .and_then(|a| a.get("action"))
                .ok_or_else(|| "missing answers.action in SystemOne response".to_string())?;
            let action_id = answer
                .get("choice")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing answers.action.choice in SystemOne response".to_string())?
                .to_string();
            let confidence = answer.get("confidence").and_then(Value::as_f64);
            let probabilities = answer
                .get("probabilities")
                .and_then(Value::as_object)
                .map(|obj| {
                    obj.iter()
                        .filter_map(|(k, v)| v.as_f64().map(|p| (k.clone(), p)))
                        .collect()
                });
            let input_tokens = body
                .get("usage")
                .and_then(|u| u.get("input_tokens"))
                .and_then(Value::as_u64);
            let output_tokens = body
                .get("usage")
                .and_then(|u| u.get("output_tokens"))
                .and_then(Value::as_u64);
            Ok(ParsedModelDecision {
                action_id,
                confidence,
                probabilities,
                rationale: None,
                input_tokens,
                output_tokens,
            })
        }
        ModelProtocol::OpenaiDecisions => {
            let answer = body
                .get("answers")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .ok_or_else(|| "missing answers[0] in OpenAI Decisions response".to_string())?;
            let action_id = answer
                .get("choice")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing answers[0].choice".to_string())?
                .to_string();
            let confidence = answer.get("confidence").and_then(Value::as_f64);
            let probabilities = answer
                .get("probabilities")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let v = item.get("value").and_then(Value::as_str)?;
                            let p = item.get("probability").and_then(Value::as_f64)?;
                            Some((v.to_string(), p))
                        })
                        .collect()
                });
            let input_tokens = body
                .get("usage")
                .and_then(|u| u.get("input_tokens"))
                .and_then(Value::as_u64);
            Ok(ParsedModelDecision {
                action_id,
                confidence,
                probabilities,
                rationale: None,
                input_tokens,
                output_tokens: Some(0),
            })
        }
        ModelProtocol::Openai | ModelProtocol::OpenaiCompatible => {
            let content = body
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|c| c.get("message"))
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)
                .ok_or_else(|| "missing choices[0].message.content".to_string())?;
            let parsed = extract_json_object(content)?;
            let action_id = parsed
                .get("action_id")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing action_id in model JSON".to_string())?
                .to_string();
            let rationale = parsed
                .get("rationale")
                .and_then(Value::as_str)
                .map(str::to_string);
            let input_tokens = body
                .get("usage")
                .and_then(|u| u.get("prompt_tokens"))
                .and_then(Value::as_u64);
            let output_tokens = body
                .get("usage")
                .and_then(|u| u.get("completion_tokens"))
                .and_then(Value::as_u64);
            Ok(ParsedModelDecision {
                action_id,
                confidence: None,
                probabilities: None,
                rationale,
                input_tokens,
                output_tokens,
            })
        }
        ModelProtocol::Gemini => {
            let text = body
                .get("candidates")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|c| c.get("content"))
                .and_then(|c| c.get("parts"))
                .and_then(Value::as_array)
                .and_then(|parts| parts.first())
                .and_then(|p| p.get("text"))
                .and_then(Value::as_str)
                .ok_or_else(|| "missing candidates[0].content.parts[0].text".to_string())?;
            let parsed = extract_json_object(text)?;
            let action_id = parsed
                .get("action_id")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing action_id in Gemini JSON".to_string())?
                .to_string();
            let rationale = parsed
                .get("rationale")
                .and_then(Value::as_str)
                .map(str::to_string);
            let input_tokens = body
                .get("usageMetadata")
                .and_then(|u| u.get("promptTokenCount"))
                .and_then(Value::as_u64);
            let output_tokens = body
                .get("usageMetadata")
                .and_then(|u| u.get("candidatesTokenCount"))
                .and_then(Value::as_u64);
            Ok(ParsedModelDecision {
                action_id,
                confidence: None,
                probabilities: None,
                rationale,
                input_tokens,
                output_tokens,
            })
        }
        ModelProtocol::Anthropic => {
            let tool_input = body
                .get("content")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
                })
                .and_then(|block| block.get("input"))
                .ok_or_else(|| {
                    "missing tool_use content block in Anthropic response".to_string()
                })?;
            let action_id = tool_input
                .get("action_id")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing tool_use.input.action_id".to_string())?
                .to_string();
            let rationale = tool_input
                .get("rationale")
                .and_then(Value::as_str)
                .map(str::to_string);
            let input_tokens = body
                .get("usage")
                .and_then(|u| u.get("input_tokens"))
                .and_then(Value::as_u64);
            let output_tokens = body
                .get("usage")
                .and_then(|u| u.get("output_tokens"))
                .and_then(Value::as_u64);
            Ok(ParsedModelDecision {
                action_id,
                confidence: None,
                probabilities: None,
                rationale,
                input_tokens,
                output_tokens,
            })
        }
    }
}

fn extract_json_object(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Ok(v);
    }
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if start < end {
            return serde_json::from_str::<Value>(&trimmed[start..=end])
                .map_err(|e| format!("failed to parse JSON object: {e}"));
        }
    }
    Err(format!(
        "model response did not contain valid JSON: {trimmed}"
    ))
}

fn build_headers(config: &ModelProfileConfig) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let api_key = config.api_key.trim();
    if !api_key.is_empty() {
        match config.protocol {
            ModelProtocol::Gemini => {
                headers.insert(
                    HeaderName::from_static("x-goog-api-key"),
                    HeaderValue::from_str(api_key).map_err(|e| e.to_string())?,
                );
            }
            ModelProtocol::Anthropic => {
                headers.insert(
                    HeaderName::from_static("x-api-key"),
                    HeaderValue::from_str(api_key).map_err(|e| e.to_string())?,
                );
                headers.insert(
                    HeaderName::from_static("anthropic-version"),
                    HeaderValue::from_static("2023-06-01"),
                );
            }
            ModelProtocol::Systemone
            | ModelProtocol::Openai
            | ModelProtocol::OpenaiDecisions
            | ModelProtocol::OpenaiCompatible => {
                headers.insert(
                    AUTHORIZATION,
                    HeaderValue::from_str(&format!("Bearer {api_key}"))
                        .map_err(|e| e.to_string())?,
                );
            }
        }
    } else if config.protocol == ModelProtocol::Anthropic {
        headers.insert(
            HeaderName::from_static("anthropic-version"),
            HeaderValue::from_static("2023-06-01"),
        );
    }
    for (k, v) in &config.extra_headers {
        let name = HeaderName::from_bytes(k.as_bytes()).map_err(|e| e.to_string())?;
        let val = HeaderValue::from_str(v).map_err(|e| e.to_string())?;
        headers.insert(name, val);
    }
    Ok(headers)
}

/// Async call to an external decision model endpoint.
pub async fn call_decision_model(
    client: &reqwest::Client,
    config: &ModelProfileConfig,
    input: &DecisionInput,
) -> Result<(DecisionOutput, u16), (Option<u16>, u64, String)> {
    let url = resolve_endpoint_url(config);
    let headers = build_headers(config).map_err(|e| (None, 0, e))?;
    let payload = build_protocol_payload(config, input);
    let started = Instant::now();

    let resp = client
        .post(&url)
        .headers(headers)
        .timeout(Duration::from_millis(
            config.timeout_ms.clamp(1_000, 120_000),
        ))
        .json(&payload)
        .send()
        .await
        .map_err(|e| (None, started.elapsed().as_millis() as u64, e.to_string()))?;

    let status = resp.status().as_u16();
    let latency_ms = started.elapsed().as_millis() as u64;
    let text = resp
        .text()
        .await
        .map_err(|e| (Some(status), latency_ms, e.to_string()))?;

    if !(200..300).contains(&status) {
        let preview: String = text.chars().take(400).collect();
        return Err((
            Some(status),
            latency_ms,
            format!("HTTP {status}: {preview}"),
        ));
    }

    let json_body: Value = serde_json::from_str(&text)
        .map_err(|e| (Some(status), latency_ms, format!("invalid JSON body: {e}")))?;
    let parsed = parse_protocol_response(config.protocol, &json_body)
        .map_err(|e| (Some(status), latency_ms, e))?;

    if !input.legal_actions.iter().any(|a| a.id == parsed.action_id) {
        return Err((
            Some(status),
            latency_ms,
            format!(
                "model returned action_id '{}' which is not in legal_actions",
                parsed.action_id
            ),
        ));
    }

    Ok((
        DecisionOutput {
            action_id: parsed.action_id,
            confidence: parsed.confidence,
            probabilities: parsed.probabilities,
            rationale: parsed.rationale,
            source: DecisionSource::Model {
                profile_id: config.id.clone(),
                protocol: config.protocol.as_str().to_string(),
                model_id: config.model_id.clone(),
                latency_ms,
                input_tokens: parsed.input_tokens,
                output_tokens: parsed.output_tokens,
            },
        },
        status,
    ))
}

/// Build a canonical end-of-game basketball decision scenario for model connectivity & schema testing.
pub fn sample_test_decision_input() -> DecisionInput {
    let mut ctx = BTreeMap::new();
    ctx.insert(
        "situation".to_string(),
        "4th quarter clutch possession, trailing by 2".to_string(),
    );
    DecisionInput {
        kind: DecisionKind::OnBallDecision,
        instruction: "You have the ball at the top of the key with 8 seconds left, trailing by 2. Choose the best legal basketball action.".to_string(),
        observation: CourtObservation {
            tick: 28_720,
            quarter: 4,
            game_clock_ds: 80,
            shot_clock_ds: Some(80),
            home_score: 108,
            away_score: 110,
            side: TeamSide::Home,
            actor_roster_idx: Some(0),
            attack_direction: 1.0,
            ball_xyz_m: [6.2, 0.5, 1.1],
            active_play_id: Some("spread_pnr".to_string()),
            players: vec![
                ObservedPlayer {
                    roster_idx: 0,
                    slot: 0,
                    is_offense: true,
                    has_ball: true,
                    x_m: 6.2,
                    y_m: 0.5,
                    vx_m_s: 1.2,
                    vy_m_s: 0.3,
                    stamina: 0.78,
                    personal_fouls: 3,
                    action_state: "Dribble".to_string(),
                },
                ObservedPlayer {
                    roster_idx: 2,
                    slot: 2,
                    is_offense: true,
                    has_ball: false,
                    x_m: 12.8,
                    y_m: 6.9,
                    vx_m_s: 0.0,
                    vy_m_s: 0.0,
                    stamina: 0.84,
                    personal_fouls: 2,
                    action_state: "SpotUp".to_string(),
                },
            ],
            context: ctx,
        },
        legal_actions: vec![
            LegalAction {
                id: "shoot".to_string(),
                label: "Contested Pull-Up 3".to_string(),
                description: "Take a heavily contested pull-up 3-pointer from the top of the key".to_string(),
                code_score: None,
            },
            LegalAction {
                id: "drive_0".to_string(),
                label: "Drive to Rim".to_string(),
                description: "Attack the basket for a high-percentage tie-game layup".to_string(),
                code_score: None,
            },
            LegalAction {
                id: "pass_slot_2".to_string(),
                label: "Kick to Wide-Open Corner 3".to_string(),
                description: "Pass to the wide-open corner shooter for a go-ahead 3-pointer".to_string(),
                code_score: None,
            },
        ],
    }
}

/// Execute an end-to-end live connectivity + structured decision validation test against a model config.
pub async fn test_model_profile(
    client: &reqwest::Client,
    config: &ModelProfileConfig,
) -> ModelTestResult {
    let endpoint_url = resolve_endpoint_url(config);
    let input = sample_test_decision_input();
    match call_decision_model(client, config, &input).await {
        Ok((out, status)) => {
            let (latency_ms, input_tokens, output_tokens) = match out.source {
                DecisionSource::Model {
                    latency_ms,
                    input_tokens,
                    output_tokens,
                    ..
                } => (latency_ms, input_tokens, output_tokens),
                _ => (0, None, None),
            };
            ModelTestResult {
                ok: true,
                protocol: config.protocol,
                endpoint_url,
                model_id: config.model_id.clone(),
                http_status: Some(status),
                latency_ms,
                selected_action: Some(out.action_id),
                confidence: out.confidence,
                probabilities: out.probabilities,
                rationale: out.rationale,
                input_tokens,
                output_tokens,
                error: None,
            }
        }
        Err((status, latency_ms, err)) => ModelTestResult {
            ok: false,
            protocol: config.protocol,
            endpoint_url,
            model_id: config.model_id.clone(),
            http_status: status,
            latency_ms,
            selected_action: None,
            confidence: None,
            probabilities: None,
            rationale: None,
            input_tokens: None,
            output_tokens: None,
            error: Some(err),
        },
    }
}

/// Bridges an external HTTP decision model into `hoops_core::DecisionProvider`.
pub struct ModelDecisionProvider {
    config: ModelProfileConfig,
    client: reqwest::Client,
    runtime: tokio::runtime::Handle,
}

impl ModelDecisionProvider {
    pub fn new(
        config: ModelProfileConfig,
        client: reqwest::Client,
        runtime: tokio::runtime::Handle,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            client,
            runtime,
        })
    }
}

fn block_on_runtime<F: std::future::Future>(handle: &tokio::runtime::Handle, fut: F) -> F::Output {
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::block_in_place(|| handle.block_on(fut))
    } else {
        handle.block_on(fut)
    }
}

impl DecisionProvider for ModelDecisionProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    fn decide(
        &self,
        input: &DecisionInput,
        _rng_sample: &mut dyn FnMut() -> f64,
    ) -> Result<DecisionOutput, DecisionProviderError> {
        let client = self.client.clone();
        let config = self.config.clone();
        let input_owned = input.clone();
        let handle = self.runtime.clone();
        let result = block_on_runtime(&handle, call_decision_model(&client, &config, &input_owned));
        match result {
            Ok((out, _status)) => Ok(out),
            Err((_status, _latency, err)) => Err(DecisionProviderError::Transport(err)),
        }
    }

    fn decide_batch(
        &self,
        inputs: &[DecisionInput],
        rng_sample: &mut dyn FnMut() -> f64,
    ) -> Vec<Result<DecisionOutput, DecisionProviderError>> {
        if inputs.is_empty() {
            return Vec::new();
        }
        if inputs.len() == 1 {
            return vec![self.decide(&inputs[0], rng_sample)];
        }
        let client = self.client.clone();
        let config = self.config.clone();
        let inputs_owned: Vec<DecisionInput> = inputs.to_vec();
        let handle = self.runtime.clone();
        block_on_runtime(&handle, async move {
            let futs = inputs_owned.iter().map(|inp| {
                let client = client.clone();
                let config = config.clone();
                async move {
                    match call_decision_model(&client, &config, inp).await {
                        Ok((out, _status)) => Ok(out),
                        Err((_status, _latency, err)) => Err(DecisionProviderError::Transport(err)),
                    }
                }
            });
            futures_util::future::join_all(futs).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemone_payload_and_response_parse_wire_exact() {
        let cfg = ModelProfileConfig {
            id: "sys1".to_string(),
            name: "TypeSafe Jev".to_string(),
            protocol: ModelProtocol::Systemone,
            base_url: "https://api.typesafe.ai".to_string(),
            api_key: "ts_live_1234567890".to_string(),
            model_id: "jev-latest".to_string(),
            timeout_ms: 5000,
            temperature: 0.1,
            max_tokens: 128,
            extra_headers: BTreeMap::new(),
        };
        assert_eq!(
            resolve_endpoint_url(&cfg),
            "https://api.typesafe.ai/v1/systemone"
        );
        let input = sample_test_decision_input();
        let payload = build_protocol_payload(&cfg, &input);
        assert_eq!(payload["model"], "jev-latest");
        assert_eq!(payload["questions"]["action"]["type"], "choice");
        assert!(payload["questions"]["action"]["criteria"]["pass_slot_2"].is_string());

        let mock_resp = json!({
            "model": "jev-1.13.0",
            "answers": {
                "action": {
                    "type": "choice",
                    "choice": "pass_slot_2",
                    "confidence": 0.88,
                    "probabilities": {
                        "shoot": 0.05,
                        "drive_0": 0.07,
                        "pass_slot_2": 0.88
                    }
                }
            },
            "usage": { "input_tokens": 210, "output_tokens": 0 }
        });
        let parsed = parse_protocol_response(ModelProtocol::Systemone, &mock_resp).unwrap();
        assert_eq!(parsed.action_id, "pass_slot_2");
        assert_eq!(parsed.confidence, Some(0.88));
        assert_eq!(parsed.input_tokens, Some(210));
        assert_eq!(parsed.output_tokens, Some(0));
    }

    #[test]
    fn openai_gemini_anthropic_and_openai_decisions_parse_cleanly() {
        let oa = json!({
            "choices": [{ "message": { "content": "{\"action_id\":\"drive_0\",\"rationale\":\"open lane\"}" } }],
            "usage": { "prompt_tokens": 120, "completion_tokens": 14 }
        });
        let p_oa = parse_protocol_response(ModelProtocol::Openai, &oa).unwrap();
        assert_eq!(p_oa.action_id, "drive_0");
        assert_eq!(p_oa.rationale.as_deref(), Some("open lane"));

        let gem = json!({
            "candidates": [{ "content": { "parts": [{ "text": "{\"action_id\":\"pass_slot_2\",\"rationale\":\"corner open\"}" }] } }],
            "usageMetadata": { "promptTokenCount": 95, "candidatesTokenCount": 12 }
        });
        let p_gem = parse_protocol_response(ModelProtocol::Gemini, &gem).unwrap();
        assert_eq!(p_gem.action_id, "pass_slot_2");

        let ant = json!({
            "content": [{ "type": "tool_use", "name": "emit_decision", "input": { "action_id": "shoot", "rationale": "rhythm" } }],
            "usage": { "input_tokens": 150, "output_tokens": 25 }
        });
        let p_ant = parse_protocol_response(ModelProtocol::Anthropic, &ant).unwrap();
        assert_eq!(p_ant.action_id, "shoot");

        let dec = json!({
            "answers": [{
                "type": "choice",
                "name": "action",
                "choice": "pass_slot_2",
                "confidence": 0.79,
                "probabilities": [{ "value": "pass_slot_2", "probability": 0.79 }]
            }],
            "usage": { "input_tokens": 140 }
        });
        let p_dec = parse_protocol_response(ModelProtocol::OpenaiDecisions, &dec).unwrap();
        assert_eq!(p_dec.action_id, "pass_slot_2");
        assert_eq!(p_dec.confidence, Some(0.79));
    }

    #[test]
    fn mask_api_key_hides_middle_characters() {
        assert_eq!(mask_api_key("sk-proj-1234567890abcd"), "sk-p****abcd");
        assert_eq!(mask_api_key("short"), "****");
        assert_eq!(mask_api_key(""), "");
    }

    #[test]
    fn all_decision_kinds_build_sanitized_payload_with_guidance() {
        let cfg = ModelProfileConfig {
            id: "test".to_string(),
            name: "Test".to_string(),
            protocol: ModelProtocol::Openai,
            base_url: "https://api.openai.com/v1".to_string(),
            model_id: "gpt-4o-mini".to_string(),
            api_key: String::new(),
            timeout_ms: 1000,
            temperature: 0.2,
            max_tokens: 128,
            extra_headers: BTreeMap::new(),
        };
        for kind in DecisionKind::ALL {
            let guidance = domain_guidance(kind);
            assert!(!guidance.is_empty(), "empty guidance for {:?}", kind);
            let mut input = sample_test_decision_input();
            input.kind = kind;
            let payload = build_protocol_payload(&cfg, &input);
            let serialized = serde_json::to_string(&payload).unwrap();
            assert!(
                serialized.contains(guidance),
                "payload missing domain guidance for {:?}",
                kind
            );
            assert!(
                !serialized.contains("heuristic_score"),
                "payload leaked heuristic_score for {:?}",
                kind
            );
        }
    }

    #[test]
    fn decide_batch_dispatches_concurrently_and_preserves_order() {
        use axum::{routing::post, Json, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build tokio runtime");

        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let in_flight_srv = Arc::clone(&in_flight);
        let max_in_flight_srv = Arc::clone(&max_in_flight);

        let addr = rt.block_on(async move {
            let app = Router::new().route(
                "/v1/systemone",
                post(move |Json(body): Json<Value>| {
                    let in_flight = Arc::clone(&in_flight_srv);
                    let max_in_flight = Arc::clone(&max_in_flight_srv);
                    async move {
                        let cur = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                        max_in_flight.fetch_max(cur, Ordering::SeqCst);

                        let actor = body
                            .get("state")
                            .and_then(|s| s.get("actor_roster_idx"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0);

                        // Reverse delay order so later inputs finish sooner than earlier ones.
                        let (delay_ms, choice) = match actor {
                            0 => (120, "shoot"),
                            1 => (60, "drive_0"),
                            _ => (10, "pass_slot_2"),
                        };
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        in_flight.fetch_sub(1, Ordering::SeqCst);

                        Json(json!({
                            "model": "mock-batch",
                            "answers": {
                                "action": {
                                    "type": "choice",
                                    "choice": choice,
                                    "confidence": 0.9
                                }
                            },
                            "usage": { "input_tokens": 50, "output_tokens": 0 }
                        }))
                    }
                }),
            );

            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind mock server");
            let addr = listener.local_addr().expect("local addr");
            tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            addr
        });

        let cfg = ModelProfileConfig {
            id: "mock_batch".to_string(),
            name: "Mock Batch".to_string(),
            protocol: ModelProtocol::Systemone,
            base_url: format!("http://{addr}"),
            api_key: String::new(),
            model_id: "mock-batch".to_string(),
            timeout_ms: 5000,
            temperature: 0.1,
            max_tokens: 64,
            extra_headers: BTreeMap::new(),
        };
        let provider = ModelDecisionProvider::new(cfg, reqwest::Client::new(), rt.handle().clone());
        let mut rng = || 0.5_f64;

        // 1. Empty batch
        let empty_out = provider.decide_batch(&[], &mut rng);
        assert!(empty_out.is_empty());

        // 2. Single-element batch
        let mut input0 = sample_test_decision_input();
        input0.observation.actor_roster_idx = Some(0);
        let single_out = provider.decide_batch(&[input0.clone()], &mut rng);
        assert_eq!(single_out.len(), 1);
        assert_eq!(single_out[0].as_ref().unwrap().action_id, "shoot");

        // 3. Multi-element batch: verify exact input ordering & concurrent execution
        let mut input1 = sample_test_decision_input();
        input1.observation.actor_roster_idx = Some(1);
        let mut input2 = sample_test_decision_input();
        input2.observation.actor_roster_idx = Some(2);

        max_in_flight.store(0, Ordering::SeqCst);
        let batch_out = provider.decide_batch(&[input0, input1, input2], &mut rng);
        assert_eq!(batch_out.len(), 3);
        let actions: Vec<String> = batch_out
            .into_iter()
            .map(|r| r.expect("batch decision ok").action_id)
            .collect();
        assert_eq!(actions, vec!["shoot", "drive_0", "pass_slot_2"]);
        assert!(
            max_in_flight.load(Ordering::SeqCst) >= 2,
            "expected concurrent dispatch across multiple inputs"
        );
    }
}
