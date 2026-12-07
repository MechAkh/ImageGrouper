//! The vector cache: SQLite in WAL mode, keyed on the lower-cased path,
//! with the size and the modification time (ns) as the staleness check and
//! an `algo_version` given by the caller. The vector is stored as 384 f16.
//!
//! Every method degrades to a silent no-op on any failure: a broken cache
//! means "no cache", never a failed analysis. A file that is not a database
//! is renamed `*.corrupt` and recreated. A database of another schema
//! version is dropped, and so are the rows of another `algo_version`: a
//! vector of another model is not merely stale, it describes the image in a
//! representation that no longer exists.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OptionalExtension, params_from_iter};

use crate::discover::now_secs;
use crate::model::CacheInfo;
use crate::vector::{DIM, pack, unpack};

/// The table layout version (`PRAGMA user_version`).
pub const SCHEMA_VERSION: i64 = 1;
/// Rows unused for this long are pruned.
pub const PRUNE_AGE_SECS: i64 = 180 * 24 * 3600;
/// Row cap after pruning.
pub const MAX_ROWS: u64 = 1_000_000;
/// Rows per write transaction.
pub const WRITE_BATCH: usize = 1_000;
/// Keys per lookup query.
const LOOKUP_CHUNK: usize = 500;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS vectors (
    key TEXT PRIMARY KEY NOT NULL,
    size INTEGER NOT NULL,
    mtime_ns INTEGER NOT NULL,
    algo_version INTEGER NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    format TEXT NOT NULL,
    vector BLOB NOT NULL,
    used_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS vectors_used_at ON vectors(used_at);";

/// The cache key of a path: the display path lower-cased. `None` for a path
/// that is not valid Unicode (never cached).
pub fn cache_key(path: &Path) -> Option<String> {
    path.to_str().map(str::to_lowercase)
}

/// What the cache holds for one file.
#[derive(Clone, Debug, PartialEq)]
pub struct CachedVector {
    /// The vector (as decoded from f16).
    pub vector: [f32; DIM],
    /// Pixels.
    pub width: u32,
    /// Pixels.
    pub height: u32,
    /// "JPEG", "PNG", …
    pub format: String,
}

/// One lookup request.
#[derive(Clone, Debug)]
pub struct LookupKey<'a> {
    /// The file path.
    pub path: &'a Path,
    /// Bytes.
    pub size: u64,
    /// Modification time, ns since the Unix epoch.
    pub mtime_ns: i64,
}

/// A row to store.
#[derive(Clone, Debug)]
pub struct StoreRow {
    /// The file path.
    pub path: PathBuf,
    /// Bytes.
    pub size: u64,
    /// Modification time, ns since the Unix epoch.
    pub mtime_ns: i64,
    /// The vector and the picture facts.
    pub value: CachedVector,
}

/// The vector cache. All methods are infallible.
pub struct Cache {
    path: PathBuf,
    algo_version: u32,
    conn: Mutex<Option<Connection>>,
}

fn is_corrupt(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _)
        if f.code == ErrorCode::NotADatabase || f.code == ErrorCode::DatabaseCorrupt)
}

fn side_file(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn connect(path: &Path, algo_version: u32) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    // journal_mode returns a row; query it so the call fails loudly on a
    // file that is not a database.
    let _mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
    conn.execute_batch("PRAGMA synchronous=NORMAL;")?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version != SCHEMA_VERSION {
        // Another layout (or a database of another app): drop what this
        // cache owns and start again.
        conn.execute_batch(&format!(
            "DROP TABLE IF EXISTS vectors; PRAGMA user_version = {SCHEMA_VERSION};"
        ))?;
    }
    conn.execute_batch(SCHEMA)?;
    conn.execute(
        "DELETE FROM vectors WHERE algo_version <> ?1",
        [i64::from(algo_version)],
    )?;
    Ok(conn)
}

fn open_or_recover(path: &Path, algo_version: u32) -> Option<Connection> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok()?;
    }
    match connect(path, algo_version) {
        Ok(c) => Some(c),
        Err(e) if is_corrupt(&e) => {
            let bad = side_file(path, ".corrupt");
            let _ = std::fs::remove_file(&bad);
            std::fs::rename(path, &bad).ok()?;
            let _ = std::fs::remove_file(side_file(path, "-wal"));
            let _ = std::fs::remove_file(side_file(path, "-shm"));
            connect(path, algo_version).ok()
        }
        Err(_) => None,
    }
}

fn write_rows(
    conn: &mut Connection,
    rows: &[StoreRow],
    algo_version: u32,
    now: i64,
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    {
        let mut st = tx.prepare_cached(
            "INSERT OR REPLACE INTO vectors (key, size, mtime_ns, algo_version, width, height,
             format, vector, used_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for r in rows {
            let Some(key) = cache_key(&r.path) else {
                continue;
            };
            st.execute(rusqlite::params![
                key,
                r.size as i64,
                r.mtime_ns,
                i64::from(algo_version),
                i64::from(r.value.width),
                i64::from(r.value.height),
                r.value.format,
                pack(&r.value.vector),
                now,
            ])?;
        }
    }
    tx.commit()
}

impl Cache {
    /// Opens (or creates) the cache. Never fails: an unusable location gives
    /// a cache that is always empty.
    pub fn open(path: &Path, algo_version: u32) -> Cache {
        Cache {
            path: path.to_path_buf(),
            algo_version,
            conn: Mutex::new(open_or_recover(path, algo_version)),
        }
    }

    /// False when the cache could not be opened (it then does nothing).
    pub fn is_available(&self) -> bool {
        self.conn.lock().map(|c| c.is_some()).unwrap_or(false)
    }

    /// The database path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Looks the files up. A hit needs equal size and mtime (and the algo
    /// version, which the open enforced). Hits get their `used_at`
    /// refreshed. One entry per key.
    pub fn get(&self, keys: &[LookupKey<'_>]) -> Vec<Option<CachedVector>> {
        self.get_at(keys, now_secs())
    }

    fn get_at(&self, keys: &[LookupKey<'_>], now: i64) -> Vec<Option<CachedVector>> {
        let mut out: Vec<Option<CachedVector>> = vec![None; keys.len()];
        let Ok(mut guard) = self.conn.lock() else {
            return out;
        };
        let Some(conn) = guard.as_mut() else {
            return out;
        };
        let algo = i64::from(self.algo_version);
        let _ = (|| -> rusqlite::Result<()> {
            let mut hit_keys: Vec<String> = Vec::new();
            let indexed: Vec<(usize, String)> = keys
                .iter()
                .enumerate()
                .filter_map(|(i, k)| cache_key(k.path).map(|s| (i, s)))
                .collect();
            for chunk in indexed.chunks(LOOKUP_CHUNK) {
                let marks = vec!["?"; chunk.len()].join(",");
                let sql = format!(
                    "SELECT key, size, mtime_ns, algo_version, width, height, format, vector
                     FROM vectors WHERE key IN ({marks})"
                );
                let mut st = conn.prepare(&sql)?;
                let mut rows = st.query(params_from_iter(chunk.iter().map(|c| c.1.as_str())))?;
                let mut found: HashMap<String, (i64, i64, CachedVector)> = HashMap::new();
                while let Some(row) = rows.next()? {
                    // A malformed row is a miss, never an error for the batch.
                    let (Ok(key), Ok(size), Ok(mtime), Ok(a), Ok(w), Ok(h), Ok(format), Ok(blob)) = (
                        row.get::<_, String>(0),
                        row.get::<_, i64>(1),
                        row.get::<_, i64>(2),
                        row.get::<_, i64>(3),
                        row.get::<_, i64>(4),
                        row.get::<_, i64>(5),
                        row.get::<_, String>(6),
                        row.get::<_, Vec<u8>>(7),
                    ) else {
                        continue;
                    };
                    let (Ok(width), Ok(height), Some(vector)) =
                        (u32::try_from(w), u32::try_from(h), unpack(&blob))
                    else {
                        continue;
                    };
                    if a != algo {
                        continue;
                    }
                    found.insert(
                        key,
                        (
                            size,
                            mtime,
                            CachedVector {
                                vector,
                                width,
                                height,
                                format,
                            },
                        ),
                    );
                }
                for (i, key) in chunk {
                    let k = &keys[*i];
                    if let Some((size, mtime, v)) = found.get(key)
                        && *size == k.size as i64
                        && *mtime == k.mtime_ns
                    {
                        out[*i] = Some(v.clone());
                        hit_keys.push(key.clone());
                    }
                }
            }
            if !hit_keys.is_empty() {
                let tx = conn.transaction()?;
                {
                    let mut st =
                        tx.prepare_cached("UPDATE vectors SET used_at = ?1 WHERE key = ?2")?;
                    for k in &hit_keys {
                        st.execute(rusqlite::params![now, k])?;
                    }
                }
                tx.commit()?;
            }
            Ok(())
        })();
        out
    }

    /// Stores rows, in transactions of [`WRITE_BATCH`].
    pub fn put(&self, rows: &[StoreRow]) {
        let Ok(mut guard) = self.conn.lock() else {
            return;
        };
        if let Some(conn) = guard.as_mut() {
            for chunk in rows.chunks(WRITE_BATCH) {
                let _ = write_rows(conn, chunk, self.algo_version, now_secs());
            }
        }
    }

    /// A file moved: its row follows it (an output that moves or renames a
    /// file keeps its vector). A row already at `new` is replaced. Pairs
    /// are applied in order, in one transaction.
    pub fn rename(&self, moves: &[(PathBuf, PathBuf)]) {
        let Ok(mut guard) = self.conn.lock() else {
            return;
        };
        let Some(conn) = guard.as_mut() else {
            return;
        };
        let _ = (|| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            for (old, new) in moves {
                let (Some(o), Some(n)) = (cache_key(old), cache_key(new)) else {
                    continue;
                };
                if o == n {
                    continue;
                }
                let exists: Option<i64> = tx
                    .query_row("SELECT 1 FROM vectors WHERE key = ?1", [&o], |r| r.get(0))
                    .optional()?;
                if exists.is_some() {
                    tx.execute("DELETE FROM vectors WHERE key = ?1", [&n])?;
                    tx.execute("UPDATE vectors SET key = ?2 WHERE key = ?1", [&o, &n])?;
                }
            }
            tx.commit()
        })();
    }

    /// Deletes rows unused for 180 days, then the least recently used rows
    /// beyond 1,000,000.
    pub fn prune(&self) {
        self.prune_with(now_secs(), PRUNE_AGE_SECS, MAX_ROWS);
    }

    /// [`Cache::prune`] with injectable limits.
    pub fn prune_with(&self, now: i64, max_age_secs: i64, max_rows: u64) {
        let Ok(guard) = self.conn.lock() else {
            return;
        };
        let Some(conn) = guard.as_ref() else {
            return;
        };
        let _ = conn.execute(
            "DELETE FROM vectors WHERE used_at < ?1",
            [now.saturating_sub(max_age_secs)],
        );
        let count: i64 = conn
            .query_row("SELECT count(*) FROM vectors", [], |r| r.get(0))
            .unwrap_or(0);
        let excess = count - i64::try_from(max_rows).unwrap_or(i64::MAX);
        if excess > 0 {
            let _ = conn.execute(
                "DELETE FROM vectors WHERE key IN
                 (SELECT key FROM vectors ORDER BY used_at ASC, key ASC LIMIT ?1)",
                [excess],
            );
        }
    }

    /// Deletes every row, then runs VACUUM outside the delete's
    /// transaction (inside one it would roll the delete back).
    pub fn clear(&self) {
        let Ok(guard) = self.conn.lock() else {
            return;
        };
        if let Some(conn) = guard.as_ref() {
            if conn.execute("DELETE FROM vectors", []).is_ok() {
                let _ = conn.execute_batch("VACUUM;");
            }
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        }
    }

    /// Number of rows (0 when unavailable).
    pub fn count(&self) -> u64 {
        let Ok(guard) = self.conn.lock() else {
            return 0;
        };
        guard
            .as_ref()
            .and_then(|c| {
                c.query_row("SELECT count(*) FROM vectors", [], |r| r.get::<_, i64>(0))
                    .optional()
                    .ok()
                    .flatten()
            })
            .map_or(0, |n| n.max(0) as u64)
    }

    /// Rows, bytes on disk (database plus WAL) and path.
    pub fn info(&self) -> CacheInfo {
        let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        CacheInfo {
            entries: self.count(),
            bytes: size(&self.path) + size(&side_file(&self.path, "-wal")),
            path: self.path.to_string_lossy().into_owned(),
        }
    }

    #[cfg(test)]
    fn exec(&self, sql: &str) {
        let g = self.conn.lock().unwrap();
        g.as_ref().unwrap().execute_batch(sql).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::random_store;

    fn value(seed: u64) -> CachedVector {
        let s = random_store(1, seed);
        let mut vector = [0f32; DIM];
        vector.copy_from_slice(s.get(0));
        CachedVector {
            vector,
            width: 4000,
            height: 3000,
            format: "JPEG".into(),
        }
    }

    fn row(path: &str, size: u64, mtime: i64, seed: u64) -> StoreRow {
        StoreRow {
            path: PathBuf::from(path),
            size,
            mtime_ns: mtime,
            value: value(seed),
        }
    }

    fn look(c: &Cache, path: &str, size: u64, mtime: i64) -> Option<CachedVector> {
        c.get(&[LookupKey {
            path: Path::new(path),
            size,
            mtime_ns: mtime,
        }])
        .pop()
        .flatten()
    }

    fn same(a: &CachedVector, b: &CachedVector) -> bool {
        a.width == b.width
            && a.height == b.height
            && a.format == b.format
            && a.vector
                .iter()
                .zip(&b.vector)
                .all(|(x, y)| (x - y).abs() < 1e-3)
    }

    #[test]
    fn round_trip_and_misses() {
        let d = tempfile::tempdir().unwrap();
        let c = Cache::open(&d.path().join("db").join("v.sqlite3"), 1);
        assert!(c.is_available());
        assert_eq!(c.count(), 0);
        c.put(&[
            row("C:\\P\\A.jpg", 10, 99, 1),
            row("C:\\P\\b.jpg", 20, -5, 2),
        ]);
        assert_eq!(c.count(), 2);
        assert!(same(&look(&c, "c:\\p\\a.JPG", 10, 99).unwrap(), &value(1)));
        assert!(same(&look(&c, "C:\\P\\b.jpg", 20, -5).unwrap(), &value(2)));
        assert!(look(&c, "C:\\P\\A.jpg", 11, 99).is_none(), "size changed");
        assert!(look(&c, "C:\\P\\A.jpg", 10, 98).is_none(), "mtime changed");
        assert!(look(&c, "C:\\P\\none.jpg", 10, 99).is_none());
        // More keys than one lookup chunk.
        let rows: Vec<StoreRow> = (0..1_200)
            .map(|i| row(&format!("C:\\m\\{i}.jpg"), i, 1, i % 7))
            .collect();
        c.put(&rows);
        let paths: Vec<PathBuf> = (0..1_200)
            .map(|i| PathBuf::from(format!("C:\\m\\{i}.jpg")))
            .collect();
        let keys: Vec<LookupKey> = paths
            .iter()
            .enumerate()
            .map(|(i, p)| LookupKey {
                path: p,
                size: i as u64,
                mtime_ns: 1,
            })
            .collect();
        let got = c.get(&keys);
        assert!(
            got.iter()
                .enumerate()
                .all(|(i, v)| same(v.as_ref().unwrap(), &value(i as u64 % 7)))
        );
    }

    #[test]
    fn test_rows_of_another_algo_version_are_dropped() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("v.sqlite3");
        let c = Cache::open(&p, 1);
        c.put(&[row("C:\\a.jpg", 1, 1, 1)]);
        drop(c);
        let c2 = Cache::open(&p, 2);
        assert_eq!(c2.count(), 0, "a vector of another model was kept");
        assert!(look(&c2, "C:\\a.jpg", 1, 1).is_none());
    }

    /// A database of another layout is dropped, not misread.
    #[test]
    fn test_rows_from_an_older_schema_are_discarded() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("old.sqlite3");
        {
            let conn = Connection::open(&p).unwrap();
            conn.execute_batch(
                "CREATE TABLE vectors (key TEXT PRIMARY KEY, size INTEGER, mtime_ns INTEGER,
                 bits BLOB, used_at INTEGER);
                 INSERT INTO vectors VALUES ('k', 1, 2, x'00', 0);
                 PRAGMA user_version = 0;",
            )
            .unwrap();
        }
        let c = Cache::open(&p, 1);
        assert!(c.is_available());
        assert_eq!(c.count(), 0, "an old-schema row survived");
        c.put(&[row("C:\\k.jpg", 1, 1, 3)]);
        assert!(look(&c, "C:\\k.jpg", 1, 1).is_some());
        drop(c);
        let conn = Connection::open(&p).unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, SCHEMA_VERSION);
    }

    #[test]
    fn rename_keeps_the_vector() {
        let d = tempfile::tempdir().unwrap();
        let c = Cache::open(&d.path().join("v.sqlite3"), 1);
        c.put(&[row("C:\\a.jpg", 1, 1, 1), row("C:\\b.jpg", 1, 1, 2)]);
        c.rename(&[
            (
                PathBuf::from("C:\\A.jpg"),
                PathBuf::from("C:\\out\\1_1.jpg"),
            ),
            // Onto an existing row: replaced.
            (
                PathBuf::from("C:\\out\\1_1.jpg"),
                PathBuf::from("C:\\b.jpg"),
            ),
            (PathBuf::from("C:\\none.jpg"), PathBuf::from("C:\\x.jpg")),
        ]);
        assert_eq!(c.count(), 1);
        assert!(same(&look(&c, "C:\\b.jpg", 1, 1).unwrap(), &value(1)));
    }

    #[test]
    fn used_at_refresh_and_prune() {
        let d = tempfile::tempdir().unwrap();
        let c = Cache::open(&d.path().join("v.sqlite3"), 1);
        c.put(&[
            row("C:\\a.jpg", 1, 1, 1),
            row("C:\\b.jpg", 1, 1, 2),
            row("C:\\c.jpg", 1, 1, 3),
        ]);
        c.exec("UPDATE vectors SET used_at = 100");
        let now = 1_000_000;
        let _ = c.get_at(
            &[LookupKey {
                path: Path::new("C:\\a.jpg"),
                size: 1,
                mtime_ns: 1,
            }],
            now,
        );
        c.prune_with(now, 500, MAX_ROWS);
        assert_eq!(c.count(), 1, "only the used row survives");
        c.put(&[row("C:\\d.jpg", 1, 1, 4), row("C:\\e.jpg", 1, 1, 5)]);
        c.exec("UPDATE vectors SET used_at = 10 WHERE key = 'c:\\d.jpg'");
        c.exec("UPDATE vectors SET used_at = 20 WHERE key = 'c:\\e.jpg'");
        c.exec("UPDATE vectors SET used_at = 30 WHERE key = 'c:\\a.jpg'");
        c.prune_with(40, 1_000, 2);
        assert_eq!(c.count(), 2);
        assert!(look(&c, "C:\\d.jpg", 1, 1).is_none());
    }

    #[test]
    fn test_cache_clear_empties_it() {
        let d = tempfile::tempdir().unwrap();
        let c = Cache::open(&d.path().join("v.sqlite3"), 1);
        let rows: Vec<StoreRow> = (0..3_000)
            .map(|i| row(&format!("C:\\x\\{i}.jpg"), i, 0, 1))
            .collect();
        c.put(&rows);
        c.exec("PRAGMA wal_checkpoint(TRUNCATE)");
        let before = c.info().bytes;
        c.clear();
        assert_eq!(c.count(), 0);
        assert!(c.info().bytes < before, "VACUUM shrank the file");
        assert!(look(&c, "C:\\x\\1.jpg", 1, 0).is_none());
    }

    #[test]
    fn test_a_broken_cache_never_breaks_anything() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("v.sqlite3");
        std::fs::write(&p, vec![0x5Au8; 8192]).unwrap();
        let c = Cache::open(&p, 1);
        assert!(c.is_available(), "recreated");
        assert_eq!(
            std::fs::read(d.path().join("v.sqlite3.corrupt"))
                .unwrap()
                .len(),
            8192
        );
        // An unusable location: every method is a no-op.
        let blocker = d.path().join("not-a-dir");
        std::fs::write(&blocker, "x").unwrap();
        let c = Cache::open(&blocker.join("nested").join("v.sqlite3"), 1);
        assert!(!c.is_available());
        c.put(&[row("C:\\a.jpg", 1, 1, 1)]);
        assert!(look(&c, "C:\\a.jpg", 1, 1).is_none());
        c.rename(&[(PathBuf::from("C:\\a.jpg"), PathBuf::from("C:\\b.jpg"))]);
        c.prune();
        c.clear();
        assert_eq!(c.count(), 0);
        assert_eq!(c.info().entries, 0);
    }

    #[test]
    fn bad_rows_are_misses_not_panics() {
        let d = tempfile::tempdir().unwrap();
        let c = Cache::open(&d.path().join("v.sqlite3"), 1);
        c.put(&[row("C:\\a.jpg", 1, 1, 1), row("C:\\b.jpg", 1, 1, 2)]);
        c.exec("UPDATE vectors SET vector = x'0102' WHERE key = 'c:\\a.jpg'");
        c.exec("UPDATE vectors SET width = -5, format = 7 WHERE key = 'c:\\b.jpg'");
        assert!(look(&c, "C:\\a.jpg", 1, 1).is_none());
        assert!(look(&c, "C:\\b.jpg", 1, 1).is_none());
    }
}
