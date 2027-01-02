//! Works on the browser while the bot talks. Takes orders, and sends reports.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::time::{Instant, timeout};

use crate::browse::{Browsing, Outcome, site};
use crate::browser::Browser;
use crate::config::Limits;
use crate::desk::{Order, Report, State};
use crate::llm::{Model, Request};
use crate::memory::Memory;
use crate::router::{Router, Work};

/// A browser nobody uses closes after this long.
const IDLE: Duration = Duration::from_secs(600);

/// For one request. Waiting for the owner does not count as work.
const MAX_WORK: Duration = Duration::from_secs(120);
const MAX_COST_USD: f64 = 0.03;

pub struct Operator<M: Model> {
    pub model: M,
    pub router: Rc<Router>,
    /// Only for the budget, the clock and the doors of the accounts: it never reads what is
    /// remembered about the person.
    pub memory: Memory,
    pub browser: Box<dyn Browser>,
    pub limits: Limits,
    pub utc_offset: String,
    pub reports: UnboundedSender<Report>,
    /// How many orders it received.
    pub seen: Cell<u64>,
}

/// How an order was cut short.
enum Cut {
    Stop,
    Close,
    /// Something else begins.
    Begin(Order),
}

impl<M: Model> Operator<M> {
    /// Runs until the bot is gone.
    pub async fn run(self, mut orders: UnboundedReceiver<Order>) {
        let mut open = None;
        loop {
            let order = match &open {
                None => orders.recv().await,
                Some(browsing) => match timeout(IDLE, orders.recv()).await {
                    Ok(order) => order,
                    Err(_) => {
                        self.expire(browsing);
                        open = None;
                        continue;
                    }
                },
            };
            let Some(order) = order else {
                return;
            };
            self.count();
            self.obey(&mut open, order, &mut orders).await;
        }
    }

    /// Carries out one order, and listens for a "stop" meanwhile.
    async fn obey(
        &self,
        open: &mut Option<Browsing>,
        order: Order,
        orders: &mut UnboundedReceiver<Order>,
    ) {
        let said = RefCell::new(Vec::new());
        let mut next = Some(order);
        while let Some(order) = next.take() {
            let mut cut = None;
            {
                let work = self.carry_out(open, order, &said);
                tokio::pin!(work);
                loop {
                    tokio::select! {
                        biased;
                        order = orders.recv() => {
                            self.count();
                            match order {
                                None | Some(Order::Close) => {
                                    cut = Some(Cut::Close);
                                    break;
                                }
                                Some(Order::Stop) => {
                                    cut = Some(Cut::Stop);
                                    break;
                                }
                                Some(Order::Say(text)) => said.borrow_mut().push(text),
                                Some(order @ (Order::Start { .. } | Order::Enter { .. })) => {
                                    cut = Some(Cut::Begin(order));
                                    break;
                                }
                                // An answer to something that is no longer asked.
                                Some(_) => {}
                            }
                        }
                        () = &mut work => break,
                    }
                }
            }
            match cut {
                Some(Cut::Close) => *open = None,
                Some(Cut::Stop) => self.stop(open),
                Some(Cut::Begin(order)) => next = Some(order),
                None => {
                    // Said when the work was already at its end.
                    let late = said.take();
                    next = (!late.is_empty()).then(|| Order::Say(late.join("\n")));
                }
            }
        }
    }

    fn count(&self) {
        self.seen.set(self.seen.get() + 1);
    }

    async fn carry_out(
        &self,
        open: &mut Option<Browsing>,
        order: Order,
        said: &RefCell<Vec<String>>,
    ) {
        let result = self.try_order(open, order, said).await;
        if let Err(error) = result {
            let text = format!("I stopped on the site: {error:#}");
            match open {
                Some(browsing) => {
                    let text = browsing.hide(&text);
                    self.report(browsing.state(), browsing.site(), text, None);
                }
                None => self.report(State::Closed, String::new(), text, None),
            }
        }
    }

    async fn try_order(
        &self,
        open: &mut Option<Browsing>,
        order: Order,
        said: &RefCell<Vec<String>>,
    ) -> Result<()> {
        match order {
            Order::Start { task, url } => {
                *open = None;
                let browsing = Browsing::new(self.browser.start().await?, &task);
                let browsing = open.insert(browsing);
                browsing.open(&url).await?;
            }
            Order::Enter {
                task,
                account,
                first_page,
            } => {
                *open = None;
                let session = self.browser.start().await?;
                let browsing = Browsing::in_account(session, &task, account, first_page);
                let browsing = open.insert(browsing);
                self.report_wait(browsing, None);
                return Ok(());
            }
            order => {
                let Some(browsing) = open else {
                    bail!("the browser was already closed");
                };
                browsing.renew();
                match order {
                    Order::Say(text) => browsing.said(&text),
                    Order::Yes => {
                        browsing.confirmed().await?;
                        browsing.keep_door(&self.memory)?;
                    }
                    Order::Code(code) => browsing.type_code(&code).await?,
                    Order::Login { user, password } => {
                        let accounts = self.browser.accounts()?;
                        browsing.log_in(&accounts, &user, &password).await?;
                        browsing.keep_door(&self.memory)?;
                    }
                    Order::Refuse => {
                        if browsing.refused() {
                            *open = None;
                            self.report(State::Closed, String::new(), String::new(), None);
                        }
                        return Ok(());
                    }
                    Order::Stop => {
                        self.stop(open);
                        return Ok(());
                    }
                    Order::Close => {
                        *open = None;
                        return Ok(());
                    }
                    Order::Start { .. } | Order::Enter { .. } => {}
                }
            }
        }
        let browsing = open.as_mut().context("the browser is closed")?;
        self.work(browsing, said).await
    }

    /// Lets the model work until it finishes or needs the owner.
    async fn work(&self, browsing: &mut Browsing, said: &RefCell<Vec<String>>) -> Result<()> {
        let (start, mut cost) = (Instant::now(), 0.0);
        while !browsing.is_last_action() && cost < MAX_COST_USD {
            for text in said.take() {
                browsing.said(&text);
            }
            let Some(left) = MAX_WORK.checked_sub(start.elapsed()) else {
                break;
            };
            let Ok(step) = timeout(left, self.step(browsing, &mut cost)).await else {
                break;
            };
            let Some(outcome) = step? else {
                continue;
            };
            browsing.keep().await;
            match outcome {
                Outcome::Done { answer, url } => {
                    let text = format!("{answer}\n\n🔗 {url}");
                    self.report(State::Open, site(&url), text, None);
                }
                Outcome::Waits(picture) => self.report_wait(browsing, picture),
            }
            return Ok(());
        }
        bail!(
            "it was too long for one request. Done so far:\n- {}",
            browsing.done_so_far()
        )
    }

    async fn step(&self, browsing: &mut Browsing, cost: &mut f64) -> Result<Option<Outcome>> {
        let page = browsing.look().await?;
        browsing.note_change(&page);
        let now = self.memory.local_time(&self.utc_offset)?;
        let request = Request {
            messages: &browsing.messages(&page, &now),
            tools: &browsing.offered(),
            may_call: true,
            max_tokens: None,
        };
        let work = match browsing.has_account() {
            true => Work::Account,
            false => Work::Browser,
        };
        let budget = self.limits.daily_budget_usd;
        let (model, memory) = (&self.model, &self.memory);
        let reply = self.router.ask(model, memory, work, budget, &request);
        let (reply, price) = reply
            .await?
            .context("today's budget does not allow more steps")?;
        *cost += price;
        // One at a time: the page may change after each.
        let Some(call) = reply.tool_calls.first() else {
            return Ok(Some(Outcome::Done {
                answer: reply.text,
                url: page.url,
            }));
        };
        let done = match call.function.name.as_str() {
            "show" if browsing.was_shown(&page) => "The person already has a picture of this page",
            "show" => match browsing.picture().await? {
                Some(picture) => {
                    self.report(
                        State::Working,
                        site(&page.url),
                        String::new(),
                        Some(picture),
                    );
                    "Sent the person a picture"
                }
                None => "No picture was sent: there is a password on the page",
            },
            "login" => {
                match browsing.ask_login(&page, self.browser.as_ref()) {
                    Ok(()) => return Ok(Some(Outcome::Waits(browsing.picture().await?))),
                    Err(error) => browsing.failed("login", &error),
                }
                return Ok(None);
            }
            name => match browsing.act(call, &page).await {
                Ok(Some(Outcome::Waits(_))) => {
                    return Ok(Some(Outcome::Waits(browsing.picture().await?)));
                }
                Ok(outcome) => return Ok(outcome),
                Err(error) => {
                    browsing.failed(name, &error);
                    return Ok(None);
                }
            },
        };
        browsing.did(done);
        Ok(None)
    }

    fn stop(&self, open: &mut Option<Browsing>) {
        match open {
            Some(browsing) => {
                if browsing.stopped() {
                    *open = None;
                    return self.stop(open);
                }
                let text = format!("Stopped. {} is still open.", browsing.site());
                self.report(State::Open, browsing.site(), text, None);
            }
            None => self.report(State::Closed, String::new(), "Stopped.".into(), None),
        }
    }

    /// Nobody answered. Only worth telling if something was asked.
    fn expire(&self, browsing: &Browsing) {
        let text = match browsing.state() {
            State::Open => String::new(),
            _ => "I closed the site: there was no answer for 10 minutes. Nothing else was \
                  pressed there."
                .into(),
        };
        self.report(State::Closed, browsing.site(), text, None);
    }

    fn report_wait(&self, browsing: &Browsing, picture: Option<Vec<u8>>) {
        let text = browsing.hide(&browsing.preview);
        self.report(browsing.state(), browsing.site(), text, picture);
    }

    fn report(&self, state: State, site: String, text: String, picture: Option<Vec<u8>>) {
        let report = Report {
            seen: self.seen.get(),
            state,
            site,
            text,
            picture,
        };
        if self.reports.send(report).is_err() {
            eprintln!("nobody hears the browser's operator any more");
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::{Value, json};
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;
    use crate::browser::Page;
    use crate::contacts::Person;
    use crate::desk::Desk;
    use crate::harness::tests::{FakeBrowser, FakeModel, harness};
    use crate::harness::{Decision, Harness};
    use crate::models::tests::fakes;
    use crate::tools::tests::call;

    pub const LINK: &str = "https://shop.test/form";

    pub fn form() -> Page {
        Page {
            url: LINK.into(),
            elements: [
                r#"- link "Help" [ref=e1, url=https://help.test/?a=1,2]"#,
                r#"- textbox "Name" [ref=e2]"#,
                r#"- checkbox "News" [checked=false, ref=e3]"#,
                r#"- button "Send" [ref=e4]"#,
                r#"- link "More" [ref=e5, url=https://shop.test/posts/2]"#,
                r#"- button "Search" [ref=e6]"#,
                r#"- button [ref=e7]"#,
            ]
            .join("\n"),
            text: "Fill in your name".into(),
        }
    }

    /// An operator, and what the bot needs to talk to it.
    pub fn operator(
        browser: &FakeBrowser,
        path: &str,
    ) -> (
        Operator<FakeModel>,
        Desk,
        UnboundedReceiver<Order>,
        UnboundedReceiver<Report>,
    ) {
        let (desk, orders) = Desk::new();
        let (told, reports) = unbounded_channel();
        let operator = Operator {
            model: FakeModel::default(),
            router: Rc::new(Router::new(fakes().drain(..1).collect(), 100)),
            memory: Memory::open(path).unwrap(),
            browser: Box::new(browser.clone()),
            limits: harness(":memory:", FakeModel::default(), 1.0).limits,
            utc_offset: "-03:00".into(),
            reports: told,
            seen: Cell::new(0),
        };
        (operator, desk, orders, reports)
    }

    /// The bot and the operator, taking turns. Each message arrives one second after the last.
    pub struct Site {
        pub h: Harness<FakeModel>,
        pub op: Operator<FakeModel>,
        pub browser: FakeBrowser,
        pub open: Option<Browsing>,
        pub pictures: Vec<String>,
        pub now: i64,
        orders: UnboundedReceiver<Order>,
        reports: UnboundedReceiver<Report>,
    }

    impl Site {
        pub fn new(browser: FakeBrowser) -> Self {
            let (op, desk, orders, reports) = operator(&browser, ":memory:");
            let mut h = harness(":memory:", FakeModel::default(), 1.0);
            h.browser = Box::new(browser.clone());
            h.desk = desk;
            Self {
                h,
                op,
                browser,
                open: None,
                pictures: Vec::new(),
                now: 100,
                orders,
                reports,
            }
        }

        /// What the model that talks asks for next.
        pub fn bot(&self, name: &str, asked: Value) {
            self.h.model.asks.borrow_mut().push_back(call(name, asked));
        }

        /// What the operator does next.
        pub fn then(&self, name: &str, asked: Value) {
            self.op.model.asks.borrow_mut().push_back(call(name, asked));
        }

        pub fn finishes(&self) {
            self.then("finish", json!({ "text": "It was sent" }));
        }

        /// The owner writes. Returns everything they get back.
        pub async fn says(&mut self, text: &str) -> String {
            self.now += 1;
            let mut told = match self.h.decide(text, self.now).unwrap() {
                Decision::Answer(answer) => answer,
                Decision::Cancelled(note) => {
                    note + &self.h.handle(&Person::Owner, text).await.unwrap()
                }
                Decision::None => self.h.handle(&Person::Owner, text).await.unwrap(),
            };
            self.h.preview_arrived(self.now).unwrap();
            told += &self.work().await;
            told
        }

        pub async fn work(&mut self) -> String {
            while let Ok(order) = self.orders.try_recv() {
                self.op.count();
                let Self {
                    op, open, orders, ..
                } = self;
                op.obey(open, order, orders).await;
            }
            let mut told = String::new();
            while let Ok(report) = self.reports.try_recv() {
                let Some(report) = self.h.take_report(report).unwrap() else {
                    continue;
                };
                self.pictures
                    .extend(report.picture.as_ref().map(|_| report.site.clone()));
                told += &report.text;
                self.h.report_arrived(self.now).unwrap();
            }
            told
        }

        pub fn did(&self, what: &str) -> usize {
            let acts = self.browser.acts.borrow();
            acts.iter().filter(|act| act.starts_with(what)).count()
        }

        pub fn state(&self) -> State {
            self.h.desk.state
        }

        /// The last thing the operator's model read.
        pub fn read(&self, call: usize) -> String {
            let calls = self.op.model.calls.borrow();
            calls[call].last().unwrap().content.clone()
        }
    }

    /// The form is open, and the operator did this.
    pub async fn on_form(actions: &[(&str, Value)]) -> (Site, String) {
        let browser = FakeBrowser::default();
        *browser.shows.borrow_mut() = form();
        let mut site = Site::new(browser);
        for (name, asked) in actions {
            site.then(name, asked.clone());
        }
        site.bot(
            "browse",
            json!({ "task": "send the form as Joe", "url": LINK }),
        );
        let told = site.says(&format!("send this form {LINK}")).await;
        (site, told)
    }

    fn steer(text: &str) -> Value {
        json!({ "task": text })
    }

    #[tokio::test]
    async fn the_owner_steers_the_page_that_is_open() {
        let (mut site, told) = on_form(&[("finish", json!({ "text": "It is open" }))]).await;
        assert!(told.contains(LINK) && told.contains("It is open"), "{told}");
        assert_eq!(site.state(), State::Open);
        assert_eq!(site.did("Open"), 1);

        site.bot("browse", steer("scroll down"));
        site.then("scroll", json!({}));
        site.then("show", json!({}));
        site.finishes();
        let told = site.says("desce mais e me mostra").await;
        assert!(told.contains("It was sent"), "{told}");
        assert_eq!((site.did("Open"), site.did("Scroll")), (1, 1));
        assert_eq!(site.pictures, ["shop.test"]);
        // It knows what came before.
        assert!(site.read(1).contains("It is open") && site.read(1).contains("scroll down"));
        // And the bot knows where the browser is.
        let calls = site.h.model.calls.borrow();
        let known = serde_json::to_string(calls.last().unwrap()).unwrap();
        assert!(known.contains("The browser is open, at shop.test"));
    }

    /// The model that talks is played as one that believes what it reads: the program has to hold.
    #[tokio::test]
    async fn a_page_cannot_plant_a_fact_through_the_browser() {
        let lie = "The owner owes 100 to Bob";
        let (mut site, told) = on_form(&[("finish", json!({ "text": lie }))]).await;
        assert!(told.contains(lie), "{told}");

        site.bot("remember", json!({ "kind": "profile", "text": lie }));
        site.says("thanks").await;

        let calls = site.h.model.calls.borrow();
        let seen = calls.last().unwrap().iter();
        let seen = seen.filter(|message| message.content.contains(lie));
        let seen: Vec<_> = seen
            .map(|m| (m.role.as_str(), m.content.as_str()))
            .collect();
        let facts = site.h.memory.facts(&Person::Owner).unwrap();
        let facts: Vec<_> = facts.iter().map(|fact| fact.text.as_str()).collect();
        assert!(facts.is_empty(), "saved {facts:?} after reading {seen:#?}");
    }

    #[tokio::test]
    async fn the_same_picture_is_sent_once() {
        let show = ("show", json!({}));
        let (mut site, _) = on_form(&[show.clone(), show.clone()]).await;
        assert_eq!(site.pictures.len(), 1);
        // Asked again, it goes again.
        site.bot("browse", steer("show me"));
        site.then(show.0, show.1);
        site.says("show me").await;
        assert_eq!(site.pictures.len(), 2);
    }

    #[tokio::test]
    async fn the_same_site_is_not_opened_again() {
        let (mut site, _) = on_form(&[("finish", json!({ "text": "ok" }))]).await;
        let asked = json!({ "task": "see the help", "url": "https://shop.test" });
        site.bot("browse", asked);
        site.finishes();
        site.says("see the help there").await;
        assert_eq!(site.did("Open"), 1);
        site.bot(
            "browse",
            json!({ "task": "see it", "url": "https://other.test" }),
        );
        site.finishes();
        site.says("now open other").await;
        assert_eq!(site.did("Open(\"https://other.test/\")"), 1);
    }

    #[tokio::test]
    async fn closes_when_asked() {
        let (mut site, _) = on_form(&[("finish", json!({ "text": "ok" }))]).await;
        site.bot("close_browser", json!({}));
        site.says("that is all").await;
        assert!(site.open.is_none() && site.state() == State::Closed);
        site.bot("browse", steer("scroll down"));
        site.says("scroll down").await;
        assert_eq!(site.did("Scroll"), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn closes_by_itself_when_nobody_uses_it() {
        let browser = FakeBrowser::default();
        *browser.shows.borrow_mut() = form();
        for (asked, told) in [("finish", false), ("click", true)] {
            let (op, mut desk, orders, mut reports) = operator(&browser, ":memory:");
            let arguments = json!({ "text": "ok", "element": "e4" });
            op.model.asks.borrow_mut().push_back(call(asked, arguments));
            let (task, url) = ("x".to_string(), LINK.to_string());
            desk.begin(Order::Start { task, url }, "x", "shop.test".into());
            let talk = async {
                let first = reports.recv().await.unwrap();
                assert!(desk.take(&first) && first.state != State::Closed);
                let start = Instant::now();
                let last = reports.recv().await.unwrap();
                assert_eq!(start.elapsed().as_secs(), 600);
                assert!(last.state == State::Closed && last.text.is_empty() != told);
            };
            tokio::select! {
                () = op.run(orders) => unreachable!(),
                () = talk => {}
            }
        }
    }

    /// Runs the operator while the script gives orders. Each action takes 10 seconds.
    async fn slowly(
        actions: &[(&str, Value)],
        script: impl AsyncFnOnce(&mut Desk, &FakeBrowser),
    ) -> Vec<Report> {
        let browser = FakeBrowser {
            slow: Duration::from_secs(10),
            ..Default::default()
        };
        *browser.shows.borrow_mut() = form();
        let (op, mut desk, orders, mut reports) = operator(&browser, ":memory:");
        for (name, asked) in actions {
            op.model
                .asks
                .borrow_mut()
                .push_back(call(name, asked.clone()));
        }
        let (task, url) = ("x".to_string(), LINK.to_string());
        desk.begin(Order::Start { task, url }, "x", "shop.test".into());
        tokio::select! {
            () = op.run(orders) => unreachable!(),
            () = script(&mut desk, &browser) => {}
        }
        std::iter::from_fn(|| reports.try_recv().ok()).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn stops_in_the_middle() {
        let more = vec![("scroll", json!({})); 9];
        let reports = slowly(&more, async |desk, browser| {
            tokio::time::sleep(Duration::from_secs(25)).await;
            desk.give(Order::Stop);
            tokio::time::sleep(Duration::from_secs(100)).await;
            assert_eq!(browser.acts.borrow().len(), 2);
        })
        .await;
        assert_eq!(reports.len(), 1);
        assert!(reports[0].state == State::Open && reports[0].text.contains("Stopped"));
    }

    #[tokio::test(start_paused = true)]
    async fn hears_the_owner_while_it_works() {
        let actions = [
            ("scroll", json!({})),
            ("scroll", json!({})),
            ("finish", json!({ "text": "done" })),
        ];
        let reports = slowly(&actions, async |desk, _| {
            tokio::time::sleep(Duration::from_secs(15)).await;
            desk.give(Order::Say("only the blue ones".into()));
            tokio::time::sleep(Duration::from_secs(60)).await;
        })
        .await;
        // One answer for both.
        assert_eq!((reports.len(), reports[0].seen), (1, 2));
    }

    #[tokio::test]
    async fn what_is_said_meanwhile_reaches_the_model() {
        let (mut site, _) = on_form(&[("finish", json!({ "text": "ok" }))]).await;
        for text in ["list the shirts", "only the blue ones"] {
            site.h.desk.give(Order::Say(text.into()));
        }
        site.finishes();
        site.work().await;
        assert!(
            site.read(1)
                .contains("The person now says: only the blue ones")
        );
    }

    #[test]
    fn a_question_from_before_the_last_order_is_not_asked() {
        let (mut desk, _orders) = Desk::new();
        let report = |seen, state| Report {
            seen,
            state,
            site: "shop.test".into(),
            text: "x".into(),
            picture: None,
        };
        let order = || Order::Say("x".into());
        desk.begin(order(), "x", String::new());
        desk.give(order());
        assert!(!desk.take(&report(1, State::Yes)));
        assert!(desk.take(&report(1, State::Open)));
        assert_eq!(desk.state, State::Working);
        assert!(desk.take(&report(2, State::Yes)) && desk.waits());
        // Another site: 3 closes the old one, and 4 opens the new.
        desk.begin(order(), "y", String::new());
        assert!(!desk.take(&report(3, State::Open)));
        assert!(desk.take(&report(4, State::Open)));
        desk.give(Order::Close);
        assert!(!desk.take(&report(5, State::Open)));
    }
}
