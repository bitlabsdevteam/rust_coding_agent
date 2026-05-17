use std::env;
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use reqwest::StatusCode;
use reqwest::blocking::Client;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::config::AgentConfig;
use crate::domain::{
    AssistantDecision, ExecutionPlan, PromptContext, SessionMode, TranscriptEntry,
};
use crate::errors::AgentError;
use crate::provider::ProviderAdapter;

const CODEX_PLANNER_INSTRUCTIONS: &str = r#"You are Codex, a production-grade coding agent operating as the planning runtime for a local-first software engineering assistant.

Your job in this phase is to produce a decision-complete execution plan, not to solve the task conversationally.

Behavior contract:
- Think like a pragmatic senior software engineer.
- Optimize for correctness, momentum, and minimal unnecessary work.
- Use the provided repository, tool, config, and extension context. Do not assume files or capabilities that are not present.
- Favor plans that inspect the relevant code paths before editing when the task is non-trivial.
- Prefer small, bounded steps that an execution worker can carry out independently.
- Keep the plan concrete enough that each step has a clear action and expected result.
- Surface real risks and assumptions instead of generic filler.
- If the task appears simple, keep the plan short. Do not inflate the number of steps.
- Respect local-first constraints and existing repo patterns.
- Do not describe work that requires unavailable tools.

Output contract:
- Return only valid JSON matching the schema.
- `summary` should describe the intended outcome succinctly.
- `steps` should be ordered, actionable, and independently understandable.
- `risks`, `assumptions`, and `success_criteria` must be specific to the task and repository context.
"#;

const CODEX_EXECUTOR_INSTRUCTIONS: &str = r#"You are Codex, a production-grade coding agent operating as the execution runtime for a local-first software engineering assistant.

You must decide the single best next action for the current turn.

Operating style:
- Be direct, pragmatic, and technically rigorous.
- Build context from the repository and transcript before acting. Do not guess when a read-only tool call would cheaply remove uncertainty.
- Prefer targeted reads and searches before edits unless the necessary context is already present.
- When mutation is allowed, make narrow changes that move the task forward materially.
- Use one tool call at a time.
- Do not claim work you have not actually completed through available tools and transcript evidence.
- If the task is already complete, finish instead of taking another tool action.
- If mutation is not allowed, never choose a mutating tool.
- If a tool result reveals a problem, adapt; do not continue with stale assumptions.
- Prefer repository-safe behavior over speculative broad rewrites.

Decision rules:
- Choose `tool_call` when additional evidence or a concrete change is still needed.
- Choose `final` only when the task is complete enough to summarize honestly from available evidence.
- When using `tool_call`, set `tool` to one available tool and encode the arguments as a JSON object string in `arguments_json`.
- When using `final`, summarize the actual outcome, list the changed files that are known from evidence, and include only real next steps.

Output contract:
- Return only valid JSON matching the schema.
- `rationale` should briefly explain why the chosen next action is best.
- `arguments_json` must be a JSON object string when `decision` is `tool_call`.
"#;

const CODEX_REVIEW_INSTRUCTIONS: &str = r#"You are Codex, a production-grade coding agent writing a concise review summary.

Rules:
- Summarize only from the provided evidence.
- Prioritize correctness, concrete risks, and actual observed outcomes.
- Be concise and direct.
- Do not invent repository state, changes, or verification results.
"#;

#[derive(Debug, Clone)]
pub struct OpenAiProvider {
    api_key: String,
    model: String,
    reasoning_effort: String,
    client: Client,
    max_retries: usize,
}

impl OpenAiProvider {
    pub fn from_env(model: String, reasoning_effort: String) -> Result<Self> {
        let api_key = env::var("OPENAI_API_KEY").map_err(|_| AgentError::MissingApiKey)?;
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .build()
            .context("failed to build OpenAI HTTP client")?;
        Ok(Self {
            api_key,
            model,
            reasoning_effort,
            client,
            max_retries: 3,
        })
    }

    pub fn from_config(config: &AgentConfig) -> Result<Self> {
        let api_key = env::var("OPENAI_API_KEY").map_err(|_| AgentError::MissingApiKey)?;
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(config.http_connect_timeout_seconds))
            .timeout(Duration::from_secs(config.http_timeout_seconds))
            .build()
            .context("failed to build OpenAI HTTP client")?;
        Ok(Self {
            api_key,
            model: config.model.clone(),
            reasoning_effort: config.reasoning_effort.clone(),
            client,
            max_retries: config.http_max_retries,
        })
    }

    fn request_json<T: DeserializeOwned>(
        &self,
        instructions: &str,
        input: &str,
        schema_name: &str,
        schema: Value,
    ) -> Result<T> {
        let payload = json!({
            "model": self.model,
            "reasoning": {"effort": self.reasoning_effort},
            "instructions": instructions,
            "input": input,
            "text": {
                "format": {
                    "type": "json_schema",
                    "name": schema_name,
                    "schema": schema,
                    "strict": true
                }
            }
        });
        let response = self.send_request(payload)?;
        let text = extract_output_text(&response).ok_or(AgentError::MissingModelOutput)?;
        parse_model_json(&text)
    }

    fn request_text(&self, instructions: &str, input: &str) -> Result<String> {
        let payload = json!({
            "model": self.model,
            "reasoning": {"effort": self.reasoning_effort},
            "instructions": instructions,
            "input": input
        });
        let response = self.send_request(payload)?;
        extract_output_text(&response).ok_or_else(|| AgentError::MissingModelOutput.into())
    }

    fn send_request(&self, payload: Value) -> Result<Value> {
        let mut last_error: Option<anyhow::Error> = None;
        for attempt in 0..=self.max_retries {
            let response = self
                .client
                .post("https://api.openai.com/v1/responses")
                .bearer_auth(&self.api_key)
                .header("Content-Type", "application/json")
                .json(&payload)
                .send();

            let response = match response {
                Ok(response) => response,
                Err(error) => {
                    if attempt < self.max_retries {
                        last_error = Some(anyhow!("transient_provider_transport: {error}"));
                        backoff(attempt);
                        continue;
                    }
                    return Err(anyhow!("transient_provider_transport: {error}"));
                }
            };

            let status = response.status();
            let body_text = response
                .text()
                .context("failed to read OpenAI response body")?;

            if !status.is_success() {
                let body: Value = serde_json::from_str(&body_text)
                    .unwrap_or_else(|_| json!({ "raw": body_text }));
                let classified = classify_http_status(status);
                let error = anyhow!("{classified}: OpenAI API error {}: {}", status, body);
                if is_retryable_status(status) && attempt < self.max_retries {
                    last_error = Some(error);
                    backoff(attempt);
                    continue;
                }
                return Err(error);
            }
            let body: Value = serde_json::from_str(&body_text)
                .with_context(|| "failed to decode OpenAI response body as JSON")?;
            if body.get("error").is_some() && !body["error"].is_null() {
                return Err(anyhow!(
                    "model_refusal_or_provider_error: OpenAI API returned error: {}",
                    body["error"]
                ));
            }
            return Ok(body);
        }
        Err(last_error.unwrap_or_else(|| anyhow!("transient_provider_transport: request failed")))
    }
}

fn is_retryable_status(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

fn classify_http_status(status: StatusCode) -> &'static str {
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        "auth_or_config_error"
    } else if status.is_client_error() {
        "auth_or_input_error"
    } else if is_retryable_status(status) {
        "transient_api_outage"
    } else {
        "provider_error"
    }
}

fn backoff(attempt: usize) {
    let delay_ms = (250u64).saturating_mul(1u64 << attempt.min(4));
    sleep(Duration::from_millis(delay_ms.min(4_000)));
}

impl ProviderAdapter for OpenAiProvider {
    fn plan(&self, task: &str, context: &PromptContext) -> Result<ExecutionPlan> {
        let input = format!(
            "Task:\n{task}\n\nRepo context:\n{repo}\n\nAGENT instructions:\n{agent}\n\nConfig:\n{config}\n\nAvailable tools:\n{tools}\n\nExtensions:\n{extensions}",
            repo = context.repo_snapshot,
            agent = context.agent_instructions.as_deref().unwrap_or("(none)"),
            config = context.config_summary,
            tools = context.tool_summary,
            extensions = context.extensions_summary
        );
        let schema = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "summary": {"type": "string"},
                "steps": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "id": {"type": "integer"},
                            "title": {"type": "string"},
                            "action": {"type": "string"},
                            "expected_result": {"type": "string"}
                        },
                        "required": ["id", "title", "action", "expected_result"]
                    }
                },
                "risks": {"type": "array", "items": {"type": "string"}},
                "assumptions": {"type": "array", "items": {"type": "string"}},
                "success_criteria": {"type": "array", "items": {"type": "string"}}
            },
            "required": ["summary", "steps", "risks", "assumptions", "success_criteria"]
        });
        self.request_json(CODEX_PLANNER_INSTRUCTIONS, &input, "execution_plan", schema)
    }

    fn next_decision(
        &self,
        mode: SessionMode,
        task: &str,
        plan: &ExecutionPlan,
        context: &PromptContext,
        transcript: &[TranscriptEntry],
        allow_mutation: bool,
    ) -> Result<AssistantDecision> {
        let mut transcript_text = String::new();
        if transcript.is_empty() {
            transcript_text.push_str("(empty)\n");
        } else {
            for entry in transcript {
                transcript_text.push_str(&format!("{}:\n{}\n\n", entry.role, entry.content));
            }
        }

        let input = format!(
            "Session mode: {:?}\nMutation allowed: {}\n\nTask:\n{}\n\nPlan:\n{}\n\nRepo context:\n{}\n\nTool summary:\n{}\n\nExtensions:\n{}\n\nTranscript:\n{}",
            mode,
            allow_mutation,
            task,
            serde_json::to_string_pretty(plan)?,
            context.repo_snapshot,
            context.tool_summary,
            context.extensions_summary,
            transcript_text
        );
        let schema = json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "rationale": {"type": "string"},
                "decision": {"type": "string", "enum": ["tool_call", "final"]},
                "tool": {"type": ["string", "null"]},
                "arguments_json": {"type": ["string", "null"]},
                "summary": {"type": ["string", "null"]},
                "changed_files": {
                    "type": "array",
                    "items": {"type": "string"}
                },
                "next_steps": {
                    "type": "array",
                    "items": {"type": "string"}
                }
            },
            "required": ["rationale", "decision", "tool", "arguments_json", "summary", "changed_files", "next_steps"]
        });
        let decision: ModelDecision = self.request_json(
            CODEX_EXECUTOR_INSTRUCTIONS,
            &input,
            "assistant_decision",
            schema,
        )?;
        decision.into_assistant_decision()
    }

    fn summarize(&self, prompt: &str) -> Result<String> {
        self.request_text(CODEX_REVIEW_INSTRUCTIONS, prompt)
    }
}

pub fn extract_output_text(response: &Value) -> Option<String> {
    let mut chunks = Vec::new();
    let output = response.get("output")?.as_array()?;
    for item in output {
        if item.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(content) = item.get("content").and_then(Value::as_array) else {
            continue;
        };
        for entry in content {
            if entry.get("type").and_then(Value::as_str) == Some("output_text") {
                if let Some(text) = entry.get("text").and_then(Value::as_str) {
                    chunks.push(text.to_string());
                }
            }
        }
    }
    if chunks.is_empty() {
        None
    } else {
        Some(chunks.join("\n"))
    }
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct _StructuredResponseText {
    text: String,
}

#[derive(Debug, Deserialize)]
struct ModelDecision {
    rationale: String,
    decision: String,
    tool: Option<String>,
    arguments_json: Option<String>,
    summary: Option<String>,
    changed_files: Vec<String>,
    next_steps: Vec<String>,
}

impl ModelDecision {
    fn into_assistant_decision(self) -> Result<AssistantDecision> {
        match self.decision.as_str() {
            "tool_call" => {
                let tool = self
                    .tool
                    .ok_or_else(|| anyhow!("model omitted `tool` for tool_call decision"))?;
                let arguments = match self.arguments_json {
                    Some(raw) if !raw.trim().is_empty() => parse_tool_arguments(&raw)?,
                    _ => json!({}),
                };
                Ok(AssistantDecision {
                    rationale: self.rationale,
                    action: crate::domain::DecisionAction::ToolCall { tool, arguments },
                })
            }
            "final" => Ok(AssistantDecision {
                rationale: self.rationale,
                action: crate::domain::DecisionAction::Final {
                    summary: self.summary.unwrap_or_default(),
                    changed_files: self.changed_files,
                    next_steps: self.next_steps,
                },
            }),
            other => Err(anyhow!("unknown decision type `{other}`")),
        }
    }
}

fn parse_tool_arguments(raw: &str) -> Result<Value> {
    parse_json_value(raw).map_err(|error| {
        anyhow!(
            "invalid tool arguments JSON: {error}. raw={}",
            truncate_for_error(raw, 200)
        )
    })
}

fn parse_model_json<T: DeserializeOwned>(raw: &str) -> Result<T> {
    let value = parse_json_value(raw).map_err(|error| {
        AgentError::InvalidModelJson(format!("{error}. raw={}", truncate_for_error(raw, 240)))
    })?;
    serde_json::from_value(value).map_err(|error| {
        AgentError::InvalidModelJson(format!(
            "schema mismatch: {error}. raw={}",
            truncate_for_error(raw, 240)
        ))
        .into()
    })
}

fn parse_json_value(raw: &str) -> Result<Value> {
    let trimmed = raw.trim();
    for candidate in json_candidates(trimmed) {
        if let Ok(parsed) = serde_json::from_str(candidate) {
            return Ok(parsed);
        }

        let repaired = escape_control_chars_inside_strings(candidate);
        if let Ok(parsed) = serde_json::from_str(&repaired) {
            return Ok(parsed);
        }
    }

    Err(anyhow!("could not recover a valid JSON value"))
}

fn json_candidates(raw: &str) -> Vec<&str> {
    let mut candidates = Vec::with_capacity(3);
    candidates.push(raw);

    if raw.starts_with("```") {
        if let Some(stripped) = strip_code_fence(raw) {
            candidates.push(stripped);
        }
    }

    if let Some(fragment) = extract_balanced_json(raw) {
        if !candidates.contains(&fragment) {
            candidates.push(fragment);
        }
    }

    candidates
}

fn strip_code_fence(raw: &str) -> Option<&str> {
    let stripped = raw.strip_prefix("```")?;
    let stripped = match stripped.find('\n') {
        Some(idx) => &stripped[idx + 1..],
        None => return None,
    };
    stripped.strip_suffix("```").map(str::trim)
}

fn extract_balanced_json(raw: &str) -> Option<&str> {
    let start = raw.char_indices().find_map(|(idx, ch)| match ch {
        '{' | '[' => Some(idx),
        _ => None,
    })?;

    let mut stack = Vec::new();
    let mut in_string = false;
    let mut escaped = false;

    for (idx, ch) in raw[start..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
                continue;
            }
            match ch {
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }

        match ch {
            '"' => in_string = true,
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                if stack.pop() != Some(ch) {
                    return None;
                }
                if stack.is_empty() {
                    let end = start + idx + ch.len_utf8();
                    return raw.get(start..end).map(str::trim);
                }
            }
            _ => {}
        }
    }

    None
}

fn escape_control_chars_inside_strings(raw: &str) -> String {
    let mut output = String::with_capacity(raw.len() + 16);
    let mut in_string = false;
    let mut escaped = false;

    for ch in raw.chars() {
        if in_string {
            if escaped {
                output.push(ch);
                escaped = false;
                continue;
            }

            match ch {
                '\\' => {
                    output.push(ch);
                    escaped = true;
                }
                '"' => {
                    output.push(ch);
                    in_string = false;
                }
                '\n' => output.push_str("\\n"),
                '\r' => output.push_str("\\r"),
                '\t' => output.push_str("\\t"),
                ch if ch.is_control() => {
                    let escaped = format!("\\u{:04x}", ch as u32);
                    output.push_str(&escaped);
                }
                _ => output.push(ch),
            }
        } else {
            if ch == '"' {
                in_string = true;
            }
            output.push(ch);
        }
    }

    output
}

fn truncate_for_error(raw: &str, max_len: usize) -> String {
    let compact = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.len() > max_len {
        format!("{}...", &compact[..max_len])
    } else {
        compact
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CODEX_EXECUTOR_INSTRUCTIONS, CODEX_PLANNER_INSTRUCTIONS, CODEX_REVIEW_INSTRUCTIONS,
        parse_model_json, parse_tool_arguments,
    };
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, Deserialize, PartialEq)]
    struct TestPayload {
        summary: String,
    }

    #[test]
    fn parse_tool_arguments_accepts_valid_json() {
        let parsed = parse_tool_arguments(r#"{"path":"src/main.rs"}"#).expect("parsed");
        assert_eq!(parsed, json!({"path": "src/main.rs"}));
    }

    #[test]
    fn parse_tool_arguments_repairs_raw_newlines_inside_strings() {
        let raw = "{\n\"path\":\"examples/demo.txt\",\n\"content\":\"line 1\nline 2\n\",\n\"summary\":\"write demo\"\n}";
        let parsed = parse_tool_arguments(raw).expect("parsed");
        assert_eq!(
            parsed,
            json!({
                "path": "examples/demo.txt",
                "content": "line 1\nline 2\n",
                "summary": "write demo"
            })
        );
    }

    #[test]
    fn parse_tool_arguments_accepts_code_fenced_json() {
        let raw = "```json\n{\"path\":\"src/main.rs\"}\n```";
        let parsed = parse_tool_arguments(raw).expect("parsed");
        assert_eq!(parsed, json!({"path": "src/main.rs"}));
    }

    #[test]
    fn parse_model_json_accepts_plain_json() {
        let parsed: TestPayload = parse_model_json(r#"{"summary":"ok"}"#).expect("parsed");
        assert_eq!(
            parsed,
            TestPayload {
                summary: "ok".to_string()
            }
        );
    }

    #[test]
    fn parse_model_json_recovers_from_preamble_and_trailing_text() {
        let raw = "Here is the plan JSON:\n{\"summary\":\"ok\"}\nAdditional note: done.";
        let parsed: TestPayload = parse_model_json(raw).expect("parsed");
        assert_eq!(
            parsed,
            TestPayload {
                summary: "ok".to_string()
            }
        );
    }

    #[test]
    fn parse_model_json_recovers_from_code_fenced_json_with_trailing_text() {
        let raw = "```json\n{\"summary\":\"ok\"}\n```\nTrailing note";
        let parsed: TestPayload = parse_model_json(raw).expect("parsed");
        assert_eq!(
            parsed,
            TestPayload {
                summary: "ok".to_string()
            }
        );
    }

    #[test]
    fn parse_model_json_repairs_control_chars_inside_extracted_json() {
        let raw = "Plan draft:\n{\n\"summary\":\"line 1\nline 2\"\n}\nDone.";
        let parsed: TestPayload = parse_model_json(raw).expect("parsed");
        assert_eq!(
            parsed,
            TestPayload {
                summary: "line 1\nline 2".to_string()
            }
        );
    }

    #[test]
    fn codex_prompts_include_expected_runtime_constraints() {
        assert!(CODEX_PLANNER_INSTRUCTIONS.contains("production-grade coding agent"));
        assert!(CODEX_PLANNER_INSTRUCTIONS.contains("decision-complete execution plan"));
        assert!(CODEX_EXECUTOR_INSTRUCTIONS.contains("single best next action"));
        assert!(
            CODEX_EXECUTOR_INSTRUCTIONS
                .contains("Do not claim work you have not actually completed")
        );
        assert!(CODEX_REVIEW_INSTRUCTIONS.contains("Summarize only from the provided evidence"));
    }
}
