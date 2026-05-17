use chrono::Utc;

use crate::config::SecretRedactionMode;

#[derive(Debug, Clone)]
pub struct Redactor {
    mode: SecretRedactionMode,
    max_persisted_chars: usize,
}

#[derive(Debug, Clone)]
pub struct RedactionResult {
    pub sanitized: String,
    pub events: Vec<RedactionEvent>,
}

#[derive(Debug, Clone)]
pub struct RedactionEvent {
    pub sink: String,
    pub reason: String,
    pub created_at: String,
}

impl Redactor {
    pub fn new(mode: SecretRedactionMode) -> Self {
        Self {
            mode,
            max_persisted_chars: 12_000,
        }
    }

    pub fn sanitize_for_sink(&self, sink: &str, input: &str) -> RedactionResult {
        if self.mode == SecretRedactionMode::Off {
            return RedactionResult {
                sanitized: truncate_to(input, self.max_persisted_chars),
                events: truncated_event(sink, input.len(), self.max_persisted_chars),
            };
        }

        let mut output = Vec::new();
        let mut events = Vec::new();
        for line in input.lines() {
            let trimmed = line.trim_end();
            if trimmed.is_empty() {
                output.push(String::new());
                continue;
            }
            if let Some(reason) = sensitivity_reason(trimmed) {
                output.push("[redacted sensitive line]".to_string());
                events.push(RedactionEvent {
                    sink: sink.to_string(),
                    reason,
                    created_at: Utc::now().to_rfc3339(),
                });
            } else {
                output.push(trimmed.to_string());
            }
        }

        let joined = output.join("\n");
        let sanitized = truncate_to(&joined, self.max_persisted_chars);
        if joined.len() > self.max_persisted_chars {
            events.push(RedactionEvent {
                sink: sink.to_string(),
                reason: format!(
                    "truncated persisted content from {} chars to {} chars",
                    joined.len(),
                    self.max_persisted_chars
                ),
                created_at: Utc::now().to_rfc3339(),
            });
        }
        RedactionResult { sanitized, events }
    }
}

fn truncated_event(sink: &str, original_len: usize, max_len: usize) -> Vec<RedactionEvent> {
    if original_len > max_len {
        vec![RedactionEvent {
            sink: sink.to_string(),
            reason: format!(
                "truncated persisted content from {original_len} chars to {max_len} chars"
            ),
            created_at: Utc::now().to_rfc3339(),
        }]
    } else {
        Vec::new()
    }
}

fn truncate_to(input: &str, max_chars: usize) -> String {
    if input.len() <= max_chars {
        return input.to_string();
    }
    let mut output = input[..max_chars.saturating_sub(48)].to_string();
    output.push_str("\n[truncated for persistence]\n");
    output
}

fn sensitivity_reason(line: &str) -> Option<String> {
    let upper = line.to_ascii_uppercase();
    if upper.starts_with("AUTHORIZATION:")
        || upper.contains("AUTHORIZATION: BEARER")
        || upper.contains("BEARER ")
    {
        return Some("authorization header".to_string());
    }
    if upper.contains("OPENAI_API_KEY")
        || upper.contains("PERPLEXITY_API_KEY")
        || upper.contains("API_KEY=")
        || upper.contains("TOKEN=")
        || upper.contains("SECRET=")
        || upper.contains("PASSWORD=")
    {
        return Some("credential assignment".to_string());
    }
    if upper.contains("COOKIE=") || upper.contains("SET-COOKIE:") {
        return Some("cookie material".to_string());
    }
    if line.contains("sk-") || looks_like_bearer_token(line) {
        return Some("token-shaped value".to_string());
    }
    if looks_like_dotenv_dump(line) {
        return Some(".env style secret content".to_string());
    }
    None
}

fn looks_like_bearer_token(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("bearer ")
        && line
            .split_whitespace()
            .last()
            .is_some_and(|token| token.len() >= 16)
}

fn looks_like_dotenv_dump(line: &str) -> bool {
    let (name, value) = match line.split_once('=') {
        Some(parts) => parts,
        None => return false,
    };
    let name = name.trim();
    let value = value.trim();
    !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')
        && value.len() >= 8
        && !value.starts_with('"')
        && !value.starts_with('\'')
}
