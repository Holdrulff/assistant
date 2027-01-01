//! Our own browser, for pages that the search service cannot open. It runs locked in, as
//! another user of the container: see `container/start-browser`.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rmcp::service::{Peer, RoleClient};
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

    #[cfg(not(unix))]
    async fn read(&self, _url: &str) -> Result<String> {
        bail!("the browser only runs inside the container")
    }
}

/// Dropping a stuck conversation is enough: the next one kills what is left of it.
#[cfg_attr(not(unix), allow(dead_code))]
async fn in_time(read: impl Future<Output = Result<String>>) -> Result<String> {
    let read = tokio::time::timeout(TIMEOUT, read).await;
    read.context("the page took too long")?
}

/// Uses only these three tools. The browser offers others, such as running code in the page.
#[cfg_attr(not(unix), allow(dead_code))]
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

#[cfg_attr(not(unix), allow(dead_code))]
async fn call(browser: &Peer<RoleClient>, tool: &'static str, arguments: Value) -> Result<String> {
    let mut request = CallToolRequestParams::new(tool);
    request.arguments = arguments.as_object().cloned();
    let answer = browser.call_tool(request).await?;
    let texts = answer.content.iter().filter_map(|part| part.as_text());
    let text: String = texts.map(|part| part.text.as_str()).collect();
    if answer.is_error == Some(true) {
        bail!("{tool} failed: {text}");
    }
    Ok(text)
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
