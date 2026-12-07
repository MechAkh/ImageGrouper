//! Thumbnails and their LRU (ported from DuplicateImageFinder).

use std::path::Path;
use std::sync::{Arc, Mutex};

use fast_image_resize as fir;
use image::ImageEncoder;

use crate::decode::{self, Need, Source};
use crate::{LARGE_FILE, ext_lower};

/// The box sizes a request snaps up to.
pub const BUCKETS: [u32; 8] = [160, 256, 384, 512, 768, 1024, 1600, 2560];

/// The default byte budget of a [`ThumbCache`] (192 MB).
pub const DEFAULT_THUMB_BUDGET: usize = 192 * 1024 * 1024;

/// The JPEG quality of an opaque thumbnail.
pub const JPEG_QUALITY: u8 = 85;

/// Snaps a requested box size up to the next bucket (2560 at most).
pub fn bucket(w: u32) -> u32 {
    BUCKETS
        .into_iter()
        .find(|&b| b >= w)
        .unwrap_or(BUCKETS[BUCKETS.len() - 1])
}

/// An encoded thumbnail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbnail {
    /// The encoded image.
    pub bytes: Vec<u8>,
    /// `"image/jpeg"` or `"image/png"`.
    pub mime: &'static str,
}

/// Why a thumbnail could not be rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThumbError {
    /// The file does not exist.
    NotFound,
    /// The file was read but no decoder could decode it (the app maps this to HTTP 415).
    Undecodable,
    /// Any other read or encode error.
    Io(String),
}

impl std::fmt::Display for ThumbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("file not found"),
            Self::Undecodable => f.write_str("undecodable image"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

impl std::error::Error for ThumbError {}

fn io_err(e: std::io::Error) -> ThumbError {
    if e.kind() == std::io::ErrorKind::NotFound {
        ThumbError::NotFound
    } else {
        ThumbError::Io(e.to_string())
    }
}

/// Resizes an 8-bit buffer with `pt` pixels to `dw`×`dh` (Lanczos3).
fn resize_u8(src: &[u8], w: u32, h: u32, dw: u32, dh: u32, pt: fir::PixelType) -> Option<Vec<u8>> {
    if w == dw && h == dh {
        return Some(src.to_vec());
    }
    let src_img = fir::images::ImageRef::new(w, h, src, pt).ok()?;
    let mut dst = fir::images::Image::new(dw, dh, pt);
    let mut resizer = fir::Resizer::new();
    let options = fir::ResizeOptions::new()
        .resize_alg(fir::ResizeAlg::Convolution(fir::FilterType::Lanczos3));
    resizer.resize(&src_img, &mut dst, &options).ok()?;
    Some(dst.into_vec())
}

/// Renders the file fitted inside `bucket(box_px)`² (never upscaled),
/// oriented, as JPEG q85, or PNG when the image has real transparency.
pub fn render_thumbnail(path: &Path, box_px: u32) -> Result<Thumbnail, ThumbError> {
    let b = bucket(box_px);
    let meta = std::fs::metadata(path).map_err(io_err)?;
    let ext = ext_lower(path);
    let bytes;
    let src = if meta.len() > LARGE_FILE {
        Source::Path(path)
    } else {
        bytes = std::fs::read(path).map_err(io_err)?;
        Source::Bytes(&bytes)
    };
    decode::guarded(|| render(src, &ext, b)).ok_or(ThumbError::Undecodable)?
}

fn render(src: Source<'_>, ext: &str, b: u32) -> Option<Result<Thumbnail, ThumbError>> {
    let k = decode::orientation(src);
    let d = decode::decode(src, ext, Need::Fit(b))?;
    let k = decode::display_transform(k, &d.format);
    let (fw, fh) = if crate::pixels::swaps_axes(k) {
        (d.full_h, d.full_w)
    } else {
        (d.full_w, d.full_h)
    };
    let px = d.pixels.transformed(k);
    // Fit the full oriented size into the box, keeping its aspect ratio.
    let f = (b as f64 / fw.max(fh).max(1) as f64).min(1.0);
    let mut tw = ((fw as f64 * f).round() as u32).max(1);
    let mut th = ((fh as f64 * f).round() as u32).max(1);
    // Never upscale beyond what was decoded (a WIC preview may be smaller).
    if tw > px.w || th > px.h {
        let g = (px.w as f64 / tw as f64).min(px.h as f64 / th as f64);
        tw = ((tw as f64 * g).round() as u32).clamp(1, px.w);
        th = ((th as f64 * g).round() as u32).clamp(1, px.h);
    }
    let alpha = px.has_real_alpha();
    let pt = match px.ch {
        1 => fir::PixelType::U8,
        3 => fir::PixelType::U8x3,
        _ => fir::PixelType::U8x4,
    };
    let data = resize_u8(&px.data, px.w, px.h, tw, th, pt)?;
    let mut out = Vec::new();
    let res = if alpha {
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(&data, tw, th, image::ExtendedColorType::Rgba8)
            .map(|_| "image/png")
    } else {
        let (buf, ct) = match px.ch {
            1 => (data, image::ExtendedColorType::L8),
            3 => (data, image::ExtendedColorType::Rgb8),
            _ => (
                data.as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2]])
                    .collect(),
                image::ExtendedColorType::Rgb8,
            ),
        };
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
            .encode(&buf, tw, th, ct)
            .map(|_| "image/jpeg")
    };
    Some(
        res.map(|mime| Thumbnail { bytes: out, mime })
            .map_err(|e| ThumbError::Io(e.to_string())),
    )
}

struct Inner {
    lru: lru::LruCache<(u32, u32), Arc<Thumbnail>>,
    bytes: usize,
    budget: usize,
}

/// A thread-safe LRU of encoded thumbnails, keyed by (file id, bucket) and
/// bounded by the total encoded byte size.
pub struct ThumbCache {
    inner: Mutex<Inner>,
}

impl ThumbCache {
    /// A cache holding at most `budget_bytes` of encoded thumbnails.
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(Inner {
                lru: lru::LruCache::unbounded(),
                bytes: 0,
                budget: budget_bytes,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The thumbnail for (file id, bucket), marking it most recently used.
    pub fn get(&self, file_id: u32, bucket: u32) -> Option<Arc<Thumbnail>> {
        self.lock().lru.get(&(file_id, bucket)).cloned()
    }

    /// Stores a thumbnail, evicting least recently used entries until the
    /// budget holds. A thumbnail larger than the whole budget is not kept.
    pub fn insert(&self, file_id: u32, bucket: u32, thumb: Arc<Thumbnail>) {
        let mut g = self.lock();
        let size = thumb.bytes.len();
        if let Some(old) = g.lru.pop(&(file_id, bucket)) {
            g.bytes -= old.bytes.len();
        }
        if size > g.budget {
            return;
        }
        g.bytes += size;
        g.lru.put((file_id, bucket), thumb);
        while g.bytes > g.budget {
            match g.lru.pop_lru() {
                Some((_, t)) => g.bytes -= t.bytes.len(),
                None => break,
            }
        }
    }

    /// Removes every entry.
    pub fn clear(&self) {
        let mut g = self.lock();
        g.lru.clear();
        g.bytes = 0;
    }

    /// The number of cached thumbnails.
    pub fn len(&self) -> usize {
        self.lock().lru.len()
    }

    /// True when the cache holds nothing.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The encoded bytes currently held.
    pub fn bytes(&self) -> usize {
        self.lock().bytes
    }
}

impl Default for ThumbCache {
    fn default() -> Self {
        Self::new(DEFAULT_THUMB_BUDGET)
    }
}
