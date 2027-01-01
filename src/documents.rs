//! Documents that the model writes and the bot sends to whoever asked for them.

use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::files;

pub const TOOL: &str = "make_document";

/// Documents for one message.
pub const MAX_DOCUMENTS: usize = 3;

const FORMATS: [&str; 6] = ["docx", "pdf", "pptx", "csv", "txt", "md"];
const WAIT: Duration = Duration::from_secs(30);

/// What the model writes may come from a page or a file, so nothing that could run or read
/// something else is left on. And "R$ 10 or R$ 20" is not a formula.
const INPUT: &str = "gfm-raw_html-yaml_metadata_block-tex_math_dollars-tex_math_gfm";

/// Where typst may read from. It is empty.
const NO_FILES: &str = "/usr/local/share/no-files";

/// Ready to be sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    pub name: String,
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

#[derive(Deserialize)]
struct Asked {
    title: String,
    format: String,
    text: String,
}

pub fn definition() -> Value {
    json!({ "type": "function", "function": {
        "name": TOOL,
        "description": "Write a document and send it to the person you are talking to, as a file. \
                        Only when they ask for a file or a document. Up to about 3 pages.",
        "parameters": {
            "type": "object",
            "properties": {
                "title": { "type": "string", "description": "A short name for the file." },
                "format": {
                    "type": "string",
                    "enum": FORMATS,
                    "description": "docx: Word, when they do not say. pptx: each \"# title\" \
                                    starts a slide. csv: a table, which Excel opens.",
                },
                "text": {
                    "type": "string",
                    "description": "The whole text, in Markdown, starting with its title. For \
                                    csv, the lines of the table, with \";\" between columns.",
                },
            },
            "required": ["title", "format", "text"],
        },
    }})
}

/// Makes what the model asked for.
pub async fn make(arguments: &str) -> Result<Document> {
    let asked: Asked = serde_json::from_str(arguments)
        .context("the document was cut or not complete. Write a shorter one")?;
    let (format, text) = (asked.format.as_str(), asked.text.as_str());
    if !FORMATS.contains(&format) {
        bail!("there is no format {format}");
    }
    if text.trim().is_empty() {
        bail!("the text is empty");
    }
    let bytes = match format {
        "docx" | "pptx" => pandoc(format, &["-o", "-"], text).await?,
        "pdf" => {
            let page = pandoc("typst", &["-s", "-V", "papersize=a4"], text).await?;
            let arguments = ["compile", "--root", NO_FILES, "-", "-"];
            run("typst", &arguments, &page).await?
        }
        // Without this mark, Excel reads accents wrong.
        "csv" => format!("\u{feff}{text}").into(),
        _ => text.into(),
    };
    Ok(Document {
        name: format!("{}.{format}", file_name(&asked.title)),
        mime: files::mime(format),
        bytes,
    })
}

async fn pandoc(format: &str, more: &[&str], text: &str) -> Result<Vec<u8>> {
    let mut arguments = vec!["--sandbox", "-f", INPUT, "-t", format];
    arguments.extend(more);
    run("pandoc", &arguments, text.as_bytes()).await
}

/// Only what any phone accepts in the name of a file.
fn file_name(title: &str) -> String {
    let fits = |c: &char| c.is_alphanumeric() || [' ', '-', '_'].contains(c);
    let name: String = title.chars().filter(fits).take(60).collect();
    match name.trim() {
        "" => "document".into(),
        name => name.into(),
    }
}

/// Runs a program with nothing of ours around it. Returns what it wrote.
async fn run(program: &str, arguments: &[&str], input: &[u8]) -> Result<Vec<u8>> {
    let mut child = Command::new(program)
        .args(arguments)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("{program} is not here"))?;
    let mut stdin = child.stdin.take().context("no input")?;
    stdin.write_all(input).await?;
    drop(stdin);
    let done = tokio::time::timeout(WAIT, child.wait_with_output()).await;
    let output = done.with_context(|| format!("{program} took too long"))??;
    if !output.status.success() {
        bail!("{program}: {}", String::from_utf8_lossy(&output.stderr));
    }
    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::Kind;
    use crate::files::tests::reference;

    async fn made(title: &str, format: &str, text: &str) -> Result<Document> {
        make(&json!({ "title": title, "format": format, "text": text }).to_string()).await
    }

    #[tokio::test]
    async fn plain_formats_go_as_they_were_written() {
        let text = made("Notes", "txt", "Ação").await.unwrap();
        assert_eq!((text.name.as_str(), text.mime), ("Notes.txt", "text/plain"));
        assert_eq!(text.bytes, "Ação".as_bytes());
        // Without the mark, Excel reads "Ação" wrong.
        let table = made("Bills", "csv", "a;b").await.unwrap();
        assert_eq!(table.bytes, "\u{feff}a;b".as_bytes());
    }

    #[tokio::test]
    async fn the_name_cannot_be_a_path() {
        for (title, name) in [
            ("../../etc/passwd", "etcpasswd.txt"),
            ("Contrato de aluguel: João", "Contrato de aluguel João.txt"),
            ("///", "document.txt"),
        ] {
            assert_eq!(made(title, "txt", "x").await.unwrap().name, name);
        }
        let long = made(&"a".repeat(500), "txt", "x").await.unwrap();
        assert_eq!(long.name.len(), 64);
    }

    fn has(bytes: &[u8], text: &str) -> bool {
        bytes
            .windows(text.len())
            .any(|part| part == text.as_bytes())
    }

    /// Needs the programs of the image: docker build --target test .
    #[tokio::test]
    #[ignore = "needs pandoc and typst"]
    async fn real_programs_make_word_slides_and_pdf() {
        let text = "# Contrato\n\nDe R$ 10,00 a R$ 20,00.\n\n| a | b |\n|---|---|\n| 1 | 2 |";
        for (format, start) in [("docx", "PK"), ("pptx", "PK"), ("pdf", "%PDF")] {
            let made = made("Contrato", format, text).await.unwrap();
            assert!(made.bytes.starts_with(start.as_bytes()), "{format}");
            // Real files also prove that we measure them right.
            let reference = reference(Kind::Document, format);
            let opened = files::File::new(&reference, made.bytes).unwrap();
            assert_eq!(opened.pages, 1, "{format}");
        }
    }

    /// The text may come from a page or a file, so it must bring nothing of ours along.
    #[tokio::test]
    #[ignore = "needs pandoc and typst"]
    async fn a_document_cannot_read_our_files_or_run_anything() {
        let secret = std::env::temp_dir().join("secret.txt");
        std::fs::write(&secret, "walrus").unwrap();
        let path = secret.to_str().unwrap();
        for text in [
            format!("x\n\n```{{=typst}}\n#read(\"{path}\")\n```"),
            format!("---\nheader-includes: '#read(\"{path}\")'\n---\nx"),
            format!("x `#read(\"{path}\")`{{=typst}}"),
            format!("#read(\"{path}\")"),
        ] {
            let page = pandoc("typst", &["-s"], &text).await.unwrap();
            let arguments = ["compile", "--root", NO_FILES, "-f", "svg", "-", "-"];
            // Shown as it was written, and never run: then typst would refuse the path.
            let drawn = run("typst", &arguments, &page).await.unwrap();
            assert!(!has(&drawn, "walrus"));
        }
        let picture = format!("![x]({path})");
        let word = made("x", "docx", &picture).await;
        assert!(word.is_err() || !has(&word.unwrap().bytes, "walrus"));
        assert!(made("x", "pdf", &picture).await.is_err());
    }

    #[tokio::test]
    async fn what_is_wrong_goes_back_to_the_model() {
        assert!(made("x", "exe", "x").await.is_err());
        assert!(made("x", "txt", "  ").await.is_err());
        let cut = make(r#"{"title":"x","format":"txt","text":"half of"#).await;
        assert!(cut.unwrap_err().to_string().contains("shorter"));
    }
}
