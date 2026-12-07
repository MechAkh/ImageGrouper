mod common;

use common::*;
use igimg::{PLANE, SIZE, fitted, preprocess, tensor_from_rgb};
use image::ImageFormat;

/// The content box of a fitted image inside the 224×224 canvas.
fn content_box(w: u32, h: u32) -> (usize, usize, usize, usize) {
    let (tw, th) = fitted(w, h);
    let (tw, th) = (tw as usize, th as usize);
    ((SIZE - th) / 2, (SIZE - tw) / 2, tw, th)
}

/// Every value outside the content box is exactly 0.0, and the content box
/// holds at least one non-zero value.
fn assert_padding_is_zero(t: &[f32], w: u32, h: u32) {
    assert_eq!(t.len(), 3 * PLANE);
    let (top, left, tw, th) = content_box(w, h);
    let mut inside_nonzero = false;
    for c in 0..3 {
        for y in 0..SIZE {
            for x in 0..SIZE {
                let v = t[c * PLANE + y * SIZE + x];
                let inside = y >= top && y < top + th && x >= left && x < left + tw;
                if inside {
                    inside_nonzero |= v != 0.0;
                } else {
                    assert_eq!(v.to_bits(), 0f32.to_bits(), "padding at c{c} ({x}, {y})");
                }
            }
        }
    }
    assert!(inside_nonzero);
}

#[test]
fn aspect_ratios_are_padded_never_cropped() {
    let dir = tempdir();
    for (w, h) in [
        (800, 200),
        (200, 800),
        (300, 300),
        (1, 500),
        (500, 1),
        (1, 1),
    ] {
        let p = save(
            dir.path(),
            &format!("{w}x{h}.png"),
            &photo(w, h, 5),
            ImageFormat::Png,
        );
        let r = preprocess(&p).unwrap();
        assert_eq!((r.width, r.height), (w, h));
        assert_eq!(r.format, "PNG");
        assert_padding_is_zero(&r.tensor, w, h);
    }
    // The fitted sizes: the longer side is 224, the shorter keeps the ratio.
    assert_eq!(fitted(800, 200), (224, 56));
    assert_eq!(fitted(200, 800), (56, 224));
    assert_eq!(fitted(1, 500), (1, 224));
}

#[test]
fn the_tensor_is_the_rgb_recipe() {
    // A flat colour gives (v / 255 - mean) / std in the content box.
    let rgb: Vec<u8> = [255u8, 0, 128].repeat(40 * 20);
    let t = tensor_from_rgb(&rgb, 40, 20);
    let (top, left, _, _) = content_box(40, 20);
    let at = |c: usize| t[c * PLANE + top * SIZE + left];
    assert_eq!(at(0), (1.0f32 - 0.485) / 0.229);
    assert_eq!(at(1), (0.0f32 - 0.456) / 0.224);
    assert_eq!(at(2), (128.0f32 / 255.0 - 0.406) / 0.225);
}

/// The pixels jpeg-decoder gives for a JPEG (no EXIF), as RGB.
fn jpeg_pixels(bytes: &[u8]) -> image::RgbImage {
    let mut d = jpeg_decoder::Decoder::new(bytes);
    let px = d.decode().unwrap();
    let info = d.info().unwrap();
    image::RgbImage::from_raw(u32::from(info.width), u32::from(info.height), px).unwrap()
}

#[test]
fn orientations_1_to_8_match_the_pre_rotated_image() {
    let dir = tempdir();
    let jpeg = jpeg_bytes(&photo(300, 200, 7), 92);
    // The stored pixels as this crate decodes them: preprocess of a PNG of
    // those pixels must equal preprocess of the JPEG (orientation 1).
    let plain = dir.path().join("plain.jpg");
    std::fs::write(&plain, &jpeg).unwrap();
    let base = preprocess(&plain).unwrap();
    let decoded = jpeg_pixels(&jpeg);
    let base_png = save(dir.path(), "base.png", &decoded, ImageFormat::Png);
    let via_png = preprocess(&base_png).unwrap();
    assert_eq!(via_png.tensor, base.tensor, "the JPEG path is jpeg-decoder");
    for o in 1u16..=8 {
        let p = dir.path().join(format!("o{o}.jpg"));
        std::fs::write(&p, with_exif_orientation(&jpeg, o)).unwrap();
        let got = preprocess(&p).unwrap();
        // The pre-rotated image, made by the image crate's own orientation
        // code (an implementation independent of this crate's).
        let mut d = image::DynamicImage::ImageRgb8(decoded.clone());
        d.apply_orientation(image::metadata::Orientation::from_exif(o as u8).unwrap());
        let rotated = d.to_rgb8();
        assert_eq!(
            (got.width, got.height),
            (rotated.width(), rotated.height()),
            "o{o}"
        );
        let png = save(dir.path(), &format!("r{o}.png"), &rotated, ImageFormat::Png);
        let want = preprocess(&png).unwrap();
        assert_eq!(got.tensor, want.tensor, "orientation {o}");
        assert_padding_is_zero(&got.tensor, got.width, got.height);
    }
}

#[test]
fn orientation_on_png_pixels_is_exact() {
    // Exactness without any JPEG decoder in the way: every orientation of
    // the same stored pixels, applied by this crate's tensor path, equals
    // the tensor of the image rotated by the image crate.
    let img = photo(60, 40, 3);
    for o in 1u8..=8 {
        let mut d = image::DynamicImage::ImageRgb8(img.clone());
        d.apply_orientation(image::metadata::Orientation::from_exif(o).unwrap());
        let r = d.to_rgb8();
        let k = [0usize, 0, 4, 2, 5, 6, 1, 7, 3][o as usize];
        let (buf, w, h) = igimg::transform_buffer(img.as_raw(), 60, 40, 3, k);
        assert_eq!((w as u32, h as u32), r.dimensions(), "o{o}");
        assert_eq!(buf, r.as_raw().to_vec(), "o{o}");
    }
}

#[test]
fn png_with_alpha_drops_the_alpha_like_pillow() {
    let dir = tempdir();
    let base = photo(320, 240, 4);
    let rgba = dir.path().join("alpha.png");
    with_alpha(&base, |x, _| if x < 100 { 0 } else { 180 })
        .save_with_format(&rgba, ImageFormat::Png)
        .unwrap();
    let rgb = save(dir.path(), "rgb.png", &base, ImageFormat::Png);
    let a = preprocess(&rgba).unwrap();
    let b = preprocess(&rgb).unwrap();
    // Pillow's convert("RGB") drops alpha: the colours under it stay.
    assert_eq!(a.tensor, b.tensor);
    assert_eq!(a.format, "PNG");
    assert_padding_is_zero(&a.tensor, 320, 240);
}

#[test]
fn grey_images_are_spread_to_three_channels() {
    let dir = tempdir();
    let grey = image::GrayImage::from_fn(100, 50, |x, y| image::Luma([((x * 3 + y) % 256) as u8]));
    let p = dir.path().join("g.png");
    grey.save(&p).unwrap();
    let t = preprocess(&p).unwrap().tensor;
    let rgb: Vec<u8> = grey.as_raw().iter().flat_map(|&v| [v, v, v]).collect();
    assert_eq!(t, tensor_from_rgb(&rgb, 100, 50));
}

#[test]
fn a_large_jpeg_is_decoded_at_draft_scale() {
    let dir = tempdir();
    let p = dir.path().join("big.jpg");
    std::fs::write(&p, jpeg_bytes(&photo(2400, 1800, 9), 85)).unwrap();
    let r = preprocess(&p).unwrap();
    assert_eq!((r.width, r.height), (2400, 1800));
    assert_eq!(r.format, "JPEG");
    assert_padding_is_zero(&r.tensor, 2400, 1800);
    // Same picture as a full-size PNG: the draft decode changes the tensor
    // only a little.
    let png = save(
        dir.path(),
        "big.png",
        &photo(2400, 1800, 9),
        ImageFormat::Png,
    );
    let full = preprocess(&png).unwrap();
    let d = r
        .tensor
        .iter()
        .zip(&full.tensor)
        .map(|(a, b)| (a - b).abs())
        .sum::<f32>()
        / r.tensor.len() as f32;
    assert!(d < 0.05, "mean |d| {d}");
}

#[test]
fn the_same_file_gives_the_same_tensor() {
    let dir = tempdir();
    let p = dir.path().join("a.jpg");
    std::fs::write(&p, jpeg_bytes(&photo(640, 480, 1), 85)).unwrap();
    let a = preprocess(&p).unwrap();
    let b = std::thread::spawn(move || preprocess(&p).unwrap())
        .join()
        .unwrap();
    assert_eq!(a, b);
}

#[test]
fn truncated_and_junk_files_give_an_error_not_a_panic() {
    let dir = tempdir();
    let mut png = Vec::new();
    photo(300, 200, 2)
        .write_to(&mut std::io::Cursor::new(&mut png), ImageFormat::Png)
        .unwrap();
    let jpeg = jpeg_bytes(&photo(300, 200, 2), 90);
    for (name, bytes) in [
        ("half.png", &png[..png.len() / 2]),
        ("head.png", &png[..40]),
        ("head.jpg", &jpeg[..200]),
        ("junk.jpg", b"not an image at all".as_slice()),
        ("empty.png", b"".as_slice()),
    ] {
        let p = dir.path().join(name);
        std::fs::write(&p, bytes).unwrap();
        assert!(preprocess(&p).is_err(), "{name}");
    }
    assert!(preprocess(&dir.path().join("missing.png")).is_err());
}
