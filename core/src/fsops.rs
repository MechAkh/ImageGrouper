//! File-system primitives of the output: never-overwrite move and copy,
//! long paths, the path comparison key.
//!
//! `std::fs::rename` and `std::fs::copy` replace an existing target on
//! Windows; the output never uses them for a file. `MoveFileExW` without
//! `MOVEFILE_REPLACE_EXISTING` and `CopyFileExW` with
//! `COPY_FILE_FAIL_IF_EXISTS` fail when the target exists, atomically, so a
//! file that appears between the plan and the step is never replaced.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// The comparison key of a path: absolute when it can be made so, without
/// a `\\?\` prefix, backslashes, no trailing separator, lower case (Windows
/// compares names without case). Every comparison of output paths goes
/// through this one function.
pub fn path_key(p: &Path) -> String {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let s = dunce::simplified(&abs).to_string_lossy().replace('/', "\\");
    let trimmed = s.trim_end_matches('\\');
    // Keep the separator of a drive root ("c:\").
    let s = if trimmed.ends_with(':') {
        format!("{trimmed}\\")
    } else {
        trimmed.to_string()
    };
    s.to_lowercase()
}

/// The path components of [`path_key`], for containment tests.
fn key_components(p: &Path) -> Vec<String> {
    let key = path_key(p);
    Path::new(&key)
        .components()
        .filter_map(|c| match c {
            Component::Prefix(x) => Some(x.as_os_str().to_string_lossy().into_owned()),
            Component::RootDir => Some("\\".into()),
            Component::Normal(x) => Some(x.to_string_lossy().into_owned()),
            Component::CurDir | Component::ParentDir => None,
        })
        .collect()
}

/// True when `child` is `parent` or inside it, compared component by
/// component without case (never by string prefix: `C:\a\bc` is not inside
/// `C:\a\b`).
pub fn is_within(child: &Path, parent: &Path) -> bool {
    let c = key_components(child);
    let p = key_components(parent);
    c.len() >= p.len() && c[..p.len()] == p[..]
}

/// The path as it is shown: absolute, no `\\?\` prefix.
pub fn display_path(p: &Path) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    dunce::simplified(&abs).to_path_buf()
}

/// The `\\?\` form of an absolute path, so that paths longer than 260
/// characters work in the Win32 calls.
pub fn long_path(p: &Path) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let s = abs.to_string_lossy().replace('/', "\\");
    if s.starts_with("\\\\?\\") {
        PathBuf::from(s)
    } else if let Some(rest) = s.strip_prefix("\\\\") {
        PathBuf::from(format!("\\\\?\\UNC\\{rest}"))
    } else if s.len() >= 2 && s.as_bytes()[1] == b':' {
        PathBuf::from(format!("\\\\?\\{s}"))
    } else {
        abs
    }
}

/// Size and modification time (ns since the Unix epoch) of a file; `None`
/// when there is no file (a folder is not a file).
pub fn file_stat(p: &Path) -> Option<(u64, i64)> {
    let md = fs::metadata(long_path(p)).ok()?;
    md.is_file()
        .then(|| (md.len(), crate::discover::mtime_ns(&md)))
}

/// True when anything (file or folder) exists at `p`.
pub fn exists(p: &Path) -> bool {
    fs::symlink_metadata(long_path(p)).is_ok()
}

#[cfg(windows)]
fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    long_path(p)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Moves (renames) a file, never replacing an existing target. Another
/// volume works (copy and delete by the system). Attributes are kept as
/// they are: a read-only file is moved read-only.
pub fn move_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_COPY_ALLOWED, MoveFileExW};
        let (s, d) = (wide(src), wide(dst));
        // SAFETY: both buffers are NUL-terminated wide strings that outlive
        // the call. No MOVEFILE_REPLACE_EXISTING: the call fails when the
        // target exists.
        let ok = unsafe { MoveFileExW(s.as_ptr(), d.as_ptr(), MOVEFILE_COPY_ALLOWED) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        if fs::symlink_metadata(dst).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "target exists",
            ));
        }
        fs::rename(src, dst)
    }
}

/// Copies a file, failing when the target exists. The copy keeps the
/// modification time of the source.
pub fn copy_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{COPY_FILE_FAIL_IF_EXISTS, CopyFileExW};
        let (s, d) = (wide(src), wide(dst));
        // SAFETY: NUL-terminated wide strings; no progress routine, no data,
        // no cancel flag.
        let ok = unsafe {
            CopyFileExW(
                s.as_ptr(),
                d.as_ptr(),
                None,
                std::ptr::null(),
                std::ptr::null_mut(),
                COPY_FILE_FAIL_IF_EXISTS,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dst)?;
        let mut inp = fs::File::open(src)?;
        io::copy(&mut inp, &mut out)?;
        Ok(())
    }
}

/// Deletes a file that this app wrote (a copy, for an undo). A read-only
/// copy has its attribute cleared first: it is the app's own file.
pub fn remove_own_file(p: &Path) -> io::Result<()> {
    let lp = long_path(p);
    let md = fs::symlink_metadata(&lp)?;
    if md.permissions().readonly() {
        let mut perm = md.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        fs::set_permissions(&lp, perm)?;
    }
    fs::remove_file(&lp)
}

/// Creates one folder (its parent must exist).
pub fn make_dir(p: &Path) -> io::Result<()> {
    fs::create_dir(long_path(p))
}

/// Removes a folder when it is empty; returns whether it was removed.
pub fn remove_dir_if_empty(p: &Path) -> bool {
    let lp = long_path(p);
    match fs::read_dir(&lp) {
        Ok(mut it) => it.next().is_none() && fs::remove_dir(&lp).is_ok(),
        Err(_) => false,
    }
}

/// Creates the parent folders of `p` that are missing.
pub fn ensure_parent(p: &Path) -> io::Result<()> {
    match p.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => fs::create_dir_all(long_path(parent)),
        _ => Ok(()),
    }
}

/// A user-facing message for an error of a step.
pub fn error_text(e: &io::Error, target: &Path) -> String {
    if e.kind() == io::ErrorKind::AlreadyExists {
        format!("the target exists now: {}", target.display())
    } else {
        e.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_containment() {
        assert_eq!(path_key(Path::new("C:\\A\\B\\")), "c:\\a\\b");
        assert_eq!(path_key(Path::new("C:/A/b.JPG")), "c:\\a\\b.jpg");
        assert_eq!(path_key(Path::new("\\\\?\\C:\\A\\b")), "c:\\a\\b");
        assert_eq!(path_key(Path::new("C:\\")), "c:\\");
        assert!(is_within(Path::new("C:\\a\\b\\c"), Path::new("C:\\A\\B")));
        assert!(is_within(Path::new("C:\\a\\b"), Path::new("c:\\a\\b\\")));
        assert!(!is_within(Path::new("C:\\a\\bc"), Path::new("C:\\a\\b")));
        assert!(!is_within(Path::new("C:\\a"), Path::new("C:\\a\\b")));
        assert!(!is_within(Path::new("D:\\a"), Path::new("C:\\a")));
        assert!(is_within(Path::new("C:\\x\\..\\a\\b"), Path::new("C:\\a")));
        assert_eq!(
            long_path(Path::new("C:\\x\\y")),
            PathBuf::from("\\\\?\\C:\\x\\y")
        );
        assert_eq!(
            long_path(Path::new("\\\\srv\\share\\y")),
            PathBuf::from("\\\\?\\UNC\\srv\\share\\y")
        );
    }

    #[test]
    fn move_and_copy_never_overwrite() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.txt");
        let b = d.path().join("b.txt");
        fs::write(&a, "A").unwrap();
        fs::write(&b, "B").unwrap();
        let e = move_no_replace(&a, &b).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert!(error_text(&e, &b).starts_with("the target exists now"));
        assert!(copy_no_replace(&a, &b).is_err());
        assert_eq!(fs::read_to_string(&b).unwrap(), "B");
        assert_eq!(fs::read_to_string(&a).unwrap(), "A");
        let c = d.path().join("c.txt");
        copy_no_replace(&a, &c).unwrap();
        assert_eq!(
            file_stat(&c).unwrap().1,
            file_stat(&a).unwrap().1,
            "mtime kept"
        );
        move_no_replace(&c, &d.path().join("e.txt")).unwrap();
        assert!(!exists(&c));
        assert!(file_stat(d.path()).is_none(), "a folder is not a file");
    }

    #[test]
    fn long_paths_work() {
        let d = tempfile::tempdir().unwrap();
        let mut deep = d.path().to_path_buf();
        for k in 0..12 {
            deep.push(format!("a_rather_long_folder_name_number_{k:02}"));
        }
        assert!(deep.to_string_lossy().len() > 300);
        ensure_parent(&deep.join("x.jpg")).unwrap();
        let src = d.path().join("s.jpg");
        fs::write(&src, b"12345").unwrap();
        let dst = deep.join("x.jpg");
        copy_no_replace(&src, &dst).unwrap();
        assert_eq!(file_stat(&dst).unwrap().0, 5);
        let moved = deep.join("y.jpg");
        move_no_replace(&dst, &moved).unwrap();
        assert!(exists(&moved) && !exists(&dst));
        remove_own_file(&moved).unwrap();
        assert!(remove_dir_if_empty(&deep));
    }

    #[cfg(windows)]
    #[test]
    fn read_only_source_is_moved_as_it_is() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("ro.jpg");
        fs::write(&a, "x").unwrap();
        let mut p = fs::metadata(&a).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(&a, p).unwrap();
        let b = d.path().join("moved.jpg");
        move_no_replace(&a, &b).unwrap();
        assert!(fs::metadata(&b).unwrap().permissions().readonly());
        remove_own_file(&b).unwrap();
    }
}
