//! The near-pair search: every pair of vectors with a cosine at or above a
//! limit, exact.
//!
//! The rows are cut into blocks of [`BLOCK_ROWS`]; a block is compared with
//! every later vector by a 4-row dot-product kernel, and the blocks run in
//! parallel with rayon, one batch of blocks at a time. Memory is bounded by
//! the batch, never by n²: only the pairs that pass are kept.
//!
//! Do not add a projection-bounded or LSH search here. The Python version
//! measured one on 2,400 real images: it was correct and slower at every
//! radius tried (0.1×, 0.6×, 0.5×), because its window does not stay narrow
//! as the collection grows.

use rayon::prelude::*;

use crate::vector::{Store, dot, dot4};

/// The most pairs kept, so that a hopelessly loose search of a huge folder
/// degrades into "fewer links found" instead of exhausting memory. 12 bytes
/// a pair: about 72 MB.
pub const MAX_PAIRS: usize = 6_000_000;
/// Rows per block.
pub const BLOCK_ROWS: usize = 32;

/// The result of a search.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pairs {
    /// `(i, j, cos)` with `i < j`, sorted by `(i, j)`.
    pub pairs: Vec<(u32, u32, f32)>,
    /// True when the cap was reached: the list is then incomplete (it holds
    /// the first pairs in `(i, j)` order) and the app should tell the user
    /// that the similarity is too loose for this collection.
    pub capped: bool,
}

/// Every pair with `cos >= min_cos`, capped at [`MAX_PAIRS`].
pub fn pairs_within(store: &Store, min_cos: f64) -> Pairs {
    pairs_within_capped(store, min_cos, MAX_PAIRS)
}

/// [`pairs_within`] with an explicit cap.
pub fn pairs_within_capped(store: &Store, min_cos: f64, cap: usize) -> Pairs {
    let n = store.len();
    let mut out = Pairs::default();
    if n < 2 {
        return out;
    }
    let blocks: Vec<usize> = (0..n.div_ceil(BLOCK_ROWS)).collect();
    let batch = rayon::current_num_threads().max(1) * 2;
    for chunk in blocks.chunks(batch) {
        let room = cap - out.pairs.len();
        let found: Vec<Vec<(u32, u32, f32)>> = chunk
            .par_iter()
            .map(|&b| block_pairs(store, b * BLOCK_ROWS, min_cos, room))
            .collect();
        for mut part in found {
            let room = cap - out.pairs.len();
            if part.len() >= room {
                // Trim inside the block too: a small collection is one
                // single batch, so a check between batches alone would never
                // fire.
                part.truncate(room);
                out.pairs.extend(part);
                out.capped = true;
                return out;
            }
            out.pairs.extend(part);
        }
    }
    out
}

/// The pairs `(i, j)` with `i` in the block starting at `r0` and `j > i`,
/// sorted, at most `limit` (+ 1 so the caller can tell the cap was hit).
fn block_pairs(store: &Store, r0: usize, min_cos: f64, limit: usize) -> Vec<(u32, u32, f32)> {
    let n = store.len();
    let r1 = (r0 + BLOCK_ROWS).min(n);
    let mut out: Vec<(u32, u32, f32)> = Vec::new();
    let keep = |out: &mut Vec<(u32, u32, f32)>, i: usize, j: usize, c: f32| {
        if f64::from(c) >= min_cos {
            out.push((i as u32, j as u32, c));
        }
    };
    // Inside the block: the triangle.
    for i in r0..r1 {
        for j in i + 1..r1 {
            keep(&mut out, i, j, store.cos(i, j));
        }
    }
    // Every later vector against the whole block, four rows at a time.
    let quads = (r1 - r0) / 4;
    for j in r1..n {
        let b = store.get(j);
        for q in 0..quads {
            let i = r0 + q * 4;
            let c = dot4(
                store.get(i),
                store.get(i + 1),
                store.get(i + 2),
                store.get(i + 3),
                b,
            );
            for (k, ck) in c.iter().enumerate() {
                keep(&mut out, i + k, j, *ck);
            }
        }
        for i in r0 + quads * 4..r1 {
            keep(&mut out, i, j, dot(store.get(i), b));
        }
        if out.len() > limit {
            break;
        }
    }
    out.sort_unstable_by_key(|p| (p.0, p.1));
    if out.len() > limit {
        // The block stopped early at some column j: the pairs it has are
        // not the first ones in (i, j) order for every row. Recompute the
        // exact prefix row by row, which is cheap because the cap is near.
        return block_prefix(store, r0, r1, min_cos, limit + 1);
    }
    out
}

/// The first `limit` pairs of rows `r0..r1` in `(i, j)` order.
fn block_prefix(
    store: &Store,
    r0: usize,
    r1: usize,
    min_cos: f64,
    limit: usize,
) -> Vec<(u32, u32, f32)> {
    let n = store.len();
    let mut out = Vec::new();
    for i in r0..r1 {
        for j in i + 1..n {
            let c = store.cos(i, j);
            if f64::from(c) >= min_cos {
                out.push((i as u32, j as u32, c));
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{planted, random_store};
    use crate::vector::{DIM, min_cosine};

    /// The naive reference: every pair, one at a time.
    fn naive(store: &Store, min_cos: f64) -> Vec<(u32, u32, f32)> {
        let mut out = Vec::new();
        for i in 0..store.len() {
            for j in i + 1..store.len() {
                let c = dot(store.get(i), store.get(j));
                if f64::from(c) >= min_cos {
                    out.push((i as u32, j as u32, c));
                }
            }
        }
        out
    }

    /// The safety net for the blocked, parallel search: the same pairs,
    /// bit for bit, as a naive all-pairs loop, at several sizes (one of them
    /// larger than a block and not a multiple of four) and thresholds. The
    /// guard makes sure the fixture really produced pairs: an earlier
    /// cross-check passed while comparing two empty sets.
    #[test]
    fn test_search_matches_naive_all_pairs() {
        for (n, seed) in [(2usize, 1u64), (7, 2), (31, 3), (33, 4), (150, 5), (403, 6)] {
            let (store, _) = planted(n, (n / 25).max(2), 0.35, seed);
            for pct in [30.0, 50.0, 70.0, 90.0] {
                let min = min_cosine(pct);
                let got = pairs_within(&store, min);
                let want = naive(&store, min);
                assert!(!got.capped);
                assert_eq!(got.pairs, want, "n {n} at {pct}%");
            }
            if n >= 150 {
                let want = naive(&store, min_cosine(50.0));
                assert!(want.len() > 50, "n {n}: only {} pairs", want.len());
            }
        }
    }

    #[test]
    fn test_search_is_the_same_in_any_thread_count() {
        let (store, _) = planted(300, 12, 0.35, 9);
        let min = min_cosine(50.0);
        let one = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap()
            .install(|| pairs_within(&store, min));
        let many = rayon::ThreadPoolBuilder::new()
            .num_threads(7)
            .build()
            .unwrap()
            .install(|| pairs_within(&store, min));
        assert!(!one.pairs.is_empty());
        assert_eq!(one, many);
    }

    /// A limit loose enough to link everything must not eat all memory: the
    /// cap trims inside a block as well as between blocks, and the result is
    /// exactly the first `cap` pairs of the full list.
    #[test]
    fn test_near_pairs_caps_runaway_link_counts() {
        let (store, _) = planted(600, 20, 0.35, 8);
        let all = naive(&store, f64::NEG_INFINITY);
        assert_eq!(all.len(), 600 * 599 / 2);
        for cap in [1usize, 30, 500, 9_000, 100_000] {
            let got = pairs_within_capped(&store, f64::NEG_INFINITY, cap);
            assert!(got.capped, "cap {cap}");
            assert_eq!(got.pairs.len(), cap);
            assert_eq!(got.pairs[..], all[..cap], "cap {cap}");
        }
        // A cap of exactly the full count still reports that it was reached.
        let got = pairs_within_capped(&store, f64::NEG_INFINITY, all.len());
        assert_eq!(got.pairs.len(), all.len());
        let got = pairs_within_capped(&store, f64::NEG_INFINITY, all.len() + 1);
        assert!(!got.capped);
        assert_eq!(got.pairs, all);
    }

    /// Everything at or below the floor maps to 0%, so "0%" must mean every
    /// pair, opposite vectors included.
    #[test]
    fn test_radius_one_really_means_every_pair() {
        let mut s = Store::new();
        let mut v = [0f32; DIM];
        v[0] = 1.0;
        s.push(&v);
        v[0] = -1.0;
        s.push(&v);
        let mut w = [0f32; DIM];
        w[1] = 1.0;
        s.push(&w);
        let got = pairs_within(&s, min_cosine(0.0));
        assert_eq!(got.pairs.len(), 3);
    }

    #[test]
    fn tiny_inputs() {
        assert!(pairs_within(&Store::new(), 0.0).pairs.is_empty());
        assert!(pairs_within(&random_store(1, 1), -2.0).pairs.is_empty());
    }

    /// Benchmark (release): 20,000 vectors at similarity 50. Target < 5 s on
    /// an 8-core PC. `cargo test -p igcore --release -- --ignored --nocapture bench_search`
    #[test]
    #[ignore]
    fn bench_search_20000_at_50() {
        let (store, _) = planted(20_000, 800, 0.35, 11);
        let t = std::time::Instant::now();
        let p = pairs_within(&store, min_cosine(50.0));
        println!(
            "bench_search: 20000 vectors at 50%: {} pairs, capped {}, {:.2} s, {} threads",
            p.pairs.len(),
            p.capped,
            t.elapsed().as_secs_f64(),
            rayon::current_num_threads()
        );
    }
}
