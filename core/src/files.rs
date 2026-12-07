//! The file table of a finished analysis: one record per image with a
//! vector. The id of a file is its index here and in the [`crate::vector::Store`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::FileId;
use crate::fsops::path_key;

/// One image of an analysis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRecord {
    /// Unique within one analysis.
    pub id: FileId,
    /// The full path now (changes after a move or an in-place output, and
    /// after an undo). No `\\?\` prefix.
    pub path: PathBuf,
    /// The scanned folder the file was found under.
    pub root: PathBuf,
    /// Bytes.
    pub size: u64,
    /// Modification time, ns since the Unix epoch.
    pub mtime_ns: i64,
    /// Pixels.
    pub width: u32,
    /// Pixels.
    pub height: u32,
    /// "JPEG", "PNG", …
    pub format: String,
}

impl FileRecord {
    /// The file name now.
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// The containing folder now.
    pub fn folder(&self) -> String {
        self.path
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Modification time in Unix epoch milliseconds (`FileEntry.modified`).
    pub fn modified_ms(&self) -> i64 {
        self.mtime_ns.div_euclid(1_000_000)
    }

    /// The extension with its dot, as it is (`".JPG"`), or `""`.
    pub fn ext(&self) -> String {
        self.path
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default()
    }
}

/// The files of an analysis, by id, with a lookup by path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileTable {
    files: Vec<FileRecord>,
    by_key: HashMap<String, FileId>,
}

impl FileTable {
    /// A table from records; their ids are reassigned to their index.
    pub fn new(records: Vec<FileRecord>) -> FileTable {
        let mut t = FileTable::default();
        for mut r in records {
            r.id = t.files.len() as FileId;
            t.by_key.insert(path_key(&r.path), r.id);
            t.files.push(r);
        }
        t
    }

    /// Number of files.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The record of a file.
    pub fn get(&self, id: FileId) -> Option<&FileRecord> {
        self.files.get(id as usize)
    }

    /// Every record, by id.
    pub fn iter(&self) -> impl Iterator<Item = &FileRecord> {
        self.files.iter()
    }

    /// The file at `path` now (case-insensitive), if any.
    pub fn id_by_path(&self, path: &Path) -> Option<FileId> {
        self.by_key.get(&path_key(path)).copied()
    }

    /// Records that a file is now at `path` (after a move, an in-place
    /// output or an undo). Returns false for an unknown id.
    pub fn set_path(&mut self, id: FileId, path: PathBuf) -> bool {
        let Some(r) = self.files.get_mut(id as usize) else {
            return false;
        };
        let old = path_key(&r.path);
        if self.by_key.get(&old) == Some(&id) {
            self.by_key.remove(&old);
        }
        self.by_key.insert(path_key(&path), id);
        r.path = path;
        true
    }

    /// Applies moves `(from, to)` in order, for the files that are at `from`
    /// now (the result of an undo). Returns the ids that moved.
    pub fn apply_moves(&mut self, moves: &[(PathBuf, PathBuf)]) -> Vec<FileId> {
        let mut out = Vec::new();
        for (from, to) in moves {
            if let Some(id) = self.id_by_path(from) {
                self.set_path(id, to.clone());
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        out
    }

    /// The sort and comparison key of a file's path (case-insensitive).
    pub fn path_key(&self, id: FileId) -> String {
        self.get(id).map(|r| path_key(&r.path)).unwrap_or_default()
    }

    /// The extension of a file with its dot (`".jpg"`), or `""`.
    pub fn ext(&self, id: FileId) -> String {
        self.get(id).map(FileRecord::ext).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(path: &str) -> FileRecord {
        FileRecord {
            id: 99,
            path: PathBuf::from(path),
            root: PathBuf::from("C:\\r"),
            size: 1,
            mtime_ns: 1_700_000_000_123_456_789,
            width: 2,
            height: 3,
            format: "JPEG".into(),
        }
    }

    #[test]
    fn table_ids_paths_and_moves() {
        let mut t = FileTable::new(vec![rec("C:\\r\\a.JPG"), rec("C:\\r\\sub\\b.png")]);
        assert_eq!(t.len(), 2);
        assert_eq!(t.get(1).unwrap().id, 1);
        assert_eq!(t.get(0).unwrap().name(), "a.JPG");
        assert_eq!(t.get(1).unwrap().folder(), "C:\\r\\sub");
        assert_eq!(t.ext(0), ".JPG");
        assert_eq!(t.get(0).unwrap().modified_ms(), 1_700_000_000_123);
        assert_eq!(t.id_by_path(Path::new("c:\\R\\A.jpg")), Some(0));
        assert!(t.set_path(0, PathBuf::from("C:\\out\\1_1.JPG")));
        assert_eq!(t.id_by_path(Path::new("C:\\r\\a.JPG")), None);
        assert_eq!(t.id_by_path(Path::new("C:\\out\\1_1.jpg")), Some(0));
        let moved = t.apply_moves(&[
            (
                PathBuf::from("C:\\out\\1_1.JPG"),
                PathBuf::from("C:\\r\\tmp"),
            ),
            (PathBuf::from("C:\\r\\tmp"), PathBuf::from("C:\\r\\a.JPG")),
            (PathBuf::from("C:\\nothing"), PathBuf::from("C:\\x")),
        ]);
        assert_eq!(moved, vec![0]);
        assert_eq!(t.get(0).unwrap().path, PathBuf::from("C:\\r\\a.JPG"));
        assert!(!t.set_path(7, PathBuf::new()));
    }
}
