use std::env;
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use reqwest::StatusCode;
use reqwest::blocking::Client;
use serde::Deserialize;

use crate::config::AgentConfig;
use crate::errors::AgentError;

#[derive(Debug, Clone)]
pub struct PerplexitySearchClient {
    api_key: String,
    client: Client,
    max_retries: usize,
}

impl PerplexitySearchClient {
    pub fn from_env() -> Result<Self> {
        Self::from_config(&AgentConfig::default())
    }

    pub fn from_config(config: &AgentConfig) -> Result<Self> {
        let api_key =
            env::var("PERPLEXITY_API_KEY").map_err(|_| AgentError::MissingPerplexityApiKey)?;
        Ok(Self {
            api_key,
            client: Client::builder()
                .connect_timeout(Duration::from_secs(config.http_connect_timeout_seconds))
                .timeout(Duration::from_secs(config.http_timeout_seconds))
                .build()
                .context("failed to build Perplexity HTTP client")?,
            max_retries: config.http_max_retries,
        })
    }

    pub fn search(&self, request: &WebSearchRequest) -> Result<WebSearchResponse> {
        for attempt in 0..=self.max_retries {
            let response = self
                .client
                .post("https://api.perplexity.ai/search")
                .bearer_auth(&self.api_key)
                .header("Content-Type", "application/json")
                .json(request)
                .send();
            let response = match response {
                Ok(response) => response,
                Err(error) => {
                    if attempt < self.max_retries {
                        backoff(attempt);
                        continue;
                    }
                    return Err(anyhow!("transient_provider_transport: {error}"));
                }
            };

            let status = response.status();
            let body = response
                .text()
                .context("failed to read Perplexity response")?;
            if !status.is_success() {
                if retryable_status(status) && attempt < self.max_retries {
                    backoff(attempt);
                    continue;
                }
                return Err(anyhow!("perplexity_provider_error {}: {}", status, body));
            }

            return serde_json::from_str(&body)
                .context("failed to decode Perplexity Search response");
        }
        Err(anyhow!("perplexity_provider_error: request failed"))
    }
}

fn retryable_status(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

fn backoff(attempt: usize) {
    let delay_ms = (250u64).saturating_mul(1u64 << attempt.min(4));
    sleep(Duration::from_millis(delay_ms.min(4_000)));
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct WebSearchRequest {
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_results: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_domain_filter: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WebSearchResponse {
    pub results: Vec<WebSearchResult>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WebSearchResult {
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub date: Option<String>,
}
