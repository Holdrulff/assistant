//! Our own browser, for pages that the search service cannot open. It runs locked in, as
//! another user of the container: see `container/start-browser`.

// Outside the container only the tests use most of this.
#![cfg_attr(not(unix), allow(dead_code))]

use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use base64::prelude::{BASE64_STANDARD, Engine};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::{Peer, RoleClient, RunningService};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

/// For everything: opening, reading and closing.
const TIMEOUT: Duration = Duration::from_secs(30);

/// Longest text taken from a page.
const MAX_TEXT: usize = 8_000;

/// Something that can open a page. Tests use a fake one.
#[async_trait(?Send)]
pub trait Browser {
    /// The text a person would see on the page.
    async fn read(&self, url: &str) -> Result<String>;
    /// Opens the browser and keeps it open until the session is dropped.
    async fn start(&self) -> Result<Box<dyn Session>>;
}

/// An open browser.
#[async_trait(?Send)]
pub trait Session {
    async fn act(&self, action: Action) -> Result<()>;
    async fn look(&self) -> Result<Page>;
    /// A JPEG of what is on the screen.
    async fn picture(&self) -> Result<Vec<u8>>;
}

/// Elements go by their number on the page, like "e5".
#[derive(Debug)]
pub enum Action {
    Open(String),
    Fill(String, String),
    Choose(String, String),
    Tick(String),
    Click(String),
    Scroll,
    Back,
    Wait,
}

#[derive(Clone, Default)]
pub struct Page {
    pub url: String,
    /// One line for each link, button and field, with its number.
    pub elements: String,
    pub text: String,
}

pub struct Chromium;

#[async_trait(?Send)]
impl Browser for Chromium {
    #[cfg(unix)]
    async fn read(&self, url: &str) -> Result<String> {
        let read = async {
            let socket = tokio::net::UnixStream::connect("/run/browser/mcp.sock").await;
            read_page(socket.context("the browser is not running")?, url).await
        };
        in_time(read).await
    }

    #[cfg(unix)]
    async fn start(&self) -> Result<Box<dyn Session>> {
        let start = async {
            let socket = tokio::net::UnixStream::connect("/run/browser/mcp.sock").await;
            let socket = socket.context("the browser is not running")?;
            Ok(().serve(tokio::io::split(socket)).await?)
        };
        Ok(Box::new(OpenBrowser(in_time(start).await?)))
    }

    #[cfg(not(unix))]
    async fn read(&self, _url: &str) -> Result<String> {
        bail!("the browser only runs inside the container")
    }

    #[cfg(not(unix))]
    async fn start(&self) -> Result<Box<dyn Session>> {
        bail!("the browser only runs inside the container")
    }
}

struct OpenBrowser(RunningService<RoleClient, ()>);

#[async_trait(?Send)]
impl Session for OpenBrowser {
    async fn act(&self, action: Action) -> Result<()> {
        let element = |id: &str| format!("@{id}");
        let (tool, arguments) = match &action {
            Action::Open(url) => ("agent_browser_open", json!({ "url": url })),
            Action::Fill(id, text) => (
                "agent_browser_fill",
                json!({ "selector": element(id), "text": text }),
            ),
            Action::Choose(id, option) => (
                "agent_browser_select",
                json!({ "selector": element(id), "values": [option] }),
            ),
            Action::Tick(id) => ("agent_browser_check", json!({ "selector": element(id) })),
            Action::Click(id) => ("agent_browser_click", json!({ "selector": element(id) })),
            Action::Scroll => (
                "agent_browser_scroll",
                json!({ "direction": "down", "amount": 1500 }),
            ),
            Action::Back => ("agent_browser_back", json!({})),
            Action::Wait => ("agent_browser_wait_ms", json!({ "ms": 3_000 })),
        };
        in_time(call(&self.0, tool, arguments)).await?;
        if let Action::Click(_) = action {
            // The next page takes a moment to appear.
            let wait = call(&self.0, "agent_browser_wait_ms", json!({ "ms": 1_500 }));
            in_time(wait).await?;
        }
        Ok(())
    }

    async fn look(&self) -> Result<Page> {
        let look = async {
            let list = json!({ "interactive": true, "includeUrls": true });
            let text = json!({ "selector": "body" });
            Ok(Page {
                url: call(&self.0, "agent_browser_get_url", json!({})).await?,
                elements: call(&self.0, "agent_browser_snapshot", list).await?,
                // A page without text can still have buttons.
                text: call(&self.0, "agent_browser_get_text", text)
                    .await
                    .unwrap_or_default(),
            })
        };
        in_time(look).await
    }

    async fn picture(&self) -> Result<Vec<u8>> {
        let asked = json!({ "format": "jpeg", "quality": 60 });
        let answer = in_time(request(&self.0, "agent_browser_screenshot", asked)).await?;
        let mut images = answer.content.iter().filter_map(|part| part.as_image());
        let image = images.next().context("the browser sent no picture")?;
        Ok(BASE64_STANDARD.decode(&image.data)?)
    }
}

/// Dropping a stuck conversation is enough: the container kills what is left of it.
async fn in_time<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    let work = tokio::time::timeout(TIMEOUT, work).await;
    work.context("the page took too long")?
}

/// Uses only these three tools. The browser offers others, such as running code in the page,
/// which this file never calls.
async fn read_page(
    socket: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
    url: &str,
) -> Result<String> {
    let browser = ().serve(tokio::io::split(socket)).await?;
    call(&browser, "agent_browser_open", json!({ "url": url })).await?;
    let text = call(
        &browser,
        "agent_browser_get_text",
        json!({ "selector": "body" }),
    )
    .await?;
    // Only frees memory sooner: an idle browser closes by itself.
    let _ = call(&browser, "agent_browser_close", json!({})).await;
    if text.trim().is_empty() {
        bail!("the page has no text");
    }
    Ok(text.chars().take(MAX_TEXT).collect())
}

async fn call(browser: &Peer<RoleClient>, tool: &'static str, arguments: Value) -> Result<String> {
    Ok(text_of(&request(browser, tool, arguments).await?))
}

async fn request(
    browser: &Peer<RoleClient>,
    tool: &'static str,
    arguments: Value,
) -> Result<CallToolResult> {
    let mut request = CallToolRequestParams::new(tool);
    request.arguments = arguments.as_object().cloned();
    let answer = browser.call_tool(request).await?;
    if answer.is_error == Some(true) {
        bail!("{tool} failed: {}", text_of(&answer));
    }
    Ok(answer)
}

fn text_of(answer: &CallToolResult) -> String {
    let texts = answer.content.iter().filter_map(|part| part.as_text());
    texts.map(|part| part.text.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
    use tokio::task::JoinHandle;

    use super::*;

    /// Speaks the browser's protocol. Hands back the calls it received.
    fn browser(answer: fn(&str) -> Option<Value>) -> (DuplexStream, JoinHandle<Vec<String>>) {
        let (ours, theirs) = tokio::io::duplex(100_000);
        let server = tokio::spawn(async move {
            let (input, mut output) = tokio::io::split(theirs);
            let mut lines = BufReader::new(input).lines();
            let mut calls = Vec::new();
            while let Ok(Some(line)) = lines.next_line().await {
                let request: Value = serde_json::from_str(&line).unwrap();
                let result = match request["method"].as_str() {
                    Some("initialize") => Some(json!({
                        "protocolVersion": request["params"]["protocolVersion"],
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "fake", "version": "1" },
                    })),
                    Some("tools/call") => {
                        let params = &request["params"];
                        let tool = params["name"].as_str().unwrap();
                        calls.push(format!("{tool} {}", params["arguments"]));
                        answer(tool)
                    }
                    _ => None,
                };
                if let Some(result) = result {
                    let id = &request["id"];
                    let reply = json!({ "jsonrpc": "2.0", "id": id, "result": result });
                    output
                        .write_all(format!("{reply}\n").as_bytes())
                        .await
                        .unwrap();
                }
            }
            calls
        });
        (ours, server)
    }

    fn says(text: &str) -> Option<Value> {
        Some(json!({ "content": [{ "type": "text", "text": text }], "isError": false }))
    }

    #[tokio::test]
    async fn opens_reads_and_closes_and_nothing_else() {
        let (socket, server) = browser(|tool| {
            says(if tool.ends_with("get_text") {
                "the page"
            } else {
                "done"
            })
        });
        let text = read_page(socket, "https://a.com/?q=\"x\"").await.unwrap();
        assert_eq!(text, "the page");
        let calls = server.await.unwrap();
        assert_eq!(
            calls,
            [
                r#"agent_browser_open {"url":"https://a.com/?q=\"x\""}"#,
                r#"agent_browser_get_text {"selector":"body"}"#,
                "agent_browser_close {}",
            ]
        );
    }

    #[tokio::test]
    async fn long_pages_are_cut() {
        let (socket, _server) = browser(|_| says(&"é".repeat(MAX_TEXT + 1)));
        let text = read_page(socket, "https://a.com").await.unwrap();
        assert_eq!(text.chars().count(), MAX_TEXT);
    }

    #[tokio::test]
    async fn a_failed_or_empty_page_is_an_error() {
        let (socket, _server) = browser(|_| {
            Some(
                json!({ "content": [{ "type": "text", "text": "no such host" }], "isError": true }),
            )
        });
        let error = read_page(socket, "https://a.com").await.unwrap_err();
        assert!(error.to_string().contains("no such host"));
        let (socket, _server) = browser(|_| says(" \n "));
        assert!(read_page(socket, "https://a.com").await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_stuck_page_is_dropped() {
        let (socket, _server) = browser(|_| None);
        let start = tokio::time::Instant::now();
        let error = in_time(read_page(socket, "https://a.com"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("too long"));
        assert_eq!(start.elapsed(), TIMEOUT);
    }
}
