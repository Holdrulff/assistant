//! The models the bot can use, and what each one costs and can do.

use anyhow::Result;
use serde_json::Value;

use crate::config::Config;
use crate::memory::Message;

pub const DEEPSEEK: &str = "deepseek";
pub const SUPER: &str = "super";
pub const QWEN: &str = "qwen";
pub const INKLING: &str = "inkling";

const NVIDIA_URL: &str = "https://integrate.api.nvidia.com/v1";

/// Who runs a model. Each one understands requests a little differently.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Host {
    DeepSeek,
    /// Free, only for tests, and may learn from what it gets: nothing of a contact goes there.
    Nvidia,
}

#[derive(Clone)]
pub struct Spec {
    /// What the owner calls it.
    pub name: &'static str,
    /// What its host calls it.
    pub id: String,
    pub host: Host,
    pub url: String,
    pub key: String,
    /// US$ per 1 million tokens.
    pub input_price: f64,
    pub output_price: f64,
    /// How much it can think. Empty when there is no choice.
    pub efforts: &'static [&'static str],
    /// The effort when nobody chose one that it has.
    pub usual: String,
}

impl Spec {
    pub fn cost(&self, input_tokens: u32, output_tokens: u32) -> f64 {
        (f64::from(input_tokens) * self.input_price + f64::from(output_tokens) * self.output_price)
            / 1_000_000.0
    }

    /// Upper bound: a token is at least one byte, and the JSON around each message covers
    /// the few that the API adds.
    pub fn worst_case(
        &self,
        messages: &[Message],
        tools: &Value,
        max_output_tokens: u32,
    ) -> Result<f64> {
        let bytes = serde_json::to_string(messages)?.len() + tools.to_string().len();
        Ok(self.cost(u32::try_from(bytes).unwrap_or(u32::MAX), max_output_tokens))
    }

    /// `wanted` if this model has it, or its usual one.
    pub fn effort<'a>(&'a self, wanted: Option<&'a str>) -> &'a str {
        let wanted = wanted.filter(|wanted| self.efforts.contains(wanted));
        wanted.unwrap_or(&self.usual)
    }
}

/// Only the models whose host has a key. The prices and levels were measured: see
/// specs/batch-9-models.md before changing them.
pub fn list(config: &Config) -> Vec<Spec> {
    let mut models = vec![Spec {
        name: DEEPSEEK,
        id: config.model.clone(),
        host: Host::DeepSeek,
        url: config.base_url.clone(),
        key: config.api_key.clone(),
        input_price: config.input_price,
        output_price: config.output_price,
        efforts: &["low", "high", "max"],
        usual: config.reasoning_effort.clone(),
    }];
    let Some(key) = &config.nvidia_key else {
        return models;
    };
    let free: [(_, _, &'static [&'static str], _); 3] = [
        (
            SUPER,
            "nvidia/nemotron-3.5-super-vl-120b-a12b",
            &["off", "on"],
            "on",
        ),
        (QWEN, "qwen/qwen4-35b-a3b", &["off", "low", "high"], "low"),
        (INKLING, "thinkingmachines/inkling-2-mini", &[], "low"),
    ];
    models.extend(free.map(|(name, id, efforts, usual)| Spec {
        name,
        id: id.into(),
        host: Host::Nvidia,
        url: NVIDIA_URL.into(),
        key: key.clone(),
        input_price: 0.0,
        output_price: 0.0,
        efforts,
        usual: usual.into(),
    }));
    models
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A paid model that costs US$ 1 in and US$ 2 out, and two free ones.
    pub fn fakes() -> Vec<Spec> {
        let fake = |name, host, price, efforts, usual: &str| Spec {
            name,
            id: format!("fake-{name}"),
            host,
            url: String::new(),
            key: String::new(),
            input_price: price,
            output_price: price * 2.0,
            efforts,
            usual: usual.into(),
        };
        vec![
            fake(DEEPSEEK, Host::DeepSeek, 1.0, &["low", "high"], "low"),
            fake(SUPER, Host::Nvidia, 0.0, &["off", "on"], "on"),
            fake(QWEN, Host::Nvidia, 0.0, &["off", "low", "high"], "low"),
            fake(INKLING, Host::Nvidia, 0.0, &[], "low"),
        ]
    }

    #[test]
    fn each_model_has_its_own_price_and_efforts() {
        let models = fakes();
        assert_eq!(models[0].cost(1_000_000, 1_000_000), 3.0);
        assert_eq!(models[1].cost(1_000_000, 1_000_000), 0.0);
        assert_eq!(models[2].effort(Some("high")), "high");
        assert_eq!(models[1].effort(Some("high")), "on");
        assert_eq!(models[1].effort(None), "on");
    }
}
