//! The model input of one image: the recipe of the Python app
//! (`engine.load_for_embedding` and `embedder.preprocess`), step for step:
//!
//! 1. Decode. A JPEG is decoded at a reduced DCT scale by Pillow's `draft`
//!    rule for a 448×448 box ([`DRAFT`], two model tiles, so the decode never
//!    undershoots the target); every other format at full size.
//! 2. EXIF orientation, applied once (`ImageOps.exif_transpose`).
//! 3. RGB (`convert("RGB")`): grey is copied to three channels; alpha is
//!    dropped, not composited, as Pillow does it.
//! 4. The longer side to 224 ([`SIZE`]) with Pillow's bicubic filter: the
//!    port of Pillow's `Resample.c` below ([`pil_resize_rgb`]), which the
//!    probe (`probe\rs_embed`) measured bit-identical to Pillow on the same
//!    decoded pixels. Do not swap in another resizer.
//! 5. `(v / 255 − mean) / std` with the ImageNet mean and std of the model's
//!    preprocessor config ([`MEAN`], [`STD`]).
//! 6. Zero padding to 224×224, centred, **after** normalisation, so the
//!    border is exactly zero (the dataset mean). Never a crop, never a
//!    squash. Channels first (CHW).

use std::path::Path;

use crate::decode::{self, Need, Source};
use crate::{LARGE_FILE, ext_lower};

/// The model's input side.
pub const SIZE: usize = 224;
/// One channel plane of the input.
pub const PLANE: usize = SIZE * SIZE;
/// Pillow's draft box (`engine.IMAGE_DRAFT`): twice the input side.
pub const DRAFT: u32 = 448;
/// ImageNet mean (`probe\_models\dinov2_preprocess.json`).
pub const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
/// ImageNet std (`probe\_models\dinov2_preprocess.json`).
pub const STD: [f32; 3] = [0.229, 0.224, 0.225];

/// The model input of one image.
#[derive(Debug, Clone, PartialEq)]
pub struct Preprocessed {
    /// 3×224×224, channels first.
    pub tensor: Vec<f32>,
    /// Full width after orientation.
    pub width: u32,
    /// Full height after orientation.
    pub height: u32,
    /// "JPEG", "PNG", "HEIC", …
    pub format: String,
}

/// Decodes `path` and builds its model input. `Err` when the file cannot be
/// read or no decoder can decode it; never panics.
pub fn preprocess(path: &Path) -> Result<Preprocessed, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let ext = ext_lower(path);
    let bytes;
    let src = if meta.len() > LARGE_FILE {
        Source::Path(path)
    } else {
        bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        Source::Bytes(&bytes)
    };
    decode::guarded(|| {
        let k = decode::orientation(src);
        let d = decode::decode(src, &ext, Need::Draft(DRAFT))?;
        let k = decode::display_transform(k, &d.format);
        let (width, height) = if crate::pixels::swaps_axes(k) {
            (d.full_h, d.full_w)
        } else {
            (d.full_w, d.full_h)
        };
        let px = d.pixels.transformed(k);
        let (w, h) = (px.w, px.h);
        let rgb = px.into_rgb();
        Some(Preprocessed {
            tensor: tensor_from_rgb(&rgb, w, h),
            width,
            height,
            format: d.format,
        })
    })
    .ok_or_else(|| "undecodable image".to_string())
}

/// Python's `round()`: half to even.
fn py_round(x: f64) -> i64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 && (r as i64) % 2 != 0 {
        (r - x.signum()) as i64
    } else {
        r as i64
    }
}

/// The size the image is resized to, exactly as `embedder.preprocess`
/// computes it: the longer side becomes 224, each side at least 1.
pub fn fitted(w: u32, h: u32) -> (u32, u32) {
    let scale = SIZE as f64 / w.max(h).max(1) as f64;
    let fw = py_round(w as f64 * scale).clamp(1, SIZE as i64) as u32;
    let fh = py_round(h as f64 * scale).clamp(1, SIZE as i64) as u32;
    (fw, fh)
}

/// The tensor of an RGB image (`w`×`h`, interleaved): resized to
/// [`fitted`], normalised, zero-padded to 224×224, CHW.
pub fn tensor_from_rgb(rgb: &[u8], w: u32, h: u32) -> Vec<f32> {
    let (tw, th) = fitted(w, h);
    let px = pil_resize_rgb(rgb, w, h, tw, th);
    let mut out = vec![0f32; 3 * PLANE];
    let (w, h) = (tw as usize, th as usize);
    let top = (SIZE - h) / 2;
    let left = (SIZE - w) / 2;
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 3;
            let o = (top + y) * SIZE + left + x;
            for c in 0..3 {
                // The f32 operation order of numpy: v / 255 - mean, then / std.
                out[c * PLANE + o] = (px[i + c] as f32 / 255.0f32 - MEAN[c]) / STD[c];
            }
        }
    }
    out
}

// ---- Pillow's Resample.c, BICUBIC, 8 bits per channel ----------------------
// Ported in probe\rs_embed (tensors bit-identical to Pillow on the same
// pixels); copied here with its rounding unchanged.

const PRECISION_BITS: u32 = 32 - 8 - 2;

fn pil_bicubic(x: f64) -> f64 {
    const A: f64 = -0.5;
    let x = x.abs();
    if x < 1.0 {
        ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0
    } else if x < 2.0 {
        (((x - 5.0) * x + 8.0) * x - 4.0) * A
    } else {
        0.0
    }
}

/// `precompute_coeffs` + `normalize_coeffs_8bpc`: per output pixel, the first
/// input index, the tap count, and fixed-point weights (ksize per pixel).
fn pil_coeffs(in_size: u32, out_size: u32) -> (Vec<(usize, usize)>, Vec<i32>, usize) {
    let scale = in_size as f64 / out_size as f64;
    let filterscale = scale.max(1.0);
    let support = 2.0 * filterscale;
    let ksize = support.ceil() as usize * 2 + 1;
    let mut bounds = Vec::with_capacity(out_size as usize);
    let mut kk = vec![0i32; out_size as usize * ksize];
    for xx in 0..out_size as usize {
        let center = (xx as f64 + 0.5) * scale;
        let ss = 1.0 / filterscale;
        let xmin = ((center - support + 0.5) as i64).max(0);
        let xmax = ((center + support + 0.5) as i64).min(in_size as i64) - xmin;
        let mut k = vec![0f64; ksize];
        let mut ww = 0.0;
        for (x, kv) in k.iter_mut().enumerate().take(xmax as usize) {
            let w = pil_bicubic((x as f64 + xmin as f64 - center + 0.5) * ss);
            *kv = w;
            ww += w;
        }
        for (x, kv) in k.iter().enumerate().take(xmax as usize) {
            let v = if ww != 0.0 { kv / ww } else { *kv };
            let f = v * (1u32 << PRECISION_BITS) as f64;
            kk[xx * ksize + x] = if v < 0.0 {
                (-0.5 + f) as i32
            } else {
                (0.5 + f) as i32
            };
        }
        bounds.push((xmin as usize, xmax as usize));
    }
    (bounds, kk, ksize)
}

fn clip8(v: i64) -> u8 {
    if v >= (1i64 << PRECISION_BITS << 8) {
        255
    } else if v <= 0 {
        0
    } else {
        (v >> PRECISION_BITS) as u8
    }
}

/// Pillow's `Image.resize((tw, th), BICUBIC)` of an interleaved RGB image:
/// a horizontal pass, then a vertical pass through a uint8 intermediate,
/// each skipped when its side does not change.
pub fn pil_resize_rgb(rgb: &[u8], w: u32, h: u32, tw: u32, th: u32) -> Vec<u8> {
    let (wu, hu) = (w as usize, h as usize);
    let (tmp, tmp_w) = if tw != w {
        let (bounds, kk, ksize) = pil_coeffs(w, tw);
        let twu = tw as usize;
        let mut tmp = vec![0u8; twu * hu * 3];
        for y in 0..hu {
            for (xx, &(xmin, xmax)) in bounds.iter().enumerate() {
                let k = &kk[xx * ksize..xx * ksize + xmax];
                for c in 0..3 {
                    let mut ss: i64 = 1 << (PRECISION_BITS - 1);
                    for (x, &kv) in k.iter().enumerate() {
                        ss += rgb[(y * wu + xmin + x) * 3 + c] as i64 * kv as i64;
                    }
                    tmp[(y * twu + xx) * 3 + c] = clip8(ss);
                }
            }
        }
        (tmp, twu)
    } else {
        (rgb[..wu * hu * 3].to_vec(), wu)
    };
    if th == h {
        return tmp;
    }
    let (bounds, kk, ksize) = pil_coeffs(h, th);
    let mut out = vec![0u8; tmp_w * th as usize * 3];
    for (yy, &(ymin, ymax)) in bounds.iter().enumerate() {
        let k = &kk[yy * ksize..yy * ksize + ymax];
        for x in 0..tmp_w {
            for c in 0..3 {
                let mut ss: i64 = 1 << (PRECISION_BITS - 1);
                for (y, &kv) in k.iter().enumerate() {
                    ss += tmp[((ymin + y) * tmp_w + x) * 3 + c] as i64 * kv as i64;
                }
                out[(yy * tmp_w + x) * 3 + c] = clip8(ss);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_round_is_half_to_even() {
        assert_eq!(py_round(0.5), 0);
        assert_eq!(py_round(1.5), 2);
        assert_eq!(py_round(2.5), 2);
        assert_eq!(py_round(2.4), 2);
        assert_eq!(py_round(2.6), 3);
    }

    #[test]
    fn fitted_sizes() {
        assert_eq!(fitted(4000, 3000), (224, 168));
        assert_eq!(fitted(3000, 4000), (168, 224));
        assert_eq!(fitted(100, 100), (224, 224));
        assert_eq!(fitted(1, 1000), (1, 224));
        assert_eq!(fitted(1000, 1), (224, 1));
    }

    #[test]
    fn resize_keeps_a_flat_colour_and_the_identity() {
        let rgb: Vec<u8> = [10u8, 200, 77].repeat(50 * 30);
        let out = pil_resize_rgb(&rgb, 50, 30, 224, 134);
        assert!(out.as_chunks::<3>().0.iter().all(|p| *p == [10, 200, 77]));
        let same = pil_resize_rgb(&rgb, 50, 30, 50, 30);
        assert_eq!(same, rgb);
    }

    /// Byte for byte against Pillow 12.3: a 9×6 RGB pattern, pixel
    /// `(x·31 + y·17 + c·50 + x·y·7) mod 256`, resized with
    /// `Image.resize(size, Image.Resampling.BICUBIC)`.
    #[test]
    fn matches_pillow_byte_for_byte() {
        let (w, h) = (9u32, 6u32);
        let mut rgb = Vec::new();
        for y in 0..h {
            for x in 0..w {
                for c in 0..3 {
                    rgb.push(((x * 31 + y * 17 + c * 50 + x * y * 7) % 256) as u8);
                }
            }
        }
        let down: [u8; 60] = [
            19, 69, 118, 76, 129, 183, 143, 178, 179, 196, 133, 93, 167, 51, 94, 48, 98, 155, 126,
            175, 175, 158, 94, 48, 91, 61, 122, 94, 147, 187, 79, 140, 186, 184, 150, 141, 79, 54,
            114, 103, 165, 139, 167, 90, 62, 115, 160, 206, 167, 95, 97, 95, 132, 142, 175, 119,
            58, 88, 89, 146,
        ];
        assert_eq!(pil_resize_rgb(&rgb, w, h, 5, 4), down);
        let wide: [u8; 108] = [
            8, 57, 107, 28, 78, 128, 57, 107, 159, 83, 135, 186, 108, 172, 199, 146, 187, 138, 165,
            150, 121, 169, 99, 141, 201, 131, 70, 143, 77, 88, 124, 61, 126, 156, 97, 147, 40, 90,
            140, 70, 119, 171, 109, 168, 212, 147, 194, 207, 196, 121, 65, 146, 66, 53, 79, 50, 92,
            51, 77, 135, 92, 122, 159, 117, 153, 116, 136, 136, 112, 147, 96, 149, 73, 123, 173,
            111, 169, 227, 166, 176, 180, 199, 121, 57, 153, 47, 95, 78, 82, 152, 71, 146, 156,
            136, 179, 105, 188, 132, 58, 162, 82, 68, 111, 75, 111, 77, 101, 151,
        ];
        assert_eq!(pil_resize_rgb(&rgb, w, h, 12, 3), wide);
    }
}
