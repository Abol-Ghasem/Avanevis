//! HTTPS transport for Gemini via ureq (rustls). The API key travels in a
//! header, never in the URL, and is never logged.

use std::time::Duration;

use crate::ai::{ProxyConfig, Transport};

pub struct UreqTransport;

impl Transport for UreqTransport {
    fn post_generate(
        &self,
        model: &str,
        api_key: &str,
        body_json: &str,
        proxy: Option<&ProxyConfig>,
        timeout: Duration,
    ) -> Result<(u16, String), String> {
        let proxy = match proxy {
            Some(p) => Some(
                ureq::Proxy::new(&p.to_url()).map_err(|e| format!("proxy: {e}"))?,
            ),
            None => None,
        };
        let proxy_used = proxy.is_some();
        let config = ureq::Agent::config_builder()
            .proxy(proxy)
            .timeout_global(Some(timeout))
            .timeout_resolve(Some(Duration::from_secs(3)))
            .timeout_connect(Some(Duration::from_secs(4)))
            .timeout_per_read(Some(timeout))
            .timeout_per_write(Some(Duration::from_secs(4)))
            .http_status_as_error(false)
            .build();
        let agent: ureq::Agent = config.into();
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent",
            model.trim()
        );
        crate::storage::logger::log_event(
            crate::storage::logger::LogLevel::Info,
            "ai-net",
            format!(
                "POST generateContent model={} proxy={} timeout={:?}",
                model.trim(),
                proxy_used,
                timeout
            ),
        );
        let started = std::time::Instant::now();
        let mut resp = agent
            .post(&url)
            .header("x-goog-api-key", api_key)
            .header("content-type", "application/json")
            .header("connection", "close")
            .send(body_json)
            .map_err(|e| {
                crate::storage::logger::log_event(
                    crate::storage::logger::LogLevel::Warn,
                    "ai-net",
                    format!("request failed after {:?}: {e}", started.elapsed()),
                );
                e.to_string()
            })?;
        let status = resp.status().as_u16();
        crate::storage::logger::log_event(
            crate::storage::logger::LogLevel::Info,
            "ai-net",
            format!("response HTTP {status} after {:?}", started.elapsed()),
        );
        let body = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| e.to_string())?;
        Ok((status, body))
    }
}

/// Fetch the model list from Gemini with the first key.
pub fn fetch_models(
    api_key: &str,
    proxy: Option<&ProxyConfig>,
    timeout: Duration,
) -> Result<Vec<String>, String> {
    let proxy = match proxy {
        Some(p) => Some(ureq::Proxy::new(&p.to_url()).map_err(|e| format!("proxy: {e}"))?),
        None => None,
    };
    let config = ureq::Agent::config_builder()
        .proxy(proxy)
        .timeout_global(Some(timeout))
            .timeout_resolve(Some(Duration::from_secs(3)))
            .timeout_connect(Some(Duration::from_secs(4)))
            .timeout_per_read(Some(timeout))
            .timeout_per_write(Some(Duration::from_secs(4)))
        .http_status_as_error(false)
        .build();
    let agent: ureq::Agent = config.into();
    let mut resp = agent
        .get("https://generativelanguage.googleapis.com/v1beta/models?pageSize=100")
        .header("x-goog-api-key", api_key)
        .header("connection", "close")
        .call()
        .map_err(|e| e.to_string())?;
    if resp.status().as_u16() != 200 {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    let body = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
    let models = crate::ai::parse_models_response(&body);
    if models.is_empty() {
        return Err("empty model list".into());
    }
    Ok(models)
}

fn agent_for(proxy: Option<&ProxyConfig>, timeout: Duration) -> Result<ureq::Agent, String> {
    let proxy = match proxy {
        Some(p) => Some(ureq::Proxy::new(&p.to_url()).map_err(|e| format!("proxy: {e}"))?),
        None => None,
    };
    Ok(ureq::Agent::config_builder()
        .proxy(proxy)
        .timeout_global(Some(timeout))
        .timeout_resolve(Some(Duration::from_secs(3)))
        .timeout_connect(Some(Duration::from_secs(4)))
        .timeout_per_read(Some(timeout))
        .timeout_per_write(Some(Duration::from_secs(4)))
        .http_status_as_error(false)
        .build()
        .into())
}

/// OpenAI-compatible chat completion. Returns corrected text.
/// Tries reasoning_effort "none" first (fast on reasoning models),
/// then without the parameter, then "low", on HTTP 400/422.
pub fn post_chat(
    base_url: &str,
    api_key: &str,
    model: &str,
    system_prompt: &str,
    user_text: &str,
    proxy: Option<&ProxyConfig>,
    timeout: Duration,
) -> Result<String, String> {
    let max_tokens = (user_text.chars().count() * 2 + 512).clamp(512, 4096);
    let mut last_err = String::new();
    for effort in [Some("none"), None, Some("low")] {
        match post_chat_once(base_url, api_key, model, system_prompt, user_text, proxy, timeout, effort, max_tokens) {
            Ok(text) => return Ok(text),
            Err(e) => {
                let rejected = e.starts_with("HTTP 400") || e.starts_with("HTTP 422");
                last_err = e;
                if !rejected {
                    return Err(last_err);
                }
                crate::storage::logger::log_event(
                    crate::storage::logger::LogLevel::Warn,
                    "ai-net",
                    format!("reasoning_effort {effort:?} rejected; retrying with next fallback"),
                );
            }
        }
    }
    Err(last_err)
}

fn post_chat_once(
    base_url: &str,
    api_key: &str,
    model: &str,
    system_prompt: &str,
    user_text: &str,
    proxy: Option<&ProxyConfig>,
    timeout: Duration,
    effort: Option<&str>,
    max_tokens: usize,
) -> Result<String, String> {
    let agent = agent_for(proxy, timeout)?;
    let url = format!("{}/chat/completions", base_url.trim().trim_end_matches('/'));
    let mut body = serde_json::json!({
        "model": model.trim(),
        "messages": [
            {"role": "system", "content": system_prompt},
            {"role": "user", "content": if system_prompt.contains("<dictation>") {
                format!("<dictation>\n{user_text}\n</dictation>")
            } else {
                user_text.to_string()
            }}
        ],
        "temperature": 0,
        "max_tokens": max_tokens
    });
    if let Some(e) = effort {
        body["reasoning_effort"] = serde_json::Value::String(e.to_string());
    }
    let body = body.to_string();
    crate::storage::logger::log_event(
        crate::storage::logger::LogLevel::Info,
        "ai-net",
        format!("POST chat/completions model={} proxy={} effort={effort:?} timeout={:?}", model.trim(), proxy.is_some(), timeout),
    );
    let started = std::time::Instant::now();
    let mut resp = agent
        .post(&url)
        .header("authorization", &format!("Bearer {api_key}"))
        .header("content-type", "application/json")
        .header("connection", "close")
        .send(&body)
        .map_err(|e| {
            crate::storage::logger::log_event(
                crate::storage::logger::LogLevel::Warn,
                "ai-net",
                format!("chat request failed after {:?}: {e}", started.elapsed()),
            );
            e.to_string()
        })?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
    crate::storage::logger::log_event(
        crate::storage::logger::LogLevel::Info,
        "ai-net",
        format!("chat response HTTP {status} {} bytes after {:?}", text.len(), started.elapsed()),
    );
    if status != 200 {
        let detail: String = text.chars().take(300).collect();
        return Err(format!("HTTP {status}: {detail}"));
    }
    parse_chat_content(&text)
}

/// OpenAI-compatible model list.
pub fn fetch_models_openai(
    base_url: &str,
    api_key: &str,
    proxy: Option<&ProxyConfig>,
    timeout: Duration,
) -> Result<Vec<String>, String> {
    let agent = agent_for(proxy, timeout)?;
    let url = format!("{}/models", base_url.trim().trim_end_matches('/'));
    crate::storage::logger::log_event(
        crate::storage::logger::LogLevel::Info,
        "ai-net",
        format!("GET /models host={} proxy={} timeout={:?}",
            base_url.trim().trim_end_matches('/'), proxy.is_some(), timeout),
    );
    let started = std::time::Instant::now();
    let mut resp = agent
        .get(&url)
        .header("authorization", &format!("Bearer {api_key}"))
        .header("connection", "close")
        .call()
        .map_err(|e| {
            crate::storage::logger::log_event(
                crate::storage::logger::LogLevel::Warn,
                "ai-net",
                format!("GET /models failed after {:?}: {e}", started.elapsed()),
            );
            e.to_string()
        })?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
    crate::storage::logger::log_event(
        crate::storage::logger::LogLevel::Info,
        "ai-net",
        format!("GET /models HTTP {status} after {:?}", started.elapsed()),
    );
    if status != 200 {
        let detail: String = text.chars().take(300).collect();
        return Err(format!("HTTP {status}: {detail}"));
    }
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let mut models: Vec<String> = v["data"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m["id"].as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    models.sort();
    if models.is_empty() {
        return Err("فهرست مدل‌ها خالی است".into());
    }
    Ok(models)
}

/// Robust chat-response parser: clean JSON, JSON+trailing, concatenated
/// JSON objects, SSE `data:` lines, and NDJSON with delta chunks.
pub fn parse_chat_content(text: &str) -> Result<String, String> {
    let mut contents: Vec<String> = Vec::new();
    let mut deltas: Vec<String> = Vec::new();
    let mut saw_reasoning = false;
    let consider = |v: &serde_json::Value, contents: &mut Vec<String>, deltas: &mut Vec<String>, saw_reasoning: &mut bool| {
        if let Some(choices) = v["choices"].as_array() {
            for c in choices {
                if let Some(s) = c["message"]["content"].as_str() {
                    if !s.trim().is_empty() {
                        contents.push(s.trim().to_string());
                    }
                }
                if let Some(s) = c["delta"]["content"].as_str() {
                    if !s.is_empty() {
                        deltas.push(s.to_string());
                    }
                }
                if c["message"]["reasoning_content"].as_str().is_some_and(|s| !s.is_empty()) {
                    *saw_reasoning = true;
                }
            }
        }
    };
    // SSE / NDJSON lines first if present.
    let mut line_mode = false;
    for line in text.lines() {
        let line = line.trim();
        let payload = if let Some(p) = line.strip_prefix("data:") {
            line_mode = true;
            p.trim()
        } else if line.starts_with('{') {
            line
        } else {
            continue;
        };
        if payload == "[DONE]" || payload.is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(payload) {
            consider(&v, &mut contents, &mut deltas, &mut saw_reasoning);
        }
    }
    if contents.is_empty() && !line_mode {
        // Stream of concatenated JSON values (handles trailing characters).
        let stream = serde_json::Deserializer::from_str(text).into_iter::<serde_json::Value>();
        for v in stream.flatten() {
            consider(&v, &mut contents, &mut deltas, &mut saw_reasoning);
        }
    }
    if contents.is_empty() && !deltas.is_empty() {
        return Ok(deltas.concat().trim().to_string());
    }
    if contents.is_empty() {
        if saw_reasoning {
            return Err("مدل فقط reasoning برگرداند و متن نهایی خالی بود".into());
        }
        return Err(format!(
            "پاسخ API قابل خواندن نبود (طول پاسخ {} بایت)",
            text.len()
        ));
    }
    Ok(contents.last().unwrap().clone())
}

#[cfg(test)]
mod parse_tests {
    use super::parse_chat_content;

    #[test]
    fn clean_json() {
        let t = r#"{"choices":[{"message":{"content":"سلام دنیا"}}]}"#;
        assert_eq!(parse_chat_content(t).unwrap(), "سلام دنیا");
    }
    #[test]
    fn trailing_characters() {
        let t = "{\"choices\":[{\"message\":{\"content\":\"متن اصلاح‌شده\"}}]}garbage{\"x\":1}";
        assert_eq!(parse_chat_content(t).unwrap(), "متن اصلاح‌شده");
    }
    #[test]
    fn two_json_objects() {
        let t = "{\"choices\":[{\"message\":{\"content\":\"اول\"}}]}{\"choices\":[{\"message\":{\"content\":\"دوم\"}}]}";
        assert_eq!(parse_chat_content(t).unwrap(), "دوم");
    }
    #[test]
    fn sse_delta() {
        let t = "data: {\"choices\":[{\"delta\":{\"content\":\"سلام \"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"دنیا\"}}]}\n\ndata: [DONE]\n";
        assert_eq!(parse_chat_content(t).unwrap(), "سلام دنیا");
    }
    #[test]
    fn ndjson() {
        let t = "{\"choices\":[{\"message\":{\"content\":\"خط اول\"}}]}\n{\"choices\":[{\"message\":{\"content\":\"خط دوم\"}}]}";
        assert_eq!(parse_chat_content(t).unwrap(), "خط دوم");
    }
    #[test]
    fn reasoning_only() {
        let t = r#"{"choices":[{"message":{"content":"","reasoning_content":"فکر می‌کنم"}}]}"#;
        assert!(parse_chat_content(t).unwrap_err().contains("reasoning"));
    }
}
