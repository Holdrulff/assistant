use std::io::{self, Write};

use anyhow::Result;

use crate::contacts::Person;
use crate::harness::{Decision, Harness};
use crate::llm::Model;
use crate::tasks::unix_now;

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
                let now = unix_now()?;
                let answer = match harness.decide(question, now).await? {
                    Decision::Answer(text) => Ok(text),
                    Decision::Cancelled(note) => {
                        println!("\nbot> {note}");
                        harness.handle(&Person::Owner, question).await
                    }
                    Decision::None => harness.handle(&Person::Owner, question).await,
                };
                if let Some((site, picture)) = harness.picture.take() {
                    println!("\n(picture of {site}, {} bytes)", picture.len());
                }
                match answer {
                    Ok(answer) => println!("\nbot> {answer}"),
                    // One bad call must not end the chat.
                    Err(error) => eprintln!("\nerror> {error:#}"),
                }
                // Messages are not sent from here, so they cannot be confirmed. Buttons can.
                harness.tasks.drop_proposal()?;
                harness.preview_arrived(unix_now()? - 1)?;
            }
        }
    }
    println!();
    Ok(())
}
