use std::fmt;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::memory::Message;
use crate::models::{Host, Spec};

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

/// Why a model gave no answer. Never has what the host wrote, which can carry an account id or a
/// piece of the conversation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Failure {
    Status(u16),
    /// In this many seconds.
    Timeout(u64),
    NoConnection,
    BadAnswer,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status(code) => write!(f, "error {code}"),
            Self::Timeout(seconds) => write!(f, "no answer in {seconds} s"),
            Self::NoConnection => write!(f, "no connection"),
            Self::BadAnswer => write!(f, "an empty or broken answer"),
        }
    }
}

impl std::error::Error for Failure {}

/// What every model gets in a call, whichever one it is.
pub struct Request<'a> {
    pub messages: &'a [Message],
    /// Can be null.
    pub tools: &'a Value,
    /// When off, the model has to answer instead of asking for tools.
    pub may_call: bool,
}

/// Anything that can answer a conversation. Tests use a fake one.
pub trait Model {
    /// Answers using only the internet.
    async fn search(&self, model: &Spec, messages: &[Message]) -> Result<Found, Failure>;

    /// One try, for at most `wait`.
    async fn complete(
        &self,
        model: &Spec,
        effort: &str,
        request: &Request<'_>,
        wait: Duration,
    ) -> Result<Reply, Failure>;
}

/// DeepSeek wants the thinking of earlier calls back, and refuses the request without it. This
/// takes its place when another model made the call.
const NOT_MY_THINKING: &str = "I need this tool.";

/// Searching takes longer than answering.
const SEARCH_WAIT: Duration = Duration::from_secs(60);

/// Talks to the hosts of the models, which all use the same format.
#[derive(Clone)]
pub struct Api {
    http: reqwest::Client,
    max_tokens: u32,
}

impl Api {
    pub fn new(max_tokens: u32) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder().build()?,
            max_tokens,
        })
    }

    async fn ask(
        &self,
        model: &Spec,
        body: &Value,
        wait: Duration,
    ) -> Result<(Choice, Usage), Failure> {
        let explain = |error: reqwest::Error| match error {
            error if error.is_timeout() => Failure::Timeout(wait.as_secs()),
            error if error.is_decode() => Failure::BadAnswer,
            _ => Failure::NoConnection,
        };
        let response = self
            .http
            .post(format!(
                "{}/chat/completions",
                model.url.trim_end_matches('/')
            ))
            .bearer_auth(&model.key)
            .timeout(wait)
            .json(body)
            .send()
            .await
            .map_err(explain)?;
        let status = response.status();
        if !status.is_success() {
            return Err(Failure::Status(status.as_u16()));
        }
        let body: ApiResponse = response.json().await.map_err(explain)?;
        let choice = body.choices.into_iter().next();
        Ok((choice.ok_or(Failure::BadAnswer)?, body.usage))
    }

    fn body(&self, model: &Spec, effort: &str, request: &Request<'_>) -> Value {
        let mut messages = request.messages.to_vec();
        let mut body = json!({ "model": model.id, "max_tokens": self.max_tokens });
        let mut tools = !request.tools.is_null();
        match model.host {
            Host::DeepSeek => {
                body["thinking"] = json!({ "type": "enabled" });
                body["reasoning_effort"] = json!(effort);
                for message in messages.iter_mut().filter(|m| !m.tool_calls.is_empty()) {
                    message
                        .reasoning_content
                        .get_or_insert_with(|| NOT_MY_THINKING.into());
                }
            }
            Host::Nvidia => {
                match effort {
                    "off" => {
                        body["chat_template_kwargs"] = json!({ "enable_thinking": false });
                    }
                    "high" => body["reasoning_effort"] = json!("high"),
                    _ => body["reasoning_effort"] = json!("low"),
                }
                for message in &mut messages {
                    message.reasoning_content = None;
                }
                // Not every model there obeys "none".
                tools = tools && request.may_call;
            }
        }
        if tools {
            body["tools"] = request.tools.clone();
            body["tool_choice"] = json!(if request.may_call { "auto" } else { "none" });
        }
        body["messages"] = json!(messages);
        body
    }
}

impl Model for Api {
    async fn complete(
        &self,
        model: &Spec,
        effort: &str,
        request: &Request<'_>,
        wait: Duration,
    ) -> Result<Reply, Failure> {
        let body = self.body(model, effort, request);
        let (choice, usage) = self.ask(model, &body, wait).await?;
        let mut text = choice.message.content.unwrap_or_default();
        let tool_calls = match choice.message.tool_calls {
            Some(calls) if request.may_call => calls,
            _ => Vec::new(),
        };
        if text.trim().is_empty() && tool_calls.is_empty() {
            return Err(Failure::BadAnswer);
        }
        if choice.finish_reason.as_deref() == Some("length") && tool_calls.is_empty() {
            text.push_str(" […answer cut at the limit]");
        }
        // The others do not want theirs back, and nobody else may get it.
        let reasoning = choice.message.reasoning_content;
        Ok(Reply {
            text,
            tool_calls,
            reasoning: reasoning.filter(|_| model.host == Host::DeepSeek),
            input_tokens: usage.prompt_tokens,
            output_tokens: usage.completion_tokens,
        })
    }

    async fn search(&self, model: &Spec, messages: &[Message]) -> Result<Found, Failure> {
        // Thinking is off: with it, one question made nine searches and read 25 times more.
        let body = json!({
            "model": model.id,
            "messages": messages,
            "tools": [{ "type": "deepseek_web_search" }, { "type": "deepseek_read_url" }],
            "max_tokens": self.max_tokens,
            "thinking": { "type": "disabled" },
        });
        let (choice, usage) = self.ask(model, &body, SEARCH_WAIT).await?;
        let text = choice.message.content.unwrap_or_default();
        if text.trim().is_empty() {
            return Err(Failure::BadAnswer);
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
    finish_reason: Option<String>,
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
    use crate::models::tests::fakes;

    #[tokio::test]
    async fn search_sends_only_the_web_tools_and_brings_the_pages() {
        let body = r#"{"choices":[{"finish_reason":"stop","message":{"content":"5.73",
            "annotations":[{"type":"url_citation","url_citation":{"url":"https://a.com#1","title":"A"}},{"type":"other"}],
            "server_tool_calls":[{"index":0,"calls":[
                {"action":{"type":"read_link","url":"https://b.com"},"status":"completed"},
                {"action":{"type":"read_link","url":"https://c.com"},"status":"failed"},
                {"action":{"type":"search","queries":["x"]},"status":"completed"}]}]}}],
            "usage":{"prompt_tokens":9,"completion_tokens":3}}"#;
        let (model, spec, server) = serve("200 OK", body);
        let found = model
            .search(&spec, &[Message::new("user", "dollar?")])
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
        let (model, spec, _server) = serve("200 OK", body);
        let found = model.search(&spec, &[Message::new("user", "x")]).await;
        assert_eq!(found.err(), Some(Failure::BadAnswer));
    }

    /// Local server that answers one request and hands back what it received.
    fn serve(status: &str, body: &str) -> (Api, Spec, JoinHandle<String>) {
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
        let model = Api {
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            max_tokens: 7,
        };
        let spec = Spec {
            id: "test-model".into(),
            key: "secret-key".into(),
            url,
            ..fakes().remove(0)
        };
        (model, spec, server)
    }

    fn answer(content: &str, finish_reason: &str) -> String {
        json!({
            "choices": [{ "message": { "content": content }, "finish_reason": finish_reason }],
            "usage": { "prompt_tokens": 11, "completion_tokens": 3 },
        })
        .to_string()
    }

    async fn ask(model: &Api, spec: &Spec) -> Result<Reply, Failure> {
        ask_with(model, spec, &[Message::new("user", "hi")], true).await
    }

    async fn ask_with(
        model: &Api,
        spec: &Spec,
        messages: &[Message],
        may_call: bool,
    ) -> Result<Reply, Failure> {
        let request = Request {
            messages,
            tools: &json!(["a tool"]),
            may_call,
        };
        let wait = Duration::from_secs(1);
        model.complete(spec, "low", &request, wait).await
    }

    fn sent(server: JoinHandle<String>) -> Value {
        let request = server.join().unwrap();
        serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
    }

    #[tokio::test]
    async fn another_host_gets_nothing_that_only_deepseek_knows() {
        let thought = Message {
            reasoning_content: Some("private thinking".into()),
            ..Message::new("assistant", "x")
        };
        let (model, spec, server) = serve("200 OK", &answer("hello", "stop"));
        let spec = Spec {
            host: Host::Nvidia,
            ..spec
        };
        ask_with(&model, &spec, &[thought], false).await.unwrap();
        assert_eq!(
            sent(server),
            json!({
                "model": "test-model",
                "messages": [{ "role": "assistant", "content": "x" }],
                "max_tokens": 7,
                "reasoning_effort": "low",
            })
        );
        let (model, spec, server) = serve("200 OK", &tool_answer());
        let spec = Spec {
            host: Host::Nvidia,
            ..spec
        };
        let (tools, messages) = (Value::Null, []);
        let request = Request {
            messages: &messages,
            tools: &tools,
            may_call: true,
        };
        let wait = Duration::from_secs(1);
        let reply = model.complete(&spec, "off", &request, wait).await.unwrap();
        assert_eq!(reply.reasoning, None);
        let sent = sent(server);
        assert_eq!(sent["chat_template_kwargs"]["enable_thinking"], false);
        assert!(sent.get("reasoning_effort").is_none());
    }

    #[tokio::test]
    async fn deepseek_gets_a_stand_in_for_the_thinking_of_another() {
        let calls = serde_json::from_str::<Value>(&tool_answer()).unwrap();
        let calls = calls["choices"][0]["message"]["tool_calls"].clone();
        let asked = Message {
            tool_calls: serde_json::from_value(calls).unwrap(),
            ..Message::new("assistant", "")
        };
        let (model, spec, server) = serve("200 OK", &answer("hello", "stop"));
        ask_with(&model, &spec, &[asked], true).await.unwrap();
        assert_eq!(
            sent(server)["messages"][0]["reasoning_content"],
            NOT_MY_THINKING
        );
    }

    #[tokio::test]
    async fn says_why_there_was_no_answer() {
        let (model, mut spec, _server) = serve("200 OK", "not json");
        assert_eq!(ask(&model, &spec).await.err(), Some(Failure::BadAnswer));
        // Accepts and never answers.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        spec.url = format!("http://{}", listener.local_addr().unwrap());
        assert_eq!(ask(&model, &spec).await.err(), Some(Failure::Timeout(1)));
        // Hangs up.
        let server = thread::spawn(move || {
            for socket in listener.incoming().take(2) {
                drop(socket);
            }
        });
        assert_eq!(ask(&model, &spec).await.err(), Some(Failure::NoConnection));
        drop(server);
    }

    #[tokio::test]
    async fn sends_the_request_and_reads_the_reply() {
        let (model, spec, server) = serve("200 OK", &answer("hello", "stop"));
        let reply = ask(&model, &spec).await.unwrap();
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
        let (model, spec, _server) = serve("200 OK", &tool_answer());
        let reply = ask(&model, &spec).await.unwrap();
        assert_eq!(reply.tool_calls[0].id, "c1");
        assert_eq!(reply.tool_calls[0].function.name, "remember");
        assert_eq!(reply.reasoning.as_deref(), Some("hm"));
    }

    #[tokio::test]
    async fn last_step_forbids_tool_calls() {
        let (model, spec, server) = serve("200 OK", &tool_answer());
        let reply = ask_with(&model, &spec, &[], false).await;
        assert!(reply.is_err());
        assert!(server.join().unwrap().contains(r#""tool_choice":"none""#));
    }

    #[tokio::test]
    async fn without_tools_the_request_does_not_mention_them() {
        let (model, spec, server) = serve("200 OK", &answer("hello", "stop"));
        let request = Request {
            messages: &[],
            tools: &Value::Null,
            may_call: false,
        };
        let wait = Duration::from_secs(1);
        model.complete(&spec, "low", &request, wait).await.unwrap();
        assert!(!server.join().unwrap().contains("tool"));
    }

    #[tokio::test]
    async fn marks_a_cut_reply() {
        let (model, spec, _server) = serve("200 OK", &answer("beginning", "length"));
        assert!(ask(&model, &spec).await.unwrap().text.contains("cut"));
    }

    #[tokio::test]
    async fn empty_reply_is_an_error() {
        let (model, spec, _server) = serve("200 OK", &answer(" ", "stop"));
        assert!(ask(&model, &spec).await.is_err());
    }

    #[tokio::test]
    async fn http_error_shows_the_status_but_not_the_key() {
        let (model, spec, _server) = serve("401 Unauthorized", r#"{"error":"secret-key"}"#);
        let error = ask(&model, &spec).await.err().unwrap();
        assert_eq!(error.to_string(), "error 401");
    }
}
