use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::memory::DAYS;

const MAX_TEXT: usize = 300;
const MAX_ACTIVE: u32 = 50;
const MINUTE: i64 = 60;
const DAY: i64 = 24 * 60 * MINUTE;

/// Later than this, the reminder says for when it was.
const LATE: i64 = 5 * MINUTE;
const RETRY: i64 = 5 * MINUTE;

/// A reminder for the owner. Times are Unix seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub id: i64,
    pub text: String,
    /// `none`, `daily`, `weekdays`, `weekly` or `monthly`.
    pub repeat: String,
    pub due_at: i64,
    /// An earlier send may have worked.
    pub uncertain: bool,
}

const COLUMNS: &str = "id, text, repeat, due_at, uncertain";

fn read_task(row: &Row) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        text: row.get(1)?,
        repeat: row.get(2)?,
        due_at: row.get(3)?,
        uncertain: row.get(4)?,
    })
}

/// Things to do later. Survives restarts.
///
/// States: `active`, `sending` (found after a restart, it means "maybe sent"), `done`,
/// `failed` and `cancelled`.
pub struct Tasks {
    db: Connection,
    utc_offset: String,
}

pub fn unix_now() -> Result<i64> {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH)?;
    Ok(i64::try_from(elapsed.as_secs())?)
}

impl Tasks {
    pub fn open(path: &str, utc_offset: &str) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            // AUTOINCREMENT: an old number must not cancel something new.
            "CREATE TABLE IF NOT EXISTS tasks (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 text TEXT NOT NULL,
                 repeat TEXT NOT NULL,
                 -- Day of the month it was set for. Shorter months use their last day.
                 day INTEGER NOT NULL,
                 due_at INTEGER NOT NULL,
                 -- When to send. Later than due_at while waiting for a new try.
                 try_at INTEGER NOT NULL,
                 uncertain INTEGER NOT NULL DEFAULT 0,
                 sent_at INTEGER,
                 state TEXT NOT NULL DEFAULT 'active'
             );",
        )?;
        Ok(Self {
            db,
            utc_offset: utc_offset.into(),
        })
    }

    /// Sets a reminder for the local time `when`, like "2027-01-10 14:30".
    /// The same one twice is saved once.
    pub fn add(&self, when: &str, text: &str, repeat: &str, now: i64) -> Result<Task> {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() || text.chars().count() > MAX_TEXT {
            bail!("text must have 1 to {MAX_TEXT} characters");
        }
        if !["none", "daily", "weekdays", "weekly", "monthly"].contains(&repeat) {
            bail!("repeat must be none, daily, weekdays, weekly or monthly");
        }
        let mut due_at = self.unix(when)?;
        while repeat == "weekdays" && self.is_weekend(due_at)? {
            due_at += DAY;
        }
        // The minute may turn while the model thinks.
        if due_at < now - 2 * MINUTE {
            bail!("{when} is in the past, it is now {}", self.local(now)?);
        }
        if due_at > now + 366 * DAY {
            bail!("that is more than a year ahead");
        }

        let active = self.active()?;
        let same = |t: &&Task| t.due_at == due_at && t.text == text && t.repeat == repeat;
        if let Some(task) = active.iter().find(same) {
            return Ok(task.clone());
        }
        if active.len() >= MAX_ACTIVE as usize {
            bail!("there are already {MAX_ACTIVE} reminders: cancel one first");
        }
        let sql = format!(
            "INSERT INTO tasks (text, repeat, day, due_at, try_at)
             VALUES (?1, ?2, strftime('%d', ?3, 'unixepoch', ?4), ?3, ?3) RETURNING {COLUMNS}"
        );
        let values = params![text, repeat, due_at, self.utc_offset];
        Ok(self.db.query_row(&sql, values, read_task)?)
    }

    /// What is still to come, soonest first.
    pub fn active(&self) -> Result<Vec<Task>> {
        self.list("state = 'active' AND ?1 = ?1 ORDER BY due_at, id", 0)
    }

    /// Sent in the last 12 hours, so that "remind me again in an hour" makes sense.
    pub fn recently_sent(&self, now: i64) -> Result<Vec<Task>> {
        self.list("sent_at > ?1 ORDER BY sent_at DESC LIMIT 5", now - DAY / 2)
    }

    fn list(&self, filter: &str, value: i64) -> Result<Vec<Task>> {
        let sql = format!("SELECT {COLUMNS} FROM tasks WHERE {filter}");
        let mut query = self.db.prepare(&sql)?;
        let rows = query.query_map([value], read_task)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The next one whose time has come.
    pub fn due(&self, now: i64) -> Result<Option<Task>> {
        let filter = "state = 'active' AND try_at <= ?1 ORDER BY try_at, id LIMIT 1";
        Ok(self.list(filter, now)?.pop())
    }

    /// Call right before sending.
    pub fn start(&self, task: &Task) -> Result<()> {
        self.set_state(task, "sending")
    }

    pub fn sent(&self, task: &Task, now: i64) -> Result<()> {
        self.db.execute(
            "UPDATE tasks SET sent_at = ?2 WHERE id = ?1",
            [task.id, now],
        )?;
        self.finish(task, "done", now)
    }

    /// The result is unknown. A reminder lost is worse than one repeated, so it gets
    /// one more try, and only one.
    pub fn failed(&self, task: &Task, now: i64) -> Result<()> {
        if task.uncertain {
            return self.finish(task, "failed", now);
        }
        self.db.execute(
            "UPDATE tasks SET state = 'active', uncertain = 1, try_at = ?2 WHERE id = ?1",
            [task.id, now + RETRY],
        )?;
        Ok(())
    }

    /// Ends this time, and goes on to the next one if it repeats.
    fn finish(&self, task: &Task, state: &str, now: i64) -> Result<()> {
        if task.repeat == "none" {
            return self.set_state(task, state);
        }
        let mut next = task.due_at;
        while next <= now.max(task.due_at) {
            next = self.following(task, next)?;
        }
        self.db.execute(
            "UPDATE tasks SET state = 'active', uncertain = 0, due_at = ?2, try_at = ?2
             WHERE id = ?1",
            [task.id, next],
        )?;
        Ok(())
    }

    fn following(&self, task: &Task, at: i64) -> Result<i64> {
        let mut next = at + DAY;
        match task.repeat.as_str() {
            "weekly" => next = at + 7 * DAY,
            "weekdays" => {
                while self.is_weekend(next)? {
                    next += DAY;
                }
            }
            "monthly" => {
                let sql = "WITH month AS (
                               SELECT date(?2, 'unixepoch', ?3, 'start of month', '+1 month') AS first
                           )
                           SELECT date(first, '+' || (MIN(day, strftime('%d', first,
                                      '+1 month', '-1 day') + 0) - 1) || ' days')
                                  || strftime(' %H:%M', ?2, 'unixepoch', ?3)
                           FROM month, tasks WHERE id = ?1";
                let values = params![task.id, at, self.utc_offset];
                let when: String = self.db.query_row(sql, values, |row| row.get(0))?;
                next = self.unix(&when)?;
            }
            _ => {}
        }
        Ok(next)
    }

    /// Sends cut by a crash. Returns how many there were.
    pub fn recover(&self, now: i64) -> Result<usize> {
        let cut = self.list("state = 'sending' AND ?1 = ?1", 0)?;
        for task in &cut {
            self.failed(task, now)?;
        }
        Ok(cut.len())
    }

    /// Returns whether there was one to cancel.
    pub fn cancel(&self, id: i64) -> Result<bool> {
        let sql = "UPDATE tasks SET state = 'cancelled', text = '', sent_at = NULL
                   WHERE id = ?1 AND state = 'active'";
        Ok(self.db.execute(sql, [id])? > 0)
    }

    /// Erases those already over. The ones to come stay.
    pub fn forget_finished(&self) -> Result<()> {
        self.db.execute_batch(
            "DELETE FROM tasks WHERE state IN ('done', 'failed', 'cancelled');
             UPDATE tasks SET sent_at = NULL;",
        )?;
        Ok(())
    }

    fn set_state(&self, task: &Task, state: &str) -> Result<()> {
        let sql = "UPDATE tasks SET state = ?2 WHERE id = ?1";
        self.db.execute(sql, params![task.id, state])?;
        Ok(())
    }

    /// One line for lists: number, day, time, repetition and text.
    pub fn describe(&self, task: &Task) -> Result<String> {
        let day = DAYS[self.weekday(task.due_at)?];
        let repeat = match task.repeat.as_str() {
            "none" => String::new(),
            repeat => format!(" ({repeat})"),
        };
        let when = self.local(task.due_at)?;
        Ok(format!("#{} {day} {when}{repeat}: {}", task.id, task.text))
    }

    /// What the owner receives.
    pub fn message(&self, task: &Task, now: i64) -> Result<String> {
        let mut text = format!("⏰ {}", task.text);
        if now > task.due_at + LATE {
            text += &format!("\n(late: it was for {})", self.local(task.due_at)?);
        }
        if task.uncertain {
            text += "\n(you may have received this one before)";
        }
        Ok(text)
    }

    pub fn local(&self, at: i64) -> Result<String> {
        let sql = "SELECT strftime('%Y-%m-%d %H:%M', ?1, 'unixepoch', ?2)";
        let values = params![at, self.utc_offset];
        Ok(self.db.query_row(sql, values, |row| row.get(0))?)
    }

    /// Accepts only real dates with a time.
    fn unix(&self, when: &str) -> Result<i64> {
        let sql = "SELECT unixepoch(?1) - (unixepoch('2000-01-01', ?2) - unixepoch('2000-01-01'))
                   WHERE strftime('%Y-%m-%d %H:%M', ?1) IS ?1";
        let found = self
            .db
            .query_row(sql, [when, &self.utc_offset], |row| row.get(0));
        found
            .optional()?
            .context("when must be a real date and time, like 2027-01-10 14:30")
    }

    /// 0 is Sunday.
    fn weekday(&self, at: i64) -> Result<usize> {
        let sql = "SELECT strftime('%w', ?1, 'unixepoch', ?2) + 0";
        let values = params![at, self.utc_offset];
        let day: u8 = self.db.query_row(sql, values, |row| row.get(0))?;
        Ok(day.into())
    }

    fn is_weekend(&self, at: i64) -> Result<bool> {
        Ok([0, 6].contains(&self.weekday(at)?))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::inbox::tests::TempDb;

    /// Thursday, 2026-12-31 10:00 in Brasilia.
    const NOW: i64 = 1_798_722_000;

    pub fn tasks() -> Tasks {
        Tasks::open(":memory:", "-03:00").unwrap()
    }

    fn times(t: &Tasks) -> Vec<String> {
        let active = t.active().unwrap();
        active
            .iter()
            .map(|task| t.describe(task).unwrap())
            .collect()
    }

    /// Sends a task the moment it is due and returns the next time.
    fn next(t: &Tasks) -> String {
        let task = t.active().unwrap().remove(0);
        t.sent(&task, task.due_at).unwrap();
        let day_and_time = times(t).remove(0);
        day_and_time
            .split(' ')
            .skip(2)
            .take(2)
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn waits_for_its_time() {
        let t = tasks();
        let task = t
            .add("2026-12-31 10:20", " Call\n mom ", "none", NOW)
            .unwrap();
        assert_eq!(task.due_at, NOW + 20 * MINUTE);
        assert_eq!(
            t.describe(&task).unwrap(),
            "#1 Thursday 2026-12-31 10:20: Call mom"
        );
        assert_eq!(t.due(task.due_at - 1).unwrap(), None);
        assert_eq!(t.due(task.due_at).unwrap(), Some(task.clone()));
        t.start(&task).unwrap();
        t.sent(&task, task.due_at).unwrap();
        assert_eq!(t.due(NOW + DAY).unwrap(), None);
        assert!(t.active().unwrap().is_empty());
        assert_eq!(t.recently_sent(NOW + DAY / 4).unwrap().len(), 1);
        assert!(t.recently_sent(NOW + 2 * DAY).unwrap().is_empty());
    }

    #[test]
    fn refuses_bad_reminders() {
        let t = tasks();
        let long = "x".repeat(MAX_TEXT + 1);
        for (when, text, repeat) in [
            ("2026-12-31 09:50", "past", "none"),
            ("2028-01-05 10:00", "too far", "none"),
            ("2027-02-31 10:00", "no such day", "none"),
            ("2027-01-10", "no time", "none"),
            ("now", "a", "none"),
            ("tomorrow", "a", "none"),
            ("2027-01-10 10:00", " ", "none"),
            ("2027-01-10 10:00", &long, "none"),
            ("2027-01-10 10:00", "a", "yearly"),
        ] {
            assert!(t.add(when, text, repeat, NOW).is_err(), "{when} {repeat}");
        }
        assert!(t.active().unwrap().is_empty());
        // The minute may turn while the model thinks.
        assert!(t.add("2026-12-31 09:59", "a", "none", NOW).is_ok());
    }

    #[test]
    fn the_same_reminder_enters_once_and_there_is_a_limit() {
        let t = tasks();
        for n in 0..MAX_ACTIVE {
            let text = format!("task {n}");
            t.add("2027-01-10 10:00", &text, "none", NOW).unwrap();
        }
        let again = t.add("2027-01-10 10:00", "task 0", "none", NOW).unwrap();
        assert_eq!(again.id, 1);
        assert!(t.add("2027-01-10 10:00", "more", "none", NOW).is_err());
        assert!(t.cancel(1).unwrap());
        assert!(t.add("2027-01-10 10:00", "more", "none", NOW).is_ok());
    }

    #[test]
    fn repeats() {
        for (when, repeat, expected) in [
            (
                "2026-12-31 11:00",
                "daily",
                ["2027-01-01 11:00", "2027-01-02 11:00"],
            ),
            (
                "2026-12-31 11:00",
                "weekly",
                ["2027-01-07 11:00", "2027-01-14 11:00"],
            ),
            (
                "2026-12-31 11:00",
                "weekdays",
                ["2027-01-01 11:00", "2027-01-04 11:00"],
            ),
            (
                "2026-12-31 11:00",
                "monthly",
                ["2027-01-31 11:00", "2027-02-28 11:00"],
            ),
            // After 9 pm it is already tomorrow in UTC.
            (
                "2026-12-31 23:00",
                "monthly",
                ["2027-01-31 23:00", "2027-02-28 23:00"],
            ),
        ] {
            let t = tasks();
            t.add(when, "a", repeat, NOW).unwrap();
            assert_eq!([next(&t), next(&t)], expected, "{repeat}");
        }
        // Short months do not change the day for good.
        let t = tasks();
        t.add("2027-01-31 11:00", "rent", "monthly", NOW).unwrap();
        assert_eq!(
            [next(&t), next(&t)],
            ["2027-02-28 11:00", "2027-03-31 11:00"]
        );
    }

    #[test]
    fn weekdays_never_start_on_a_weekend() {
        let t = tasks();
        t.add("2027-01-02 08:00", "a", "weekdays", NOW).unwrap();
        assert_eq!(times(&t), ["#1 Monday 2027-01-04 08:00 (weekdays): a"]);
    }

    #[test]
    fn after_a_long_stop_a_repeating_task_runs_once() {
        let t = tasks();
        t.add("2026-12-31 11:00", "a", "daily", NOW).unwrap();
        let later = NOW + 5 * DAY;
        let task = t.due(later).unwrap().unwrap();
        assert!(
            t.message(&task, later)
                .unwrap()
                .contains("2026-12-31 11:00")
        );
        t.sent(&task, later).unwrap();
        assert_eq!(t.due(later).unwrap(), None);
        assert_eq!(times(&t), ["#1 Tuesday 2027-01-05 11:00 (daily): a"]);
    }

    #[test]
    fn on_time_it_is_only_the_text() {
        let t = tasks();
        let task = t.add("2026-12-31 11:00", "Call mom", "none", NOW).unwrap();
        assert_eq!(t.message(&task, task.due_at + 90).unwrap(), "⏰ Call mom");
    }

    #[test]
    fn a_doubtful_send_is_repeated_once_and_says_so() {
        for repeat in ["none", "daily"] {
            let t = tasks();
            let task = t.add("2026-12-31 11:00", "a", repeat, NOW).unwrap();
            let first = task.due_at;
            t.start(&task).unwrap();
            t.failed(&task, first).unwrap();
            assert_eq!(t.due(first + MINUTE).unwrap(), None);
            let again = t.due(first + 5 * MINUTE).unwrap().unwrap();
            assert!(t.message(&again, first).unwrap().contains("before"));
            t.start(&again).unwrap();
            t.failed(&again, first + 5 * MINUTE).unwrap();
            assert_eq!(t.due(first + DAY / 2).unwrap(), None);
            assert!(t.recently_sent(first).unwrap().is_empty());
            // The next day starts clean.
            let tomorrow = t.due(first + DAY).unwrap();
            assert_eq!(
                tomorrow.is_some_and(|task| !task.uncertain),
                repeat == "daily"
            );
        }
    }

    #[test]
    fn survives_a_crash_in_the_middle_of_a_send() {
        let file = TempDb::new("tasks");
        let t = Tasks::open(&file.0, "-03:00").unwrap();
        let task = t.add("2026-12-31 11:00", "a", "none", NOW).unwrap();
        t.start(&task).unwrap();
        drop(t);
        let t = Tasks::open(&file.0, "-03:00").unwrap();
        assert_eq!(t.recover(task.due_at).unwrap(), 1);
        assert!(t.due(task.due_at + DAY).unwrap().unwrap().uncertain);
        assert_eq!(t.recover(task.due_at).unwrap(), 0);
    }

    #[test]
    fn cancelled_never_fires_and_its_number_is_not_reused() {
        let t = tasks();
        t.add("2026-12-31 11:00", "a", "daily", NOW).unwrap();
        assert!(t.cancel(1).unwrap());
        assert!(!t.cancel(1).unwrap());
        assert_eq!(t.due(NOW + DAY).unwrap(), None);
        assert_eq!(t.add("2026-12-31 11:00", "b", "none", NOW).unwrap().id, 2);
    }

    #[test]
    fn forgetting_erases_what_was_already_sent() {
        let t = tasks();
        let old = t.add("2026-12-31 11:00", "a", "none", NOW).unwrap();
        t.add("2026-12-31 12:00", "b", "none", NOW).unwrap();
        t.sent(&old, old.due_at).unwrap();
        t.forget_finished().unwrap();
        assert!(t.recently_sent(old.due_at).unwrap().is_empty());
        assert_eq!(t.active().unwrap().len(), 1);
    }
}
