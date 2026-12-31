// audio/transcription/cloud_provider.rs
//
// Cloud transcription provider for OpenAI-compatible /audio/transcriptions
// endpoints (OpenAI and OpenRouter). Audio is sent as 16 kHz mono PCM16 WAV
// via multipart/form-data; no local model is ever loaded.

use super::provider::{TranscriptionError, TranscriptionProvider, TranscriptResult};
use async_trait::async_trait;
use log::debug;
use std::sync::LazyLock;

/// OpenAI audio transcription endpoint
pub const OPENAI_TRANSCRIPTION_URL: &str =
    "https://api.openai.com/v1/audio/transcriptions";

/// OpenRouter audio transcription endpoint (OpenAI-compatible)
pub const OPENROUTER_TRANSCRIPTION_URL: &str =
    "https://openrouter.ai/api/v1/audio/transcriptions";

/// Default models advertised per cloud provider
pub const DEFAULT_OPENAI_TRANSCRIPTION_MODEL: &str = "gpt-4o-transcribe";
pub const DEFAULT_OPENROUTER_TRANSCRIPTION_MODEL: &str = "openai/whisper-1";

/// Minimum audio length (100 ms at 16 kHz) before a cloud request is worthwhile
const MIN_CLOUD_SAMPLES: usize = 1600;

/// Upper bound for a single cloud request (OpenRouter limits uploads to 25 MB)
const MAX_CLOUD_SAMPLES: usize = 5 * 60 * 16000; // 5 minutes at 16 kHz

/// Request timeout for a single transcription call. Segments are up to 5
/// minutes of audio and remote processing (notably via a proxy like
/// OpenRouter) can legitimately take longer than a minute.
const REQUEST_TIMEOUT_SECS: u64 = 300;

/// Attempts per transcription call: one retry on transient transport
/// failures (connection reset, TLS error, timeout). Without it, a single
/// flaky VPN/WiFi/proxy hiccup on one segment aborts the whole import.
const MAX_ATTEMPTS: u32 = 2;
const RETRY_DELAY_MS: u64 = 2000;

/// Timeout for the single English-script retry. Live chunks are short, so a
/// slow retry is dropped instead of stalling the transcription queue.
const SCRIPT_RETRY_TIMEOUT_SECS: u64 = 30;

/// Prompt for the English-script retry. Prompt echoes are rejected by
/// `is_retry_prompt_echo`, so keep its distinctive phrases in sync.
const ENGLISH_SCRIPT_RETRY_PROMPT: &str =
    "English conversation. Transcribe spoken English in the Latin alphabet only.";

/// Cloud transcription provider (OpenAI and OpenRouter)
pub struct CloudTranscriptionProvider {
    client: reqwest::Client,
    endpoint: String,
    api_key: String,
    model: String,
    provider_label: &'static str,
}

impl CloudTranscriptionProvider {
    /// Create a cloud provider for the given provider id ("openai" | "openrouter").
    /// Any unknown id is treated as OpenAI.
    pub fn new(provider: &str, api_key: String, model: String) -> Self {
        let (endpoint, label) = match provider {
            "openrouter" => (OPENROUTER_TRANSCRIPTION_URL, "OpenRouter"),
            _ => (OPENAI_TRANSCRIPTION_URL, "OpenAI"),
        };
        Self::with_endpoint(endpoint, api_key, model, label)
    }

    /// The model this provider sends requests to.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Shared constructor (also used by tests with a local endpoint)
    fn with_endpoint(endpoint: &str, api_key: String, model: String, label: &'static str) -> Self {
        let client = reqwest::Client::builder()
            // Native TLS on macOS can fail long uploads with "bad MAC".
            // Select rustls explicitly when multiple TLS features are enabled.
            .use_rustls_tls()
            .timeout(std::time::Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .build()
            .expect("failed to build rustls cloud transcription client");

        debug!(
            "Creating {} cloud transcription provider (model: {})",
            label, model
        );

        Self {
            client,
            endpoint: endpoint.to_string(),
            api_key,
            model,
            provider_label: label,
        }
    }

    /// Default model id for a provider (used as a fallback when config is empty)
    pub fn default_model(provider: &str) -> String {
        match provider {
            "openrouter" => DEFAULT_OPENROUTER_TRANSCRIPTION_MODEL.to_string(),
            _ => DEFAULT_OPENAI_TRANSCRIPTION_MODEL.to_string(),
        }
    }

    /// Whether `model` has the shape of a model id for `provider`. Model lists
    /// are fetched live, so this cannot be a fixed list; it only rejects a
    /// stale value saved next to this provider, such as a local model name
    /// ("small", "large-v3", "parakeet-tdt-0.6b-v3-int8") or the other cloud
    /// provider's id.
    pub fn is_valid_model(provider: &str, model: &str) -> bool {
        let model = model.trim();
        match provider {
            "openrouter" => !model.is_empty() && model.contains('/'),
            "openai" => !model.contains('/') && is_openai_transcription_model(model),
            _ => false,
        }
    }

    /// Whether one prompted retry can fix wrong-script output. Only OpenAI's
    /// GPT-4o transcribe models treat `language` as a soft hint and accept a
    /// steering prompt; whisper-1 and OpenRouter upstreams get no retry.
    fn supports_english_script_retry(&self) -> bool {
        let model = self.model.trim().to_lowercase();
        self.provider_label == "OpenAI"
            && !model.contains("diarize")
            && ["gpt-4o-transcribe", "gpt-4o-mini-transcribe"]
                .iter()
                .any(|base| model == *base || model.starts_with(&format!("{base}-")))
    }

    /// Multipart body for one transcription request. `language` is omitted
    /// when None so the endpoint auto-detects.
    fn transcription_form(
        &self,
        wav: Vec<u8>,
        language: Option<&str>,
        prompt: Option<&str>,
    ) -> reqwest::multipart::Form {
        let mut form = reqwest::multipart::Form::new()
            .part(
                "file",
                reqwest::multipart::Part::bytes(wav).file_name("audio.wav"),
            )
            .text("model", self.model.clone())
            .text("response_format", "json");
        if let Some(lang) = language {
            form = form.text("language", lang.to_string());
        }
        if let Some(prompt) = prompt {
            form = form.text("prompt", prompt.to_string());
        }
        form
    }

    /// One prompted retry after wrong-script output (no transport retries).
    /// Ok holds usable English text; Err names the outcome for logs only and
    /// never contains transcript text.
    async fn english_script_retry(&self, wav: Vec<u8>, language: &str) -> Result<String, String> {
        let response = self
            .client
            .post(&self.endpoint)
            .bearer_auth(&self.api_key)
            .timeout(std::time::Duration::from_secs(SCRIPT_RETRY_TIMEOUT_SECS))
            .multipart(self.transcription_form(wav, Some(language), Some(ENGLISH_SCRIPT_RETRY_PROMPT)))
            .send()
            .await
            .map_err(|e| format!("request failed: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("HTTP {}", status.as_u16()));
        }
        let body = response
            .text()
            .await
            .map_err(|e| format!("body read failed: {e}"))?;
        let parsed: serde_json::Value =
            serde_json::from_str(&body).map_err(|_| "invalid JSON".to_string())?;
        let text = parsed
            .get("text")
            .and_then(|t| t.as_str())
            .unwrap_or_default()
            .trim();
        if text.is_empty() {
            Err("empty text".to_string())
        } else if is_retry_prompt_echo(text) {
            Err("prompt echo".to_string())
        } else if is_wrong_script_for_english(text) {
            Err("still wrong script".to_string())
        } else {
            Ok(text.to_string())
        }
    }

    /// Fetch the transcription models a provider currently offers.
    /// OpenAI needs an API key; OpenRouter's catalog is public (the key is
    /// only sent when given). Error strings are user-facing and never contain
    /// the key or the response body.
    pub async fn fetch_transcription_models(
        provider: &str,
        api_key: Option<&str>,
    ) -> Result<Vec<String>, String> {
        let (url, label) = match provider {
            "openai" => ("https://api.openai.com/v1/models", "OpenAI"),
            "openrouter" => (
                "https://openrouter.ai/api/v1/models?output_modalities=transcription",
                "OpenRouter",
            ),
            _ => return Err(format!("Unsupported provider: {}", provider)),
        };
        let key = api_key.map(str::trim).filter(|k| !k.is_empty());
        if provider == "openai" && key.is_none() {
            return Err("No OpenAI API key configured".to_string());
        }

        let mut request = crate::summary::llm_client::llm_http_client()
            .get(url)
            .timeout(std::time::Duration::from_secs(5));
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .await
            .map_err(|e| format!("Could not reach {}: {}", label, e))?;

        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(format!(
                "API key rejected by {} (HTTP {})",
                label,
                status.as_u16()
            ));
        }
        if !status.is_success() {
            return Err(format!("{} returned HTTP {}", label, status.as_u16()));
        }

        let text = response
            .text()
            .await
            .map_err(|_| format!("Invalid response from {}", label))?;
        let body: serde_json::Value = serde_json::from_str(&text)
            .map_err(|_| format!("Invalid response from {}", label))?;
        Ok(transcription_model_ids(provider, &body))
    }
}

/// Whether an OpenAI model id looks like a speech-to-text model.
// ponytail: id-based guess because the OpenAI models API exposes no capability
// field; a transcription model with an unusual name is missed until the
// heuristic is extended. The diarize models need request parameters this app
// does not send.
fn is_openai_transcription_model(id: &str) -> bool {
    let id = id.to_lowercase();
    (id.contains("transcribe") || id.starts_with("whisper")) && !id.contains("diarize")
}

/// Pick the transcription model ids out of a provider's `/models` response.
/// Missing or wrongly typed fields are skipped; the result is sorted and
/// deduplicated.
fn transcription_model_ids(provider: &str, body: &serde_json::Value) -> Vec<String> {
    let mut ids: Vec<String> = body
        .get("data")
        .and_then(|d| d.as_array())
        .into_iter()
        .flatten()
        .filter(|m| match provider {
            "openai" => m
                .get("id")
                .and_then(|i| i.as_str())
                .map_or(false, is_openai_transcription_model),
            "openrouter" => m
                .pointer("/architecture/output_modalities")
                .and_then(|o| o.as_array())
                .map_or(false, |o| o.iter().any(|v| v.as_str() == Some("transcription"))),
            _ => false,
        })
        .filter_map(|m| m.get("id").and_then(|i| i.as_str()).map(String::from))
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Language to send to a cloud endpoint. Meetily's "auto" sentinels are not
/// ISO codes, so they (and blanks) become None and the field is omitted.
fn normalize_cloud_language(language: Option<&str>) -> Option<String> {
    let lang = language?.trim().to_lowercase();
    match lang.as_str() {
        "" | "auto" | "auto-translate" => None,
        _ => Some(lang),
    }
}

fn is_english_language(lang: Option<&str>) -> bool {
    lang.map_or(false, |l| l == "en" || l.starts_with("en-") || l.starts_with("en_"))
}

static LETTER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\p{L}").unwrap());
static LATIN_LETTER: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"[\p{L}&&\p{Script=Latin}]").unwrap());

/// Whether text is mostly non-Latin letters (>= 80%, at least 4 letters), so
/// it cannot be an English transcript. Digits, punctuation, and combining
/// marks are ignored; an occasional foreign name in English text passes.
fn is_wrong_script_for_english(text: &str) -> bool {
    let total = LETTER.find_iter(text).count();
    let latin = LATIN_LETTER.find_iter(text).count();
    total >= 4 && (total - latin) * 5 >= total * 4
}

/// Whether retry output is (part of) the retry prompt rather than speech.
fn is_retry_prompt_echo(text: &str) -> bool {
    let normalized = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // The phrases also cover an exact echo of the whole prompt.
    normalized == "english conversation"
        || [
            "transcribe spoken english",
            "latin alphabet only",
            "in the latin alphabet",
            "english conversation transcribe",
        ]
        .iter()
        .any(|phrase| normalized.contains(phrase))
}

/// Encode 16 kHz mono f32 samples as a 16-bit PCM WAV file (44-byte header).
fn encode_wav_pcm16(samples: &[f32]) -> Vec<u8> {
    let data_size = samples.len() * 2;
    let mut wav = Vec::with_capacity(44 + data_size);

    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_size as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&16000u32.to_le_bytes()); // sample rate
    wav.extend_from_slice(&32000u32.to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_size as u32).to_le_bytes());

    for &sample in samples {
        let clamped = sample.clamp(-1.0, 1.0);
        let value = (clamped * i16::MAX as f32).round() as i16;
        wav.extend_from_slice(&value.to_le_bytes());
    }

    wav
}

/// Truncate a string for error messages (keeps first `max` chars)
fn truncate_for_log(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &s[..end])
    }
}

/// Retry send/connection/body errors once. reqwest reports some TLS failures
/// (including macOS native-TLS "bad MAC") as `Request`, not `Connect`.
fn is_transient(e: &reqwest::Error) -> bool {
    e.is_request() || e.is_connect() || e.is_timeout() || e.is_body()
}

#[async_trait]
impl TranscriptionProvider for CloudTranscriptionProvider {
    async fn transcribe(
        &self,
        audio: Vec<f32>,
        language: Option<String>,
    ) -> std::result::Result<TranscriptResult, TranscriptionError> {
        if audio.len() < MIN_CLOUD_SAMPLES {
            return Err(TranscriptionError::AudioTooShort {
                samples: audio.len(),
                minimum: MIN_CLOUD_SAMPLES,
            });
        }

        if audio.len() > MAX_CLOUD_SAMPLES {
            return Err(TranscriptionError::EngineFailed(format!(
                "Audio segment too long for cloud transcription ({} samples, max {})",
                audio.len(),
                MAX_CLOUD_SAMPLES
            )));
        }

        if self.api_key.is_empty() {
            return Err(TranscriptionError::EngineFailed(format!(
                "No {} API key configured. Set it in Settings → Transcription.",
                self.provider_label
            )));
        }

        let wav = encode_wav_pcm16(&audio);
        let language = normalize_cloud_language(language.as_deref());

        debug!(
            "{}: uploading {:.2}s of audio to {} (model: {})",
            self.provider_label,
            audio.len() as f64 / 16000.0,
            self.endpoint,
            self.model
        );

        let mut last_err = String::new();
        let mut body: Option<String> = None;
        let mut status: Option<reqwest::StatusCode> = None;
        for attempt in 1..=MAX_ATTEMPTS {
            if attempt > 1 {
                tokio::time::sleep(std::time::Duration::from_millis(RETRY_DELAY_MS)).await;
                debug!(
                    "{}: retrying transcription ({}/{}) after: {}",
                    self.provider_label, attempt, MAX_ATTEMPTS, last_err
                );
            }

            // The request consumes the form, so it is rebuilt per attempt
            let form = self.transcription_form(wav.clone(), language.as_deref(), None);

            let response = match self
                .client
                .post(&self.endpoint)
                .bearer_auth(&self.api_key)
                .multipart(form)
                .send()
                .await
            {
                Ok(response) => response,
                Err(e) if is_transient(&e) => {
                    last_err = e.to_string();
                    continue;
                }
                Err(e) => {
                    return Err(TranscriptionError::EngineFailed(format!(
                        "{} request failed: {}",
                        self.provider_label, e
                    )));
                }
            };

            let resp_status = response.status();
            match response.text().await {
                Ok(text) => {
                    body = Some(text);
                    status = Some(resp_status);
                    break;
                }
                Err(e) if is_transient(&e) => {
                    last_err = e.to_string();
                    continue;
                }
                Err(e) => return Err(TranscriptionError::EngineFailed(e.to_string())),
            }
        }

        let (status, body) = match (status, body) {
            (Some(status), Some(body)) => (status, body),
            _ => {
                return Err(TranscriptionError::EngineFailed(format!(
                    "{} request failed after {} attempts: {} — check network/VPN/proxy/antivirus and try again",
                    self.provider_label, MAX_ATTEMPTS, last_err
                )))
            }
        };

        if !status.is_success() {
            return Err(TranscriptionError::EngineFailed(format!(
                "{} transcription failed ({}): {}",
                self.provider_label,
                status,
                truncate_for_log(&body, 300)
            )));
        }

        let parsed: serde_json::Value = serde_json::from_str(&body)
            .map_err(|e| {
                TranscriptionError::EngineFailed(format!(
                    "Invalid JSON response from {}: {}",
                    self.provider_label, e
                ))
            })?;

        let text = parsed
            .get("text")
            .and_then(|t| t.as_str())
            .unwrap_or_default()
            .trim();

        // gpt-4o-transcribe treats `language` as a hint and can answer short
        // or accented English clips in Devanagari, Cyrillic, Tamil, etc.
        if is_english_language(language.as_deref()) && is_wrong_script_for_english(text) {
            let expected_language = language.unwrap_or_else(|| "en".to_string());
            let duration_s = audio.len() as f64 / 16000.0;
            if self.supports_english_script_retry() {
                match self.english_script_retry(wav, &expected_language).await {
                    Ok(text) => {
                        debug!(
                            "{}: English script retry recovered {:.2}s chunk (model: {})",
                            self.provider_label, duration_s, self.model
                        );
                        return Ok(TranscriptResult {
                            text,
                            confidence: None,
                            is_partial: false,
                        });
                    }
                    Err(outcome) => debug!(
                        "{}: dropped {:.2}s chunk with non-Latin output for '{}'; English script retry failed: {} (model: {})",
                        self.provider_label, duration_s, expected_language, outcome, self.model
                    ),
                }
            } else {
                debug!(
                    "{}: dropped {:.2}s chunk with non-Latin output for '{}' (model: {})",
                    self.provider_label, duration_s, expected_language, self.model
                );
            }
            return Err(TranscriptionError::ScriptMismatch { expected_language });
        }

        Ok(TranscriptResult {
            text: text.to_string(),
            confidence: None,
            is_partial: false,
        })
    }

    async fn is_model_loaded(&self) -> bool {
        !self.api_key.is_empty()
    }

    async fn get_current_model(&self) -> Option<String> {
        if self.api_key.is_empty() {
            return None;
        }
        Some(self.model.clone())
    }

    fn provider_name(&self) -> &'static str {
        self.provider_label
    }

    fn is_cloud(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Read one HTTP request (headers plus Content-Length body) as lossy text.
    async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = socket.read(&mut chunk).await.unwrap();
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
            if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let headers_end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let headers = String::from_utf8_lossy(&raw[..headers_end]).to_lowercase();
        let content_length = headers
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0);
        while raw.len() < headers_end + content_length {
            let n = socket.read(&mut chunk).await.unwrap();
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
        }
        String::from_utf8_lossy(&raw[headers_end..]).into_owned()
    }

    /// Mock endpoint answering requests in order with `(status, json body)`;
    /// requests past the script get HTTP 500. Returns the endpoint URL and
    /// the recorded request bodies.
    async fn mock_server(
        responses: Vec<(u16, String)>,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = requests.clone();
        tokio::spawn(async move {
            for i in 0.. {
                let (mut socket, _) = listener.accept().await.unwrap();
                let body = read_request(&mut socket).await;
                recorded.lock().unwrap().push(body);
                let (status, json) = responses
                    .get(i)
                    .cloned()
                    .unwrap_or((500, r#"{"error":"unexpected request"}"#.to_string()));
                let resp = format!(
                    "HTTP/1.1 {status} Mock\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{json}",
                    json.len()
                );
                socket.write_all(resp.as_bytes()).await.unwrap();
            }
        });
        (format!("http://{}", addr), requests)
    }

    fn text_json(text: &str) -> (u16, String) {
        (200, serde_json::json!({ "text": text }).to_string())
    }

    fn provider(endpoint: &str, model: &str, label: &'static str) -> CloudTranscriptionProvider {
        CloudTranscriptionProvider::with_endpoint(
            endpoint,
            "test-key".to_string(),
            model.to_string(),
            label,
        )
    }

    // 125 ms of 16 kHz audio (above MIN_CLOUD_SAMPLES)
    fn audio() -> Vec<f32> {
        vec![0.1f32; 2000]
    }

    fn has_field(body: &str, name: &str) -> bool {
        body.contains(&format!("name=\"{name}\""))
    }

    const HINDI: &str = "मैं आज रिपोर्ट भेजूंगा";
    const TAMIL: &str = "நான் இன்று அறிக்கை அனுப்புகிறேன்";
    const RUSSIAN: &str = "Я отправлю отчёт сегодня";

    /// A transient transport failure (first connection dropped) must be
    /// retried instead of failing the call; the second attempt succeeds.
    #[tokio::test]
    async fn test_transient_transport_error_is_retried() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            // Attempt 1: accept, then drop immediately -> transport error client-side.
            // A `_socket` binding would keep the connection open until the task ends,
            // so the first attempt would only fail at the 300 s request timeout.
            let (socket, _) = listener.accept().await.unwrap();
            drop(socket);
            // Attempt 2: drain the request, then answer
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request(&mut socket).await;
            let resp = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 18\r\n\r\n{\"text\":\"retried\"}";
            socket.write_all(resp).await.unwrap();
        });

        let provider = provider(&format!("http://{}", addr), "test-model", "OpenAI");
        let result = provider.transcribe(audio(), None).await;

        let result = result.expect("transient failure on first attempt must be retried, not propagated");
        assert_eq!(result.text, "retried");
    }

    #[test]
    fn test_normalize_cloud_language() {
        for input in [None, Some(""), Some("   "), Some("auto"), Some("AUTO"), Some("auto-translate")] {
            assert_eq!(normalize_cloud_language(input), None, "{input:?}");
        }
        assert_eq!(normalize_cloud_language(Some("en")), Some("en".to_string()));
        assert_eq!(normalize_cloud_language(Some(" EN-US ")), Some("en-us".to_string()));
    }

    #[test]
    fn test_is_english_language() {
        for lang in ["en", "en-us", "en_gb"] {
            assert!(is_english_language(Some(lang)), "{lang}");
        }
        for lang in [None, Some("es"), Some("eng"), Some("hi")] {
            assert!(!is_english_language(lang), "{lang:?}");
        }
    }

    #[tokio::test]
    async fn test_auto_languages_omit_language_field() {
        for (lang, expect_field) in [("auto", false), ("auto-translate", false), ("en", true)] {
            let (url, requests) = mock_server(vec![text_json("hello")]).await;
            let result = provider(&url, "gpt-4o-transcribe", "OpenAI")
                .transcribe(audio(), Some(lang.to_string()))
                .await
                .unwrap();
            assert_eq!(result.text, "hello");
            let requests = requests.lock().unwrap();
            assert_eq!(requests.len(), 1, "{lang}");
            assert_eq!(has_field(&requests[0], "language"), expect_field, "{lang}");
            assert!(!has_field(&requests[0], "prompt"), "{lang}");
            assert!(!has_field(&requests[0], "temperature"), "{lang}");
        }
    }

    #[test]
    fn test_is_wrong_script_for_english() {
        for text in [
            HINDI,
            TAMIL,
            RUSSIAN,
            "Я надішлю звіт сьогодні",               // Ukrainian
            "నేను ఈరోజు నివేదిక పంపుతాను",           // Telugu
            "ನಾನು ಇಂದು ವರದಿ ಕಳುಹಿಸುತ್ತೇನೆ",         // Kannada
            "ഞാൻ ഇന്ന് റിപ്പോർട്ട് അയയ്ക്കും",       // Malayalam
            "سأرسل التقرير اليوم",                    // Arabic
            "我今天会发送报告",                         // Chinese
            "今日レポートを送ります",                   // Japanese
        ] {
            assert!(is_wrong_script_for_english(text), "{text}");
        }
        for text in [
            "We will send the report today.",
            "café naïve résumé",
            "ok",
            "yes",
            "अरे", // fewer than 4 letters (vowel signs are marks)
            "",
            "123, 456 — 7.89!",
            "We presented the report in Москва today",
        ] {
            assert!(!is_wrong_script_for_english(text), "{text}");
        }
    }

    #[test]
    fn test_supports_english_script_retry() {
        for model in ["gpt-4o-transcribe", "gpt-4o-transcribe-2025-03-20", "gpt-4o-mini-transcribe", " GPT-4o-Transcribe "] {
            assert!(provider("http://x", model, "OpenAI").supports_english_script_retry(), "{model}");
        }
        for model in ["whisper-1", "gpt-transcribe", "gpt-4o-transcribe-diarize", "gpt-4o-transcriber"] {
            assert!(!provider("http://x", model, "OpenAI").supports_english_script_retry(), "{model}");
        }
        for model in ["openai/gpt-4o-transcribe", "gpt-4o-transcribe", "openai/whisper-1"] {
            assert!(!provider("http://x", model, "OpenRouter").supports_english_script_retry(), "{model}");
        }
    }

    #[test]
    fn test_is_retry_prompt_echo() {
        for text in [
            ENGLISH_SCRIPT_RETRY_PROMPT,
            "english conversation transcribe spoken english in the latin alphabet only",
            "ENGLISH CONVERSATION!!! Transcribe spoken English, in the Latin alphabet only...",
            "Transcribe spoken English in the Latin alphabet.",
            "English conversation.",
            "  english   conversation ",
        ] {
            assert!(is_retry_prompt_echo(text), "{text}");
        }
        for text in [
            "We had an English conversation about the roadmap.",
            "Please send the report today.",
            "The Latin course starts Monday.",
        ] {
            assert!(!is_retry_prompt_echo(text), "{text}");
        }
    }

    #[tokio::test]
    async fn test_wrong_script_retry_recovers_english() {
        let (url, requests) =
            mock_server(vec![text_json(HINDI), text_json(" I will send the report today. ")]).await;
        let result = provider(&url, "gpt-4o-transcribe", "OpenAI")
            .transcribe(audio(), Some("en".to_string()))
            .await
            .unwrap();
        assert_eq!(result.text, "I will send the report today.");
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(!has_field(&requests[0], "prompt"));
        assert!(has_field(&requests[1], "prompt"));
        assert!(requests[1].contains(ENGLISH_SCRIPT_RETRY_PROMPT));
        assert!(has_field(&requests[1], "language") && requests[1].contains("\r\n\r\nen\r\n"));
    }

    /// A failed retry of any kind ends in ScriptMismatch after exactly 2 requests.
    #[tokio::test]
    async fn test_wrong_script_retry_failures_are_script_mismatch() {
        for (first, retry) in [
            (TAMIL, text_json(ENGLISH_SCRIPT_RETRY_PROMPT)),
            (RUSSIAN, text_json(RUSSIAN)),
            (HINDI, (429, r#"{"error":"rate limited"}"#.to_string())),
            (HINDI, (200, "not json".to_string())),
            (HINDI, text_json("   ")),
        ] {
            let (url, requests) = mock_server(vec![text_json(first), retry.clone()]).await;
            let result = provider(&url, "gpt-4o-mini-transcribe", "OpenAI")
                .transcribe(audio(), Some("en".to_string()))
                .await;
            assert!(
                matches!(&result, Err(TranscriptionError::ScriptMismatch { expected_language }) if expected_language == "en"),
                "{retry:?}: {result:?}"
            );
            assert_eq!(requests.lock().unwrap().len(), 2, "{retry:?}");
        }
    }

    #[tokio::test]
    async fn test_wrong_script_without_retry_support_is_script_mismatch() {
        for (model, label) in [("whisper-1", "OpenAI"), ("openai/gpt-4o-transcribe", "OpenRouter")] {
            let (url, requests) = mock_server(vec![text_json(HINDI)]).await;
            let result = provider(&url, model, label)
                .transcribe(audio(), Some("en".to_string()))
                .await;
            assert!(
                matches!(result, Err(TranscriptionError::ScriptMismatch { .. })),
                "{model}"
            );
            assert_eq!(requests.lock().unwrap().len(), 1, "{model}");
        }
    }

    #[tokio::test]
    async fn test_auto_language_accepts_non_latin_output() {
        let (url, requests) = mock_server(vec![text_json(HINDI)]).await;
        let result = provider(&url, "gpt-4o-transcribe", "OpenAI")
            .transcribe(audio(), Some("auto".to_string()))
            .await
            .unwrap();
        assert_eq!(result.text, HINDI);
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(!has_field(&requests[0], "language"));
    }

    #[test]
    fn test_transcription_model_ids() {
        let openai = serde_json::json!({"data": [
            {"id": "gpt-4o"}, {"id": "whisper-1"}, {"id": "gpt-4o-transcribe"},
            {"id": "gpt-4o-mini-transcribe"}, {"id": "gpt-4o-transcribe-diarize"},
            {"id": "text-embedding-3-small"}, {"id": "tts-1"}
        ]});
        assert_eq!(
            transcription_model_ids("openai", &openai),
            vec!["gpt-4o-mini-transcribe", "gpt-4o-transcribe", "whisper-1"]
        );

        let openrouter = serde_json::json!({"data": [
            {"id": "openai/whisper-1", "architecture": {"output_modalities": ["transcription"]}},
            {"id": "openai/gpt-4o", "architecture": {"output_modalities": ["text"]}},
            {"id": "vendor/no-architecture"}
        ]});
        assert_eq!(
            transcription_model_ids("openrouter", &openrouter),
            vec!["openai/whisper-1"]
        );

        assert!(transcription_model_ids("openai", &serde_json::json!({})).is_empty());
    }

    #[test]
    fn test_is_valid_model() {
        for (p, m) in [
            ("openrouter", "x-ai/grok-stt-2.0"),
            ("openrouter", "openai/whisper-1"),
            ("openai", "whisper-1"),
            ("openai", "gpt-4o-mini-transcribe"),
        ] {
            assert!(CloudTranscriptionProvider::is_valid_model(p, m), "{p} {m}");
        }
        for p in ["openai", "openrouter"] {
            for m in ["small", "large-v3", "parakeet-tdt-0.6b-v3-int8", ""] {
                assert!(!CloudTranscriptionProvider::is_valid_model(p, m), "{p} {m}");
            }
        }
        for (p, m) in [
            ("openai", "openai/whisper-1"),
            ("openrouter", "gpt-4o-transcribe"),
            ("openai", "gpt-4o"),
            ("parakeet", "whisper-1"),
        ] {
            assert!(!CloudTranscriptionProvider::is_valid_model(p, m), "{p} {m}");
        }
    }
}
