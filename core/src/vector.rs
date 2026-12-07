//! Vectors and the similarity scale.
//!
//! Every image is one unit-length 384-d vector (DINOv2-small). Similarity is
//! the cosine, rescaled so that the slider spans a range that is actually
//! reachable (the Python app's scale, ported exactly):
//!
//! ```text
//! similarity % = clamp((cos - COSINE_FLOOR) / (1 - COSINE_FLOOR), 0, 1) * 100
//! ```
//!
//! `COSINE_FLOOR` is measured, not chosen: over the benchmark, unrelated pairs
//! have median cosine 0.273 and same-album pairs 0.845, so 0.30 puts unrelated
//! pairs near 0% and same-album pairs near 78%. The version before the Python
//! one had a near-constant block in its distance, which put a hard ceiling of
//! 65% on any two distinct pictures; the tests below pin that this scale has
//! no such floor.

use half::f16;

/// Dimensions of a vector.
pub const DIM: usize = 384;
/// Cosine at or below which two pictures are "no more alike than two
/// unrelated ones" (0%).
pub const COSINE_FLOOR: f64 = 0.30;
/// The default slider position: the peak pairwise F1 of complete linkage
/// over the album benchmark (39 albums of 6), with the vectors of the Rust
/// pipeline (F1 0.579 at 60, 0.576 at 62.5, 0.558 at 65; the
/// `calibration_table` test of the app crate prints the table).
pub const DEFAULT_SIMILARITY: u32 = 60;
/// The lowest slider position.
pub const MIN_SIMILARITY: u32 = 30;
/// The highest slider position.
pub const MAX_SIMILARITY: u32 = 95;
/// Bytes of one vector in the cache (f16).
pub const PACKED_BYTES: usize = DIM * 2;

/// Cosine to similarity in percent, clamped to 0..=100.
pub fn similarity_pct(cos: f64) -> f64 {
    let s = (cos - COSINE_FLOOR) / (1.0 - COSINE_FLOOR);
    s.clamp(0.0, 1.0) * 100.0
}

/// The lowest cosine whose similarity is at least `pct` percent. At 0% (or
/// below) every pair qualifies, so this is `-inf`: everything at or below
/// the floor maps to 0%, opposite vectors included.
pub fn min_cosine(pct: f64) -> f64 {
    if pct <= 0.0 {
        return f64::NEG_INFINITY;
    }
    COSINE_FLOOR + pct.min(100.0) / 100.0 * (1.0 - COSINE_FLOOR)
}

/// Rounds to one decimal, as the UI shows it.
pub fn one_decimal(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// The dot product of two vectors. Eight independent lanes, reduced in a
/// fixed order: the same two vectors give the same bits on every call, in
/// any thread, which is what makes the search and the clustering
/// deterministic. [`dot4`] computes exactly the same value per row.
#[inline]
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0f32; 8];
    for (x, y) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0) {
        for k in 0..8 {
            acc[k] += x[k] * y[k];
        }
    }
    reduce8(acc)
}

#[inline]
fn reduce8(a: [f32; 8]) -> f32 {
    ((a[0] + a[4]) + (a[1] + a[5])) + ((a[2] + a[6]) + (a[3] + a[7]))
}

/// Four dot products against one column vector `b`, bit-identical to four
/// calls of [`dot`] but loading `b` once.
#[inline]
pub fn dot4(r0: &[f32], r1: &[f32], r2: &[f32], r3: &[f32], b: &[f32]) -> [f32; 4] {
    let mut a0 = [0f32; 8];
    let mut a1 = [0f32; 8];
    let mut a2 = [0f32; 8];
    let mut a3 = [0f32; 8];
    let chunks = b.len() / 8;
    for c in 0..chunks {
        let o = c * 8;
        let y = &b[o..o + 8];
        let x0 = &r0[o..o + 8];
        let x1 = &r1[o..o + 8];
        let x2 = &r2[o..o + 8];
        let x3 = &r3[o..o + 8];
        for k in 0..8 {
            a0[k] += x0[k] * y[k];
            a1[k] += x1[k] * y[k];
            a2[k] += x2[k] * y[k];
            a3[k] += x3[k] * y[k];
        }
    }
    [reduce8(a0), reduce8(a1), reduce8(a2), reduce8(a3)]
}

/// n vectors in one contiguous buffer; vector `i` is the file with id `i`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Store {
    data: Vec<f32>,
}

impl Store {
    /// An empty store.
    pub fn new() -> Store {
        Store::default()
    }

    /// An empty store with room for `n` vectors.
    pub fn with_capacity(n: usize) -> Store {
        Store {
            data: Vec::with_capacity(n * DIM),
        }
    }

    /// Number of vectors.
    pub fn len(&self) -> usize {
        self.data.len() / DIM
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Appends a vector, normalised to unit length (in f64; a zero vector
    /// stays zero). Panics when `v` does not have [`DIM`] values.
    pub fn push(&mut self, v: &[f32]) {
        assert_eq!(v.len(), DIM, "a vector has {DIM} values");
        let norm = v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
        if norm > 0.0 && norm.is_finite() {
            self.data
                .extend(v.iter().map(|x| (f64::from(*x) / norm) as f32));
        } else {
            self.data.extend(std::iter::repeat_n(0.0, DIM));
        }
    }

    /// Vector `i`.
    #[inline]
    pub fn get(&self, i: usize) -> &[f32] {
        &self.data[i * DIM..(i + 1) * DIM]
    }

    /// The whole buffer (n × DIM).
    pub fn as_slice(&self) -> &[f32] {
        &self.data
    }

    /// Cosine of vectors `i` and `j`.
    #[inline]
    pub fn cos(&self, i: usize, j: usize) -> f32 {
        dot(self.get(i), self.get(j))
    }

    /// Similarity in percent of vectors `i` and `j`.
    pub fn similarity(&self, i: usize, j: usize) -> f64 {
        similarity_pct(f64::from(self.cos(i, j)))
    }
}

/// A vector as f16 bytes (little endian), for the cache. f16 keeps about
/// three significant digits of a unit vector, which moves a cosine by well
/// under 0.001, at half the size of f32.
pub fn pack(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 2);
    for x in v {
        out.extend_from_slice(&f16::from_f32(*x).to_le_bytes());
    }
    out
}

/// The inverse of [`pack`]. `None` unless there are exactly [`DIM`] values.
pub fn unpack(bytes: &[u8]) -> Option<[f32; DIM]> {
    if bytes.len() != PACKED_BYTES {
        return None;
    }
    let mut out = [0f32; DIM];
    for (o, b) in out.iter_mut().zip(bytes.as_chunks::<2>().0) {
        *o = f16::from_le_bytes(*b).to_f32();
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Rng, random_store};

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// The regression test for the bug that made v1 useless: a near-constant
    /// block in the distance put a floor on it and so a ceiling of 65% on the
    /// similarity of any two distinct pictures. The mapping must span the full
    /// range, reach 0 and 100 exactly, and rise strictly in between.
    #[test]
    fn test_distance_mapping_has_no_constant_floor() {
        assert!(close(similarity_pct(1.0), 100.0));
        assert!(close(similarity_pct(COSINE_FLOOR), 0.0));
        assert!(close(similarity_pct(0.0), 0.0), "clipped");
        assert!(close(similarity_pct(-1.0), 0.0));
        let scores: Vec<f64> = (0..=20)
            .map(|k| similarity_pct(COSINE_FLOOR + (1.0 - COSINE_FLOOR) * f64::from(k) / 20.0))
            .collect();
        assert!(scores.windows(2).all(|w| w[1] > w[0]), "{scores:?}");
        assert!(close(scores[0], 0.0));
        assert!(close(scores[20], 100.0));
    }

    /// The other half of the ceiling regression: two vectors that are not
    /// identical (an edited copy of one picture: cosine 0.95) score above the
    /// default and the top of the slider is within reach, yet below 100.
    #[test]
    fn test_a_different_file_can_still_reach_the_top_of_the_slider() {
        let mut rng = Rng::new(3);
        let a: Vec<f32> = (0..DIM).map(|_| rng.normal() as f32).collect();
        let noise: Vec<f32> = (0..DIM).map(|_| rng.normal() as f32).collect();
        let mut store = Store::new();
        store.push(&a);
        // b = a + t * noise with t chosen so that the cosine is near 0.97.
        let b: Vec<f32> = a.iter().zip(&noise).map(|(x, n)| x + 0.25 * n).collect();
        store.push(&b);
        let score = store.similarity(0, 1);
        assert!(
            score > f64::from(MAX_SIMILARITY) - 10.0,
            "an edited copy only scored {score:.1}%"
        );
        assert!(score > f64::from(DEFAULT_SIMILARITY));
        assert!(score < 100.0, "these are not the same vector");
    }

    #[test]
    fn min_cosine_agrees_with_the_scale() {
        for pct in [1.0, 30.0, 50.0, 65.0, 80.0, 95.0, 100.0] {
            assert!(close(similarity_pct(min_cosine(pct)), pct), "{pct}");
        }
        assert_eq!(min_cosine(0.0), f64::NEG_INFINITY);
    }

    #[test]
    fn dot_kernels_agree_bit_for_bit_and_with_f64() {
        let s = random_store(9, 1);
        for i in 0..5 {
            let got = dot4(s.get(i), s.get(i + 1), s.get(i + 2), s.get(i + 3), s.get(8));
            for (r, g) in got.iter().enumerate() {
                assert_eq!(g.to_bits(), dot(s.get(i + r), s.get(8)).to_bits());
                let exact: f64 = s
                    .get(i + r)
                    .iter()
                    .zip(s.get(8))
                    .map(|(a, b)| f64::from(*a) * f64::from(*b))
                    .sum();
                assert!((f64::from(*g) - exact).abs() < 1e-5);
            }
        }
        assert!((s.cos(3, 3) - 1.0).abs() < 1e-5, "unit length");
    }

    #[test]
    fn store_normalises_and_keeps_zero() {
        let mut s = Store::new();
        let mut v = vec![0f32; DIM];
        v[0] = 3.0;
        v[1] = 4.0;
        s.push(&v);
        s.push(&[0.0; DIM]);
        assert_eq!(s.len(), 2);
        assert!((s.get(0)[0] - 0.6).abs() < 1e-7 && (s.get(0)[1] - 0.8).abs() < 1e-7);
        assert!(s.get(1).iter().all(|x| *x == 0.0));
    }

    #[test]
    fn test_float16_round_trip_is_faithful() {
        let s = random_store(1, 4);
        let back = unpack(&pack(s.get(0))).unwrap();
        let max = s
            .get(0)
            .iter()
            .zip(&back)
            .map(|(a, b)| (a - b).abs())
            .fold(0f32, f32::max);
        assert!(max < 1e-3);
        assert!((dot(&back, s.get(0)) - 1.0).abs() < 1e-4);
        assert!(unpack(&[0u8; 10]).is_none());
    }
}
