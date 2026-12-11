//! AI explanations: the user's own AI services (their API keys, in the
//! order they put them in Settings), streamed. Three kinds of API: Google
//! Gemini, Anthropic's Claude, and OpenAI's chat completions (which many
//! others speak too: DeepSeek, OpenRouter, Groq, Mistral, xAI, a local
//! Ollama…). Nothing is saved.

use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// A service the user added: which one (`PRESETS` id), their key, the
/// model, and for "custom" the address of an OpenAI-compatible API.
#[derive(Clone, Serialize, Deserialize)]
pub struct AiProvider {
    pub kind: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Api {
    Gemini,
    Anthropic,
    OpenAi,
}

/// A service Settings offers.
#[derive(Serialize)]
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    /// The model used unless the user types another.
    pub model: &'static str,
    /// Other models worth suggesting.
    pub models: &'static [&'static str],
    /// Where to get a key.
    pub key_url: &'static str,
    /// What its free use is like, in a few words.
    pub note: &'static str,
    /// No key needed (a local server).
    pub keyless: bool,
    #[serde(skip)]
    api: Api,
    #[serde(skip)]
    base_url: &'static str,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "gemini",
        name: "Google Gemini",
        model: "gemini-flash-latest",
        models: &["gemini-flash-latest", "gemini-flash-lite-latest", "gemini-pro-latest"],
        key_url: "https://aistudio.google.com/apikey",
        note: "Free tier, no card needed",
        keyless: false,
        api: Api::Gemini,
        base_url: "https://generativelanguage.googleapis.com/v1beta",
    },
    Preset {
        id: "anthropic",
        name: "Claude (Anthropic)",
        model: "claude-opus-5-5",
        models: &["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"],
        key_url: "https://platform.claude.com/settings/keys",
        note: "Paid, by use",
        keyless: false,
        api: Api::Anthropic,
        base_url: "https://api.anthropic.com/v1",
    },
    Preset {
        id: "openai",
        name: "OpenAI",
        model: "gpt-5.4-mini",
        models: &["gpt-5.4-mini", "gpt-5.4"],
        key_url: "https://platform.openai.com/api-keys",
        note: "Paid, by use",
        keyless: false,
        api: Api::OpenAi,
        base_url: "https://api.openai.com/v1",
    },
    Preset {
        id: "deepseek",
        name: "DeepSeek",
        model: "deepseek-v4-flash",
        models: &["deepseek-v4-flash"],
        key_url: "https://platform.deepseek.com/api_keys",
        note: "Free tokens for new accounts",
        keyless: false,
        api: Api::OpenAi,
        base_url: "https://api.deepseek.com/v1",
    },
    Preset {
        id: "openrouter",
        name: "OpenRouter",
        model: "openrouter/free",
        models: &["openrouter/free"],
        key_url: "https://openrouter.ai/keys",
        note: "Free models, limited requests a day",
        keyless: false,
        api: Api::OpenAi,
        base_url: "https://openrouter.ai/api/v1",
    },
    Preset {
        id: "groq",
        name: "Groq",
        model: "openai/gpt-oss-120b",
        models: &["openai/gpt-oss-120b"],
        key_url: "https://console.groq.com/keys",
        note: "Free tier, with limits",
        keyless: false,
        api: Api::OpenAi,
        base_url: "https://api.groq.com/openai/v1",
    },
    Preset {
        id: "mistral",
        name: "Mistral",
        model: "mistral-small-latest",
        models: &["mistral-small-latest", "mistral-large-latest"],
        key_url: "https://console.mistral.ai/api-keys",
        note: "Free tier, with limits",
        keyless: false,
        api: Api::OpenAi,
        base_url: "https://api.mistral.ai/v1",
    },
    Preset {
        id: "xai",
        name: "Grok (xAI)",
        model: "grok-4-latest",
        models: &["grok-4-latest"],
        key_url: "https://console.x.ai",
        note: "Paid, by use",
        keyless: false,
        api: Api::OpenAi,
        base_url: "https://api.x.ai/v1",
    },
    Preset {
        id: "custom",
        name: "Other (OpenAI-compatible)",
        model: "",
        models: &[],
        key_url: "",
        note: "Any OpenAI-compatible server, e.g. Ollama on your network",
        keyless: true,
        api: Api::OpenAi,
        base_url: "",
    },
];

fn preset(kind: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == kind)
}

impl AiProvider {
    /// Its name as shown ("Google Gemini").
    pub fn name(&self) -> &str {
        preset(&self.kind).map(|p| p.name).unwrap_or(&self.kind)
    }

    pub fn model(&self) -> &str {
        let model = self.model.trim();
        if model.is_empty() {
            preset(&self.kind).map(|p| p.model).unwrap_or("")
        } else {
            model
        }
    }
}

/// Why a service didn't answer, in words for the user.
#[derive(Debug)]
pub struct AiError(pub String);

impl std::fmt::Display for AiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AiError {}

fn fail<T>(message: impl Into<String>) -> Result<T, AiError> {
    Err(AiError(message.into()))
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        // The whole answer, streamed; long explanations take a while.
        .timeout(Duration::from_secs(150))
        .build()
        .unwrap_or_default()
}

/// No bytes for this long while streaming: give up on the service.
const STALL: Duration = Duration::from_secs(60);

/// Ask `provider`, streaming the answer's text to `on_text` as it comes.
pub async fn stream(
    provider: &AiProvider,
    system: &str,
    user: &str,
    mut on_text: impl FnMut(&str),
) -> Result<(), AiError> {
    let Some(preset) = preset(&provider.kind) else {
        return fail(format!("unknown service {}", provider.kind));
    };
    let model = provider.model();
    if model.is_empty() {
        return fail("no model set");
    }
    let key = provider.key.trim();
    if key.is_empty() && !preset.keyless {
        return fail("no API key");
    }
    let base = match provider.base_url.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
        Some(base) => base.trim_end_matches('/').to_string(),
        None if !preset.base_url.is_empty() => preset.base_url.to_string(),
        None => return fail("no server address set"),
    };
    let client = client();
    match preset.api {
        Api::Gemini => {
            let body = json!({
                "system_instruction": { "parts": [{ "text": system }] },
                "contents": [{ "role": "user", "parts": [{ "text": user }] }],
            });
            let request = client
                .post(format!("{base}/models/{model}:streamGenerateContent?alt=sse"))
                .header("x-goog-api-key", key)
                .json(&body);
            read_stream(request, model, |data| gemini_event(data, &mut on_text)).await
        }
        Api::Anthropic => {
            let with_fallbacks = claude_has_fallbacks(model);
            let request = |fallbacks: bool| {
                let mut body = json!({
                    "model": model,
                    "max_tokens": 16000,
                    "stream": true,
                    "system": system,
                    "messages": [{ "role": "user", "content": user }],
                });
                if claude_has_effort(model) {
                    // An explanation, not a hard problem: quick.
                    body["output_config"] = json!({ "effort": "low" });
                }
                let mut request = client
                    .post(format!("{base}/messages"))
                    .header("x-api-key", key)
                    .header("anthropic-version", "2026-10-21");
                if fallbacks {
                    // A declined request is answered by another model.
                    body["fallbacks"] = json!("default");
                    request = request.header("anthropic-beta", "server-side-fallback-2026-07-01");
                }
                request.json(&body)
            };
            let mut sent = false;
            let first = read_stream(request(with_fallbacks), model, |data| {
                claude_event(data, &mut |text| {
                    sent = true;
                    on_text(text)
                })
            })
            .await;
            match first {
                // Fallbacks not accepted (older model, other account): without.
                Err(AiError(message)) if with_fallbacks && !sent && message.starts_with(BAD_REQUEST) => {
                    read_stream(request(false), model, |data| claude_event(data, &mut on_text)).await
                }
                other => other,
            }
        }
        Api::OpenAi => {
            let mut body = json!({
                "model": model,
                "stream": true,
                "messages": [
                    { "role": "system", "content": system },
                    { "role": "user", "content": user },
                ],
            });
            if preset.id == "openai" {
                body["reasoning_effort"] = json!("low");
            }
            let mut request = client.post(format!("{base}/chat/completions")).json(&body);
            if !key.is_empty() {
                request = request.bearer_auth(key);
            }
            read_stream(request, model, |data| openai_event(data, &mut on_text)).await
        }
    }
}

/// A short question to see that a service answers with this key and model.
pub async fn check(provider: &AiProvider) -> Result<String, AiError> {
    let mut answer = String::new();
    stream(provider, "Answer with one word.", "Say OK.", |text| answer.push_str(text)).await?;
    Ok(format!("Connected · {}", provider.model()))
}

/// Claude models that take `effort` (older ones refuse it).
fn claude_has_effort(model: &str) -> bool {
    !(model.starts_with("claude-3") || model.contains("-4-5") || model.contains("-4-1") || model.contains("-4-0") || model == "claude-opus-4" || model == "claude-sonnet-4")
}

/// Claude models that take server-side fallbacks for declined requests.
fn claude_has_fallbacks(model: &str) -> bool {
    matches!(model, "claude-opus-5-5" | "claude-opus-5" | "claude-fable-5-1" | "claude-sonnet-5-5")
}

const BAD_REQUEST: &str = "request refused";

/// What an event in a stream said: some text, the end, or a refusal.
enum Event {
    Continue,
    Done,
}

/// Send `request` and read its server-sent events, each event's data to
/// `on_data`; HTTP errors put in words.
async fn read_stream(
    request: reqwest::RequestBuilder,
    model: &str,
    mut on_data: impl FnMut(&str) -> Result<Event, AiError>,
) -> Result<(), AiError> {
    let response = request.send().await.map_err(|err| AiError(connection_error(&err)))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(AiError(http_error(status.as_u16(), &body, model)));
    }
    let mut body = response.bytes_stream();
    let mut buffer = String::new();
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let chunk = match tokio::time::timeout(STALL, body.next()).await {
            Err(_) => return fail("stopped answering"),
            Ok(None) => break,
            Ok(Some(Err(err))) => return Err(AiError(connection_error(&err))),
            Ok(Some(Ok(chunk))) => chunk,
        };
        // Text split across chunks mid-character: keep the bytes until whole.
        pending.extend_from_slice(&chunk);
        match std::str::from_utf8(&pending) {
            Ok(text) => {
                buffer.push_str(text);
                pending.clear();
            }
            Err(err) => {
                let valid = err.valid_up_to();
                buffer.push_str(std::str::from_utf8(&pending[..valid]).unwrap_or_default());
                pending.drain(..valid);
            }
        }
        buffer = buffer.replace("\r\n", "\n");
        while let Some(end) = buffer.find("\n\n") {
            let event: String = buffer.drain(..end + 2).collect();
            let data: Vec<&str> =
                event.lines().filter_map(|line| line.strip_prefix("data:")).map(|d| d.strip_prefix(' ').unwrap_or(d)).collect();
            if data.is_empty() {
                continue;
            }
            if let Event::Done = on_data(&data.join("\n"))? {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn parse(data: &str) -> Result<Value, AiError> {
    serde_json::from_str(data).map_err(|_| AiError("sent something unreadable".into()))
}

fn gemini_event(data: &str, on_text: &mut impl FnMut(&str)) -> Result<Event, AiError> {
    let value = parse(data)?;
    if let Some(error) = value.get("error") {
        return fail(error["message"].as_str().unwrap_or("error").to_string());
    }
    if let Some(reason) = value["promptFeedback"]["blockReason"].as_str() {
        return fail(format!("declined to answer ({reason})"));
    }
    let candidate = &value["candidates"][0];
    if let Some(parts) = candidate["content"]["parts"].as_array() {
        for part in parts {
            // Its thinking, when shown, isn't the answer.
            if part["thought"].as_bool() == Some(true) {
                continue;
            }
            if let Some(text) = part["text"].as_str() {
                on_text(text);
            }
        }
    }
    match candidate["finishReason"].as_str() {
        Some("SAFETY" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII" | "RECITATION") => {
            fail(format!("declined to answer ({})", candidate["finishReason"].as_str().unwrap_or_default()))
        }
        _ => Ok(Event::Continue),
    }
}

fn claude_event(data: &str, on_text: &mut impl FnMut(&str)) -> Result<Event, AiError> {
    let value = parse(data)?;
    match value["type"].as_str() {
        Some("content_block_delta") => {
            if value["delta"]["type"] == "text_delta" {
                if let Some(text) = value["delta"]["text"].as_str() {
                    on_text(text);
                }
            }
            Ok(Event::Continue)
        }
        Some("message_delta") => match value["delta"]["stop_reason"].as_str() {
            Some("refusal") => fail("declined to answer"),
            _ => Ok(Event::Continue),
        },
        Some("message_stop") => Ok(Event::Done),
        Some("error") => {
            let kind = value["error"]["type"].as_str().unwrap_or_default();
            if kind == "overloaded_error" {
                fail("busy right now (overloaded)")
            } else {
                fail(value["error"]["message"].as_str().unwrap_or("error").to_string())
            }
        }
        _ => Ok(Event::Continue),
    }
}

fn openai_event(data: &str, on_text: &mut impl FnMut(&str)) -> Result<Event, AiError> {
    if data.trim() == "[DONE]" {
        return Ok(Event::Done);
    }
    let value = parse(data)?;
    if let Some(error) = value.get("error") {
        let message = error["message"].as_str().or_else(|| error.as_str()).unwrap_or("error");
        return fail(message.to_string());
    }
    let choice = &value["choices"][0];
    if let Some(text) = choice["delta"]["content"].as_str() {
        on_text(text);
    }
    match choice["finish_reason"].as_str() {
        Some("content_filter") => fail("declined to answer"),
        _ => Ok(Event::Continue),
    }
}

/// A failed connection, in words, then what went wrong underneath (the
/// address isn't shown: it's long).
fn connection_error(err: &reqwest::Error) -> String {
    let what = if err.is_timeout() {
        "took too long to answer"
    } else if err.is_connect() {
        "couldn't connect (offline, or the server is down)"
    } else {
        "the connection broke"
    };
    let mut causes = Vec::new();
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        causes.push(cause.to_string());
        source = cause.source();
    }
    if causes.is_empty() {
        what.to_string()
    } else {
        format!("{what} — {}", causes.join(": "))
    }
}

/// An HTTP error: what it means in words, then exactly what the service
/// said (its status and message), so it can be looked up.
fn http_error(status: u16, body: &str, model: &str) -> String {
    let detail = match serde_json::from_str::<Value>(body) {
        Ok(v) => {
            let error = v.get("error").cloned().unwrap_or_else(|| v.clone());
            let message = [&error["message"], &error, &v["detail"], &v["message"]]
                .into_iter()
                .find_map(|m| m.as_str())
                .map(str::to_string);
            match message {
                Some(message) => message,
                // Its JSON as it is, unless there's nothing in it.
                None if v.as_object().is_some_and(|o| o.is_empty()) => String::new(),
                None => v.to_string(),
            }
        }
        // Not JSON: its text, unless it's a web page.
        Err(_) if body.trim().starts_with('<') => String::new(),
        Err(_) => body.split_whitespace().collect::<Vec<_>>().join(" "),
    };
    let lower = detail.to_lowercase();
    let what = if lower.contains("data policy") || lower.contains("settings/privacy") {
        // OpenRouter's free models need a privacy setting turned on.
        "blocked by your account's privacy settings: allow free models at openrouter.ai/settings/privacy".to_string()
    } else {
        match status {
            // Gemini says a bad key is a bad request.
            400 if lower.contains("api key") || lower.contains("api_key") => "rejected the API key".into(),
            400 => BAD_REQUEST.into(),
            401 | 403 if detail.is_empty() || lower.contains("key") || lower.contains("auth") => "rejected the API key".into(),
            401 | 403 => "refused the request".into(),
            402 => "no credit left on the account".into(),
            404 if lower.contains("model") || detail.is_empty() => format!("doesn't have the model \"{model}\""),
            404 => "not found".into(),
            408 | 504 => "took too long to answer".into(),
            429 if lower.contains("quota") || lower.contains("credit") || lower.contains("billing") || lower.contains("balance") => {
                "used up its quota".into()
            }
            429 => "too many requests right now (rate limit)".into(),
            503 | 529 => "busy right now (overloaded)".into(),
            500..=599 => "had a problem on its side".into(),
            _ => "answered with an error".into(),
        }
    };
    let said: String = detail.chars().take(300).collect();
    let more = if detail.chars().count() > 300 { "…" } else { "" };
    if said.is_empty() {
        format!("{what} — HTTP {status}")
    } else {
        format!("{what} — HTTP {status}: {said}{more}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_of_each_kind() {
        let mut text = String::new();
        let mut push = |t: &str| text.push_str(t);
        gemini_event(r#"{"candidates":[{"content":{"parts":[{"text":"日本"}]}}]}"#, &mut push).unwrap();
        claude_event(r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"語"}}"#, &mut push).unwrap();
        openai_event(r#"{"choices":[{"delta":{"content":"です"}}]}"#, &mut push).unwrap();
        assert!(matches!(openai_event("[DONE]", &mut push), Ok(Event::Done)));
        assert!(claude_event(r#"{"type":"message_delta","delta":{"stop_reason":"refusal"}}"#, &mut push).is_err());
        assert_eq!(text, "日本語です");
    }

    #[test]
    fn errors_in_words() {
        assert_eq!(http_error(401, "{}", "m"), "rejected the API key — HTTP 401");
        assert_eq!(
            http_error(400, r#"{"error":{"message":"API key not valid. Please pass a valid API key."}}"#, "m"),
            "rejected the API key — HTTP 400: API key not valid. Please pass a valid API key."
        );
        assert_eq!(http_error(404, "", "gpt-x"), "doesn't have the model \"gpt-x\" — HTTP 404");
        assert_eq!(http_error(529, "", "m"), "busy right now (overloaded) — HTTP 529");
        assert_eq!(http_error(502, "<html>bad gateway</html>", "m"), "had a problem on its side — HTTP 502");
        assert!(http_error(404, r#"{"error":{"message":"No endpoints found matching your data policy (Free model publication). Configure: https://openrouter.ai/settings/privacy","code":404}}"#, "m").contains("openrouter.ai/settings/privacy"));
        assert!(http_error(429, r#"{"error":{"message":"You exceeded your current quota"}}"#, "m").starts_with("used up its quota"));
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// Each kind of API, with a made-up key: the service must say the key
    /// is wrong (not that the address or request is). Run by hand.
    #[tokio::test]
    #[ignore]
    async fn fake_keys_are_rejected() {
        for kind in ["gemini", "anthropic", "openai", "deepseek", "openrouter", "groq", "mistral", "xai"] {
            let provider = AiProvider { kind: kind.into(), key: "not-a-real-key-123".into(), model: String::new(), base_url: None };
            let result = check(&provider).await;
            println!("{kind}: {:?}", result.as_ref().err().map(|e| e.0.clone()));
        }
    }
}
