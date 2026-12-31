use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use tokio::sync::Notify;

use crate::contacts::{Contacts, Person};
use crate::harness::{Command, Harness};
use crate::inbox::{Inbox, Incoming, State};
use crate::llm::Model;
use crate::pacer::Pacer;
use crate::tasks::{Task, unix_now};

const APOLOGY: &str = "I could not answer now. Try again in a little while.";

/// Insisting while WhatsApp refuses messages is what turns a restriction into a ban.
const MAX_FAILURES: u32 = 3;

/// A person takes a while to read and type. The real delay varies up to `EXTRA_DELAY` more.
const MIN_DELAY: Duration = Duration::from_secs(10);
const EXTRA_DELAY: Duration = Duration::from_secs(5);

/// How many times to wait for a person who keeps writing.
const MAX_WAITS: u32 = 4;

/// How often to look for a reminder that is due.
const MAX_NAP: Duration = Duration::from_secs(60);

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
            // Never longer: a suspended PC stops the timer, so look at the clock again.
            let _ = tokio::time::timeout(MAX_NAP, wake.notified()).await;
        }
    }

    fn recover(&self) -> Result<()> {
        let cut = self.harness.tasks.recover(unix_now()?)?;
        if cut > 0 {
            eprintln!("{cut} interrupted reminder(s): will try once more");
        }
        let uncertain = self.inbox.fail_interrupted()?;
        if uncertain > 0 {
            eprintln!("{uncertain} interrupted send(s): result unknown, will not repeat");
        }
        Ok(())
    }

    /// Sends one reminder or answers one person. Returns false when there is nothing to do.
    async fn step(&mut self) -> Result<bool> {
        if let Some(task) = self.harness.tasks.due(unix_now()?)? {
            self.remind(&task).await?;
            self.check_failures()?;
            return Ok(true);
        }
        let Some(first) = self.inbox.next_pending()? else {
            return Ok(false);
        };
        // Still pending until the send starts, so a crash here just redoes the work.
        let batch = self.collect(&first).await?;
        self.channel.ready().await;
        let sends = self.answer(&first, &batch).await?;
        if sends.is_empty() {
            self.set_state(&batch, State::Completed)?;
            return Ok(true);
        }

        self.channel.ready().await;
        self.set_state(&batch, State::Sending)?;
        let mut state = State::Completed;
        let mut lost = Vec::new();
        for (index, (chat, text)) in sends.iter().enumerate() {
            if index > 0 {
                self.pause().await?;
                self.channel.ready().await;
            }
            if !self.deliver(chat, text).await? {
                state = State::Failed;
                lost.push((chat, text));
            }
        }
        self.set_state(&batch, state)?;
        self.check_failures()?;
        if let Some(asker) = self.asker(&first)? {
            for (_, text) in lost.into_iter().filter(|(chat, _)| **chat != asker) {
                self.pause().await?;
                self.channel.ready().await;
                let notice =
                    format!("This may not have arrived, and I will not send it again: {text}");
                self.deliver(&asker, &notice).await?;
            }
        }
        self.check_failures()?;
        Ok(true)
    }

    fn check_failures(&self) -> Result<()> {
        if self.failures >= MAX_FAILURES {
            bail!("{MAX_FAILURES} sends failed in a row: stopped to protect the number");
        }
        Ok(())
    }

    /// Who should hear about a failed send. Instinct's replies are the owner's business.
    fn asker(&self, first: &Incoming) -> Result<Option<String>> {
        if first.person.is_instinct() {
            return self.inbox.owner_chat();
        }
        Ok(Some(first.chat.clone()))
    }

    async fn remind(&mut self, task: &Task) -> Result<()> {
        self.pause().await?;
        self.channel.ready().await;
        let text = self.harness.tasks.message(task, unix_now()?)?;
        self.harness.tasks.start(task)?;
        let sent = match self.inbox.owner_chat()? {
            Some(chat) => self.deliver(&chat, &text).await?,
            None => false,
        };
        if sent {
            self.harness.tasks.sent(task, unix_now()?)
        } else {
            self.harness.tasks.failed(task, unix_now()?)
        }
    }

    /// Sends once and returns whether it worked. A failure does not stop the other sends.
    async fn deliver(&mut self, chat: &str, text: &str) -> Result<bool> {
        self.pacer.record(unix_now()?)?;
        if let Err(error) = self.channel.send(chat, text).await {
            self.failures += 1;
            eprintln!("failed to send, will not repeat: {error:#}");
            return Ok(false);
        }
        self.failures = 0;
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
        let command = |m: &Incoming| self.harness.command(&m.person, &m.text).is_some();
        if let Some(index) = batch.iter().position(command) {
            batch.truncate(index.max(1));
        }
        Ok(batch)
    }

    /// Decides to which chats to send, and what. The owner's copy goes first.
    async fn answer(
        &mut self,
        first: &Incoming,
        batch: &[Incoming],
    ) -> Result<Vec<(String, String)>> {
        let person = &first.person;
        let texts: Vec<_> = batch.iter().map(|m| m.text.as_str()).collect();
        let text = texts.join("\n");
        let here = first.chat.clone();

        if person.is_instinct() {
            return self.forward_reply(&text);
        }
        let command = self.harness.command(person, &text);
        if let Some(Command::Instinct(task)) = command {
            return self.give_task(person, here, task);
        }
        let answer = self.harness.handle(person, &text).await;
        if command == Some(Command::Forget) {
            self.inbox.forget(person)?;
        }
        let answer = answer.unwrap_or_else(|error| {
            eprintln!("failed to answer: {error:#}");
            APOLOGY.into()
        });
        Ok(vec![(here, answer)])
    }

    /// Passes a task to Instinct. The owner sees what others ask for.
    fn give_task(
        &self,
        person: &Person,
        here: String,
        task: String,
    ) -> Result<Vec<(String, String)>> {
        if task.is_empty() {
            return Ok(vec![(here, "Write the task after /instinct.".into())]);
        }
        let Some(instinct) = self.contacts.instinct()? else {
            let text = "There is no saved contact named Instinct. Save it on the bot's phone, or set INSTINCT_NUMBER.";
            return Ok(vec![(here, text.into())]);
        };
        let mut sends = Vec::new();
        if *person != Person::Owner {
            let Some(owner) = self.inbox.owner_chat()? else {
                let text = "My owner has to write to me once before I can do that.";
                return Ok(vec![(here, text.into())]);
            };
            sends.push((owner, format!("{} asked Instinct: {task}", person.name())));
        }
        self.inbox.save_task(person, &here)?;
        sends.push((format!("{}@s.whatsapp.net", instinct.key()), task));
        Ok(sends)
    }

    /// Everything goes to the owner, and also to a trusted person who has just asked.
    fn forward_reply(&self, text: &str) -> Result<Vec<(String, String)>> {
        // Without a chat with the owner there is nobody to tell.
        let Some(owner) = self.inbox.owner_chat()? else {
            return Ok(Vec::new());
        };
        let reply = format!("Instinct: {text}");
        let asked = self.inbox.recent_task()?;
        Ok(
            match asked.filter(|(person, _)| self.harness.trusts(person)) {
                Some((person, chat)) => {
                    let copy = format!("Instinct (also sent to {}): {text}", person.name());
                    vec![(owner, copy), (chat, reply)]
                }
                None => vec![(owner, reply)],
            },
        )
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

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::contacts::tests::contact;
    use crate::harness::tests::{FakeModel, TRUSTED, harness};
    use crate::inbox::tests::{TempDb, message, message_from};
    use crate::pacer::tests::pacer;
    use crate::tasks::Tasks;

    #[derive(Default)]
    struct FakeChannel {
        sent: Rc<RefCell<Vec<(String, String)>>>,
        fail: bool,
        /// One chat that cannot be reached.
        broken_chat: &'static str,
        typing: RefCell<Vec<String>>,
    }

    impl Channel for FakeChannel {
        async fn ready(&self) {}

        async fn typing(&self, chat: &str) {
            self.typing.borrow_mut().push(chat.into());
        }

        async fn send(&self, chat: &str, text: &str) -> Result<()> {
            self.sent.borrow_mut().push((chat.into(), text.into()));
            if self.fail || chat == self.broken_chat {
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
            [("chat".into(), "Only my owner can use that command.".into())]
        );
        assert!(w.harness.model.calls.borrow().is_empty());
    }

    /// A reminder that is due since `minutes` ago.
    fn overdue(w: &Worker<FakeModel, FakeChannel>, repeat: &str, minutes: i64) {
        let at = unix_now().unwrap() - minutes * 60;
        let when = w.harness.tasks.local(at).unwrap();
        w.harness.tasks.add(&when, "call mom", repeat, at).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn reminder_goes_out_alone_and_once() {
        let mut w = ready_worker(FakeChannel::default()).await;
        overdue(&w, "none", 0);
        drain(&mut w).await;
        assert_eq!(sent(&w), pairs(&[("owner", "⏰ call mom")]));
        drain(&mut w).await;
        assert!(sent(&w).is_empty());
        assert!(w.harness.model.calls.borrow().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn reminder_wakes_the_bot_without_a_message() {
        let w = ready_worker(FakeChannel::default()).await;
        overdue(&w, "none", 0);
        let channel = w.channel.sent.clone();
        let _ = tokio::time::timeout(Duration::from_secs(60), w.run(Arc::default())).await;
        assert_eq!(channel.borrow().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn sleeping_bot_looks_at_the_clock_every_minute() {
        let file = TempDb::new("clock");
        let mut w = ready_worker(FakeChannel::default()).await;
        w.harness.tasks = Tasks::open(&file.0, "-03:00").unwrap();
        let tasks = Tasks::open(&file.0, "-03:00").unwrap();
        let sent = w.channel.sent.clone();
        let add_later = async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let now = unix_now().unwrap();
            let when = tasks.local(now).unwrap();
            tasks.add(&when, "late riser", "none", now).unwrap();
            tokio::time::sleep(Duration::from_secs(90)).await;
        };
        tokio::select! {
            _ = w.run(Arc::default()) => panic!("stopped"),
            () = add_later => {}
        }
        assert_eq!(sent.borrow().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn reminder_waits_for_the_send_limit() {
        let mut w = ready_worker(FakeChannel::default()).await;
        w.pacer = pacer(":memory:", 1, 100);
        w.pacer.record(unix_now().unwrap()).unwrap();
        overdue(&w, "none", 0);
        let start = tokio::time::Instant::now();
        drain(&mut w).await;
        assert!(start.elapsed() > Duration::from_secs(3_000));
        assert_eq!(sent(&w).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn failed_reminder_is_tried_again_later_and_not_at_once() {
        let mut w = ready_worker(FakeChannel {
            broken_chat: "owner",
            ..Default::default()
        })
        .await;
        w.failures = 0;
        overdue(&w, "none", 0);
        drain(&mut w).await;
        assert_eq!(sent(&w).len(), 1);
        let later = unix_now().unwrap() + 400;
        let waiting = w.harness.tasks.due(later).unwrap().unwrap();
        assert!(waiting.uncertain);
    }

    #[tokio::test(start_paused = true)]
    async fn whoever_asked_hears_that_instinct_may_not_have_got_it() {
        for (who, chat) in [(Person::Owner, "owner"), (bia(), "bia")] {
            let mut w = ready_worker(FakeChannel {
                broken_chat: "2@s.whatsapp.net",
                ..Default::default()
            })
            .await;
            says(&mut w, who, chat, "/instinct pay the bill").await;
            let sent = sent(&w);
            let tried = sent.iter().filter(|(to, _)| to == "2@s.whatsapp.net");
            assert_eq!(tried.count(), 1);
            let (to, text) = sent.last().unwrap();
            assert_eq!(to, chat);
            assert!(text.contains("may not") && text.contains("pay the bill"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn failure_with_the_person_who_asked_has_nobody_else_to_tell() {
        let mut w = ready_worker(FakeChannel {
            broken_chat: "bia",
            ..Default::default()
        })
        .await;
        says(&mut w, bia(), "bia", "hi").await;
        assert_eq!(sent(&w).len(), 1);
    }

    /// Someone sends `text` from a chat of their own, and the bot handles it.
    async fn says(w: &mut Worker<FakeModel, FakeChannel>, who: Person, chat: &str, text: &str) {
        let mut m = message_from(who, &format!("{chat} {text}"));
        (m.chat, m.text) = (chat.into(), text.into());
        w.inbox.add(&m).unwrap();
        drain(w).await;
    }

    /// A worker that knows Instinct and has heard from the owner.
    async fn ready_worker(channel: FakeChannel) -> Worker<FakeModel, FakeChannel> {
        let mut w = worker(":memory:", FakeModel::default(), channel);
        w.contacts.save("x", "2", "Instinct").unwrap();
        says(&mut w, Person::Owner, "owner", "/cost").await;
        w.channel.sent.borrow_mut().clear();
        w
    }

    fn sent(w: &Worker<FakeModel, FakeChannel>) -> Vec<(String, String)> {
        w.channel.sent.borrow_mut().drain(..).collect()
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        let own = |(chat, text): &(&str, &str)| (chat.to_string(), text.to_string());
        expected.iter().map(own).collect()
    }

    fn bia() -> Person {
        contact(TRUSTED, "Bia")
    }

    fn instinct() -> Person {
        contact("2", "Instinct")
    }

    #[tokio::test(start_paused = true)]
    async fn trusted_task_and_reply_are_copied_to_the_owner() {
        let mut w = ready_worker(FakeChannel::default()).await;
        says(&mut w, bia(), "bia", "/instinct book a table").await;
        let expected = [
            ("owner", "Bia asked Instinct: book a table"),
            ("2@s.whatsapp.net", "book a table"),
        ];
        assert_eq!(sent(&w), pairs(&expected));
        says(&mut w, instinct(), "instinct", "done").await;
        let expected = [
            ("owner", "Instinct (also sent to Bia): done"),
            ("bia", "Instinct: done"),
        ];
        assert_eq!(sent(&w), pairs(&expected));
        assert!(w.harness.model.calls.borrow().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn late_reply_goes_only_to_the_owner() {
        let mut w = ready_worker(FakeChannel::default()).await;
        says(&mut w, bia(), "bia", "/instinct hi").await;
        w.inbox.age_task(31);
        sent(&w);
        says(&mut w, instinct(), "instinct", "your reminder").await;
        assert_eq!(sent(&w), pairs(&[("owner", "Instinct: your reminder")]));
    }

    #[tokio::test(start_paused = true)]
    async fn owner_task_takes_over() {
        let mut w = ready_worker(FakeChannel::default()).await;
        says(&mut w, bia(), "bia", "/instinct hi").await;
        says(&mut w, Person::Owner, "owner", "/instinct mine").await;
        sent(&w);
        says(&mut w, instinct(), "instinct", "secret").await;
        assert_eq!(sent(&w), pairs(&[("owner", "Instinct: secret")]));
    }

    #[tokio::test(start_paused = true)]
    async fn person_no_longer_trusted_gets_no_reply() {
        let mut w = ready_worker(FakeChannel::default()).await;
        says(&mut w, bia(), "bia", "/instinct hi").await;
        w.harness.trusted.clear();
        sent(&w);
        says(&mut w, instinct(), "instinct", "done").await;
        assert_eq!(sent(&w), pairs(&[("owner", "Instinct: done")]));
    }

    #[tokio::test(start_paused = true)]
    async fn owner_copy_survives_a_broken_chat() {
        let mut w = ready_worker(FakeChannel {
            broken_chat: "bia",
            ..Default::default()
        })
        .await;
        says(&mut w, bia(), "bia", "/instinct hi").await;
        sent(&w);
        says(&mut w, instinct(), "instinct", "done").await;
        assert_eq!(sent(&w)[0].0, "owner");
        assert_eq!(w.inbox.state("instinct done"), "failed");
    }

    #[tokio::test(start_paused = true)]
    async fn no_task_goes_out_behind_the_owners_back() {
        let mut w = worker(":memory:", FakeModel::default(), FakeChannel::default());
        w.contacts.save("x", "2", "Instinct").unwrap();
        says(&mut w, bia(), "bia", "/instinct pay").await;
        let sent = sent(&w);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "bia");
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
