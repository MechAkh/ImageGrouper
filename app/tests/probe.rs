//! Tests on the probe data, which is not in the repository. They are
//! `#[ignore]`d; run them with the probe folder in `IG_PROBE_DIR`:
//!
//! `cargo test --release -p imagegrouper --test probe -- --ignored --nocapture`
//!
//! The folder holds `_bench\` (39 albums of 6 pictures, the album is the
//! `NNN` prefix of the file name), `_rs_out\files.txt` (234 names in
//! `_bench\`) and `_rs_out\py_embed_b1.f32` (the Python app's vectors of
//! those files, embedded one at a time, 384 little-endian f32 each).

use std::path::{Path, PathBuf};

use igcore::cluster::group;
use igcore::scan::Embed;
use igcore::vector::{DIM, Store, similarity_pct};
use imagegrouper::embed::ModelEmbed;

fn probe_dir() -> Option<PathBuf> {
    match std::env::var_os("IG_PROBE_DIR") {
        Some(d) => Some(PathBuf::from(d)),
        None => {
            println!("skipped: set IG_PROBE_DIR to the probe folder to run this test");
            None
        }
    }
}

/// Embeds `paths` with the real pipeline, in parallel.
fn embed_all(paths: &[PathBuf]) -> Vec<[f32; DIM]> {
    let model = ModelEmbed::new(igembed::default_sessions());
    let n = paths.len();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out = std::sync::Mutex::new(vec![[0f32; DIM]; n]);
    std::thread::scope(|s| {
        for _ in 0..model.sessions() {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    let v = model
                        .embed(&paths[i])
                        .unwrap_or_else(|e| panic!("{}: {e}", paths[i].display()))
                        .vector;
                    out.lock().unwrap()[i] = v;
                }
            });
        }
    });
    out.into_inner().unwrap()
}

fn cos(a: &[f32], b: &[f32]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum()
}

#[test]
#[ignore = "needs the probe data in IG_PROBE_DIR"]
fn parity_with_the_python_vectors() {
    let Some(dir) = probe_dir() else { return };
    let names = std::fs::read_to_string(dir.join("_rs_out").join("files.txt")).unwrap();
    let paths: Vec<PathBuf> = names
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| dir.join("_bench").join(l))
        .collect();
    let raw = std::fs::read(dir.join("_rs_out").join("py_embed_b1.f32")).unwrap();
    assert_eq!(raw.len(), paths.len() * DIM * 4);
    let py: Vec<f32> = raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let rs = embed_all(&paths);
    let mut c: Vec<(f64, &Path)> = rs
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let p = &py[i * DIM..(i + 1) * DIM];
            let n = cos(p, p).sqrt();
            (cos(v, p) / n, paths[i].as_path())
        })
        .collect();
    c.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mean = c.iter().map(|x| x.0).sum::<f64>() / c.len() as f64;
    println!(
        "parity over {} files: min {:.4}, mean {:.4}",
        c.len(),
        c[0].0,
        mean
    );
    for (v, p) in c.iter().take(5) {
        println!("  {v:.4}  {}", p.file_name().unwrap().to_string_lossy());
    }
    assert!(c[0].0 >= 0.98, "min cosine {:.4}", c[0].0);
    assert!(mean >= 0.993, "mean cosine {mean:.4}");
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

#[test]
#[ignore = "needs the probe data in IG_PROBE_DIR"]
fn calibration_table() {
    let Some(dir) = probe_dir() else { return };
    let bench = dir.join("_bench");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&bench)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .collect();
    paths.sort();
    let album: Vec<String> = paths
        .iter()
        .map(|p| {
            let n = p.file_name().unwrap().to_string_lossy();
            n.split('_').next().unwrap().to_string()
        })
        .collect();
    let vectors = embed_all(&paths);
    let mut store = Store::with_capacity(paths.len());
    for v in &vectors {
        store.push(v);
    }
    let n = paths.len();
    let (mut same, mut diff) = (Vec::new(), Vec::new());
    for i in 0..n {
        for j in i + 1..n {
            let c = f64::from(store.cos(i, j));
            if album[i] == album[j] {
                same.push(c);
            } else {
                diff.push(c);
            }
        }
    }
    let truth = same.len() as f64;
    let (ms, md) = (median(same), median(diff));
    println!(
        "{n} files, {} albums; median cosine same-album {ms:.3} ({:.1}%), different-album {md:.3} ({:.1}%)",
        {
            let mut a = album.clone();
            a.dedup();
            a.len()
        },
        similarity_pct(ms),
        similarity_pct(md)
    );
    println!("  sim  precision  recall     F1  groups  singles");
    let mut best = (0.0f64, 0.0f64);
    let mut s = 30.0f64;
    while s <= 90.0 + 1e-9 {
        let g = group(&store, s);
        let (mut tp, mut predicted) = (0f64, 0f64);
        for c in &g.clusters {
            for a in 0..c.len() {
                for b in a + 1..c.len() {
                    predicted += 1.0;
                    if album[c[a] as usize] == album[c[b] as usize] {
                        tp += 1.0;
                    }
                }
            }
        }
        let p = if predicted > 0.0 { tp / predicted } else { 0.0 };
        let r = tp / truth;
        let f1 = if p + r > 0.0 {
            2.0 * p * r / (p + r)
        } else {
            0.0
        };
        println!(
            "  {s:>4.1}  {p:>9.3}  {r:>6.3}  {f1:>6.3}  {:>6}  {:>7}",
            g.clusters.len(),
            g.loners.len()
        );
        if f1 > best.1 {
            best = (s, f1);
        }
        s += 2.5;
    }
    println!(
        "peak F1 {:.3} at {:.1} -> DEFAULT_SIMILARITY {}",
        best.1,
        best.0,
        ((best.0 / 5.0).round() * 5.0) as u32
    );
}
