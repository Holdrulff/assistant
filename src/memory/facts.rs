use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::Memory;
use crate::contacts::Person;

const MAX_TEXT: usize = 300;
const MAX_FACTS: u32 = 200;
/// How much of each message a search shows.
const MAX_FOUND: usize = 500;

/// Something worth knowing in every conversation with a person.
#[derive(Clone, Debug, PartialEq)]
pub struct Fact {
    pub id: i64,
    pub kind: String,
    pub text: String,
    /// Local date, with or without time. Only events have one.
    pub due: Option<String>,
}

/// A fact on its way in. The model writes these, so everything is checked.
#[derive(Default)]
pub struct NewFact {
    pub kind: String,
    pub text: String,
    pub due: Option<String>,
    pub replaces: Option<i64>,
}

const FACT: &str = "id, kind, text, due";

fn read_fact(row: &Row) -> rusqlite::Result<Fact> {
    Ok(Fact {
        id: row.get(0)?,
        kind: row.get(1)?,
        text: row.get(2)?,
        due: row.get(3)?,
    })
}

pub(super) fn create_tables(db: &Connection) -> Result<()> {
    db.execute_batch(
        // AUTOINCREMENT: an erased number never comes back meaning something else.
        "CREATE TABLE IF NOT EXISTS facts (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             person TEXT NOT NULL,
             kind TEXT NOT NULL,
             text TEXT NOT NULL,
             due TEXT,
             created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
             replaced_by INTEGER
         );",
    )?;
    add_search(db, "messages", "content")?;
    add_search(db, "facts", "text")
}

/// Full-text search over a column whose rows are only added and deleted, never edited.
fn add_search(db: &Connection, table: &str, column: &str) -> Result<()> {
    let index = format!("{table}_search");
    if db.table_exists(None, index.as_str())? {
        return Ok(());
    }
    // All or nothing: a half-made index would hide old rows forever.
    db.execute_batch(&format!(
        "BEGIN;
         CREATE VIRTUAL TABLE {index} USING fts5(
             {column}, content = '{table}', content_rowid = 'id',
             tokenize = 'unicode61 remove_diacritics 2');
         CREATE TRIGGER {index}_add AFTER INSERT ON {table} BEGIN
             INSERT INTO {index} (rowid, {column}) VALUES (new.id, new.{column});
         END;
         CREATE TRIGGER {index}_delete AFTER DELETE ON {table} BEGIN
             INSERT INTO {index} ({index}, rowid, {column})
             VALUES ('delete', old.id, old.{column});
         END;
         INSERT INTO {index} ({index}) VALUES ('rebuild');
         COMMIT;"
    ))?;
    Ok(())
}

/// Turns free text into a safe search for any of its words. SQLite knows no Portuguese
/// plurals or verb endings, so longer words are matched by how they start.
fn search_terms(query: &str) -> String {
    let words = query.split(|c: char| !c.is_alphanumeric());
    let terms = words.filter(|word| word.chars().count() > 1).map(|word| {
        let length = word.chars().count();
        let kept = if length > 5 { length - 2 } else { length };
        let start: String = word.chars().take(kept).collect();
        format!("\"{start}\"*")
    });
    terms.take(12).collect::<Vec<_>>().join(" OR ")
}

impl Memory {
    /// Saves a fact and returns its number. The same fact twice is saved once.
    pub fn remember(&mut self, person: &Person, fact: &NewFact) -> Result<i64> {
        // One line each, so a fact cannot pass for another part of the prompt.
        let text = fact.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() || text.chars().count() > MAX_TEXT {
            bail!("text must have 1 to {MAX_TEXT} characters");
        }
        match (fact.kind.as_str(), &fact.due) {
            ("event", Some(due)) => self.check_date(due)?,
            ("event", None) => bail!("an event needs a due date"),
            ("profile" | "preference", None) => {}
            ("profile" | "preference", Some(_)) => bail!("only an event has a due date"),
            _ => bail!("kind must be profile, preference or event"),
        }

        let tx = self.db.transaction()?;
        let same: Option<i64> = tx
            .query_row(
                "SELECT id FROM facts WHERE person = ?1 AND kind = ?2 AND text = ?3 AND due IS ?4
                 AND replaced_by IS NULL",
                params![person.key(), fact.kind, text, fact.due],
                |row| row.get(0),
            )
            .optional()?;
        let id = match same {
            Some(id) => id,
            None => {
                tx.execute(
                    "INSERT INTO facts (person, kind, text, due) VALUES (?1, ?2, ?3, ?4)",
                    params![person.key(), fact.kind, text, fact.due],
                )?;
                tx.last_insert_rowid()
            }
        };
        if let Some(old) = fact.replaces.filter(|old| *old != id) {
            let replaced = tx.execute(
                "UPDATE facts SET replaced_by = ?3
                 WHERE id = ?1 AND person = ?2 AND replaced_by IS NULL",
                params![old, person.key(), id],
            )?;
            if replaced == 0 {
                bail!("there is no fact #{old} to replace");
            }
        }
        let count: u32 = tx.query_row(
            "SELECT COUNT(*) FROM facts WHERE person = ?1 AND replaced_by IS NULL",
            [person.key()],
            |row| row.get(0),
        )?;
        if count > MAX_FACTS {
            bail!("memory is full: replace or forget a fact first");
        }
        tx.commit()?;
        Ok(id)
    }

    /// Accepts "2027-01-10" and "2027-01-10 14:30", and only real dates.
    fn check_date(&self, due: &str) -> Result<()> {
        let sql = "SELECT strftime('%Y-%m-%d', ?1) IS ?1 OR strftime('%Y-%m-%d %H:%M', ?1) IS ?1";
        let valid: bool = self.db.query_row(sql, [due], |row| row.get(0))?;
        if !valid {
            bail!("due must be a real date, like 2027-01-10 or 2027-01-10 14:30");
        }
        Ok(())
    }

    /// Everything known about a person, oldest first.
    pub fn facts(&self, person: &Person) -> Result<Vec<Fact>> {
        let mut query = self.db.prepare(&format!(
            "SELECT {FACT} FROM facts WHERE person = ?1 AND replaced_by IS NULL ORDER BY id"
        ))?;
        let rows = query.query_map([person.key()], read_fact)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The same, most useful first: how to answer, what is coming, then the newest.
    /// Past events are left to the search.
    pub fn useful_facts(&self, person: &Person, utc_offset: &str) -> Result<Vec<Fact>> {
        let mut query = self.db.prepare(&format!(
            "SELECT {FACT} FROM facts
             WHERE person = ?1 AND replaced_by IS NULL
                 AND (due IS NULL OR due >= date('now', ?2))
             ORDER BY kind <> 'preference', due IS NULL, due, id DESC"
        ))?;
        let rows = query.query_map([person.key(), utc_offset], read_fact)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Erases a fact and the older versions it replaced. Returns whether there was one.
    pub fn forget_fact(&self, person: &Person, id: i64) -> Result<bool> {
        let sql = "WITH RECURSIVE versions (id) AS (
                       SELECT id FROM facts WHERE id = ?1 AND person = ?2
                       UNION SELECT facts.id FROM facts
                           JOIN versions ON facts.replaced_by = versions.id
                   )
                   DELETE FROM facts WHERE id IN versions";
        Ok(self.db.execute(sql, params![id, person.key()])? > 0)
    }

    /// Erases everything known about a person. Returns how many facts there were.
    pub fn forget_facts(&self, person: &Person) -> Result<usize> {
        let count = self.facts(person)?.len();
        self.db
            .execute("DELETE FROM facts WHERE person = ?1", [person.key()])?;
        Ok(count)
    }

    /// Looks in a person's facts, old ones too, and then in their whole conversation.
    /// Best matches first, each on its own line with its date.
    pub fn search(&self, person: &Person, query: &str, utc_offset: &str) -> Result<Vec<String>> {
        let terms = search_terms(query);
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let facts = "SELECT 'fact, saved ' || date(created_at, ?3)
                 || CASE WHEN due IS NULL THEN '' ELSE ', for ' || due END
                 || CASE WHEN replaced_by IS NULL THEN '' ELSE ', no longer true' END,
                 facts.text
             FROM facts_search JOIN facts ON facts.id = facts_search.rowid
             WHERE facts_search MATCH ?1 AND person = ?2 ORDER BY rank LIMIT 5";
        let messages = "SELECT strftime('%Y-%m-%d %H:%M', created_at, ?3) || ', ' || role,
                 messages.content
             FROM messages_search JOIN messages ON messages.id = messages_search.rowid
             WHERE messages_search MATCH ?1 AND person = ?2 ORDER BY rank LIMIT 8";
        let mut found = Vec::new();
        for sql in [facts, messages] {
            let mut query = self.db.prepare(sql)?;
            let rows = query.query_map(params![terms, person.key(), utc_offset], |row| {
                let (about, text): (String, String) = (row.get(0)?, row.get(1)?);
                let text: String = text.chars().take(MAX_FOUND).collect();
                Ok(format!("[{about}] {text}"))
            })?;
            for row in rows {
                found.push(row?);
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contacts::tests::contact;
    use crate::inbox::tests::TempDb;

    const ZONE: &str = "-03:00";

    fn memory() -> Memory {
        Memory::open(":memory:").unwrap()
    }

    fn fact(kind: &str, text: &str) -> NewFact {
        NewFact {
            kind: kind.into(),
            text: text.into(),
            ..Default::default()
        }
    }

    fn event(text: &str, due: &str) -> NewFact {
        NewFact {
            due: Some(due.into()),
            ..fact("event", text)
        }
    }

    fn texts(facts: Vec<Fact>) -> Vec<String> {
        facts.into_iter().map(|fact| fact.text).collect()
    }

    fn ana() -> Person {
        contact("5511911112222", "Ana")
    }

    #[test]
    fn people_never_reach_each_others_memory() {
        let mut m = memory();
        let mine = m
            .remember(&Person::Owner, &fact("profile", "owner secret"))
            .unwrap();
        m.save_turn(&Person::Owner, "secret talk", "ok").unwrap();
        assert!(m.facts(&ana()).unwrap().is_empty());
        assert!(m.useful_facts(&ana(), ZONE).unwrap().is_empty());
        assert!(m.search(&ana(), "secret", ZONE).unwrap().is_empty());
        assert!(!m.forget_fact(&ana(), mine).unwrap());
        assert_eq!(m.forget_facts(&ana()).unwrap(), 0);
        let steal = NewFact {
            replaces: Some(mine),
            ..fact("profile", "mine now")
        };
        assert!(m.remember(&ana(), &steal).is_err());
        assert_eq!(texts(m.facts(&Person::Owner).unwrap()), ["owner secret"]);
        assert_eq!(m.search(&Person::Owner, "secret", ZONE).unwrap().len(), 2);
    }

    #[test]
    fn replaced_fact_leaves_the_prompt_but_can_be_found() {
        let mut m = memory();
        let old = m
            .remember(&Person::Owner, &fact("profile", "Lives in Recife"))
            .unwrap();
        let moved = NewFact {
            replaces: Some(old),
            ..fact("profile", "Lives in Curitiba")
        };
        let new = m.remember(&Person::Owner, &moved).unwrap();
        assert_eq!(
            texts(m.facts(&Person::Owner).unwrap()),
            ["Lives in Curitiba"]
        );
        let found = m.search(&Person::Owner, "recife", ZONE).unwrap();
        assert!(found[0].contains("no longer true"), "{found:?}");
        // It cannot be replaced twice.
        assert!(m.remember(&Person::Owner, &moved).is_err());
        assert_eq!(m.facts(&Person::Owner).unwrap().len(), 1);

        // Forgetting must not leave the old version behind.
        assert!(m.forget_fact(&Person::Owner, new).unwrap());
        assert!(m.search(&Person::Owner, "lives", ZONE).unwrap().is_empty());
    }

    #[test]
    fn repeated_fact_enters_once() {
        let mut m = memory();
        let first = m.remember(&Person::Owner, &fact("profile", "Likes tea"));
        let again = m.remember(&Person::Owner, &fact("profile", " Likes  tea\n"));
        assert_eq!(first.unwrap(), again.unwrap());
        assert_eq!(m.facts(&Person::Owner).unwrap().len(), 1);
    }

    #[test]
    fn replacing_with_a_known_fact_still_ends_the_old_one() {
        let mut m = memory();
        let old = m.remember(&Person::Owner, &fact("profile", "Likes tea"));
        m.remember(&Person::Owner, &fact("profile", "Likes coffee"))
            .unwrap();
        let swap = NewFact {
            replaces: Some(old.unwrap()),
            ..fact("profile", "Likes coffee")
        };
        m.remember(&Person::Owner, &swap).unwrap();
        assert_eq!(texts(m.facts(&Person::Owner).unwrap()), ["Likes coffee"]);
    }

    #[test]
    fn refuses_bad_facts() {
        let mut m = memory();
        let long = "x".repeat(MAX_TEXT + 1);
        for bad in [
            fact("secret", "a"),
            fact("profile", " "),
            fact("profile", &long),
            fact("event", "no date"),
            event("a", "tomorrow"),
            event("a", "now"),
            event("a", "2027-02-31"),
            event("a", "2027-01-10 25:00"),
        ] {
            assert!(m.remember(&Person::Owner, &bad).is_err(), "{}", bad.text);
        }
        assert!(m.facts(&Person::Owner).unwrap().is_empty());
        for due in ["2027-01-10", "2027-01-10 14:30"] {
            m.remember(&Person::Owner, &event("ok", due)).unwrap();
        }
    }

    #[test]
    fn memory_has_a_limit_per_person() {
        let mut m = memory();
        for n in 0..MAX_FACTS {
            let new = fact("profile", &format!("fact {n}"));
            m.remember(&Person::Owner, &new).unwrap();
        }
        let extra = fact("profile", "one more");
        assert!(m.remember(&Person::Owner, &extra).is_err());
        assert!(m.remember(&ana(), &extra).is_ok());
        let id = m.facts(&Person::Owner).unwrap()[0].id;
        let swap = NewFact {
            replaces: Some(id),
            ..extra
        };
        assert!(m.remember(&Person::Owner, &swap).is_ok());
    }

    #[test]
    fn useful_facts_start_with_how_to_answer_and_skip_the_past() {
        let mut m = memory();
        for new in [
            fact("profile", "Has a dog"),
            event("Old trip", "2020-01-01"),
            event("Later", "2999-02-01"),
            event("Sooner", "2999-01-01 10:00"),
            fact("preference", "Short answers"),
        ] {
            m.remember(&Person::Owner, &new).unwrap();
        }
        assert_eq!(
            texts(m.useful_facts(&Person::Owner, ZONE).unwrap()),
            ["Short answers", "Sooner", "Later", "Has a dog"]
        );
        assert_eq!(m.search(&Person::Owner, "trip", ZONE).unwrap().len(), 1);
    }

    #[test]
    fn today_still_counts() {
        let mut m = memory();
        let now = m.local_time(ZONE).unwrap();
        let today = now.split(' ').nth(1).unwrap();
        m.remember(&Person::Owner, &event("Dentist", today))
            .unwrap();
        assert_eq!(m.useful_facts(&Person::Owner, ZONE).unwrap().len(), 1);
    }

    #[test]
    fn search_ignores_accents_plurals_and_strange_input() {
        let mut m = memory();
        m.save_turn(&Person::Owner, "Marquei com o médico", "Anotado")
            .unwrap();
        for query in ["medico", "MÉDICOS", "médico \"AND (", "content:medico*"] {
            let found = m.search(&Person::Owner, query, ZONE).unwrap();
            assert_eq!(found.len(), 1, "{query}");
            assert!(found[0].contains("Marquei com o médico"));
        }
        for query in ["", "\"", "* -", "dentista"] {
            assert!(m.search(&Person::Owner, query, ZONE).unwrap().is_empty());
        }
    }

    #[test]
    fn forgetting_the_conversation_also_clears_the_search() {
        let mut m = memory();
        m.save_turn(&Person::Owner, "my secret", "ok").unwrap();
        m.save_turn(&ana(), "her secret", "ok").unwrap();
        m.remember(&Person::Owner, &fact("profile", "Likes tea"))
            .unwrap();
        m.forget(&Person::Owner).unwrap();
        assert!(m.search(&Person::Owner, "secret", ZONE).unwrap().is_empty());
        assert_eq!(m.search(&ana(), "secret", ZONE).unwrap().len(), 1);
        assert_eq!(m.facts(&Person::Owner).unwrap().len(), 1);
    }

    #[test]
    fn messages_from_before_the_search_can_be_found() {
        let file = TempDb::new("old-search");
        let old = rusqlite::Connection::open(&file.0).unwrap();
        old.execute_batch(
            "CREATE TABLE messages (id INTEGER PRIMARY KEY, role TEXT NOT NULL,
                 content TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
             INSERT INTO messages (role, content) VALUES ('user', 'old story');",
        )
        .unwrap();
        drop(old);
        for _ in 0..2 {
            let m = Memory::open(&file.0).unwrap();
            assert_eq!(m.search(&Person::Owner, "story", ZONE).unwrap().len(), 1);
            assert_eq!(m.recent(&Person::Owner, 10).unwrap().len(), 1);
        }
    }
}
