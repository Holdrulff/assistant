use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::json;

use crate::config::Config;
use crate::memory::Message;

pub struct Reply {
    pub text: String,
    pub input_tokens: u32,
    pub output_tokens: u32,
}

/// Anything that can answer a conversation. Tests use a fake one.
pub trait Model {
    async fn complete(&self, messages: &[Message]) -> Result<Reply>;
}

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
}

impl Model for DeepSeek {
    async fn complete(&self, messages: &[Message]) -> Result<Reply> {
        let response = self
            .http
            .post(&self.url)
            .bearer_auth(&self.api_key)
            .json(&json!({
                "model": self.model,
                "messages": messages,
                "max_tokens": self.max_tokens,
                "thinking": { "type": "enabled" },
                "reasoning_effort": self.reasoning_effort,
            }))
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
        let choice = body
            .choices
            .into_iter()
            .next()
            .context("DeepSeek sent no answer")?;
        let mut text = choice.message.content.unwrap_or_default();
        if text.trim().is_empty() {
            bail!("DeepSeek sent an empty answer");
        }
        if choice.finish_reason == "length" {
            text.push_str(" […answer cut at the limit]");
        }
        Ok(Reply {
            text,
            input_tokens: body.usage.prompt_tokens,
            output_tokens: body.usage.completion_tokens,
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
        model.complete(&[Message::new("user", "hi")]).await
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
                "max_tokens": 7,
                "thinking": { "type": "enabled" },
                "reasoning_effort": "low",
            })
        );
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
