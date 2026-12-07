//! igimg: decoding, the model input and thumbnails.
//!
//! Decoders (ported from DuplicateImageFinder's `dupimg`): the `image` crate
//! for every native format, `jpeg-decoder` for JPEG with IDCT scaling, and
//! WIC (Windows Imaging Component) as the fallback on Windows. EXIF
//! orientation is applied exactly once (never for the HEIF family, whose
//! WIC decoder applies the container's own rotation).
//!
//! - [`preprocess`]: the model input of one image, the recipe of the Python
//!   app (`embedder.preprocess` + `engine.load_for_embedding`).
//! - [`render_thumbnail`], [`ThumbCache`]: the thumbnails of the `thumb`
//!   protocol.
//!
//! This crate knows nothing of the model or of the engine.

mod decode;
mod pixels;
mod preprocess;
mod thumbs;
#[cfg(windows)]
mod wic;

use std::path::Path;

pub use pixels::transform_buffer;
pub use preprocess::{
    DRAFT, MEAN, PLANE, Preprocessed, SIZE, STD, fitted, pil_resize_rgb, preprocess,
    tensor_from_rgb,
};
pub use thumbs::{
    BUCKETS, DEFAULT_THUMB_BUDGET, JPEG_QUALITY, ThumbCache, ThumbError, Thumbnail, bucket,
    render_thumbnail,
};
#[cfg(windows)]
pub use wic::{WicCodec, encode_heic, encode_jpegxr, installed_decoders, installed_encoders};

/// Files above this size are decoded from the path, never read into memory
/// whole.
pub(crate) const LARGE_FILE: u64 = 512 * 1024 * 1024;

/// The lower-cased extension of `path`, or "".
pub(crate) fn ext_lower(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}
