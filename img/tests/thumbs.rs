mod common;

use std::sync::Arc;

use common::*;
use igimg::{ThumbCache, ThumbError, Thumbnail, bucket, render_thumbnail};
use image::ImageFormat;

fn decoded(t: &Thumbnail) -> image::DynamicImage {
    image::load_from_memory(&t.bytes).expect("thumbnail decodes")
}

#[test]
fn bucket_snaps_up() {
    assert_eq!(bucket(0), 160);
    assert_eq!(bucket(160), 160);
    assert_eq!(bucket(161), 256);
    assert_eq!(bucket(300), 384);
    assert_eq!(bucket(1025), 1600);
    assert_eq!(bucket(2560), 2560);
    assert_eq!(bucket(9000), 2560);
}

#[test]
fn box_fit_keeps_aspect_and_never_upscales() {
    let dir = tempdir();
    let wide = save(
        dir.path(),
        "wide.png",
        &photo(1000, 500, 1),
        ImageFormat::Png,
    );
    let t = render_thumbnail(&wide, 300).unwrap(); // → bucket 384
    assert_eq!(t.mime, "image/jpeg");
    let img = decoded(&t);
    assert_eq!((img.width(), img.height()), (384, 192));

    let small = save(
        dir.path(),
        "small.png",
        &photo(100, 50, 1),
        ImageFormat::Png,
    );
    let img = decoded(&render_thumbnail(&small, 512).unwrap());
    assert_eq!((img.width(), img.height()), (100, 50));

    // A big JPEG goes through the scaled decode.
    let big = dir.path().join("big.jpg");
    std::fs::write(&big, jpeg_bytes(&photo(4000, 3000, 2), 85)).unwrap();
    let img = decoded(&render_thumbnail(&big, 512).unwrap());
    assert_eq!((img.width(), img.height()), (512, 384));
}

#[test]
fn orientation_is_applied() {
    let dir = tempdir();
    let p = dir.path().join("o6.jpg");
    std::fs::write(
        &p,
        with_exif_orientation(&jpeg_bytes(&photo(640, 480, 3), 90), 6),
    )
    .unwrap();
    let img = decoded(&render_thumbnail(&p, 256).unwrap());
    assert_eq!((img.width(), img.height()), (192, 256));
    // The disc of `photo` sits upper left; rotated clockwise it is upper right.
    let rgb = img.to_rgb8();
    let probe = |x: u32, y: u32| rgb.get_pixel(x, y)[2];
    assert!(
        probe(192 - 77, 72) < 100,
        "yellow disc expected upper right"
    );
}

#[test]
fn png_only_for_real_alpha() {
    let dir = tempdir();
    let base = photo(400, 300, 4);
    let real = dir.path().join("real.png");
    with_alpha(&base, |x, _| if x < 100 { 0 } else { 255 })
        .save_with_format(&real, ImageFormat::Png)
        .unwrap();
    let t = render_thumbnail(&real, 160).unwrap();
    assert_eq!(t.mime, "image/png");
    assert!(decoded(&t).color().has_alpha());

    let opaque = dir.path().join("opaque.png");
    with_alpha(&base, |_, _| 255)
        .save_with_format(&opaque, ImageFormat::Png)
        .unwrap();
    assert_eq!(render_thumbnail(&opaque, 160).unwrap().mime, "image/jpeg");
}

#[test]
fn errors() {
    let dir = tempdir();
    assert_eq!(
        render_thumbnail(&dir.path().join("nope.png"), 256),
        Err(ThumbError::NotFound)
    );
    let junk = dir.path().join("junk.png");
    std::fs::write(&junk, b"not an image at all").unwrap();
    assert_eq!(render_thumbnail(&junk, 256), Err(ThumbError::Undecodable));
}

fn thumb(n: usize) -> Arc<Thumbnail> {
    Arc::new(Thumbnail {
        bytes: vec![0; n],
        mime: "image/jpeg",
    })
}

#[test]
fn lru_evicts_by_byte_budget() {
    let c = ThumbCache::new(100);
    c.insert(1, 160, thumb(40));
    c.insert(2, 160, thumb(40));
    assert_eq!((c.len(), c.bytes()), (2, 80));
    assert!(c.get(1, 160).is_some()); // 1 is now most recent
    c.insert(3, 160, thumb(40)); // 120 > 100: evict the LRU, which is 2
    assert!(c.get(2, 160).is_none());
    assert!(c.get(1, 160).is_some() && c.get(3, 160).is_some());
    assert_eq!(c.bytes(), 80);
    // Same id, other bucket is another key; replacing a key re-counts it.
    c.insert(1, 256, thumb(10));
    assert_eq!(c.bytes(), 90);
    c.insert(1, 256, thumb(20));
    assert_eq!((c.len(), c.bytes()), (3, 100));
    // Larger than the whole budget: not kept, nothing evicted.
    c.insert(9, 160, thumb(101));
    assert!(c.get(9, 160).is_none());
    assert_eq!(c.len(), 3);
    c.clear();
    assert!(c.is_empty() && c.bytes() == 0);
}

#[test]
fn cache_is_thread_safe() {
    let c = Arc::new(ThumbCache::new(10_000));
    let hs: Vec<_> = (0..8u32)
        .map(|t| {
            let c = Arc::clone(&c);
            std::thread::spawn(move || {
                for i in 0..500u32 {
                    c.insert(t * 1000 + i, 160, thumb(7));
                    let _ = c.get(t * 1000 + i / 2, 160);
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    assert!(c.bytes() <= 10_000);
    assert_eq!(c.bytes(), c.len() * 7);
}
