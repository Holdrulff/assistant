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

    /// Their chat on WhatsApp. The owner's is only known once they write.
    pub fn chat(&self) -> String {
        format!("{}@s.whatsapp.net", self.key())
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

/// Digits of a full number, with country and area code.
pub fn full_number(text: &str) -> Option<String> {
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    (10..=15).contains(&digits.len()).then_some(digits)
}

/// The words of a name, without case or accents.
fn plain(name: &str) -> Vec<String> {
    let letters = name.to_lowercase();
    let letters = letters.chars().map(|letter| match letter {
        'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        other => other,
    });
    let letters: String = letters.collect();
    letters.split_whitespace().map(String::from).collect()
}

/// Id of the entry that comes from the settings, not from the phone.
const CONFIGURED: &str = "settings";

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

    /// Does nothing when the entry is unknown.
    pub fn rename(&self, id: &str, name: &str) -> Result<()> {
        self.db()
            .execute("UPDATE contacts SET name = ?2 WHERE id = ?1", [id, name])?;
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        self.db()
            .execute("DELETE FROM contacts WHERE id = ?1", [id])?;
        Ok(())
    }

    /// The number from the settings. It wins over the address book, which may not have it.
    pub fn set_instinct(&self, phone: Option<&str>) -> Result<()> {
        match phone {
            Some(phone) => self.save(CONFIGURED, phone, "Instinct"),
            None => self.remove(CONFIGURED),
        }
    }

    /// Whether the phone's address book was never loaded.
    pub fn is_empty(&self) -> Result<bool> {
        let sql = "SELECT NOT EXISTS (SELECT 1 FROM contacts WHERE id <> ?1)";
        Ok(self.db().query_row(sql, [CONFIGURED], |row| row.get(0))?)
    }

    pub fn find(&self, phone: &str) -> Result<Option<Person>> {
        self.first("match_phone = ?1", &without_ninth_digit(phone))
    }

    pub fn instinct(&self) -> Result<Option<Person>> {
        self.first("LOWER(TRIM(name)) = ?1", "instinct")
    }

    /// People whose name is `name` or, without one, whose name has all of its words.
    /// Case and accents do not matter.
    pub fn named(&self, name: &str) -> Result<Vec<Person>> {
        let wanted = plain(name);
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let db = self.db();
        let mut query = db.prepare("SELECT phone, name FROM contacts GROUP BY match_phone")?;
        let rows = query.query_map([], |row| {
            Ok(Person::Contact {
                phone: row.get(0)?,
                name: row.get(1)?,
            })
        })?;
        let mut people = rows.collect::<Result<Vec<_>, _>>()?;
        if people.iter().any(|person| plain(person.name()) == wanted) {
            people.retain(|person| plain(person.name()) == wanted);
        } else {
            people.retain(|person| {
                let words = plain(person.name());
                wanted.iter().all(|word| words.contains(word))
            });
        }
        Ok(people)
    }

    fn first(&self, condition: &str, value: &str) -> Result<Option<Person>> {
        let sql = format!(
            "SELECT phone, name FROM contacts WHERE {condition} ORDER BY id <> ?2, id LIMIT 1"
        );
        let found = self.db().query_row(&sql, [value, CONFIGURED], |row| {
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
    fn finds_people_by_name() {
        let book = Contacts::open(":memory:").unwrap();
        for (id, phone, name) in [
            ("a", "1", "Ana"),
            ("b", "2", "Ana Paula"),
            ("c", "3", "José da Silva"),
            ("d", "4", "Mariana"),
            ("e", "3", "José da Silva"),
        ] {
            book.save(id, phone, name).unwrap();
        }
        let named = |name: &str| -> Vec<String> {
            let found = book.named(name).unwrap();
            found.iter().map(|p| p.key().to_string()).collect()
        };
        assert_eq!(named(" ANA "), ["1"]);
        assert_eq!(named("paula"), ["2"]);
        assert_eq!(named("jose"), ["3"]);
        assert_eq!(named("José Silva"), ["3"]);
        assert!(named("Bia").is_empty());
        assert!(named("").is_empty());
        book.save("f", "5", "Ana Lima").unwrap();
        book.remove("a").unwrap();
        assert_eq!(named("ana").len(), 2);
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
    fn configured_instinct_wins_over_the_address_book() {
        let book = Contacts::open(":memory:").unwrap();
        book.set_instinct(Some("14155550100")).unwrap();
        // The phone's address book must still be loaded.
        assert!(book.is_empty().unwrap());
        book.save("14155550100@s.whatsapp.net", "14155550100", "Travel bot")
            .unwrap();
        book.save("b", "2", "Instinct").unwrap();
        assert!(book.find("14155550100").unwrap().unwrap().is_instinct());
        assert_eq!(book.instinct().unwrap().unwrap().key(), "14155550100");

        book.set_instinct(None).unwrap();
        assert!(!book.find("14155550100").unwrap().unwrap().is_instinct());
        assert_eq!(book.instinct().unwrap().unwrap().key(), "2");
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
