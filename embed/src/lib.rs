//! igembed: the DINOv2-small model of ImageGrouper.
//!
//! The uint8 ONNX graph is compiled into the binary and run by a statically
//! linked onnxruntime (CPU). [`Embedder`] holds a pool of sessions, each with
//! one intra-op thread, so N scan threads embed N images at once. Every run
//! embeds exactly one image: a batched run gives a different vector for the
//! same image (cosine down to 0.87 measured), so a vector would depend on
//! its neighbours in the batch.
//!
//! The input is the `3×224×224` CHW tensor that `igimg::preprocess` makes;
//! the output is the CLS token (token 0 of `last_hidden_state`), L2
//! normalised. This crate knows nothing about files or images.

use std::sync::{Condvar, Mutex, OnceLock};

use ort::logging::LogLevel;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;

/// The model: DINOv2-small, uint8 weights (22 MB).
static MODEL: &[u8] = include_bytes!("../model/dinov2-small-uint8.onnx");

/// The side of the square model input. Not tunable: the graph bakes in 257
/// position embeddings (16×16 patches of 14 px plus CLS).
pub const SIZE: usize = 224;
/// The number of values in one input tensor (`3 × SIZE × SIZE`).
pub const INPUT_LEN: usize = 3 * SIZE * SIZE;
/// The length of a vector.
pub const DIM: usize = 384;

/// The version of the whole vector recipe, stored with every cached vector.
///
/// Bump it when the model file, the preprocessing (decode, orientation,
/// resize, normalisation, padding) or the onnxruntime version changes: two
/// onnxruntime versions give vectors that differ by about 0.005 cosine, and
/// a cache that mixes vectors of two recipes groups by a mixture of two
/// feature spaces.
pub const ALGO_VERSION: u32 = 1;

/// The most sessions the default allows. Each session holds its own copy
/// of the optimised graph and its working memory: about 47 MB a session
/// (`examples/sessions_memory.rs`: working set 104 MB with 1 session, 237
/// MB with 4, 423 MB with 8, 803 MB with 16). On 16 logical cores 8 and 16
/// sessions embed equally fast (44 images/s), so 8 is the cap: more only
/// costs memory.
pub const MAX_DEFAULT_SESSIONS: usize = 8;

/// The default pool size: one session per logical core, at most
/// [`MAX_DEFAULT_SESSIONS`].
pub fn default_sessions() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, MAX_DEFAULT_SESSIONS)
}

/// One process-wide onnxruntime environment, telemetry off.
fn environment() -> Result<&'static ort::environment::Environment, String> {
    static ENV: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();
    ENV.get_or_init(|| {
        ort::environment::init()
            .with_name("imagegrouper")
            .with_telemetry(false)
            .build()
            .map_err(|e| format!("onnxruntime environment: {e}"))
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// A new session: all graph optimisations, one intra-op thread, no
/// inter-op parallelism, errors only in the log.
fn new_session() -> Result<Session, String> {
    let env = environment()?;
    let err = |e: &dyn std::fmt::Display| format!("onnxruntime session: {e}");
    Session::builder(env)
        .map_err(|e| err(&e))?
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(|e| err(&e))?
        .with_log_level(LogLevel::Error)
        .map_err(|e| err(&e))?
        .with_intra_threads(1)
        .map_err(|e| err(&e))?
        .with_inter_threads(1)
        .map_err(|e| err(&e))?
        .commit_from_memory(MODEL)
        .map_err(|e| err(&e))
}

/// Runs one image through `session`.
fn run(session: &mut Session, tensor: &[f32]) -> Result<[f32; DIM], String> {
    if tensor.len() != INPUT_LEN {
        return Err(format!(
            "input has {} values, the model takes {INPUT_LEN}",
            tensor.len()
        ));
    }
    let input = Tensor::from_array(([1usize, 3, SIZE, SIZE], tensor.to_vec()))
        .map_err(|e| format!("input tensor: {e}"))?;
    let outputs = session
        .run(ort::inputs![input])
        .map_err(|e| format!("model run: {e}"))?;
    let (shape, data) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|e| format!("model output: {e}"))?;
    // last_hidden_state: (1, 257, 384); token 0 is CLS.
    if shape.len() != 3 || shape[0] != 1 || shape[2] as usize != DIM || data.len() < DIM {
        return Err(format!("unexpected model output shape {shape:?}"));
    }
    let mut v = [0f32; DIM];
    v.copy_from_slice(&data[..DIM]);
    normalise(&mut v)?;
    Ok(v)
}

/// Scales `v` to unit length. A zero or non-finite vector is an error.
fn normalise(v: &mut [f32; DIM]) -> Result<(), String> {
    let norm = v
        .iter()
        .map(|&x| f64::from(x) * f64::from(x))
        .sum::<f64>()
        .sqrt();
    if !norm.is_finite() || norm <= 1e-12 {
        return Err("the model gave a zero or invalid vector".into());
    }
    v.iter_mut()
        .for_each(|x| *x = (f64::from(*x) / norm) as f32);
    Ok(())
}

struct Pool {
    /// Sessions not in use.
    free: Vec<Session>,
    /// Sessions that exist (free or in use).
    created: usize,
}

/// A pool of model sessions; `embed` may be called from many threads.
///
/// Sessions are created on demand, up to the pool size, so a scan of three
/// files never pays for sixteen sessions. A session that fails to build is
/// not counted, so a later call tries again.
pub struct Embedder {
    pool: Mutex<Pool>,
    returned: Condvar,
    size: usize,
}

impl Embedder {
    /// A pool of at most `sessions` sessions (at least 1).
    pub fn new(sessions: usize) -> Self {
        Self {
            pool: Mutex::new(Pool {
                free: Vec::new(),
                created: 0,
            }),
            returned: Condvar::new(),
            size: sessions.max(1),
        }
    }

    /// The most sessions this pool creates.
    pub fn size(&self) -> usize {
        self.size
    }

    /// The sessions created so far.
    pub fn created(&self) -> usize {
        self.lock().created
    }

    /// Builds the first session now, so a broken runtime is reported before
    /// the first image rather than as an error on every file.
    pub fn warm_up(&self) -> Result<(), String> {
        let s = self.take()?;
        self.give(s);
        Ok(())
    }

    /// The unit-length vector of one `3×224×224` tensor (CHW, normalised,
    /// zero padded, as `igimg::preprocess` makes it).
    pub fn embed(&self, tensor: &[f32]) -> Result<[f32; DIM], String> {
        let mut s = self.take()?;
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&mut s, tensor)));
        match r {
            Ok(v) => {
                self.give(s);
                v
            }
            Err(_) => {
                // A session that panicked is dropped, not reused.
                self.forget();
                Err("the model run panicked".into())
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Pool> {
        self.pool.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A free session, a new one if the pool is not full, or the next one
    /// returned.
    fn take(&self) -> Result<Session, String> {
        let mut pool = self.lock();
        loop {
            if let Some(s) = pool.free.pop() {
                return Ok(s);
            }
            if pool.created < self.size {
                pool.created += 1;
                drop(pool);
                return new_session().inspect_err(|_| self.forget());
            }
            pool = self.returned.wait(pool).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn give(&self, s: Session) {
        self.lock().free.push(s);
        self.returned.notify_one();
    }

    /// A session that was counted but no longer exists.
    fn forget(&self) {
        let mut pool = self.lock();
        pool.created = pool.created.saturating_sub(1);
        drop(pool);
        self.returned.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedder_is_shared_between_threads() {
        fn sync<T: Send + Sync>() {}
        sync::<Embedder>();
    }

    #[test]
    fn default_sessions_is_capped() {
        let n = default_sessions();
        assert!((1..=MAX_DEFAULT_SESSIONS).contains(&n));
    }

    #[test]
    fn normalise_gives_unit_length_and_refuses_zero() {
        let mut v = [0f32; DIM];
        v[0] = 3.0;
        v[1] = 4.0;
        normalise(&mut v).unwrap();
        assert!((v[0] - 0.6).abs() < 1e-7 && (v[1] - 0.8).abs() < 1e-7);
        assert!(normalise(&mut [0f32; DIM]).is_err());
        let mut nan = [0f32; DIM];
        nan[3] = f32::NAN;
        assert!(normalise(&mut nan).is_err());
    }
}
