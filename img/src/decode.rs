//! Decoding: native decoders, the scaled JPEG path, then WIC, and EXIF
//! orientation (ported from DuplicateImageFinder).

use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read, Seek};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use image::ImageFormat;

use crate::pixels::{Pixels, exif_to_transform};

/// Where the encoded bytes come from: memory (the normal case) or the path
/// (files over 512 MB, which are never read into memory whole).
#[derive(Clone, Copy)]
pub(crate) enum Source<'a> {
    Bytes(&'a [u8]),
    Path(&'a Path),
}

/// What resolution the caller needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Need {
    /// The model input: Pillow's `draft` rule for a box of this many
    /// pixels. A decoder that can scale while decoding uses the largest
    /// reduction r in {8, 4, 2, 1} with r ≤ min(W / box, H / box) (integer
    /// division), so both sides stay at least `box`; every other decoder
    /// decodes at full size.
    Draft(u32),
    /// Thumbnail fitted into a box of this many pixels.
    Fit(u32),
}

/// A decoded image plus the file's full (unscaled, unoriented) size.
pub(crate) struct Decoded {
    pub pixels: Pixels,
    pub full_w: u32,
    pub full_h: u32,
    pub format: String,
}

/// Runs `f`, turning a panic into `None`.
pub(crate) fn guarded<T>(f: impl FnOnce() -> Option<T>) -> Option<T> {
    catch_unwind(AssertUnwindSafe(f)).ok().flatten()
}

/// The transform index for the file's EXIF orientation (0 if none).
pub(crate) fn orientation(src: Source<'_>) -> usize {
    fn read<R: BufRead + Seek>(mut r: R) -> Option<u32> {
        let exif = exif::Reader::new().read_from_container(&mut r).ok()?;
        let f = exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?;
        f.value.get_uint(0)
    }
    let o = guarded(|| match src {
        Source::Bytes(b) => read(Cursor::new(b)),
        Source::Path(p) => read(BufReader::new(File::open(p).ok()?)),
    });
    exif_to_transform(o.unwrap_or(1))
}

/// The transform to apply to decoded pixels: the EXIF one, except for the
/// HEIF family (HEIC, HEIF, AVIF), where WIC's decoder already applies the
/// container's irot/imir and MIAF says EXIF orientation is to be ignored
/// (a phone HEIC carries both; applying both would rotate twice).
pub(crate) fn display_transform(exif_k: usize, format: &str) -> usize {
    match format {
        "HEIC" | "HEIF" | "HIF" | "HEICS" | "HEIFS" | "AVIF" | "AVIFS" | "AVCI" | "AVCS" => 0,
        _ => exif_k,
    }
}

/// Decodes `src`: native decoders first, then WIC. Every attempt is
/// panic-guarded.
///
/// The model input ([`Need::Draft`]) does not fall back to WIC for a file
/// whose format a native decoder recognises but cannot decode: WIC decodes
/// a truncated PNG or JPEG as a partly grey picture, where Pillow (the
/// Python app) refuses the file. Thumbnails keep the fallback, so a damaged
/// file still shows what can be shown.
pub(crate) fn decode(src: Source<'_>, ext: &str, need: Need) -> Option<Decoded> {
    if let Some(d) = guarded(|| decode_native(src, ext, need)) {
        return Some(d);
    }
    if matches!(need, Need::Draft(_)) && guarded(|| detect(src, "")).is_some() {
        // Recognised by its content (not only by its extension: a HEIC
        // named .jpg still reaches WIC).
        return None;
    }
    #[cfg(windows)]
    {
        if let Some(d) = guarded(|| crate::wic::decode(src, ext, need)) {
            return Some(d);
        }
    }
    None
}

/// The native format of the content (magic bytes first, then extension),
/// restricted to the formats this crate is built with.
fn detect(src: Source<'_>, ext: &str) -> Option<ImageFormat> {
    let sniffed = match src {
        Source::Bytes(b) => image::guess_format(b).ok(),
        Source::Path(p) => {
            let mut head = [0u8; 64];
            let mut f = File::open(p).ok()?;
            let n = f.read(&mut head).ok()?;
            image::guess_format(&head[..n]).ok()
        }
    };
    let fmt = sniffed.or_else(|| ImageFormat::from_extension(ext))?;
    use ImageFormat as F;
    matches!(
        fmt,
        F::Jpeg | F::Png | F::Gif | F::Bmp | F::Tiff | F::WebP | F::Tga | F::Pnm | F::Ico | F::Qoi
    )
    .then_some(fmt)
}

/// The name of a native format.
fn format_name(fmt: ImageFormat) -> String {
    use ImageFormat as F;
    match fmt {
        F::Jpeg => "JPEG",
        F::Png => "PNG",
        F::Gif => "GIF",
        F::Bmp => "BMP",
        F::Tiff => "TIFF",
        F::WebP => "WEBP",
        F::Tga => "TGA",
        F::Pnm => "PNM",
        F::Ico => "ICO",
        F::Qoi => "QOI",
        other => return format!("{other:?}").to_uppercase(),
    }
    .to_string()
}

fn decode_native(src: Source<'_>, ext: &str, need: Need) -> Option<Decoded> {
    let fmt = detect(src, ext)?;
    // Thumbnails of a JPEG: WIC's JPEG codec with its DCT scaling is the
    // fastest path. The model input keeps jpeg-decoder (below), whose
    // draft decode the parity probe measured against Pillow.
    #[cfg(windows)]
    if fmt == ImageFormat::Jpeg
        && matches!(need, Need::Fit(_))
        && let Some(d) = guarded(|| crate::wic::decode_jpeg(src, need))
    {
        return Some(d);
    }
    if fmt == ImageFormat::Jpeg {
        let jd = match src {
            Source::Bytes(b) => decode_jpeg(Cursor::new(b), need),
            Source::Path(p) => decode_jpeg(BufReader::new(File::open(p).ok()?), need),
        };
        if jd.is_some() {
            return jd;
        }
    }
    let img = match src {
        Source::Bytes(b) => image::ImageReader::with_format(Cursor::new(b), fmt).decode(),
        Source::Path(p) => {
            image::ImageReader::with_format(BufReader::new(File::open(p).ok()?), fmt).decode()
        }
    }
    .ok()?;
    let (w, h) = (img.width(), img.height());
    Some(Decoded {
        pixels: Pixels::from_dynamic(img)?,
        full_w: w,
        full_h: h,
        format: format_name(fmt),
    })
}

/// The output side length at DCT scale `s` (1, 2, 4 or 8 eighths), rounded up.
pub(crate) fn scaled_len(len: u32, s: u32) -> u32 {
    ((u64::from(len) * u64::from(s)).saturating_sub(1) / 8 + 1) as u32
}

/// Pillow's `JpegImageFile.draft(mode, (box, box))`: the largest reduction
/// r in {8, 4, 2, 1} with r ≤ min(W // box, H // box).
pub(crate) fn draft_reduction(w: u32, h: u32, b: u32) -> u32 {
    let b = b.max(1);
    let scale = (w / b).min(h / b);
    [8, 4, 2, 1].into_iter().find(|&r| scale >= r).unwrap_or(1)
}

/// The DCT scale (1, 2, 4 or 8 eighths) to decode at, for every decoder
/// that can scale while decoding. 8 (full size) when no smaller scale
/// meets the need.
pub(crate) fn dct_scale(w: u32, h: u32, need: Need) -> u32 {
    match need {
        Need::Draft(b) => 8 / draft_reduction(w, h, b),
        Need::Fit(b) => {
            let m = w.max(h).max(1) as f64;
            let f = (b as f64 / m).min(1.0);
            let (rw, rh) = ((w as f64 * f).ceil() as u32, (h as f64 * f).ceil() as u32);
            [1, 2, 4]
                .into_iter()
                .find(|&s| scaled_len(w, s) >= rw && scaled_len(h, s) >= rh)
                .unwrap_or(8)
        }
    }
}

fn decode_jpeg<R: Read>(r: R, need: Need) -> Option<Decoded> {
    use jpeg_decoder::PixelFormat as PF;
    let mut dec = jpeg_decoder::Decoder::new(r);
    dec.read_info().ok()?;
    let info = dec.info()?;
    let ch = match info.pixel_format {
        PF::L8 => 1,
        PF::RGB24 => 3,
        // CMYK and 16-bit lossless go to the image crate, which converts them.
        _ => return None,
    };
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    if w == 0 || h == 0 {
        return None;
    }
    let s = dct_scale(w, h, need);
    if s < 8 {
        // jpeg-decoder picks the smallest IDCT scale k/8 that reaches the
        // requested size in both axes; ceil(W·s/8) gives k = s.
        let (rw, rh) = (scaled_len(w, s), scaled_len(h, s));
        let (gw, gh) = dec.scale(rw as u16, rh as u16).ok()?;
        if (u32::from(gw), u32::from(gh)) != (rw, rh) {
            return None;
        }
    }
    let data = dec.decode().ok()?;
    let info = dec.info()?;
    let px = Pixels::new(u32::from(info.width), u32::from(info.height), ch, data)?;
    Some(Decoded {
        pixels: px,
        full_w: w,
        full_h: h,
        format: "JPEG".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heif_family_ignores_exif_orientation() {
        assert_eq!(display_transform(1, "HEIC"), 0);
        assert_eq!(display_transform(1, "AVIF"), 0);
        assert_eq!(display_transform(1, "JPEG"), 1);
        assert_eq!(display_transform(3, "TIFF"), 3);
    }

    #[test]
    fn draft_follows_pillow() {
        // Pillow: scale = min(W // 448, H // 448); r = largest of 8, 4, 2, 1 ≤ scale.
        assert_eq!(draft_reduction(4000, 3000, 448), 4); // min(8, 6) = 6 → 4
        assert_eq!(draft_reduction(6000, 4000, 448), 8); // min(13, 8) = 8 → 8
        assert_eq!(draft_reduction(1000, 900, 448), 2);
        assert_eq!(draft_reduction(900, 500, 448), 1);
        assert_eq!(draft_reduction(100, 100, 448), 1);
        assert_eq!(dct_scale(4000, 3000, Need::Draft(448)), 2);
        assert_eq!(dct_scale(6000, 4000, Need::Draft(448)), 1);
        assert_eq!(dct_scale(900, 500, Need::Draft(448)), 8);
    }

    #[test]
    fn fit_scale_covers_the_box() {
        assert_eq!(dct_scale(4000, 3000, Need::Fit(512)), 2);
        assert_eq!(dct_scale(4000, 3000, Need::Fit(1600)), 4);
        assert_eq!(dct_scale(4000, 3000, Need::Fit(2560)), 8);
    }
}
