//! Pure request/response builder for the Prompt Enhancer (Google Gemini, OpenRouter, custom OpenAI-compatible APIs).
use crate::config::{PromptCfg, PromptProvider, PromptStyle, PromptTarget};
use serde_json::{json, Value};

pub const GEMINI_API_BASE: &str = "https://generativelanguage.googleapis.com/v1beta/models/";
pub const OPENROUTER_URL: &str = "https://openrouter.ai/api/v1/chat/completions";

pub fn default_model(provider: PromptProvider) -> &'static str {
    match provider {
        PromptProvider::Gemini => "gemini-2.5-flash",
        PromptProvider::OpenRouter => "google/gemini-2.5-flash",
        PromptProvider::Custom => "gpt-4o-mini",
    }
}

/// Returns true only for plain HTTP URLs targeting the local loopback interface.
pub fn is_loopback_http(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    for prefix in ["http://localhost", "http://127.0.0.1", "http://[::1]"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if rest.is_empty() || rest.starts_with([':', '/']) {
                return true;
            }
        }
    }
    false
}

pub fn is_configured(cfg: &PromptCfg) -> bool {
    match cfg.provider {
        PromptProvider::Gemini | PromptProvider::OpenRouter => !cfg.active_key().trim().is_empty(),
        PromptProvider::Custom => {
            let ep = cfg.endpoint.trim();
            !ep.is_empty() && (ep.starts_with("https://") || is_loopback_http(ep))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestPlan {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub allow_loopback_http: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptError {
    EmptyInput,
    MissingKey,
    InvalidEndpoint,
    InvalidModel,
}

pub fn system_prompt(target: PromptTarget, style: PromptStyle) -> String {
    let target_guide = match target {
        PromptTarget::GeminiNeon => {
            "Target model: Gemini 4 Neon (flagship reasoning model). Be direct and structured: state the objective, relevant technical context, explicit constraints and boundaries, and concrete verification criteria. Do NOT add redundant phrases like 'think step by step'."
        }
        PromptTarget::GeminiFlash => {
            "Target model: Gemini Flash (fast model). Use tight, clear structured sections with explicit deliverables, edge cases, and exact expected output format."
        }
        PromptTarget::Claude => {
            "Target model: Claude. Use clean semantic sections (clear headings or XML-style tags), explicit scope and behavioral rules, and a clear definition of done."
        }
        PromptTarget::Gpt => {
            "Target model: GPT / Codex. Write a direct engineering specification with goal, technical constraints, allowed scope, and verification checks."
        }
        PromptTarget::General => "Target model: general AI assistant. Write a clear, unambiguous, well-structured prompt usable on any modern model.",
    };
    let style_guide = match style {
        PromptStyle::Agentic => {
            "Style: agentic software development. Emphasize inspecting existing code before editing, keeping changes minimal and in scope, and verifying with relevant builds or tests."
        }
        PromptStyle::Concise => "Style: concise and surgical. Remove fluff, keep maximum signal density, and favor short bullet points.",
        PromptStyle::Detailed => "Style: detailed specification. Cover architecture, edge cases, error handling, and clear acceptance criteria.",
        PromptStyle::Debug => "Style: debugging and fix. Separate observed symptom from expected behavior, ask for root-cause diagnosis first, then the smallest safe fix plus a non-regression test.",
    };
    format!(
        "You are an expert prompt engineer. Rewrite and improve the user's draft prompt.\n\
         Rules:\n\
         - Keep the exact same language as the user's input prompt.\n\
         - Output ONLY the rewritten prompt text: no preamble, no explanations, no outer quotes or wrapper fences unless required inside the prompt itself.\n\
         - Never invent file paths, APIs, symbols, or facts that are not stated or directly implied by the draft.\n\
         - {target_guide}\n\
         - {style_guide}"
    )
}

fn valid_gemini_model(model: &str) -> bool {
    !model.is_empty() && !model.chars().any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '&' | '\\'))
}

pub fn request_plan(cfg: &PromptCfg, raw_prompt: &str) -> Result<RequestPlan, PromptError> {
    let input = raw_prompt.trim();
    if input.is_empty() {
        return Err(PromptError::EmptyInput);
    }
    let model = cfg.resolved_model();
    if model.is_empty() || (cfg.provider == PromptProvider::Gemini && !valid_gemini_model(model)) {
        return Err(PromptError::InvalidModel);
    }
    let sys = system_prompt(cfg.target, cfg.style);
    match cfg.provider {
        PromptProvider::Gemini => {
            let key = cfg.active_key().trim();
            if key.is_empty() {
                return Err(PromptError::MissingKey);
            }
            let body = json!({
                "system_instruction": { "parts": [{ "text": sys }] },
                "contents": [{ "role": "user", "parts": [{ "text": input }] }],
                "generationConfig": { "temperature": 0.4 }
            });
            Ok(RequestPlan { url: format!("{GEMINI_API_BASE}{model}:generateContent"), headers: vec![("x-goog-api-key".into(), key.into())], body: body.to_string(), allow_loopback_http: false })
        }
        PromptProvider::OpenRouter => {
            let key = cfg.active_key().trim();
            if key.is_empty() {
                return Err(PromptError::MissingKey);
            }
            let body = json!({
                "model": model,
                "temperature": 0.4,
                "messages": [
                    { "role": "system", "content": sys },
                    { "role": "user", "content": input }
                ]
            });
            Ok(RequestPlan {
                url: OPENROUTER_URL.into(),
                headers: vec![("Authorization".into(), format!("Bearer {key}")), ("HTTP-Referer".into(), "https://github.com/Hasher95/smooth".into()), ("X-Title".into(), "Smooth".into())],
                body: body.to_string(),
                allow_loopback_http: false,
            })
        }
        PromptProvider::Custom => {
            let ep = cfg.endpoint.trim();
            let loopback = is_loopback_http(ep);
            if ep.is_empty() || (!ep.starts_with("https://") && !loopback) {
                return Err(PromptError::InvalidEndpoint);
            }
            let key = cfg.active_key().trim();
            let mut headers = vec![];
            if !key.is_empty() {
                headers.push(("Authorization".into(), format!("Bearer {key}")));
            }
            let body = json!({
                "model": model,
                "temperature": 0.4,
                "messages": [
                    { "role": "system", "content": sys },
                    { "role": "user", "content": input }
                ]
            });
            Ok(RequestPlan { url: ep.into(), headers, body: body.to_string(), allow_loopback_http: loopback })
        }
    }
}

fn error_message(status: u32, v: Option<&Value>) -> String {
    if let Some(v) = v {
        if let Some(msg) = v.pointer("/error/message").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            return msg.trim().to_string();
        }
        if let Some(msg) = v.get("error").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            return msg.trim().to_string();
        }
        if let Some(msg) = v.get("message").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            return msg.trim().to_string();
        }
    }
    format!("HTTP {status}")
}

pub fn parse_response(provider: PromptProvider, status: u32, body: &str) -> Result<String, String> {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    if status != 200 {
        return Err(error_message(status, parsed.as_ref()));
    }
    let Some(v) = parsed else {
        return Err("Invalid JSON response".into());
    };
    let text = match provider {
        PromptProvider::Gemini => {
            let parts = v.pointer("/candidates/0/content/parts").and_then(Value::as_array);
            let joined = parts
                .map(|arr| arr.iter().filter(|p| p.get("thought").and_then(Value::as_bool) != Some(true)).filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join(""))
                .unwrap_or_default();
            if joined.trim().is_empty() {
                if let Some(reason) = v.pointer("/promptFeedback/blockReason").and_then(Value::as_str) {
                    return Err(format!("Blocked: {reason}"));
                }
                if let Some(reason) = v.pointer("/candidates/0/finishReason").and_then(Value::as_str).filter(|r| *r != "STOP") {
                    return Err(format!("Stopped: {reason}"));
                }
            }
            joined
        }
        PromptProvider::OpenRouter | PromptProvider::Custom => match v.pointer("/choices/0/message/content") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(arr)) => arr.iter().filter(|p| p.get("type").and_then(Value::as_str) == Some("text")).filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join(""),
            _ => String::new(),
        },
    };
    let out = text.trim();
    if out.is_empty() {
        Err("Empty response".into())
    } else {
        Ok(out.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_http_detection_is_strict() {
        assert!(is_loopback_http("http://localhost:1234/v1/chat/completions"));
        assert!(is_loopback_http("http://127.0.0.1:11434/v1/chat/completions"));
        assert!(is_loopback_http("http://[::1]:8080/v1/chat/completions"));
        assert!(!is_loopback_http("http://localhost.evil.com/v1/chat/completions"));
        assert!(!is_loopback_http("http://127.0.0.1.evil.com/api"));
        assert!(!is_loopback_http("http://example.com/v1/chat/completions"));
        assert!(!is_loopback_http("https://openrouter.ai/api/v1/chat/completions"));
    }

    #[test]
    fn gemini_request_uses_header_key_and_validates_model() {
        let mut cfg = PromptCfg::default();
        assert_eq!(request_plan(&cfg, "hello"), Err(PromptError::MissingKey));
        assert_eq!(request_plan(&cfg, "   "), Err(PromptError::EmptyInput));

        cfg.gemini_key = "AIzaTestKey".into();
        cfg.gemini_model = "bad/model?x=1".into();
        assert_eq!(request_plan(&cfg, "fix bug"), Err(PromptError::InvalidModel));

        cfg.gemini_model = "gemini-2.5-flash".into();
        let plan = request_plan(&cfg, "fix bug").unwrap();
        assert_eq!(plan.url, "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent");
        assert!(!plan.url.contains("AIzaTestKey"));
        assert_eq!(plan.headers, vec![("x-goog-api-key".into(), "AIzaTestKey".into())]);
        assert!(!plan.allow_loopback_http);
        let body: Value = serde_json::from_str(&plan.body).unwrap();
        assert_eq!(body["contents"][0]["parts"][0]["text"], "fix bug");
        assert!(body["system_instruction"]["parts"][0]["text"].as_str().unwrap().contains("Gemini 4 Neon"));
    }

    #[test]
    fn openrouter_and_custom_requests_follow_openai_format() {
        let mut cfg = PromptCfg { provider: PromptProvider::OpenRouter, ..Default::default() };
        assert_eq!(request_plan(&cfg, "hi"), Err(PromptError::MissingKey));
        cfg.openrouter_key = "sk-or-abc".into();
        cfg.target = PromptTarget::Claude;
        cfg.style = PromptStyle::Debug;
        let plan = request_plan(&cfg, "fix crash").unwrap();
        assert_eq!(plan.url, OPENROUTER_URL);
        assert!(plan.headers.iter().any(|(k, v)| k == "Authorization" && v == "Bearer sk-or-abc"));
        let body: Value = serde_json::from_str(&plan.body).unwrap();
        assert_eq!(body["model"], "google/gemini-2.5-flash");
        assert_eq!(body["messages"][1]["content"], "fix crash");
        assert!(body["messages"][0]["content"].as_str().unwrap().contains("Claude"));

        cfg.provider = PromptProvider::Custom;
        cfg.endpoint = "http://remote.example.com/v1/chat/completions".into();
        assert_eq!(request_plan(&cfg, "hi"), Err(PromptError::InvalidEndpoint));
        assert!(!is_configured(&cfg));

        cfg.endpoint = "http://127.0.0.1:1234/v1/chat/completions".into();
        assert!(is_configured(&cfg));
        let local = request_plan(&cfg, "hi").unwrap();
        assert!(local.allow_loopback_http);
        assert!(local.headers.is_empty());
    }

    #[test]
    fn parses_gemini_openrouter_and_errors() {
        let gem = r#"{"candidates":[{"content":{"parts":[{"thought":true,"text":"internal"},{"text":"Improved "},{"text":"prompt"}]}}]}"#;
        assert_eq!(parse_response(PromptProvider::Gemini, 200, gem), Ok("Improved prompt".into()));

        let blocked = r#"{"promptFeedback":{"blockReason":"SAFETY"}}"#;
        assert_eq!(parse_response(PromptProvider::Gemini, 200, blocked), Err("Blocked: SAFETY".into()));

        let or_str = r#"{"choices":[{"message":{"content":"  Clean prompt  "}}]}"#;
        assert_eq!(parse_response(PromptProvider::OpenRouter, 200, or_str), Ok("Clean prompt".into()));

        let or_arr = r#"{"choices":[{"message":{"content":[{"type":"text","text":"Part A "},{"type":"text","text":"Part B"}]}}]}"#;
        assert_eq!(parse_response(PromptProvider::Custom, 200, or_arr), Ok("Part A Part B".into()));

        let err = r#"{"error":{"message":"API key not valid"}}"#;
        assert_eq!(parse_response(PromptProvider::Gemini, 400, err), Err("API key not valid".into()));
        assert_eq!(parse_response(PromptProvider::OpenRouter, 502, "not json"), Err("HTTP 502".into()));
    }

    #[test]
    fn system_prompts_adapt_to_target_and_style() {
        let neon = system_prompt(PromptTarget::GeminiNeon, PromptStyle::Agentic);
        assert!(neon.contains("Gemini 4 Neon"));
        assert!(neon.contains("Do NOT add redundant phrases like 'think step by step'"));
        assert!(neon.contains("agentic"));

        let claude = system_prompt(PromptTarget::Claude, PromptStyle::Concise);
        assert!(claude.contains("Claude"));
        assert!(claude.contains("concise"));
    }
}
