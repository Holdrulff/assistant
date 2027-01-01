use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{Config, Limits};
use crate::memory::{Memory, Message};

pub struct Reply {
    /// Empty only when there are tool calls.
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub reasoning: Option<String>,
    pub input_tokens: u32,
    pub output_tokens: u32,
}

/// The model asking the harness to run a tool. Goes back to the API exactly as it came.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: FunctionCall,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    /// JSON written by the model: it may be wrong.
    pub arguments: String,
}

/// What the model found on the internet.
pub struct Found {
    pub text: String,
    /// Pages the text is based on, according to the API and not to the model.
    pub sources: Vec<String>,
    /// Links that were really opened.
    pub opened: Vec<String>,
    pub input_tokens: u32,
    pub output_tokens: u32,
}

/// Anything that can answer a conversation. Tests use a fake one.
pub trait Model {
    /// Answers using only the internet.
    async fn search(&self, messages: &[Message]) -> Result<Found>;

    /// With `may_call` off, the model has to answer instead of asking for tools. `tools` can
    /// be null.
    async fn complete(&self, messages: &[Message], tools: &Value, may_call: bool) -> Result<Reply>;
}

/// Calls the model, inside the budget. None means that there is no money for it.
pub async fn ask(
    model: &impl Model,
    memory: &Memory,
    limits: &Limits,
    budget: f64,
    messages: &[Message],
    tools: &Value,
    may_call: bool,
) -> Result<Option<Reply>> {
    let worst = limits.worst_case(messages, tools)?;
    if memory.spent_today()? + worst > budget {
        return Ok(None);
    }
    // Book first. If the call fails we may still be billed, so the booking stays.
    let booking = memory.reserve(worst)?;
    let reply = model.complete(messages, tools, may_call).await?;
    let cost = limits.cost(reply.input_tokens, reply.output_tokens);
    memory.settle(booking, reply.input_tokens, reply.output_tokens, cost)?;
    Ok(Some(reply))
}

#[derive(Clone)]
pub struct DeepSeek {
    http: reqwest::Client,
    url: String,
    api_key: String,
    model: String,
    reasoning_effort: String,
    max_tokens: u32,
}

impl DeepSeek {
    pub fn new(config: &Config) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()?,
            url: format!("{}/chat/completions", config.base_url.trim_end_matches('/')),
            api_key: config.api_key.clone(),
            model: config.model.clone(),
            reasoning_effort: config.reasoning_effort.clone(),
            max_tokens: config.limits.max_output_tokens,
        })
    }

    async fn ask(&self, body: &Value) -> Result<(Choice, Usage)> {
        let response = self
            .http
            .post(&self.url)
            .bearer_auth(&self.api_key)
            .json(body)
            .send()
            .await
            .context("could not reach DeepSeek")?;
        let status = response.status();
        if !status.is_success() {
            bail!("DeepSeek answered with error {status}");
        }
        let body: ApiResponse = response
            .json()
            .await
            .context("unexpected format in the DeepSeek answer")?;
        let choice = body.choices.into_iter().next();
        Ok((choice.context("DeepSeek sent no answer")?, body.usage))
    }
}

impl Model for DeepSeek {
    async fn complete(&self, messages: &[Message], tools: &Value, may_call: bool) -> Result<Reply> {
        let mut body = json!({
            "model": self.model,
            "messages": messages,
            "max_tokens": self.max_tokens,
            "thinking": { "type": "enabled" },
            "reasoning_effort": self.reasoning_effort,
        });
        if !tools.is_null() {
            body["tools"] = tools.clone();
            body["tool_choice"] = json!(if may_call { "auto" } else { "none" });
        }
        let (choice, usage) = self.ask(&body).await?;
        let mut text = choice.message.content.unwrap_or_default();
        let tool_calls = match choice.message.tool_calls {
            Some(calls) if may_call => calls,
            _ => Vec::new(),
        };
        if text.trim().is_empty() && tool_calls.is_empty() {
            bail!("DeepSeek sent an empty answer");
        }
        if choice.finish_reason == "length" && tool_calls.is_empty() {
            text.push_str(" […answer cut at the limit]");
        }
        Ok(Reply {
            text,
            tool_calls,
            reasoning: choice.message.reasoning_content,
            input_tokens: usage.prompt_tokens,
            output_tokens: usage.completion_tokens,
        })
    }

    async fn search(&self, messages: &[Message]) -> Result<Found> {
        // Thinking is off: with it, one question made nine searches and read 25 times more.
        let body = json!({
            "model": self.model,
            "messages": messages,
            "tools": [{ "type": "deepseek_web_search" }, { "type": "deepseek_read_url" }],
            "max_tokens": self.max_tokens,
            "thinking": { "type": "disabled" },
        });
        let (choice, usage) = self.ask(&body).await?;
        let text = choice.message.content.unwrap_or_default();
        if text.trim().is_empty() {
            bail!("DeepSeek found nothing to say");
        }
        let citations = choice.message.annotations.unwrap_or_default().into_iter();
        let steps = choice.message.server_tool_calls.unwrap_or_default();
        let opened = steps.into_iter().flat_map(|step| step.calls);
        let opened = opened.filter(|call| call.status == "completed");
        Ok(Found {
            text,
            sources: citations
                .filter_map(|citation| Some(citation.url_citation?.url))
                .collect(),
            // Only opened links have an address: searches have none.
            opened: opened.filter_map(|call| call.action.url).collect(),
            input_tokens: usage.prompt_tokens,
            output_tokens: usage.completion_tokens,
        })
    }
}

// Only the response fields we use. serde skips the rest.
#[derive(Deserialize)]
struct ApiResponse {
    choices: Vec<Choice>,
    usage: Usage,
}

#[derive(Deserialize)]
struct Choice {
    message: ApiMessage,
    finish_reason: String,
}

#[derive(Deserialize)]
struct ApiMessage {
    content: Option<String>,
    reasoning_content: Option<String>,
    tool_calls: Option<Vec<ToolCall>>,
    annotations: Option<Vec<Annotation>>,
    server_tool_calls: Option<Vec<ServerStep>>,
}

#[derive(Deserialize)]
struct Annotation {
    url_citation: Option<Page>,
}

#[derive(Deserialize)]
struct Page {
    url: String,
}

#[derive(Deserialize)]
struct ServerStep {
    calls: Vec<ServerCall>,
}

#[derive(Deserialize)]
struct ServerCall {
    action: Action,
    status: String,
}

#[derive(Deserialize)]
struct Action {
    url: Option<String>,
}

#[derive(Deserialize)]
struct Usage {
    prompt_tokens: u32,
    completion_tokens: u32,
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};

    use super::*;

    #[tokio::test]
    async fn search_sends_only_the_web_tools_and_brings_the_pages() {
        let body = r#"{"choices":[{"finish_reason":"stop","message":{"content":"5.73",
            "annotations":[{"type":"url_citation","url_citation":{"url":"https://a.com#1","title":"A"}},{"type":"other"}],
            "server_tool_calls":[{"index":0,"calls":[
                {"action":{"type":"read_link","url":"https://b.com"},"status":"completed"},
                {"action":{"type":"read_link","url":"https://c.com"},"status":"failed"},
                {"action":{"type":"search","queries":["x"]},"status":"completed"}]}]}}],
            "usage":{"prompt_tokens":9,"completion_tokens":3}}"#;
        let (model, server) = serve("200 OK", body);
        let found = model
            .search(&[Message::new("user", "dollar?")])
            .await
            .unwrap();
        assert_eq!(found.text, "5.73");
        assert_eq!(found.sources, ["https://a.com#1"]);
        assert_eq!(found.opened, ["https://b.com"]);
        assert_eq!((found.input_tokens, found.output_tokens), (9, 3));
        let request = server.join().unwrap();
        let sent: Value = serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(
            sent["tools"],
            json!([{ "type": "deepseek_web_search" }, { "type": "deepseek_read_url" }])
        );
        assert_eq!(sent["thinking"]["type"], "disabled");
        assert_eq!(sent["max_tokens"], 7);
    }

    #[tokio::test]
    async fn search_without_text_is_an_error() {
        let body = r#"{"choices":[{"finish_reason":"stop","message":{"content":""}}],
            "usage":{"prompt_tokens":9,"completion_tokens":3}}"#;
        let (model, _server) = serve("200 OK", body);
        assert!(model.search(&[Message::new("user", "x")]).await.is_err());
    }

    /// Local server that answers one request and hands back what it received.
    fn serve(status: &str, body: &str) -> (DeepSeek, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            // The JSON we send ends with "}" and nothing follows it.
            while !request.ends_with(b"}") {
                let read = socket.read(&mut chunk).unwrap();
                assert!(read > 0, "request ended early");
                request.extend_from_slice(&chunk[..read]);
            }
            socket.write_all(response.as_bytes()).unwrap();
            String::from_utf8(request).unwrap()
        });
        let model = DeepSeek {
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            url,
            api_key: "secret-key".into(),
            model: "test-model".into(),
            reasoning_effort: "low".into(),
            max_tokens: 7,
        };
        (model, server)
    }

    fn answer(content: &str, finish_reason: &str) -> String {
        json!({
            "choices": [{ "message": { "content": content }, "finish_reason": finish_reason }],
            "usage": { "prompt_tokens": 11, "completion_tokens": 3 },
        })
        .to_string()
    }

    async fn ask(model: &DeepSeek) -> Result<Reply> {
        let tools = json!(["a tool"]);
        model
            .complete(&[Message::new("user", "hi")], &tools, true)
            .await
    }

    #[tokio::test]
    async fn sends_the_request_and_reads_the_reply() {
        let (model, server) = serve("200 OK", &answer("hello", "stop"));
        let reply = ask(&model).await.unwrap();
        assert_eq!(reply.text, "hello");
        assert_eq!((reply.input_tokens, reply.output_tokens), (11, 3));

        let request = server.join().unwrap();
        let (head, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(
            head.to_lowercase()
                .contains("authorization: bearer secret-key")
        );
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            body,
            json!({
                "model": "test-model",
                "messages": [{ "role": "user", "content": "hi" }],
                "tools": ["a tool"],
                "tool_choice": "auto",
                "max_tokens": 7,
                "thinking": { "type": "enabled" },
                "reasoning_effort": "low",
            })
        );
    }

    fn tool_answer() -> String {
        let call = json!({
            "index": 0, "id": "c1", "type": "function",
            "function": { "name": "remember", "arguments": "{}" },
        });
        json!({
            "choices": [{
                "message": { "content": "", "reasoning_content": "hm", "tool_calls": [call] },
                "finish_reason": "tool_calls",
            }],
            "usage": { "prompt_tokens": 11, "completion_tokens": 3 },
        })
        .to_string()
    }

    #[tokio::test]
    async fn reads_tool_calls() {
        let (model, _server) = serve("200 OK", &tool_answer());
        let reply = ask(&model).await.unwrap();
        assert_eq!(reply.tool_calls[0].id, "c1");
        assert_eq!(reply.tool_calls[0].function.name, "remember");
        assert_eq!(reply.reasoning.as_deref(), Some("hm"));
    }

    #[tokio::test]
    async fn last_step_forbids_tool_calls() {
        let (model, server) = serve("200 OK", &tool_answer());
        let reply = model.complete(&[], &json!([]), false).await;
        assert!(reply.is_err());
        assert!(server.join().unwrap().contains(r#""tool_choice":"none""#));
    }

    #[tokio::test]
    async fn without_tools_the_request_does_not_mention_them() {
        let (model, server) = serve("200 OK", &answer("hello", "stop"));
        model.complete(&[], &Value::Null, false).await.unwrap();
        assert!(!server.join().unwrap().contains("tool"));
    }

    #[tokio::test]
    async fn marks_a_cut_reply() {
        let (model, _server) = serve("200 OK", &answer("beginning", "length"));
        assert!(ask(&model).await.unwrap().text.contains("cut"));
    }

    #[tokio::test]
    async fn empty_reply_is_an_error() {
        let (model, _server) = serve("200 OK", &answer(" ", "stop"));
        assert!(ask(&model).await.is_err());
    }

    #[tokio::test]
    async fn http_error_shows_the_status_but_not_the_key() {
        let (model, _server) = serve("401 Unauthorized", r#"{"error":"secret-key"}"#);
        let error = format!("{:#}", ask(&model).await.err().unwrap());
        assert!(error.contains("401"));
        assert!(!error.contains("secret-key"));
    }
}
