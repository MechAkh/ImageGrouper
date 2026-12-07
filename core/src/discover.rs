//! Discovery (ported from DuplicateImageFinder): roots, walk, online-only
//! skip, extension filter, sorted output, each file tagged with the root it
//! was found under. Also `resolve_drop` (IPC.md).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use walkdir::WalkDir;

use crate::model::ScanError;

/// Extensions with a native decoder (lower case, no dot).
pub const NATIVE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "apng", "gif", "bmp", "dib", "tif", "tiff", "webp", "tga",
    "ppm", "pgm", "pbm", "pnm", "ico", "qoi",
];

/// Extensions decoded through WIC when a Windows codec is installed.
pub const WIC_EXTENSIONS: &[&str] = &[
    "heic", "heif", "hif", "avif", "jxl", "jxr", "wdp", "hdp", "dng", "cr2", "cr3", "nef", "nrw",
    "arw", "srf", "sr2", "orf", "rw2", "raf", "pef", "srw", "x3f", "erf", "mrw", "3fr", "rwl",
    "iiq",
];

/// Directory names that are never walked into (compared case-insensitively).
pub const SKIPPED_DIRS: &[&str] = &["$recycle.bin", "system volume information"];

/// `FILE_ATTRIBUTE_OFFLINE`.
pub const ATTR_OFFLINE: u32 = 0x1000;
/// `FILE_ATTRIBUTE_RECALL_ON_OPEN`.
pub const ATTR_RECALL_ON_OPEN: u32 = 0x4_0000;
/// `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`.
pub const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;

/// True for a cloud placeholder that reading would download.
pub fn is_online_only(attributes: u32) -> bool {
    attributes & (ATTR_OFFLINE | ATTR_RECALL_ON_OPEN | ATTR_RECALL_ON_DATA_ACCESS) != 0
}

/// True when the path has an image extension (case-insensitive).
pub fn is_image_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    NATIVE_EXTENSIONS.contains(&ext.as_str()) || WIC_EXTENSIONS.contains(&ext.as_str())
}

fn is_skipped_dir_name(name: &std::ffi::OsStr) -> bool {
    let n = name.to_string_lossy().to_lowercase();
    SKIPPED_DIRS.contains(&n.as_str())
}

/// Lower-cased display form, used as the sort and dedup key.
pub fn norm_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

/// One discovered image file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredFile {
    /// The path (absolute, no `\\?\` prefix).
    pub path: PathBuf,
    /// Bytes.
    pub size: u64,
    /// Modification time, ns since the Unix epoch.
    pub mtime_ns: i64,
    /// The root (scanned folder, canonical) it was found under.
    pub root: PathBuf,
}

/// The result of discovery.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Discovery {
    /// Image files, sorted by normalised path.
    pub files: Vec<DiscoveredFile>,
    /// Roots that could not be used and directories that could not be read.
    pub errors: Vec<ScanError>,
    /// Online-only files skipped.
    pub online_only: u64,
    /// The roots that were walked, canonical.
    pub roots: Vec<PathBuf>,
    /// True when the walk stopped because of a cancel.
    pub cancelled: bool,
}

/// Every image extension of the scan (lower case, no dot): the native ones,
/// then the WIC ones. For the "Images" filter of a file dialog.
pub fn image_extensions() -> impl Iterator<Item = &'static str> {
    NATIVE_EXTENSIONS.iter().chain(WIC_EXTENSIONS).copied()
}

/// Modification time in ns since the Unix epoch, as discovery records it.
pub fn mtime_ns(md: &std::fs::Metadata) -> i64 {
    match md.modified() {
        Ok(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
            Err(e) => -i64::try_from(e.duration().as_nanos()).unwrap_or(i64::MAX),
        },
        Err(_) => 0,
    }
}

#[cfg(windows)]
fn attributes(md: &std::fs::Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes()
}

#[cfg(not(windows))]
fn attributes(_md: &std::fs::Metadata) -> u32 {
    0
}

/// Makes the roots absolute and canonical, reports unusable ones, drops
/// duplicates and (when recursive) roots nested inside another root.
pub fn prepare_roots(folders: &[PathBuf], recursive: bool) -> (Vec<PathBuf>, Vec<ScanError>) {
    let mut errors = Vec::new();
    let mut roots: Vec<(String, PathBuf)> = Vec::new();
    for f in folders {
        let shown = f.to_string_lossy().into_owned();
        let abs = match std::path::absolute(f) {
            Ok(p) => p,
            Err(e) => {
                errors.push(ScanError {
                    path: shown,
                    message: format!("Invalid folder path: {e}"),
                });
                continue;
            }
        };
        match std::fs::metadata(&abs) {
            Ok(md) if md.is_dir() => {}
            Ok(_) => {
                errors.push(ScanError {
                    path: shown,
                    message: "Not a folder".into(),
                });
                continue;
            }
            Err(e) => {
                errors.push(ScanError {
                    path: shown,
                    message: format!("Folder not found: {e}"),
                });
                continue;
            }
        }
        let canon = dunce::canonicalize(&abs).unwrap_or(abs);
        roots.push((norm_key(&canon), canon));
    }
    roots.sort_by(|a, b| a.0.cmp(&b.0));
    roots.dedup_by(|a, b| a.0 == b.0);
    if recursive {
        // Sorted, so a parent comes before its children.
        let mut kept: Vec<(String, PathBuf)> = Vec::new();
        for r in roots {
            let nested = kept.iter().any(|(k, _)| {
                let k = k.trim_end_matches(['\\', '/']);
                r.0.len() > k.len() && r.0.starts_with(k) && r.0[k.len()..].starts_with(['\\', '/'])
            });
            if !nested {
                kept.push(r);
            }
        }
        roots = kept;
    }
    (roots.into_iter().map(|r| r.1).collect(), errors)
}

/// Walks the folders. `on_found(count, current)` is called for every image
/// found (the caller throttles). Cancel is polled for every entry.
pub fn discover(
    folders: &[PathBuf],
    recursive: bool,
    cancel: &AtomicBool,
    on_found: &mut dyn FnMut(u64, &Path),
) -> Discovery {
    let (roots, mut errors) = prepare_roots(folders, recursive);
    let mut files: Vec<(String, DiscoveredFile)> = Vec::new();
    let mut online_only = 0u64;
    let mut cancelled = false;
    'roots: for root in &roots {
        let mut walk = WalkDir::new(root).follow_links(false);
        if !recursive {
            walk = walk.max_depth(1);
        }
        let it = walk.into_iter().filter_entry(|e| {
            !(e.depth() > 0 && e.file_type().is_dir() && is_skipped_dir_name(e.file_name()))
        });
        for entry in it {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break 'roots;
            }
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    let path = e
                        .path()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|| root.to_string_lossy().into_owned());
                    let message = e
                        .io_error()
                        .map(|io| io.to_string())
                        .unwrap_or_else(|| e.to_string());
                    errors.push(ScanError { path, message });
                    continue;
                }
            };
            if !entry.file_type().is_file() || !is_image_path(entry.path()) {
                continue;
            }
            // On Windows walkdir keeps the enumeration data, so this costs
            // no extra syscall.
            let md = match entry.metadata() {
                Ok(m) => m,
                Err(e) => {
                    errors.push(ScanError {
                        path: entry.path().to_string_lossy().into_owned(),
                        message: e.to_string(),
                    });
                    continue;
                }
            };
            if is_online_only(attributes(&md)) {
                online_only += 1;
                continue;
            }
            let path = entry.into_path();
            files.push((
                norm_key(&path),
                DiscoveredFile {
                    path,
                    size: md.len(),
                    mtime_ns: mtime_ns(&md),
                    root: root.clone(),
                },
            ));
            on_found(files.len() as u64, &files[files.len() - 1].1.path);
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.path.cmp(&b.1.path)));
    // Nested roots are removed, but two roots can still reach one file
    // through different spellings only in pathological cases; dedup anyway.
    files.dedup_by(|a, b| a.0 == b.0);
    Discovery {
        files: files.into_iter().map(|f| f.1).collect(),
        errors,
        online_only,
        roots,
        cancelled,
    }
}

/// Dropped items to folders: a folder stays, a file becomes its folder,
/// missing paths are dropped, duplicates (case-insensitive) are removed.
/// The first occurrence keeps its place.
pub fn resolve_drop(paths: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for p in paths {
        let path = Path::new(p);
        let Ok(md) = std::fs::metadata(path) else {
            continue;
        };
        let folder = if md.is_dir() {
            path.to_path_buf()
        } else {
            match path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
                _ => continue,
            }
        };
        let folder = dunce::canonicalize(&folder).unwrap_or(folder);
        let shown = folder.to_string_lossy().into_owned();
        if seen.insert(shown.to_lowercase()) {
            out.push(shown);
        }
    }
    out
}

/// Seconds since the Unix epoch, for callers that need "now".
pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(p: &Path) {
        if let Some(d) = p.parent() {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(p, b"x").unwrap();
    }

    fn names(d: &Discovery, root: &Path) -> Vec<String> {
        d.files
            .iter()
            .map(|f| {
                f.path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect()
    }

    fn run(folders: &[PathBuf], recursive: bool) -> Discovery {
        discover(folders, recursive, &AtomicBool::new(false), &mut |_, _| {})
    }

    fn tree() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(t.path()).unwrap();
        touch(&root.join("b.JPG"));
        touch(&root.join("a.png"));
        touch(&root.join("notes.txt"));
        touch(&root.join("noext"));
        touch(&root.join("sub/c.HeIc"));
        touch(&root.join("sub/deeper/d.webp"));
        touch(&root.join("$RECYCLE.BIN/S-1-5/$R123.jpg"));
        touch(&root.join("System Volume Information/x.jpg"));
        touch(&root.join("sub/$Recycle.Bin/y.jpg"));
        (t, root)
    }

    #[test]
    fn recursive_sorted_and_skips_system_dirs() {
        let (_t, root) = tree();
        let d = run(std::slice::from_ref(&root), true);
        assert_eq!(
            names(&d, &root),
            vec!["a.png", "b.JPG", "sub/c.HeIc", "sub/deeper/d.webp"]
        );
        assert!(d.errors.is_empty());
        assert_eq!(d.online_only, 0);
        assert!(d.files.iter().all(|f| f.size == 1 && f.mtime_ns > 0));
    }

    #[test]
    fn non_recursive() {
        let (_t, root) = tree();
        let d = run(std::slice::from_ref(&root), false);
        assert_eq!(names(&d, &root), vec!["a.png", "b.JPG"]);
    }

    #[test]
    fn overlapping_and_nested_roots() {
        let (_t, root) = tree();
        let sub = root.join("sub");
        let upper = PathBuf::from(root.to_string_lossy().to_uppercase());
        let d = run(
            &[
                sub.clone(),
                root.clone(),
                upper,
                root.join("sub").join("..").join("sub"),
            ],
            true,
        );
        assert_eq!(d.roots, vec![root.clone()]);
        assert_eq!(d.files.len(), 4);
        // Non-recursive keeps both roots, each at depth 1.
        let d = run(&[sub.clone(), root.clone()], false);
        assert_eq!(d.roots.len(), 2);
        assert_eq!(names(&d, &root), vec!["a.png", "b.JPG", "sub/c.HeIc"]);
        // Each file is tagged with the root it was found under.
        assert_eq!(d.files[0].root, root);
        assert_eq!(d.files[2].root, sub);
        // A sibling whose name starts like the root is not "nested".
        touch(&root.join("sub2/e.jpg"));
        let (roots, _) = prepare_roots(&[sub, root.join("sub2")], true);
        assert_eq!(roots.len(), 2);
    }

    #[test]
    fn two_roots_tag_their_files_and_list_each_file_once() {
        let (_t, root) = tree();
        let other = tempfile::tempdir().unwrap();
        let other = dunce::canonicalize(other.path()).unwrap();
        touch(&other.join("z.jpg"));
        let d = run(&[other.clone(), root.clone(), root.join("sub")], true);
        assert_eq!(d.files.len(), 5, "the nested root adds nothing twice");
        let z = d.files.iter().find(|f| f.path.ends_with("z.jpg")).unwrap();
        assert_eq!(z.root, other);
        let c = d.files.iter().find(|f| f.path.ends_with("c.HeIc")).unwrap();
        assert_eq!(c.root, root, "a nested root folds into its parent");
    }

    #[test]
    fn missing_and_file_roots_are_errors() {
        let (_t, root) = tree();
        let d = run(
            &[root.join("missing"), root.join("a.png"), root.clone()],
            true,
        );
        assert_eq!(d.errors.len(), 2);
        assert!(d.errors[0].path.ends_with("missing"));
        assert!(d.errors[1].message.contains("Not a folder"));
        assert_eq!(d.files.len(), 4);
    }

    #[test]
    fn online_only_predicate() {
        assert!(!is_online_only(0x20)); // archive
        assert!(is_online_only(0x1000));
        assert!(is_online_only(0x40000));
        assert!(is_online_only(0x400000));
        assert!(is_online_only(0x400020));
        assert!(!is_online_only(0x80 | 0x20 | 0x400)); // normal, archive, reparse
    }

    #[test]
    fn extensions_case_insensitive() {
        for e in NATIVE_EXTENSIONS.iter().chain(WIC_EXTENSIONS) {
            assert!(is_image_path(Path::new(&format!("x.{e}"))));
            assert!(is_image_path(Path::new(&format!("x.{}", e.to_uppercase()))));
        }
        assert!(!is_image_path(Path::new("x.txt")));
        assert!(!is_image_path(Path::new("jpg")));
    }

    fn run_hidden(program: &str, args: &[&str]) -> std::process::ExitStatus {
        let mut c = std::process::Command::new(program);
        c.args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        c.status().unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn junction_is_not_followed() {
        let (_t, root) = tree();
        let other = tempfile::tempdir().unwrap();
        touch(&other.path().join("outside.jpg"));
        let link = root.join("link");
        let st = run_hidden(
            "cmd.exe",
            &[
                "/c",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &other.path().to_string_lossy(),
            ],
        );
        assert!(st.success());
        assert!(link.join("outside.jpg").exists(), "junction works");
        // A junction back to the root would loop if followed.
        let loop_link = root.join("sub").join("loop");
        let st = run_hidden(
            "cmd.exe",
            &[
                "/c",
                "mklink",
                "/J",
                &loop_link.to_string_lossy(),
                &root.to_string_lossy(),
            ],
        );
        assert!(st.success());
        let d = run(std::slice::from_ref(&root), true);
        assert_eq!(
            names(&d, &root),
            vec!["a.png", "b.JPG", "sub/c.HeIc", "sub/deeper/d.webp"]
        );
        let _ = fs::remove_dir(&link);
        let _ = fs::remove_dir(&loop_link);
    }

    #[cfg(windows)]
    #[test]
    fn unreadable_directory_is_reported_and_walk_continues() {
        let (_t, root) = tree();
        let locked = root.join("locked");
        touch(&locked.join("hidden.jpg"));
        let user = std::env::var("USERNAME").unwrap();
        let target = locked.to_string_lossy().into_owned();
        let deny = format!("{user}:(RX)");
        assert!(run_hidden("icacls.exe", &[&target, "/deny", &deny]).success());
        let d = run(std::slice::from_ref(&root), true);
        let _ = run_hidden("icacls.exe", &[&target, "/remove:d", &user]);
        assert_eq!(d.errors.len(), 1, "{:?}", d.errors);
        assert!(d.errors[0].path.to_lowercase().contains("locked"));
        assert_eq!(d.files.len(), 4);
    }

    #[test]
    fn cancel_stops_the_walk() {
        let (_t, root) = tree();
        let d = discover(
            std::slice::from_ref(&root),
            true,
            &AtomicBool::new(true),
            &mut |_, _| {},
        );
        assert!(d.cancelled);
        assert!(d.files.is_empty());
    }

    #[test]
    fn resolve_drop_rules() {
        let (_t, root) = tree();
        let r = root.to_string_lossy().into_owned();
        let got = resolve_drop(&[
            format!("{r}\\a.png"),
            r.clone(),
            r.to_uppercase(),
            format!("{r}\\missing.jpg"),
            format!("{r}\\sub"),
            format!("{r}\\sub\\c.HeIc"),
        ]);
        assert_eq!(got, vec![r.clone(), format!("{r}\\sub")]);
    }
}
