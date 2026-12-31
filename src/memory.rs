use anyhow::Result;
use rusqlite::{Connection, params};
use serde::Serialize;

/// One chat message, in the format the API expects.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Message {
    pub role: String,
    pub content: String,
}

impl Message {
    pub fn new(role: &str, content: &str) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
        }
    }
}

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
             );",
        )?;
        Ok(Self { db })
    }

    /// The last `limit` messages, oldest first.
    pub fn recent(&self, limit: u32) -> Result<Vec<Message>> {
        let mut query = self.db.prepare(
            "SELECT role, content FROM
                 (SELECT id, role, content FROM messages ORDER BY id DESC LIMIT ?1)
             ORDER BY id",
        )?;
        let rows = query.query_map([limit], |row| {
            Ok(Message {
                role: row.get(0)?,
                content: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Saves question and answer together: both or neither.
    pub fn save_turn(&mut self, question: &str, answer: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        for (role, content) in [("user", question), ("assistant", answer)] {
            tx.execute(
                "INSERT INTO messages (role, content) VALUES (?1, ?2)",
                [role, content],
            )?;
        }
        Ok(tx.commit()?)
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
