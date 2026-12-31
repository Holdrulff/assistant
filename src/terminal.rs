use std::io::{self, Write};

use anyhow::Result;

use crate::contacts::Person;
use crate::harness::Harness;
use crate::llm::Model;

/// Chat without WhatsApp, to try things out.
pub async fn run(mut harness: Harness<impl Model>) -> Result<()> {
    println!("Go ahead. To leave: /quit");
    let mut line = String::new();
    loop {
        print!("\nyou> ");
        io::stdout().flush()?;
        line.clear();
        if io::stdin().read_line(&mut line)? == 0 {
            break; // Ctrl+D
        }
        match line.trim() {
            "" => continue,
            "/quit" => break,
            question => {
                match harness.handle(&Person::Owner, question).await {
                    Ok(answer) => println!("\nbot> {answer}"),
                    // One bad call must not end the chat.
                    Err(error) => eprintln!("\nerror> {error:#}"),
                }
                // Nothing is sent from here, so nothing can be confirmed.
                harness.tasks.drop_proposal()?;
            }
        }
    }
    println!();
    Ok(())
}
