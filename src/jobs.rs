//! What was made for each person, kept for some days so that it can be changed.

use anyhow::{Result, bail};
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};

use crate::contacts::Person;
use crate::documents::Document;

pub const MAKE: &str = "make";
pub const KEEP: &str = "keep_job";

/// Its name and what is in it.
pub type NamedFile = (String, Vec<u8>);

const DAY: i64 = 24 * 60 * 60;
/// How long a job is kept after its last use, when nobody chose.
const USUAL_DAYS: i64 = 3;
/// The most that the owner, or a contact, may choose.
const MAX_DAYS: i64 = 365;
const MAX_CONTACT_DAYS: i64 = 30;

/// For each person.
const MAX_JOBS: usize = 20;
/// What goes back into the folder has to fit there.
const MAX_SIZE: i64 = 60 * 1024 * 1024;
const MAX_TITLE: usize = 60;
const MAX_TASK: i64 = 12_000;
const MAX_SHOWN: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Working,
    /// On its way to the chat. Found after a restart, it means "maybe sent".
    Sending,
    /// Stopped with a question.
    Asks,
    Done,
    Failed,
}

impl State {
    const ALL: [Self; 5] = [
        Self::Working,
        Self::Sending,
        Self::Asks,
        Self::Done,
        Self::Failed,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Sending => "sending",
            Self::Asks => "asks",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

impl FromSql for State {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let name = value.as_str()?;
        let found = Self::ALL.into_iter().find(|state| state.name() == name);
        found.ok_or(FromSqlError::InvalidType)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: i64,
    pub person: Person,
    pub title: String,
    pub state: State,
    /// What the maker asked, when it stopped with a question.
    pub question: String,
    pub expires_at: i64,
    /// Number of the notice that its time is ending, or 0.
    pub warned: i64,
}

const COLUMNS: &str = "id, person, name, title, state, question, expires_at, warned";

fn read_job(row: &Row) -> rusqlite::Result<Job> {
    Ok(Job {
        id: row.get(0)?,
        person: Person::from_columns(row.get(1)?, row.get(2)?),
        title: row.get(3)?,
        state: row.get(4)?,
        question: row.get(5)?,
        expires_at: row.get(6)?,
        warned: row.get(7)?,
    })
}

/// In a database of its own, which keeps nothing of what was erased.
pub struct Jobs {
    db: Connection,
}

impl Jobs {
    pub fn open(path: &str) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA auto_vacuum = FULL;
             PRAGMA secure_delete = ON;
             PRAGMA foreign_keys = ON;
             -- AUTOINCREMENT: an old number must not change something new.
             CREATE TABLE IF NOT EXISTS jobs (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 person TEXT NOT NULL,
                 name TEXT NOT NULL,
                 title TEXT NOT NULL,
                 state TEXT NOT NULL,
                 -- Everything that was asked, for whoever goes on with it.
                 task TEXT NOT NULL DEFAULT '',
                 question TEXT NOT NULL DEFAULT '',
                 -- What made the files, for the next change.
                 script TEXT NOT NULL DEFAULT '',
                 used_at INTEGER NOT NULL,
                 expires_at INTEGER NOT NULL,
                 warned INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS files (
                 job INTEGER NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
                 name TEXT NOT NULL,
                 bytes BLOB NOT NULL,
                 PRIMARY KEY (job, name)
             );",
        )?;
        Ok(Self { db })
    }

    /// Begins a new one, with the files that it starts from. Returns its number.
    pub fn begin(&self, person: &Person, title: &str, files: &[Document], now: i64) -> Result<i64> {
        self.check_free(person)?;
        if self.of(person)?.len() >= MAX_JOBS {
            bail!(
                "there are already {MAX_JOBS} jobs kept: they have to erase one with /jobs first"
            );
        }
        check_size(0, files)?;
        let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ");
        let title: String = title.chars().take(MAX_TITLE).collect();
        if title.is_empty() {
            bail!("send a title");
        }
        let sql = "INSERT INTO jobs (person, name, title, state, used_at, expires_at)
                   VALUES (?1, ?2, ?3, 'working', ?4, ?5) RETURNING id";
        let values = params![
            person.key(),
            person.name(),
            title,
            now,
            now + USUAL_DAYS * DAY
        ];
        let id = self.db.query_row(sql, values, |row| row.get(0))?;
        self.save_files(id, files)?;
        Ok(id)
    }

    /// Goes on with an earlier one, with these files too. Returns it as it was.
    pub fn resume(&self, person: &Person, id: i64, files: &[Document], now: i64) -> Result<Job> {
        let before = self.find(person, id)?;
        self.check_free(person)?;
        let sql = "SELECT COALESCE(SUM(LENGTH(bytes)), 0) FROM files WHERE job = ?1";
        check_size(self.db.query_row(sql, [id], |row| row.get(0))?, files)?;
        self.save_files(id, files)?;
        self.db.execute(
            "UPDATE jobs SET state = 'working', question = '', used_at = ?2, warned = 0,
                 expires_at = MAX(expires_at, ?3) WHERE id = ?1",
            [id, now, now + USUAL_DAYS * DAY],
        )?;
        Ok(before)
    }

    /// Adds to what was asked. Returns all of it, without the oldest part if it is too long.
    pub fn add_to_task(&self, id: i64, text: &str) -> Result<String> {
        let sql = "UPDATE jobs SET task = TRIM(SUBSTR(task || char(10, 10) || ?2, -?3), char(10))
                   WHERE id = ?1 RETURNING task";
        let values = params![id, text, MAX_TASK];
        Ok(self.db.query_row(sql, values, |row| row.get(0))?)
    }

    fn check_free(&self, person: &Person) -> Result<()> {
        if let Some(job) = self.working(person)? {
            bail!("job #{job} is still going: only one at a time for each person");
        }
        Ok(())
    }

    /// The one that is being made for this person.
    pub fn working(&self, person: &Person) -> Result<Option<i64>> {
        let sql = "SELECT id FROM jobs WHERE person = ?1 AND state IN ('working', 'sending')";
        let found = self.db.query_row(sql, [person.key()], |row| row.get(0));
        Ok(found.optional()?)
    }

    fn save_files(&self, id: i64, files: &[Document]) -> Result<()> {
        let sql = "INSERT OR REPLACE INTO files (job, name, bytes) VALUES (?1, ?2, ?3)";
        for file in files {
            self.db.execute(sql, params![id, file.name, file.bytes])?;
        }
        Ok(())
    }

    /// The names of its files.
    pub fn names(&self, person: &Person, id: i64) -> Result<Vec<String>> {
        self.find(person, id)?;
        let mut query = self.db.prepare("SELECT name FROM files WHERE job = ?1")?;
        let names = query.query_map([id], |row| row.get(0))?;
        Ok(names.collect::<Result<_, _>>()?)
    }

    /// Everything that the maker needs to go on: the files and the last script.
    pub fn open_folder(&self, id: i64) -> Result<(Vec<NamedFile>, String)> {
        let mut query = self
            .db
            .prepare("SELECT name, bytes FROM files WHERE job = ?1")?;
        let files = query.query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let files = files.collect::<Result<_, _>>()?;
        let sql = "SELECT script FROM jobs WHERE id = ?1";
        Ok((files, self.db.query_row(sql, [id], |row| row.get(0))?))
    }

    /// Takes note of how it ended. Returns it, or nothing if it was erased or
    /// stopped meanwhile.
    pub fn end(
        &self,
        id: i64,
        state: State,
        question: &str,
        script: &str,
        files: &[Document],
    ) -> Result<Option<Job>> {
        let changed = self.db.execute(
            "UPDATE jobs SET state = ?2, question = ?3,
                 script = CASE ?4 WHEN '' THEN script ELSE ?4 END
             WHERE id = ?1 AND state = 'working'",
            params![id, state.name(), question, script],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.save_files(id, files)?;
        // So that it can still go on. What they sent is the last to go.
        let sql = "DELETE FROM files WHERE rowid = (
                       SELECT rowid FROM files WHERE job = ?1
                       ORDER BY name GLOB 'file[0-9]*', rowid LIMIT 1)
                   AND (SELECT SUM(LENGTH(bytes)) FROM files WHERE job = ?1) > ?2";
        while self.db.execute(sql, [id, MAX_SIZE])? > 0 {}
        self.by_id(id)
    }

    /// Its files left, whether they arrived or not.
    pub fn arrived(&self, id: i64) -> Result<()> {
        let sql = "UPDATE jobs SET state = 'done' WHERE id = ?1 AND state = 'sending'";
        self.db.execute(sql, [id])?;
        Ok(())
    }

    fn by_id(&self, id: i64) -> Result<Option<Job>> {
        let sql = format!("SELECT {COLUMNS} FROM jobs WHERE id = ?1");
        Ok(self.db.query_row(&sql, [id], read_job).optional()?)
    }

    /// The jobs of this person, newest first.
    pub fn of(&self, person: &Person) -> Result<Vec<Job>> {
        self.list("person = ?1 ORDER BY id DESC", person.key())
    }

    fn list(&self, filter: &str, value: impl rusqlite::ToSql) -> Result<Vec<Job>> {
        let sql = format!("SELECT {COLUMNS} FROM jobs WHERE {filter}");
        let mut query = self.db.prepare(&sql)?;
        let rows = query.query_map([value], read_job)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Another person's job is as if it did not exist.
    fn find(&self, person: &Person, id: i64) -> Result<Job> {
        match self
            .by_id(id)?
            .filter(|job| job.person.key() == person.key())
        {
            Some(job) => Ok(job),
            None => bail!("there is no job #{id}"),
        }
    }

    /// Keeps it for this many days from now. Returns until when.
    pub fn keep(&self, person: &Person, id: i64, days: i64, now: i64) -> Result<i64> {
        self.find(person, id)?;
        let most = match person {
            Person::Owner => MAX_DAYS,
            Person::Contact { .. } => MAX_CONTACT_DAYS,
        };
        if !(1..=most).contains(&days) {
            bail!("it can be kept for 1 to {most} days");
        }
        let end = now + days * DAY;
        let sql = "UPDATE jobs SET used_at = ?2, expires_at = ?3, warned = 0 WHERE id = ?1";
        self.db.execute(sql, [id, now, end])?;
        Ok(end)
    }

    /// Returns whether there was one to erase.
    pub fn erase(&self, person: &Person, id: i64) -> Result<bool> {
        let sql = "DELETE FROM jobs WHERE person = ?1 AND id = ?2";
        Ok(self.db.execute(sql, params![person.key(), id])? > 0)
    }

    pub fn erase_all(&self, person: &Person) -> Result<usize> {
        let sql = "DELETE FROM jobs WHERE person = ?1";
        Ok(self.db.execute(sql, [person.key()])?)
    }

    /// The owner's jobs that end soon and that they were not told about: within a day, or the
    /// last third of a shorter time. If the bot was off, they still get that long to answer.
    pub fn ending(&self, now: i64) -> Result<Vec<Job>> {
        let sql = "person = 'owner' AND warned = 0 AND state NOT IN ('working', 'sending')
                   AND expires_at - MIN(86400, (expires_at - used_at) / 3) <= ?1";
        let mut jobs = self.list(sql, now)?;
        for job in &mut jobs {
            let sql = "SELECT MAX(expires_at, ?2 + MIN(86400, (expires_at - used_at) / 3))
                       FROM jobs WHERE id = ?1";
            job.expires_at = self.db.query_row(sql, [job.id, now], |row| row.get(0))?;
        }
        Ok(jobs)
    }

    /// This notice says that it ends, and when.
    pub fn warned(&self, job: &Job, notice: i64) -> Result<()> {
        let sql = "UPDATE jobs SET warned = ?2, expires_at = ?3 WHERE id = ?1";
        self.db.execute(sql, [job.id, notice, job.expires_at])?;
        Ok(())
    }

    /// The owner's jobs whose time is over, after a notice.
    pub fn over(&self, now: i64) -> Result<Vec<Job>> {
        let sql = "person = 'owner' AND warned > 0 AND expires_at <= ?1
                   AND state NOT IN ('working', 'sending')";
        self.list(sql, now)
    }

    /// The notice did not arrive: they need another one.
    pub fn not_warned(&self, id: i64) -> Result<()> {
        let sql = "UPDATE jobs SET warned = 0 WHERE id = ?1";
        self.db.execute(sql, [id])?;
        Ok(())
    }

    /// Erases the contacts' jobs whose time is over.
    pub fn erase_old(&self, now: i64) -> Result<usize> {
        let sql = "DELETE FROM jobs WHERE expires_at <= ?1 AND person <> 'owner'
                   AND state NOT IN ('working', 'sending')";
        Ok(self.db.execute(sql, [now])?)
    }

    /// Ends what a restart cut, and returns it as it was.
    pub fn recover(&self) -> Result<Vec<Job>> {
        let cut = self.list("state IN ('working', 'sending') AND ?1 = ?1", 0)?;
        self.db.execute_batch(
            "UPDATE jobs SET state = 'failed' WHERE state = 'working';
             UPDATE jobs SET state = 'done' WHERE state = 'sending';",
        )?;
        Ok(cut)
    }
}

/// Which of the files that they sent this is, by the name that we give them.
pub fn sent_number(name: &str) -> Option<usize> {
    name.strip_prefix("file")?.split_once('.')?.0.parse().ok()
}

fn check_size(kept: i64, files: &[Document]) -> Result<()> {
    let more: i64 = files.iter().map(|file| file.bytes.len() as i64).sum();
    if kept + more > MAX_SIZE {
        bail!("there are too many files for one job: start a new one, with fewer");
    }
    Ok(())
}

/// What the model of the conversation may ask for.
pub fn definitions() -> [Value; 2] {
    [
        json!({ "type": "function", "function": {
            "name": MAKE,
            "description": "Have files made by a helper that writes and runs code: spreadsheets, \
                            charts, PDF with tables, converted or cleaned files, small programs, \
                            and sums over a file they sent. Also to change something that it \
                            made before, as in \"now put a chart in it\": then job is its \
                            number. It works beside you, and the program sends the result to this chat.",
            "parameters": {
                "type": "object",
                "properties": {
                    "task": {
                        "type": "string",
                        "description": "Everything it needs, in the person's language: the helper \
                                        sees nothing of this conversation. Put in all the numbers \
                                        and names, and the type of file: a spreadsheet is xlsx, \
                                        unless they said csv.",
                    },
                    "title": {
                        "type": "string",
                        "description": "A short name for a new job, in the person's language.",
                    },
                    "job": {
                        "type": "integer",
                        "description": "Number of the earlier job that this is about: to change it, \
                                        to add to it, to send it again or to answer its \
                                        question. Leave it out for something new.",
                    },
                    "with_files": {
                        "type": "boolean",
                        "description": "Whether it needs the files that they have just sent. It \
                                        opens them itself: do not read them first.",
                    },
                },
                "required": ["task"],
            },
        }}),
        json!({ "type": "function", "function": {
            "name": KEEP,
            "description": "Keep a job for some days from now. Only when they ask, and with the \
                            number of days that they chose: if they did not say it, ask.",
            "parameters": {
                "type": "object",
                "properties": {
                    "job": { "type": "integer", "description": "Its number." },
                    "days": { "type": "integer" },
                },
                "required": ["job", "days"],
            },
        }}),
    ]
}

/// The newest ones, for the prompt and for the list. `when` writes a time.
pub fn describe(jobs: &[Job], when: impl Fn(i64) -> Result<String>) -> Result<String> {
    let mut text = String::new();
    for job in jobs.iter().take(MAX_SHOWN) {
        let state = match job.state {
            State::Working | State::Sending => "being made now".into(),
            // Not the question: a file may have written it, and this goes among our orders.
            State::Asks => "waits for their answer".into(),
            State::Done => format!("done, kept until {}", when(job.expires_at)?),
            State::Failed => format!("not done, kept until {}", when(job.expires_at)?),
        };
        let warned = match job.warned {
            0 => "",
            _ => " (they were told that it ends, and may answer with how many more days)",
        };
        text += &format!("\n#{} {}: {state}{warned}", job.id, job.title);
    }
    if jobs.len() > MAX_SHOWN {
        text += &format!("\n(and {} older)", jobs.len() - MAX_SHOWN);
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::tests::{TempDb, written};

    fn ana() -> Person {
        Person::from_columns("1".into(), "Ana".into())
    }

    fn file(name: &str, text: &str) -> Document {
        Document {
            name: name.into(),
            mime: "",
            bytes: text.into(),
        }
    }

    fn jobs() -> Jobs {
        Jobs::open(":memory:").unwrap()
    }

    fn done(jobs: &Jobs, person: &Person, now: i64) -> i64 {
        let id = jobs.begin(person, "Trip", &[], now).unwrap();
        jobs.end(id, State::Done, "", "script", &[file("a.csv", "1")])
            .unwrap();
        id
    }

    fn warn(jobs: &Jobs, now: i64) -> Vec<Job> {
        let ending = jobs.ending(now).unwrap();
        ending.iter().for_each(|job| jobs.warned(job, 1).unwrap());
        ending
    }

    /// As when every notice arrived.
    fn erase_old(jobs: &Jobs, now: i64) -> usize {
        let over = jobs.over(now).unwrap();
        for job in &over {
            assert!(jobs.erase(&job.person, job.id).unwrap());
        }
        over.len() + jobs.erase_old(now).unwrap()
    }

    #[test]
    fn what_was_asked_grows_and_keeps_the_newest() {
        let jobs = jobs();
        let id = jobs.begin(&Person::Owner, "a", &[], 0).unwrap();
        assert_eq!(jobs.add_to_task(id, "first").unwrap(), "first");
        assert_eq!(jobs.add_to_task(id, "then").unwrap(), "first\n\nthen");
        let long = jobs
            .add_to_task(id, &"é".repeat(MAX_TASK as usize))
            .unwrap();
        assert!(!long.contains("first") && long.chars().count() == MAX_TASK as usize);
    }

    #[test]
    fn a_job_goes_on_with_its_files_and_its_script() {
        let jobs = jobs();
        let id = jobs
            .begin(
                &Person::Owner,
                " Trip \n costs ",
                &[file("file1.csv", "x")],
                0,
            )
            .unwrap();
        let made = [file("a.xlsx", "old")];
        let job = jobs.end(id, State::Done, "", "print(1)", &made).unwrap();
        assert_eq!(job.unwrap().title, "Trip costs");
        jobs.resume(&Person::Owner, id, &[file("file2.csv", "y")], 5)
            .unwrap();
        let (files, script) = jobs.open_folder(id).unwrap();
        let names: Vec<_> = files.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["a.xlsx", "file1.csv", "file2.csv"]);
        assert_eq!(script, "print(1)");
        // A failed change loses nothing of before.
        jobs.end(id, State::Failed, "", "", &[]).unwrap();
        assert_eq!(jobs.open_folder(id).unwrap().1, "print(1)");
    }

    #[test]
    fn one_at_a_time_for_each_person() {
        let jobs = jobs();
        jobs.begin(&Person::Owner, "a", &[], 0).unwrap();
        assert!(jobs.begin(&Person::Owner, "b", &[], 0).is_err());
        jobs.begin(&ana(), "c", &[], 0).unwrap();
    }

    #[test]
    fn nobody_reaches_the_job_of_someone_else() {
        let jobs = jobs();
        let id = done(&jobs, &Person::Owner, 0);
        assert!(jobs.of(&ana()).unwrap().is_empty());
        assert!(jobs.resume(&ana(), id, &[], 0).is_err());
        assert!(jobs.keep(&ana(), id, 5, 0).is_err());
        assert!(!jobs.erase(&ana(), id).unwrap());
        assert_eq!(jobs.erase_all(&ana()).unwrap(), 0);
        assert_eq!(jobs.of(&Person::Owner).unwrap().len(), 1);
    }

    #[test]
    fn the_owner_is_warned_a_day_before_and_only_once() {
        let jobs = jobs();
        let id = done(&jobs, &Person::Owner, 0);
        assert!(warn(&jobs, 2 * DAY - 1).is_empty());
        let ending = warn(&jobs, 2 * DAY);
        assert_eq!((ending[0].id, ending[0].expires_at), (id, 3 * DAY));
        assert!(warn(&jobs, 2 * DAY + 1).is_empty());
        assert_eq!(erase_old(&jobs, 3 * DAY - 1), 0);
        assert_eq!(erase_old(&jobs, 3 * DAY), 1);
        assert!(jobs.open_folder(id).is_err());
    }

    #[test]
    fn keeping_it_longer_counts_from_now_and_warns_again() {
        let jobs = jobs();
        let id = done(&jobs, &Person::Owner, 0);
        warn(&jobs, 2 * DAY);
        let end = jobs.keep(&Person::Owner, id, 10, 2 * DAY).unwrap();
        assert_eq!(end, 12 * DAY);
        assert_eq!(erase_old(&jobs, 5 * DAY), 0);
        assert_eq!(warn(&jobs, 11 * DAY).len(), 1);
        // For one day, the warning does not come right away.
        jobs.keep(&Person::Owner, id, 1, 20 * DAY).unwrap();
        assert!(warn(&jobs, 20 * DAY + 1).is_empty());
        assert_eq!(warn(&jobs, 20 * DAY + DAY * 2 / 3).len(), 1);
        for days in [0, -1, 366] {
            assert!(jobs.keep(&Person::Owner, id, days, 0).is_err());
        }
        let hers = done(&jobs, &ana(), 0);
        assert!(jobs.keep(&ana(), hers, 31, 0).is_err());
    }

    #[test]
    fn a_job_that_grew_too_much_loses_its_oldest_results() {
        let jobs = jobs();
        let id = jobs.begin(&Person::Owner, "a", &[], 0).unwrap();
        let big = |name: &str| Document {
            bytes: vec![0; MAX_SIZE as usize / 2],
            ..file(name, "")
        };
        for name in ["a.txt", "b.txt", "c.txt"] {
            jobs.end(id, State::Done, "", "", &[big(name)]).unwrap();
            jobs.resume(&Person::Owner, id, &[], 0).unwrap();
        }
        assert_eq!(jobs.names(&Person::Owner, id).unwrap(), ["b.txt", "c.txt"]);
    }

    #[test]
    fn what_was_stopped_does_not_come_back() {
        let jobs = jobs();
        let id = jobs.begin(&Person::Owner, "a", &[], 0).unwrap();
        jobs.end(id, State::Failed, "", "", &[]).unwrap();
        assert!(
            jobs.end(id, State::Done, "", "", &[file("a.txt", "x")])
                .unwrap()
                .is_none()
        );
        assert!(jobs.names(&Person::Owner, id).unwrap().is_empty());
    }

    #[test]
    fn nothing_of_the_owner_goes_without_a_warning() {
        let jobs = jobs();
        let id = done(&jobs, &Person::Owner, 0);
        let hers = done(&jobs, &ana(), 0);
        // The bot was off for ten days. Hers goes: she was told when it was made.
        assert_eq!(erase_old(&jobs, 10 * DAY), 1);
        assert!(jobs.open_folder(hers).is_err());
        assert_eq!(warn(&jobs, 10 * DAY)[0].expires_at, 11 * DAY);
        assert_eq!(erase_old(&jobs, 11 * DAY - 1), 0);
        assert_eq!(erase_old(&jobs, 11 * DAY), 1);
        assert!(jobs.open_folder(id).is_err());
    }

    #[test]
    fn using_it_starts_the_days_again_but_never_cuts_them() {
        let jobs = jobs();
        let id = done(&jobs, &Person::Owner, 0);
        jobs.resume(&Person::Owner, id, &[], DAY).unwrap();
        jobs.end(id, State::Done, "", "", &[]).unwrap();
        assert_eq!(jobs.of(&Person::Owner).unwrap()[0].expires_at, 4 * DAY);
        jobs.keep(&Person::Owner, id, 30, DAY).unwrap();
        jobs.resume(&Person::Owner, id, &[], 2 * DAY).unwrap();
        assert_eq!(jobs.of(&Person::Owner).unwrap()[0].expires_at, 31 * DAY);
    }

    #[test]
    fn a_restart_ends_what_was_going() {
        let jobs = jobs();
        let first = jobs.begin(&Person::Owner, "a", &[], 0).unwrap();
        let second = jobs.begin(&ana(), "b", &[], 0).unwrap();
        jobs.end(second, State::Sending, "", "", &[]).unwrap();
        let cut: Vec<_> = jobs.recover().unwrap();
        let states: Vec<_> = cut.iter().map(|job| (job.id, job.state)).collect();
        assert_eq!(states, [(first, State::Working), (second, State::Sending)]);
        assert!(jobs.recover().unwrap().is_empty());
        assert!(jobs.working(&Person::Owner).unwrap().is_none());
    }

    #[test]
    fn there_is_a_limit_of_jobs_and_of_what_goes_on() {
        let jobs = jobs();
        for _ in 0..MAX_JOBS {
            done(&jobs, &ana(), 0);
        }
        assert!(jobs.begin(&ana(), "more", &[], 0).is_err());
        let id = done(&jobs, &Person::Owner, 0);
        let big = Document {
            bytes: vec![0; MAX_SIZE as usize],
            ..file("big.txt", "")
        };
        assert!(jobs.resume(&Person::Owner, id, &[big], 0).is_err());
    }

    #[test]
    fn what_was_erased_is_not_on_the_disk() {
        let db = TempDb::new("jobs");
        let jobs = Jobs::open(&db.0).unwrap();
        let id = jobs
            .begin(&Person::Owner, "a", &[file("a.txt", "walrus")], 0)
            .unwrap();
        assert!(written(&db.0, "walrus"));
        jobs.erase(&Person::Owner, id).unwrap();
        assert!(!written(&db.0, "walrus"));
        // And what was being made has nowhere to go.
        assert!(jobs.end(id, State::Done, "", "", &[]).unwrap().is_none());
    }
}
