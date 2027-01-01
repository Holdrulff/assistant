use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::contacts::Person;
use crate::files::Reference;
use crate::memory::add_column;

/// A message waiting for an answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Incoming {
    /// Unique among all senders.
    pub id: String,
    pub person: Person,
    pub chat: String,
    pub text: String,
    /// The message they answered with this one. May be someone else's words.
    pub quote: String,
    /// What came with it, or instead of it. Downloaded only when its turn comes.
    pub file: Option<Reference>,
}

const COLUMNS: &str = "id, person, name, chat, text, quote, file";

fn incoming(row: &Row) -> rusqlite::Result<Incoming> {
    Ok(Incoming {
        id: row.get(0)?,
        person: Person::from_columns(row.get(1)?, row.get(2)?),
        chat: row.get(3)?,
        text: row.get(4)?,
        quote: row.get(5)?,
        file: serde_json::from_str(&row.get::<_, String>(6)?).unwrap_or_default(),
    })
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
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS instinct_task (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 person TEXT NOT NULL,
                 name TEXT NOT NULL,
                 chat TEXT NOT NULL,
                 at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
             );
             CREATE TABLE IF NOT EXISTS inbox (
                 seq INTEGER PRIMARY KEY,
                 id TEXT NOT NULL UNIQUE,
                 chat TEXT NOT NULL,
                 text TEXT NOT NULL,
                 state TEXT NOT NULL,
                 created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
             );",
        )?;
        // Before contacts could write, every message was the owner's.
        add_column(&db, "inbox", "person", "TEXT NOT NULL DEFAULT 'owner'")?;
        add_column(&db, "inbox", "name", "TEXT NOT NULL DEFAULT ''")?;
        add_column(&db, "inbox", "quote", "TEXT NOT NULL DEFAULT ''")?;
        add_column(&db, "inbox", "file", "TEXT NOT NULL DEFAULT 'null'")?;
        Ok(Self { db })
    }

    /// Stores a new message. A repeated id changes nothing.
    pub fn add(&self, message: &Incoming) -> Result<()> {
        self.db.execute(
            "INSERT INTO inbox (id, person, name, chat, text, quote, file, state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (id) DO NOTHING",
            params![
                message.id,
                message.person.key(),
                message.person.name(),
                message.chat,
                message.text,
                message.quote,
                serde_json::to_string(&message.file)?,
                State::Pending.name(),
            ],
        )?;
        Ok(())
    }

    pub fn next_pending(&self) -> Result<Option<Incoming>> {
        let sql = format!("SELECT {COLUMNS} FROM inbox WHERE state = ?1 ORDER BY seq LIMIT 1");
        let found = self.db.query_row(&sql, [State::Pending.name()], incoming);
        Ok(found.optional()?)
    }

    /// Everything one person is waiting for, oldest first.
    pub fn pending_from(&self, person: &Person) -> Result<Vec<Incoming>> {
        let mut query = self.db.prepare(&format!(
            "SELECT {COLUMNS} FROM inbox WHERE state = ?1 AND person = ?2 ORDER BY seq"
        ))?;
        let rows = query.query_map([State::Pending.name(), person.key()], incoming)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn received_last_hour(&self, person: &Person) -> Result<u32> {
        let sql = "SELECT COUNT(*) FROM inbox
                   WHERE person = ?1 AND created_at > DATETIME('now', '-1 hour')";
        Ok(self.db.query_row(sql, [person.key()], |row| row.get(0))?)
    }

    /// When a message arrived, in Unix time.
    pub fn arrived_at(&self, id: &str) -> Result<i64> {
        let sql = "SELECT unixepoch(created_at) FROM inbox WHERE id = ?1";
        Ok(self.db.query_row(sql, [id], |row| row.get(0))?)
    }

    /// Where the owner last wrote from.
    pub fn owner_chat(&self) -> Result<Option<String>> {
        let sql = "SELECT chat FROM inbox WHERE person = ?1 ORDER BY seq DESC LIMIT 1";
        let found = self
            .db
            .query_row(sql, [Person::Owner.key()], |row| row.get(0));
        Ok(found.optional()?)
    }

    /// Remembers who gave Instinct its latest task, to know who waits for the reply.
    pub fn save_task(&self, person: &Person, chat: &str) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO instinct_task (id, person, name, chat) VALUES (1, ?1, ?2, ?3)",
            [person.key(), person.name(), chat],
        )?;
        Ok(())
    }

    /// Who gave the latest task and from which chat, unless it is too old to be the one
    /// Instinct is answering.
    pub fn recent_task(&self) -> Result<Option<(Person, String)>> {
        let sql = "SELECT person, name, chat FROM instinct_task
                   WHERE at > DATETIME('now', '-30 minutes')";
        let found = self.db.query_row(sql, [], |row| {
            let person = Person::from_columns(row.get(0)?, row.get(1)?);
            Ok((person, row.get(2)?))
        });
        Ok(found.optional()?)
    }

    /// Erases the text of one person's handled messages. The ids stay, to spot repeats.
    pub fn forget(&self, person: &Person) -> Result<()> {
        let sql = "UPDATE inbox SET text = '', quote = '' WHERE person = ?1 AND state IN (?2, ?3)";
        let handled = [State::Completed.name(), State::Failed.name()];
        self.db
            .execute(sql, [person.key(), handled[0], handled[1]])?;
        Ok(())
    }

    /// Erases a message that must not be kept, before it is used. It is not handled again.
    /// Returns false when the old text is still in the log: see `empty_log`.
    pub fn erase(&self, id: &str) -> Result<bool> {
        let sql = "UPDATE inbox SET text = '', quote = '', file = 'null', state = ?2 WHERE id = ?1";
        self.db.execute(sql, [id, State::Completed.name()])?;
        self.empty_log()
    }

    /// Erased text is also in the log of changes, until this empties it.
    /// Returns false when someone else is reading, so it has to be tried again.
    pub fn empty_log(&self) -> Result<bool> {
        let busy: bool = self
            .db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        Ok(!busy)
    }

    /// The way to a file, and the key that opens it, are kept only while they are needed.
    pub fn set_state(&self, id: &str, state: State) -> Result<()> {
        let sql = match state {
            State::Pending => "UPDATE inbox SET state = ?2 WHERE id = ?1",
            _ => "UPDATE inbox SET state = ?2, file = 'null' WHERE id = ?1",
        };
        self.db.execute(sql, [id, state.name()])?;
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
    use crate::contacts::tests::contact;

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
        message_from(Person::Owner, id)
    }

    pub fn message_from(person: Person, id: &str) -> Incoming {
        Incoming {
            id: id.into(),
            person,
            chat: "chat".into(),
            text: format!("text {id}"),
            quote: String::new(),
            file: None,
        }
    }

    /// Another program in the middle of reading the database, until it is dropped.
    pub fn reader(path: &str) -> Connection {
        let reader = Connection::open(path).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let count = "SELECT count(*) FROM inbox";
        reader.query_row(count, [], |_| Ok(())).unwrap();
        reader
    }

    /// Whether the database or its log still has this text.
    pub fn written(path: &str, text: &str) -> bool {
        let files = [path.to_string(), format!("{path}-wal")];
        let bytes = files.map(|path| std::fs::read(path).unwrap_or_default());
        let mut parts = bytes.iter().flat_map(|file| file.windows(text.len()));
        parts.any(|part| part == text.as_bytes())
    }

    #[test]
    fn a_file_is_kept_only_until_its_answer() {
        use crate::files::{Kind, tests::reference};
        let file = TempDb::new("file");
        let inbox = Inbox::open(&file.0).unwrap();
        let mut photo = message("a");
        photo.file = Some(reference(Kind::Photo, "jpg"));
        inbox.add(&photo).unwrap();
        let again = Inbox::open(&file.0).unwrap();
        assert_eq!(again.next_pending().unwrap(), Some(photo));
        assert!(written(&file.0, "/v/file"));
        inbox.set_state("a", State::Sending).unwrap();
        inbox.set_state("a", State::Completed).unwrap();
        drop(again);
        assert!(inbox.empty_log().unwrap());
        assert!(!written(&file.0, "/v/file"));
    }

    #[test]
    fn what_is_erased_leaves_nothing_in_the_file() {
        let file = TempDb::new("erase");
        let inbox = Inbox::open(&file.0).unwrap();
        let mut secret = message("a");
        secret.text = format!("/login joe {}", "walrus".repeat(50));
        inbox.add(&secret).unwrap();
        inbox.add(&message("b")).unwrap();
        let written = || written(&file.0, "walrus");
        assert!(written());
        inbox.erase("a").unwrap();
        assert!(!written());

        // Someone reading keeps the old text in the file, and that is not hidden.
        secret.id = "e".into();
        inbox.add(&secret).unwrap();
        let reader = reader(&file.0);
        inbox.never_wait();
        assert!(!inbox.erase("e").unwrap());
        drop(reader);
        assert!(inbox.erase("e").unwrap());
        assert!(!written());

        // What was quoted goes too, also with /forget.
        for (id, how) in [("c", "erase"), ("d", "forget")] {
            let mut quoting = message(id);
            quoting.quote = "walrus".repeat(50);
            inbox.add(&quoting).unwrap();
            if how == "erase" {
                inbox.erase(id).unwrap();
            } else {
                inbox.set_state(id, State::Completed).unwrap();
                inbox.forget(&Person::Owner).unwrap();
            }
            let sql = "SELECT quote FROM inbox WHERE id = ?1";
            let left: String = inbox.db.query_row(sql, [id], |row| row.get(0)).unwrap();
            assert_eq!(left, "", "{how}");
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
    fn people_are_kept_apart() {
        let inbox = Inbox::open(":memory:").unwrap();
        let ana = contact("1", "Ana");
        inbox.add(&message("a")).unwrap();
        inbox.add(&message_from(ana.clone(), "b")).unwrap();
        inbox.add(&message("c")).unwrap();
        let owner = inbox.pending_from(&Person::Owner).unwrap();
        assert_eq!(owner, [message("a"), message("c")]);
        assert_eq!(inbox.received_last_hour(&ana).unwrap(), 1);
        inbox.set_state("a", State::Completed).unwrap();
        inbox.set_state("b", State::Completed).unwrap();
        inbox.forget(&Person::Owner).unwrap();
        assert_eq!(inbox.text("a"), "");
        assert_eq!(inbox.text("b"), "text b");
        assert_eq!(inbox.text("c"), "text c");
    }

    #[test]
    fn messages_from_before_contacts_belong_to_the_owner() {
        let file = TempDb::new("old-inbox");
        let old = Connection::open(&file.0).unwrap();
        old.execute_batch(
            "CREATE TABLE inbox (seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE,
                 chat TEXT NOT NULL, text TEXT NOT NULL, state TEXT NOT NULL,
                 created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
             INSERT INTO inbox (id, chat, text, state) VALUES ('a', 'chat', 'text a', 'pending');",
        )
        .unwrap();
        drop(old);
        let inbox = Inbox::open(&file.0).unwrap();
        assert_eq!(inbox.next_pending().unwrap(), Some(message("a")));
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
        /// So that a test with a reader does not wait for it.
        pub fn never_wait(&self) {
            self.db.busy_timeout(std::time::Duration::ZERO).unwrap();
        }

        pub fn state(&self, id: &str) -> String {
            let sql = "SELECT state FROM inbox WHERE id = ?1";
            self.db.query_row(sql, [id], |row| row.get(0)).unwrap()
        }

        pub fn text(&self, id: &str) -> String {
            let sql = "SELECT text FROM inbox WHERE id = ?1";
            self.db.query_row(sql, [id], |row| row.get(0)).unwrap()
        }

        pub fn age_task(&self, minutes: u32) {
            let sql = "UPDATE instinct_task SET at = DATETIME('now', ?1)";
            let ago = format!("-{minutes} minutes");
            self.db.execute(sql, [ago]).unwrap();
        }

        pub fn count(&self) -> u32 {
            self.db
                .query_row("SELECT COUNT(*) FROM inbox", [], |row| row.get(0))
                .unwrap()
        }
    }
}
