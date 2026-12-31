mod config;
mod harness;
mod inbox;
mod llm;
mod memory;
mod pacer;
mod terminal;
mod whatsapp;
mod worker;

use anyhow::{Context, Result, bail};

use config::Config;
use harness::Harness;
use llm::DeepSeek;
use memory::Memory;
use whatsapp::Owner;

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let config = Config::from_env()?;
    let harness = Harness {
        model: DeepSeek::new(&config)?,
        memory: Memory::open(&config.db_path)
            .with_context(|| format!("não consegui abrir o banco em {}", config.db_path))?,
        system_prompt: config.system_prompt,
        limits: config.limits,
    };

    match std::env::args().nth(1).as_deref() {
        None => {
            let owner = Owner::parse(&config.owner_number)?;
            whatsapp::run(
                harness,
                owner,
                &config.db_path,
                &config.session_path,
                config.sends,
            )
            .await
        }
        Some("terminal") => terminal::run(harness).await,
        Some(other) => bail!("modo desconhecido: {other}. Use sem nada (WhatsApp) ou \"terminal\""),
    }
}
