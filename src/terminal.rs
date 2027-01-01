use std::io::{self, Write};

use anyhow::Result;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::contacts::Person;
use crate::desk::{Report, State};
use crate::harness::{Decision, Harness};
use crate::llm::Model;
use crate::maker::Made;
use crate::tasks::unix_now;

/// Chat without WhatsApp, to try things out.
pub async fn run(
    mut harness: Harness<impl Model>,
    mut reports: UnboundedReceiver<Report>,
    mut made: UnboundedReceiver<Made>,
) -> Result<()> {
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
                let answer = match harness.decide(question, now)? {
                    Decision::Answer(text) => Ok(text),
                    Decision::Cancelled(note) => {
                        println!("\nbot> {note}");
                        harness.handle(&Person::Owner, question).await
                    }
                    Decision::None => harness.handle(&Person::Owner, question).await,
                };
                match answer {
                    Ok(answer) if answer.is_empty() => {}
                    Ok(answer) => println!("\nbot> {answer}"),
                    // One bad call must not end the chat.
                    Err(error) => eprintln!("\nerror> {error:#}"),
                }
                for document in harness.documents.drain(..) {
                    println!("\n({}, {} bytes)", document.name, document.bytes.len());
                }
                while harness.jobs.working(&Person::Owner)?.is_some() {
                    let Some(done) = made.recv().await else {
                        break;
                    };
                    if let Some((job, text, files)) = harness.take_made(done)? {
                        println!("\nbot> {text}");
                        for file in files {
                            println!("({}, {} bytes)", file.name, file.bytes.len());
                        }
                        harness.jobs.arrived(job.id)?;
                    }
                }
                // Messages are not sent from here, so they cannot be confirmed. Buttons can.
                harness.tasks.drop_proposal()?;
                // Reading the keyboard stops everything else, so here the browser works alone.
                while harness.desk.state == State::Working {
                    let Some(report) = reports.recv().await else {
                        break;
                    };
                    let Some(report) = harness.take_report(report)? else {
                        continue;
                    };
                    if let Some(picture) = &report.picture {
                        println!("\n(picture of {}, {} bytes)", report.site, picture.len());
                    }
                    if !report.text.is_empty() {
                        println!("\nbot> {}", report.text);
                    }
                    harness.report_arrived(unix_now()? - 1)?;
                }
            }
        }
    }
    println!();
    Ok(())
}
