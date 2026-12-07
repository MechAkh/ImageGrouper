//! Test helpers: a seeded PRNG and synthetic vector populations.

use crate::vector::{DIM, Store};

/// SplitMix64: small, seeded, the same sequence on every PC.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed ^ 0x5DEE_CE66_D1CE_4E5B)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..n` (n > 0).
    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }

    /// Uniform in [0, 1).
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Standard normal (Box-Muller).
    pub fn normal(&mut self) -> f64 {
        let u1 = self.unit().max(1e-300);
        let u2 = self.unit();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }

    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }
}

/// A random direction scaled by `scale`, added to `base`.
fn jitter(rng: &mut Rng, base: &[f64], scale: f64) -> Vec<f64> {
    base.iter().map(|b| b + rng.normal() * scale).collect()
}

/// Clustered unit vectors, standing in for embeddings, as the Python test
/// fixture built them: centres around one shared anchor (so unrelated
/// vectors are not all orthogonal) and members around the centres.
/// Returns the store and the planted label of each vector.
pub fn planted(n: usize, centres: usize, spread: f64, seed: u64) -> (Store, Vec<usize>) {
    planted_with(n, centres, spread, spread * 0.25, seed)
}

/// As [`planted`], with the members' own spread. `planted_with(n, c, 1.46,
/// 0.8, seed)` gives the statistics of the real benchmark: unrelated pairs
/// near cosine 0.32, pairs of one album near 0.83.
pub fn planted_with(
    n: usize,
    centres: usize,
    spread: f64,
    member_spread: f64,
    seed: u64,
) -> (Store, Vec<usize>) {
    let mut rng = Rng::new(seed);
    let anchor: Vec<f64> = (0..DIM).map(|_| rng.normal()).collect();
    let cs: Vec<Vec<f64>> = (0..centres.max(1))
        .map(|_| jitter(&mut rng, &anchor, spread))
        .collect();
    let mut store = Store::with_capacity(n);
    let mut labels = Vec::with_capacity(n);
    for _ in 0..n {
        let c = rng.below(cs.len() as u64) as usize;
        let v = jitter(&mut rng, &cs[c], member_spread);
        let f: Vec<f32> = v.iter().map(|x| *x as f32).collect();
        store.push(&f);
        labels.push(c);
    }
    (store, labels)
}

/// Unit vectors with independent random directions.
pub fn random_store(n: usize, seed: u64) -> Store {
    let mut rng = Rng::new(seed);
    let mut store = Store::with_capacity(n);
    for _ in 0..n {
        let f: Vec<f32> = (0..DIM).map(|_| rng.normal() as f32).collect();
        store.push(&f);
    }
    store
}
