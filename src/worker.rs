use std::sync::Arc;

use anyhow::Result;
use tokio::sync::Notify;

use crate::harness::Harness;
use crate::inbox::{Inbox, State};
use crate::llm::Model;

const APOLOGY: &str = "Não consegui responder agora. Tente de novo daqui a pouco.";

/// Where answers go. WhatsApp in real life, a fake one in tests.
pub trait Channel {
    /// Waits until sending is possible.
    async fn ready(&self);
    async fn send(&self, chat: &str, text: &str) -> Result<()>;
}

/// Answers the inbox, one message at a time.
pub struct Worker<M: Model, C: Channel> {
    pub harness: Harness<M>,
    pub inbox: Inbox,
    pub channel: C,
}

impl<M: Model, C: Channel> Worker<M, C> {
    /// Runs until a database error. `wake` rings when a message arrives.
    pub async fn run(mut self, wake: Arc<Notify>) -> Result<()> {
        self.recover()?;
        loop {
            while self.step().await? {}
            wake.notified().await;
        }
    }

    fn recover(&self) -> Result<()> {
        let uncertain = self.inbox.fail_interrupted()?;
        if uncertain > 0 {
            eprintln!("{uncertain} envio(s) interrompido(s): resultado incerto, não vou repetir");
        }
        Ok(())
    }

    /// Handles one message. Returns false when the inbox is empty.
    async fn step(&mut self) -> Result<bool> {
        let Some(message) = self.inbox.next_pending()? else {
            return Ok(false);
        };
        // Still pending until the send starts, so a crash here just redoes the work.
        self.channel.ready().await;
        let answer = self
            .harness
            .handle(&message.text)
            .await
            .unwrap_or_else(|error| {
                eprintln!("falha ao responder: {error:#}");
                APOLOGY.into()
            });

        self.channel.ready().await;
        self.inbox.set_state(&message.id, State::Sending)?;
        let state = match self.channel.send(&message.chat, &answer).await {
            Ok(()) => State::Completed,
            Err(error) => {
                eprintln!("falha no envio, não vou repetir: {error:#}");
                State::Failed
            }
        };
        self.inbox.set_state(&message.id, state)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use anyhow::bail;

    use super::*;
    use crate::harness::tests::{FakeModel, harness};
    use crate::inbox::tests::{TempDb, message};

    #[derive(Default)]
    struct FakeChannel {
        sent: RefCell<Vec<(String, String)>>,
        fail: bool,
    }

    impl Channel for FakeChannel {
        async fn ready(&self) {}

        async fn send(&self, chat: &str, text: &str) -> Result<()> {
            self.sent.borrow_mut().push((chat.into(), text.into()));
            if self.fail {
                bail!("fake send failure");
            }
            Ok(())
        }
    }

    fn worker(
        path: &str,
        model: FakeModel,
        channel: FakeChannel,
    ) -> Worker<FakeModel, FakeChannel> {
        Worker {
            harness: harness(path, model, 1.0),
            inbox: Inbox::open(path).unwrap(),
            channel,
        }
    }

    async fn drain(worker: &mut Worker<FakeModel, FakeChannel>) {
        worker.recover().unwrap();
        while worker.step().await.unwrap() {}
    }

    #[tokio::test]
    async fn answers_each_message_once_and_in_order() {
        let mut w = worker(":memory:", FakeModel::default(), FakeChannel::default());
        w.inbox.add(&message("b")).unwrap();
        w.inbox.add(&message("a")).unwrap();
        drain(&mut w).await;
        w.inbox.add(&message("a")).unwrap();
        drain(&mut w).await;

        let sent = w.channel.sent.borrow();
        let expected = [
            ("dono".into(), "resposta 1".into()),
            ("dono".into(), "resposta 2".into()),
        ];
        assert_eq!(*sent, expected);
        let calls = w.harness.model.calls.borrow();
        assert_eq!(calls[0].last().unwrap().content, "texto b");
        assert_eq!(w.inbox.state("a"), "completed");
    }

    #[tokio::test]
    async fn resumes_what_was_pending_before_a_restart() {
        let file = TempDb::new("worker-restart");
        Inbox::open(&file.0).unwrap().add(&message("a")).unwrap();
        let mut w = worker(&file.0, FakeModel::default(), FakeChannel::default());
        drain(&mut w).await;
        assert_eq!(w.channel.sent.borrow().len(), 1);
    }

    #[tokio::test]
    async fn never_resends_when_the_result_is_unknown() {
        let mut w = worker(":memory:", FakeModel::default(), FakeChannel::default());
        w.inbox.add(&message("a")).unwrap();
        w.inbox.set_state("a", State::Sending).unwrap();
        drain(&mut w).await;
        assert!(w.channel.sent.borrow().is_empty());
        assert_eq!(w.inbox.state("a"), "failed");
    }

    #[tokio::test]
    async fn failed_send_is_recorded_and_not_repeated() {
        let channel = FakeChannel {
            fail: true,
            ..Default::default()
        };
        let mut w = worker(":memory:", FakeModel::default(), channel);
        w.inbox.add(&message("a")).unwrap();
        drain(&mut w).await;
        drain(&mut w).await;
        assert_eq!(w.channel.sent.borrow().len(), 1);
        assert_eq!(w.inbox.state("a"), "failed");
    }

    #[tokio::test]
    async fn model_failure_tells_the_user_without_details() {
        let model = FakeModel {
            fail: true,
            ..Default::default()
        };
        let mut w = worker(":memory:", model, FakeChannel::default());
        w.inbox.add(&message("a")).unwrap();
        drain(&mut w).await;
        let sent = w.channel.sent.borrow();
        assert_eq!(sent.len(), 1);
        assert!(!sent[0].1.contains("fake failure"));
        assert_eq!(w.inbox.state("a"), "completed");
    }
}
