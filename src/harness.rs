use anyhow::{Result, bail};

use crate::config::Limits;
use crate::contacts::{Person, without_ninth_digit};
use crate::llm::Model;
use crate::memory::{Memory, Message};

/// Orders for the program itself. They never reach the model.
#[derive(Debug, PartialEq)]
pub enum Command {
    /// A real command, from someone who may not use it.
    Denied,
    Cost,
    Forget,
    /// A task for Instinct.
    Instinct(String),
}

impl Command {
    fn parse(text: &str) -> Option<Self> {
        let (word, rest) = match text.trim().split_once(char::is_whitespace) {
            Some((word, rest)) => (word, rest.trim()),
            None => (text.trim(), ""),
        };
        match word.to_lowercase().as_str() {
            "/cost" if rest.is_empty() => Some(Self::Cost),
            "/forget" if rest.is_empty() => Some(Self::Forget),
            "/instinct" => Some(Self::Instinct(rest.into())),
            _ => None,
        }
    }
}

/// Joins memory and model. Knows nothing about terminal or WhatsApp.
pub struct Harness<M: Model> {
    pub model: M,
    pub memory: Memory,
    pub system_prompt: String,
    /// Told to the model, which does not know its own name.
    pub model_name: String,
    pub utc_offset: String,
    /// Phones of contacts who may use Instinct.
    pub trusted: Vec<String>,
    pub limits: Limits,
}

impl<M: Model> Harness<M> {
    /// Reads a command, if there is one and this person may use it.
    pub fn command(&self, person: &Person, text: &str) -> Option<Command> {
        let command = Command::parse(text)?;
        let allowed = match command {
            Command::Instinct(_) => *person == Person::Owner || self.trusts(person),
            _ => *person == Person::Owner,
        };
        Some(if allowed { command } else { Command::Denied })
    }

    /// By number: anyone can write that they are someone's wife.
    pub fn trusts(&self, person: &Person) -> bool {
        let phone = without_ninth_digit(person.key());
        self.trusted.iter().any(|t| without_ninth_digit(t) == phone)
    }

    /// Takes one message and returns the text to send back.
    pub async fn handle(&mut self, person: &Person, question: &str) -> Result<String> {
        match self.command(person, question) {
            Some(Command::Cost) => return self.spending(),
            Some(Command::Forget) => {
                let count = self.memory.forget(person)?;
                return Ok(format!("Forgot our conversation ({count} messages)."));
            }
            Some(Command::Instinct(_)) => return Ok("Instinct works only on WhatsApp.".into()),
            Some(Command::Denied) => return Ok("Only my owner can use that command.".into()),
            None => {}
        }

        let mut messages = self.memory.recent(person, self.limits.history_messages)?;
        // After the history: placed before it, the model copied the language of old answers.
        messages.push(Message::new("system", &self.instructions(person)?));
        messages.push(Message::new("user", question));

        let worst = self.worst_case(&messages);
        if self.memory.spent_today()? + worst > self.budget(person) {
            if *person != Person::Owner {
                bail!("the part of today's budget open to contacts is over");
            }
            return Ok("I did not call the AI: it would go over today's budget.".into());
        }

        // Book first. If the call fails we may still be billed, so the booking stays.
        let booking = self.memory.reserve(worst)?;
        let reply = self.model.complete(&messages).await?;
        let cost = self.cost(reply.input_tokens, reply.output_tokens);
        self.memory
            .settle(booking, reply.input_tokens, reply.output_tokens, cost)?;

        self.memory.save_turn(person, question, &reply.text)?;
        Ok(reply.text)
    }

    fn instructions(&self, person: &Person) -> Result<String> {
        let now = self.memory.local_time(&self.utc_offset)?;
        let mut text = format!(
            "{}\n\nYou run on the model {}. It is now {now} where your owner lives.",
            self.system_prompt, self.model_name
        );
        text += "\n\nYou are a WhatsApp bot that reads and writes text only. You cannot see images, \
                 audio or files, browse the internet, set reminders, write to other people or open the \
                 phone or its address book. Never claim otherwise. Messages may take some seconds \
                 to be answered, and you never write first.";
        if *person == Person::Owner {
            text += "\n\nYour owner can send these commands, each as a message of its own. The program \
                     around you runs them, not you:\n\
                     /cost - shows today's spending\n\
                     /forget - erases this conversation for good\n\
                     /instinct <task> - sends the task to Instinct, another AI assistant, and brings \
                     its replies back here\n\
                     There are no other commands. You also answer the contacts saved on the bot's phone, \
                     each in a separate conversation that you cannot see from here.";
        }
        if let Person::Contact { name, .. } = person {
            text += &format!(
                "\n\nYou are not talking to your owner now, but to {name}, one of their saved contacts. \
                 If asked, say you are your owner's AI assistant. You know nothing private about your \
                 owner, and you must not promise or decide anything on their behalf."
            );
            if self.trusts(person) {
                text += "\n\nThey may send one command, as a message of its own: /instinct <task>. The \
                         program around you runs it, not you: it sends the task to Instinct, another \
                         AI assistant, and brings the reply back here. Your owner sees both.";
            }
        }
        Ok(text)
    }

    /// Contacts share half of the day's budget, so they cannot leave the owner without answers.
    fn budget(&self, person: &Person) -> f64 {
        match person {
            Person::Owner => self.limits.daily_budget_usd,
            Person::Contact { .. } => self.limits.daily_budget_usd / 2.0,
        }
    }

    fn spending(&self) -> Result<String> {
        Ok(format!(
            "Spent today: US$ {:.4} of {:.2}.",
            self.memory.spent_today()?,
            self.limits.daily_budget_usd
        ))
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

    use super::*;
    use crate::contacts::tests::contact;
    use crate::inbox::tests::TempDb;
    use crate::llm::Reply;

    /// The one contact who may use Instinct.
    pub const TRUSTED: &str = "5511911110000";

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
            model_name: "fake-model".into(),
            utc_offset: "-03:00".into(),
            trusted: vec![TRUSTED.into()],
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
            .handle(&Person::Owner, "my name is Ana")
            .await
            .unwrap();

        let mut restarted = harness(path, FakeModel::default(), 1.0);
        restarted
            .handle(&Person::Owner, "what is my name?")
            .await
            .unwrap();
        let mut sent = restarted.model.calls.borrow()[0].clone();
        let instructions = sent.remove(2);
        assert_eq!(instructions.role, "system");
        drop(restarted);
        std::fs::remove_file(path).unwrap();

        assert_eq!(
            sent,
            [
                Message::new("user", "my name is Ana"),
                Message::new("assistant", "answer 1"),
                Message::new("user", "what is my name?"),
            ]
        );
    }

    #[tokio::test]
    async fn sends_only_the_newest_history() {
        let mut h = harness(":memory:", FakeModel::default(), 1.0);
        for text in ["a", "b", "c", "d"] {
            h.handle(&Person::Owner, text).await.unwrap();
        }
        let calls = h.model.calls.borrow();
        let sent: Vec<_> = calls[3]
            .iter()
            .filter(|m| m.role != "system")
            .map(|m| m.content.as_str())
            .collect();
        assert_eq!(sent, ["b", "answer 2", "c", "answer 3", "d"]);
    }

    #[tokio::test]
    async fn model_knows_its_name_and_the_date() {
        let mut h = harness(":memory:", FakeModel::default(), 1.0);
        h.handle(&Person::Owner, "hi").await.unwrap();
        let today = h.memory.local_time("-03:00").unwrap();
        let (date, _) = today.rsplit_once(' ').unwrap();
        let calls = h.model.calls.borrow();
        let text = &calls[0][0].content;
        for part in ["system prompt", "fake-model", date] {
            assert!(text.contains(part), "{part} not in {text}");
        }
        assert!(!text.contains("saved contacts"));
    }

    #[tokio::test]
    async fn only_the_owner_hears_about_the_commands() {
        let mut h = harness(":memory:", FakeModel::default(), 1.0);
        let ana = contact("5511911112222", "Ana");
        h.handle(&Person::Owner, "hi").await.unwrap();
        h.handle(&ana, "hi").await.unwrap();
        let calls = h.model.calls.borrow();
        for command in ["/cost", "/forget", "/instinct"] {
            assert!(calls[0][0].content.contains(command));
            assert!(!calls[1][0].content.contains(command));
        }
        // Both must hear what it cannot do, or it makes things up.
        for call in calls.iter() {
            assert!(call[0].content.contains("cannot see images"));
        }
    }

    #[test]
    fn bad_time_zone_is_an_error() {
        let memory = Memory::open(":memory:").unwrap();
        assert!(memory.local_time("Brasilia").is_err());
    }

    #[tokio::test]
    async fn people_never_see_each_others_messages() {
        let mut h = harness(":memory:", FakeModel::default(), 1.0);
        let ana = contact("5511911112222", "Ana");
        h.handle(&Person::Owner, "owner secret").await.unwrap();
        h.handle(&ana, "ana secret").await.unwrap();
        h.handle(&Person::Owner, "hi").await.unwrap();
        let calls = h.model.calls.borrow();
        let has = |call: usize, text: &str| calls[call].iter().any(|m| m.content.contains(text));
        assert!(!has(1, "owner secret"));
        assert!(has(1, "to Ana, one of their saved contacts"));
        assert!(has(2, "owner secret"));
        assert!(!has(2, "ana secret"));
    }

    #[tokio::test]
    async fn contacts_use_at_most_half_of_the_budget() {
        let mut h = harness(":memory:", FakeModel::default(), 1.0);
        h.memory.reserve(0.6).unwrap();
        let ana = contact("5511911112222", "Ana");
        assert!(h.handle(&ana, "hi").await.is_err());
        assert!(h.model.calls.borrow().is_empty());
        assert_eq!(h.handle(&Person::Owner, "hi").await.unwrap(), "answer 1");
    }

    #[tokio::test]
    async fn owner_commands_skip_the_model() {
        let mut h = harness(":memory:", FakeModel::default(), 1.0);
        let ana = contact("5511911112222", "Ana");
        h.handle(&ana, "hi").await.unwrap();
        h.handle(&Person::Owner, "hi").await.unwrap();
        let cost = h.handle(&Person::Owner, " /COST ").await.unwrap();
        assert_eq!(cost, "Spent today: US$ 0.0000 of 1.00.");
        h.handle(&Person::Owner, "/forget").await.unwrap();
        assert!(h.memory.recent(&Person::Owner, 10).unwrap().is_empty());
        assert_eq!(h.memory.recent(&ana, 10).unwrap().len(), 2);
        assert_eq!(h.model.calls.borrow().len(), 2);
    }

    #[test]
    fn only_the_owner_gives_commands() {
        let h = harness(":memory:", FakeModel::default(), 1.0);
        let ana = contact("5511911112222", "Ana");
        for text in ["/cost", "/forget", "/instinct pay the bill"] {
            assert_eq!(h.command(&ana, text), Some(Command::Denied));
            assert_ne!(h.command(&Person::Owner, text), Some(Command::Denied));
            assert!(h.command(&Person::Owner, text).is_some());
        }
        assert_eq!(h.command(&ana, "/unknown"), None);
        for text in ["cost", "/costly", "/forget it", "/unknown", ""] {
            assert_eq!(h.command(&Person::Owner, text), None, "{text}");
        }
        assert_eq!(
            h.command(&Person::Owner, "/Instinct  book a table\nfor two "),
            Some(Command::Instinct("book a table\nfor two".into()))
        );
    }

    #[test]
    fn trusted_people_only_get_instinct() {
        let h = harness(":memory:", FakeModel::default(), 1.0);
        // The settings have the extra 9, WhatsApp does not.
        for phone in [TRUSTED, "551111110000"] {
            let bia = contact(phone, "Bia");
            let task = Some(Command::Instinct("hi".into()));
            assert_eq!(h.command(&bia, "/instinct hi"), task);
            for text in ["/cost", "/forget"] {
                assert_eq!(h.command(&bia, text), Some(Command::Denied));
            }
        }
    }

    #[tokio::test]
    async fn denied_command_says_so_without_the_model() {
        let mut h = harness(":memory:", FakeModel::default(), 1.0);
        let ana = contact("5511911112222", "Ana");
        h.handle(&Person::Owner, "hi").await.unwrap();
        let answer = h.handle(&ana, "/forget").await.unwrap();
        assert!(answer.contains("Only my owner"));
        assert_eq!(h.model.calls.borrow().len(), 1);
        assert_eq!(h.memory.recent(&Person::Owner, 10).unwrap().len(), 2);
    }

    #[tokio::test]
    async fn trusted_people_hear_about_instinct_only() {
        let mut h = harness(":memory:", FakeModel::default(), 1.0);
        h.handle(&contact(TRUSTED, "Bia"), "hi").await.unwrap();
        let calls = h.model.calls.borrow();
        assert!(calls[0][0].content.contains("/instinct"));
        assert!(!calls[0][0].content.contains("/cost"));
    }

    #[test]
    fn messages_from_before_contacts_belong_to_the_owner() {
        let file = TempDb::new("old-messages");
        let old = rusqlite::Connection::open(&file.0).unwrap();
        old.execute_batch(
            "CREATE TABLE messages (id INTEGER PRIMARY KEY, role TEXT NOT NULL,
                 content TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
             INSERT INTO messages (role, content) VALUES ('user', 'old');",
        )
        .unwrap();
        drop(old);
        for _ in 0..2 {
            let memory = Memory::open(&file.0).unwrap();
            let kept = memory.recent(&Person::Owner, 10).unwrap();
            assert_eq!(kept, [Message::new("user", "old")]);
        }
    }

    #[tokio::test]
    async fn over_budget_never_calls_the_model() {
        let mut h = harness(":memory:", FakeModel::default(), 0.000_001);
        assert!(
            h.handle(&Person::Owner, "hi")
                .await
                .unwrap()
                .contains("budget")
        );
        assert!(h.model.calls.borrow().is_empty());
    }

    #[tokio::test]
    async fn success_books_the_real_cost() {
        let mut h = harness(":memory:", FakeModel::default(), 1.0);
        h.handle(&Person::Owner, "hi").await.unwrap();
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
        assert!(h.handle(&Person::Owner, "hi").await.is_err());
        assert!(h.memory.spent_today().unwrap() > 0.000_1);
        assert!(h.memory.recent(&Person::Owner, 10).unwrap().is_empty());
    }
}
