//! Between the bot that talks and the operator that browses. They run side by side and only
//! exchange orders and reports.

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::browser::Account;

/// What the operator has to do. Has no `Debug`: some hold secrets.
pub enum Order {
    /// Opens an address and works on the task.
    Start {
        task: String,
        url: String,
    },
    /// The same inside an account, after a "yes".
    Enter {
        task: String,
        account: Account,
        first_page: Option<String>,
    },
    /// Something else the owner wants on the page that is open.
    Say(String),
    Yes,
    /// The owner did not say "yes", or sent no code.
    Refuse,
    Code(String),
    Login {
        user: String,
        password: String,
    },
    /// Stops working. The page stays open.
    Stop,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Closed,
    Working,
    /// Waits for anything the owner may want next.
    Open,
    /// Waits for a "yes".
    Yes,
    /// Waits for a code that the site sent.
    Code,
    /// Waits for /login.
    Login,
}

/// What the owner has to know.
pub struct Report {
    /// How many orders the operator had received.
    pub seen: u64,
    pub state: State,
    /// The address's name, from the browser.
    pub site: String,
    /// Empty when there is nothing to say.
    pub text: String,
    pub picture: Option<Vec<u8>>,
}

/// What the bot knows about the operator.
pub struct Desk {
    orders: UnboundedSender<Order>,
    given: u64,
    /// The order that began what is open now. Reports from before it do not matter.
    first: u64,
    pub state: State,
    pub site: String,
    /// The last thing that was asked.
    pub task: String,
    /// When the owner received what they have to answer.
    pub shown: Option<i64>,
    /// A message that is sent only if a restart cuts the work.
    pub notice: Option<i64>,
}

impl Desk {
    pub fn new() -> (Self, UnboundedReceiver<Order>) {
        let (orders, received) = unbounded_channel();
        let desk = Self {
            orders,
            given: 0,
            first: 0,
            state: State::Closed,
            site: String::new(),
            task: String::new(),
            shown: None,
            notice: None,
        };
        (desk, received)
    }

    /// Begins something new, and leaves what was open.
    pub fn begin(&mut self, order: Order, task: &str, site: String) {
        if self.state != State::Closed {
            self.give(Order::Close);
        }
        self.site = site;
        self.task = task.into();
        self.first = self.given + 1;
        self.give(order);
    }

    pub fn give(&mut self, order: Order) {
        self.shown = None;
        self.state = match order {
            Order::Close => State::Closed,
            Order::Refuse => State::Open,
            _ => State::Working,
        };
        if let Order::Say(text) = &order {
            self.task.clone_from(text);
        }
        self.given += 1;
        if self.orders.send(order).is_err() {
            eprintln!("the browser's operator is gone");
            self.state = State::Closed;
        }
    }

    /// Takes note of a report. Returns whether the owner should still hear it.
    pub fn take(&mut self, report: &Report) -> bool {
        if report.seen < self.first || self.state == State::Closed {
            return false;
        }
        if report.seen < self.given {
            // Something else was asked meanwhile: a result still counts, a question does not.
            return matches!(report.state, State::Open | State::Working);
        }
        self.state = report.state;
        self.site.clone_from(&report.site);
        true
    }

    /// Whether the owner has to answer something that only the program may read.
    pub fn waits(&self) -> bool {
        matches!(self.state, State::Yes | State::Code)
    }

    /// Whether it asks for a "yes", or still can.
    pub fn busy(&self) -> bool {
        self.waits() || self.state == State::Working
    }
}
