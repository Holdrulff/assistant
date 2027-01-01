//! Chooses the model for each kind of work, and goes on with another when one does not answer.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::time::Instant;

use crate::llm::{Failure, Model, Reply, Request};
use crate::memory::{Memory, Message};
use crate::models::{DEEPSEEK, Host, INKLING, QWEN, SUPER, Spec};

/// Stands for the name of the model that is really answering.
pub const MODEL_NAME: &str = "{the model that answers}";

/// How long to wait when another model can take over, and when none can.
const WAIT: Duration = Duration::from_secs(25);
const LAST_WAIT: Duration = Duration::from_secs(60);
/// A script takes longer to write than an answer.
const MAKE_WAIT: Duration = Duration::from_secs(120);

/// How long a model that failed is left alone.
const REST: Duration = Duration::from_secs(5 * 60);

/// Tries with one host for each call. With two hosts, no call makes more than three.
const MAX_PER_HOST: usize = 2;

/// The settings that the commands change.
const MODEL: &str = "model";
const EFFORT: &str = "effort";

/// What a model is called for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Work {
    /// The owner's own conversation.
    Conversation,
    /// A contact's. They did not accept the free models, which learn from what they get.
    Contact,
    /// Files for anybody. What they sent may be in it, so it is as private as a contact.
    Make,
    /// The browser's operator.
    Browser,
    /// The same, with one of the owner's accounts involved.
    Account,
}

impl Work {
    /// The order comes from measurements: see specs/batch-9-models.md.
    fn order(self, chosen: &'static str) -> Vec<&'static str> {
        match self {
            Self::Conversation => vec![chosen, SUPER, INKLING, QWEN, DEEPSEEK],
            Self::Browser => vec![SUPER, DEEPSEEK],
            Self::Contact | Self::Make | Self::Account => vec![DEEPSEEK],
        }
    }

    fn may_use(self, model: &Spec) -> bool {
        model.host == Host::DeepSeek || matches!(self, Self::Conversation | Self::Browser)
    }
}

#[derive(Clone, Copy)]
enum Rest {
    No,
    Until(Instant),
    /// Waiting does not fix a key, a balance or a removed model.
    UntilChosen,
}

/// A model that failed and has not answered since.
struct Outage {
    why: Failure,
    rest: Rest,
    /// The owner knows.
    told: bool,
}

/// Nobody answered. Lists each model with its reason.
#[derive(Debug)]
pub struct NoAnswer(String);

impl fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no model is answering now: {}", self.0)
    }
}

impl std::error::Error for NoAnswer {}

/// Shared by the conversation and the browser's operator: what one finds down, the other skips.
pub struct Router {
    models: Vec<Spec>,
    max_output_tokens: u32,
    down: RefCell<HashMap<&'static str, Outage>>,
    notices: RefCell<Vec<String>>,
}

impl Router {
    pub fn new(models: Vec<Spec>, max_output_tokens: u32) -> Self {
        Self {
            models,
            max_output_tokens,
            down: RefCell::default(),
            notices: RefCell::default(),
        }
    }

    /// Gets an answer, from the first model that gives one inside the budget, and what it cost.
    /// None means that there is no money for it. Only the call is repeated, never a tool.
    pub async fn ask(
        &self,
        model: &impl Model,
        memory: &Memory,
        work: Work,
        budget: f64,
        request: &Request<'_>,
    ) -> Result<Option<(Reply, f64)>> {
        let all = self.order(memory, work)?;
        let order = self.awake(all.clone());
        for (index, spec) in order.iter().enumerate() {
            let longest = request.max_tokens.unwrap_or(self.max_output_tokens);
            let worst = spec.worst_case(request.messages, request.tools, longest)?;
            // A free model still answers after the money is over.
            if worst > 0.0 && memory.spent_today()? + worst > budget {
                return Ok(None);
            }
            // Book first. If the call fails we may still be billed, so the booking stays.
            let booking = memory.reserve(worst)?;
            let wanted = match work {
                Work::Conversation => memory.setting(EFFORT)?,
                _ => None,
            };
            let request = Request {
                messages: &named(request.messages, &spec.id),
                ..*request
            };
            let wait = match index + 1 < order.len() {
                _ if work == Work::Make => MAKE_WAIT,
                true => WAIT,
                false => LAST_WAIT,
            };
            let effort = spec.effort(wanted.as_deref());
            match model.complete(spec, effort, &request, wait).await {
                Ok(reply) => {
                    let cost = spec.cost(reply.input_tokens, reply.output_tokens);
                    memory.settle(booking, reply.input_tokens, reply.output_tokens, cost)?;
                    let better = all.iter().position(|other| other.name == spec.name);
                    self.answered(memory, spec, &all[..better.unwrap_or(0)])?;
                    return Ok(Some((reply, cost)));
                }
                Err(why) => self.failed(spec.name, why),
            }
        }
        if work == Work::Contact {
            self.tell(&order, "Until it does, your contacts get no answer.");
        }
        let reasons: Vec<_> = all
            .iter()
            .filter_map(|model| Some(format!("{} ({})", model.name, self.why(model.name)?)))
            .collect();
        Err(NoAnswer(reasons.join(", ")).into())
    }

    /// Without the ones that rest. When all do, the first is tried anyway: a contact has no other.
    fn awake<'a>(&self, mut order: Vec<&'a Spec>) -> Vec<&'a Spec> {
        let down = self.down.borrow();
        let rests = |model: &&Spec| match down.get(model.name).map(|outage| outage.rest) {
            None | Some(Rest::No) => false,
            Some(Rest::Until(end)) => Instant::now() < end,
            Some(Rest::UntilChosen) => true,
        };
        if order.iter().all(rests) {
            order.truncate(1);
            return order;
        }
        let mut awake: Vec<&Spec> = Vec::new();
        for model in order.into_iter().filter(|model| !rests(model)) {
            let same_host = awake.iter().filter(|other| other.host == model.host);
            if same_host.count() < MAX_PER_HOST {
                awake.push(model);
            }
        }
        awake
    }

    fn failed(&self, name: &'static str, why: Failure) {
        eprintln!("{name} is not answering ({why})");
        let mut down = self.down.borrow_mut();
        let before = down.get(name);
        let for_a_while = Rest::Until(Instant::now() + REST);
        let rest = match why {
            Failure::Status(401..=404 | 410) => Rest::UntilChosen,
            Failure::Status(429 | 500..) | Failure::Timeout(_) | Failure::NoConnection => {
                for_a_while
            }
            // The second in a row.
            Failure::BadAnswer if before.is_some_and(|last| last.why == why) => for_a_while,
            // This request was wrong for it. Others may be fine.
            Failure::Status(_) | Failure::BadAnswer => Rest::No,
        };
        let told = before.is_some_and(|last| last.told);
        down.insert(name, Outage { why, rest, told });
    }

    /// `skipped` are the ones that come before it in the order.
    fn answered(&self, memory: &Memory, model: &Spec, skipped: &[&Spec]) -> Result<()> {
        self.tell(skipped, &format!("I am using {} for now.", model.name));
        let was_down = self.down.borrow_mut().remove(model.name);
        if was_down.is_some_and(|outage| outage.told) && self.chosen(memory)?.name == model.name {
            let notice = format!("{} is answering again.", model.name);
            self.notices.borrow_mut().push(notice);
        }
        Ok(())
    }

    /// Tells the owner about each of these that is down, once for each outage.
    fn tell(&self, models: &[&Spec], what_now: &str) {
        let mut down = self.down.borrow_mut();
        for model in models {
            if let Some(outage) = down.get_mut(model.name).filter(|outage| !outage.told) {
                outage.told = true;
                let notice = format!(
                    "{} is not answering ({}). {what_now}",
                    model.name, outage.why
                );
                self.notices.borrow_mut().push(notice);
            }
        }
    }

    fn why(&self, name: &str) -> Option<Failure> {
        self.down.borrow().get(name).map(|outage| outage.why)
    }

    /// The only one that searches: it is a tool of its own API.
    pub fn searcher(&self) -> Result<&Spec> {
        self.find(DEEPSEEK).context("DeepSeek is not in the list")
    }

    /// What the owner should know about models that stopped or came back.
    pub fn take_notices(&self) -> Option<String> {
        let notices = self.notices.take();
        (!notices.is_empty()).then(|| notices.join("\n"))
    }

    fn find(&self, name: &str) -> Option<&Spec> {
        self.models.iter().find(|model| model.name == name)
    }

    fn chosen(&self, memory: &Memory) -> Result<&Spec> {
        let name = memory.setting(MODEL)?;
        // Its key may have been taken away since.
        let found = name.and_then(|name| self.find(&name));
        found.map_or_else(|| self.searcher(), Ok)
    }

    fn order(&self, memory: &Memory, work: Work) -> Result<Vec<&Spec>> {
        let mut order: Vec<&Spec> = Vec::new();
        for name in work.order(self.chosen(memory)?.name) {
            let known = order.iter().any(|model| model.name == name);
            if let Some(model) = self.find(name)
                && !known
                && work.may_use(model)
            {
                order.push(model);
            }
        }
        Ok(order)
    }

    /// `/model` and what came after it. No model takes part, so it works with all of them down.
    pub fn model_command(&self, memory: &Memory, rest: &str) -> Result<String> {
        if rest.is_empty() {
            return self.list(memory);
        }
        let name = rest.to_lowercase();
        let Some(model) = self.find(&name) else {
            return Ok(format!("There is no model named {name}. See /model."));
        };
        memory.set_setting(MODEL, model.name)?;
        // So that it is tried again now.
        self.down.borrow_mut().remove(model.name);
        let effort = match memory.setting(EFFORT)? {
            _ if model.efforts.is_empty() => "It always thinks, with no levels to choose.".into(),
            Some(wanted) if !model.efforts.contains(&wanted.as_str()) => format!(
                "It does not have {wanted}, so the effort is its usual one: {}.",
                model.usual
            ),
            wanted => format!("Effort: {}.", model.effort(wanted.as_deref())),
        };
        Ok(format!("OK, our conversation uses {name} now. {effort}"))
    }

    fn list(&self, memory: &Memory) -> Result<String> {
        let chosen = self.chosen(memory)?.name;
        let mut text = String::from("Models for our conversation:");
        for model in &self.models {
            text += &format!("\n- {}", model.name);
            if model.name == chosen {
                text += " (chosen)";
            }
            if let Some(why) = self.why(model.name) {
                text += &format!(": not answering ({why})");
            }
        }
        if self.models.len() == 1 {
            return Ok(text + "\n\nFor the free ones, put NVIDIA_API_KEY in .env and restart.");
        }
        Ok(text + "\n\nTo change: /model <name>")
    }

    /// `/effort` and what came after it.
    pub fn effort_command(&self, memory: &Memory, rest: &str) -> Result<String> {
        let model = self.chosen(memory)?;
        let name = model.name;
        if model.efforts.is_empty() {
            return Ok(format!("{name} always thinks, with no levels to choose."));
        }
        if rest.is_empty() {
            let wanted = memory.setting(EFFORT)?;
            let now = model.effort(wanted.as_deref());
            let levels = model.efforts.iter().map(|level| match *level == now {
                true => format!("{level} (in use)"),
                false => level.to_string(),
            });
            let levels = levels.collect::<Vec<_>>().join(", ");
            return Ok(format!(
                "How much {name} thinks: {levels}\n\nTo change: /effort <level>"
            ));
        }
        let level = rest.to_lowercase();
        if !model.efforts.contains(&level.as_str()) {
            let levels = model.efforts.join(", ");
            return Ok(format!("{name} does not have {level}. It has: {levels}."));
        }
        memory.set_setting(EFFORT, &level)?;
        Ok(format!("OK, {name} thinks with effort {level} now."))
    }
}

/// The prompt says which model is answering, and that changes with each try.
fn named(messages: &[Message], id: &str) -> Vec<Message> {
    let mut messages = messages.to_vec();
    for message in messages.iter_mut().filter(|m| m.role == "system") {
        message.content = message.content.replace(MODEL_NAME, id);
    }
    messages
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::harness::tests::FakeModel;
    use crate::inbox::tests::TempDb;
    use crate::models::tests::fakes;

    struct Setup {
        router: Router,
        model: FakeModel,
        memory: Memory,
    }

    impl Setup {
        /// The owner chose qwen.
        fn new() -> Self {
            let setup = Self {
                router: Router::new(fakes(), 100),
                model: FakeModel::default(),
                memory: Memory::open(":memory:").unwrap(),
            };
            setup.choose(QWEN);
            setup
        }

        fn choose(&self, name: &str) -> String {
            self.router.model_command(&self.memory, name).unwrap()
        }

        fn breaks(&self, name: &'static str, why: Failure) {
            self.model.down.borrow_mut().insert(name, why);
        }

        fn works(&self, name: &str) {
            self.model.down.borrow_mut().remove(name);
        }

        async fn ask(&self, work: Work) -> Result<Option<(Reply, f64)>> {
            let messages = [
                Message::new("system", MODEL_NAME),
                Message::new("user", "hi"),
            ];
            let request = Request {
                messages: &messages,
                tools: &Value::Null,
                may_call: true,
                max_tokens: None,
            };
            let (model, memory) = (&self.model, &self.memory);
            self.router.ask(model, memory, work, 1.0, &request).await
        }

        /// The models that one call tries.
        async fn tried(&self, work: Work) -> Vec<&'static str> {
            self.model.used.take();
            let _ = self.ask(work).await;
            self.model.used.take()
        }

        fn notice(&self) -> String {
            self.router.take_notices().unwrap_or_default()
        }
    }

    const ALL: [&str; 4] = [DEEPSEEK, SUPER, QWEN, INKLING];

    #[tokio::test]
    async fn each_failure_leads_to_the_next_model_with_its_code() {
        for (why, text) in [
            (Failure::Status(503), "error 503"),
            (Failure::Status(429), "error 429"),
            (Failure::Status(401), "error 401"),
            (Failure::Status(400), "error 400"),
            (Failure::Timeout(25), "no answer in 25 s"),
            (Failure::NoConnection, "no connection"),
            (Failure::BadAnswer, "an empty or broken answer"),
        ] {
            let s = Setup::new();
            s.breaks(QWEN, why);
            assert_eq!(s.tried(Work::Conversation).await, [QWEN, SUPER]);
            assert_eq!(
                s.notice(),
                format!("qwen is not answering ({text}). I am using super for now.")
            );
        }
    }

    #[tokio::test]
    async fn the_prompt_names_the_model_that_answers() {
        let s = Setup::new();
        s.breaks(QWEN, Failure::Status(503));
        s.ask(Work::Conversation).await.unwrap();
        let calls = s.model.calls.borrow();
        assert_eq!(calls[0][0].content, "fake-qwen");
        assert_eq!(calls[1][0].content, "fake-super");
    }

    #[tokio::test(start_paused = true)]
    async fn one_outage_gives_one_notice_and_one_when_it_is_back() {
        let s = Setup::new();
        s.breaks(QWEN, Failure::Status(503));
        s.ask(Work::Conversation).await.unwrap();
        assert!(s.notice().contains("qwen"));
        // It rests.
        assert_eq!(s.tried(Work::Conversation).await, [SUPER]);
        tokio::time::advance(REST).await;
        assert_eq!(s.tried(Work::Conversation).await, [QWEN, SUPER]);
        assert_eq!(s.notice(), "");
        s.works(QWEN);
        tokio::time::advance(REST).await;
        assert_eq!(s.tried(Work::Conversation).await, [QWEN]);
        assert_eq!(s.notice(), "qwen is answering again.");
        s.ask(Work::Conversation).await.unwrap();
        assert_eq!(s.notice(), "");
    }

    #[tokio::test(start_paused = true)]
    async fn a_key_or_a_balance_is_not_tried_again_until_it_is_chosen() {
        for code in [401, 402, 403, 404, 410] {
            let s = Setup::new();
            s.breaks(QWEN, Failure::Status(code));
            s.ask(Work::Conversation).await.unwrap();
            tokio::time::advance(REST * 100).await;
            assert_eq!(s.tried(Work::Conversation).await, [SUPER], "{code}");
            s.choose(QWEN);
            assert_eq!(s.tried(Work::Conversation).await, [QWEN, SUPER], "{code}");
        }
    }

    #[tokio::test]
    async fn a_bad_request_or_one_empty_answer_does_not_make_it_rest() {
        let s = Setup::new();
        s.breaks(QWEN, Failure::Status(400));
        for _ in 0..3 {
            assert_eq!(s.tried(Work::Conversation).await, [QWEN, SUPER]);
        }
        let s = Setup::new();
        s.breaks(QWEN, Failure::BadAnswer);
        for _ in 0..2 {
            assert_eq!(s.tried(Work::Conversation).await, [QWEN, SUPER]);
        }
        assert_eq!(s.tried(Work::Conversation).await, [SUPER]);
    }

    #[tokio::test]
    async fn a_whole_host_down_still_leaves_the_other() {
        let s = Setup::new();
        for name in [QWEN, SUPER, INKLING] {
            s.breaks(name, Failure::NoConnection);
        }
        let tried = s.tried(Work::Conversation).await;
        assert_eq!(tried, [QWEN, SUPER, DEEPSEEK]);
        assert_eq!(
            s.notice(),
            "qwen is not answering (no connection). I am using deepseek for now.\n\
             super is not answering (no connection). I am using deepseek for now."
        );
    }

    #[tokio::test]
    async fn with_all_down_it_lists_each_code_and_tries_only_the_first() {
        let s = Setup::new();
        for (name, code) in [(DEEPSEEK, 402), (SUPER, 503), (QWEN, 500), (INKLING, 429)] {
            s.breaks(name, Failure::Status(code));
        }
        while s.tried(Work::Conversation).await.len() > 1 {}
        assert_eq!(s.tried(Work::Conversation).await, [QWEN]);
        let error = s.ask(Work::Conversation).await.err().unwrap();
        assert_eq!(
            error.to_string(),
            "no model is answering now: qwen (error 500), super (error 503), \
             inkling (error 429), deepseek (error 402)"
        );
        let list = s.router.model_command(&s.memory, "").unwrap();
        assert!(
            list.contains("qwen (chosen): not answering (error 500)"),
            "{list}"
        );
        // They read the list, but not yet which one answers instead.
        s.works(SUPER);
        s.choose(SUPER);
        s.choose(QWEN);
        s.breaks(QWEN, Failure::Status(500));
        s.ask(Work::Conversation).await.unwrap();
        assert!(s.notice().contains("I am using super"));
    }

    #[tokio::test]
    async fn they_hear_of_an_outage_found_when_nobody_answered() {
        let s = Setup::new();
        for name in [QWEN, SUPER, DEEPSEEK] {
            s.breaks(name, Failure::Status(503));
        }
        assert!(s.ask(Work::Conversation).await.is_err());
        assert_eq!(s.tried(Work::Conversation).await, [INKLING]);
        assert!(
            s.notice()
                .starts_with("qwen is not answering (error 503). I am using inkling")
        );
    }

    #[tokio::test]
    async fn contacts_and_accounts_never_reach_a_free_model() {
        for work in [Work::Contact, Work::Account] {
            let s = Setup::new();
            assert_eq!(s.tried(work).await, [DEEPSEEK]);
            s.breaks(DEEPSEEK, Failure::Status(503));
            for _ in 0..3 {
                // With nobody else to ask, it does not rest.
                assert_eq!(s.tried(work).await, [DEEPSEEK]);
            }
        }
    }

    #[tokio::test]
    async fn the_owner_hears_once_that_contacts_get_no_answer() {
        let s = Setup::new();
        s.breaks(DEEPSEEK, Failure::Status(503));
        for _ in 0..2 {
            assert!(s.ask(Work::Contact).await.is_err());
        }
        assert_eq!(
            s.notice(),
            "deepseek is not answering (error 503). Until it does, your contacts get no answer."
        );
    }

    #[tokio::test]
    async fn the_browser_has_its_own_order() {
        let s = Setup::new();
        s.breaks(SUPER, Failure::Status(503));
        assert_eq!(s.tried(Work::Browser).await, [SUPER, DEEPSEEK]);
    }

    #[tokio::test]
    async fn it_waits_less_when_another_can_take_over() {
        let s = Setup::new();
        s.breaks(SUPER, Failure::Status(503));
        s.ask(Work::Browser).await.unwrap();
        assert_eq!(s.model.waits.take(), [WAIT, LAST_WAIT]);
    }

    #[tokio::test]
    async fn each_try_is_booked_at_its_own_price() {
        let s = Setup::new();
        s.ask(Work::Conversation).await.unwrap();
        assert_eq!(s.memory.spent_today().unwrap(), 0.0);
        s.choose(DEEPSEEK);
        s.breaks(DEEPSEEK, Failure::Status(503));
        let (_, cost) = s.ask(Work::Conversation).await.unwrap().unwrap();
        assert_eq!(cost, 0.0);
        // It may still be billed: at least 100 tokens out at US$ 2 per million.
        assert!(s.memory.spent_today().unwrap() > 0.000_2);
    }

    #[tokio::test]
    async fn going_on_with_another_stops_at_the_budget() {
        let s = Setup::new();
        s.memory.reserve(1.0).unwrap();
        for name in [QWEN, SUPER] {
            s.breaks(name, Failure::Status(503));
        }
        assert!(s.ask(Work::Conversation).await.unwrap().is_none());
        assert_eq!(s.model.used.take(), [QWEN, SUPER]);
    }

    #[tokio::test]
    async fn the_choice_survives_a_restart() {
        let file = TempDb::new("router");
        let mut s = Setup::new();
        s.memory = Memory::open(&file.0).unwrap();
        assert_eq!(s.tried(Work::Conversation).await, [DEEPSEEK]);
        assert!(s.choose("QWEN").contains("qwen"));
        let done = s.router.effort_command(&s.memory, "high").unwrap();
        assert!(done.contains("high"), "{done}");
        s.router = Router::new(fakes(), 100);
        s.memory = Memory::open(&file.0).unwrap();
        s.model.efforts.take();
        assert_eq!(s.tried(Work::Conversation).await, [QWEN]);
        assert_eq!(s.model.efforts.take(), ["high"]);
        // Only for the conversation.
        s.ask(Work::Contact).await.unwrap();
        assert_eq!(s.model.efforts.take(), ["low"]);
    }

    #[tokio::test]
    async fn the_commands_say_what_exists_and_refuse_the_rest() {
        let s = Setup::new();
        let list = s.router.model_command(&s.memory, "").unwrap();
        assert!(ALL.iter().all(|name| list.contains(name)), "{list}");
        assert!(list.contains("qwen (chosen)"), "{list}");
        assert!(s.choose("gpt").contains("no model named gpt"));
        assert_eq!(s.tried(Work::Conversation).await, [QWEN]);

        let effort = |rest| s.router.effort_command(&s.memory, rest).unwrap();
        assert!(
            effort("").contains("off, low (in use), high"),
            "{}",
            effort("")
        );
        let refused = effort("max");
        assert!(refused.contains("max") && refused.contains("off, low, high"));
        effort("high");
        // This one does not have it.
        let moved = s.choose(SUPER);
        assert!(
            moved.contains("does not have high") && moved.contains("on"),
            "{moved}"
        );
        assert!(s.choose(INKLING).contains("no levels"));
        assert!(effort("low").contains("no levels"));
        s.choose(QWEN);
        assert!(effort("").contains("high (in use)"));
    }
}
