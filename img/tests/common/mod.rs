//! Generated test images (no downloaded files).
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use image::{ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};

/// A deterministic, asymmetric, photo-like RGB image: smooth colour
/// gradients, a few discs and bars, and a little texture.
pub fn photo(w: u32, h: u32, seed: u32) -> RgbImage {
    let s = seed as f32;
    RgbImage::from_fn(w, h, |x, y| {
        let fx = x as f32 / w as f32;
        let fy = y as f32 / h as f32;
        let mut r = 40.0 + 180.0 * fx;
        let mut g = 30.0 + 150.0 * fy + 40.0 * (fx * 7.0 + s).sin();
        let mut b = 200.0 - 120.0 * fx * fy;
        // A disc in the upper left third (breaks every symmetry).
        let (dx, dy) = (fx - 0.28, fy - 0.3);
        if dx * dx + dy * dy < 0.02 {
            r = 240.0;
            g = 220.0;
            b = 40.0;
        }
        // A dark bar lower right.
        if fx > 0.6 && fx < 0.9 && fy > 0.7 && fy < 0.8 {
            r *= 0.2;
            g *= 0.2;
            b *= 0.2;
        }
        // Mild texture.
        let t = ((x.wrapping_mul(7919) ^ y.wrapping_mul(104729) ^ seed) % 17) as f32 - 8.0;
        let c = |v: f32| (v + t).clamp(0.0, 255.0) as u8;
        Rgb([c(r), c(g), c(b)])
    })
}

/// A fresh temp directory.
pub fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().expect("tempdir")
}

/// Saves an RGB image in `fmt` under `dir/name`.
pub fn save(dir: &Path, name: &str, img: &RgbImage, fmt: ImageFormat) -> PathBuf {
    let p = dir.join(name);
    img.save_with_format(&p, fmt).expect("save");
    p
}

/// Encodes a JPEG at `quality`.
pub fn jpeg_bytes(img: &RgbImage, quality: u8) -> Vec<u8> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(img)
        .expect("jpeg");
    out
}

/// Inserts an EXIF APP1 segment with the given orientation right after SOI.
pub fn with_exif_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
    assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"MM\0\x2A\0\0\0\x08"); // big-endian TIFF header, IFD at 8
    tiff.extend_from_slice(&1u16.to_be_bytes()); // one entry
    tiff.extend_from_slice(&0x0112u16.to_be_bytes()); // Orientation
    tiff.extend_from_slice(&3u16.to_be_bytes()); // SHORT
    tiff.extend_from_slice(&1u32.to_be_bytes()); // count 1
    tiff.extend_from_slice(&orientation.to_be_bytes());
    tiff.extend_from_slice(&[0, 0]); // value padding
    tiff.extend_from_slice(&0u32.to_be_bytes()); // no next IFD
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(&tiff);
    let len = (payload.len() + 2) as u16;
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&payload);
    out.extend_from_slice(&jpeg[2..]);
    out
}

/// An RGBA copy with alpha set by `f(x, y)`.
pub fn with_alpha(img: &RgbImage, f: impl Fn(u32, u32) -> u8) -> RgbaImage {
    RgbaImage::from_fn(img.width(), img.height(), |x, y| {
        let p = img.get_pixel(x, y);
        Rgba([p[0], p[1], p[2], f(x, y)])
    })
}

/// Hamming distance.
pub fn ham(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}
