use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::json;

use crate::config::Config;
use crate::memory::Message;

pub struct Reply {
    pub text: String,
    pub input_tokens: u32,
    pub output_tokens: u32,
}

/// Anything that can answer a conversation. Tests use a fake one.
pub trait Model {
    async fn complete(&self, messages: &[Message]) -> Result<Reply>;
}

pub struct DeepSeek {
    http: reqwest::Client,
    url: String,
    api_key: String,
    model: String,
    max_tokens: u32,
}

impl DeepSeek {
    pub fn new(config: &Config) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()?,
            url: format!("{}/chat/completions", config.base_url.trim_end_matches('/')),
            api_key: config.api_key.clone(),
            model: config.model.clone(),
            max_tokens: config.limits.max_output_tokens,
        })
    }
}

impl Model for DeepSeek {
    async fn complete(&self, messages: &[Message]) -> Result<Reply> {
        let response = self
            .http
            .post(&self.url)
            .bearer_auth(&self.api_key)
            .json(&json!({
                "model": self.model,
                "messages": messages,
                "max_tokens": self.max_tokens,
                // On by default, and it would eat the small output limit.
                "thinking": { "type": "disabled" },
            }))
            .send()
            .await
            .context("não consegui falar com a DeepSeek")?;

        let status = response.status();
        if !status.is_success() {
            bail!("a DeepSeek respondeu com erro {status}");
        }
        let body: ApiResponse = response
            .json()
            .await
            .context("resposta da DeepSeek em formato inesperado")?;
        let choice = body
            .choices
            .into_iter()
            .next()
            .context("a DeepSeek não mandou resposta")?;
        let mut text = choice.message.content.unwrap_or_default();
        if text.trim().is_empty() {
            bail!("a DeepSeek mandou uma resposta vazia");
        }
        if choice.finish_reason == "length" {
            text.push_str(" […resposta cortada no limite]");
        }
        Ok(Reply {
            text,
            input_tokens: body.usage.prompt_tokens,
            output_tokens: body.usage.completion_tokens,
        })
    }
}

// Only the response fields we use. serde skips the rest.
#[derive(Deserialize)]
struct ApiResponse {
    choices: Vec<Choice>,
    usage: Usage,
}

#[derive(Deserialize)]
struct Choice {
    message: ApiMessage,
    finish_reason: String,
}

#[derive(Deserialize)]
struct ApiMessage {
    content: Option<String>,
}

#[derive(Deserialize)]
struct Usage {
    prompt_tokens: u32,
    completion_tokens: u32,
}
