use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

/// Who a message came from. Strangers never become a `Person`.
#[derive(Clone, Debug, PartialEq)]
pub enum Person {
    Owner,
    Contact { phone: String, name: String },
}

impl Person {
    /// Separates one person's data from another's in the database.
    pub fn key(&self) -> &str {
        match self {
            Person::Owner => "owner",
            Person::Contact { phone, .. } => phone,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Person::Owner => "",
            Person::Contact { name, .. } => name,
        }
    }

    pub fn from_columns(key: String, name: String) -> Self {
        if key == Person::Owner.key() {
            Person::Owner
        } else {
            Person::Contact { phone: key, name }
        }
    }

    /// Instinct is another AI assistant. Its messages go to the owner, never to our model.
    pub fn is_instinct(&self) -> bool {
        self.name().trim().eq_ignore_ascii_case("instinct")
    }
}

/// WhatsApp still knows many Brazilian mobiles by the old number, without the extra 9.
pub fn without_ninth_digit(phone: &str) -> String {
    match phone.strip_prefix("55") {
        Some(rest) if rest.len() == 11 && rest.as_bytes()[2] == b'9' => {
            format!("55{}{}", &rest[..2], &rest[3..])
        }
        _ => phone.into(),
    }
}

/// A copy of the address book on the bot's phone.
pub struct Contacts {
    db: Mutex<Connection>,
}

impl Contacts {
    pub fn open(path: &str) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS contacts (
                 id TEXT PRIMARY KEY,
                 phone TEXT NOT NULL,
                 match_phone TEXT NOT NULL,
                 name TEXT NOT NULL
             );",
        )?;
        Ok(Self { db: Mutex::new(db) })
    }

    /// `id` is WhatsApp's own id for the entry. A removal carries only that.
    pub fn save(&self, id: &str, phone: &str, name: &str) -> Result<()> {
        self.db().execute(
            "INSERT OR REPLACE INTO contacts (id, phone, match_phone, name) VALUES (?1, ?2, ?3, ?4)",
            params![id, phone, without_ninth_digit(phone), name],
        )?;
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        self.db()
            .execute("DELETE FROM contacts WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn is_empty(&self) -> Result<bool> {
        let sql = "SELECT NOT EXISTS (SELECT 1 FROM contacts)";
        Ok(self.db().query_row(sql, [], |row| row.get(0))?)
    }

    pub fn find(&self, phone: &str) -> Result<Option<Person>> {
        self.first("match_phone = ?1", &without_ninth_digit(phone))
    }

    pub fn instinct(&self) -> Result<Option<Person>> {
        self.first("LOWER(TRIM(name)) = ?1", "instinct")
    }

    fn first(&self, condition: &str, value: &str) -> Result<Option<Person>> {
        let sql = format!("SELECT phone, name FROM contacts WHERE {condition} ORDER BY id LIMIT 1");
        let found = self.db().query_row(&sql, [value], |row| {
            Ok(Person::Contact {
                phone: row.get(0)?,
                name: row.get(1)?,
            })
        });
        Ok(found.optional()?)
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        // Every call is a single statement, so a panic elsewhere leaves nothing half done.
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn contact(phone: &str, name: &str) -> Person {
        Person::Contact {
            phone: phone.into(),
            name: name.into(),
        }
    }

    #[test]
    fn finds_only_saved_people() {
        let book = Contacts::open(":memory:").unwrap();
        assert!(book.is_empty().unwrap());
        book.save("a", "5511911112222", "Ana").unwrap();
        assert!(!book.is_empty().unwrap());
        let ana = Some(contact("5511911112222", "Ana"));
        assert_eq!(book.find("5511911112222").unwrap(), ana);
        assert_eq!(book.find("551111112222").unwrap(), ana);
        assert_eq!(book.find("5511911113333").unwrap(), None);
    }

    #[test]
    fn rename_and_removal_follow_the_phone() {
        let book = Contacts::open(":memory:").unwrap();
        book.save("a", "14155550100", "Bob").unwrap();
        book.save("a", "14155550100", "Bobby").unwrap();
        assert_eq!(book.find("14155550100").unwrap().unwrap().name(), "Bobby");
        book.remove("a").unwrap();
        assert_eq!(book.find("14155550100").unwrap(), None);
    }

    #[test]
    fn finds_instinct_by_its_exact_name() {
        let book = Contacts::open(":memory:").unwrap();
        book.save("a", "1", "Instinct fan").unwrap();
        assert_eq!(book.instinct().unwrap(), None);
        book.save("b", "2", " instinct ").unwrap();
        let found = book.instinct().unwrap().unwrap();
        assert_eq!(found.key(), "2");
        assert!(found.is_instinct());
        assert!(!contact("1", "Instinct fan").is_instinct());
        assert!(!Person::Owner.is_instinct());
    }
}
