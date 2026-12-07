//! The `thumb` protocol's pure parts (IPC.md "Thumbnails"): the URL parser
//! and the LIFO render pool.
//!
//! WebView2 serves the protocol as `http://thumb.localhost/<scanId>/<fileId>?w=<px>`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

/// The largest box a request may ask for (the top bucket).
pub const MAX_W: u32 = 2560;

/// A parsed thumbnail request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThumbRequest {
    /// The scan the URL was built for.
    pub scan_id: u64,
    /// The file id within that scan.
    pub file_id: u32,
    /// The box in device pixels, clamped to 1..=[`MAX_W`].
    pub w: u32,
}

/// Only ASCII digits, at least one. No sign, no spaces.
fn digits(s: &str) -> Option<&str> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then_some(s)
}

/// Parses the path and query of a thumbnail URL. The path must be exactly
/// `/<u64>/<u32>`, and the query exactly `w=<digits>`. A `w` beyond
/// [`MAX_W`] (also one too large for any integer type) becomes [`MAX_W`],
/// 0 becomes 1. Anything else gives `None`.
pub fn parse(path: &str, query: Option<&str>) -> Option<ThumbRequest> {
    let rest = path.strip_prefix('/')?;
    let (scan, file) = rest.split_once('/')?;
    let scan_id: u64 = digits(scan)?.parse().ok()?;
    let file_id: u32 = digits(file)?.parse().ok()?;
    let w = parse_w(query)?;
    Some(ThumbRequest {
        scan_id,
        file_id,
        w,
    })
}

/// The query `w=<digits>`, clamped to 1..=[`MAX_W`].
fn parse_w(query: Option<&str>) -> Option<u32> {
    let w = digits(query?.strip_prefix("w=")?)?;
    Some(match w.parse::<u64>() {
        Ok(n) => n.clamp(1, MAX_W as u64) as u32,
        Err(_) => MAX_W, // only digits, so it overflowed: very large
    })
}

/// A last-in, first-out queue: after a fast scroll the newest request (a
/// tile now on screen) is served first.
#[derive(Debug)]
pub struct LifoQueue<T> {
    items: Vec<T>,
}

impl<T> Default for LifoQueue<T> {
    fn default() -> Self {
        Self { items: Vec::new() }
    }
}

impl<T> LifoQueue<T> {
    /// Adds an item.
    pub fn push(&mut self, item: T) {
        self.items.push(item);
    }

    /// Takes the newest item.
    pub fn pop(&mut self) -> Option<T> {
        self.items.pop()
    }

    /// Items waiting.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// True when nothing waits.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

type Job = Box<dyn FnOnce() + Send + 'static>;

struct Shared {
    state: Mutex<(LifoQueue<Job>, bool)>,
    ready: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, (LifoQueue<Job>, bool)> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// A small, dedicated thread pool that runs its jobs newest first. It is
/// separate from the scan's threads, so thumbnails stay responsive while
/// a scan keeps the CPU busy.
pub struct LifoPool {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl LifoPool {
    /// Starts `n` (at least 1) worker threads named `<name>-<i>`.
    pub fn new(n: usize, name: &str) -> std::io::Result<LifoPool> {
        let shared = Arc::new(Shared {
            state: Mutex::new((LifoQueue::default(), false)),
            ready: Condvar::new(),
        });
        let mut threads = Vec::new();
        for i in 0..n.max(1) {
            let s = Arc::clone(&shared);
            threads.push(
                std::thread::Builder::new()
                    .name(format!("{name}-{i}"))
                    .spawn(move || worker(&s))?,
            );
        }
        Ok(LifoPool { shared, threads })
    }

    /// Queues a job. A panicking job is caught; the worker carries on.
    pub fn submit(&self, job: impl FnOnce() + Send + 'static) {
        self.shared.lock().0.push(Box::new(job));
        self.shared.ready.notify_one();
    }

    /// Jobs waiting (not running).
    pub fn pending(&self) -> usize {
        self.shared.lock().0.len()
    }
}

fn worker(s: &Shared) {
    loop {
        let job = {
            let mut g = s.lock();
            loop {
                if g.1 {
                    return;
                }
                if let Some(j) = g.0.pop() {
                    break j;
                }
                g = s.ready.wait(g).unwrap_or_else(|p| p.into_inner());
            }
        };
        let _ = catch_unwind(AssertUnwindSafe(job));
    }
}

impl Drop for LifoPool {
    /// Stops the workers after their current job; queued jobs are dropped.
    fn drop(&mut self) {
        self.shared.lock().1 = true;
        self.shared.ready.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn req(scan_id: u64, file_id: u32, w: u32) -> Option<ThumbRequest> {
        Some(ThumbRequest {
            scan_id,
            file_id,
            w,
        })
    }

    #[test]
    fn parses_good_urls() {
        assert_eq!(parse("/7/42", Some("w=256")), req(7, 42, 256));
        assert_eq!(
            parse("/1763000000000/0", Some("w=1")),
            req(1_763_000_000_000, 0, 1)
        );
        assert_eq!(parse("/7/42", Some("w=0")), req(7, 42, 1));
        assert_eq!(parse("/7/42", Some("w=2561")), req(7, 42, MAX_W));
        assert_eq!(
            parse("/7/42", Some("w=99999999999999999999999")),
            req(7, 42, MAX_W)
        );
        assert_eq!(parse("/7/42", Some("w=007")), req(7, 42, 7));
    }

    #[test]
    fn rejects_bad_urls() {
        for (p, q) in [
            ("/7/42", None),
            ("/7/42", Some("")),
            ("/7/42", Some("w=")),
            ("/7/42", Some("w=-5")),
            ("/7/42", Some("w=12px")),
            ("/7/42", Some("w=12&x=1")),
            ("/7/42", Some("x=1&w=12")),
            ("/7/42", Some("W=12")),
            ("/7", Some("w=12")),
            ("/7/42/", Some("w=12")),
            ("/7/42/3", Some("w=12")),
            ("7/42", Some("w=12")),
            ("//42", Some("w=12")),
            ("/7/", Some("w=12")),
            ("/-7/42", Some("w=12")),
            ("/+7/42", Some("w=12")),
            ("/7/4294967296", Some("w=12")),           // beyond u32
            ("/18446744073709551616/1", Some("w=12")), // beyond u64
            ("/7/0x1", Some("w=12")),
            ("/7/%34", Some("w=12")),
            ("/7/ 4", Some("w=12")),
            ("/picked/17", Some("w=12")),
            ("", Some("w=12")),
            ("/", Some("w=12")),
        ] {
            assert_eq!(parse(p, q), None, "{p:?} {q:?}");
        }
    }

    #[test]
    fn lifo_queue_order() {
        let mut q = LifoQueue::default();
        assert!(q.is_empty());
        q.push(1);
        q.push(2);
        q.push(3);
        assert_eq!(q.len(), 3);
        assert_eq!(q.pop(), Some(3));
        q.push(4);
        assert_eq!(q.pop(), Some(4));
        assert_eq!(q.pop(), Some(2));
        assert_eq!(q.pop(), Some(1));
        assert_eq!(q.pop(), None);
    }

    #[test]
    fn pool_serves_newest_first_and_survives_panics() {
        let pool = LifoPool::new(1, "test-thumb").unwrap();
        // Hold the only worker until every job is queued.
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let (started_tx, started_rx) = mpsc::channel::<()>();
        pool.submit(move || {
            started_tx.send(()).unwrap();
            gate_rx.recv().unwrap();
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let (tx, rx) = mpsc::channel();
        for i in 1..=4 {
            let tx = tx.clone();
            pool.submit(move || {
                if i == 2 {
                    panic!("job panic (expected in this test)");
                }
                tx.send(i).unwrap();
            });
        }
        assert_eq!(pool.pending(), 4);
        gate_tx.send(()).unwrap();
        let got: Vec<i32> = (0..3)
            .map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap())
            .collect();
        assert_eq!(got, vec![4, 3, 1]);
    }
}
