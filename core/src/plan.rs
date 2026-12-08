//! From an arrangement view to file operations (IPC.md "Output modes").
//!
//! The plan works out each file's target, resolves collisions (a taken
//! name becomes `<stem> (2)<ext>`, `(3)` …), and orders the steps so that
//! executing them one after the other never finds an occupied target: a
//! name held by a file that this same plan moves away is free, a chain of
//! such files runs from its free end, and a cycle is broken by one
//! temporary name `.<random>.igtmp<ext>` in the same folder. The plan is
//! deterministic for the same inputs (the temporary names take a seed).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::FileId;
use crate::arrange::View;
use crate::files::FileTable;
use crate::fsops::{self, display_path, is_within, path_key};
use crate::model::OutputMode;

/// What the plan asks of the file system. The real one hits the disk; the
/// tests also use an in-memory one. Paths compare without case.
pub trait FsProbe {
    /// Anything (file or folder) exists at `p`.
    fn exists(&self, p: &Path) -> bool;
    /// A folder exists at `p`.
    fn is_dir(&self, p: &Path) -> bool;
    /// Size and mtime (ns) of the file at `p`.
    fn metadata(&self, p: &Path) -> Option<(u64, i64)>;
}

/// The disk.
pub struct RealFs;

impl FsProbe for RealFs {
    fn exists(&self, p: &Path) -> bool {
        fsops::exists(p)
    }
    fn is_dir(&self, p: &Path) -> bool {
        std::fs::metadata(fsops::long_path(p)).is_ok_and(|m| m.is_dir())
    }
    fn metadata(&self, p: &Path) -> Option<(u64, i64)> {
        fsops::file_stat(p)
    }
}

/// `OutputRequest`, plus the seed of the temporary names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputRequest {
    /// The mode.
    pub mode: OutputMode,
    /// Required for copy and move; ignored for in place.
    pub destination: Option<PathBuf>,
    /// A subfolder per group.
    pub subfolders: bool,
    /// `None`: every file the view would write; `Some`: only these (IPC.md
    /// "Writing part of the arrangement").
    pub file_ids: Option<Vec<FileId>>,
    /// Seed of the temporary names (any value; the app may pass the time).
    pub seed: u64,
}

/// The block reason of a selection with nothing to write.
pub const NONE_SELECTED: &str = "None of the selected images can be written.";

/// Copy or move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    /// Copy; the source is only read.
    Copy,
    /// Move or rename.
    Move,
}

/// One file operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// The file.
    pub file_id: FileId,
    /// Where the file is when the step runs.
    pub from: PathBuf,
    /// Where it goes.
    pub to: PathBuf,
    /// Copy or move.
    pub kind: StepKind,
    /// The step that must have succeeded first (it frees `to`).
    pub after: Option<usize>,
    /// Steps of one chain or cycle share a unit; a cancel is honoured only
    /// between units, so no temporary name is left behind.
    pub unit: usize,
    /// The step moves the file into a temporary name.
    pub hop: bool,
    /// For the step out of a temporary name: the file's original path, to
    /// put it back when the step cannot run.
    pub rollback: Option<PathBuf>,
}

/// One file of the plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedFile {
    /// The file.
    pub file_id: FileId,
    /// Its path now.
    pub from: PathBuf,
    /// Its final path.
    pub to: PathBuf,
    /// The name the arrangement asked for got a ` (n)`.
    pub renamed: bool,
    /// It already has its new name and place: no step.
    pub unchanged: bool,
    /// Bytes.
    pub size: u64,
}

/// `PlanSample`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanSample {
    /// The file.
    pub file_id: FileId,
    /// From.
    pub from: PathBuf,
    /// To.
    pub to: PathBuf,
}

/// The plan of one output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputPlan {
    /// The mode.
    pub mode: OutputMode,
    /// The destination (copy and move).
    pub destination: Option<PathBuf>,
    /// The source folders (the roots of the files), for the history.
    pub source_folders: Vec<PathBuf>,
    /// Every file of the view (of the selection, when the request names
    /// files), in view order.
    pub files: Vec<PlannedFile>,
    /// Selected files that are not in the plan: excluded, omitted, written
    /// or unknown. 0 when the request names no files.
    pub left_out: usize,
    /// The operations, in execution order.
    pub steps: Vec<Step>,
    /// Folders to create first, parents before children.
    pub mkdirs: Vec<PathBuf>,
    /// Files that get a ` (n)` name.
    pub renamed_for_collision: usize,
    /// Total size of the files to copy or move.
    pub bytes: u64,
    /// Why the output cannot run; `None` when it can.
    pub blocked: Option<String>,
    /// Shown in the confirm dialog.
    pub warnings: Vec<String>,
}

impl OutputPlan {
    /// Files that will be copied, moved or renamed.
    pub fn file_count(&self) -> usize {
        self.files.iter().filter(|f| !f.unchanged).count()
    }

    /// Files that already have their new name and place.
    pub fn unchanged(&self) -> usize {
        self.files.iter().filter(|f| f.unchanged).count()
    }

    /// At most `n` samples for the confirm dialog.
    pub fn samples(&self, n: usize) -> Vec<PlanSample> {
        self.files
            .iter()
            .filter(|f| !f.unchanged)
            .take(n)
            .map(|f| PlanSample {
                file_id: f.file_id,
                from: f.from.clone(),
                to: f.to.clone(),
            })
            .collect()
    }
}

/// `<stem> (n)<ext>` next to `p` (n = 1: `p` itself).
pub fn with_suffix(p: &Path, n: usize) -> PathBuf {
    if n <= 1 {
        return p.to_path_buf();
    }
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    p.with_file_name(format!("{stem} ({n}){ext}"))
}

struct SplitMix(u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

fn blocked(mut plan: OutputPlan, why: &str) -> OutputPlan {
    plan.blocked = Some(why.to_string());
    plan.steps.clear();
    plan.mkdirs.clear();
    plan
}

/// Works out the plan. Changes nothing.
pub fn plan_output(
    view: &View,
    files: &FileTable,
    request: &OutputRequest,
    fs: &dyn FsProbe,
) -> OutputPlan {
    let mode = request.mode;
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut root_keys = HashSet::new();
    for f in files.iter() {
        if root_keys.insert(path_key(&f.root)) {
            roots.push(f.root.clone());
        }
    }
    let destination = match mode {
        OutputMode::InPlace => None,
        _ => request
            .destination
            .as_ref()
            .filter(|d| !d.as_os_str().is_empty())
            .map(|d| display_path(d)),
    };
    // The selection: the requested files that the view writes.
    let selected: Option<HashSet<FileId>> = request.file_ids.as_ref().map(|ids| {
        let want: HashSet<FileId> = ids.iter().copied().collect();
        view.groups
            .iter()
            .flat_map(|g| &g.members)
            .map(|m| m.file_id)
            .filter(|id| want.contains(id) && files.get(*id).is_some())
            .collect()
    });
    let left_out = match (&request.file_ids, &selected) {
        (Some(ids), Some(sel)) => ids
            .iter()
            .copied()
            .collect::<HashSet<FileId>>()
            .len()
            .saturating_sub(sel.len()),
        _ => 0,
    };
    let mut plan = OutputPlan {
        mode,
        destination: destination.clone(),
        source_folders: roots.clone(),
        left_out,
        ..OutputPlan::default()
    };
    if selected.as_ref().is_some_and(HashSet::is_empty) {
        return blocked(plan, NONE_SELECTED);
    }
    if mode != OutputMode::InPlace {
        let Some(dest) = &destination else {
            return blocked(plan, "Choose a destination folder.");
        };
        for r in &roots {
            if is_within(dest, r) {
                return blocked(plan, "The destination is a source folder or inside one.");
            }
            if is_within(r, dest) {
                return blocked(plan, "The destination contains a source folder.");
            }
        }
        if fs.exists(dest) && !fs.is_dir(dest) {
            return blocked(plan, "The destination is a file, not a folder.");
        }
    }

    // 1. The wanted targets, in view order.
    struct Item {
        id: FileId,
        from: PathBuf,
        want: PathBuf,
        size: u64,
    }
    let mut items: Vec<Item> = Vec::new();
    for g in &view.groups {
        for m in &g.members {
            if selected.as_ref().is_some_and(|s| !s.contains(&m.file_id)) {
                continue;
            }
            let Some(f) = files.get(m.file_id) else {
                continue;
            };
            let base = match (mode, &destination) {
                (OutputMode::InPlace, _) if request.subfolders => f.root.join(&g.folder_name),
                (OutputMode::InPlace, _) => {
                    f.path.parent().map(Path::to_path_buf).unwrap_or_default()
                }
                (_, Some(d)) if request.subfolders => d.join(&g.folder_name),
                (_, Some(d)) => d.clone(),
                (_, None) => PathBuf::new(),
            };
            items.push(Item {
                id: m.file_id,
                from: f.path.clone(),
                want: base.join(&m.new_name),
                size: f.size,
            });
        }
    }
    if items.is_empty() {
        return blocked(plan, "Nothing to do: there is no image to write.");
    }

    // 2. Collisions. A file that stays where it is occupies its place; a
    //    file that this plan moves away frees its source.
    let moves = mode != OutputMode::Copy;
    let unchanged0: Vec<bool> = items.iter().map(|it| moves && it.want == it.from).collect();
    let moving_sources: HashSet<String> = items
        .iter()
        .zip(&unchanged0)
        .filter(|(_, u)| moves && !**u)
        .map(|(it, _)| path_key(&it.from))
        .collect();
    let mut assigned: HashSet<String> = HashSet::new();
    for (it, u) in items.iter().zip(&unchanged0) {
        if *u {
            assigned.insert(path_key(&it.from));
        }
    }
    let mut targets: Vec<PathBuf> = Vec::with_capacity(items.len());
    for (it, u) in items.iter().zip(&unchanged0) {
        if *u {
            targets.push(it.from.clone());
            continue;
        }
        let mut n = 1;
        loop {
            let cand = with_suffix(&it.want, n);
            let key = path_key(&cand);
            let taken =
                assigned.contains(&key) || (fs.exists(&cand) && !moving_sources.contains(&key));
            if !taken {
                assigned.insert(key);
                targets.push(cand);
                break;
            }
            n += 1;
        }
    }
    for (k, it) in items.iter().enumerate() {
        let unchanged = moves && targets[k] == it.from;
        plan.files.push(PlannedFile {
            file_id: it.id,
            from: it.from.clone(),
            to: targets[k].clone(),
            renamed: targets[k] != it.want,
            unchanged,
            size: it.size,
        });
    }
    plan.renamed_for_collision = plan.files.iter().filter(|f| f.renamed).count();
    plan.bytes = plan
        .files
        .iter()
        .filter(|f| !f.unchanged)
        .map(|f| f.size)
        .sum();
    if plan.renamed_for_collision > 0 {
        plan.warnings.push(format!(
            "{} file(s) get a \" (2)\" name or higher because the name is taken.",
            plan.renamed_for_collision
        ));
    }

    // 3. Steps.
    let active: Vec<usize> = (0..plan.files.len())
        .filter(|&k| !plan.files[k].unchanged)
        .collect();
    if active.is_empty() {
        return blocked(
            plan,
            "Nothing to do: every file already has its new name and place.",
        );
    }
    let kind = if moves {
        StepKind::Move
    } else {
        StepKind::Copy
    };
    let mut unit = 0usize;
    if !moves {
        for &k in &active {
            let f = &plan.files[k];
            plan.steps.push(Step {
                file_id: f.file_id,
                from: f.from.clone(),
                to: f.to.clone(),
                kind,
                after: None,
                unit,
                hop: false,
                rollback: None,
            });
            unit += 1;
        }
    } else {
        order_moves(&mut plan, &active, fs, request.seed, &assigned);
    }

    // 4. Folders to create: parents before children.
    let mut seen = HashSet::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for s in plan.steps.iter().filter(|s| !s.hop) {
        let mut cur = s.to.parent().map(Path::to_path_buf);
        while let Some(d) = cur {
            // A drive root is never created.
            if d.as_os_str().is_empty() || d.parent().is_none() || fs.is_dir(&d) {
                break;
            }
            if !seen.insert(path_key(&d)) {
                break;
            }
            cur = d.parent().map(Path::to_path_buf);
            dirs.push(d);
        }
    }
    dirs.sort_by_key(|d| (d.components().count(), path_key(d)));
    plan.mkdirs = dirs;
    plan
}

/// Orders the moves: chains from their free end, cycles through one
/// temporary name.
fn order_moves(
    plan: &mut OutputPlan,
    active: &[usize],
    fs: &dyn FsProbe,
    seed: u64,
    assigned: &HashSet<String>,
) {
    let files = &plan.files;
    let src_of: HashMap<String, usize> = active
        .iter()
        .map(|&k| (path_key(&files[k].from), k))
        .collect();
    // blocker[k]: the moving file that sits at k's target now.
    let mut blocker: HashMap<usize, usize> = HashMap::new();
    let mut waiter: HashMap<usize, usize> = HashMap::new();
    for &k in active {
        if let Some(&j) = src_of.get(&path_key(&files[k].to)) {
            blocker.insert(k, j);
            waiter.insert(j, k);
        }
    }
    let mut visited: HashSet<usize> = HashSet::new();
    let mut steps: Vec<Step> = Vec::new();
    let mut unit = 0usize;
    let push = |steps: &mut Vec<Step>,
                k: usize,
                from: PathBuf,
                to: PathBuf,
                after,
                unit,
                hop,
                rollback| {
        steps.push(Step {
            file_id: files[k].file_id,
            from,
            to,
            kind: StepKind::Move,
            after,
            unit,
            hop,
            rollback,
        });
        steps.len() - 1
    };
    // Chains: start at every file whose target is free.
    for &h in active {
        if blocker.contains_key(&h) {
            continue;
        }
        let mut cur = Some(h);
        let mut prev: Option<usize> = None;
        while let Some(k) = cur {
            if !visited.insert(k) {
                break;
            }
            let s = push(
                &mut steps,
                k,
                files[k].from.clone(),
                files[k].to.clone(),
                prev,
                unit,
                false,
                None,
            );
            prev = Some(s);
            cur = waiter.get(&k).copied();
        }
        unit += 1;
    }
    // Cycles: every file left. Park the first one under a temporary name.
    let mut rng = SplitMix(seed);
    let mut temps: HashSet<String> = HashSet::new();
    for &k0 in active {
        if visited.contains(&k0) {
            continue;
        }
        let mut cycle = vec![k0];
        let mut cur = blocker[&k0];
        while cur != k0 {
            cycle.push(cur);
            cur = blocker[&cur];
        }
        for k in &cycle {
            visited.insert(*k);
        }
        let from0 = files[k0].from.clone();
        let dir = from0.parent().map(Path::to_path_buf).unwrap_or_default();
        let ext = from0
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let tmp = loop {
            let cand = dir.join(format!(".{:08x}.igtmp{ext}", rng.next() as u32));
            let key = path_key(&cand);
            if !fs.exists(&cand)
                && !assigned.contains(&key)
                && !src_of.contains_key(&key)
                && temps.insert(key)
            {
                break cand;
            }
        };
        let park = push(
            &mut steps,
            k0,
            from0.clone(),
            tmp.clone(),
            None,
            unit,
            true,
            None,
        );
        let mut prev = park;
        // cycle[i]'s target is cycle[i+1]'s source: walk backwards.
        for &k in cycle[1..].iter().rev() {
            prev = push(
                &mut steps,
                k,
                files[k].from.clone(),
                files[k].to.clone(),
                Some(prev),
                unit,
                false,
                None,
            );
        }
        push(
            &mut steps,
            k0,
            tmp,
            files[k0].to.clone(),
            Some(prev),
            unit,
            false,
            Some(from0),
        );
        unit += 1;
    }
    plan.steps = steps;
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::arrange::{GroupKind, ViewGroup, ViewMember};
    use crate::files::FileRecord;
    use crate::model::LonerRule;
    use crate::testutil::Rng;
    use std::collections::BTreeMap;

    /// An in-memory file system: path key → (shown path, is_dir, size, mtime).
    #[derive(Clone, Debug, Default)]
    pub struct MemFs {
        pub entries: BTreeMap<String, (PathBuf, bool, u64, i64)>,
    }

    impl MemFs {
        pub fn file(&mut self, p: &str, size: u64) {
            self.entries
                .insert(path_key(Path::new(p)), (PathBuf::from(p), false, size, 7));
        }
        pub fn dir(&mut self, p: &str) {
            self.entries
                .insert(path_key(Path::new(p)), (PathBuf::from(p), true, 0, 0));
        }
    }

    impl FsProbe for MemFs {
        fn exists(&self, p: &Path) -> bool {
            self.entries.contains_key(&path_key(p))
        }
        fn is_dir(&self, p: &Path) -> bool {
            self.entries.get(&path_key(p)).is_some_and(|e| e.1)
        }
        fn metadata(&self, p: &Path) -> Option<(u64, i64)> {
            self.entries
                .get(&path_key(p))
                .filter(|e| !e.1)
                .map(|e| (e.2, e.3))
        }
    }

    pub fn table(paths: &[(&str, &str)]) -> FileTable {
        FileTable::new(
            paths
                .iter()
                .map(|(p, r)| FileRecord {
                    id: 0,
                    path: PathBuf::from(p),
                    root: PathBuf::from(r),
                    size: 10,
                    mtime_ns: 7,
                    width: 1,
                    height: 1,
                    format: "JPEG".into(),
                })
                .collect(),
        )
    }

    /// A view with one group per list; names given directly.
    pub fn view_of(groups: &[(&str, &[(FileId, &str)])]) -> View {
        View {
            groups: groups
                .iter()
                .enumerate()
                .map(|(k, (folder, members))| ViewGroup {
                    id: k as u32 + 1,
                    kind: GroupKind::Group,
                    name: (k + 1).to_string(),
                    folder_name: (*folder).to_string(),
                    custom: false,
                    members: members
                        .iter()
                        .enumerate()
                        .map(|(i, (id, name))| ViewMember {
                            file_id: *id,
                            exemplar: i == 0,
                            match_pct: 100.0,
                            index: i as u32 + 1,
                            new_name: (*name).to_string(),
                        })
                        .collect(),
                    cohesion: 100.0,
                    edited: false,
                    written: 0,
                })
                .collect(),
            excluded: vec![],
            omitted: vec![],
            loners: vec![],
            written: vec![],
            rule: LonerRule::Own,
            edited: false,
            undo_depth: 0,
            redo_depth: 0,
        }
    }

    fn req(mode: OutputMode, dest: Option<&str>, subfolders: bool) -> OutputRequest {
        OutputRequest {
            mode,
            destination: dest.map(PathBuf::from),
            subfolders,
            file_ids: None,
            seed: 1,
        }
    }

    #[test]
    fn targets_per_mode_and_blocked_cases() {
        let t = table(&[
            ("C:\\src\\a.jpg", "C:\\src"),
            ("C:\\src\\sub\\b.PNG", "C:\\src"),
        ]);
        let v = view_of(&[("group_1", &[(0, "1_1.jpg"), (1, "1_2.PNG")])]);
        let mut fs = MemFs::default();
        fs.dir("C:\\src");
        fs.dir("C:\\src\\sub");
        fs.file("C:\\src\\a.jpg", 10);
        fs.file("C:\\src\\sub\\b.PNG", 10);
        let p = plan_output(&v, &t, &req(OutputMode::Copy, Some("D:\\out"), false), &fs);
        assert_eq!(p.blocked, None);
        assert_eq!(p.files[1].to, PathBuf::from("D:\\out\\1_2.PNG"));
        assert_eq!(p.mkdirs, vec![PathBuf::from("D:\\out")]);
        assert_eq!(p.bytes, 20);
        let p = plan_output(&v, &t, &req(OutputMode::Move, Some("D:\\out"), true), &fs);
        assert_eq!(p.files[0].to, PathBuf::from("D:\\out\\group_1\\1_1.jpg"));
        assert_eq!(
            p.mkdirs,
            vec![PathBuf::from("D:\\out"), PathBuf::from("D:\\out\\group_1")]
        );
        let p = plan_output(&v, &t, &req(OutputMode::InPlace, None, false), &fs);
        assert_eq!(p.files[1].to, PathBuf::from("C:\\src\\sub\\1_2.PNG"));
        assert!(p.mkdirs.is_empty());
        let p = plan_output(
            &v,
            &t,
            &req(OutputMode::InPlace, Some("D:\\ignored"), true),
            &fs,
        );
        assert_eq!(p.files[1].to, PathBuf::from("C:\\src\\group_1\\1_2.PNG"));
        assert_eq!(p.destination, None);
        // Blocked.
        for (d, why) in [
            (None, "Choose"),
            (Some(""), "Choose"),
            (Some("C:\\src"), "inside"),
            (Some("c:\\SRC\\sub\\x"), "inside"),
            (Some("C:\\"), "contains"),
        ] {
            let p = plan_output(&v, &t, &req(OutputMode::Copy, d, false), &fs);
            assert!(
                p.blocked.as_deref().unwrap_or("").contains(why),
                "{d:?}: {:?}",
                p.blocked
            );
            assert!(p.steps.is_empty());
        }
        // A sibling whose name starts like the source is not inside it.
        let p = plan_output(&v, &t, &req(OutputMode::Copy, Some("C:\\src2"), false), &fs);
        assert_eq!(p.blocked, None);
        fs.file("D:\\file", 1);
        let p = plan_output(&v, &t, &req(OutputMode::Copy, Some("D:\\file"), false), &fs);
        assert!(p.blocked.unwrap().contains("file"));
    }

    #[test]
    fn collisions_existing_two_members_and_case() {
        let t = table(&[
            ("C:\\s\\a.jpg", "C:\\s"),
            ("C:\\s\\b.jpg", "C:\\s"),
            ("C:\\s\\c.jpg", "C:\\s"),
        ]);
        let v = view_of(&[("group_1", &[(0, "1_1.jpg"), (1, "X.jpg"), (2, "x.JPG")])]);
        let mut fs = MemFs::default();
        fs.dir("D:\\out");
        fs.file("d:\\OUT\\1_1.JPG", 3); // foreign, differs in case only
        let p = plan_output(&v, &t, &req(OutputMode::Copy, Some("D:\\out"), false), &fs);
        let tos: Vec<String> = p
            .files
            .iter()
            .map(|f| f.to.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            tos,
            vec![
                "D:\\out\\1_1 (2).jpg",
                "D:\\out\\X.jpg",
                "D:\\out\\x (2).JPG"
            ]
        );
        assert_eq!(p.renamed_for_collision, 2);
        assert!(p.mkdirs.is_empty(), "the destination exists");
        assert_eq!(p.warnings.len(), 1);
    }

    #[test]
    fn in_place_twice_is_unchanged_and_blocked() {
        let t = table(&[("C:\\s\\1_1.jpg", "C:\\s"), ("C:\\s\\1_2.jpg", "C:\\s")]);
        let v = view_of(&[("group_1", &[(0, "1_1.jpg"), (1, "1_2.jpg")])]);
        let mut fs = MemFs::default();
        fs.file("C:\\s\\1_1.jpg", 10);
        fs.file("C:\\s\\1_2.jpg", 10);
        let p = plan_output(&v, &t, &req(OutputMode::InPlace, None, false), &fs);
        assert_eq!(p.unchanged(), 2);
        assert_eq!(p.file_count(), 0);
        assert!(p.blocked.unwrap().contains("Nothing to do"));
    }

    #[test]
    fn swap_is_a_cycle_through_one_temporary_name() {
        let t = table(&[
            ("C:\\s\\1_1.jpg", "C:\\s"),
            ("C:\\s\\1_2.jpg", "C:\\s"),
            ("C:\\s\\q.jpg", "C:\\s"),
        ]);
        // 0 and 1 swap names; 2 takes 0's old... no: 2 is a chain into nothing.
        let v = view_of(&[("group_1", &[(1, "1_1.jpg"), (0, "1_2.jpg"), (2, "1_3.jpg")])]);
        let mut fs = MemFs::default();
        for p in ["C:\\s\\1_1.jpg", "C:\\s\\1_2.jpg", "C:\\s\\q.jpg"] {
            fs.file(p, 10);
        }
        let p = plan_output(&v, &t, &req(OutputMode::InPlace, None, false), &fs);
        assert_eq!(p.renamed_for_collision, 0);
        assert_eq!(p.steps.len(), 4);
        assert_eq!(p.steps.iter().filter(|s| s.hop).count(), 1);
        let hop = p.steps.iter().find(|s| s.hop).unwrap();
        let name = hop.to.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with('.') && name.ends_with(".igtmp.jpg"),
            "{name}"
        );
        let back = p.steps.iter().find(|s| s.rollback.is_some()).unwrap();
        assert_eq!(back.from, hop.to);
        // Deterministic for the same seed.
        assert_eq!(
            p,
            plan_output(&v, &t, &req(OutputMode::InPlace, None, false), &fs)
        );
    }

    /// Applies the steps one by one to an in-memory file system and checks
    /// that no step ever finds its target taken or its source missing.
    fn simulate(fs: &MemFs, plan: &OutputPlan) -> Result<MemFs, String> {
        let mut fs = fs.clone();
        for d in &plan.mkdirs {
            let k = path_key(d);
            if fs.entries.contains_key(&k) {
                return Err(format!("mkdir of an existing {}", d.display()));
            }
            fs.entries.insert(k, (d.clone(), true, 0, 0));
        }
        for (i, s) in plan.steps.iter().enumerate() {
            let (fk, tk) = (path_key(&s.from), path_key(&s.to));
            if fs.entries.contains_key(&tk) && !(fk == tk && s.kind == StepKind::Move) {
                return Err(format!("step {i} targets an existing {}", s.to.display()));
            }
            if fk == tk {
                return Err(format!("step {i} renames onto itself"));
            }
            let Some(e) = fs.entries.get(&fk).cloned() else {
                return Err(format!("step {i}: no file at {}", s.from.display()));
            };
            if s.kind == StepKind::Move {
                fs.entries.remove(&fk);
            }
            fs.entries.insert(tk, (s.to.clone(), false, e.2, e.3));
        }
        Ok(fs)
    }

    /// The quadratic reference of the target names: plain lists, linear
    /// scans, the rule of IPC.md written out once more.
    fn reference_targets(items: &[(PathBuf, PathBuf)], fs: &MemFs, moves: bool) -> Vec<PathBuf> {
        let eq = |a: &Path, b: &Path| path_key(a) == path_key(b);
        let mut out: Vec<PathBuf> = Vec::new();
        let stays = |k: usize| moves && items[k].0 == items[k].1;
        for (k, (from, want)) in items.iter().enumerate() {
            if stays(k) {
                out.push(from.clone());
                continue;
            }
            let mut n = 1;
            loop {
                let cand = with_suffix(want, n);
                let by_plan = out.iter().any(|o| eq(o, &cand))
                    || (0..items.len()).any(|j| j > k && stays(j) && eq(&items[j].0, &cand));
                let on_disk = fs.entries.values().any(|e| eq(&e.0, &cand));
                let moved_away =
                    moves && (0..items.len()).any(|j| !stays(j) && eq(&items[j].0, &cand));
                if !by_plan && !(on_disk && !moved_away) {
                    out.push(cand);
                    break;
                }
                n += 1;
            }
        }
        out
    }

    /// The cross-check (house rule): random plans (random existing files,
    /// permutations of names inside one folder, case-only differences)
    /// against the step simulator and the quadratic reference.
    #[test]
    fn test_plan_matches_simulator_and_reference() {
        let mut rng = Rng::new(77);
        let mut cycles = 0;
        let mut chains = 0;
        let mut renamed = 0;
        for case in 0..400 {
            let n = 2 + rng.below(9) as usize;
            let mode = [OutputMode::InPlace, OutputMode::Move, OutputMode::Copy][case % 3];
            let mut fs = MemFs::default();
            fs.dir("C:\\s");
            let mut paths = Vec::new();
            for i in 0..n {
                let name = format!(
                    "{}_{}.{}",
                    1 + i % 3,
                    1 + rng.below(4),
                    ["jpg", "JPG", "png"][rng.below(3) as usize]
                );
                let p = format!("C:\\s\\{name}");
                if fs.exists(Path::new(&p)) {
                    continue;
                }
                fs.file(&p, i as u64 + 1);
                paths.push(p);
            }
            // Foreign files.
            for _ in 0..rng.below(3) {
                let p = format!("C:\\s\\{}_{}.jpg", 1 + rng.below(3), 1 + rng.below(4));
                if !fs.exists(Path::new(&p)) {
                    fs.file(&p, 999);
                }
            }
            fs.dir("D:\\out");
            if rng.chance(0.5) {
                fs.file(&format!("D:\\out\\1_{}.JPG", 1 + rng.below(3)), 999);
            }
            let refs: Vec<(&str, &str)> = paths.iter().map(|p| (p.as_str(), "C:\\s")).collect();
            let t = table(&refs);
            // A random permutation of names: mostly the current names of
            // other members (chains and cycles), with case changes.
            let mut members: Vec<(FileId, String)> = Vec::new();
            for id in 0..t.len() as FileId {
                let pick = rng.below(t.len() as u64) as FileId;
                let base = t.get(pick).unwrap().name();
                let mut name = if rng.chance(0.2) {
                    base.to_uppercase()
                } else {
                    base
                };
                if rng.chance(0.15) {
                    name = format!("{}_{}.jpg", 1 + rng.below(3), 1 + rng.below(4));
                }
                members.push((id, name));
            }
            // New names in a view are unique (case-insensitive): drop doubles.
            let mut seen = HashSet::new();
            members.retain(|(_, n)| seen.insert(n.to_lowercase()));
            let mref: Vec<(FileId, &str)> = members.iter().map(|(i, n)| (*i, n.as_str())).collect();
            let v = view_of(&[("group_1", &mref)]);
            let r = OutputRequest {
                mode,
                destination: Some(PathBuf::from("D:\\out")),
                subfolders: false,
                file_ids: None,
                seed: case as u64,
            };
            let plan = plan_output(&v, &t, &r, &fs);
            let items: Vec<(PathBuf, PathBuf)> = members
                .iter()
                .map(|(id, name)| {
                    let from = t.get(*id).unwrap().path.clone();
                    let dir = if mode == OutputMode::InPlace {
                        from.parent().unwrap().to_path_buf()
                    } else {
                        PathBuf::from("D:\\out")
                    };
                    (from, dir.join(name))
                })
                .collect();
            let want = reference_targets(&items, &fs, mode != OutputMode::Copy);
            let got: Vec<PathBuf> = plan.files.iter().map(|f| f.to.clone()).collect();
            assert_eq!(got, want, "case {case}: targets");
            if plan.blocked.is_some() {
                assert_eq!(plan.file_count(), 0, "case {case}: {:?}", plan.blocked);
                continue;
            }
            let after = simulate(&fs, &plan).unwrap_or_else(|e| panic!("case {case}: {e}"));
            // Every file of the plan ends at its target, unique; foreign
            // files are untouched.
            let mut ends = HashSet::new();
            for f in &plan.files {
                let e = after
                    .entries
                    .get(&path_key(&f.to))
                    .unwrap_or_else(|| panic!("case {case}: {} missing", f.to.display()));
                assert_eq!(e.0, f.to, "case {case}: exact name");
                assert_eq!(e.2, fs.metadata(&f.from).unwrap().0, "case {case}: content");
                assert!(ends.insert(path_key(&f.to)));
            }
            for (k, e) in &fs.entries {
                if e.2 == 999 {
                    assert_eq!(
                        after.entries.get(k),
                        Some(e),
                        "case {case}: a foreign file was touched"
                    );
                }
            }
            if mode != OutputMode::Copy {
                let owned: HashSet<String> = plan.files.iter().map(|f| path_key(&f.to)).collect();
                for f in &plan.files {
                    if !owned.contains(&path_key(&f.from)) {
                        assert!(
                            !after.entries.contains_key(&path_key(&f.from)),
                            "case {case}: source left"
                        );
                    }
                }
                assert!(
                    after.entries.keys().all(|k| !k.contains(".igtmp")),
                    "case {case}: temp left"
                );
            }
            cycles += plan.steps.iter().filter(|s| s.hop).count();
            chains += plan
                .steps
                .iter()
                .filter(|s| s.after.is_some() && !s.hop)
                .count();
            renamed += plan.renamed_for_collision;
        }
        // Guard: the fixture really produced cycles, chains and collisions.
        assert!(cycles > 30, "only {cycles} cycles");
        assert!(chains > 60, "only {chains} chained steps");
        assert!(renamed > 30, "only {renamed} collisions");
    }
}
