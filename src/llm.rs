use std::fmt;
use std::time::Duration;

use anyhow::Result;
use base64::Engine;
use base64::prelude::BASE64_STANDARD as BASE64;
use reqwest::RequestBuilder;
use reqwest::multipart::{Form, Part};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::files::{self, File, Kind};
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
    /// The most that it may write, when it is not the usual.
    pub max_tokens: Option<u32>,
}

/// What was said in an audio.
pub struct Heard {
    pub text: String,
    pub seconds: f64,
}

/// Anything that can answer a conversation. Tests use a fake one.
pub trait Model {
    /// Turns speech into text.
    async fn hear(&self, model: &Spec, audio: &[u8]) -> Result<Heard, Failure>;

    /// Answers the last message, which is about these files.
    async fn read(
        &self,
        model: &Spec,
        messages: &[Message],
        files: &[File],
    ) -> Result<Reply, Failure>;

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

const HEAR_WAIT: Duration = Duration::from_secs(60);

/// Also for sending a file: turning its pages into text happens then.
const READ_WAIT: Duration = Duration::from_secs(90);

fn address(model: &Spec, path: &str) -> String {
    format!("{}/{path}", model.url.trim_end_matches('/'))
}

/// Sends one request and reads the answer.
async fn send<T: DeserializeOwned>(
    model: &Spec,
    request: RequestBuilder,
    wait: Duration,
) -> Result<T, Failure> {
    let explain = |error: reqwest::Error| match error {
        error if error.is_timeout() => Failure::Timeout(wait.as_secs()),
        error if error.is_decode() => Failure::BadAnswer,
        _ => Failure::NoConnection,
    };
    let request = request.bearer_auth(&model.key).timeout(wait);
    let response = request.send().await.map_err(explain)?;
    let status = response.status();
    if !status.is_success() {
        return Err(Failure::Status(status.as_u16()));
    }
    response.json().await.map_err(explain)
}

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
        let request = self
            .http
            .post(address(model, "chat/completions"))
            .json(body);
        let body: ApiResponse = send(model, request, wait).await?;
        let choice = body.choices.into_iter().next();
        Ok((choice.ok_or(Failure::BadAnswer)?, body.usage))
    }

    /// Leaves a file with the host for an hour, the least that it accepts. Returns its name there.
    async fn upload(&self, model: &Spec, file: &File) -> Result<String, Failure> {
        let purpose = match file.has_pages() {
            true => "text_recognition",
            false => "user_data",
        };
        let name = format!("file.{}", file.ending);
        let part = Part::bytes(file.bytes.clone()).file_name(name);
        let part = part.mime_str(files::mime(&file.ending));
        let form = Form::new()
            .text("purpose", purpose)
            .text("expires_after[anchor]", "created_at")
            .text("expires_after[seconds]", "3600")
            .part("file", part.map_err(|_| Failure::BadAnswer)?);
        let request = self.http.post(address(model, "files")).multipart(form);
        let kept: Kept = send(model, request, READ_WAIT).await?;
        Ok(kept.id)
    }

    async fn read_uploaded(
        &self,
        model: &Spec,
        messages: &[Message],
        files: &[File],
        uploaded: &mut Vec<String>,
    ) -> Result<Reply, Failure> {
        let question = messages.last().map(|message| message.content.as_str());
        let mut parts = vec![json!({ "type": "text", "text": question })];
        for file in files {
            parts.push(if file.kind == Kind::Photo {
                let (mime, data) = (files::mime(&file.ending), BASE64.encode(&file.bytes));
                let url = format!("data:{mime};base64,{data}");
                json!({ "type": "image_url", "image_url": { "url": url } })
            } else {
                let id = self.upload(model, file).await?;
                uploaded.push(id.clone());
                json!({ "type": "file", "file_id": id })
            });
        }
        let mut messages = json!(messages);
        if let Some(last) = messages.as_array_mut().and_then(|all| all.last_mut()) {
            last["content"] = json!(parts);
        }
        let body = json!({
            "model": model.id,
            "messages": messages,
            "max_tokens": self.max_tokens,
            "thinking": { "type": "disabled" },
        });
        let (choice, usage) = self.ask(model, &body, READ_WAIT).await?;
        let text = choice.message.content.unwrap_or_default();
        if text.trim().is_empty() {
            return Err(Failure::BadAnswer);
        }
        Ok(Reply {
            text,
            tool_calls: Vec::new(),
            reasoning: None,
            input_tokens: usage.prompt_tokens,
            output_tokens: usage.completion_tokens,
        })
    }

    fn body(&self, model: &Spec, effort: &str, request: &Request<'_>) -> Value {
        let mut messages = request.messages.to_vec();
        let max_tokens = request.max_tokens.unwrap_or(self.max_tokens);
        let mut body = json!({ "model": model.id, "max_tokens": max_tokens });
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
    async fn hear(&self, model: &Spec, audio: &[u8]) -> Result<Heard, Failure> {
        let part = Part::bytes(audio.to_vec()).file_name("voice.ogg");
        let form = Form::new().part("file", part);
        let request = self.http.post(address(model, "v1/tools/asr"));
        let heard: ApiHeard = send(model, request.multipart(form), HEAR_WAIT).await?;
        Ok(Heard {
            text: heard.text,
            seconds: heard.duration_ms / 1_000.0,
        })
    }

    async fn read(
        &self,
        model: &Spec,
        messages: &[Message],
        files: &[File],
    ) -> Result<Reply, Failure> {
        let mut uploaded = Vec::new();
        let reply = self
            .read_uploaded(model, messages, files, &mut uploaded)
            .await;
        // Also when something failed.
        for id in uploaded {
            let request = self.http.delete(address(model, &format!("files/{id}")));
            if let Err(error) = send::<Value>(model, request, HEAR_WAIT).await {
                eprintln!("a file was not erased from the host, and expires in an hour: {error}");
            }
        }
        reply
    }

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
struct ApiHeard {
    text: String,
    duration_ms: f64,
}

/// A file that the host keeps.
#[derive(Deserialize)]
struct Kept {
    id: String,
}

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

    /// Answers one request with each of these, and hands back what it received.
    fn serve_all(answers: Vec<(&str, String)>) -> (Api, Spec, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let answers: Vec<_> = answers
            .into_iter()
            .map(|(status, body)| {
                let size = body.len();
                format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n{body}"
                )
            })
            .collect();
        let server = thread::spawn(move || {
            let receive = |answer: String| {
                let (mut socket, _) = listener.accept().unwrap();
                let mut request = String::new();
                let mut chunk = [0; 4096];
                loop {
                    let read = socket.read(&mut chunk).unwrap();
                    request += &String::from_utf8_lossy(&chunk[..read]);
                    let (head, body) = request.split_once("\r\n\r\n").unwrap_or_default();
                    let size = head.lines().find_map(|line| {
                        let (name, value) = line.split_once(": ")?;
                        let size = name.eq_ignore_ascii_case("content-length");
                        size.then(|| value.parse::<usize>().unwrap())
                    });
                    if !head.is_empty() && body.len() >= size.unwrap_or(0) {
                        break;
                    }
                    assert!(read > 0, "request ended early");
                }
                socket.write_all(answer.as_bytes()).unwrap();
                request
            };
            answers.into_iter().map(receive).collect()
        });
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let spec = Spec {
            id: "test-model".into(),
            key: "secret-key".into(),
            url,
            ..fakes().remove(0)
        };
        (
            Api {
                http,
                max_tokens: 7,
            },
            spec,
            server,
        )
    }

    fn file(kind: Kind, ending: &str) -> File {
        let bytes = match ending {
            "pdf" => b"%PDF <</Type/Page>>".to_vec(),
            _ => b"abc".to_vec(),
        };
        File::new(&files::tests::reference(kind, ending), bytes).unwrap()
    }

    #[tokio::test]
    async fn a_voice_message_is_sent_as_it_came() {
        let body = r#"{"request_id":"x","text":"call Ana","duration_ms":3200}"#;
        let (model, spec, server) = serve_all(vec![("200 OK", body.into())]);
        let heard = model.hear(&spec, b"the sound").await.unwrap();
        assert_eq!((heard.text.as_str(), heard.seconds), ("call Ana", 3.2));
        let request = &server.join().unwrap()[0];
        assert!(request.starts_with("POST /v1/tools/asr "), "{request}");
        assert!(request.contains("the sound") && request.contains("name=\"file\""));
        assert!(request.contains("Bearer secret-key"));
    }

    #[tokio::test]
    async fn a_photo_goes_inside_the_question_and_stays_nowhere() {
        let (model, spec, server) = serve_all(vec![("200 OK", answer("20,50", "stop"))]);
        let question = [
            Message::new("system", "rules"),
            Message::new("user", "total?"),
        ];
        let photo = [file(Kind::Photo, "png")];
        let reply = model.read(&spec, &question, &photo).await.unwrap();
        assert_eq!((reply.text.as_str(), reply.input_tokens), ("20,50", 11));
        let request = &server.join().unwrap()[0];
        let sent: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(sent["messages"][0]["content"], "rules");
        let parts = &sent["messages"][1]["content"];
        assert_eq!(parts[0], json!({ "type": "text", "text": "total?" }));
        assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,YWJj");
        assert!(sent["tools"].is_null());
    }

    #[tokio::test]
    async fn a_document_is_erased_after_it_was_read_or_not() {
        let kept = |id: &str| ("200 OK", json!({ "id": id }).to_string());
        let erased = || ("200 OK", json!({ "deleted": true }).to_string());
        for (status, works) in [("200 OK", true), ("500 Oops", false)] {
            let (model, spec, server) = serve_all(vec![
                kept("file-1"),
                kept("file-2"),
                (status, answer("1850", "stop")),
                erased(),
                erased(),
            ]);
            let papers = [file(Kind::Document, "pdf"), file(Kind::Document, "csv")];
            let question = [Message::new("user", "how much?")];
            let reply = model.read(&spec, &question, &papers).await;
            assert_eq!(reply.is_ok(), works);
            let requests = server.join().unwrap();
            let upload = &requests[0];
            assert!(upload.starts_with("POST /files "));
            // The API wants the purpose before the file.
            let purpose = upload.find("text_recognition").unwrap();
            assert!(purpose < upload.find("%PDF").unwrap());
            assert!(upload.contains("expires_after[seconds]") && upload.contains("3600"));
            assert!(requests[1].contains("user_data"));
            assert!(requests[2].contains(r#"{"file_id":"file-1","type":"file"}"#));
            assert!(requests[3].starts_with("DELETE /files/file-1 "));
            assert!(requests[4].starts_with("DELETE /files/file-2 "));
        }
    }

    #[tokio::test]
    async fn a_document_is_erased_when_the_next_one_does_not_arrive() {
        let (model, spec, server) = serve_all(vec![
            ("200 OK", json!({ "id": "file-1" }).to_string()),
            ("400 Bad", String::new()),
            ("200 OK", json!({ "deleted": true }).to_string()),
        ]);
        let papers = [file(Kind::Document, "pdf"), file(Kind::Document, "csv")];
        let reply = model
            .read(&spec, &[Message::new("user", "?")], &papers)
            .await;
        assert_eq!(reply.err(), Some(Failure::Status(400)));
        assert!(server.join().unwrap()[2].starts_with("DELETE /files/file-1 "));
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
            max_tokens: None,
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
            max_tokens: None,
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
            max_tokens: None,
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
