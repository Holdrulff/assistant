mod browse;
mod browser;
mod config;
mod contacts;
mod desk;
mod documents;
mod files;
mod harness;
mod inbox;
mod instinct;
mod jobs;
mod llm;
mod maker;
mod memory;
mod models;
mod operator;
mod pacer;
mod results;
mod router;
mod tasks;
mod terminal;
mod tools;
mod web;
mod whatsapp;
mod worker;
mod workspace;

use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Context, Result, bail};

use config::Config;
use contacts::Contacts;
use desk::Desk;
use harness::Harness;
use jobs::Jobs;
use llm::Api;
use maker::Maker;
use memory::Memory;
use operator::Operator;
use router::Router;
use tasks::Tasks;
use tokio::sync::mpsc::unbounded_channel;
use whatsapp::Owner;
use workspace::Room;

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let config = Config::from_env()?;
    let memory = Memory::open(&config.db_path)
        .with_context(|| format!("could not open the database at {}", config.db_path))?;
    memory
        .local_time(&config.utc_offset)
        .context("invalid value in UTC_OFFSET, use something like -03:00")?;
    let max_output_tokens = config.limits.max_output_tokens;
    let model = Api::new(max_output_tokens)?;
    let router = Rc::new(Router::new(models::list(&config), max_output_tokens));
    let (desk, orders) = Desk::new();
    let (told, reports) = unbounded_channel();
    let operator = Operator {
        model: model.clone(),
        router: router.clone(),
        memory: Memory::open(&config.db_path)?,
        browser: Box::new(browser::Chromium),
        limits: config.limits.clone(),
        utc_offset: config.utc_offset.clone(),
        reports: told,
        seen: Cell::new(0),
    };
    let (maker, tasks) = unbounded_channel();
    let (finished, made) = unbounded_channel();
    let maker_agent = Maker {
        model: model.clone(),
        router: router.clone(),
        memory: Memory::open(&config.db_path)?,
        workspace: Box::new(Room),
        utc_offset: config.utc_offset.clone(),
        made: finished,
    };
    let jobs_path = Path::new(&config.db_path).with_file_name("jobs.db");
    let jobs = Jobs::open(&jobs_path.to_string_lossy()).context("could not open the jobs")?;
    let harness = Harness {
        model,
        router,
        tasks: Tasks::open(&config.db_path, &config.utc_offset)?,
        memory,
        utc_offset: config.utc_offset,
        system_prompt: config.system_prompt,
        trusted: config.trusted_numbers,
        browser: Box::new(browser::Chromium),
        desk,
        contacts: Arc::new(Contacts::open(&config.db_path)?),
        owner_name: config.owner_name,
        summary_time: config.summary_time,
        limits: config.limits,
        files: HashMap::new(),
        documents: Vec::new(),
        jobs,
        maker,
    };

    let talk = async {
        match std::env::args().nth(1).as_deref() {
            None => {
                let owner = Owner::parse(&config.owner_number)?;
                whatsapp::run(
                    harness,
                    (reports, made),
                    owner,
                    config.instinct_number,
                    &config.db_path,
                    &config.session_path,
                    config.sends,
                )
                .await
            }
            Some("terminal") => terminal::run(harness, reports, made).await,
            Some(other) => bail!("unknown mode: {other}. Use nothing (WhatsApp) or \"terminal\""),
        }
    };
    // Side by side on the same thread: while one waits, the other goes on.
    let helpers = async {
        tokio::join!(operator.run(orders), maker_agent.run(tasks));
    };
    side_by_side(talk, helpers).await
}

async fn side_by_side(
    talk: impl Future<Output = Result<()>>,
    operator: impl Future<Output = ()>,
) -> Result<()> {
    tokio::pin!(talk);
    tokio::select! {
        result = &mut talk => result,
        // It ends only when the conversation is closing. Cutting that short would leave
        // WhatsApp half closed.
        () = operator => talk.await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_conversation_finishes_closing_after_the_operator_ends() {
        let (desk, mut orders) = unbounded_channel::<()>();
        let mut closed = false;
        let talk = async {
            // What a stop does: lets go of the desk, then takes a while to close WhatsApp.
            drop(desk);
            for _ in 0..50 {
                tokio::task::yield_now().await;
            }
            closed = true;
            Ok(())
        };
        let operator = async { while orders.recv().await.is_some() {} };

        side_by_side(talk, operator).await.unwrap();

        assert!(closed);
    }
}
