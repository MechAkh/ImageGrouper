//! The analysis: discover -> cache lookup -> parallel embedding -> cache
//! store -> file table and [`Store`], with throttled progress.
//!
//! The vectors come from an [`Embed`] implementation (the model lives in a
//! later crate; the tests use a fake). The analysis does not group: the app
//! groups the result (phase `grouping`) with [`crate::cluster::group`], so
//! that moving the slider regroups from memory without reading a file.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use rayon::prelude::*;

use crate::cache::{Cache, CachedVector, LookupKey, StoreRow};
use crate::discover::{DiscoveredFile, discover};
use crate::files::{FileRecord, FileTable};
use crate::model::{Phase, ScanError, ScanProgress, ScanRequest};
use crate::vector::{DIM, Store};

/// What the model gives for one image.
#[derive(Clone, Debug, PartialEq)]
pub struct Embedded {
    /// The vector (normalised again by the store).
    pub vector: [f32; DIM],
    /// Pixels.
    pub width: u32,
    /// Pixels.
    pub height: u32,
    /// "JPEG", "PNG", …
    pub format: String,
}

/// Computes the vector of one image. `Err` is a file that could not be read
/// or decoded; it is reported, not fatal.
pub trait Embed: Sync {
    /// Embeds the image at `path`.
    fn embed(&self, path: &Path) -> Result<Embedded, String>;
}

/// Most errors kept in a result.
pub const MAX_ERRORS: usize = 2_000;
/// Rows per cache write during a scan.
const CACHE_FLUSH: usize = 500;

/// Options of one analysis.
#[derive(Clone, Debug, PartialEq)]
pub struct ScanOptions {
    /// The id echoed in every progress event and the result.
    pub scan_id: u64,
    /// Folders to scan.
    pub folders: Vec<String>,
    /// Scan sub-folders.
    pub recursive: bool,
    /// Use the cache (when one is given to [`scan`]).
    pub use_cache: bool,
    /// Threads of the embedding phase; `None` uses the global rayon pool.
    pub threads: Option<usize>,
    /// Least time between two throttled progress events.
    pub progress_interval: Duration,
    /// Most errors kept in the result.
    pub max_errors: usize,
}

impl ScanOptions {
    /// Options from a `start_scan` request.
    pub fn from_request(scan_id: u64, r: &ScanRequest) -> Self {
        Self {
            scan_id,
            folders: r.folders.clone(),
            recursive: r.recursive,
            use_cache: r.use_cache,
            threads: None,
            progress_interval: Duration::from_millis(100),
            max_errors: MAX_ERRORS,
        }
    }
}

/// A finished analysis: the files with a vector and their vectors.
#[derive(Clone, Debug, PartialEq)]
pub struct Analysis {
    /// The analysis id.
    pub scan_id: u64,
    /// The folders as requested.
    pub folders: Vec<String>,
    /// The files with a vector, sorted by path; id = index.
    pub files: FileTable,
    /// Vector `i` belongs to file `i`.
    pub store: Store,
    /// Errors, sorted by path within each kind, at most `max_errors`.
    pub errors: Vec<ScanError>,
    /// All errors, also those not kept.
    pub error_count: u64,
    /// Image files with a vector.
    pub scanned: u64,
    /// Vectors from the cache.
    pub cached: u64,
    /// Unreadable files.
    pub failed: u64,
    /// Online-only files skipped.
    pub skipped: u64,
    /// Time of the analysis.
    pub elapsed_ms: u64,
}

/// How an analysis ended.
#[derive(Clone, Debug, PartialEq)]
pub enum ScanOutcome {
    /// It ran to the end.
    Completed(Box<Analysis>),
    /// The cancel flag was set.
    Cancelled,
    /// An internal error (a panic) stopped it.
    Failed(String),
}

struct Reporter<'a> {
    cb: &'a mut dyn FnMut(ScanProgress),
    scan_id: u64,
    interval: Duration,
    last: Option<Instant>,
    phase: Phase,
    phase_start: Instant,
    done_at_start: u64,
    cached: u64,
    failed: u64,
    skipped: u64,
}

impl Reporter<'_> {
    /// Starts a phase; always emits.
    fn phase(&mut self, phase: Phase, done: u64, total: Option<u64>) {
        self.phase = phase;
        self.phase_start = Instant::now();
        self.done_at_start = done;
        self.emit(true, done, total, None);
    }

    /// Emits when the interval has passed (or `force`).
    fn emit(&mut self, force: bool, done: u64, total: Option<u64>, current: Option<&Path>) {
        let now = Instant::now();
        if !force
            && self
                .last
                .is_some_and(|t| now.duration_since(t) < self.interval)
        {
            return;
        }
        self.last = Some(now);
        let secs = now.duration_since(self.phase_start).as_secs_f64();
        let work = done.saturating_sub(self.done_at_start);
        let rate = if secs >= 0.25 && work > 0 {
            work as f64 / secs
        } else {
            0.0
        };
        let eta_seconds = match total {
            Some(t) if rate > 0.0 => Some(t.saturating_sub(done) as f64 / rate),
            _ => None,
        };
        (self.cb)(ScanProgress {
            scan_id: self.scan_id,
            phase: self.phase,
            done,
            total,
            cached: self.cached,
            failed: self.failed,
            skipped: self.skipped,
            rate,
            eta_seconds,
            current: current.map(|p| p.to_string_lossy().into_owned()),
        });
    }
}

fn panic_text(e: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = e.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = e.downcast_ref::<String>() {
        s.clone()
    } else {
        "internal error".to_string()
    }
}

/// Runs an analysis. Blocks until it is done; call it from a worker thread.
/// `progress` is called on the calling thread: at most about once per
/// `progress_interval`, plus once at each phase change. `cancel` is checked
/// between files; what was embedded before a cancel is still cached.
pub fn scan(
    options: &ScanOptions,
    embedder: &dyn Embed,
    cache: Option<&Cache>,
    progress: &mut dyn FnMut(ScanProgress),
    cancel: &AtomicBool,
) -> ScanOutcome {
    let pool = match options.threads {
        Some(n) if n > 0 => rayon::ThreadPoolBuilder::new().num_threads(n).build().ok(),
        _ => None,
    };
    let res = catch_unwind(AssertUnwindSafe(|| {
        scan_inner(options, embedder, cache, cancel, progress, pool.as_ref())
    }));
    match res {
        Ok(o) => o,
        Err(e) => ScanOutcome::Failed(panic_text(e.as_ref())),
    }
}

fn in_pool<R: Send>(pool: Option<&rayon::ThreadPool>, f: impl FnOnce() -> R + Send) -> R {
    match pool {
        Some(p) => p.install(f),
        None => f(),
    }
}

fn scan_inner(
    o: &ScanOptions,
    embedder: &dyn Embed,
    cache: Option<&Cache>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(ScanProgress),
    pool: Option<&rayon::ThreadPool>,
) -> ScanOutcome {
    let started = Instant::now();
    let cache = if o.use_cache { cache } else { None };
    let mut rep = Reporter {
        cb: progress,
        scan_id: o.scan_id,
        interval: o.progress_interval,
        last: None,
        phase: Phase::Discovering,
        phase_start: started,
        done_at_start: 0,
        cached: 0,
        failed: 0,
        skipped: 0,
    };

    // 1. Discover.
    rep.phase(Phase::Discovering, 0, None);
    let folders: Vec<PathBuf> = o.folders.iter().map(PathBuf::from).collect();
    let disc = discover(&folders, o.recursive, cancel, &mut |n, p| {
        rep.emit(false, n, None, Some(p))
    });
    if disc.cancelled || cancel.load(Ordering::Relaxed) {
        return ScanOutcome::Cancelled;
    }
    rep.skipped = disc.online_only;
    let files: Vec<DiscoveredFile> = disc.files;
    let n = files.len();

    // 2. Cache lookup.
    let mut found: Vec<Option<CachedVector>> = vec![None; n];
    if let Some(c) = cache {
        for (ci, chunk) in files.chunks(5_000).enumerate() {
            let keys: Vec<LookupKey> = chunk
                .iter()
                .map(|f| LookupKey {
                    path: &f.path,
                    size: f.size,
                    mtime_ns: f.mtime_ns,
                })
                .collect();
            for (j, hit) in c.get(&keys).into_iter().enumerate() {
                if hit.is_some() {
                    rep.cached += 1;
                }
                found[ci * 5_000 + j] = hit;
            }
            if cancel.load(Ordering::Relaxed) {
                return ScanOutcome::Cancelled;
            }
        }
    }

    // 3. Embed the rest, in parallel; count in completion order.
    let todo: Vec<usize> = (0..n).filter(|&i| found[i].is_none()).collect();
    rep.phase(Phase::Embedding, rep.cached, Some(n as u64));
    let mut errors_embed: Vec<ScanError> = Vec::new();
    let mut fresh: Vec<StoreRow> = Vec::new();
    let (tx, rx) = mpsc::channel::<(usize, Result<Embedded, String>)>();
    let mut done = rep.cached;
    std::thread::scope(|s| {
        let files = &files;
        let todo = &todo;
        s.spawn(move || {
            in_pool(pool, || {
                todo.par_iter().for_each_with(tx, |tx, &i| {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let path = &files[i].path;
                    let r = catch_unwind(AssertUnwindSafe(|| embedder.embed(path))).unwrap_or_else(
                        |e| Err(format!("decoder failure: {}", panic_text(e.as_ref()))),
                    );
                    let _ = tx.send((i, r));
                });
            });
        });
        loop {
            match rx.recv_timeout(o.progress_interval) {
                Ok((i, r)) => {
                    done += 1;
                    let f = &files[i];
                    match r {
                        Ok(e) => {
                            let v = CachedVector {
                                vector: e.vector,
                                width: e.width,
                                height: e.height,
                                format: e.format,
                            };
                            if let Some(c) = cache {
                                fresh.push(StoreRow {
                                    path: f.path.clone(),
                                    size: f.size,
                                    mtime_ns: f.mtime_ns,
                                    value: v.clone(),
                                });
                                if fresh.len() >= CACHE_FLUSH {
                                    c.put(&fresh);
                                    fresh.clear();
                                }
                            }
                            found[i] = Some(v);
                        }
                        Err(message) => {
                            rep.failed += 1;
                            errors_embed.push(ScanError {
                                path: f.path.to_string_lossy().into_owned(),
                                message,
                            });
                        }
                    }
                    rep.emit(false, done, Some(n as u64), Some(&f.path));
                }
                Err(RecvTimeoutError::Timeout) => rep.emit(false, done, Some(n as u64), None),
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    if let Some(c) = cache {
        c.put(&fresh);
    }
    if cancel.load(Ordering::Relaxed) {
        return ScanOutcome::Cancelled;
    }
    rep.emit(true, done, Some(n as u64), None);

    // 4. The file table and the store, in path order.
    let mut records = Vec::new();
    let mut store = Store::with_capacity(n);
    for (f, v) in files.into_iter().zip(found) {
        let Some(v) = v else { continue };
        store.push(&v.vector);
        records.push(FileRecord {
            id: 0,
            path: f.path,
            root: f.root,
            size: f.size,
            mtime_ns: f.mtime_ns,
            width: v.width,
            height: v.height,
            format: v.format,
        });
    }
    errors_embed.sort_by(|a, b| a.path.cmp(&b.path));
    let mut errors = disc.errors;
    errors.extend(errors_embed);
    let error_count = errors.len() as u64;
    errors.truncate(o.max_errors);
    if let Some(c) = cache {
        c.prune();
    }
    let table = FileTable::new(records);
    ScanOutcome::Completed(Box::new(Analysis {
        scan_id: o.scan_id,
        folders: o.folders.clone(),
        scanned: table.len() as u64,
        files: table,
        store,
        errors,
        error_count,
        cached: rep.cached,
        failed: rep.failed,
        skipped: rep.skipped,
        elapsed_ms: started.elapsed().as_millis() as u64,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::AtomicUsize;

    use crate::testutil::Rng;

    /// Derives a vector from the file's bytes: the same bytes give the same
    /// vector. Text "error" fails, "panic" panics.
    struct Fake<'a> {
        calls: AtomicUsize,
        delay: Duration,
        cancel_after: Option<(usize, &'a AtomicBool)>,
    }

    impl Fake<'_> {
        fn new() -> Self {
            Self {
                calls: AtomicUsize::new(0),
                delay: Duration::ZERO,
                cancel_after: None,
            }
        }
    }

    impl Embed for Fake<'_> {
        fn embed(&self, path: &Path) -> Result<Embedded, String> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some((after, flag)) = self.cancel_after
                && n >= after
            {
                flag.store(true, Ordering::SeqCst);
            }
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
            let bytes = fs::read(path).map_err(|e| e.to_string())?;
            match bytes.as_slice() {
                b"error" => return Err("unreadable".into()),
                b"panic" => panic!("fake decoder panic"),
                _ => {}
            }
            let mut seed = 0xcbf2_9ce4_8422_2325u64;
            for b in &bytes {
                seed = (seed ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
            }
            let mut rng = Rng::new(seed);
            let mut vector = [0f32; DIM];
            for v in &mut vector {
                *v = rng.normal() as f32;
            }
            Ok(Embedded {
                vector,
                width: bytes.len() as u32,
                height: 10,
                format: "JPEG".into(),
            })
        }
    }

    fn opts(root: &Path) -> ScanOptions {
        ScanOptions::from_request(
            9,
            &ScanRequest {
                folders: vec![root.to_string_lossy().into_owned()],
                recursive: true,
                use_cache: true,
            },
        )
    }

    fn write(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    fn library() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        write(&root, "a/one.jpg", "one");
        write(&root, "a/one_copy.jpg", "one");
        write(&root, "b/two.png", "two two");
        write(&root, "c/bad.jpg", "error");
        write(&root, "c/notes.txt", "one");
        (t, root)
    }

    fn completed(o: ScanOutcome) -> Analysis {
        match o {
            ScanOutcome::Completed(r) => *r,
            other => panic!("expected completed, got {other:?}"),
        }
    }

    #[test]
    fn end_to_end_with_cache_reuse() {
        let (_t, root) = library();
        let db = tempfile::tempdir().unwrap();
        let cache = Cache::open(&db.path().join("v.sqlite3"), 1);
        let fake = Fake::new();
        let mut events = Vec::new();
        let r = completed(scan(
            &opts(&root),
            &fake,
            Some(&cache),
            &mut |p| events.push(p),
            &AtomicBool::new(false),
        ));
        assert_eq!(fake.calls.load(Ordering::SeqCst), 4);
        assert_eq!(r.scan_id, 9);
        assert_eq!(r.scanned, 3);
        assert_eq!(r.files.len(), 3);
        assert_eq!(r.store.len(), 3);
        assert_eq!(r.failed, 1);
        assert_eq!(r.error_count, 1);
        assert!(r.errors[0].path.ends_with("bad.jpg"));
        let names: Vec<String> = r.files.iter().map(|f| f.name()).collect();
        assert_eq!(names, vec!["one.jpg", "one_copy.jpg", "two.png"]);
        assert!(r.files.iter().all(|f| f.root == root));
        assert_eq!(r.files.get(2).unwrap().width, 7);
        // Same bytes, same vector.
        assert!((r.store.cos(0, 1) - 1.0).abs() < 1e-6);
        assert!(events.iter().all(|e| e.scan_id == 9));
        assert_eq!(cache.count(), 3, "errors are not cached");

        let fake2 = Fake::new();
        let r2 = completed(scan(
            &opts(&root),
            &fake2,
            Some(&cache),
            &mut |_| {},
            &AtomicBool::new(false),
        ));
        assert_eq!(fake2.calls.load(Ordering::SeqCst), 1, "only the bad file");
        assert_eq!(r2.cached, 3);
        assert_eq!(r2.files, r.files);
        for i in 0..3 {
            assert!((r2.store.cos(i, i) - 1.0).abs() < 1e-5);
            assert!((r2.store.cos(i, (i + 1) % 3) - r.store.cos(i, (i + 1) % 3)).abs() < 1e-3);
        }

        let fake3 = Fake::new();
        let mut o = opts(&root);
        o.use_cache = false;
        let r3 = completed(scan(
            &o,
            &fake3,
            Some(&cache),
            &mut |_| {},
            &AtomicBool::new(false),
        ));
        assert_eq!(fake3.calls.load(Ordering::SeqCst), 4);
        assert_eq!(r3.cached, 0);
    }

    #[test]
    fn test_one_bad_file_does_not_lose_the_rest() {
        let (_t, root) = library();
        write(&root, "d/boom.jpg", "panic");
        let r = completed(scan(
            &opts(&root),
            &Fake::new(),
            None,
            &mut |_| {},
            &AtomicBool::new(false),
        ));
        assert_eq!(r.failed, 2);
        assert_eq!(r.scanned, 3);
        assert!(
            r.errors
                .iter()
                .any(|e| e.message.contains("fake decoder panic"))
        );
    }

    #[test]
    fn error_list_is_capped() {
        let t = tempfile::tempdir().unwrap();
        for i in 0..30 {
            write(t.path(), &format!("e{i:02}.jpg"), "error");
        }
        let mut o = opts(t.path());
        o.max_errors = 10;
        let r = completed(scan(
            &o,
            &Fake::new(),
            None,
            &mut |_| {},
            &AtomicBool::new(false),
        ));
        assert_eq!(r.errors.len(), 10);
        assert_eq!(r.error_count, 30);
        assert!(r.errors[0].path.ends_with("e00.jpg"));
        assert_eq!(MAX_ERRORS, 2_000);
    }

    #[test]
    fn test_cancelling_a_scan_stops_it_and_keeps_the_cache() {
        let t = tempfile::tempdir().unwrap();
        for i in 0..2_000 {
            write(t.path(), &format!("f{i:04}.jpg"), &format!("{i}"));
        }
        let db = tempfile::tempdir().unwrap();
        let cache = Cache::open(&db.path().join("v.sqlite3"), 1);
        let cancel = AtomicBool::new(false);
        let fake = Fake {
            calls: AtomicUsize::new(0),
            delay: Duration::from_millis(20),
            cancel_after: Some((40, &cancel)),
        };
        let mut o = opts(t.path());
        o.threads = Some(4);
        let t0 = Instant::now();
        let out = scan(&o, &fake, Some(&cache), &mut |_| {}, &cancel);
        assert_eq!(out, ScanOutcome::Cancelled);
        assert!(t0.elapsed() < Duration::from_secs(3));
        let calls = fake.calls.load(Ordering::SeqCst) as u64;
        assert!(calls < 100, "stopped early: {calls}");
        assert_eq!(cache.count(), calls, "everything embedded was cached");
    }

    #[test]
    fn progress_phases_and_throttling() {
        let t = tempfile::tempdir().unwrap();
        for i in 0..600 {
            write(t.path(), &format!("p{i:04}.jpg"), &format!("{i}"));
        }
        let fake = Fake {
            calls: AtomicUsize::new(0),
            delay: Duration::from_millis(2),
            cancel_after: None,
        };
        let mut o = opts(t.path());
        o.threads = Some(2);
        let mut events: Vec<(Instant, ScanProgress)> = Vec::new();
        let r = completed(scan(
            &o,
            &fake,
            None,
            &mut |p| events.push((Instant::now(), p)),
            &AtomicBool::new(false),
        ));
        assert_eq!(r.scanned, 600);
        let mut phases: Vec<Phase> = events.iter().map(|e| e.1.phase).collect();
        phases.dedup();
        assert_eq!(phases, vec![Phase::Discovering, Phase::Embedding]);
        for w in events.windows(2) {
            if w[0].1.phase == w[1].1.phase && w[1].1.done < 600 {
                let gap = w[1].0.duration_since(w[0].0);
                assert!(gap >= Duration::from_millis(90), "gap {gap:?}");
            }
        }
        let emb: Vec<&ScanProgress> = events
            .iter()
            .map(|e| &e.1)
            .filter(|p| p.phase == Phase::Embedding)
            .collect();
        assert!(emb.len() >= 3 && emb.len() < 30, "{}", emb.len());
        assert!(emb.iter().all(|p| p.total == Some(600)));
        assert!(emb.windows(2).all(|w| w[0].done <= w[1].done));
        assert_eq!(emb.last().unwrap().done, 600);
        assert!(emb.iter().any(|p| p.rate > 0.0 && p.eta_seconds.is_some()));
        assert!(
            events
                .iter()
                .filter(|e| e.1.phase == Phase::Discovering)
                .all(|e| e.1.total.is_none())
        );
    }

    #[test]
    fn missing_folder_is_an_error_not_a_failure() {
        let t = tempfile::tempdir().unwrap();
        let r = completed(scan(
            &opts(&t.path().join("nope")),
            &Fake::new(),
            None,
            &mut |_| {},
            &AtomicBool::new(false),
        ));
        assert_eq!(r.error_count, 1);
        assert_eq!(r.scanned, 0);
    }
}
