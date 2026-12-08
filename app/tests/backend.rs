//! The backend end to end: generated images -> analysis -> arrangement ->
//! edits -> output on disk -> undo, all in temporary folders.

mod common;

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use common::{Fixture, Recorder};
use igcore::arrange::MoveTarget;
use igcore::model::{LonerRule, OutputMode, ScanRequest};
use igcore::plan::OutputRequest;
use igcore::scan::{Embed, Embedded};
use imagegrouper::backend::{
    ArrangementDto, Backend, EDITED, EmbedFactory, ScanStatus, model_factory,
};
use imagegrouper::paths::AppPaths;
use serde_json::json;
use tempfile::TempDir;

/// A temporary source folder with the fixture and a temporary data folder.
struct Env {
    tmp: TempDir,
    fx: Fixture,
    paths: AppPaths,
}

impl Env {
    fn new() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let fx = common::fixture(&tmp.path().join("src"));
        let paths = AppPaths::in_dir(&tmp.path().join("data"));
        Env { tmp, fx, paths }
    }

    fn src(&self) -> PathBuf {
        self.tmp.path().join("src")
    }

    fn backend(&self) -> Arc<Backend> {
        Arc::new(Backend::new(self.paths.clone()))
    }

    fn backend_with(&self, f: EmbedFactory) -> Arc<Backend> {
        Arc::new(Backend::with_embedder(self.paths.clone(), f))
    }
}

fn request(folder: &Path) -> ScanRequest {
    ScanRequest {
        folders: vec![folder.to_string_lossy().into_owned()],
        recursive: true,
        use_cache: true,
    }
}

/// Runs an analysis to its end and returns the arrangement.
fn analyse(b: &Arc<Backend>, folder: &Path) -> ArrangementDto {
    let rec = Recorder::new();
    let n = rec.scans_finished();
    b.start_scan(request(folder), rec.clone()).unwrap();
    rec.wait(|r| r.scans_finished() > n);
    let f = rec.scan_finished.lock().unwrap().last().cloned().unwrap();
    assert_eq!(f.status, ScanStatus::Completed, "{:?}", f.message);
    b.results().unwrap()
}

/// An analysis at `similarity` (stored in the settings first).
fn analysed(env: &Env, similarity: u32) -> (Arc<Backend>, ArrangementDto) {
    let b = env.backend();
    b.set_settings(&json!({ "similarity": similarity }))
        .unwrap();
    let a = analyse(&b, &env.src());
    (b, a)
}

fn id_of(a: &ArrangementDto, path: &Path) -> u32 {
    a.files
        .iter()
        .find(|f| Path::new(&f.path) == path)
        .unwrap_or_else(|| panic!("{} not in the analysis", path.display()))
        .id
}

/// The id of the group (kind "group") holding `file`, if any.
fn group_of(a: &ArrangementDto, file: u32) -> Option<u32> {
    a.groups
        .iter()
        .find(|g| g.kind == "group" && g.members.iter().any(|m| m.file_id == file))
        .map(|g| g.id)
}

fn real_groups(a: &ArrangementDto) -> Vec<&imagegrouper::backend::Group> {
    a.groups.iter().filter(|g| g.kind == "group").collect()
}

/// Every album is one group of exactly its three files.
fn assert_albums(env: &Env, a: &ArrangementDto) {
    for album in [&env.fx.page, &env.fx.chart, &env.fx.sky] {
        let ids: Vec<u32> = album.iter().map(|p| id_of(a, p)).collect();
        let g = group_of(a, ids[0]).expect("the album is a group");
        for id in &ids {
            assert_eq!(group_of(a, *id), Some(g));
        }
        let members = &a.groups.iter().find(|x| x.id == g).unwrap().members;
        assert_eq!(members.len(), 3, "the album group holds only its own files");
    }
}

fn output(mode: OutputMode, dest: Option<&Path>, subfolders: bool) -> OutputRequest {
    OutputRequest {
        mode,
        destination: dest.map(Path::to_path_buf),
        subfolders,
        file_ids: None,
        seed: 7,
    }
}

/// Runs an output to its end.
fn run_output(b: &Arc<Backend>, req: &OutputRequest) -> imagegrouper::backend::OutputReportDto {
    let rec = Recorder::new();
    b.apply_output(req, rec.clone()).unwrap();
    rec.wait(|r| r.outputs_finished() > 0);
    rec.output_finished.lock().unwrap()[0].clone()
}

/// Every file name in `dir` and below, relative, sorted.
fn listing(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                out.push(p.strip_prefix(base).unwrap().display().to_string());
            }
        }
    }
    let mut out = Vec::new();
    if dir.exists() {
        walk(dir, dir, &mut out);
    }
    out.sort();
    out
}

#[test]
fn an_analysis_gives_the_arrangement() {
    let env = Env::new();
    let (b, a) = analysed(&env, 85);
    assert_eq!(a.files.len(), 11);
    assert_eq!(a.similarity, 85);
    assert_eq!(a.folders, vec![env.src().to_string_lossy().into_owned()]);
    assert_eq!(a.error_count, 1, "junk.jpg");
    assert!(a.errors[0].path.ends_with("junk.jpg"));
    assert_eq!(a.summary.scanned, 11);
    assert_eq!(a.summary.failed, 1);
    assert!(!a.capped);
    assert!(!a.edited);
    assert_eq!(
        (a.edit_undo_depth, a.edit_redo_depth, a.history_depth),
        (0, 0, 0)
    );
    assert_albums(&env, &a);
    // The two unrelated pictures match nothing: rule "own" makes them singles.
    for p in [&env.fx.noise, &env.fx.bands] {
        let id = id_of(&a, p);
        assert_eq!(group_of(&a, id), None);
        assert!(
            a.groups
                .iter()
                .any(|g| g.kind == "single" && g.members[0].file_id == id)
        );
    }
    assert_eq!(a.summary.groups, 3);
    assert_eq!(a.summary.grouped, 9);
    assert_eq!(a.summary.loners, 2);
    // Exemplar first with match 100, names numbered in view order.
    for (i, g) in real_groups(&a).iter().enumerate() {
        assert!(g.members[0].exemplar);
        assert_eq!(g.members[0].match_pct, 100.0);
        assert_eq!(g.name, (i + 1).to_string());
        assert_eq!(g.folder_name, format!("group_{}", i + 1));
        assert!(g.members[1].new_name.starts_with(&format!("{}_2.", i + 1)));
    }
    // JSON keys as in IPC.md.
    let v = serde_json::to_value(&a).unwrap();
    for k in [
        "scanId",
        "folders",
        "similarity",
        "loners",
        "files",
        "groups",
        "excluded",
        "omitted",
        "written",
        "summary",
        "errors",
        "errorCount",
        "capped",
        "edited",
        "editUndoDepth",
        "editRedoDepth",
        "historyDepth",
    ] {
        assert!(v.get(k).is_some(), "{k}");
    }
    assert_eq!(v["groups"][0]["members"][0]["match"], 100.0);
    assert!(v["files"][0].get("modified").is_some());
    // The progress went through the three phases.
    // Thumbnails: a file id serves its picture; anything else is a 404.
    let ok = b.thumb_now(&format!("/{}/{}", a.scan_id, a.files[0].id), Some("w=200"));
    assert_eq!(ok.status, 200);
    assert!(ok.immutable);
    assert_eq!(
        b.thumb_now(&format!("/{}/999", a.scan_id), Some("w=200"))
            .status,
        404
    );
    assert_eq!(
        b.thumb_now(&format!("/{}/0", a.scan_id + 1), Some("w=200"))
            .status,
        404
    );
    // A second analysis reads the vectors from the cache.
    let again = analyse(&b, &env.src());
    assert_eq!(again.summary.cached, 11);
    assert_ne!(again.scan_id, a.scan_id);
    assert!(b.cache_info().entries >= 11);
}

#[test]
fn progress_events_cover_every_phase() {
    let env = Env::new();
    let b = env.backend();
    let rec = Recorder::new();
    let started = b.start_scan(request(&env.src()), rec.clone()).unwrap();
    rec.wait(|r| r.scans_finished() > 0);
    let p = rec.scan_progress.lock().unwrap();
    let phases: Vec<String> = p
        .iter()
        .map(|x| {
            serde_json::to_value(x.phase)
                .unwrap()
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    for ph in ["discovering", "embedding", "grouping"] {
        assert!(phases.iter().any(|x| x == ph), "{ph}");
    }
    assert!(p.iter().all(|x| x.scan_id == started.scan_id));
}

#[test]
fn the_similarity_regroups_from_memory_and_respects_edits() {
    let env = Env::new();
    let (b, a) = analysed(&env, 85);
    // Remove every source file: a regroup reads no file.
    let hidden = env.tmp.path().join("hidden");
    std::fs::rename(env.src(), &hidden).unwrap();
    let low = b.set_similarity(30, false).unwrap();
    assert_eq!(low.similarity, 30);
    assert!(real_groups(&low).len() <= real_groups(&a).len());
    assert_eq!(low.summary.grouped + low.summary.loners, 11);
    let high = b.set_similarity(85, false).unwrap();
    assert_albums(&env, &high);
    assert_eq!(b.settings().similarity, 85);
    // Out of range is clamped to 30..95.
    assert_eq!(b.set_similarity(200, false).unwrap().similarity, 95);
    let back = b.set_similarity(85, false).unwrap();
    std::fs::rename(&hidden, env.src()).unwrap();

    // An edit makes the next similarity change ask first.
    let noise = id_of(&back, &env.fx.noise);
    let bands = id_of(&back, &env.fx.bands);
    let edited = b.move_files(&[noise, bands], MoveTarget::New).unwrap();
    assert!(edited.edited);
    assert_eq!(b.set_similarity(80, false).unwrap_err(), EDITED);
    let fresh = b.set_similarity(80, true).unwrap();
    assert!(!fresh.edited);
    assert_eq!((fresh.edit_undo_depth, fresh.edit_redo_depth), (0, 0));
    assert_eq!(fresh.similarity, 80);
}

#[test]
fn every_edit_and_its_undo_and_redo() {
    let env = Env::new();
    let (b, a) = analysed(&env, 85);
    let page: Vec<u32> = env.fx.page.iter().map(|p| id_of(&a, p)).collect();
    let chart: Vec<u32> = env.fx.chart.iter().map(|p| id_of(&a, p)).collect();
    let noise = id_of(&a, &env.fx.noise);
    let bands = id_of(&a, &env.fx.bands);
    let gp = group_of(&a, page[0]).unwrap();
    let gc = group_of(&a, chart[0]).unwrap();

    // move_files: into a group, to a new group, back to loners, excluded.
    let r = b.move_files(&[noise], MoveTarget::Group(gp)).unwrap();
    assert_eq!(group_of(&r, noise), Some(gp));
    assert!(r.edited);
    assert_eq!(r.edit_undo_depth, 1);
    let r = b.move_files(&[bands, noise], MoveTarget::New).unwrap();
    let gn = group_of(&r, bands).unwrap();
    assert_eq!(group_of(&r, noise), Some(gn));
    let r = b.move_files(&[bands], MoveTarget::Loners).unwrap();
    // A group left with one image becomes a loner.
    assert_eq!(group_of(&r, noise), None);
    let r = b.move_files(&[noise], MoveTarget::Excluded).unwrap();
    assert_eq!(r.excluded, vec![noise]);
    assert_eq!(r.summary.excluded, 1);

    // undo and redo
    let r = b.undo_edit().unwrap();
    assert!(r.excluded.is_empty());
    assert_eq!(r.edit_redo_depth, 1);
    let r = b.redo_edit().unwrap();
    assert_eq!(r.excluded, vec![noise]);
    assert!(b.redo_edit().is_err());

    // merge_groups: the first id keeps its identity.
    let r = b.merge_groups(&[gp, gc]).unwrap();
    assert_eq!(group_of(&r, chart[0]), Some(gp));
    assert!(r.groups.iter().all(|g| g.id != gc));
    // split_group: two groups again.
    let r = b.split_group(gp).unwrap();
    let after: Vec<Option<u32>> = page
        .iter()
        .chain(&chart)
        .map(|i| group_of(&r, *i))
        .collect();
    assert!(after.iter().all(Option::is_some));
    assert_eq!(real_groups(&r).len(), 3);
    assert!(b.split_group(424_242).is_err());

    // rename_group: rules of IPC.md.
    let r = b.rename_group(gp, "  Beach. ").unwrap();
    let g = r.groups.iter().find(|g| g.id == gp).unwrap();
    assert_eq!(
        (g.name.as_str(), g.folder_name.as_str(), g.custom),
        ("Beach", "Beach", true)
    );
    assert!(g.members[0].new_name.starts_with("Beach_1."));
    for bad in ["123", "a/b", "CON", &"x".repeat(81)] {
        assert!(b.rename_group(gp, bad).is_err(), "{bad}");
    }
    let other = real_groups(&r).iter().find(|g| g.id != gp).unwrap().id;
    assert!(
        b.rename_group(other, "beach").is_err(),
        "names compare without case"
    );
    let r = b.rename_group(gp, "").unwrap();
    assert!(!r.groups.iter().find(|g| g.id == gp).unwrap().custom);

    // dissolve_group: the members match nothing. (After the merge and the
    // split, the half with the exemplar kept the id, so look the group up.)
    let gd = group_of(&r, page[0]).unwrap();
    let members: Vec<u32> = r
        .groups
        .iter()
        .find(|g| g.id == gd)
        .unwrap()
        .members
        .iter()
        .map(|m| m.file_id)
        .collect();
    let r = b.dissolve_group(gd).unwrap();
    assert!(r.groups.iter().all(|g| g.id != gd));
    assert!(members.iter().all(|i| group_of(&r, *i).is_none()));
    // attach_loners: the page files are 85% alike or more; they join a
    // group only when one is near, else the command rejects.
    let _ = b.attach_loners();

    // set_loners: kept edits, stored in the settings.
    let r = b.set_loners(LonerRule::Together).unwrap();
    assert_eq!(r.loners, LonerRule::Together);
    assert!(r.groups.iter().any(|g| g.kind == "loners"));
    let r = b.set_loners(LonerRule::Omit).unwrap();
    assert!(!r.omitted.is_empty());
    assert!(r.groups.iter().all(|g| g.kind == "group"));
    assert_eq!(b.settings().loners, LonerRule::Omit);

    // Undo all the way back to the engine's arrangement.
    let mut r = b.results().unwrap();
    while r.edit_undo_depth > 0 {
        r = b.undo_edit().unwrap();
    }
    assert!(b.undo_edit().is_err());
    assert_albums(&env, &r);
}

#[test]
fn attach_loners_joins_a_near_group() {
    let env = Env::new();
    let (b, a) = analysed(&env, 85);
    let page: Vec<u32> = env.fx.page.iter().map(|p| id_of(&a, p)).collect();
    let gp = group_of(&a, page[0]).unwrap();
    // Make one page file a loner: it is close to its own album.
    let r = b.move_files(&[page[2]], MoveTarget::Loners).unwrap();
    assert_eq!(group_of(&r, page[2]), None);
    let r = b.attach_loners().unwrap();
    assert_eq!(group_of(&r, page[2]), Some(gp));
    assert_eq!(r.edit_undo_depth, 2);
}

#[test]
fn copy_output_and_its_undo() {
    let env = Env::new();
    let (b, a) = analysed(&env, 85);
    let dest = env.tmp.path().join("out");
    let before = listing(&env.src());
    // Blocked: inside a source folder, or no destination.
    let plan = b
        .preview_output(&output(OutputMode::Copy, Some(&env.src().join("x")), false))
        .unwrap();
    assert!(plan.blocked.is_some());
    assert!(
        b.preview_output(&output(OutputMode::Copy, None, false))
            .unwrap()
            .blocked
            .is_some()
    );
    assert!(
        b.apply_output(&output(OutputMode::Copy, None, false), Recorder::new())
            .is_err()
    );

    let req = output(OutputMode::Copy, Some(&dest), true);
    let plan = b.preview_output(&req).unwrap();
    assert_eq!(plan.files, 11);
    assert!(plan.blocked.is_none());
    assert_eq!(plan.samples.len(), 6);
    assert!(plan.folders_to_create >= 4);
    let rep = run_output(&b, &req);
    assert_eq!(rep.done, 11);
    assert!(rep.failed.is_empty() && rep.skipped.is_empty() && !rep.cancelled);
    assert_eq!(rep.history_depth, 1);
    // On disk: every member under its group's subfolder with its new name.
    let got = listing(&dest);
    assert_eq!(got.len(), 11);
    for g in &a.groups {
        for m in &g.members {
            let p = dest.join(&g.folder_name).join(&m.new_name);
            assert!(p.is_file(), "{}", p.display());
        }
    }
    assert_eq!(listing(&env.src()), before, "copy only reads the sources");
    // The paths of the arrangement did not change.
    assert_eq!(b.results().unwrap().files, a.files);

    let h = b.history();
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].mode, OutputMode::Copy);
    assert_eq!(h[0].files, 11);
    assert!(h[0].can_undo);
    let u = b.undo_output().unwrap();
    assert_eq!(u.removed, 11);
    assert_eq!(u.remaining, 0);
    assert_eq!(u.history_depth, 0);
    assert!(listing(&dest).is_empty());
    assert!(b.undo_output().is_err());
    assert_eq!(listing(&env.src()), before);
}

#[test]
fn move_output_and_its_undo_update_the_paths() {
    let env = Env::new();
    let (b, a) = analysed(&env, 85);
    let dest = env.tmp.path().join("moved");
    let req = output(OutputMode::Move, Some(&dest), false);
    let rep = run_output(&b, &req);
    assert_eq!(rep.done, 11);
    assert_eq!(listing(&dest).len(), 11);
    assert_eq!(listing(&env.src()), vec!["junk.jpg".to_string()]);
    let after = b.results().unwrap();
    for f in &after.files {
        assert!(Path::new(&f.path).starts_with(&dest), "{}", f.path);
        assert!(Path::new(&f.path).is_file());
        assert_eq!(f.folder, dest.to_string_lossy());
    }
    // Every file is written: no group is shown. The ids and the thumbnails
    // stay.
    assert!(after.groups.is_empty());
    assert_eq!(after.written.len(), 11);
    assert_eq!(after.summary.written, 11);
    let t = b.thumb_now(&format!("/{}/{}", a.scan_id, a.files[3].id), Some("w=300"));
    assert_eq!(t.status, 200);
    // The cache follows the files: a new analysis of the destination
    // reads every vector from it.
    let b2 = env.backend();
    assert_eq!(analyse(&b2, &dest).summary.cached, 11);
    drop(b2);

    let u = b.undo_output().unwrap();
    assert_eq!(u.restored, 11);
    assert_eq!(u.remaining, 0);
    let back = b.results().unwrap();
    assert_eq!(back.files, a.files, "the original paths are back");
    assert_eq!(back.groups, a.groups, "the same groups come back");
    assert!(back.written.is_empty());
    assert!(listing(&dest).is_empty());
    assert_eq!(listing(&env.src()).len(), 12);
}

#[test]
fn in_place_output_and_its_undo() {
    let env = Env::new();
    let (b, a) = analysed(&env, 85);
    let req = output(OutputMode::InPlace, None, false);
    let plan = b.preview_output(&req).unwrap();
    assert_eq!(plan.files, 11);
    let rep = run_output(&b, &req);
    assert_eq!(rep.done, 11);
    assert_eq!(rep.destination, None);
    let after = b.results().unwrap();
    for g in &a.groups {
        for m in &g.members {
            let f = after.files.iter().find(|f| f.id == m.file_id).unwrap();
            assert_eq!(f.name, m.new_name);
            assert!(Path::new(&f.path).is_file());
        }
    }
    // Run again: every file is written, nothing to do.
    assert_eq!(after.written.len(), 11);
    let again = b.preview_output(&req).unwrap();
    assert_eq!(again.files, 0);
    assert!(again.blocked.is_some());
    assert!(b.apply_output(&req, Recorder::new()).is_err());

    let u = b.undo_output().unwrap();
    assert_eq!(u.restored, 11);
    assert_eq!(b.results().unwrap().files, a.files);
    for f in &a.files {
        assert!(Path::new(&f.path).is_file());
    }
}

#[test]
fn the_history_survives_a_restart() {
    let env = Env::new();
    let (b, _) = analysed(&env, 85);
    let dest = env.tmp.path().join("copies");
    run_output(&b, &output(OutputMode::Copy, Some(&dest), false));
    let before = b.history();
    drop(b);

    let b = env.backend();
    assert!(b.results().is_none());
    let h = b.history();
    assert_eq!(h, before);
    assert_eq!(h.len(), 1);
    assert!(h[0].can_undo);
    let u = b.undo_output().unwrap();
    assert_eq!(u.removed, 11);
    assert!(listing(&dest).is_empty());
    assert_eq!(b.history()[0].remaining, 0);
    b.clear_history().unwrap();
    assert!(b.history().is_empty());
}

#[test]
fn a_new_analysis_keeps_the_output_history_and_clears_the_edits() {
    let env = Env::new();
    let (b, a) = analysed(&env, 85);
    let dest = env.tmp.path().join("copies");
    b.move_files(&[a.files[0].id], MoveTarget::Excluded)
        .unwrap();
    let r = run_output(&b, &output(OutputMode::Copy, Some(&dest), false));
    assert_eq!(r.done, 10);
    assert_eq!(b.results().unwrap().written.len(), 10);
    let again = analyse(&b, &env.src());
    assert!(!again.edited);
    assert_eq!(again.edit_undo_depth, 0);
    assert_eq!(again.history_depth, 1);
    // A new analysis starts with nothing written.
    assert!(again.written.is_empty());
    assert_eq!(again.summary.written, 0);
}

/// The paths an output of `files` writes, from the names of `a`.
fn planned_paths(a: &ArrangementDto, subfolders: bool, files: &[u32]) -> Vec<String> {
    let mut out = Vec::new();
    for g in &a.groups {
        for m in &g.members {
            if files.contains(&m.file_id) {
                let p = if subfolders {
                    Path::new(&g.folder_name).join(&m.new_name)
                } else {
                    PathBuf::from(&m.new_name)
                };
                out.push(p.display().to_string());
            }
        }
    }
    out
}

fn all_members(a: &ArrangementDto) -> Vec<u32> {
    a.groups
        .iter()
        .flat_map(|g| g.members.iter().map(|m| m.file_id))
        .collect()
}

/// IPC.md "Writing part of the arrangement" end to end: a selection is
/// copied, leaves the window and keeps its names; the rest goes to the same
/// destination with subfolders, the names continue, nothing gets " (2)";
/// the undo of each output brings its files back.
#[test]
fn a_selection_then_the_rest_and_their_undo() {
    let env = Env::new();
    let (b, a) = analysed(&env, 85);
    let dest = env.tmp.path().join("parts");
    let groups = real_groups(&a);
    let (g1, g2) = (groups[0].clone(), groups[1].clone());
    assert_eq!((g1.name.as_str(), g2.name.as_str()), ("1", "2"));
    // Two tiles of group 1, every member of group 2 (its header ticked),
    // and an id that is not in the analysis.
    let mut sel: Vec<u32> = g1.members[..2].iter().map(|m| m.file_id).collect();
    sel.extend(g2.members.iter().map(|m| m.file_id));
    sel.push(9_999);
    let mut req = output(OutputMode::Copy, Some(&dest), false);
    req.file_ids = Some(sel.clone());
    let plan = b.preview_output(&req).unwrap();
    assert_eq!((plan.files, plan.left_out), (5, 1));
    assert!(plan.blocked.is_none());
    let mut first_paths = planned_paths(&a, false, &sel);
    let rep = run_output(&b, &req);
    assert_eq!(rep.done, 5);

    let r = b.results().unwrap();
    let mut written = sel[..5].to_vec();
    written.sort_unstable();
    assert_eq!(r.written, written);
    assert_eq!(r.summary.written, 5);
    assert!(all_members(&r).iter().all(|f| !written.contains(f)));
    let g = r.groups.iter().find(|g| g.id == g1.id).unwrap();
    assert_eq!((g.kind, g.name.as_str(), g.written), ("group", "1", 2));
    assert_eq!(g.members.len(), 1);
    assert!(g.members[0].new_name.starts_with("1_3."));
    assert!(
        r.groups.iter().all(|g| g.id != g2.id),
        "group 2 is all written"
    );
    let names: Vec<&str> = r.groups.iter().map(|g| g.name.as_str()).collect();
    assert!(!names.contains(&"2"), "2 has written files: {names:?}");
    // Group 1 (one image left) now sorts after the album of three, which
    // takes the next free number: 3.
    assert_eq!(names[..2], ["3", "1"]);
    // A selection of written files only cannot be written.
    let mut again = output(OutputMode::Copy, Some(&dest), false);
    again.file_ids = Some(written.clone());
    let p = b.preview_output(&again).unwrap();
    assert_eq!(
        p.blocked.as_deref(),
        Some("None of the selected images can be written.")
    );
    assert_eq!(p.left_out, 5);
    // Written files cannot be edited.
    assert!(b.move_files(&[written[0]], MoveTarget::Loners).is_err());

    // The rest, to the same destination, with subfolders.
    let rest = all_members(&r);
    assert_eq!(rest.len(), 6);
    let req2 = output(OutputMode::Copy, Some(&dest), true);
    let plan2 = b.preview_output(&req2).unwrap();
    assert_eq!(
        (plan2.files, plan2.left_out, plan2.renamed_for_collision),
        (6, 0, 0)
    );
    let second_paths = planned_paths(&r, true, &rest);
    assert!(second_paths.iter().any(|p| p.starts_with("group_1\\1_3.")));
    let rep2 = run_output(&b, &req2);
    assert_eq!(rep2.done, 6);
    first_paths.extend(second_paths);
    first_paths.sort();
    let got = listing(&dest);
    assert_eq!(got, first_paths, "every file at its planned name");
    assert!(got.iter().all(|p| !p.contains(" (")), "no \" (2)\" name");
    let r2 = b.results().unwrap();
    assert_eq!(r2.written.len(), 11);
    assert!(r2.groups.is_empty());

    // Undo the second output, then the first.
    let u = b.undo_output().unwrap();
    assert_eq!((u.removed, u.remaining), (6, 0));
    let back = b.results().unwrap();
    assert_eq!(back.written, written);
    assert_eq!(back.groups, r.groups, "the rest is back as it was");
    let u = b.undo_output().unwrap();
    assert_eq!((u.removed, u.remaining), (5, 0));
    let back = b.results().unwrap();
    assert!(back.written.is_empty());
    assert_eq!(back.summary.written, 0);
    assert_eq!(back.groups, a.groups, "the full arrangement is back");
    assert!(listing(&dest).is_empty());
}

/// `set_similarity` regroups only the files that are not written; their
/// numbers stay reserved.
#[test]
fn a_regroup_leaves_the_written_files_out() {
    let env = Env::new();
    let (b, a) = analysed(&env, 85);
    let dest = env.tmp.path().join("parts");
    let g1 = real_groups(&a)[0].clone();
    let ids: Vec<u32> = g1.members.iter().map(|m| m.file_id).collect();
    let mut req = output(OutputMode::Copy, Some(&dest), false);
    req.file_ids = Some(ids.clone());
    run_output(&b, &req);
    for sim in [30, 85] {
        let r = b.set_similarity(sim, true).unwrap();
        let mut w = ids.clone();
        w.sort_unstable();
        assert_eq!(r.written, w);
        assert!(all_members(&r).iter().all(|f| !ids.contains(f)));
        assert_eq!(all_members(&r).len() + r.omitted.len(), 8);
        assert!(r.groups.iter().all(|g| g.name != "1"), "1 stays reserved");
        assert_eq!(r.summary.grouped + r.summary.loners, 8);
    }
    let r = b.results().unwrap();
    assert_eq!(real_groups(&r).len(), 2);
    assert_eq!(real_groups(&r)[0].name, "2");
}

/// An embedder that blocks until released, to hold an analysis open.
struct Gate {
    rx: Mutex<mpsc::Receiver<()>>,
}

impl Embed for Gate {
    fn embed(&self, _path: &Path) -> Result<Embedded, String> {
        let _ = self.rx.lock().unwrap().recv();
        Ok(Embedded {
            vector: [1.0 / (384f32).sqrt(); 384],
            width: 1,
            height: 1,
            format: "PNG".into(),
        })
    }
}

#[test]
fn commands_reject_while_an_analysis_runs() {
    let env = Env::new();
    // First a real arrangement to edit.
    let (real, a) = analysed(&env, 85);
    drop(real);
    let (tx, rx) = mpsc::channel::<()>();
    let gate = Arc::new(Gate { rx: Mutex::new(rx) });
    let calls = Arc::new(Mutex::new(0));
    let factory: EmbedFactory = {
        let calls = calls.clone();
        let real = model_factory();
        Arc::new(move || {
            let mut n = calls.lock().unwrap();
            *n += 1;
            if *n == 1 {
                real()
            } else {
                Ok(gate.clone() as Arc<dyn Embed + Send + Sync>)
            }
        })
    };
    let b = env.backend_with(factory);
    // The first analysis (real model), without the cache so the second one
    // has to embed.
    let rec = Recorder::new();
    let mut req = request(&env.src());
    req.use_cache = false;
    b.start_scan(req.clone(), rec.clone()).unwrap();
    rec.wait(|r| r.scans_finished() == 1);
    assert!(b.results().is_some());

    // The second analysis blocks in the embedder.
    b.start_scan(req.clone(), rec.clone()).unwrap();
    assert!(b.is_scanning());
    let busy = |r: Result<ArrangementDto, String>| {
        assert!(r.unwrap_err().contains("analysis is running"));
    };
    busy(b.set_similarity(70, true));
    busy(b.move_files(&[a.files[0].id], MoveTarget::Excluded));
    busy(b.merge_groups(&[1, 2]));
    busy(b.split_group(1));
    busy(b.attach_loners());
    busy(b.dissolve_group(1));
    busy(b.rename_group(1, "x"));
    busy(b.undo_edit());
    busy(b.redo_edit());
    busy(b.set_loners(LonerRule::Own));
    let dest = env.tmp.path().join("o");
    assert!(
        b.preview_output(&output(OutputMode::Copy, Some(&dest), false))
            .is_err()
    );
    assert!(
        b.apply_output(
            &output(OutputMode::Copy, Some(&dest), false),
            Recorder::new()
        )
        .is_err()
    );
    assert!(b.undo_output().unwrap_err().contains("analysis is running"));
    assert!(b.clear_cache().is_err());
    assert!(b.start_scan(req.clone(), rec.clone()).is_err());
    // The old arrangement is still there.
    assert!(b.results().is_some());

    b.cancel_scan();
    drop(tx); // releases every blocked embed call
    rec.wait(|r| r.scans_finished() == 2);
    assert_eq!(
        rec.scan_finished.lock().unwrap()[1].status,
        ScanStatus::Cancelled
    );
    // A cancelled analysis changes nothing.
    let r = b.results().unwrap();
    assert_eq!(r.files.len(), 11);
    assert!(b.set_similarity(85, true).is_ok());
}

#[test]
fn a_model_that_cannot_start_fails_the_analysis() {
    let env = Env::new();
    let b = env.backend_with(Arc::new(|| Err("no model".to_string())));
    let rec = Recorder::new();
    b.start_scan(request(&env.src()), rec.clone()).unwrap();
    rec.wait(|r| r.scans_finished() == 1);
    let f = rec.scan_finished.lock().unwrap()[0].clone();
    assert_eq!(f.status, ScanStatus::Failed);
    assert_eq!(f.message.as_deref(), Some("no model"));
    assert!(b.results().is_none());
    assert!(!b.is_scanning());
    // Without an arrangement, the grouping commands reject.
    assert!(b.set_similarity(60, false).is_err());
    assert!(b.undo_edit().is_err());
    assert!(b.start_scan(request(&env.src()), rec.clone()).is_ok());
    rec.wait(|r| r.scans_finished() == 2);
}

#[test]
fn start_scan_rejects_an_empty_request_and_settings_persist() {
    let env = Env::new();
    let b = env.backend();
    let empty = ScanRequest {
        folders: vec!["  ".into()],
        recursive: true,
        use_cache: true,
    };
    assert!(b.start_scan(empty, Recorder::new()).is_err());
    let s = b
        .set_settings(&json!({"similarity": 1000, "thumbSize": 200, "theme": "light", "extra": 1}))
        .unwrap();
    assert_eq!(s.similarity, igcore::vector::DEFAULT_SIMILARITY);
    assert_eq!(s.thumb_size, 200);
    let b2 = env.backend();
    assert_eq!(b2.settings().thumb_size, 200);
    assert_eq!(b2.settings_json()["extra"], 1);
    let info = b2.app_info();
    assert_eq!(info.version, "3.0.0");
    assert!(info.history_path.ends_with("history"));
}
