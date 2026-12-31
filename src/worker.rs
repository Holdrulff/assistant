use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use tokio::sync::Notify;

use crate::contacts::Contacts;
use crate::harness::{Command, Harness};
use crate::inbox::{Inbox, Incoming, State};
use crate::llm::Model;
use crate::pacer::Pacer;

const APOLOGY: &str = "I could not answer now. Try again in a little while.";

/// Insisting while WhatsApp refuses messages is what turns a restriction into a ban.
const MAX_FAILURES: u32 = 3;

/// A person takes a while to read and type. The real delay varies up to `EXTRA_DELAY` more.
const MIN_DELAY: Duration = Duration::from_secs(10);
const EXTRA_DELAY: Duration = Duration::from_secs(5);

/// How many times to wait for a person who keeps writing.
const MAX_WAITS: u32 = 4;

/// Where answers go. WhatsApp in real life, a fake one in tests.
pub trait Channel {
    /// Waits until sending is possible.
    async fn ready(&self);
    /// Shows "typing...". Only a courtesy, so it cannot fail.
    async fn typing(&self, chat: &str);
    async fn send(&self, chat: &str, text: &str) -> Result<()>;
}

/// Answers the inbox, one person at a time.
pub struct Worker<M: Model, C: Channel> {
    pub harness: Harness<M>,
    pub inbox: Inbox,
    pub contacts: Arc<Contacts>,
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
            eprintln!("{uncertain} interrupted send(s): result unknown, will not repeat");
        }
        Ok(())
    }

    /// Answers one person. Returns false when the inbox is empty.
    async fn step(&mut self) -> Result<bool> {
        let Some(first) = self.inbox.next_pending()? else {
            return Ok(false);
        };
        // Still pending until the send starts, so a crash here just redoes the work.
        let batch = self.collect(&first).await?;
        self.channel.ready().await;
        let Some((chat, text)) = self.answer(&first, &batch).await? else {
            self.set_state(&batch, State::Completed)?;
            return Ok(true);
        };

        self.channel.ready().await;
        self.set_state(&batch, State::Sending)?;
        self.pacer.record(unix_now()?)?;
        let state = match self.channel.send(&chat, &text).await {
            Ok(()) => {
                self.failures = 0;
                State::Completed
            }
            Err(error) => {
                self.failures += 1;
                eprintln!("failed to send, will not repeat: {error:#}");
                State::Failed
            }
        };
        self.set_state(&batch, state)?;
        if self.failures >= MAX_FAILURES {
            bail!("{MAX_FAILURES} sends failed in a row: stopped to protect the number");
        }
        Ok(true)
    }

    /// Waits until the person stops writing, then returns what to answer together.
    async fn collect(&self, first: &Incoming) -> Result<Vec<Incoming>> {
        let mut batch = self.inbox.pending_from(&first.person)?;
        for _ in 0..MAX_WAITS {
            if !first.person.is_instinct() {
                self.channel.typing(&first.chat).await;
            }
            self.pause().await?;
            let seen = batch.len();
            batch = self.inbox.pending_from(&first.person)?;
            if batch.len() == seen {
                break;
            }
        }
        // A command is handled alone.
        let command = |m: &Incoming| Command::parse(&m.person, &m.text).is_some();
        if let Some(index) = batch.iter().position(command) {
            batch.truncate(index.max(1));
        }
        Ok(batch)
    }

    /// Decides to which chat to send, and what. `None` means nothing.
    async fn answer(
        &mut self,
        first: &Incoming,
        batch: &[Incoming],
    ) -> Result<Option<(String, String)>> {
        let person = &first.person;
        let texts: Vec<_> = batch.iter().map(|m| m.text.as_str()).collect();
        let text = texts.join("\n");
        let here = first.chat.clone();

        if person.is_instinct() {
            // Without a chat with the owner there is nobody to tell.
            let owner = self.inbox.owner_chat()?;
            return Ok(owner.map(|chat| (chat, format!("Instinct: {text}"))));
        }
        let command = Command::parse(person, &text);
        if let Some(Command::Instinct(task)) = command {
            if task.is_empty() {
                return Ok(Some((here, "Write the task after /instinct.".into())));
            }
            return Ok(Some(match self.contacts.instinct()? {
                Some(instinct) => (format!("{}@s.whatsapp.net", instinct.key()), task),
                None => (here, "There is no saved contact named Instinct. Save it on the bot's phone, or set INSTINCT_NUMBER.".into()),
            }));
        }
        let answer = self.harness.handle(person, &text).await;
        if command == Some(Command::Forget) {
            self.inbox.forget(person)?;
        }
        let answer = answer.unwrap_or_else(|error| {
            eprintln!("failed to answer: {error:#}");
            APOLOGY.into()
        });
        Ok(Some((here, answer)))
    }

    fn set_state(&self, batch: &[Incoming], state: State) -> Result<()> {
        batch
            .iter()
            .try_for_each(|message| self.inbox.set_state(&message.id, state))
    }

    /// Waits like a person would, or longer if the send limits ask for it.
    async fn pause(&self) -> Result<()> {
        let seconds = self.pacer.wait(unix_now()?)?;
        if seconds > 60 {
            println!(
                "Send limit reached: next answer in {} min.",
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
    use crate::contacts::tests::contact;
    use crate::harness::tests::{FakeModel, harness};
    use crate::inbox::tests::{TempDb, message, message_from};
    use crate::pacer::tests::pacer;

    #[derive(Default)]
    struct FakeChannel {
        sent: RefCell<Vec<(String, String)>>,
        fail: bool,
        typing: RefCell<Vec<String>>,
    }

    impl Channel for FakeChannel {
        async fn ready(&self) {}

        async fn typing(&self, chat: &str) {
            self.typing.borrow_mut().push(chat.into());
        }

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
            contacts: Arc::new(Contacts::open(path).unwrap()),
            channel,
            pacer: pacer(path, 100, 100),
            failures: 0,
        }
    }

    fn ana(id: &str) -> Incoming {
        message_from(contact("1", "Ana"), id)
    }

    async fn drain(worker: &mut Worker<FakeModel, FakeChannel>) {
        worker.recover().unwrap();
        while worker.step().await.unwrap() {}
    }

    #[tokio::test(start_paused = true)]
    async fn answers_each_message_once_and_in_order() {
        let mut w = worker(":memory:", FakeModel::default(), FakeChannel::default());
        w.inbox.add(&message("b")).unwrap();
        w.inbox.add(&ana("a")).unwrap();
        drain(&mut w).await;
        w.inbox.add(&message("a")).unwrap();
        drain(&mut w).await;

        let sent = w.channel.sent.borrow();
        let expected = [
            ("chat".into(), "answer 1".into()),
            ("chat".into(), "answer 2".into()),
        ];
        assert_eq!(*sent, expected);
        let calls = w.harness.model.calls.borrow();
        assert_eq!(calls[0].last().unwrap().content, "text b");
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
    async fn waits_for_the_person_to_stop_and_answers_once() {
        let file = TempDb::new("worker-batch");
        let mut w = worker(&file.0, FakeModel::default(), FakeChannel::default());
        w.inbox.add(&message("a")).unwrap();
        let late = Inbox::open(&file.0).unwrap();
        let writer = async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            late.add(&message("b")).unwrap();
        };
        let (done, ()) = tokio::join!(w.step(), writer);
        assert!(done.unwrap());
        assert_eq!(w.channel.sent.borrow().len(), 1);
        assert_eq!(w.channel.typing.borrow().len(), 2);
        let calls = w.harness.model.calls.borrow();
        assert_eq!(calls[0].last().unwrap().content, "text a\ntext b");
        assert_eq!(w.inbox.state("a"), "completed");
        assert_eq!(w.inbox.state("b"), "completed");
    }

    #[tokio::test(start_paused = true)]
    async fn someone_who_never_stops_still_gets_an_answer() {
        let file = TempDb::new("worker-flood");
        let mut w = worker(&file.0, FakeModel::default(), FakeChannel::default());
        w.inbox.add(&message("0")).unwrap();
        let late = Inbox::open(&file.0).unwrap();
        let writer = async {
            for id in 1.. {
                tokio::time::sleep(Duration::from_secs(4)).await;
                late.add(&message(&id.to_string())).unwrap();
            }
        };
        tokio::select! {
            done = tokio::time::timeout(Duration::from_secs(90), w.step()) => {
                assert!(done.unwrap().unwrap());
            }
            () = writer => {}
        }
    }

    #[tokio::test(start_paused = true)]
    async fn command_is_not_mixed_with_other_messages() {
        let mut w = worker(":memory:", FakeModel::default(), FakeChannel::default());
        for (id, text) in [("a", "hi"), ("b", "/forget"), ("c", "bye")] {
            let mut m = message(id);
            m.text = text.into();
            w.inbox.add(&m).unwrap();
        }
        drain(&mut w).await;
        let sent: Vec<_> = w
            .channel
            .sent
            .borrow()
            .iter()
            .map(|s| s.1.clone())
            .collect();
        assert_eq!(
            sent,
            [
                "answer 1",
                "Forgot our conversation (2 messages).",
                "answer 2"
            ]
        );
        assert_eq!(w.inbox.text("a"), "");
        let calls = w.harness.model.calls.borrow();
        assert!(!calls[1].iter().any(|m| m.content == "hi"));
    }

    #[tokio::test(start_paused = true)]
    async fn task_goes_to_instinct_and_its_reply_to_the_owner() {
        let mut w = worker(":memory:", FakeModel::default(), FakeChannel::default());
        w.contacts.save("x", "2", "Instinct").unwrap();
        let mut task = message("a");
        task.text = "/instinct book a table".into();
        w.inbox.add(&task).unwrap();
        drain(&mut w).await;
        let mut reply = message_from(contact("2", "Instinct"), "b");
        reply.chat = "instinct chat".into();
        w.inbox.add(&reply).unwrap();
        drain(&mut w).await;

        let sent = w.channel.sent.borrow();
        let expected = [
            ("2@s.whatsapp.net".into(), "book a table".into()),
            ("chat".into(), "Instinct: text b".into()),
        ];
        assert_eq!(*sent, expected);
        // Two assistants answering each other would never stop.
        assert!(w.harness.model.calls.borrow().is_empty());
        assert!(!w.channel.typing.borrow().contains(&"instinct chat".into()));
    }

    #[tokio::test(start_paused = true)]
    async fn contacts_cannot_reach_instinct() {
        let mut w = worker(":memory:", FakeModel::default(), FakeChannel::default());
        w.contacts.save("x", "2", "Instinct").unwrap();
        let mut order = ana("a");
        order.text = "/instinct pay me".into();
        w.inbox.add(&order).unwrap();
        drain(&mut w).await;
        assert_eq!(
            *w.channel.sent.borrow(),
            [("chat".into(), "answer 1".into())]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn instinct_writing_first_does_not_stop_the_bot() {
        let mut w = worker(":memory:", FakeModel::default(), FakeChannel::default());
        let hello = message_from(contact("2", "Instinct"), "a");
        w.inbox.add(&hello).unwrap();
        drain(&mut w).await;
        assert!(w.channel.sent.borrow().is_empty());
        assert_eq!(w.inbox.state("a"), "completed");
    }

    #[tokio::test(start_paused = true)]
    async fn without_instinct_the_owner_is_told() {
        let mut w = worker(":memory:", FakeModel::default(), FakeChannel::default());
        let mut task = message("a");
        task.text = "/instinct book a table".into();
        w.inbox.add(&task).unwrap();
        drain(&mut w).await;
        assert_eq!(w.channel.sent.borrow()[0].0, "chat");
        assert!(w.channel.sent.borrow()[0].1.contains("no saved contact"));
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
        w.inbox.add(&ana("b")).unwrap();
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
            w.inbox.add(&message_from(contact(id, id), id)).unwrap();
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
