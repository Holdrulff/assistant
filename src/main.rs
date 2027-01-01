mod browse;
mod browser;
mod config;
mod contacts;
mod harness;
mod inbox;
mod instinct;
mod llm;
mod memory;
mod pacer;
mod tasks;
mod terminal;
mod tools;
mod web;
mod whatsapp;
mod worker;

use std::sync::Arc;

use anyhow::{Context, Result, bail};

use config::Config;
use contacts::Contacts;
use harness::Harness;
use llm::DeepSeek;
use memory::Memory;
use tasks::Tasks;
use whatsapp::Owner;

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let config = Config::from_env()?;
    let memory = Memory::open(&config.db_path)
        .with_context(|| format!("could not open the database at {}", config.db_path))?;
    memory
        .local_time(&config.utc_offset)
        .context("invalid value in UTC_OFFSET, use something like -03:00")?;
    let harness = Harness {
        model: DeepSeek::new(&config)?,
        tasks: Tasks::open(&config.db_path, &config.utc_offset)?,
        memory,
        model_name: config.model,
        utc_offset: config.utc_offset,
        system_prompt: config.system_prompt,
        trusted: config.trusted_numbers,
        browser: Box::new(browser::Chromium),
        browsing: None,
        picture: None,
        contacts: Arc::new(Contacts::open(&config.db_path)?),
        owner_name: config.owner_name,
        summary_time: config.summary_time,
        limits: config.limits,
    };

    match std::env::args().nth(1).as_deref() {
        None => {
            let owner = Owner::parse(&config.owner_number)?;
            whatsapp::run(
                harness,
                owner,
                config.instinct_number,
                &config.db_path,
                &config.session_path,
                config.sends,
            )
            .await
        }
        Some("terminal") => terminal::run(harness).await,
        Some(other) => bail!("unknown mode: {other}. Use nothing (WhatsApp) or \"terminal\""),
    }
}
