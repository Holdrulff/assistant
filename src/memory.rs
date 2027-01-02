mod facts;

pub use facts::{Fact, NewFact};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::contacts::Person;
use crate::llm::ToolCall;

/// One chat message, in the format the API expects.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Message {
    pub role: String,
    pub content: String,
    /// What the model asked for, when it used tools.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// The API wants the model's reasoning back while it is using tools.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    /// Which request a tool result answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl Message {
    pub fn new(role: &str, content: &str) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            tool_calls: Vec::new(),
            reasoning_content: None,
            tool_call_id: None,
        }
    }
}

/// Adds a column to a table made by an older version. Old rows get the default.
pub fn add_column(db: &Connection, table: &str, column: &str, definition: &str) -> Result<()> {
    let sql = "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2";
    let found: u32 = db.query_row(sql, [table, column], |row| row.get(0))?;
    if found == 0 {
        db.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
        ))?;
    }
    Ok(())
}

pub const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// Everything that survives a restart: messages and spending.
pub struct Memory {
    db: Connection,
}

impl Memory {
    pub fn open(path: &str) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS messages (
                 id INTEGER PRIMARY KEY,
                 role TEXT NOT NULL,
                 content TEXT NOT NULL,
                 created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
             );
             CREATE TABLE IF NOT EXISTS usage (
                 id INTEGER PRIMARY KEY,
                 day TEXT NOT NULL DEFAULT CURRENT_DATE,
                 input_tokens INTEGER,
                 output_tokens INTEGER,
                 cost_usd REAL NOT NULL
             );
             CREATE TABLE IF NOT EXISTS settings (
                 name TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );",
        )?;
        // Before contacts could write, every message was the owner's.
        add_column(&db, "messages", "person", "TEXT NOT NULL DEFAULT 'owner'")?;
        facts::create_tables(&db)?;
        Ok(Self { db })
    }

    /// The last `limit` messages of one person's conversation, oldest first.
    pub fn recent(&self, person: &Person, limit: u32) -> Result<Vec<Message>> {
        let mut query = self.db.prepare(
            "SELECT role, content FROM
                 (SELECT id, role, content FROM messages
                  WHERE person = ?1 ORDER BY id DESC LIMIT ?2)
             ORDER BY id",
        )?;
        let rows = query.query_map(params![person.key(), limit], |row| {
            let (role, content): (String, String) = (row.get(0)?, row.get(1)?);
            Ok(Message::new(&role, &content))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Saves question and answer together: both or neither.
    pub fn save_turn(&mut self, person: &Person, question: &str, answer: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        for (role, content) in [("user", question), ("assistant", answer)] {
            tx.execute(
                "INSERT INTO messages (role, content, person) VALUES (?1, ?2, ?3)",
                [role, content, person.key()],
            )?;
        }
        Ok(tx.commit()?)
    }

    /// Adds something the bot wrote without being asked by this person.
    pub fn save_sent(&self, person: &Person, text: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO messages (role, content, person) VALUES ('assistant', ?1, ?2)",
            [text, person.key()],
        )?;
        Ok(())
    }

    /// Erases one person's conversation. Returns how many messages there were.
    pub fn forget(&self, person: &Person) -> Result<usize> {
        let sql = "DELETE FROM messages WHERE person = ?1";
        Ok(self.db.execute(sql, [person.key()])?)
    }

    /// Weekday, date and time at `utc_offset` (like "-03:00").
    pub fn local_time(&self, utc_offset: &str) -> Result<String> {
        // SQLite returns NULL for an offset it does not understand, and that becomes an error.
        let sql = "SELECT CAST(strftime('%w', 'now', ?1) AS INTEGER),
                          strftime('%Y-%m-%d %H:%M', 'now', ?1)";
        let (day, time): (u8, String) = self
            .db
            .query_row(sql, [utc_offset], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(format!("{}, {time}", DAYS[usize::from(day)]))
    }

    /// Something the owner chose with a command.
    pub fn setting(&self, name: &str) -> Result<Option<String>> {
        let sql = "SELECT value FROM settings WHERE name = ?1";
        let value = self.db.query_row(sql, [name], |row| row.get(0));
        Ok(value.optional()?)
    }

    pub fn set_setting(&self, name: &str, value: &str) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO settings (name, value) VALUES (?1, ?2)",
            [name, value],
        )?;
        Ok(())
    }

    /// US$ spent today. The day turns at midnight UTC (9 pm in Brasilia).
    pub fn spent_today(&self) -> Result<f64> {
        Ok(self.db.query_row(
            "SELECT TOTAL(cost_usd) FROM usage WHERE day = CURRENT_DATE",
            [],
            |row| row.get(0),
        )?)
    }

    /// Books the worst-case cost before a call. Returns the booking id.
    pub fn reserve(&self, cost_usd: f64) -> Result<i64> {
        self.db
            .execute("INSERT INTO usage (cost_usd) VALUES (?1)", [cost_usd])?;
        Ok(self.db.last_insert_rowid())
    }

    /// Replaces a booking with the real numbers.
    pub fn settle(
        &self,
        id: i64,
        input_tokens: u32,
        output_tokens: u32,
        cost_usd: f64,
    ) -> Result<()> {
        self.db.execute(
            "UPDATE usage SET input_tokens = ?2, output_tokens = ?3, cost_usd = ?4 WHERE id = ?1",
            params![id, input_tokens, output_tokens, cost_usd],
        )?;
        Ok(())
    }
}

#[cfg(test)]
impl Memory {
    /// Every message and fact stored, to check that a secret is in none.
    pub fn everything(&self) -> String {
        let sql = "SELECT group_concat(text) FROM
                   (SELECT content AS text FROM messages UNION ALL SELECT text FROM facts)";
        let all: Option<String> = self.db.query_row(sql, [], |row| row.get(0)).unwrap();
        all.unwrap_or_default()
    }

    /// A value that cannot be read.
    pub fn spoil_setting(&self, name: &str) {
        let sql = "INSERT INTO settings (name, value) VALUES (?1, x'ff')";
        self.db.execute(sql, [name]).unwrap();
    }
}
