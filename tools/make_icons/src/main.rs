//! Renders the app icon SVG to the files that tauri-build needs.
//!
//! ```text
//! cargo run --release --manifest-path tools\make_icons\Cargo.toml [-- <svg> <out dir>]
//! ```
//!
//! Defaults: `ui\assets\app-icon.svg` → `app\icons\`. Writes `32x32.png`,
//! `128x128.png`, `128x128@2x.png` (256), `icon.png` (512) and a multi-size
//! `icon.ico` (16, 24, 32, 48, 64, 128, 256). The output is deterministic:
//! the same SVG gives the same bytes.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree};

const PNGS: [(&str, u32); 4] = [
    ("32x32.png", 32),
    ("128x128.png", 128),
    ("128x128@2x.png", 256),
    ("icon.png", 512),
];
const ICO_SIZES: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];

fn render(tree: &Tree, px: u32) -> Result<Pixmap, String> {
    let mut pixmap = Pixmap::new(px, px).ok_or("bad size")?;
    let size = tree.size();
    let scale = px as f32 / size.width().max(size.height());
    resvg::render(
        tree,
        Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap)
}

fn png_bytes(tree: &Tree, px: u32) -> Result<Vec<u8>, String> {
    render(tree, px)?.encode_png().map_err(|e| e.to_string())
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("{:>8} bytes  {}", bytes.len(), path.display());
    Ok(())
}

fn run(svg: &Path, out: &Path) -> Result<(), String> {
    let data = std::fs::read(svg).map_err(|e| format!("{}: {e}", svg.display()))?;
    let tree = Tree::from_data(&data, &Options::default()).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    for (name, px) in PNGS {
        write(&out.join(name), &png_bytes(&tree, px)?)?;
    }
    let mut dir = ico::IconDir::new(ico::ResourceType::Icon);
    for px in ICO_SIZES {
        let png = png_bytes(&tree, px)?;
        let image =
            ico::IconImage::read_png(std::io::Cursor::new(png)).map_err(|e| e.to_string())?;
        dir.add_entry(ico::IconDirEntry::encode(&image).map_err(|e| e.to_string())?);
    }
    let mut ico_bytes = Vec::new();
    dir.write(&mut ico_bytes).map_err(|e| e.to_string())?;
    write(&out.join("icon.ico"), &ico_bytes)
}

fn main() -> ExitCode {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let mut args = std::env::args_os().skip(1);
    let svg = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("ui").join("assets").join("app-icon.svg"));
    let out = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("app").join("icons"));
    match run(&svg, &out) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("make_icons: {e}");
            ExitCode::FAILURE
        }
    }
}
