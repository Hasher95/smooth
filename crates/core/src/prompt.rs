//! Pure request/response builder for the Prompt Enhancer (Google Gemini, OpenRouter, custom OpenAI-compatible APIs).
use crate::config::{PromptCfg, PromptProvider, PromptStyle, PromptTarget};
use serde_json::{json, Value};

pub const GEMINI_API_BASE: &str = "https://generativelanguage.googleapis.com/v1beta/models/";
pub const GEMINI_MODELS_URL: &str = "https://generativelanguage.googleapis.com/v1beta/models?pageSize=100";
pub const OPENROUTER_URL: &str = "https://openrouter.ai/api/v1/chat/completions";
pub const OPENROUTER_MODELS_URL: &str = "https://openrouter.ai/api/v1/models";

pub fn default_model(provider: PromptProvider) -> &'static str {
    match provider {
        PromptProvider::Gemini => "gemini-helium",
        PromptProvider::OpenRouter => "google/gemini-2.5-flash",
        PromptProvider::Custom => "gpt-4o-mini",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelOption {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelsPlan {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub allow_loopback_http: bool,
}

/// Derives the OpenAI-compatible `/models` endpoint from a chat completions URL.
pub fn derive_models_url(endpoint: &str) -> Option<String> {
    let ep = endpoint.trim();
    if ep.is_empty() || (!ep.starts_with("https://") && !is_loopback_http(ep)) {
        return None;
    }
    let clean = ep.split(['?', '#']).next().unwrap_or(ep).trim_end_matches('/');
    for suffix in ["/chat/completions", "/completions", "/responses"] {
        if let Some(base) = clean.strip_suffix(suffix) {
            return Some(format!("{base}/models"));
        }
    }
    Some(format!("{clean}/models"))
}

/// Non-reversible cache key `(provider, hash(api_key), endpoint)` so raw API keys are never duplicated.
pub fn models_cache_key(cfg: &PromptCfg) -> (PromptProvider, u64, String) {
    let hash = cfg.active_key().trim().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    (cfg.provider, hash, cfg.endpoint.trim().to_string())
}

pub fn models_request_plan(cfg: &PromptCfg) -> Result<ModelsPlan, PromptError> {
    match cfg.provider {
        PromptProvider::Gemini => {
            let key = cfg.active_key().trim();
            if key.is_empty() {
                return Err(PromptError::MissingKey);
            }
            Ok(ModelsPlan { url: GEMINI_MODELS_URL.into(), headers: vec![("x-goog-api-key".into(), key.into())], allow_loopback_http: false })
        }
        PromptProvider::OpenRouter => {
            let key = cfg.active_key().trim();
            let mut headers = vec![];
            if !key.is_empty() {
                headers.push(("Authorization".into(), format!("Bearer {key}")));
            }
            Ok(ModelsPlan { url: OPENROUTER_MODELS_URL.into(), headers, allow_loopback_http: false })
        }
        PromptProvider::Custom => {
            let url = derive_models_url(&cfg.endpoint).ok_or(PromptError::InvalidEndpoint)?;
            let loopback = is_loopback_http(&url);
            let key = cfg.active_key().trim();
            let mut headers = vec![];
            if !key.is_empty() {
                headers.push(("Authorization".into(), format!("Bearer {key}")));
            }
            Ok(ModelsPlan { url, headers, allow_loopback_http: loopback })
        }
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

fn gemini_rank(id: &str) -> u8 {
    if id == "gemini-helium" || id.starts_with("gemini-helium-") {
        0
    } else if id.starts_with("gemini-4-hydrogen") {
        1
    } else if id.starts_with("gemini-4-neon") || id.starts_with("gemini-4-carbon") {
        2
    } else if id.starts_with("gemini-3.8") || id.starts_with("gemini-3.6") || id.starts_with("gemini-3.5") || id.starts_with("gemini-3") {
        3
    } else if id.starts_with("gemini-2.5") {
        4
    } else if id.starts_with("gemini-") {
        5
    } else {
        6
    }
}

fn openrouter_rank(id: &str) -> u8 {
    if id == "openrouter/auto" {
        0
    } else if id.starts_with("google/gemini-") {
        1
    } else if id.starts_with("anthropic/claude-") {
        2
    } else if id.starts_with("openai/gpt-") {
        3
    } else if id.starts_with("deepseek/") || id.starts_with("qwen/") || id.starts_with("mistralai/") || id.starts_with("meta-llama/") {
        4
    } else {
        5
    }
}

pub fn parse_models(provider: PromptProvider, status: u32, body: &str) -> Result<Vec<ModelOption>, String> {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    if status != 200 {
        return Err(error_message(status, parsed.as_ref()));
    }
    let Some(v) = parsed else {
        return Err("Invalid JSON response".into());
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    match provider {
        PromptProvider::Gemini => {
            const SKIP: &[&str] = &["embedding", "imagen", "veo", "tts", "audio", "image", "aqa", "bisection", "robotics", "computer-use", "lyria"];
            if let Some(arr) = v.get("models").and_then(Value::as_array) {
                for m in arr {
                    let can_generate = m.get("supportedGenerationMethods").and_then(Value::as_array).is_some_and(|list| list.iter().any(|x| x.as_str() == Some("generateContent")));
                    if !can_generate {
                        continue;
                    }
                    let Some(raw_name) = m.get("name").and_then(Value::as_str) else { continue };
                    let id = raw_name.strip_prefix("models/").unwrap_or(raw_name).trim();
                    let lower = id.to_ascii_lowercase();
                    if id.is_empty() || SKIP.iter().any(|bad| lower.contains(bad)) || !seen.insert(id.to_string()) {
                        continue;
                    }
                    let label = m.get("displayName").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(id);
                    out.push(ModelOption { id: id.to_string(), label: label.to_string() });
                }
            }
            out.sort_by(|a, b| {
                let (ra, rb) = (gemini_rank(&a.id.to_ascii_lowercase()), gemini_rank(&b.id.to_ascii_lowercase()));
                ra.cmp(&rb).then(a.id.len().cmp(&b.id.len())).then(a.id.cmp(&b.id))
            });
        }
        PromptProvider::OpenRouter => {
            if let Some(arr) = v.get("data").and_then(Value::as_array) {
                for m in arr {
                    if let Some(mods) = m.pointer("/architecture/output_modalities").and_then(Value::as_array) {
                        if !mods.iter().any(|x| x.as_str() == Some("text")) {
                            continue;
                        }
                    }
                    let Some(id) = m.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else { continue };
                    if !seen.insert(id.to_string()) {
                        continue;
                    }
                    let label = m.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(id);
                    out.push(ModelOption { id: id.to_string(), label: label.to_string() });
                }
            }
            out.sort_by(|a, b| {
                let (al, bl) = (a.id.to_ascii_lowercase(), b.id.to_ascii_lowercase());
                let (ra, rb) = (openrouter_rank(&al), openrouter_rank(&bl));
                let (fa, fb) = (!al.ends_with(":free"), !bl.ends_with(":free"));
                ra.cmp(&rb).then(fa.cmp(&fb)).then(a.id.len().cmp(&b.id.len())).then(a.id.cmp(&b.id))
            });
        }
        PromptProvider::Custom => {
            if let Some(arr) = v.get("data").and_then(Value::as_array) {
                for m in arr {
                    let Some(id) = m.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else { continue };
                    if !seen.insert(id.to_string()) {
                        continue;
                    }
                    let label = m.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(id);
                    out.push(ModelOption { id: id.to_string(), label: label.to_string() });
                }
            }
            out.sort_by(|a, b| a.id.cmp(&b.id));
        }
    }
    Ok(out)
}

/// Filters `models` by case-insensitive substring on `id` or `label`, putting prefix matches first.
pub fn filter_models<'a>(models: &'a [ModelOption], query: &str, limit: usize) -> Vec<&'a ModelOption> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return models.iter().take(limit).collect();
    }
    let mut hits: Vec<(u8, &ModelOption)> = models
        .iter()
        .filter_map(|m| {
            let id = m.id.to_ascii_lowercase();
            let label = m.label.to_ascii_lowercase();
            if id == q {
                Some((0, m))
            } else if id.starts_with(&q) {
                Some((1, m))
            } else if id.contains(&q) {
                Some((2, m))
            } else if label.contains(&q) {
                Some((3, m))
            } else {
                None
            }
        })
        .collect();
    hits.sort_by_key(|(rank, _)| *rank);
    hits.into_iter().take(limit).map(|(_, m)| m).collect()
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

        assert_eq!(default_model(PromptProvider::Gemini), "gemini-helium");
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

    #[test]
    fn derives_models_url_and_request_plans() {
        assert_eq!(derive_models_url("https://api.openai.com/v1/chat/completions"), Some("https://api.openai.com/v1/models".into()));
        assert_eq!(derive_models_url("http://127.0.0.1:1234/v1/chat/completions"), Some("http://127.0.0.1:1234/v1/models".into()));
        assert_eq!(derive_models_url("https://example.com/v1/"), Some("https://example.com/v1/models".into()));
        assert_eq!(derive_models_url("http://remote.example.com/v1/chat/completions"), None);

        let mut cfg = PromptCfg::default();
        assert_eq!(models_request_plan(&cfg), Err(PromptError::MissingKey));
        cfg.gemini_key = "AIzaSecret".into();
        let g = models_request_plan(&cfg).unwrap();
        assert_eq!(g.url, GEMINI_MODELS_URL);
        assert!(!g.url.contains("AIzaSecret"));
        assert_eq!(g.headers, vec![("x-goog-api-key".into(), "AIzaSecret".into())]);

        cfg.provider = PromptProvider::OpenRouter;
        let o = models_request_plan(&cfg).unwrap();
        assert_eq!(o.url, OPENROUTER_MODELS_URL);
        assert!(o.headers.is_empty());
    }

    #[test]
    fn parses_and_filters_provider_model_lists() {
        let gem = r#"{"models":[
            {"name":"models/text-embedding-004","supportedGenerationMethods":["embedContent"]},
            {"name":"models/imagen-3.0-generate-002","supportedGenerationMethods":["generateContent"]},
            {"name":"models/gemini-2.5-flash","displayName":"Gemini 2.5 Flash","supportedGenerationMethods":["generateContent"]},
            {"name":"models/gemini-4-hydrogen","displayName":"Gemini 4 Hydrogen","supportedGenerationMethods":["generateContent"]},
            {"name":"models/gemini-helium","displayName":"Gemini Helium","supportedGenerationMethods":["generateContent"]},
            {"name":"models/gemini-4-neon","displayName":"Gemini 4 Neon","supportedGenerationMethods":["generateContent"]},
            {"name":"models/gemini-2.5-flash-tts","supportedGenerationMethods":["generateContent"]}
        ]}"#;
        let g_ids: Vec<_> = parse_models(PromptProvider::Gemini, 200, gem).unwrap().into_iter().map(|m| m.id).collect();
        assert_eq!(g_ids, vec!["gemini-helium", "gemini-4-hydrogen", "gemini-4-neon", "gemini-2.5-flash"]);

        let or = r#"{"data":[
            {"id":"vendor/image-gen","name":"Image Gen","architecture":{"output_modalities":["image"]}},
            {"id":"openai/gpt-4o-mini","name":"OpenAI: GPT-4o mini","architecture":{"output_modalities":["text"]}},
            {"id":"google/gemini-2.5-flash:free","name":"Google: Gemini 2.5 Flash (free)","architecture":{"output_modalities":["text"]}},
            {"id":"anthropic/claude-sonnet-4","name":"Anthropic: Claude Sonnet 4","architecture":{"output_modalities":["text"]}},
            {"id":"openrouter/auto","name":"Auto Router","architecture":{"output_modalities":["text"]}}
        ]}"#;
        let o_models = parse_models(PromptProvider::OpenRouter, 200, or).unwrap();
        let o_ids: Vec<_> = o_models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(o_ids, vec!["openrouter/auto", "google/gemini-2.5-flash:free", "anthropic/claude-sonnet-4", "openai/gpt-4o-mini"]);

        let hits: Vec<_> = filter_models(&o_models, "claude", 6).into_iter().map(|m| m.id.as_str()).collect();
        assert_eq!(hits, vec!["anthropic/claude-sonnet-4"]);

        let custom = r#"{"data":[{"id":"qwen2.5-coder"},{"id":"gemma-3-12b"}]}"#;
        let c_ids: Vec<_> = parse_models(PromptProvider::Custom, 200, custom).unwrap().into_iter().map(|m| m.id).collect();
        assert_eq!(c_ids, vec!["gemma-3-12b", "qwen2.5-coder"]);

        assert_eq!(parse_models(PromptProvider::Gemini, 403, r#"{"error":{"message":"Denied"}}"#), Err("Denied".into()));
    }
}
