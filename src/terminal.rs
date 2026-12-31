use std::io::{self, Write};

use anyhow::Result;

use crate::harness::Harness;
use crate::llm::Model;

/// Chat without WhatsApp, to try things out.
pub async fn run(mut harness: Harness<impl Model>) -> Result<()> {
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
