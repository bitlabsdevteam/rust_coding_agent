use std::env;

use anyhow::{Context, Result, anyhow};
use reqwest::blocking::Client;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::domain::{
    AssistantDecision, ExecutionPlan, PromptContext, SessionMode, TranscriptEntry,
};
use crate::errors::AgentError;
use crate::provider::ProviderAdapter;

#[derive(Debug, Clone)]
pub struct OpenAiProvider {
    api_key: String,
    model: String,
    reasoning_effort: String,
    client: Client,
}

impl OpenAiProvider {
    pub fn from_env(model: String, reasoning_effort: String) -> Result<Self> {
        let api_key = env::var("OPENAI_API_KEY").map_err(|_| AgentError::MissingApiKey)?;
        Ok(Self {
            api_key,
            model,
            reasoning_effort,
            client: Client::new(),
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
        serde_json::from_str(&text)
            .map_err(|error| AgentError::InvalidModelJson(error.to_string()).into())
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
        let response = self
            .client
            .post("https://api.openai.com/v1/responses")
            .bearer_auth(&self.api_key)
            .header("Content-Type", "application/json")
            .json(&payload)
            .send()
            .context("failed to call OpenAI Responses API")?;

        let status = response.status();
        let body: Value = response
            .json()
            .context("failed to decode OpenAI response body as JSON")?;

        if !status.is_success() {
            return Err(anyhow!("OpenAI API error {}: {}", status, body));
        }
        if body.get("error").is_some() && !body["error"].is_null() {
            return Err(anyhow!("OpenAI API returned error: {}", body["error"]));
        }
        Ok(body)
    }
}

impl ProviderAdapter for OpenAiProvider {
    fn plan(&self, task: &str, context: &PromptContext) -> Result<ExecutionPlan> {
        let instructions = "You are PlannerAgent for a local coding assistant. Produce a concise, decision-complete plan for the task. Keep it simple and MVP-oriented. Return only valid JSON matching the schema.";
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
        self.request_json(instructions, &input, "execution_plan", schema)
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

        let instructions = "You are ExecutorAgent for a local coding assistant. Decide the next best single action. Prefer minimal, targeted steps. If enough evidence exists, finish. Return only valid JSON matching the schema. When decision is `tool_call`, encode the tool arguments as a JSON object string inside `arguments_json`, for example `{\"path\":\"src/main.rs\"}`.";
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
        let decision: ModelDecision =
            self.request_json(instructions, &input, "assistant_decision", schema)?;
        decision.into_assistant_decision()
    }

    fn summarize(&self, prompt: &str) -> Result<String> {
        self.request_text(
            "You are a concise coding assistant. Summarize accurately from the provided evidence only.",
            prompt,
        )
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
    if let Ok(parsed) = serde_json::from_str(raw) {
        return Ok(parsed);
    }

    let trimmed = raw.trim();
    let candidate = if trimmed.starts_with("```") {
        strip_code_fence(trimmed).unwrap_or(trimmed)
    } else {
        trimmed
    };
    if let Ok(parsed) = serde_json::from_str(candidate) {
        return Ok(parsed);
    }

    let repaired = escape_control_chars_inside_strings(candidate);
    serde_json::from_str(&repaired).map_err(|error| {
        anyhow!(
            "invalid tool arguments JSON: {error}. raw={}",
            truncate_for_error(candidate, 200)
        )
    })
}

fn strip_code_fence(raw: &str) -> Option<&str> {
    let stripped = raw.strip_prefix("```")?;
    let stripped = match stripped.find('\n') {
        Some(idx) => &stripped[idx + 1..],
        None => return None,
    };
    stripped.strip_suffix("```").map(str::trim)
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
    use super::parse_tool_arguments;
    use serde_json::json;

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
}
