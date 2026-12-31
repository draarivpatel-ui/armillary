//! After a removal: take out what the archive file still holds of the chat outside of every table.
//!
//! A removal overwrites the rows it deletes. Older text of the same chat can be elsewhere in the file: in
//! pages that earlier imports gave back, in the unused part of pages that are in use (SQLite does not clear the
//! place a row was moved away from), and in search segments that only note that a row is gone. Merging the search
//! index drops those notes with their words, and VACUUM then writes the whole file anew from what is in the tables.
//!
//! It runs beside the app on a connection of its own. Reads go on meanwhile. An import waits for the VACUUM without
//! holding the connection that the reads use, and a write that a person asked for ends the VACUUM, which starts
//! again later. VACUUM is one transaction, so a crash, a kill or a full disk leaves the archive as it was, and
//! what is still to do is noted in the archive.
use super::{
    search_refresh::{free_space, free_space_at},
    Archive,
};
use crate::Result;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension};
use std::sync::{atomic::Ordering, TryLockError};
use std::time::Duration;

/// `asked` counts the removals, `done` is how many of them the last finished sweep covers. `ids` is how many removed
/// ids it covers: 0.1.11 removes chats without counting them here. An additive table, like the other ones.
const TABLE: &str = "CREATE TABLE IF NOT EXISTS removed_sweep (
    id INTEGER PRIMARY KEY CHECK (id=1), asked INTEGER NOT NULL, done INTEGER NOT NULL, ids INTEGER NOT NULL)";
/// Pages of the search index merged between two looks at whether somebody waits.
const MERGE_PAGES: i64 = 500;
/// Left free beside the two copies of the archive that VACUUM needs for a moment: the log next to the archive, and its
/// temporary file, which can be on another disk.
const SPARE: u64 = 256 << 20;

#[derive(PartialEq)]
enum Step {
    Done,
    Retry,
}

/// Note inside the removal's own transaction that the file has to be swept.
pub(super) fn ask(tx: &Connection) -> Result<()> {
    tx.execute_batch(TABLE)?;
    tx.execute(
        "INSERT INTO removed_sweep(id,asked,done,ids) VALUES(1,1,0,0) ON CONFLICT(id) DO UPDATE SET asked=asked+1",
        [],
    )?;
    Ok(())
}

/// The removals and removed ids that no finished sweep covers yet.
fn unswept(db: &Connection) -> Result<Option<(i64, i64)>> {
    let ids: i64 = db.query_row("SELECT count(*) FROM removed_sessions", [], |r| r.get(0))?;
    let table = "SELECT 1 FROM sqlite_master WHERE type='table' AND name='removed_sweep'";
    let row: Option<(i64, i64, i64)> = if db.prepare(table)?.exists([])? {
        db.query_row("SELECT asked,done,ids FROM removed_sweep", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?
    } else {
        None
    };
    let (asked, done, covered) = row.unwrap_or_default();
    Ok((asked > done || ids > covered).then_some((asked, ids)))
}

impl Archive {
    /// Sweep the file if a removal asked for it. Returns when that is done, when `stopped`, or when it has to wait
    /// for the next start (too little free space). One call at a time works; another one returns at once, because the
    /// first looks again before it ends.
    pub fn sweep_removed(&self, stopped: impl Fn() -> bool + Clone + Send + 'static) -> Result<()> {
        loop {
            let mine = match self.sweeping.try_lock() {
                Ok(mine) => mine,
                Err(TryLockError::Poisoned(e)) => e.into_inner(),
                Err(TryLockError::WouldBlock) => return Ok(()),
            };
            let mut delay = Duration::from_millis(5);
            while !stopped() {
                if self.sweep_once(&stopped)? == Step::Done {
                    break;
                }
                std::thread::park_timeout(delay);
                delay = (delay * 2).min(Duration::from_millis(500));
            }
            drop(mine);
            // A removal that came after the last look, and whose own call returned at once.
            if stopped() || !self.sweep_is_due()? {
                return Ok(());
            }
        }
    }

    /// Whether a removal still waits for its sweep, and there is room for one.
    fn sweep_is_due(&self) -> Result<bool> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        Ok(conn.path().is_some_and(|p| !p.is_empty()) && unswept(&conn)?.is_some() && has_room(&conn)?)
    }

    fn sweep_once(&self, stopped: &(impl Fn() -> bool + Clone + Send + 'static)) -> Result<Step> {
        if self.imports.load(Ordering::SeqCst) != 0 || self.urgent.load(Ordering::SeqCst) != 0 {
            return Ok(Step::Retry);
        }
        // Held until the connection is closed, so a reset never deletes the file under it.
        let turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return Ok(Step::Retry),
        };
        let Some(path) = self.path() else { return Ok(Step::Done) };
        let swept = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(Into::into)
        .and_then(|mut db| self.sweep_file(&mut db, stopped));
        drop(turn);
        match swept {
            Err(crate::ArchiveError::Sqlite(e)) => match e.sqlite_error_code() {
                // Somebody waits, or another copy of the app writes.
                Some(ErrorCode::OperationInterrupted | ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
                    Ok(Step::Retry)
                }
                _ => Err(e.into()),
            },
            other => other,
        }
    }

    fn sweep_file(&self, db: &mut Connection, stopped: &(impl Fn() -> bool + Clone + Send + 'static)) -> Result<Step> {
        db.busy_timeout(Duration::from_secs(5))?;
        // The whole file is written anew, so its pages must really be on the disk before the log is dropped.
        db.execute_batch(
            "PRAGMA synchronous=FULL; PRAGMA fullfsync=1; PRAGMA checkpoint_fullfsync=1;
             PRAGMA cache_size=-32768; PRAGMA secure_delete=1",
        )?;
        let Some((asked, ids)) = unswept(db)? else { return Ok(Step::Done) };
        let (urgent, stop) = (self.urgent.clone(), stopped.clone());
        db.progress_handler(1_000, Some(move || urgent.load(Ordering::SeqCst) != 0 || stop()))?;
        // The first call puts every segment into one merge, the next ones go on with it.
        let mut pages = -MERGE_PAGES;
        loop {
            // What is merged stays merged, so an import can go first here.
            if self.imports.load(Ordering::SeqCst) != 0 || self.urgent.load(Ordering::SeqCst) != 0 || stopped() {
                return Ok(Step::Retry);
            }
            let before = db.total_changes();
            db.execute("INSERT INTO search_index(search_index, rank) VALUES('merge', ?1)", [pages])?;
            // Without work left the command changes only its own row.
            if db.total_changes() - before < 2 {
                break;
            }
            pages = MERGE_PAGES;
        }
        if !has_room(db)? {
            // The words are out of the search index. The rest waits for a start with more free space.
            return Ok(Step::Done);
        }
        db.execute_batch("VACUUM")?;
        db.progress_handler(0, None::<fn() -> bool>)?;
        db.execute_batch(TABLE)?;
        db.execute(
            "INSERT INTO removed_sweep(id,asked,done,ids) VALUES(1,?1,?1,?2)
             ON CONFLICT(id) DO UPDATE SET done=excluded.done, ids=excluded.ids",
            [asked, ids],
        )?;
        // Copy first, then cut the log, also when a reader is in the way for a while. The next open tries again.
        db.busy_timeout(Duration::ZERO)?;
        for _ in 0..80 {
            if !db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, bool>(0))? {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Ok(Step::Done)
    }
}

fn has_room(db: &Connection) -> Result<bool> {
    let size: i64 = db.query_row("SELECT page_count*page_size FROM pragma_page_count, pragma_page_size", [], |r| r.get(0))?;
    Ok(fits(size as u64, free_space(db), temporary_folder().and_then(|folder| free_space_at(&folder))))
}

/// Usually both are the same disk, and then the first condition is the one that counts.
fn fits(size: u64, beside_archive: Option<u64>, temporary: Option<u64>) -> bool {
    beside_archive.is_none_or(|free| free > 2 * size + SPARE) && temporary.is_none_or(|free| free > size + SPARE)
}

/// Where SQLite makes the temporary file of VACUUM: the first of these folders that it can write to.
fn temporary_folder() -> Option<String> {
    let set = ["SQLITE_TMPDIR", "TMPDIR"].into_iter().filter_map(|name| std::env::var(name).ok());
    set.chain(["/var/tmp", "/usr/tmp", "/tmp", "."].map(str::to_owned)).find(|folder| can_write_to(folder))
}

#[cfg(unix)]
fn can_write_to(folder: &str) -> bool {
    let Ok(name) = std::ffi::CString::new(folder) else { return false };
    // SAFETY: the name ends with a zero byte.
    std::path::Path::new(folder).is_dir() && unsafe { libc::access(name.as_ptr(), libc::W_OK | libc::X_OK) } == 0
}

#[cfg(not(unix))]
fn can_write_to(_: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::Urgent;

    #[test]
    fn a_panic_during_a_write_stops_neither_later_writes_nor_the_sweep() {
        let d = tempfile::tempdir().unwrap();
        let a = Archive::open(&d.path().join("archive.db")).unwrap();
        ask(&a.conn.lock().unwrap()).unwrap();
        let panicked = std::thread::scope(|s| {
            s.spawn(|| {
                let _writer = a.to_write_now();
                panic!("a synthetic fault in the middle of a write");
            })
            .join()
        });
        assert!(panicked.is_err() && a.conn.is_poisoned());

        a.pin_session("synthetic").unwrap();
        a.sweep_removed(|| false).unwrap();

        assert_eq!(a.urgent.load(Ordering::SeqCst), 0);
        assert_eq!(unswept(&a.to_write()).unwrap(), None);
    }

    #[test]
    fn a_panic_while_a_person_waits_does_not_keep_the_sweep_away() {
        let count = std::sync::atomic::AtomicUsize::new(0);
        let waits = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _waiting = Urgent::new(&count);
            panic!("a synthetic fault while waiting");
        }));
        assert!(waits.is_err());
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn both_disks_need_room_for_the_vacuum() {
        let size = 1 << 30;
        let (two, one) = (Some(2 * size + SPARE + 1), Some(size + SPARE + 1));
        assert!(fits(size, two, two) && fits(size, two, one) && fits(size, None, None));
        assert!(!fits(size, one, two), "no room beside the archive");
        assert!(!fits(size, two, Some(size + SPARE)), "no room for the temporary file");
    }
}
