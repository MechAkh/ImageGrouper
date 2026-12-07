//! Measures the process working set with 1, 4, 8 and 16 sessions, each
//! session embedding images in its own thread (the pattern of a scan).
//!
//! `cargo run --release -p igembed --example sessions_memory`

use std::sync::Arc;
use std::time::Instant;

use igembed::{Embedder, INPUT_LEN, SIZE};

fn tensor(seed: usize) -> Vec<f32> {
    let mut t = vec![0f32; INPUT_LEN];
    for (i, v) in t.iter_mut().enumerate() {
        let x = (i % SIZE) as f32 / SIZE as f32;
        let y = ((i / SIZE) % SIZE) as f32 / SIZE as f32;
        *v = ((x * (3 + seed) as f32).sin() + (y * 5.0).cos()) * 1.2;
    }
    t
}

#[cfg(windows)]
fn memory_mb() -> (f64, f64) {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: a valid pseudo handle and a counters struct of the stated size.
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
    (mb(c.WorkingSetSize), mb(c.PeakWorkingSetSize))
}

#[cfg(not(windows))]
fn memory_mb() -> (f64, f64) {
    (0.0, 0.0)
}

fn main() {
    let arg: Vec<usize> = std::env::args()
        .skip(1)
        .filter_map(|a| a.parse().ok())
        .collect();
    let counts = if arg.is_empty() {
        vec![1, 4, 8, 16]
    } else {
        arg
    };
    let (base, _) = memory_mb();
    println!("baseline working set {base:.0} MB");
    for n in counts {
        let e = Arc::new(Embedder::new(n));
        let per = 6;
        let t0 = Instant::now();
        let hs: Vec<_> = (0..n)
            .map(|k| {
                let e = e.clone();
                std::thread::spawn(move || {
                    for i in 0..per {
                        e.embed(&tensor(k * per + i)).unwrap();
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let secs = t0.elapsed().as_secs_f64();
        let (ws, peak) = memory_mb();
        println!(
            "{n:>2} sessions: working set {ws:.0} MB, peak {peak:.0} MB, {:.1} img/s",
            (n * per) as f64 / secs
        );
        drop(e);
    }
}
