//! Runs an output plan: never overwrites, journals each step before the
//! next one runs, honours a cancel only between units (a chain or a cycle
//! runs to its end, so no temporary name is left behind).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::FileId;
use crate::fsops;
use crate::journal::{JournalWriter, Record};
use crate::model::OutputMode;
use crate::plan::{OutputPlan, StepKind, with_suffix};

/// `OutputReport` (without `historyDepth`, which the app adds from the
/// history).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputReport {
    /// The operation.
    pub op_id: u64,
    /// The mode.
    pub mode: OutputMode,
    /// The destination (copy and move).
    pub destination: Option<PathBuf>,
    /// Files copied, moved or renamed.
    pub done: usize,
    /// Files that already had their new name and place.
    pub unchanged: usize,
    /// Files not touched, with the reason.
    pub skipped: Vec<(FileId, String)>,
    /// Files not touched because of an error (or, rarely, put at another
    /// name than planned: the message says where).
    pub failed: Vec<(FileId, String)>,
    /// The run stopped at a cancel.
    pub cancelled: bool,
    /// Move and in place: the new path of each file that moved, for
    /// [`crate::files::FileTable::set_path`].
    pub new_paths: Vec<(FileId, PathBuf)>,
    /// The files counted in `done`, in the order they were done.
    pub done_ids: Vec<FileId>,
    /// The history could not be written: the run stopped at once.
    pub journal_error: Option<String>,
}

const WAITS: &str = "waits for a file that was not moved";

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Pending,
    Done,
    NotDone,
}

/// Runs the plan. `expected(file_id)` gives the size and mtime (ns) the
/// analysis saw; a file that differs is skipped. `progress(done, total,
/// current)` is called after each file. Errors when the plan is blocked.
pub fn execute(
    plan: &OutputPlan,
    expected: &dyn Fn(FileId) -> Option<(u64, i64)>,
    journal: &mut JournalWriter,
    progress: &dyn Fn(usize, usize, &Path),
    cancel: &AtomicBool,
) -> Result<OutputReport, String> {
    if let Some(why) = &plan.blocked {
        return Err(why.clone());
    }
    let mut rep = OutputReport {
        op_id: journal.op_id(),
        mode: plan.mode,
        destination: plan.destination.clone(),
        unchanged: plan.unchanged(),
        ..OutputReport::default()
    };
    let total = plan.steps.iter().filter(|s| !s.hop).count();

    // Folders first, each one journaled.
    for d in &plan.mkdirs {
        if fsops::exists(d) {
            continue;
        }
        if fsops::make_dir(d).is_ok()
            && let Err(e) = journal.record(&Record::Mkdir { path: d.clone() })
        {
            rep.journal_error = Some(e.to_string());
            return Ok(rep);
        }
        // A folder that cannot be made fails the steps into it.
    }

    let mut state = vec![State::Pending; plan.steps.len()];
    let mut i = 0;
    while i < plan.steps.len() {
        if cancel.load(Ordering::Relaxed) {
            rep.cancelled = true;
            break;
        }
        let unit = plan.steps[i].unit;
        while i < plan.steps.len() && plan.steps[i].unit == unit {
            let s = &plan.steps[i];
            let blocked_by = s.after.filter(|&a| state[a] != State::Done);
            let outcome: Result<(PathBuf, u64, i64), (bool, String)> = if s.rollback.is_some() {
                // Out of a temporary name: the file is ours, at s.from.
                put_back(s, blocked_by.is_some())
            } else if blocked_by.is_some() {
                Err((true, WAITS.to_string()))
            } else {
                run_step(s, expected(s.file_id))
            };
            match outcome {
                Ok((to, size, mtime)) => {
                    let rec = match s.kind {
                        StepKind::Copy => Record::Copy {
                            file_id: s.file_id,
                            from: s.from.clone(),
                            to: to.clone(),
                            size,
                            mtime,
                        },
                        StepKind::Move => Record::Move {
                            file_id: s.file_id,
                            from: s.from.clone(),
                            to: to.clone(),
                            size,
                            mtime,
                            hop: s.hop || (s.rollback.as_deref() == Some(to.as_path())),
                        },
                    };
                    if let Err(e) = journal.record(&rec) {
                        rep.journal_error = Some(e.to_string());
                        return Ok(rep);
                    }
                    state[i] = State::Done;
                    let back_home = s.rollback.as_deref() == Some(to.as_path());
                    if s.hop {
                        // Parked; the step out of the temporary name reports.
                    } else if back_home {
                        // The cycle could not close: the file is where it was.
                        rep.skipped.push((s.file_id, WAITS.to_string()));
                    } else {
                        if s.kind == StepKind::Move {
                            rep.new_paths.push((s.file_id, to.clone()));
                        }
                        if s.rollback.is_some() && to != s.to {
                            rep.failed.push((
                                s.file_id,
                                format!("its name was taken; it is now {}", to.display()),
                            ));
                        } else {
                            rep.done += 1;
                            rep.done_ids.push(s.file_id);
                        }
                    }
                    if !s.hop {
                        progress(rep.done, total, &to);
                    }
                }
                Err((skip, why)) => {
                    state[i] = State::NotDone;
                    // An empty reason: already reported by an earlier step
                    // of the same file (a park that did not happen).
                    if why.is_empty() {
                    } else if skip {
                        rep.skipped.push((s.file_id, why));
                    } else {
                        rep.failed.push((s.file_id, why));
                    }
                }
            }
            i += 1;
        }
    }
    Ok(rep)
}

impl OutputReport {
    /// The files the output wrote (IPC.md "Output modes"): those it copied,
    /// moved or renamed, and the unchanged files of `plan` (they already
    /// have their new name and place). Skipped and failed files are not.
    pub fn written_ids(&self, plan: &OutputPlan) -> Vec<FileId> {
        let mut v = self.done_ids.clone();
        v.extend(plan.files.iter().filter(|f| f.unchanged).map(|f| f.file_id));
        v
    }
}

/// One ordinary step: check the source, copy or move, verify.
fn run_step(
    s: &crate::plan::Step,
    expected: Option<(u64, i64)>,
) -> Result<(PathBuf, u64, i64), (bool, String)> {
    let Some(now) = fsops::file_stat(&s.from) else {
        return Err((true, "not found".into()));
    };
    if expected.is_some_and(|e| e != now) {
        return Err((true, "changed since the analysis".into()));
    }
    match s.kind {
        StepKind::Copy => {
            fsops::copy_no_replace(&s.from, &s.to)
                .map_err(|e| (false, fsops::error_text(&e, &s.to)))?;
            match fsops::file_stat(&s.to) {
                Some((size, mtime)) if size == now.0 => Ok((s.to.clone(), size, mtime)),
                _ => {
                    let _ = fsops::remove_own_file(&s.to);
                    Err((false, "the copy is incomplete".into()))
                }
            }
        }
        StepKind::Move => {
            fsops::move_no_replace(&s.from, &s.to)
                .map_err(|e| (false, fsops::error_text(&e, &s.to)))?;
            let (size, mtime) = fsops::file_stat(&s.to).unwrap_or(now);
            Ok((s.to.clone(), size, mtime))
        }
    }
}

/// The step out of a temporary name. To the planned target when it can
/// (`waiting` false), else back to the original path, else to the first
/// free ` (n)` name of the target: the file never stays under the
/// temporary name.
fn put_back(s: &crate::plan::Step, waiting: bool) -> Result<(PathBuf, u64, i64), (bool, String)> {
    if fsops::file_stat(&s.from).is_none() {
        // The park itself did not happen (it reported why): nothing to
        // return.
        return Err((true, String::new()));
    }
    let home = s.rollback.clone().unwrap_or_default();
    let mut tries: Vec<PathBuf> = Vec::new();
    if !waiting {
        tries.push(s.to.clone());
    }
    tries.push(home);
    let mut last = String::new();
    for t in tries {
        if fsops::exists(&t) {
            continue;
        }
        match fsops::move_no_replace(&s.from, &t) {
            Ok(()) => {
                let (size, mtime) = fsops::file_stat(&t).unwrap_or((0, 0));
                return Ok((t, size, mtime));
            }
            Err(e) => last = fsops::error_text(&e, &t),
        }
    }
    for n in 2..10_000 {
        let t = with_suffix(&s.to, n);
        if fsops::exists(&t) {
            continue;
        }
        if fsops::move_no_replace(&s.from, &t).is_ok() {
            let (size, mtime) = fsops::file_stat(&t).unwrap_or((0, 0));
            return Ok((t, size, mtime));
        }
    }
    Err((false, last))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrange::View;
    use crate::files::{FileRecord, FileTable};
    use crate::journal::History;
    use crate::plan::tests::view_of;
    use crate::plan::{OutputRequest, RealFs, plan_output};
    use std::collections::BTreeMap;
    use std::fs;
    use std::sync::atomic::AtomicUsize;

    /// Every file under `root`: relative path (as written) → contents.
    fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        if !root.exists() {
            return out;
        }
        for e in walkdir::WalkDir::new(root) {
            let e = e.unwrap();
            let rel = e
                .path()
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            if e.file_type().is_file() {
                out.insert(rel, fs::read(e.path()).unwrap());
            } else if e.file_type().is_dir() && !rel.is_empty() {
                out.insert(format!("{rel}\\"), Vec::new());
            }
        }
        out
    }

    fn write(p: &Path, body: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    /// The table of real files `(path, root)`.
    fn table(files: &[(PathBuf, PathBuf)]) -> FileTable {
        FileTable::new(
            files
                .iter()
                .map(|(p, r)| {
                    let (size, mtime_ns) = fsops::file_stat(p).unwrap();
                    FileRecord {
                        id: 0,
                        path: p.clone(),
                        root: r.clone(),
                        size,
                        mtime_ns,
                        width: 1,
                        height: 1,
                        format: "JPEG".into(),
                    }
                })
                .collect(),
        )
    }

    struct Run {
        plan: OutputPlan,
        rep: OutputReport,
    }

    #[allow(clippy::too_many_arguments)]
    fn run_with(
        t: &mut FileTable,
        view: &View,
        mode: OutputMode,
        dest: Option<&Path>,
        subfolders: bool,
        h: &mut History,
        cancel_after: Option<usize>,
        before: &dyn Fn(&OutputPlan),
    ) -> Run {
        let plan = plan_output(
            view,
            t,
            &OutputRequest {
                mode,
                destination: dest.map(Path::to_path_buf),
                subfolders,
                file_ids: None,
                seed: 99,
            },
            &RealFs,
        );
        assert_eq!(plan.blocked, None);
        before(&plan);
        let mut w = h
            .begin(mode, plan.destination.as_deref(), &plan.source_folders)
            .unwrap();
        let cancel = AtomicBool::new(false);
        let calls = AtomicUsize::new(0);
        let progress = |_d: usize, _t: usize, _p: &Path| {
            let n = calls.fetch_add(1, Ordering::Relaxed) + 1;
            if cancel_after == Some(n) {
                cancel.store(true, Ordering::Relaxed);
            }
        };
        let snapshot = t.clone();
        let expected = |id: FileId| snapshot.get(id).map(|r| (r.size, r.mtime_ns));
        let rep = execute(&plan, &expected, &mut w, &progress, &cancel).unwrap();
        assert_eq!(rep.journal_error, None);
        for (id, p) in &rep.new_paths {
            t.set_path(*id, p.clone());
        }
        Run { plan, rep }
    }

    fn run(
        t: &mut FileTable,
        view: &View,
        mode: OutputMode,
        dest: Option<&Path>,
        subfolders: bool,
        h: &mut History,
    ) -> Run {
        run_with(t, view, mode, dest, subfolders, h, None, &|_| {})
    }

    fn no_temp_left(root: &Path) {
        for k in tree(root).keys() {
            assert!(!k.contains(".igtmp"), "temporary name left: {k}");
        }
    }

    /// Two source roots, a group spanning both, a single in root B.
    struct Fixture {
        _dir: tempfile::TempDir,
        base: PathBuf,
        a: PathBuf,
        b: PathBuf,
        out: PathBuf,
        t: FileTable,
        history: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("work");
        let a = base.join("Root A");
        let b = base.join("Root B");
        let out = base.join("Out");
        write(&a.join("x1.jpg"), "a-x1");
        write(&a.join("sub").join("x2.jpg"), "a-x2");
        write(&b.join("y1.jpg"), "b-y1");
        write(&b.join("y2.png"), "b-y2");
        let t = table(&[
            (a.join("x1.jpg"), a.clone()),
            (a.join("sub").join("x2.jpg"), a.clone()),
            (b.join("y1.jpg"), b.clone()),
            (b.join("y2.png"), b.clone()),
        ]);
        let history = dir.path().join("history");
        Fixture {
            _dir: dir,
            base,
            a,
            b,
            out,
            t,
            history,
        }
    }

    fn fixture_view() -> View {
        view_of(&[
            ("1", &[(0, "1_1.jpg"), (2, "1_2.jpg"), (1, "1_3.jpg")]),
            ("2", &[(3, "2_1.png")]),
        ])
    }

    #[test]
    fn copy_end_to_end_and_undo() {
        for subfolders in [false, true] {
            let mut f = fixture();
            let before = tree(&f.base);
            let mut h = History::open(&f.history);
            let r = run(
                &mut f.t,
                &fixture_view(),
                OutputMode::Copy,
                Some(&f.out),
                subfolders,
                &mut h,
            );
            assert_eq!(
                (r.rep.done, r.rep.skipped.len(), r.rep.failed.len()),
                (4, 0, 0)
            );
            let out = tree(&f.out);
            let p = |g: &str, n: &str| {
                if subfolders {
                    format!("{g}\\{n}")
                } else {
                    n.to_string()
                }
            };
            assert_eq!(out[&p("1", "1_1.jpg")], b"a-x1");
            assert_eq!(out[&p("1", "1_2.jpg")], b"b-y1");
            assert_eq!(out[&p("1", "1_3.jpg")], b"a-x2");
            assert_eq!(out[&p("2", "2_1.png")], b"b-y2");
            assert_eq!(tree(&f.a), {
                let mut m = BTreeMap::new();
                m.insert("sub\\".to_string(), vec![]);
                m.insert("sub\\x2.jpg".to_string(), b"a-x2".to_vec());
                m.insert("x1.jpg".to_string(), b"a-x1".to_vec());
                m
            });
            assert!(r.rep.new_paths.is_empty(), "a copy moves nothing");
            let u = h.undo_latest().unwrap();
            assert_eq!((u.removed, u.restored, u.remaining), (4, 0, 0), "{u:?}");
            assert!(u.refused.is_empty() && u.failed.is_empty());
            assert_eq!(tree(&f.base), before, "the tree is as it was, Out removed");
            assert!(h.undo_latest().is_err());
        }
    }

    #[test]
    fn move_end_to_end_and_undo() {
        for subfolders in [false, true] {
            let mut f = fixture();
            let before = tree(&f.base);
            let mut h = History::open(&f.history);
            let r = run(
                &mut f.t,
                &fixture_view(),
                OutputMode::Move,
                Some(&f.out),
                subfolders,
                &mut h,
            );
            assert_eq!(r.rep.done, 4);
            assert_eq!(r.rep.new_paths.len(), 4);
            assert_eq!(tree(&f.out).values().filter(|v| !v.is_empty()).count(), 4);
            assert!(!f.a.join("x1.jpg").exists());
            assert_eq!(f.t.get(0).unwrap().path, r.plan.files[0].to);
            let u = h.undo_latest().unwrap();
            assert_eq!((u.restored, u.removed, u.remaining), (4, 0, 0), "{u:?}");
            assert_eq!(tree(&f.base), before);
            f.t.apply_moves(&u.reversed);
            assert_eq!(f.t.get(0).unwrap().path, f.a.join("x1.jpg"));
        }
    }

    #[test]
    fn in_place_end_to_end_and_undo() {
        for subfolders in [false, true] {
            let mut f = fixture();
            let before = tree(&f.base);
            let mut h = History::open(&f.history);
            let r = run(
                &mut f.t,
                &fixture_view(),
                OutputMode::InPlace,
                None,
                subfolders,
                &mut h,
            );
            assert_eq!(r.rep.done, 4);
            if subfolders {
                // Each file goes to <its root>\<group folder>.
                assert_eq!(fs::read(f.a.join("1").join("1_1.jpg")).unwrap(), b"a-x1");
                assert_eq!(fs::read(f.a.join("1").join("1_3.jpg")).unwrap(), b"a-x2");
                assert_eq!(fs::read(f.b.join("1").join("1_2.jpg")).unwrap(), b"b-y1");
                assert_eq!(fs::read(f.b.join("2").join("2_1.png")).unwrap(), b"b-y2");
            } else {
                assert_eq!(fs::read(f.a.join("1_1.jpg")).unwrap(), b"a-x1");
                assert_eq!(fs::read(f.a.join("sub").join("1_3.jpg")).unwrap(), b"a-x2");
                assert_eq!(fs::read(f.b.join("1_2.jpg")).unwrap(), b"b-y1");
            }
            assert!(!f.out.exists());
            let u = h.undo_latest().unwrap();
            assert_eq!((u.restored, u.remaining), (4, 0), "{u:?}");
            assert_eq!(tree(&f.base), before);
        }
    }

    #[test]
    fn collisions_never_overwrite() {
        let mut f = fixture();
        // A foreign file at a target, and a second member of the same name.
        write(&f.out.join("1_1.jpg"), "foreign");
        // Case-only collision: the foreign "2_1.PNG" takes "2_1.png".
        write(&f.out.join("2_1.PNG"), "foreign2");
        let view = view_of(&[
            ("1", &[(0, "1_1.jpg"), (2, "1_1.jpg")]),
            ("2", &[(3, "2_1.png"), (1, "2_1.png")]),
        ]);
        let mut h = History::open(&f.history);
        let r = run(
            &mut f.t,
            &view,
            OutputMode::Copy,
            Some(&f.out),
            false,
            &mut h,
        );
        assert_eq!(r.rep.done, 4);
        assert_eq!(r.plan.renamed_for_collision, 4);
        let out = tree(&f.out);
        assert_eq!(out["1_1.jpg"], b"foreign");
        assert_eq!(out["2_1.PNG"], b"foreign2");
        assert_eq!(out["1_1 (2).jpg"], b"a-x1");
        assert_eq!(out["1_1 (3).jpg"], b"b-y1");
        assert_eq!(out["2_1 (2).png"], b"b-y2");
        assert_eq!(out["2_1 (3).png"], b"a-x2");
        h.undo_latest().unwrap();
        let out = tree(&f.out);
        assert_eq!(out.len(), 2, "only the foreign files stay: {out:?}");
    }

    #[test]
    fn in_place_twice_changes_nothing_the_second_time() {
        let mut f = fixture();
        let mut h = History::open(&f.history);
        let view = fixture_view();
        run(&mut f.t, &view, OutputMode::InPlace, None, false, &mut h);
        let after = tree(&f.base);
        let plan = plan_output(
            &view,
            &f.t,
            &OutputRequest {
                mode: OutputMode::InPlace,
                destination: None,
                subfolders: false,
                file_ids: None,
                seed: 1,
            },
            &RealFs,
        );
        assert_eq!(plan.unchanged(), 4);
        assert!(
            plan.blocked
                .as_deref()
                .unwrap()
                .starts_with("Nothing to do")
        );
        assert_eq!(tree(&f.base), after);
    }

    #[test]
    fn regroup_and_in_place_again_with_chains_and_a_cycle() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Photos");
        let names = [
            "1_1.jpg", "1_2.jpg", "1_3.jpg", "2_1.jpg", "2_2.jpg", "x.jpg",
        ];
        let mut files = Vec::new();
        for (k, n) in names.iter().enumerate() {
            write(&root.join(n), &format!("content-{k}"));
            files.push((root.join(n), root.clone()));
        }
        write(&root.join("foreign.txt"), "not ours");
        write(&root.join("3_1.jpg"), "foreign photo");
        let mut t = table(&files);
        let contents = |r: &Path| {
            let mut v: Vec<Vec<u8>> = tree(r).into_values().filter(|v| !v.is_empty()).collect();
            v.sort();
            v
        };
        let before = contents(&root);
        let before_tree = tree(&root);
        // 0 <-> 1 swap (cycle of two), 2 -> 3 -> 4 -> new (chain),
        // 5 -> "3_1.jpg" (taken by a foreign file -> " (2)").
        let view = view_of(&[
            ("1", &[(1, "1_1.jpg"), (0, "1_2.jpg"), (2, "2_1.jpg")]),
            ("2", &[(3, "2_2.jpg"), (4, "2_3.jpg")]),
            ("3", &[(5, "3_1.jpg")]),
        ]);
        let mut h = History::open(&dir.path().join("h"));
        let r = run(&mut t, &view, OutputMode::InPlace, None, false, &mut h);
        assert_eq!(
            (r.rep.done, r.rep.failed.len(), r.rep.skipped.len()),
            (6, 0, 0),
            "{:?}",
            r.rep
        );
        assert!(
            r.plan.steps.iter().any(|s| s.hop),
            "the swap goes through a temporary name"
        );
        no_temp_left(&root);
        assert_eq!(contents(&root), before, "no file lost or changed");
        assert_eq!(fs::read(root.join("foreign.txt")).unwrap(), b"not ours");
        assert_eq!(fs::read(root.join("3_1.jpg")).unwrap(), b"foreign photo");
        assert_eq!(fs::read(root.join("1_1.jpg")).unwrap(), b"content-1");
        assert_eq!(fs::read(root.join("1_2.jpg")).unwrap(), b"content-0");
        assert_eq!(fs::read(root.join("2_1.jpg")).unwrap(), b"content-2");
        assert_eq!(fs::read(root.join("2_2.jpg")).unwrap(), b"content-3");
        assert_eq!(fs::read(root.join("2_3.jpg")).unwrap(), b"content-4");
        assert_eq!(fs::read(root.join("3_1 (2).jpg")).unwrap(), b"content-5");
        for (id, p) in [(0, "1_2.jpg"), (1, "1_1.jpg"), (5, "3_1 (2).jpg")] {
            assert_eq!(t.get(id).unwrap().path, root.join(p));
        }
        // Undo puts back the exact tree.
        let u = h.undo_latest().unwrap();
        assert_eq!((u.restored, u.remaining), (6, 0), "{u:?}");
        assert_eq!(tree(&root), before_tree);
    }

    #[test]
    fn case_only_rename_goes_through_a_temporary_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("P");
        write(&root.join("a.JPG"), "one");
        let mut t = table(&[(root.join("a.JPG"), root.clone())]);
        let view = view_of(&[("1", &[(0, "a.jpg")])]);
        let mut h = History::open(&dir.path().join("h"));
        let r = run(&mut t, &view, OutputMode::InPlace, None, false, &mut h);
        assert_eq!(r.rep.done, 1);
        assert!(tree(&root).contains_key("a.jpg"), "{:?}", tree(&root));
        no_temp_left(&root);
        h.undo_latest().unwrap();
        assert!(tree(&root).contains_key("a.JPG"));
    }

    #[test]
    fn a_file_created_after_the_plan_is_never_overwritten() {
        let mut f = fixture();
        let mut h = History::open(&f.history);
        let out = f.out.clone();
        let r = run_with(
            &mut f.t,
            &fixture_view(),
            OutputMode::Move,
            Some(&f.out),
            false,
            &mut h,
            None,
            &|_| write(&out.join("1_2.jpg"), "arrived late"),
        );
        assert_eq!(r.rep.done, 3);
        assert_eq!(r.rep.failed.len(), 1);
        assert_eq!(r.rep.failed[0].0, 2);
        assert!(r.rep.failed[0].1.contains("exists"), "{:?}", r.rep.failed);
        assert_eq!(fs::read(f.out.join("1_2.jpg")).unwrap(), b"arrived late");
        assert_eq!(
            fs::read(f.b.join("y1.jpg")).unwrap(),
            b"b-y1",
            "the source stays"
        );
    }

    #[test]
    fn changed_or_missing_sources_are_skipped() {
        let mut f = fixture();
        let mut h = History::open(&f.history);
        let (a, b) = (f.a.clone(), f.b.clone());
        let r = run_with(
            &mut f.t,
            &fixture_view(),
            OutputMode::Move,
            Some(&f.out),
            false,
            &mut h,
            None,
            &|_| {
                fs::write(a.join("x1.jpg"), "edited, longer").unwrap();
                fs::remove_file(b.join("y2.png")).unwrap();
            },
        );
        assert_eq!(r.rep.done, 2);
        let mut skipped = r.rep.skipped.clone();
        skipped.sort();
        assert_eq!(
            skipped,
            vec![
                (0, "changed since the analysis".to_string()),
                (3, "not found".to_string())
            ]
        );
        assert_eq!(fs::read(f.a.join("x1.jpg")).unwrap(), b"edited, longer");
    }

    #[test]
    fn undo_after_a_restart() {
        let mut f = fixture();
        let before = tree(&f.base);
        {
            let mut h = History::open(&f.history);
            run(
                &mut f.t,
                &fixture_view(),
                OutputMode::Move,
                Some(&f.out),
                true,
                &mut h,
            );
        }
        let mut h = History::open(&f.history);
        assert_eq!(h.entries()[0].remaining, 4);
        let u = h.undo_latest().unwrap();
        assert_eq!(u.restored, 4);
        assert_eq!(tree(&f.base), before);
        assert_eq!(h.entries()[0].remaining, 0);
        assert!(!h.entries()[0].can_undo);
    }

    #[test]
    fn undo_refuses_an_edited_file_and_finishes_later() {
        let mut f = fixture();
        let before = tree(&f.base);
        let mut h = History::open(&f.history);
        let r = run(
            &mut f.t,
            &fixture_view(),
            OutputMode::Move,
            Some(&f.out),
            false,
            &mut h,
        );
        let edited = r.plan.files[0].to.clone();
        let mtime = fs::metadata(&edited).unwrap().modified().unwrap();
        fs::write(&edited, "edited after the move").unwrap();
        let u = h.undo_latest().unwrap();
        assert_eq!((u.restored, u.remaining), (3, 1), "{u:?}");
        assert_eq!(
            u.refused,
            vec![(edited.clone(), "changed since".to_string())]
        );
        assert!(h.entries()[0].can_undo);
        // Put the file back as it was; the second undo finishes.
        fs::write(&edited, "a-x1").unwrap();
        fs::File::options()
            .write(true)
            .open(&edited)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        let u = h.undo_latest().unwrap();
        assert_eq!((u.restored, u.remaining), (1, 0), "{u:?}");
        assert_eq!(tree(&f.base), before);
    }

    #[test]
    fn undo_keeps_a_copy_whose_original_is_gone() {
        let mut f = fixture();
        let mut h = History::open(&f.history);
        let r = run(
            &mut f.t,
            &fixture_view(),
            OutputMode::Copy,
            Some(&f.out),
            false,
            &mut h,
        );
        fs::remove_file(f.a.join("x1.jpg")).unwrap();
        let u = h.undo_latest().unwrap();
        assert_eq!((u.removed, u.remaining), (3, 1));
        assert_eq!(
            u.refused,
            vec![(
                r.plan.files[0].to.clone(),
                "the original is gone".to_string()
            )]
        );
        assert_eq!(
            fs::read(&r.plan.files[0].to).unwrap(),
            b"a-x1",
            "the copy is kept"
        );
    }

    #[test]
    fn undo_never_overwrites_a_taken_original_path() {
        let mut f = fixture();
        let mut h = History::open(&f.history);
        run(
            &mut f.t,
            &fixture_view(),
            OutputMode::Move,
            Some(&f.out),
            false,
            &mut h,
        );
        write(&f.b.join("y1.jpg"), "a new file at the old name");
        let u = h.undo_latest().unwrap();
        assert_eq!((u.restored, u.remaining), (3, 1));
        assert_eq!(u.refused[0].1, "the original path is taken");
        assert_eq!(
            fs::read(f.b.join("y1.jpg")).unwrap(),
            b"a new file at the old name"
        );
        assert_eq!(fs::read(f.out.join("1_2.jpg")).unwrap(), b"b-y1");
    }

    #[test]
    fn cancel_in_the_middle_then_undo() {
        let mut f = fixture();
        let before = tree(&f.base);
        let mut h = History::open(&f.history);
        let r = run_with(
            &mut f.t,
            &fixture_view(),
            OutputMode::Move,
            Some(&f.out),
            true,
            &mut h,
            Some(2),
            &|_| {},
        );
        assert!(r.rep.cancelled);
        assert_eq!(r.rep.done, 2);
        assert_eq!(h.entries()[0].files, 2);
        no_temp_left(&f.base);
        let u = h.undo_latest().unwrap();
        assert_eq!((u.restored, u.remaining), (2, 0));
        assert_eq!(tree(&f.base), before);
    }

    #[test]
    fn two_operations_are_undone_newest_first() {
        let mut f = fixture();
        let before = tree(&f.base);
        let mut h = History::open(&f.history);
        let view = fixture_view();
        run(&mut f.t, &view, OutputMode::InPlace, None, false, &mut h);
        let mid = tree(&f.base);
        let first = h.entries()[0].op_id;
        run(
            &mut f.t,
            &view,
            OutputMode::Move,
            Some(&f.out),
            true,
            &mut h,
        );
        let e = h.entries();
        assert_eq!(e.len(), 2);
        assert!(e[0].can_undo && !e[1].can_undo);
        let u = h.undo_latest().unwrap();
        assert_ne!(u.op_id, first);
        assert_eq!(tree(&f.base), mid);
        let e = h.entries();
        assert!(!e[0].can_undo && e[1].can_undo);
        let u = h.undo_latest().unwrap();
        assert_eq!(u.op_id, first);
        assert_eq!(tree(&f.base), before);
    }

    #[test]
    fn long_paths_and_read_only_files_go_through() {
        let dir = tempfile::tempdir().unwrap();
        let mut root = dir.path().join("src");
        for k in 0..6 {
            root = root.join(format!("a_rather_long_folder_name_to_pass_the_limit_{k}"));
        }
        let src = root.join("photo.jpg");
        assert!(src.to_string_lossy().len() > 260);
        fs::create_dir_all(fsops::long_path(&root)).unwrap();
        fs::write(fsops::long_path(&src), "long").unwrap();
        let mut perm = fs::metadata(fsops::long_path(&src)).unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(fsops::long_path(&src), perm).unwrap();
        let mut t = table(&[(src.clone(), dir.path().join("src"))]);
        let out = dir.path().join("out");
        let view = view_of(&[("1", &[(0, "1_1.jpg")])]);
        let mut h = History::open(&dir.path().join("h"));
        let r = run(&mut t, &view, OutputMode::Move, Some(&out), false, &mut h);
        assert_eq!(r.rep.done, 1);
        assert!(
            fs::metadata(out.join("1_1.jpg"))
                .unwrap()
                .permissions()
                .readonly()
        );
        let u = h.undo_latest().unwrap();
        assert_eq!(u.restored, 1);
        assert!(fsops::file_stat(&src).is_some());
        let mut perm = fs::metadata(fsops::long_path(&src)).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        fs::set_permissions(fsops::long_path(&src), perm).unwrap();
    }

    // ---- writing part of the arrangement --------------------------------

    /// A plain oracle over a file table: the lowest id is the exemplar,
    /// every other member matches 90.
    struct TableOracle<'a>(&'a FileTable);

    impl crate::arrange::Oracle for TableOracle<'_> {
        fn describe(&self, members: &[FileId]) -> crate::arrange::Description {
            let ex = members.iter().copied().min().unwrap_or(0);
            crate::arrange::Description {
                exemplar: ex,
                matches: members
                    .iter()
                    .map(|&m| (m, if m == ex { 100.0 } else { 90.0 }))
                    .collect(),
                cohesion: if members.len() > 1 { 90.0 } else { 100.0 },
            }
        }
        fn path_key(&self, id: FileId) -> String {
            fsops::path_key(&self.0.get(id).unwrap().path)
        }
        fn ext(&self, id: FileId) -> String {
            self.0
                .get(id)
                .unwrap()
                .path
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_default()
        }
    }

    /// Plans (with a selection) and runs one output; marks its files
    /// written in `a`.
    fn write_part(
        a: &mut crate::arrange::Arrangement,
        t: &FileTable,
        h: &mut History,
        dest: &Path,
        ids: Option<Vec<FileId>>,
    ) -> Run {
        let o = TableOracle(t);
        let view = a.view(&o);
        let plan = plan_output(
            &view,
            t,
            &OutputRequest {
                mode: OutputMode::Copy,
                destination: Some(dest.to_path_buf()),
                subfolders: true,
                file_ids: ids,
                seed: 5,
            },
            &RealFs,
        );
        assert_eq!(plan.blocked, None);
        let mut w = h
            .begin(plan.mode, plan.destination.as_deref(), &plan.source_folders)
            .unwrap();
        let expected = |id: FileId| t.get(id).map(|r| (r.size, r.mtime_ns));
        let rep = execute(
            &plan,
            &expected,
            &mut w,
            &|_, _, _| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        a.mark_written(&view, &rep.written_ids(&plan), rep.op_id, &o);
        Run { plan, rep }
    }

    /// Group 1's first three members, then the rest (copy, subfolders on):
    /// `1_1`..`1_3`, then `1_4`, `1_5` in the same folder, no ` (2)` name;
    /// the undo of each output brings exactly its files back.
    #[test]
    fn a_selection_then_the_rest_continue_the_names() {
        use crate::arrange::{Arrangement, GroupKind};
        use crate::model::LonerRule;
        use crate::plan::NONE_SELECTED;
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let out = dir.path().join("out");
        let mut files = Vec::new();
        for k in 0..6 {
            let p = src.join(format!("p{k}.jpg"));
            write(&p, &format!("body-{k}"));
            files.push((p, src.clone()));
        }
        let t = table(&files);
        let o = TableOracle(&t);
        let all: Vec<FileId> = (0..6).collect();
        let mut a = Arrangement::from_clusters(vec![vec![0, 1, 2, 3, 4]], &all, LonerRule::Own, &o);
        let v0 = a.view(&o);
        let g1 = v0.groups[0].clone();
        assert_eq!(g1.name, "1");
        let order: Vec<FileId> = g1.members.iter().map(|m| m.file_id).collect();
        let mut h = History::open(&dir.path().join("h"));

        let mut pick = order[..3].to_vec();
        pick.extend([5, 5, 77]); // 5 is the single: written too; 77 unknown
        let r1 = write_part(&mut a, &t, &mut h, &out, Some(pick));
        assert_eq!((r1.plan.file_count(), r1.plan.left_out), (4, 1));
        assert_eq!(r1.rep.done, 4);
        let v = a.view(&o);
        assert_eq!(v.written.len(), 4);
        let g = v.groups.iter().find(|g| g.id == g1.id).unwrap();
        assert_eq!(
            (g.kind, g.name.as_str(), g.written),
            (GroupKind::Group, "1", 3)
        );
        let names: Vec<&str> = g.members.iter().map(|m| m.new_name.as_str()).collect();
        assert_eq!(names, ["1_4.jpg", "1_5.jpg"]);

        // A selection of written files only: blocked.
        let p = plan_output(
            &v,
            &t,
            &OutputRequest {
                mode: OutputMode::Copy,
                destination: Some(out.clone()),
                subfolders: true,
                file_ids: Some(vec![order[0]]),
                seed: 1,
            },
            &RealFs,
        );
        assert_eq!(p.blocked.as_deref(), Some(NONE_SELECTED));
        assert_eq!(p.left_out, 1);

        let r2 = write_part(&mut a, &t, &mut h, &out, None);
        assert_eq!((r2.rep.done, r2.plan.renamed_for_collision), (2, 0));
        assert!(a.view(&o).groups.is_empty(), "everything is written");
        let got: Vec<String> = tree(&out).into_keys().collect();
        assert_eq!(
            got,
            [
                "group_1\\",
                "group_1\\1_1.jpg",
                "group_1\\1_2.jpg",
                "group_1\\1_3.jpg",
                "group_1\\1_4.jpg",
                "group_1\\1_5.jpg",
                "group_2\\",
                "group_2\\2_1.jpg",
            ]
        );
        assert!(tree(&out).keys().all(|k| !k.contains(" (")));
        for (k, &id) in order.iter().enumerate() {
            let body = fs::read(out.join("group_1").join(format!("1_{}.jpg", k + 1))).unwrap();
            assert_eq!(body, format!("body-{id}").as_bytes());
        }

        // Undo the second output: exactly its two files come back.
        let u = h.undo_latest().unwrap();
        let mut back = u.put_back.clone();
        back.sort_unstable();
        assert_eq!(back, {
            let mut w = order[3..].to_vec();
            w.sort_unstable();
            w
        });
        a.unwrite(&u.put_back, u.op_id, &o);
        let v = a.view(&o);
        let g = v.groups.iter().find(|g| g.id == g1.id).unwrap();
        let names: Vec<&str> = g.members.iter().map(|m| m.new_name.as_str()).collect();
        assert_eq!(names, ["1_4.jpg", "1_5.jpg"]);
        // Undo the first: the arrangement is as it was.
        let u = h.undo_latest().unwrap();
        assert_eq!(u.put_back.len(), 4);
        a.unwrite(&u.put_back, u.op_id, &o);
        assert_eq!(a.view(&o), v0);
        assert!(!out.exists());
    }
}
