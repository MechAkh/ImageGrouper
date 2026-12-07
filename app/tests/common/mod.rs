//! Generated test pictures of genuinely different kinds, and helpers.
//!
//! The kinds matter: to the model, two pictures made by one generator with
//! different seeds are the same sort of thing and score as alike. So "the
//! same album" here is one picture saved several ways (PNG, JPEG, a
//! smaller copy), and "unrelated" is a different kind of picture.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use igcore::model::ScanProgress;
use image::{ImageFormat, Rgb, RgbImage, imageops};
use imagegrouper::backend::{
    OutputEvents, OutputProgress, OutputReportDto, ScanEvents, ScanFinished,
};

/// A tiny deterministic random generator.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn range(&mut self, lo: u32, hi: u32) -> u32 {
        lo + (self.next() % u64::from(hi - lo)) as u32
    }
}

fn rect(img: &mut RgbImage, x0: u32, y0: u32, x1: u32, y1: u32, c: [u8; 3]) {
    for y in y0..y1.min(img.height()) {
        for x in x0..x1.min(img.width()) {
            img.put_pixel(x, y, Rgb(c));
        }
    }
}

/// A scanned page: white, with text blocks in varying places.
pub fn text_page(seed: u64) -> RgbImage {
    let mut r = Rng::new(seed);
    let mut img = RgbImage::from_pixel(420, 560, Rgb([252, 251, 248]));
    let mut y = r.range(40, 90);
    while y < 510 {
        for _ in 0..r.range(2, 7) {
            if y > 515 {
                break;
            }
            let w = r.range(120, 330);
            rect(&mut img, 50, y, 50 + w, y + 7, [38, 38, 44]);
            y += 14;
        }
        y += r.range(18, 48);
    }
    img
}

/// A bar chart with axes.
pub fn bar_chart(seed: u64) -> RgbImage {
    let mut r = Rng::new(seed);
    let mut img = RgbImage::from_pixel(520, 400, Rgb([255, 255, 255]));
    rect(&mut img, 50, 348, 500, 352, [0, 0, 0]);
    rect(&mut img, 48, 30, 52, 352, [0, 0, 0]);
    for bar in 0..8 {
        let x = 70 + bar * 52;
        let h = r.range(40, 300);
        rect(&mut img, x, 350 - h, x + 34, 350, [60, 110, 190]);
    }
    img
}

/// Stands in for a photograph: sky over a dark horizon band.
pub fn sky(seed: u64) -> RgbImage {
    let mut r = Rng::new(seed);
    let top = [r.range(20, 90), r.range(80, 160), r.range(170, 255)];
    let bottom = [r.range(200, 255), r.range(150, 220), r.range(90, 160)];
    let mut img = RgbImage::new(520, 380);
    for y in 0..380 {
        let t = y as f32 / 379.0;
        let c = [0, 1, 2].map(|i| (top[i] as f32 + (bottom[i] as f32 - top[i] as f32) * t) as u8);
        for x in 0..520 {
            img.put_pixel(x, y, Rgb(c));
        }
    }
    rect(&mut img, 0, 300, 520, 380, [30, 60, 35]);
    img
}

/// Grey blocks of random brightness.
pub fn noise(seed: u64) -> RgbImage {
    let mut r = Rng::new(seed);
    let mut img = RgbImage::new(400, 400);
    for by in (0..400).step_by(4) {
        for bx in (0..400).step_by(4) {
            let v = r.range(0, 256) as u8;
            rect(&mut img, bx, by, bx + 4, by + 4, [v, v, v]);
        }
    }
    img
}

/// Six horizontal bands of random colours.
pub fn bands(seed: u64) -> RgbImage {
    let mut r = Rng::new(seed);
    let mut img = RgbImage::new(420, 560);
    for band in 0..6 {
        let c = [
            r.range(0, 256) as u8,
            r.range(0, 256) as u8,
            r.range(0, 256) as u8,
        ];
        rect(&mut img, 0, band * 94, 420, band * 94 + 94, c);
    }
    img
}

pub fn save(img: &RgbImage, path: &Path) {
    let fmt = if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("jpg"))
    {
        ImageFormat::Jpeg
    } else {
        ImageFormat::Png
    };
    img.save_with_format(path, fmt).unwrap();
}

/// One picture saved three ways: `<stem>_a.png`, `<stem>_b.jpg` and a
/// smaller `<stem>_c.png`.
pub fn album(dir: &Path, stem: &str, img: &RgbImage) -> Vec<PathBuf> {
    let a = dir.join(format!("{stem}_a.png"));
    let b = dir.join(format!("{stem}_b.jpg"));
    let c = dir.join(format!("{stem}_c.png"));
    save(img, &a);
    save(img, &b);
    let small = imageops::resize(
        img,
        img.width() * 3 / 4,
        img.height() * 3 / 4,
        imageops::FilterType::Triangle,
    );
    save(&small, &c);
    vec![a, b, c]
}

/// The standard source folder: three albums (page, chart, sky) of three
/// files each, one noise picture, one band picture and one junk file.
pub struct Fixture {
    pub page: Vec<PathBuf>,
    pub chart: Vec<PathBuf>,
    pub sky: Vec<PathBuf>,
    pub noise: PathBuf,
    pub bands: PathBuf,
}

pub fn fixture(dir: &Path) -> Fixture {
    std::fs::create_dir_all(dir).unwrap();
    let page = album(dir, "page", &text_page(1));
    let chart = album(dir, "chart", &bar_chart(2));
    let sky_files = album(dir, "sky", &sky(3));
    let n = dir.join("noise.png");
    save(&noise(4), &n);
    let b = dir.join("bands.png");
    save(&bands(5), &b);
    std::fs::write(dir.join("junk.jpg"), b"not an image").unwrap();
    Fixture {
        page,
        chart,
        sky: sky_files,
        noise: n,
        bands: b,
    }
}

/// Records events and lets a test wait for the end of a run.
#[derive(Default)]
pub struct Recorder {
    pub scan_progress: Mutex<Vec<ScanProgress>>,
    pub scan_finished: Mutex<Vec<ScanFinished>>,
    pub output_progress: Mutex<Vec<OutputProgress>>,
    pub output_finished: Mutex<Vec<OutputReportDto>>,
    signal: Condvar,
    lock: Mutex<()>,
}

impl Recorder {
    pub fn new() -> Arc<Recorder> {
        Arc::new(Recorder::default())
    }

    fn notify(&self) {
        let _g = self.lock.lock().unwrap();
        self.signal.notify_all();
    }

    /// Waits until `f` is true (at most two minutes).
    pub fn wait(&self, f: impl Fn(&Recorder) -> bool) {
        let mut g = self.lock.lock().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        while !f(self) {
            assert!(std::time::Instant::now() < deadline, "timed out");
            g = self
                .signal
                .wait_timeout(g, Duration::from_millis(50))
                .unwrap()
                .0;
        }
    }

    pub fn scans_finished(&self) -> usize {
        self.scan_finished.lock().unwrap().len()
    }

    pub fn outputs_finished(&self) -> usize {
        self.output_finished.lock().unwrap().len()
    }
}

impl ScanEvents for Recorder {
    fn progress(&self, p: &ScanProgress) {
        self.scan_progress.lock().unwrap().push(p.clone());
    }
    fn finished(&self, f: &ScanFinished) {
        self.scan_finished.lock().unwrap().push(f.clone());
        self.notify();
    }
}

impl OutputEvents for Recorder {
    fn progress(&self, p: &OutputProgress) {
        self.output_progress.lock().unwrap().push(p.clone());
    }
    fn finished(&self, r: &OutputReportDto) {
        self.output_finished.lock().unwrap().push(r.clone());
        self.notify();
    }
}
