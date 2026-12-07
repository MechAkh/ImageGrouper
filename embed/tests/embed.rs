use std::sync::Arc;

use igembed::{DIM, Embedder, INPUT_LEN, SIZE};

/// A synthetic input tensor: a smooth pattern that differs by `seed`, with
/// a zero-padded band as `igimg::preprocess` leaves it.
fn tensor(seed: u32) -> Vec<f32> {
    let plane = SIZE * SIZE;
    let mut t = vec![0f32; INPUT_LEN];
    let s = seed as f32;
    for c in 0..3 {
        for y in 20..SIZE - 20 {
            for x in 0..SIZE {
                let (fx, fy) = (x as f32 / SIZE as f32, y as f32 / SIZE as f32);
                let v = ((fx * (3.0 + s) + c as f32).sin() * (fy * (2.0 + 0.7 * s)).cos()
                    + 0.3 * ((fx + fy) * 9.0 * (1.0 + s * 0.1)).sin())
                    * 1.5;
                t[c * plane + y * SIZE + x] = v;
            }
        }
    }
    t
}

fn cosine(a: &[f32; DIM], b: &[f32; DIM]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[test]
fn a_vector_is_unit_length_and_384_wide() {
    let e = Embedder::new(1);
    let v = e.embed(&tensor(1)).unwrap();
    let n: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((n - 1.0).abs() < 1e-5, "norm {n}");
    assert!(v.iter().all(|x| x.is_finite()));
}

#[test]
fn a_wrong_input_length_is_an_error() {
    let e = Embedder::new(1);
    assert!(e.embed(&[0.0; 10]).is_err());
    assert!(e.embed(&vec![0.0; INPUT_LEN + 1]).is_err());
}

#[test]
fn different_inputs_give_different_vectors() {
    let e = Embedder::new(1);
    let a = e.embed(&tensor(1)).unwrap();
    let b = e.embed(&tensor(7)).unwrap();
    assert!(cosine(&a, &b) < 0.9999);
}

/// A vector depends only on its own image: not on what the session ran
/// before, nor on what other sessions run at the same time.
#[test]
fn a_vector_does_not_depend_on_what_was_embedded_before_or_beside_it() {
    let inputs: Vec<Vec<f32>> = (0..6).map(tensor).collect();

    // Reference: every image on a fresh pool of its own.
    let alone: Vec<[f32; DIM]> = inputs
        .iter()
        .map(|t| Embedder::new(1).embed(t).unwrap())
        .collect();

    // One session, every image in turn, then again in reverse order.
    let one = Embedder::new(1);
    for (t, want) in inputs.iter().zip(&alone) {
        assert_eq!(&one.embed(t).unwrap(), want, "after its predecessors");
    }
    for (t, want) in inputs.iter().zip(&alone).rev() {
        assert_eq!(&one.embed(t).unwrap(), want, "in reverse order");
    }
    assert_eq!(one.created(), 1);

    // Four sessions, eight threads, each image several times at once.
    let pool = Arc::new(Embedder::new(4));
    let inputs = Arc::new(inputs);
    let handles: Vec<_> = (0..8)
        .map(|k| {
            let (pool, inputs) = (pool.clone(), inputs.clone());
            std::thread::spawn(move || {
                (0..inputs.len())
                    .map(|i| {
                        let i = (i + k) % inputs.len();
                        (i, pool.embed(&inputs[i]).unwrap())
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    for h in handles {
        for (i, v) in h.join().unwrap() {
            assert_eq!(v, alone[i], "image {i} beside other images");
        }
    }
    assert!(pool.created() <= 4);
}

#[test]
fn warm_up_builds_one_session() {
    let e = Embedder::new(3);
    assert_eq!(e.created(), 0);
    e.warm_up().unwrap();
    assert_eq!(e.created(), 1);
    assert_eq!(e.size(), 3);
}
