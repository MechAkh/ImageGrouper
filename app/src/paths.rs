//! Where the app keeps its files: `%LOCALAPPDATA%\ImageGrouper\`, and the
//! one-time move of the retired Python app's data out of that folder at
//! start-up.

use std::fs;
use std::path::{Path, PathBuf};

use igcore::settings::APP_DIR;

/// The marker file that says the data folder belongs to this app. The
/// earlier Python version (retired) used a folder of the same name with
/// files in another format, and never wrote this file.
pub const MARKER: &str = "app-data.json";
/// The marker's content.
pub const MARKER_JSON: &str = "{\"app\": \"ImageGrouper\", \"format\": 1}\n";
/// Suffix of the folder that foreign data in [`APP_DIR`] is moved to.
pub const BACKUP_SUFFIX: &str = ".python-backup";
/// Suffix of the folder used for one start when the foreign data cannot be
/// moved aside (a file in it is held open).
pub const PENDING_SUFFIX: &str = ".pending";
/// The Tauri identifier (`app\tauri.conf.json`). Tauri keeps the WebView2
/// profile in `%LOCALAPPDATA%\<identifier>` and the window-state plugin's
/// `.window-state.json` in `%APPDATA%\<identifier>`.
pub const IDENTIFIER: &str = "local.imagegrouper";

/// The highest `-N` tried for a backup folder name.
const MAX_BACKUP_INDEX: u32 = 999;

/// The app's files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    /// The data folder.
    pub dir: PathBuf,
    /// `settings.json`.
    pub settings: PathBuf,
    /// `vectors.sqlite3`, the vector cache.
    pub cache: PathBuf,
    /// `history\`, the output journals.
    pub history: PathBuf,
    /// `crash.log`, written by the panic hook.
    pub crash_log: PathBuf,
}

impl AppPaths {
    /// The files inside `dir`.
    pub fn in_dir(dir: &Path) -> AppPaths {
        AppPaths {
            dir: dir.to_path_buf(),
            settings: dir.join("settings.json"),
            cache: dir.join("vectors.sqlite3"),
            history: dir.join("history"),
            crash_log: dir.join("crash.log"),
        }
    }

    /// The files inside [`APP_DIR`] under [`local_base`]. Touches nothing.
    pub fn resolve() -> AppPaths {
        AppPaths::in_dir(&local_base().join(APP_DIR))
    }

    /// Start-up: moves foreign data aside ([`prepare_data_dir`]) and returns
    /// the files in the data folder to use. Best effort: a failure never
    /// stops the app.
    pub fn prepare() -> AppPaths {
        AppPaths::in_dir(&prepare_data_dir(&local_base()))
    }
}

/// The local app-data folder (`SHGetKnownFolderPath(FOLDERID_LocalAppData)`
/// through `dirs`), then `%LOCALAPPDATA%`, then the temp folder.
pub fn local_base() -> PathBuf {
    dirs::data_local_dir()
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir)
}

/// One step of the data-folder start-up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataAction {
    /// Rename the folder `from` to `to`.
    Rename {
        /// The folder to rename.
        from: PathBuf,
        /// Its new path (which does not exist).
        to: PathBuf,
    },
    /// Create the folder if it is missing and write [`MARKER`] into it.
    WriteMarker {
        /// The data folder.
        dir: PathBuf,
    },
}

/// The steps that bring `<base>\ImageGrouper` into shape, given which paths
/// exist (pure, for the tests):
///
/// 1. `<base>\ImageGrouper` without [`MARKER`] holds foreign (Python) data:
///    rename it to `ImageGrouper.python-backup`, or `…-2`, `…-3`, … when
///    that exists. Nothing is deleted. When no backup name up to `-999` is
///    free, the plan is empty and the folder is left alone.
/// 2. Write the marker unless the folder already has it.
pub fn plan_data_dir(base: &Path, exists: &dyn Fn(&Path) -> bool) -> Vec<DataAction> {
    let new = base.join(APP_DIR);
    let mut actions = Vec::new();
    if exists(&new) && exists(&new.join(MARKER)) {
        return actions;
    }
    if exists(&new) {
        let Some(to) = free_backup(base, exists) else {
            return actions;
        };
        actions.push(DataAction::Rename {
            from: new.clone(),
            to,
        });
    }
    actions.push(DataAction::WriteMarker { dir: new });
    actions
}

/// The first backup folder name under `base` that does not exist.
fn free_backup(base: &Path, exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let first = base.join(format!("{APP_DIR}{BACKUP_SUFFIX}"));
    if !exists(&first) {
        return Some(first);
    }
    (2..=MAX_BACKUP_INDEX)
        .map(|n| base.join(format!("{APP_DIR}{BACKUP_SUFFIX}-{n}")))
        .find(|p| !exists(p))
}

/// Runs [`plan_data_dir`] on the disk under `base` and returns the data
/// folder to use. Best effort, never deletes anything. When the foreign
/// data cannot be moved aside (the rename fails, or no backup name is
/// free), it stays untouched and this start uses `<base>\ImageGrouper.pending`
/// (with its own marker); the next start tries the move again.
pub fn prepare_data_dir(base: &Path) -> PathBuf {
    let new = base.join(APP_DIR);
    let pending = base.join(format!("{APP_DIR}{PENDING_SUFFIX}"));
    let plan = plan_data_dir(base, &|p: &Path| p.exists());
    if plan.is_empty() && !new.join(MARKER).exists() {
        write_marker(&pending);
        return pending;
    }
    for action in plan {
        match action {
            DataAction::Rename { from, to } => {
                if fs::rename(&from, &to).is_err() {
                    write_marker(&pending);
                    return pending;
                }
            }
            DataAction::WriteMarker { dir } => write_marker(&dir),
        }
    }
    new
}

fn write_marker(dir: &Path) {
    let marker = dir.join(MARKER);
    if fs::create_dir_all(dir).is_ok() && !marker.exists() {
        let _ = fs::write(&marker, MARKER_JSON);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn file_names() {
        let p = AppPaths::in_dir(Path::new(r"C:\x\ImageGrouper"));
        assert_eq!(p.settings, Path::new(r"C:\x\ImageGrouper\settings.json"));
        assert_eq!(p.cache, Path::new(r"C:\x\ImageGrouper\vectors.sqlite3"));
        assert_eq!(p.history, Path::new(r"C:\x\ImageGrouper\history"));
        assert_eq!(p.crash_log, Path::new(r"C:\x\ImageGrouper\crash.log"));
        assert!(
            AppPaths::resolve()
                .settings
                .ends_with(r"ImageGrouper\settings.json")
        );
    }

    #[test]
    fn identifier_matches_tauri_conf() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(conf["identifier"], IDENTIFIER);
    }

    #[test]
    fn marker_is_the_agreed_json() {
        let v: serde_json::Value = serde_json::from_str(MARKER_JSON).unwrap();
        assert_eq!(v, serde_json::json!({"app": "ImageGrouper", "format": 1}));
    }

    /// A pure `exists` over a set of relative paths under `base`.
    fn plan_with(existing: &[&str]) -> Vec<DataAction> {
        let base = Path::new(r"C:\base");
        let set: HashSet<PathBuf> = existing.iter().map(|p| base.join(p)).collect();
        plan_data_dir(base, &|p: &Path| set.contains(p))
    }

    fn rename(from: &str, to: &str) -> DataAction {
        DataAction::Rename {
            from: Path::new(r"C:\base").join(from),
            to: Path::new(r"C:\base").join(to),
        }
    }

    fn marker() -> DataAction {
        DataAction::WriteMarker {
            dir: Path::new(r"C:\base\ImageGrouper").to_path_buf(),
        }
    }

    #[test]
    fn plan_fresh_install_writes_the_marker_only() {
        assert_eq!(plan_with(&[]), vec![marker()]);
    }

    #[test]
    fn plan_own_folder_with_marker_does_nothing() {
        assert_eq!(
            plan_with(&["ImageGrouper", r"ImageGrouper\app-data.json"]),
            vec![]
        );
    }

    #[test]
    fn plan_backs_up_foreign_data() {
        assert_eq!(
            plan_with(&["ImageGrouper"]),
            vec![
                rename("ImageGrouper", "ImageGrouper.python-backup"),
                marker()
            ]
        );
    }

    #[test]
    fn plan_picks_the_next_free_backup_name() {
        assert_eq!(
            plan_with(&[
                "ImageGrouper",
                "ImageGrouper.python-backup",
                "ImageGrouper.python-backup-2",
            ]),
            vec![
                rename("ImageGrouper", "ImageGrouper.python-backup-3"),
                marker()
            ]
        );
    }

    #[test]
    fn plan_without_a_free_backup_name_leaves_everything() {
        let base = Path::new(r"C:\base");
        let marker_path = base.join(APP_DIR).join(MARKER);
        let plan = plan_data_dir(base, &|p: &Path| p != marker_path.as_path());
        assert_eq!(plan, vec![]);
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn prepare_on_disk_backs_up_python_data() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        write(&base.join(r"ImageGrouper\settings.json"), "python");
        write(&base.join(r"ImageGrouper.python-backup\x.txt"), "older");

        let dir = prepare_data_dir(base);

        assert_eq!(dir, base.join("ImageGrouper"));
        assert_eq!(read(&dir.join(MARKER)), MARKER_JSON);
        assert!(!dir.join("settings.json").exists());
        assert_eq!(
            read(&base.join(r"ImageGrouper.python-backup-2\settings.json")),
            "python"
        );
        assert_eq!(
            read(&base.join(r"ImageGrouper.python-backup\x.txt")),
            "older"
        );

        // A second start changes nothing.
        let before = listing(base);
        assert_eq!(prepare_data_dir(base), dir);
        assert_eq!(listing(base), before);
    }

    #[test]
    fn prepare_on_disk_fresh_install_creates_the_folder_and_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = prepare_data_dir(tmp.path());
        assert_eq!(read(&dir.join(MARKER)), MARKER_JSON);
        assert_eq!(
            listing(tmp.path()),
            vec![
                "ImageGrouper".to_string(),
                r"ImageGrouper\app-data.json".to_string(),
            ]
        );
    }

    #[test]
    fn prepare_on_disk_keeps_own_data() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        write(&base.join(r"ImageGrouper\app-data.json"), "custom");
        write(&base.join(r"ImageGrouper\settings.json"), "mine");
        let before = listing(base);
        assert_eq!(prepare_data_dir(base), base.join("ImageGrouper"));
        assert_eq!(listing(base), before);
        assert_eq!(read(&base.join(r"ImageGrouper\app-data.json")), "custom");
    }

    #[test]
    fn prepare_on_disk_a_failed_backup_leaves_the_foreign_data_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        write(&base.join(r"ImageGrouper\settings.json"), "python");
        // A file held open without sharing makes the folder rename fail.
        let held = base.join(r"ImageGrouper\settings.json");
        let handle = open_exclusive(&held);
        let dir = prepare_data_dir(base);
        drop(handle);
        assert!(
            !base.join("ImageGrouper.python-backup").exists(),
            "the rename was expected to fail"
        );
        // Nothing moved, no marker in the foreign folder, and this start
        // uses the pending folder.
        assert_eq!(dir, base.join("ImageGrouper.pending"));
        assert_eq!(read(&dir.join(MARKER)), MARKER_JSON);
        assert!(!base.join("ImageGrouper").join(MARKER).exists());
        assert_eq!(read(&held), "python");

        // The next start, with the file closed, completes the move.
        assert_eq!(prepare_data_dir(base), base.join("ImageGrouper"));
        assert_eq!(
            read(&base.join(r"ImageGrouper.python-backup\settings.json")),
            "python"
        );
    }

    #[test]
    fn prepare_on_disk_without_a_free_backup_name_uses_the_pending_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        write(&base.join(r"ImageGrouper\settings.json"), "python");
        fs::create_dir(base.join("ImageGrouper.python-backup")).unwrap();
        for n in 2..=MAX_BACKUP_INDEX {
            fs::create_dir(base.join(format!("ImageGrouper.python-backup-{n}"))).unwrap();
        }
        let dir = prepare_data_dir(base);
        assert_eq!(dir, base.join("ImageGrouper.pending"));
        assert!(!base.join("ImageGrouper").join(MARKER).exists());
        assert_eq!(read(&base.join(r"ImageGrouper\settings.json")), "python");
    }

    /// Opens a file with no sharing, so its folder cannot be renamed.
    fn open_exclusive(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap()
    }

    /// Every path under `base`, relative, sorted.
    fn listing(base: &Path) -> Vec<String> {
        fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
            for e in fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                out.push(p.strip_prefix(base).unwrap().display().to_string());
                if p.is_dir() {
                    walk(base, &p, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(base, base, &mut out);
        out.sort();
        out
    }
}
