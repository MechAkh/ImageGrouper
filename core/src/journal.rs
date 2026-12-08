//! The output history: one journal file per operation, and the undo.
//!
//! `<history>\<opId>.jsonl`. Line 1 is the header (format version, op id,
//! mode, time, destination, source folders); then one line per completed
//! step, written and flushed before the next step runs, so a crash or a
//! kill leaves a journal that describes exactly what was done:
//!
//! ```text
//! {"kind":"mkdir","path":…}
//! {"kind":"copy","fileId":…,"from":…,"to":…,"size":…,"mtime":…}
//! {"kind":"move","fileId":…,"from":…,"to":…,"size":…,"mtime":…,"hop":true?}
//! {"kind":"undone","index":…}        (appended by an undo)
//! ```
//!
//! `size` and `mtime` (ns) are those of the file at `to` right after the
//! step. `hop` marks a move into a temporary name (and the move that puts a
//! parked file back): such moves are reversed like any other, but they do
//! not count as files of the operation. A torn last line is ignored; any
//! other line that does not parse makes the file `*.corrupt`, and it is
//! ignored.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::FileId;
use crate::fsops;
use crate::model::OutputMode;

/// The journal format version.
pub const FORMAT: u64 = 1;
/// Journals kept; older ones are deleted.
pub const MAX_ENTRIES: usize = 50;
/// Journal file extension.
const EXT: &str = "jsonl";

/// One record of a journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    /// A folder the operation created.
    Mkdir {
        /// The folder.
        path: PathBuf,
    },
    /// A copy.
    Copy {
        /// The file (of the analysis that ran the output).
        file_id: FileId,
        /// The original.
        from: PathBuf,
        /// The copy.
        to: PathBuf,
        /// Size of the copy right after the step.
        size: u64,
        /// Mtime (ns) of the copy right after the step.
        mtime: i64,
    },
    /// A move or rename.
    Move {
        /// The file.
        file_id: FileId,
        /// Where it was.
        from: PathBuf,
        /// Where it went.
        to: PathBuf,
        /// Size at `to` right after the step.
        size: u64,
        /// Mtime (ns) at `to` right after the step.
        mtime: i64,
        /// A move into (or back out of) a temporary name.
        hop: bool,
    },
}

/// The header of a journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// The operation id.
    pub op_id: u64,
    /// The mode.
    pub mode: OutputMode,
    /// Unix epoch milliseconds.
    pub time_ms: i64,
    /// Copy and move: the destination.
    pub destination: Option<PathBuf>,
    /// The source folders.
    pub folders: Vec<PathBuf>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn record_json(r: &Record) -> Value {
    match r {
        Record::Mkdir { path } => json!({"kind": "mkdir", "path": path_str(path)}),
        Record::Copy {
            file_id,
            from,
            to,
            size,
            mtime,
        } => json!({"kind": "copy", "fileId": file_id, "from": path_str(from),
            "to": path_str(to), "size": size, "mtime": mtime}),
        Record::Move {
            file_id,
            from,
            to,
            size,
            mtime,
            hop,
        } => {
            let mut v = json!({"kind": "move", "fileId": file_id, "from": path_str(from),
                "to": path_str(to), "size": size, "mtime": mtime});
            if *hop {
                v["hop"] = Value::Bool(true);
            }
            v
        }
    }
}

enum Line {
    Header(Header),
    Record(Record),
    Undone(usize),
}

fn parse_line(text: &str) -> Option<Line> {
    let v: Value = serde_json::from_str(text).ok()?;
    let o = v.as_object()?;
    let s = |k: &str| o.get(k).and_then(Value::as_str);
    let p = |k: &str| s(k).map(PathBuf::from);
    let u = |k: &str| o.get(k).and_then(Value::as_u64);
    let i = |k: &str| o.get(k).and_then(Value::as_i64);
    match s("kind")? {
        "header" => {
            if u("format")? != FORMAT {
                return None;
            }
            let destination = match o.get("destination")? {
                Value::Null => None,
                Value::String(d) => Some(PathBuf::from(d)),
                _ => return None,
            };
            let folders = o
                .get("folders")?
                .as_array()?
                .iter()
                .map(|f| f.as_str().map(PathBuf::from))
                .collect::<Option<Vec<_>>>()?;
            Some(Line::Header(Header {
                op_id: u("opId")?,
                mode: OutputMode::parse(s("mode")?)?,
                time_ms: i("time")?,
                destination,
                folders,
            }))
        }
        "mkdir" => Some(Line::Record(Record::Mkdir { path: p("path")? })),
        "copy" => Some(Line::Record(Record::Copy {
            file_id: u32::try_from(u("fileId")?).ok()?,
            from: p("from")?,
            to: p("to")?,
            size: u("size")?,
            mtime: i("mtime")?,
        })),
        "move" => Some(Line::Record(Record::Move {
            file_id: u32::try_from(u("fileId")?).ok()?,
            from: p("from")?,
            to: p("to")?,
            size: u("size")?,
            mtime: i("mtime")?,
            hop: match o.get("hop") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return None,
            },
        })),
        "undone" => Some(Line::Undone(usize::try_from(u("index")?).ok()?)),
        _ => None,
    }
}

/// Writes the journal of one running operation.
pub struct JournalWriter {
    file: File,
    path: PathBuf,
    header: Header,
    count: usize,
}

impl JournalWriter {
    /// The operation id.
    pub fn op_id(&self) -> u64 {
        self.header.op_id
    }

    /// The header.
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// The journal file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one record at once (one write of the whole line, then a
    /// flush). Returns its index.
    pub fn record(&mut self, r: &Record) -> io::Result<usize> {
        let mut line = record_json(r).to_string();
        line.push('\n');
        self.file.write_all(line.as_bytes())?;
        self.file.flush()?;
        self.count += 1;
        Ok(self.count - 1)
    }
}

/// A journal as read from disk.
#[derive(Clone, Debug)]
pub struct Journal {
    /// The header.
    pub header: Header,
    /// The records, in the order they were written.
    pub records: Vec<Record>,
    /// Indexes of records an undo has reversed.
    pub undone: HashSet<usize>,
    path: PathBuf,
    /// Bytes of the well-formed part (a torn tail is cut before appending).
    good_len: u64,
    /// The well-formed part does not end with a newline.
    needs_newline: bool,
}

impl Journal {
    /// Reads a journal. `None` when it does not parse.
    pub fn read(path: &Path) -> Option<Journal> {
        let bytes = fs::read(path).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        let mut header = None;
        let mut records = Vec::new();
        let mut undone = HashSet::new();
        let mut good_len = 0u64;
        let mut needs_newline = false;
        let mut offset = 0usize;
        let parts: Vec<&str> = text.split('\n').collect();
        let last = parts.len() - 1;
        for (k, line) in parts.iter().enumerate() {
            let end = offset + line.len() + usize::from(k < last);
            let parsed = if line.trim().is_empty() {
                None
            } else {
                parse_line(line.trim_end_matches('\r'))
            };
            match parsed {
                None if line.trim().is_empty() => {
                    if k < last {
                        good_len = end as u64;
                    }
                }
                None if k == last => break, // a torn last line
                None => return None,
                Some(Line::Header(h)) if header.is_none() && k == 0 => header = Some(h),
                Some(Line::Header(_)) => return None,
                Some(_) if header.is_none() => return None,
                Some(Line::Record(r)) => records.push(r),
                Some(Line::Undone(i)) => {
                    undone.insert(i);
                }
            }
            if !line.trim().is_empty() {
                good_len = end as u64;
                needs_newline = k == last;
            }
            offset = end;
        }
        Some(Journal {
            header: header?,
            records,
            undone,
            path: path.to_path_buf(),
            good_len,
            needs_newline,
        })
    }

    /// Ids of the files of the operation: those with a copy or a move that
    /// is not a hop.
    fn counted_files(&self) -> HashSet<FileId> {
        self.records
            .iter()
            .filter_map(|r| match r {
                Record::Copy { file_id, .. } => Some(*file_id),
                Record::Move {
                    file_id,
                    hop: false,
                    ..
                } => Some(*file_id),
                _ => None,
            })
            .collect()
    }

    /// Files it copied, moved or renamed.
    pub fn files(&self) -> usize {
        self.counted_files().len()
    }

    /// Of those, files with a record an undo has not reversed.
    pub fn remaining(&self) -> usize {
        let counted = self.counted_files();
        let mut left: HashSet<FileId> = HashSet::new();
        for (i, r) in self.records.iter().enumerate() {
            let id = match r {
                Record::Copy { file_id, .. } | Record::Move { file_id, .. } => *file_id,
                Record::Mkdir { .. } => continue,
            };
            if counted.contains(&id) && !self.undone.contains(&i) {
                left.insert(id);
            }
        }
        left.len()
    }

    /// Opens the file to append `undone` lines, cutting a torn tail first.
    fn appender(&mut self) -> io::Result<File> {
        let mut f = OpenOptions::new().write(true).open(&self.path)?;
        f.set_len(self.good_len)?;
        use std::io::Seek;
        f.seek(io::SeekFrom::End(0))?;
        if self.needs_newline {
            f.write_all(b"\n")?;
            self.needs_newline = false;
        }
        Ok(f)
    }
}

/// `HistoryEntry`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    /// The operation id.
    pub op_id: u64,
    /// The mode.
    pub mode: OutputMode,
    /// Unix epoch milliseconds.
    pub when: i64,
    /// Copy and move: the destination; in place: `None`.
    pub destination: Option<PathBuf>,
    /// The source folders.
    pub folders: Vec<PathBuf>,
    /// Files it copied, moved or renamed.
    pub files: usize,
    /// Of those, files an undo has not yet put back.
    pub remaining: usize,
    /// True for the newest entry with `remaining > 0` only.
    pub can_undo: bool,
}

/// `UndoReport`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UndoReport {
    /// The operation.
    pub op_id: u64,
    /// Its mode.
    pub mode: OutputMode,
    /// Move and in place: files back at their original path.
    pub restored: usize,
    /// Copy: copies removed.
    pub removed: usize,
    /// Left as they are, with the reason.
    pub refused: Vec<(PathBuf, String)>,
    /// Errors.
    pub failed: Vec<(PathBuf, String)>,
    /// Files of this operation still not undone.
    pub remaining: usize,
    /// The moves it reversed, as `(where the file was, where it is now)`,
    /// in the order they ran: apply them in order to the file table
    /// ([`crate::files::FileTable::apply_moves`]).
    pub reversed: Vec<(PathBuf, PathBuf)>,
    /// The file ids (of the analysis that ran the output) this undo put
    /// back: moved files restored, copies removed.
    pub put_back: Vec<FileId>,
}

/// The history folder.
pub struct History {
    dir: PathBuf,
    last_id: u64,
}

impl History {
    /// Opens (and creates) the history folder and prunes it.
    pub fn open(dir: &Path) -> History {
        let _ = fs::create_dir_all(dir);
        let h = History {
            dir: dir.to_path_buf(),
            last_id: 0,
        };
        h.prune();
        h
    }

    /// The folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn journal_files(&self) -> Vec<(u64, PathBuf)> {
        let Ok(rd) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out: Vec<(u64, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if p.extension().and_then(|x| x.to_str()) != Some(EXT) {
                    return None;
                }
                let id = p.file_stem()?.to_str()?.parse::<u64>().ok()?;
                Some((id, p))
            })
            .collect();
        out.sort_by_key(|f| std::cmp::Reverse(f.0));
        out
    }

    /// The journals that parse, newest first. A file that does not parse is
    /// renamed `*.corrupt`.
    fn journals(&self) -> Vec<Journal> {
        let mut out = Vec::new();
        for (_, p) in self.journal_files().into_iter().take(MAX_ENTRIES) {
            match Journal::read(&p) {
                Some(j) => out.push(j),
                None => {
                    let mut bad = p.as_os_str().to_owned();
                    bad.push(".corrupt");
                    let _ = fs::rename(&p, PathBuf::from(bad));
                }
            }
        }
        out
    }

    /// Starts the journal of a new operation (its header is written at
    /// once), then prunes to the newest [`MAX_ENTRIES`].
    pub fn begin(
        &mut self,
        mode: OutputMode,
        destination: Option<&Path>,
        folders: &[PathBuf],
    ) -> io::Result<JournalWriter> {
        fs::create_dir_all(&self.dir)?;
        let newest = self.journal_files().first().map_or(0, |f| f.0);
        let mut op_id = (now_ms().max(0) as u64)
            .saturating_mul(1000)
            .max(newest + 1)
            .max(self.last_id + 1);
        let (file, path) = loop {
            let path = self.dir.join(format!("{op_id}.{EXT}"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(f) => break (f, path),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => op_id += 1,
                Err(e) => return Err(e),
            }
        };
        self.last_id = op_id;
        let header = Header {
            op_id,
            mode,
            time_ms: now_ms(),
            destination: destination.map(Path::to_path_buf),
            folders: folders.to_vec(),
        };
        let mut w = JournalWriter {
            file,
            path,
            header: header.clone(),
            count: 0,
        };
        let line = json!({"kind": "header", "format": FORMAT, "opId": op_id,
            "mode": mode.as_str(), "time": header.time_ms,
            "destination": header.destination.as_deref().map(path_str),
            "folders": header.folders.iter().map(|f| path_str(f)).collect::<Vec<_>>()});
        w.file.write_all(format!("{line}\n").as_bytes())?;
        w.file.flush()?;
        self.prune();
        Ok(w)
    }

    /// Deletes all but the newest [`MAX_ENTRIES`] journals (journal files
    /// only).
    pub fn prune(&self) {
        for (_, p) in self.journal_files().into_iter().skip(MAX_ENTRIES) {
            let _ = fs::remove_file(p);
        }
    }

    /// The entries, newest first, at most [`MAX_ENTRIES`].
    pub fn entries(&self) -> Vec<HistoryEntry> {
        let mut first_open = true;
        self.journals()
            .iter()
            .map(|j| {
                let remaining = j.remaining();
                let can_undo = first_open && remaining > 0;
                if can_undo {
                    first_open = false;
                }
                HistoryEntry {
                    op_id: j.header.op_id,
                    mode: j.header.mode,
                    when: j.header.time_ms,
                    destination: j.header.destination.clone(),
                    folders: j.header.folders.clone(),
                    files: j.files(),
                    remaining,
                    can_undo,
                }
            })
            .collect()
    }

    /// Operations that can still be undone (`historyDepth`).
    pub fn depth(&self) -> usize {
        self.journals().iter().filter(|j| j.remaining() > 0).count()
    }

    /// Forgets every entry (the files on disk are not touched).
    pub fn clear(&self) {
        for (_, p) in self.journal_files() {
            let _ = fs::remove_file(p);
        }
    }

    /// Undoes the newest operation that has files left to undo.
    pub fn undo_latest(&mut self) -> Result<UndoReport, String> {
        let Some(mut j) = self.journals().into_iter().find(|j| j.remaining() > 0) else {
            return Err("There is no output to undo.".into());
        };
        let mut out = j.appender().map_err(|e| e.to_string())?;
        let counted = j.counted_files();
        let mut first_index: HashMap<FileId, usize> = HashMap::new();
        for (i, r) in j.records.iter().enumerate() {
            if let Record::Copy { file_id, .. } | Record::Move { file_id, .. } = r {
                first_index.entry(*file_id).or_insert(i);
            }
        }
        let mut rep = UndoReport {
            op_id: j.header.op_id,
            mode: j.header.mode,
            ..UndoReport::default()
        };
        let mut stopped: HashSet<FileId> = HashSet::new();
        let mark = |out: &mut File, j: &mut Journal, i: usize| -> io::Result<()> {
            out.write_all(format!("{}\n", json!({"kind": "undone", "index": i})).as_bytes())?;
            out.flush()?;
            j.undone.insert(i);
            Ok(())
        };
        for i in (0..j.records.len()).rev() {
            if j.undone.contains(&i) {
                continue;
            }
            let r = j.records[i].clone();
            match r {
                Record::Mkdir { path } => {
                    if fsops::remove_dir_if_empty(&path) {
                        mark(&mut out, &mut j, i).map_err(|e| e.to_string())?;
                    }
                }
                Record::Move {
                    file_id,
                    from,
                    to,
                    size,
                    mtime,
                    hop,
                } => {
                    if !counted.contains(&file_id) || stopped.contains(&file_id) {
                        continue;
                    }
                    let mut from = from;
                    let refuse = match fsops::file_stat(&to) {
                        None => Some("not found"),
                        Some(s) if s != (size, mtime) => Some("changed since"),
                        _ if fsops::exists(&from)
                            && hop
                            && first_index.get(&file_id) == Some(&i) =>
                        {
                            // A file parked under a temporary name never
                            // stays there: it takes the first free " (n)"
                            // name next to its original path.
                            let free = (2..10_000)
                                .map(|n| crate::plan::with_suffix(&from, n))
                                .find(|p| !fsops::exists(p));
                            if let Some(p) = free {
                                rep.refused.push((
                                    from.clone(),
                                    format!(
                                        "the original path is taken; restored as {}",
                                        p.display()
                                    ),
                                ));
                                from = p;
                                None
                            } else {
                                Some("the original path is taken")
                            }
                        }
                        _ if fsops::exists(&from) => Some("the original path is taken"),
                        _ => None,
                    };
                    if let Some(why) = refuse {
                        rep.refused.push((to, why.into()));
                        stopped.insert(file_id);
                        continue;
                    }
                    let res = fsops::ensure_parent(&from)
                        .and_then(|()| fsops::move_no_replace(&to, &from));
                    match res {
                        Ok(()) => {
                            mark(&mut out, &mut j, i).map_err(|e| e.to_string())?;
                            rep.reversed.push((to, from));
                            if first_index.get(&file_id) == Some(&i) {
                                rep.restored += 1;
                                rep.put_back.push(file_id);
                            }
                        }
                        Err(e) => {
                            rep.failed.push((to.clone(), fsops::error_text(&e, &from)));
                            stopped.insert(file_id);
                        }
                    }
                }
                Record::Copy {
                    file_id,
                    from,
                    to,
                    size,
                    mtime,
                } => {
                    if stopped.contains(&file_id) {
                        continue;
                    }
                    let refuse = match (fsops::file_stat(&to), fsops::file_stat(&from)) {
                        (None, _) => Some("not found"),
                        (Some(s), _) if s != (size, mtime) => Some("changed since"),
                        (_, None) => Some("the original is gone"),
                        (_, Some(o)) if o.0 != size => Some("changed since"),
                        _ => None,
                    };
                    if let Some(why) = refuse {
                        rep.refused.push((to, why.into()));
                        stopped.insert(file_id);
                        continue;
                    }
                    match fsops::remove_own_file(&to) {
                        Ok(()) => {
                            mark(&mut out, &mut j, i).map_err(|e| e.to_string())?;
                            rep.removed += 1;
                            rep.put_back.push(file_id);
                        }
                        Err(e) => {
                            rep.failed.push((to.clone(), e.to_string()));
                            stopped.insert(file_id);
                        }
                    }
                }
            }
        }
        rep.remaining = j.remaining();
        Ok(rep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mv(id: FileId, from: &str, to: &str, hop: bool) -> Record {
        Record::Move {
            file_id: id,
            from: PathBuf::from(from),
            to: PathBuf::from(to),
            size: 3,
            mtime: 4,
            hop,
        }
    }

    #[test]
    fn write_read_round_trip_and_ids_increase() {
        let d = tempfile::tempdir().unwrap();
        let mut h = History::open(d.path());
        let mut w = h
            .begin(OutputMode::InPlace, None, &[PathBuf::from("C:\\s")])
            .unwrap();
        let recs = vec![
            Record::Mkdir {
                path: PathBuf::from("C:\\s\\g"),
            },
            mv(1, "C:\\s\\a.jpg", "C:\\s\\.t.igtmp.jpg", true),
            mv(2, "C:\\s\\b.jpg", "C:\\s\\a.jpg", false),
            mv(1, "C:\\s\\.t.igtmp.jpg", "C:\\s\\b.jpg", false),
            Record::Copy {
                file_id: 3,
                from: PathBuf::from("C:\\s\\c.jpg"),
                to: PathBuf::from("D:\\o\\c.jpg"),
                size: 9,
                mtime: -2,
            },
        ];
        for r in &recs {
            w.record(r).unwrap();
        }
        let j = Journal::read(w.path()).unwrap();
        assert_eq!(j.records, recs);
        assert_eq!(j.header.mode, OutputMode::InPlace);
        assert_eq!(j.header.folders, vec![PathBuf::from("C:\\s")]);
        assert_eq!(j.files(), 3);
        assert_eq!(j.remaining(), 3);
        let first = w.op_id();
        drop(w);
        let w2 = h
            .begin(OutputMode::Copy, Some(Path::new("D:\\o")), &[])
            .unwrap();
        assert!(w2.op_id() > first);
        // A new History (a restart) still issues larger ids.
        let mut h2 = History::open(d.path());
        let w3 = h2.begin(OutputMode::Move, None, &[]).unwrap();
        assert!(w3.op_id() > w2.op_id());
        let e = h2.entries();
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].op_id, w3.op_id());
        assert_eq!(e[2].files, 3);
        assert!(
            e[2].can_undo && !e[0].can_undo,
            "the newest with files left"
        );
    }

    #[test]
    fn test_journal_with_a_torn_last_line() {
        let d = tempfile::tempdir().unwrap();
        let mut h = History::open(d.path());
        let mut w = h.begin(OutputMode::Move, None, &[]).unwrap();
        w.record(&mv(1, "C:\\a", "C:\\b", false)).unwrap();
        let p = w.path().to_path_buf();
        drop(w);
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"{\"kind\":\"move\",\"fileId\":2,\"fr")
            .unwrap();
        drop(f);
        let j = Journal::read(&p).unwrap();
        assert_eq!(j.records.len(), 1, "the torn line is ignored");
        assert_eq!(h.entries().len(), 1);
        // A bad line in the middle makes the file corrupt.
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"\n{\"kind\":\"mkdir\",\"path\":\"C:\\\\x\"}\n")
            .unwrap();
        drop(f);
        assert!(Journal::read(&p).is_none());
        assert!(h.entries().is_empty());
        let mut bad = p.as_os_str().to_owned();
        bad.push(".corrupt");
        assert!(PathBuf::from(bad).exists());
    }

    #[test]
    fn prune_keeps_the_newest_fifty_and_clear_forgets() {
        let d = tempfile::tempdir().unwrap();
        let mut h = History::open(d.path());
        let mut ids = Vec::new();
        for _ in 0..55 {
            let mut w = h.begin(OutputMode::Copy, None, &[]).unwrap();
            w.record(&mv(1, "C:\\a", "C:\\b", false)).unwrap();
            ids.push(w.op_id());
        }
        fs::write(d.path().join("notes.txt"), "keep").unwrap();
        let e = h.entries();
        assert_eq!(e.len(), MAX_ENTRIES);
        assert_eq!(e[0].op_id, *ids.last().unwrap());
        assert_eq!(e[49].op_id, ids[5]);
        h.clear();
        assert!(h.entries().is_empty());
        assert!(d.path().join("notes.txt").exists(), "journal files only");
        assert!(h.undo_latest().is_err());
    }
}
