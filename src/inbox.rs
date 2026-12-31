use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

/// A message waiting for an answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Incoming {
    pub id: String,
    pub chat: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Pending,
    /// Written right before sending. Found after a restart, it means "maybe sent".
    Sending,
    Completed,
    Failed,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            State::Pending => "pending",
            State::Sending => "sending",
            State::Completed => "completed",
            State::Failed => "failed",
        }
    }
}

/// Every message received, and how far each one got. Survives restarts.
pub struct Inbox {
    db: Connection,
}

impl Inbox {
    pub fn open(path: &str) -> Result<Self> {
        let db = Connection::open(path)?;
        // WAL lets the receiver write while the worker uses its own connection.
        // The id alone is unique because only one sender ever gets in.
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS inbox (
                 seq INTEGER PRIMARY KEY,
                 id TEXT NOT NULL UNIQUE,
                 chat TEXT NOT NULL,
                 text TEXT NOT NULL,
                 state TEXT NOT NULL,
                 created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
             );",
        )?;
        Ok(Self { db })
    }

    /// Stores a new message. A repeated id changes nothing.
    pub fn add(&self, message: &Incoming) -> Result<()> {
        self.db.execute(
            "INSERT INTO inbox (id, chat, text, state) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO NOTHING",
            [
                &message.id,
                &message.chat,
                &message.text,
                State::Pending.name(),
            ],
        )?;
        Ok(())
    }

    pub fn next_pending(&self) -> Result<Option<Incoming>> {
        let sql = "SELECT id, chat, text FROM inbox WHERE state = ?1 ORDER BY seq LIMIT 1";
        let found = self.db.query_row(sql, [State::Pending.name()], |row| {
            Ok(Incoming {
                id: row.get(0)?,
                chat: row.get(1)?,
                text: row.get(2)?,
            })
        });
        Ok(found.optional()?)
    }

    pub fn set_state(&self, id: &str, state: State) -> Result<()> {
        self.db.execute(
            "UPDATE inbox SET state = ?2 WHERE id = ?1",
            [id, state.name()],
        )?;
        Ok(())
    }

    /// Gives up on sends cut by a crash: resending could deliver twice.
    /// Returns how many there were.
    pub fn fail_interrupted(&self) -> Result<usize> {
        let sql = "UPDATE inbox SET state = ?1 WHERE state = ?2";
        Ok(self
            .db
            .execute(sql, [State::Failed.name(), State::Sending.name()])?)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A database file that goes away at the end of the test.
    pub struct TempDb(pub String);

    impl TempDb {
        pub fn new(name: &str) -> Self {
            let file = format!("assistant-{name}-{}.db", std::process::id());
            Self(std::env::temp_dir().join(file).to_str().unwrap().into())
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", self.0));
            }
        }
    }

    pub fn message(id: &str) -> Incoming {
        Incoming {
            id: id.into(),
            chat: "owner".into(),
            text: format!("text {id}"),
        }
    }

    #[test]
    fn repeated_message_enters_once() {
        let inbox = Inbox::open(":memory:").unwrap();
        inbox.add(&message("a")).unwrap();
        inbox.add(&message("a")).unwrap();
        inbox.set_state("a", State::Completed).unwrap();
        inbox.add(&message("a")).unwrap();
        assert_eq!(inbox.next_pending().unwrap(), None);
        assert_eq!(inbox.count(), 1);
    }

    #[test]
    fn oldest_pending_comes_first() {
        let inbox = Inbox::open(":memory:").unwrap();
        for id in ["z", "a", "m"] {
            inbox.add(&message(id)).unwrap();
        }
        assert_eq!(inbox.next_pending().unwrap(), Some(message("z")));
        inbox.set_state("z", State::Failed).unwrap();
        assert_eq!(inbox.next_pending().unwrap(), Some(message("a")));
    }

    #[test]
    fn pending_message_survives_a_restart() {
        let file = TempDb::new("inbox-restart");
        Inbox::open(&file.0).unwrap().add(&message("a")).unwrap();
        let reopened = Inbox::open(&file.0).unwrap();
        assert_eq!(reopened.fail_interrupted().unwrap(), 0);
        assert_eq!(reopened.next_pending().unwrap(), Some(message("a")));
    }

    #[test]
    fn interrupted_send_becomes_failed() {
        let inbox = Inbox::open(":memory:").unwrap();
        inbox.add(&message("a")).unwrap();
        inbox.set_state("a", State::Sending).unwrap();
        assert_eq!(inbox.fail_interrupted().unwrap(), 1);
        assert_eq!(inbox.state("a"), "failed");
        assert_eq!(inbox.next_pending().unwrap(), None);
    }

    impl Inbox {
        pub fn state(&self, id: &str) -> String {
            let sql = "SELECT state FROM inbox WHERE id = ?1";
            self.db.query_row(sql, [id], |row| row.get(0)).unwrap()
        }

        pub fn count(&self) -> u32 {
            self.db
                .query_row("SELECT COUNT(*) FROM inbox", [], |row| row.get(0))
                .unwrap()
        }
    }
}
