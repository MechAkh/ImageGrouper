//! Windows Imaging Component fallback (ported from DuplicateImageFinder).
//!
//! COM is initialised MTA once per thread and the imaging factory is kept
//! in a thread-local and reused. COM is never uninitialised: the worker
//! threads live as long as the app, and the factory must outlive every use.

use std::cell::RefCell;
use std::os::windows::ffi::OsStrExt;

use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::{Interface, PCWSTR};

use crate::decode::{Decoded, Need, Source};
use crate::pixels::Pixels;

thread_local! {
    static FACTORY: RefCell<Option<Option<IWICImagingFactory>>> = const { RefCell::new(None) };
}

/// Runs `f` with this thread's WIC factory (created on first use).
pub(crate) fn with_factory<R>(f: impl FnOnce(&IWICImagingFactory) -> Option<R>) -> Option<R> {
    FACTORY.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            // S_FALSE (already initialised) and RPC_E_CHANGED_MODE (an STA
            // thread) both leave COM usable; the factory creation decides.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let fac: Option<IWICImagingFactory> =
                unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                    .ok();
            *slot = Some(fac);
        }
        let fac = slot.as_ref().and_then(|o| o.clone())?;
        drop(slot);
        f(&fac)
    })
}

/// Extensions whose WIC codec is a camera RAW codec (preview first).
const RAW_EXTS: &[&str] = &[
    "dng", "cr2", "cr3", "nef", "nrw", "arw", "srf", "sr2", "orf", "rw2", "raf", "pef", "srw",
    "x3f", "erf", "mrw", "3fr", "rwl", "iiq",
];

/// The format name of a WIC-decoded file, from its extension.
fn format_name(ext: &str) -> String {
    match ext {
        "jpg" | "jpeg" | "jpe" | "jfif" => "JPEG".into(),
        "tif" | "tiff" => "TIFF".into(),
        "jxr" | "wdp" | "hdp" => "JXR".into(),
        "" => "UNKNOWN".into(),
        other => other.to_uppercase(),
    }
}

fn size_of(src: &IWICBitmapSource) -> Option<(u32, u32)> {
    let (mut w, mut h) = (0u32, 0u32);
    unsafe { src.GetSize(&mut w, &mut h) }.ok()?;
    (w > 0 && h > 0).then_some((w, h))
}

/// Decodes through WIC. Width/height are the frame's full size.
pub(crate) fn decode(src: Source<'_>, ext: &str, need: Need) -> Option<Decoded> {
    with_factory(|fac| unsafe { decode_with(fac, src, ext, need) })
}

/// Decodes a JPEG through WIC's JPEG codec (the thumbnail JPEG path on
/// Windows). None when WIC rejects the file.
pub(crate) fn decode_jpeg(src: Source<'_>, need: Need) -> Option<Decoded> {
    let mut d = with_factory(|fac| unsafe { decode_with(fac, src, "jpg", need) })?;
    d.format = "JPEG".into();
    Some(d)
}

unsafe fn open(fac: &IWICImagingFactory, src: Source<'_>) -> Option<IWICBitmapDecoder> {
    unsafe {
        // The decoder keeps the stream alive; the stream borrows `src`'s
        // bytes, which outlive every use of the decoder in this module.
        match src {
            Source::Bytes(b) => {
                let stream = fac.CreateStream().ok()?;
                stream.InitializeFromMemory(b).ok()?;
                fac.CreateDecoderFromStream(
                    &stream,
                    std::ptr::null(),
                    WICDecodeMetadataCacheOnDemand,
                )
                .ok()
            }
            Source::Path(p) => {
                let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
                fac.CreateDecoderFromFilename(
                    PCWSTR(wide.as_ptr()),
                    None,
                    GENERIC_READ,
                    WICDecodeMetadataCacheOnDemand,
                )
                .ok()
            }
        }
    }
}

/// Copies `source` at the codec's native scale `tw`×`th` (rounded by the
/// codec), as RGB or grey. None when the codec cannot scale natively or
/// has another native pixel format.
unsafe fn native_scaled(source: &IWICBitmapSource, tw: u32, th: u32) -> Option<Pixels> {
    unsafe {
        let t: IWICBitmapSourceTransform = source.cast().ok()?;
        let (mut w, mut h) = (tw, th);
        t.GetClosestSize(&mut w, &mut h).ok()?;
        // Only a real native scale counts (±1 px of rounding): the PNG codec,
        // for one, offers the transform but only at full size.
        if w == 0 || h == 0 || w.abs_diff(tw) > 1 || h.abs_diff(th) > 1 {
            return None;
        }
        let mut fmt = GUID_WICPixelFormat24bppBGR;
        t.GetClosestPixelFormat(&mut fmt).ok()?;
        let ch: u8 = if fmt == GUID_WICPixelFormat24bppBGR {
            3
        } else if fmt == GUID_WICPixelFormat8bppGray {
            1
        } else {
            return None;
        };
        let stride = w.checked_mul(u32::from(ch))?.checked_add(3)? & !3;
        let mut buf = vec![0u8; (stride as usize).checked_mul(h as usize)?];
        t.CopyPixels(
            std::ptr::null(),
            w,
            h,
            &fmt,
            WICBitmapTransformRotate0,
            stride,
            &mut buf,
        )
        .ok()?;
        let row = (w * u32::from(ch)) as usize;
        let mut data = Vec::with_capacity(row * h as usize);
        for r in buf.chunks_exact(stride as usize) {
            if ch == 3 {
                data.extend(
                    r[..row]
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .flat_map(|p| [p[2], p[1], p[0]]),
                );
            } else {
                data.extend_from_slice(&r[..row]);
            }
        }
        Pixels::new(w, h, ch, data)
    }
}

unsafe fn decode_with(
    fac: &IWICImagingFactory,
    src: Source<'_>,
    ext: &str,
    need: Need,
) -> Option<Decoded> {
    unsafe {
        let decoder = open(fac, src)?;
        let frame = decoder.GetFrame(0).ok()?;
        let frame_src: IWICBitmapSource = frame.cast().ok()?;
        let (full_w, full_h) = size_of(&frame_src)?;

        let preview_ok = |w: u32, h: u32| match need {
            Need::Draft(b) => w.min(h) >= b.min(full_w.min(full_h)),
            Need::Fit(b) => w.max(h) >= b.min(full_w.max(full_h)),
        };

        let mut source = frame_src;
        if RAW_EXTS.contains(&ext) {
            let candidates = [
                decoder.GetPreview(),
                decoder.GetThumbnail(),
                frame.GetThumbnail(),
            ];
            for c in candidates.into_iter().flatten() {
                if let Some((w, h)) = size_of(&c)
                    && preview_ok(w, h)
                {
                    source = c;
                    break;
                }
            }
        }

        let (sw, sh) = size_of(&source)?;
        let s = crate::decode::dct_scale(sw, sh, need);
        let (tw, th) = (
            crate::decode::scaled_len(sw, s),
            crate::decode::scaled_len(sh, s),
        );
        if s < 8
            && let Some(px) = native_scaled(&source, tw, th)
        {
            return Some(Decoded {
                pixels: px,
                full_w,
                full_h,
                format: format_name(ext),
            });
        }
        // Thumbnails of formats without native scaling: one Fant pass to the
        // box keeps memory and the encode small. The model input is never
        // pre-scaled here: its one resize is Pillow's bicubic.
        if let Need::Fit(b) = need
            && sw.max(sh) > b
            && size_of(&source)? == (sw, sh)
        {
            let f = b as f64 / sw.max(sh) as f64;
            let nw = ((sw as f64 * f).round() as u32).max(1);
            let nh = ((sh as f64 * f).round() as u32).max(1);
            let scaler = fac.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&source, nw, nh, WICBitmapInterpolationModeFant)
                .ok()?;
            source = scaler.cast().ok()?;
        }

        let conv = fac.CreateFormatConverter().ok()?;
        conv.Initialize(
            &source,
            &GUID_WICPixelFormat32bppRGBA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
        let conv_src: IWICBitmapSource = conv.cast().ok()?;
        let (w, h) = size_of(&conv_src)?;
        let stride = w.checked_mul(4)?;
        let mut buf = vec![0u8; (stride as usize).checked_mul(h as usize)?];
        conv_src
            .CopyPixels(std::ptr::null(), stride, &mut buf)
            .ok()?;
        let mut px = Pixels::new(w, h, 4, buf)?;
        if !px.has_real_alpha() {
            px = Pixels {
                w,
                h,
                ch: 3,
                data: px
                    .data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2]])
                    .collect(),
            };
        }
        Some(Decoded {
            pixels: px,
            full_w,
            full_h,
            format: format_name(ext),
        })
    }
}

/// One installed WIC decoder.
#[derive(Debug, Clone)]
pub struct WicCodec {
    /// The codec's friendly name.
    pub name: String,
    /// Its file extensions, as WIC lists them (for example ".heic,.heif").
    pub extensions: String,
}

fn read_wide(f: impl Fn(&mut [u16], *mut u32) -> windows::core::Result<()>) -> String {
    let mut n = 0u32;
    let _ = f(&mut [], &mut n);
    let mut buf = vec![0u16; n as usize + 1];
    if f(&mut buf, &mut n).is_err() {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1)])
}

/// Lists the WIC decoders installed on this PC.
pub fn installed_decoders() -> Vec<WicCodec> {
    installed(WICDecoder)
}

/// Lists the WIC encoders installed on this PC.
pub fn installed_encoders() -> Vec<WicCodec> {
    installed(WICEncoder)
}

fn installed(kind: WICComponentType) -> Vec<WicCodec> {
    with_factory(|fac| unsafe {
        let en = fac
            .CreateComponentEnumerator(kind.0 as u32, WICComponentEnumerateDefault.0 as u32)
            .ok()?;
        let mut out = Vec::new();
        loop {
            let mut item = [None];
            let mut got = 0u32;
            if en.Next(&mut item, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(unk) = item[0].take() else { break };
            let Ok(info) = unk.cast::<IWICBitmapCodecInfo>() else {
                continue;
            };
            out.push(WicCodec {
                name: read_wide(|b, n| info.GetFriendlyName(b, n)),
                extensions: read_wide(|b, n| info.GetFileExtensions(b, n)),
            });
        }
        Some(out)
    })
    .unwrap_or_default()
}

/// Encodes 24-bit RGB to a file with WIC's built-in JPEG XR encoder.
/// Test helper.
#[doc(hidden)]
pub fn encode_jpegxr(rgb: &[u8], w: u32, h: u32, path: &std::path::Path) -> Result<(), String> {
    encode(&GUID_ContainerFormatWmp, rgb, w, h, None, path)
}

/// Encodes 24-bit RGB to a HEIF file with WIC's HEIF encoder, with the
/// orientation property set when given. Test helper.
#[doc(hidden)]
pub fn encode_heic(
    rgb: &[u8],
    w: u32,
    h: u32,
    orientation: Option<u16>,
    path: &std::path::Path,
) -> Result<(), String> {
    encode(&GUID_ContainerFormatHeif, rgb, w, h, orientation, path)
}

fn encode(
    container: &windows::core::GUID,
    rgb: &[u8],
    w: u32,
    h: u32,
    orientation: Option<u16>,
    path: &std::path::Path,
) -> Result<(), String> {
    with_factory(|fac| unsafe {
        let r = (|| -> windows::core::Result<()> {
            let bgr: Vec<u8> = rgb
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|p| [p[2], p[1], p[0]])
                .collect();
            let bitmap =
                fac.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat24bppBGR, w * 3, &bgr)?;
            let stream = fac.CreateStream()?;
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            stream.InitializeFromFilename(PCWSTR(wide.as_ptr()), 0x4000_0000)?; // GENERIC_WRITE
            let enc = fac.CreateEncoder(container, std::ptr::null())?;
            enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let mut frame = None;
            let mut props = None;
            enc.CreateNewFrame(&mut frame, &mut props)?;
            let frame = frame.ok_or_else(windows::core::Error::empty)?;
            frame.Initialize(props.as_ref())?;
            if let Some(o) = orientation {
                let qw = frame.GetMetadataQueryWriter()?;
                let name: Vec<u16> = "System.Photo.Orientation\0".encode_utf16().collect();
                use windows::Win32::System::Com::StructuredStorage::{
                    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
                };
                let v = PROPVARIANT {
                    Anonymous: PROPVARIANT_0 {
                        Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                            vt: windows::Win32::System::Variant::VT_UI2,
                            Anonymous: PROPVARIANT_0_0_0 { uiVal: o },
                            ..Default::default()
                        }),
                    },
                };
                qw.SetMetadataByName(PCWSTR(name.as_ptr()), &v)?;
            }
            frame.SetSize(w, h)?;
            let mut fmt = GUID_WICPixelFormat24bppBGR;
            frame.SetPixelFormat(&mut fmt)?;
            frame.WriteSource(&bitmap, std::ptr::null())?;
            frame.Commit()?;
            enc.Commit()?;
            Ok(())
        })();
        Some(r.map_err(|e| e.to_string()))
    })
    .unwrap_or_else(|| Err("no WIC factory".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(w: u32, h: u32) -> Vec<u8> {
        let mut v = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let disc = (x as i32 - 80).pow(2) + (y as i32 - 70).pow(2) < 1600;
                if disc {
                    v.extend_from_slice(&[240, 220, 40]);
                } else {
                    v.extend_from_slice(&[(x * 255 / w) as u8, (y * 255 / h) as u8, 120]);
                }
            }
        }
        v
    }

    /// Mean absolute difference of two tensors.
    fn mean_abs(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f32>() / a.len() as f32
    }

    #[test]
    fn jpegxr_encoded_by_wic_decodes_through_the_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let (w, h) = (320, 240);
        let rgb = gradient(w, h);
        let jxr = dir.path().join("a.jxr");
        encode_jpegxr(&rgb, w, h, &jxr).unwrap();
        // No native decoder knows JPEG XR, so this is the WIC path.
        let bytes = std::fs::read(&jxr).unwrap();
        assert!(image::guess_format(&bytes).is_err());
        let p = crate::preprocess(&jxr).unwrap();
        assert_eq!(p.format, "JXR");
        assert_eq!((p.width, p.height), (w, h));

        let png = dir.path().join("a.png");
        image::RgbImage::from_raw(w, h, rgb)
            .unwrap()
            .save(&png)
            .unwrap();
        let r = crate::preprocess(&png).unwrap();
        let d = mean_abs(&p.tensor, &r.tensor);
        println!("JXR vs PNG: mean |d| {d}");
        assert!(d < 0.05, "{d}");
    }

    #[test]
    fn wic_follows_the_size_rules_and_reports_full_size() {
        let (w, h) = (2000u32, 1000u32);
        let img = image::RgbImage::from_raw(w, h, gradient(w, h)).unwrap();
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        // PNG has no native scaling: full size for the model input.
        let d = decode(Source::Bytes(&png), "png", Need::Draft(448)).unwrap();
        assert_eq!((d.full_w, d.full_h), (w, h));
        assert_eq!((d.pixels.w, d.pixels.h), (w, h));
        assert_eq!(d.pixels.ch, 3);
        // JPEG 2000×1000: min(2000 // 448, 1000 // 448) = 2 → reduction 2.
        let mut jpg = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut jpg),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
        let j = decode_jpeg(Source::Bytes(&jpg), Need::Draft(448)).unwrap();
        assert_eq!((j.full_w, j.full_h), (w, h));
        assert_eq!((j.pixels.w, j.pixels.h), (1000, 500));
        assert_eq!(j.format, "JPEG");
        // A thumbnail box of 160 from the PNG: one Fant pass.
        let t = decode(Source::Bytes(&png), "png", Need::Fit(160)).unwrap();
        assert_eq!((t.pixels.w, t.pixels.h), (160, 80));
    }

    #[test]
    fn heic_orientation_6_is_applied_exactly_once() {
        if !installed_encoders()
            .iter()
            .any(|c| c.extensions.to_lowercase().contains(".heic"))
        {
            println!("no WIC HEIF encoder on this PC: test skipped");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (w, h) = (320u32, 240u32);
        let rgb = gradient(w, h);
        let rotated = dir.path().join("r.heic");
        let plain = dir.path().join("p.heic");
        encode_heic(&rgb, w, h, Some(6), &rotated).unwrap();
        encode_heic(&rgb, w, h, None, &plain).unwrap();

        // The displayed image: the stored pixels turned 90° clockwise.
        let (rot, rw, rh) = crate::pixels::transform_buffer(&rgb, w as usize, h as usize, 3, 1);
        let png = dir.path().join("r.png");
        image::RgbImage::from_raw(rw as u32, rh as u32, rot)
            .unwrap()
            .save(&png)
            .unwrap();
        let want = crate::preprocess(&png).unwrap();
        let got = crate::preprocess(&rotated).unwrap();
        let d = mean_abs(&got.tensor, &want.tensor);
        println!(
            "HEIC r6 vs rotated PNG: {}x{}, mean |d| {d}",
            got.width, got.height
        );
        assert_eq!(got.format, "HEIC");
        assert_eq!((got.width, got.height), (rw as u32, rh as u32));
        assert!(d < 0.08, "{d}");

        let p = crate::preprocess(&plain).unwrap();
        assert_eq!((p.width, p.height), (w, h));
    }

    #[test]
    fn decoder_list_is_not_empty() {
        let list = installed_decoders();
        assert!(
            list.iter()
                .any(|c| c.extensions.to_lowercase().contains(".png"))
        );
    }

    #[test]
    fn bad_crc_png_native_vs_wic() {
        let img = image::RgbImage::from_raw(64, 64, gradient(64, 64)).unwrap();
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let idat = png.windows(4).position(|w| w == b"IDAT").unwrap();
        let len = u32::from_be_bytes(png[idat - 4..idat].try_into().unwrap()) as usize;
        png[idat + 4 + len] ^= 0xFF;
        let native = image::load_from_memory(&png).is_ok();
        let wic = decode(Source::Bytes(&png), "png", Need::Draft(448)).is_some();
        println!("bad-CRC PNG: native {native}, WIC {wic}");
        assert!(native || wic);
    }
}
