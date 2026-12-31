use std::env;
use std::str::FromStr;

use anyhow::{Context, Result, bail};

/// Settings read from environment variables. Only the API key is required.
pub struct Config {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub system_prompt: String,
    pub db_path: String,
    pub limits: Limits,
}

pub struct Limits {
    pub history_messages: u32,
    pub max_output_tokens: u32,
    pub daily_budget_usd: f64,
    /// US$ per 1 million tokens.
    pub input_price: f64,
    pub output_price: f64,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let config = Self {
            api_key: var("DEEPSEEK_API_KEY", String::new())?,
            base_url: var("DEEPSEEK_BASE_URL", "https://api.deepseek.com".into())?,
            model: var("DEEPSEEK_MODEL", "deepseek-flash".into())?,
            system_prompt: var(
                "SYSTEM_PROMPT",
                "Você é meu assistente pessoal. Responda em português, de forma curta e direta."
                    .into(),
            )?,
            db_path: var("SQLITE_PATH", "/data/harness.db".into())?,
            limits: Limits {
                history_messages: var("MAX_HISTORY_MESSAGES", 12)?,
                max_output_tokens: var("MAX_OUTPUT_TOKENS", 512)?,
                daily_budget_usd: var("DAILY_BUDGET_USD", 0.10)?,
                // Peak prices, so the budget never undercounts.
                input_price: var("INPUT_PRICE_USD", 0.30)?,
                output_price: var("OUTPUT_PRICE_USD", 1.20)?,
            },
        };
        if config.api_key.is_empty() {
            bail!("DEEPSEEK_API_KEY está vazia: preencha o arquivo .env");
        }
        Ok(config)
    }
}

/// Reads a variable and converts it. Missing or empty means the default.
fn var<T: FromStr>(name: &str, default: T) -> Result<T> {
    match env::var(name) {
        Ok(text) if !text.trim().is_empty() => text
            .trim()
            .parse()
            .ok()
            .with_context(|| format!("valor inválido em {name}")),
        _ => Ok(default),
    }
}
