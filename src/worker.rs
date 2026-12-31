use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use tokio::sync::Notify;

use crate::harness::Harness;
use crate::inbox::{Inbox, State};
use crate::llm::Model;
use crate::pacer::Pacer;

const APOLOGY: &str = "Não consegui responder agora. Tente de novo daqui a pouco.";

/// Insisting while WhatsApp refuses messages is what turns a restriction into a ban.
const MAX_FAILURES: u32 = 3;

/// A person takes a while to read and type. The real delay varies up to `EXTRA_DELAY` more.
const MIN_DELAY: Duration = Duration::from_secs(10);
const EXTRA_DELAY: Duration = Duration::from_secs(5);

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
    pub pacer: Pacer,
    /// Failed sends in a row.
    pub failures: u32,
}

impl<M: Model, C: Channel> Worker<M, C> {
    /// Runs until a database error or too many failed sends. `wake` rings when a message arrives.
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
        self.pause().await?;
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
        self.pacer.record(unix_now()?)?;
        let state = match self.channel.send(&message.chat, &answer).await {
            Ok(()) => {
                self.failures = 0;
                State::Completed
            }
            Err(error) => {
                self.failures += 1;
                eprintln!("falha no envio, não vou repetir: {error:#}");
                State::Failed
            }
        };
        self.inbox.set_state(&message.id, state)?;
        if self.failures >= MAX_FAILURES {
            bail!("{MAX_FAILURES} envios falharam seguidos: parei para proteger o número");
        }
        Ok(true)
    }

    /// Waits like a person would, or longer if the send limits ask for it.
    async fn pause(&self) -> Result<()> {
        let seconds = self.pacer.wait(unix_now()?)?;
        if seconds > 60 {
            println!(
                "Limite de envios atingido: próxima resposta em {} min.",
                seconds.div_ceil(60)
            );
        }
        // The clock's fraction of a second is random enough here.
        let clock = SystemTime::now().duration_since(UNIX_EPOCH)?;
        let delay = Duration::from_secs(seconds).max(human_delay(clock.subsec_nanos()));
        tokio::time::sleep(delay).await;
        Ok(())
    }
}

/// `nanos` is a fraction of a second: 0 gives the shortest delay.
fn human_delay(nanos: u32) -> Duration {
    MIN_DELAY + EXTRA_DELAY.mul_f64(f64::from(nanos) / 1e9)
}

fn unix_now() -> Result<i64> {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH)?;
    Ok(i64::try_from(elapsed.as_secs())?)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::harness::tests::{FakeModel, harness};
    use crate::inbox::tests::{TempDb, message};
    use crate::pacer::tests::pacer;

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
            pacer: pacer(path, 100, 100),
            failures: 0,
        }
    }

    async fn drain(worker: &mut Worker<FakeModel, FakeChannel>) {
        worker.recover().unwrap();
        while worker.step().await.unwrap() {}
    }

    #[tokio::test(start_paused = true)]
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

    #[tokio::test(start_paused = true)]
    async fn takes_ten_to_fifteen_seconds_to_answer() {
        let mut w = worker(":memory:", FakeModel::default(), FakeChannel::default());
        w.inbox.add(&message("a")).unwrap();
        let start = tokio::time::Instant::now();
        assert!(w.step().await.unwrap());
        let seconds = start.elapsed().as_secs_f64();
        assert!((10.0..15.1).contains(&seconds), "{seconds}");
    }

    #[tokio::test(start_paused = true)]
    async fn resumes_what_was_pending_before_a_restart() {
        let file = TempDb::new("worker-restart");
        Inbox::open(&file.0).unwrap().add(&message("a")).unwrap();
        let mut w = worker(&file.0, FakeModel::default(), FakeChannel::default());
        drain(&mut w).await;
        assert_eq!(w.channel.sent.borrow().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn never_resends_when_the_result_is_unknown() {
        let mut w = worker(":memory:", FakeModel::default(), FakeChannel::default());
        w.inbox.add(&message("a")).unwrap();
        w.inbox.set_state("a", State::Sending).unwrap();
        drain(&mut w).await;
        assert!(w.channel.sent.borrow().is_empty());
        assert_eq!(w.inbox.state("a"), "failed");
    }

    #[tokio::test(start_paused = true)]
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

    #[tokio::test(start_paused = true)]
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

    #[tokio::test(start_paused = true)]
    async fn over_the_limit_the_message_waits_and_is_not_lost() {
        let mut w = worker(":memory:", FakeModel::default(), FakeChannel::default());
        w.pacer = pacer(":memory:", 1, 100);
        w.inbox.add(&message("a")).unwrap();
        w.inbox.add(&message("b")).unwrap();
        let minute = std::time::Duration::from_secs(60);
        assert!(tokio::time::timeout(minute, drain(&mut w)).await.is_err());
        assert_eq!(w.channel.sent.borrow().len(), 1);
        // The model was not paid for an answer that cannot go out yet.
        assert_eq!(w.harness.model.calls.borrow().len(), 1);
        assert_eq!(w.inbox.state("b"), "pending");
    }

    #[test]
    fn delay_varies() {
        assert_eq!(human_delay(0), Duration::from_secs(10));
        assert_eq!(human_delay(500_000_000), Duration::from_millis(12_500));
    }

    #[tokio::test(start_paused = true)]
    async fn a_successful_send_clears_earlier_failures() {
        let mut w = worker(":memory:", FakeModel::default(), FakeChannel::default());
        for (id, fail) in [
            ("a", true),
            ("b", true),
            ("c", false),
            ("d", true),
            ("e", true),
        ] {
            w.channel.fail = fail;
            w.inbox.add(&message(id)).unwrap();
            assert!(w.step().await.unwrap());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stops_after_three_failed_sends_in_a_row() {
        let channel = FakeChannel {
            fail: true,
            ..Default::default()
        };
        let mut w = worker(":memory:", FakeModel::default(), channel);
        w.pacer = pacer(":memory:", 100, 100);
        for id in ["a", "b", "c", "d"] {
            w.inbox.add(&message(id)).unwrap();
        }
        let mut result = Ok(true);
        while matches!(result, Ok(true)) {
            result = w.step().await;
        }
        assert!(result.is_err());
        assert_eq!(w.channel.sent.borrow().len(), 3);
        assert_eq!(w.inbox.state("d"), "pending");
    }
}
