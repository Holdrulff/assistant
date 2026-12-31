mod config;
mod harness;
mod llm;
mod memory;

use std::io::{self, Write};

use anyhow::{Context, Result};

use config::Config;
use harness::Harness;
use llm::DeepSeek;
use memory::Memory;

#[tokio::main]
async fn main() -> Result<()> {
    let config = Config::from_env()?;
    let mut harness = Harness {
        model: DeepSeek::new(&config)?,
        memory: Memory::open(&config.db_path)
            .with_context(|| format!("não consegui abrir o banco em {}", config.db_path))?,
        system_prompt: config.system_prompt,
        limits: config.limits,
    };

    println!("Pode falar. Para sair: /sair");
    let mut line = String::new();
    loop {
        print!("\nvocê> ");
        io::stdout().flush()?;
        line.clear();
        if io::stdin().read_line(&mut line)? == 0 {
            break; // Ctrl+D
        }
        match line.trim() {
            "" => continue,
            "/sair" => break,
            question => match harness.handle(question).await {
                Ok(answer) => println!("\nbot> {answer}"),
                // One bad call must not end the chat.
                Err(error) => eprintln!("\nerro> {error:#}"),
            },
        }
    }
    println!();
    Ok(())
}
