use std::num::NonZeroU32;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

const MIN_GAP: i64 = 3;
const HOUR: i64 = 3_600;
const DAY: i64 = 24 * HOUR;

/// Limits how often the bot sends. Kept on disk, so a restart does not reset it.
pub struct Pacer {
    db: Connection,
    per_hour: NonZeroU32,
    per_day: NonZeroU32,
}

impl Pacer {
    pub fn open(path: &str, per_hour: NonZeroU32, per_day: NonZeroU32) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS sends (at INTEGER NOT NULL)")?;
        Ok(Self {
            db,
            per_hour,
            per_day,
        })
    }

    /// Seconds to wait before the next send. `now` is a Unix time in seconds.
    pub fn wait(&self, now: i64) -> Result<u64> {
        let rules = [
            (1, MIN_GAP),
            (self.per_hour.get(), HOUR),
            (self.per_day.get(), DAY),
        ];
        let mut longest = 0;
        for (limit, window) in rules {
            if let Some(at) = self.nth_latest(limit)? {
                // The upper bound covers a clock that was moved back.
                longest = longest.max((at + window - now).clamp(0, window));
            }
        }
        Ok(longest.unsigned_abs())
    }

    /// Call before sending: an attempt that fails also counts.
    pub fn record(&self, now: i64) -> Result<()> {
        self.db
            .execute("DELETE FROM sends WHERE at <= ?1", [now - DAY])?;
        self.db
            .execute("INSERT INTO sends (at) VALUES (?1)", [now])?;
        Ok(())
    }

    fn nth_latest(&self, n: u32) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row(
                "SELECT at FROM sends ORDER BY at DESC LIMIT 1 OFFSET ?1",
                params![n - 1],
                |row| row.get(0),
            )
            .optional()?)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::inbox::tests::TempDb;

    pub fn pacer(path: &str, per_hour: u32, per_day: u32) -> Pacer {
        let limit = |n| NonZeroU32::new(n).unwrap();
        Pacer::open(path, limit(per_hour), limit(per_day)).unwrap()
    }

    #[test]
    fn first_send_is_immediate() {
        assert_eq!(pacer(":memory:", 5, 5).wait(1_000_000).unwrap(), 0);
    }

    #[test]
    fn sends_keep_a_minimum_gap() {
        let p = pacer(":memory:", 5, 5);
        p.record(1_000_000).unwrap();
        assert_eq!(p.wait(1_000_001).unwrap(), 2);
        assert_eq!(p.wait(1_000_003).unwrap(), 0);
    }

    #[test]
    fn hourly_limit_waits_for_the_oldest_send_to_expire() {
        let p = pacer(":memory:", 2, 100);
        p.record(1_000_000).unwrap();
        p.record(1_000_100).unwrap();
        assert_eq!(p.wait(1_000_200).unwrap(), 3_400);
        assert_eq!(p.wait(1_003_600).unwrap(), 0);
    }

    #[test]
    fn daily_limit_holds_after_the_hour_is_over() {
        let p = pacer(":memory:", 100, 2);
        p.record(1_000_000).unwrap();
        p.record(1_010_000).unwrap();
        assert_eq!(p.wait(1_020_000).unwrap(), 66_400);
        assert_eq!(p.wait(1_086_400).unwrap(), 0);
    }

    #[test]
    fn restart_does_not_reset_the_count() {
        let file = TempDb::new("pacer-restart");
        pacer(&file.0, 1, 100).record(1_000_000).unwrap();
        assert_eq!(pacer(&file.0, 1, 100).wait(1_000_010).unwrap(), 3_590);
    }

    #[test]
    fn clock_moved_back_never_waits_longer_than_the_window() {
        let p = pacer(":memory:", 1, 100);
        p.record(9_000_000).unwrap();
        assert_eq!(p.wait(1_000_000).unwrap(), 3_600);
    }
}
