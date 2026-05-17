use std::env;

use anyhow::{Context, Result, anyhow};
use reqwest::blocking::Client;
use serde::Deserialize;

use crate::errors::AgentError;

#[derive(Debug, Clone)]
pub struct PerplexitySearchClient {
    api_key: String,
    client: Client,
}

impl PerplexitySearchClient {
    pub fn from_env() -> Result<Self> {
        let api_key =
            env::var("PERPLEXITY_API_KEY").map_err(|_| AgentError::MissingPerplexityApiKey)?;
        Ok(Self {
            api_key,
            client: Client::new(),
        })
    }

    pub fn search(&self, request: &WebSearchRequest) -> Result<WebSearchResponse> {
        let response = self
            .client
            .post("https://api.perplexity.ai/search")
            .bearer_auth(&self.api_key)
            .header("Content-Type", "application/json")
            .json(request)
            .send()
            .context("failed to call Perplexity Search API")?;

        let status = response.status();
        let body = response
            .text()
            .context("failed to read Perplexity response")?;
        if !status.is_success() {
            return Err(anyhow!("Perplexity API error {}: {}", status, body));
        }

        serde_json::from_str(&body).context("failed to decode Perplexity Search response")
    }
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
