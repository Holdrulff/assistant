use anyhow::Result;

use crate::config::Limits;
use crate::llm::Model;
use crate::memory::{Memory, Message};

/// Joins memory and model. Knows nothing about terminal or WhatsApp.
pub struct Harness<M: Model> {
    pub model: M,
    pub memory: Memory,
    pub system_prompt: String,
    pub limits: Limits,
}

impl<M: Model> Harness<M> {
    /// Takes one message from the user and returns the text to send back.
    pub async fn handle(&mut self, question: &str) -> Result<String> {
        let mut messages = self.memory.recent(self.limits.history_messages)?;
        // After the history: placed before it, the model copied the language of old answers.
        messages.push(Message::new("system", &self.system_prompt));
        messages.push(Message::new("user", question));

        let worst = self.worst_case(&messages);
        if self.memory.spent_today()? + worst > self.limits.daily_budget_usd {
            return Ok("I did not call the AI: it would go over today's budget.".into());
        }

        // Book first. If the call fails we may still be billed, so the booking stays.
        let booking = self.memory.reserve(worst)?;
        let reply = self.model.complete(&messages).await?;
        let cost = self.cost(reply.input_tokens, reply.output_tokens);
        self.memory
            .settle(booking, reply.input_tokens, reply.output_tokens, cost)?;

        self.memory.save_turn(question, &reply.text)?;
        Ok(reply.text)
    }

    fn cost(&self, input_tokens: u32, output_tokens: u32) -> f64 {
        (f64::from(input_tokens) * self.limits.input_price
            + f64::from(output_tokens) * self.limits.output_price)
            / 1_000_000.0
    }

    /// Upper bound: a token is at least one byte, plus a few for each message's wrapper.
    fn worst_case(&self, messages: &[Message]) -> f64 {
        let bytes: usize = messages.iter().map(|m| m.content.len() + 16).sum();
        self.cost(
            u32::try_from(bytes).unwrap_or(u32::MAX),
            self.limits.max_output_tokens,
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;

    use anyhow::bail;

    use super::*;
    use crate::llm::Reply;

    /// Records what it was asked. Costs nothing.
    #[derive(Default)]
    pub struct FakeModel {
        pub calls: RefCell<Vec<Vec<Message>>>,
        pub fail: bool,
    }

    impl Model for FakeModel {
        async fn complete(&self, messages: &[Message]) -> Result<Reply> {
            self.calls.borrow_mut().push(messages.to_vec());
            if self.fail {
                bail!("fake failure");
            }
            let text = format!("answer {}", self.calls.borrow().len());
            Ok(Reply {
                text,
                input_tokens: 10,
                output_tokens: 5,
            })
        }
    }

    pub fn harness(path: &str, model: FakeModel, daily_budget_usd: f64) -> Harness<FakeModel> {
        Harness {
            model,
            memory: Memory::open(path).unwrap(),
            system_prompt: "system prompt".into(),
            limits: Limits {
                history_messages: 4,
                max_output_tokens: 100,
                daily_budget_usd,
                input_price: 1.0,
                output_price: 2.0,
            },
        }
    }

    #[tokio::test]
    async fn remembers_after_restart() {
        let path = std::env::temp_dir().join(format!("assistant-test-{}.db", std::process::id()));
        let path = path.to_str().unwrap();
        harness(path, FakeModel::default(), 1.0)
            .handle("my name is Ana")
            .await
            .unwrap();

        let mut restarted = harness(path, FakeModel::default(), 1.0);
        restarted.handle("what is my name?").await.unwrap();
        let sent = restarted.model.calls.borrow()[0].clone();
        drop(restarted);
        std::fs::remove_file(path).unwrap();

        assert_eq!(
            sent,
            [
                Message::new("user", "my name is Ana"),
                Message::new("assistant", "answer 1"),
                Message::new("system", "system prompt"),
                Message::new("user", "what is my name?"),
            ]
        );
    }

    #[tokio::test]
    async fn sends_only_the_newest_history() {
        let mut h = harness(":memory:", FakeModel::default(), 1.0);
        for text in ["a", "b", "c", "d"] {
            h.handle(text).await.unwrap();
        }
        let calls = h.model.calls.borrow();
        let sent: Vec<_> = calls[3].iter().map(|m| m.content.as_str()).collect();
        assert_eq!(
            sent,
            ["b", "answer 2", "c", "answer 3", "system prompt", "d"]
        );
    }

    #[tokio::test]
    async fn over_budget_never_calls_the_model() {
        let mut h = harness(":memory:", FakeModel::default(), 0.000_001);
        assert!(h.handle("hi").await.unwrap().contains("budget"));
        assert!(h.model.calls.borrow().is_empty());
    }

    #[tokio::test]
    async fn success_books_the_real_cost() {
        let mut h = harness(":memory:", FakeModel::default(), 1.0);
        h.handle("hi").await.unwrap();
        // 10 input tokens at US$ 1 + 5 output tokens at US$ 2, per million.
        assert!((h.memory.spent_today().unwrap() - 0.000_02).abs() < 1e-12);
    }

    #[tokio::test]
    async fn failure_keeps_the_booking_and_saves_no_message() {
        let mut h = harness(
            ":memory:",
            FakeModel {
                fail: true,
                ..Default::default()
            },
            1.0,
        );
        assert!(h.handle("hi").await.is_err());
        assert!(h.memory.spent_today().unwrap() > 0.000_1);
        assert!(h.memory.recent(10).unwrap().is_empty());
    }
}
