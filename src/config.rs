use std::env;
use std::num::NonZeroU32;
use std::str::FromStr;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::contacts::full_number;
use crate::memory::Message;

/// Settings read from environment variables. Only the API key is required.
pub struct Config {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    /// How long the model thinks: low, high or max.
    pub reasoning_effort: String,
    pub system_prompt: String,
    /// The owner's time zone, like "-03:00".
    pub utc_offset: String,
    pub db_path: String,
    pub session_path: String,
    pub owner_number: String,
    pub instinct_number: Option<String>,
    pub trusted_numbers: Vec<String>,
    /// Opens the messages sent to contacts.
    pub owner_name: String,
    /// Local time of the morning summary, like "07:30". None turns it off.
    pub summary_time: Option<String>,
    /// Most messages sent per hour and per day.
    pub sends: (NonZeroU32, NonZeroU32),
    pub limits: Limits,
}

#[derive(Clone)]
pub struct Limits {
    pub history_messages: u32,
    pub max_output_tokens: u32,
    pub daily_budget_usd: f64,
    /// US$ per 1 million tokens.
    pub input_price: f64,
    pub output_price: f64,
}

impl Limits {
    pub fn cost(&self, input_tokens: u32, output_tokens: u32) -> f64 {
        (f64::from(input_tokens) * self.input_price + f64::from(output_tokens) * self.output_price)
            / 1_000_000.0
    }

    /// Upper bound: a token is at least one byte, and the JSON around each message covers
    /// the few that the API adds.
    pub fn worst_case(&self, messages: &[Message], tools: &Value) -> Result<f64> {
        let bytes = serde_json::to_string(messages)?.len() + tools.to_string().len();
        Ok(self.cost(
            u32::try_from(bytes).unwrap_or(u32::MAX),
            self.max_output_tokens,
        ))
    }
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::load(|name| env::var(name).ok())
    }

    /// `lookup` finds a variable by name. Tests pass a fake one.
    fn load(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let config = Self {
            api_key: var(&lookup, "DEEPSEEK_API_KEY", String::new())?,
            base_url: var(
                &lookup,
                "DEEPSEEK_BASE_URL",
                "https://api.deepseek.com".into(),
            )?,
            model: var(&lookup, "DEEPSEEK_MODEL", "deepseek-flash".into())?,
            reasoning_effort: var(&lookup, "REASONING_EFFORT", "low".into())?,
            system_prompt: var(
                &lookup,
                "SYSTEM_PROMPT",
                "You are my personal assistant. Always reply in the same language as the user's last message. Be short and direct."
                    .into(),
            )?,
            utc_offset: var(&lookup, "UTC_OFFSET", "-03:00".into())?,
            db_path: var(&lookup, "SQLITE_PATH", "/data/harness.db".into())?,
            session_path: var(&lookup, "SESSION_PATH", "/data/whatsapp.db".into())?,
            owner_number: var(&lookup, "ALLOWED_WHATSAPP_NUMBER", String::new())?,
            instinct_number: match var(&lookup, "INSTINCT_NUMBER", String::new())? {
                text if text.is_empty() => None,
                text => Some(
                    full_number(&text)
                        .context("INSTINCT_NUMBER needs the full number, with country code")?,
                ),
            },
            trusted_numbers: var(&lookup, "TRUSTED_NUMBERS", String::new())?
                .split(',')
                .filter(|text| !text.trim().is_empty())
                .map(full_number)
                .collect::<Option<_>>()
                .context("TRUSTED_NUMBERS needs full numbers, with country code, split by commas")?,
            owner_name: var(&lookup, "OWNER_NAME", "my owner".into())?,
            summary_time: Some(var(&lookup, "SUMMARY_TIME", String::new())?)
                .filter(|time| !time.is_empty()),
            // Far above one person's chat, far below the volumes reported in bans.
            sends: (
                var(&lookup, "MAX_SENDS_PER_HOUR", NonZeroU32::new(60).unwrap())?,
                var(&lookup, "MAX_SENDS_PER_DAY", NonZeroU32::new(300).unwrap())?,
            ),
            limits: Limits {
                history_messages: var(&lookup, "MAX_HISTORY_MESSAGES", 12)?,
                // Thinking counts as output too.
                max_output_tokens: var(&lookup, "MAX_OUTPUT_TOKENS", 2048)?,
                daily_budget_usd: money(&lookup, "DAILY_BUDGET_USD", 0.25)?,
                // Peak prices, so the budget never undercounts.
                input_price: money(&lookup, "INPUT_PRICE_USD", 0.30)?,
                output_price: money(&lookup, "OUTPUT_PRICE_USD", 1.20)?,
            },
        };
        if !["low", "high", "max"].contains(&config.reasoning_effort.as_str()) {
            bail!("invalid value in REASONING_EFFORT: use low, high or max");
        }
        if config
            .summary_time
            .as_deref()
            .is_some_and(|time| !is_time(time))
        {
            bail!("invalid value in SUMMARY_TIME: use something like 07:30");
        }
        if config.api_key.is_empty() {
            bail!("DEEPSEEK_API_KEY is empty: fill in the .env file");
        }
        Ok(config)
    }
}

fn is_time(text: &str) -> bool {
    let below = |part: &str, limit: u8| {
        part.len() == 2 && part.parse::<u8>().is_ok_and(|number| number < limit)
    };
    text.split_once(':')
        .is_some_and(|(hour, minute)| below(hour, 24) && below(minute, 60))
}

/// Reads a variable and converts it. Missing or empty means the default.
fn var<T: FromStr>(lookup: impl Fn(&str) -> Option<String>, name: &str, default: T) -> Result<T> {
    match lookup(name) {
        Some(text) if !text.trim().is_empty() => text
            .trim()
            .parse()
            .ok()
            .with_context(|| format!("invalid value in {name}")),
        _ => Ok(default),
    }
}

/// NaN, infinity or a negative number would silently disable the daily budget.
fn money(lookup: impl Fn(&str) -> Option<String>, name: &str, default: f64) -> Result<f64> {
    let value = var(lookup, name, default)?;
    if !value.is_finite() || value < 0.0 {
        bail!("invalid value in {name}");
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_time_must_be_a_time() {
        let load = |time: &'static str| {
            Config::load(|name| match name {
                "DEEPSEEK_API_KEY" => Some("k".into()),
                "SUMMARY_TIME" => Some(time.into()),
                _ => None,
            })
        };
        assert_eq!(load("").unwrap().summary_time, None);
        assert_eq!(
            load("07:30").unwrap().summary_time.as_deref(),
            Some("07:30")
        );
        for bad in ["7:30", "24:00", "07:60", "morning", "07-30"] {
            assert!(load(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn instinct_number_is_optional_but_must_be_complete() {
        let with = |number| load(&[("DEEPSEEK_API_KEY", "k"), ("INSTINCT_NUMBER", number)]);
        assert_eq!(with("").unwrap().instinct_number, None);
        let found = with("+1 (415) 555-0100").unwrap().instinct_number;
        assert_eq!(found.as_deref(), Some("14155550100"));
        assert!(with("555-0100").is_err());
    }

    #[test]
    fn thinks_little_by_default_and_rejects_unknown_efforts() {
        let with = |effort| load(&[("DEEPSEEK_API_KEY", "k"), ("REASONING_EFFORT", effort)]);
        assert_eq!(with("").unwrap().reasoning_effort, "low");
        assert_eq!(with("high").unwrap().reasoning_effort, "high");
        assert!(with("hgih").is_err());
    }

    #[test]
    fn trusted_numbers_are_optional_but_must_be_complete() {
        let with = |list| load(&[("DEEPSEEK_API_KEY", "k"), ("TRUSTED_NUMBERS", list)]);
        assert!(with("").unwrap().trusted_numbers.is_empty());
        let found = with("+55 11 91111-0000, 14155550100,").unwrap();
        assert_eq!(found.trusted_numbers, ["5511911110000", "14155550100"]);
        assert!(with("14155550100, 123").is_err());
    }

    fn load(vars: &[(&str, &str)]) -> Result<Config> {
        Config::load(|name| {
            let found = vars.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| value.to_string())
        })
    }

    #[test]
    fn only_the_key_is_required() {
        let config = load(&[("DEEPSEEK_API_KEY", " k "), ("DEEPSEEK_MODEL", "")]).unwrap();
        assert_eq!(config.api_key, "k");
        assert_eq!(config.model, "deepseek-flash");
        assert_eq!(config.limits.daily_budget_usd, 0.25);
    }

    #[test]
    fn default_prompt_follows_the_language_of_the_user() {
        let prompt = load(&[("DEEPSEEK_API_KEY", "k")]).unwrap().system_prompt;
        assert!(prompt.contains("same language as the user"), "{prompt}");
    }

    #[test]
    fn send_limits_can_be_changed() {
        let config = load(&[
            ("DEEPSEEK_API_KEY", "k"),
            ("MAX_SENDS_PER_HOUR", "7"),
            ("MAX_SENDS_PER_DAY", "8"),
        ])
        .unwrap();
        assert_eq!((config.sends.0.get(), config.sends.1.get()), (7, 8));
    }

    #[test]
    fn zero_sends_is_an_error() {
        assert!(load(&[("DEEPSEEK_API_KEY", "k"), ("MAX_SENDS_PER_DAY", "0")]).is_err());
    }

    #[test]
    fn missing_key_is_an_error() {
        assert!(load(&[]).is_err());
    }

    #[test]
    fn values_override_defaults() {
        let config = load(&[("DEEPSEEK_API_KEY", "k"), ("MAX_HISTORY_MESSAGES", "3")]).unwrap();
        assert_eq!(config.limits.history_messages, 3);
    }

    #[test]
    fn bad_number_names_the_variable() {
        let error = load(&[("DEEPSEEK_API_KEY", "k"), ("MAX_OUTPUT_TOKENS", "abc")]);
        assert!(
            error
                .err()
                .unwrap()
                .to_string()
                .contains("MAX_OUTPUT_TOKENS")
        );
    }

    #[test]
    fn money_values_that_would_disable_the_budget_are_errors() {
        for name in ["DAILY_BUDGET_USD", "INPUT_PRICE_USD", "OUTPUT_PRICE_USD"] {
            for value in ["NaN", "inf", "-1"] {
                let result = load(&[("DEEPSEEK_API_KEY", "k"), (name, value)]);
                assert!(result.is_err(), "{name}={value} was accepted");
            }
        }
    }
}
