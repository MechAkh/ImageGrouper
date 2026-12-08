//! The app state and the IPC commands (docs/IPC.md), without Tauri types.
//!
//! Locking: one `Mutex<State>` for the analysis, the arrangement and what
//! runs; one `Mutex<Settings>`; one `Mutex<History>` for the output
//! journals. No lock is held across an analysis, a regroup, an output, an
//! undo or a thumbnail render: each command takes what it needs under the
//! lock, works without it, and stores its result under the lock again.
//! The history lock is never taken while the state lock is held.
//!
//! State rules: one analysis at a time; grouping, edit, output and undo
//! commands reject while an analysis, an output or an output undo runs; a
//! completed analysis replaces the arrangement and its edit history, never
//! the output history.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use igcore::FileId;
use igcore::arrange::{Arrangement, GroupKind, MoveTarget, View};
use igcore::cache::Cache;
use igcore::cluster::{EngineAttacher, EngineOracle, group, group_subset};
use igcore::files::FileTable;
use igcore::journal::History;
use igcore::model::{
    CacheInfo, LonerRule, OutputMode, Phase, ScanError, ScanProgress, ScanRequest,
};
use igcore::plan::{OutputPlan, OutputRequest, RealFs, plan_output};
use igcore::scan::{Embed, ScanOptions, ScanOutcome, scan};
use igcore::settings::Settings;
use igcore::vector::{MAX_SIMILARITY, MIN_SIMILARITY, Store};
use igimg::{ThumbCache, ThumbError, Thumbnail};
use serde::Serialize;
use serde_json::Value;

use crate::embed::ModelEmbed;
use crate::paths::AppPaths;
use crate::thumbproto;

// ---- events ------------------------------------------------------------

/// Where analysis events go (`scan-progress`, `scan-finished`).
pub trait ScanEvents: Send + Sync {
    /// A `scan-progress` event.
    fn progress(&self, p: &ScanProgress);
    /// The one `scan-finished` event of an analysis.
    fn finished(&self, f: &ScanFinished);
}

/// Where output events go (`output-progress`, `output-finished`).
pub trait OutputEvents: Send + Sync {
    /// An `output-progress` event.
    fn progress(&self, p: &OutputProgress);
    /// The one `output-finished` event of an output.
    fn finished(&self, r: &OutputReportDto);
}

/// Makes the embedder of one analysis. The app's makes [`ModelEmbed`]; it
/// is made per analysis, so the model sessions (about 47 MB each) are freed
/// when the analysis ends.
pub type EmbedFactory = Arc<dyn Fn() -> Result<Arc<dyn Embed + Send + Sync>, String> + Send + Sync>;

/// The app's embedder factory: the model with [`igembed::default_sessions`]
/// sessions, the first one built before the analysis starts.
pub fn model_factory() -> EmbedFactory {
    Arc::new(|| {
        let m = ModelEmbed::new(igembed::default_sessions());
        m.warm_up()
            .map_err(|e| format!("The image model could not start: {e}"))?;
        Ok(Arc::new(m) as Arc<dyn Embed + Send + Sync>)
    })
}

// ---- IPC types -----------------------------------------------------------

/// The `start_scan` result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanStarted {
    /// The id of the new analysis.
    pub scan_id: u64,
}

/// How an analysis ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanStatus {
    /// It ran to the end; call `get_results`.
    Completed,
    /// `cancel_scan`.
    Cancelled,
    /// An error stopped it.
    Failed,
}

/// `ScanFinished`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanFinished {
    /// The analysis.
    pub scan_id: u64,
    /// How it ended.
    pub status: ScanStatus,
    /// The error text when failed.
    pub message: Option<String>,
}

/// `FileEntry`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    /// Unique within one analysis.
    pub id: u32,
    /// Full path now.
    pub path: String,
    /// File name now.
    pub name: String,
    /// Containing folder now.
    pub folder: String,
    /// The scanned folder the file was found under.
    pub root: String,
    /// Bytes.
    pub size: u64,
    /// Unix epoch milliseconds.
    pub modified: i64,
    /// Pixels.
    pub width: u32,
    /// Pixels.
    pub height: u32,
    /// "JPEG", "PNG", …
    pub format: String,
}

/// `Member`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    /// The file.
    pub file_id: u32,
    /// The most typical image of the group.
    pub exemplar: bool,
    /// Similarity to the exemplar, 0..100, one decimal.
    #[serde(rename = "match")]
    pub match_pct: f64,
    /// The file name the output gives it.
    pub new_name: String,
}

/// `Group`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    /// Stable for the life of the arrangement.
    pub id: u32,
    /// "group", "single" or "loners".
    pub kind: &'static str,
    /// The prefix of the new names.
    pub name: String,
    /// The subfolder name.
    pub folder_name: String,
    /// The user typed the name.
    pub custom: bool,
    /// Exemplar first.
    pub members: Vec<Member>,
    /// Mean match, one decimal.
    pub cohesion: f64,
    /// The user changed its members.
    pub edited: bool,
    /// Files already written under this group's name (not in `members`).
    pub written: usize,
}

/// `Summary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// Image files with a vector.
    pub scanned: u64,
    /// Vectors from the cache.
    pub cached: u64,
    /// Unreadable files.
    pub failed: u64,
    /// Online-only files skipped.
    pub skipped: u64,
    /// Groups of kind "group".
    pub groups: u64,
    /// Images inside them.
    pub grouped: u64,
    /// Images that match nothing.
    pub loners: u64,
    /// Images the user left out.
    pub excluded: u64,
    /// Images already written by an output of this arrangement.
    pub written: u64,
    /// Time of the analysis.
    pub elapsed_ms: u64,
}

/// `Arrangement`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrangementDto {
    /// The analysis.
    pub scan_id: u64,
    /// The folders as requested.
    pub folders: Vec<String>,
    /// The level the engine grouped at.
    pub similarity: u32,
    /// The loner rule.
    pub loners: LonerRule,
    /// Every image with a vector.
    pub files: Vec<FileEntry>,
    /// The groups in view order.
    pub groups: Vec<Group>,
    /// File ids left out of the output.
    pub excluded: Vec<u32>,
    /// Rule "omit": the images that match nothing.
    pub omitted: Vec<u32>,
    /// File ids already written by an output of this arrangement.
    pub written: Vec<u32>,
    /// The counts.
    pub summary: Summary,
    /// At most 2,000 errors.
    pub errors: Vec<ScanError>,
    /// All errors.
    pub error_count: u64,
    /// The pair search hit its limit: the groups are incomplete.
    pub capped: bool,
    /// Groups were changed by hand since the engine grouped.
    pub edited: bool,
    /// Steps `undo_edit` can take back.
    pub edit_undo_depth: usize,
    /// Steps `redo_edit` can take again.
    pub edit_redo_depth: usize,
    /// Output operations `undo_output` can undo now.
    pub history_depth: usize,
}

/// `PlanSample`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanSampleDto {
    /// The file.
    pub file_id: u32,
    /// From.
    pub from: String,
    /// To.
    pub to: String,
}

/// `OutputPlan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputPlanDto {
    /// The mode.
    pub mode: OutputMode,
    /// Files that will be copied, moved or renamed.
    pub files: usize,
    /// In place: files that already have their new name and place.
    pub unchanged: usize,
    /// Selected files that cannot be written and are not in the plan.
    pub left_out: usize,
    /// Folders the output creates.
    pub folders_to_create: usize,
    /// Files that get a " (2)" name.
    pub renamed_for_collision: usize,
    /// At most 6.
    pub samples: Vec<PlanSampleDto>,
    /// Total size.
    pub bytes: u64,
    /// Why the output cannot run.
    pub blocked: Option<String>,
    /// Shown in the confirm dialog.
    pub warnings: Vec<String>,
}

/// The `apply_output` result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputStarted {
    /// The operation.
    pub op_id: u64,
}

/// `OutputProgress`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputProgress {
    /// The operation.
    pub op_id: u64,
    /// Files done.
    pub done: usize,
    /// Files in all.
    pub total: usize,
    /// The file in hand.
    pub current: Option<String>,
}

/// A file the output did not touch, with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileReason {
    /// The file.
    pub file_id: u32,
    /// Why.
    pub reason: String,
}

/// A file the output could not handle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMessage {
    /// The file.
    pub file_id: u32,
    /// What went wrong.
    pub message: String,
}

/// `OutputReport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputReportDto {
    /// The operation.
    pub op_id: u64,
    /// The mode.
    pub mode: OutputMode,
    /// Copy and move: the destination.
    pub destination: Option<String>,
    /// Files copied, moved or renamed.
    pub done: usize,
    /// Files that already had their new name and place.
    pub unchanged: usize,
    /// Not touched, with the reason.
    pub skipped: Vec<FileReason>,
    /// Not touched: an error.
    pub failed: Vec<FileMessage>,
    /// The output stopped at a cancel.
    pub cancelled: bool,
    /// Output operations `undo_output` can undo now.
    pub history_depth: usize,
}

/// `HistoryEntry`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntryDto {
    /// The operation.
    pub op_id: u64,
    /// The mode.
    pub mode: OutputMode,
    /// Unix epoch milliseconds.
    pub when: i64,
    /// Copy and move: the destination; in place: null.
    pub destination: Option<String>,
    /// The source folders.
    pub folders: Vec<String>,
    /// Files it copied, moved or renamed.
    pub files: usize,
    /// Of those, files an undo has not yet put back.
    pub remaining: usize,
    /// True for the newest entry with `remaining > 0` only.
    pub can_undo: bool,
}

/// A path the undo left alone or could not handle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathReason {
    /// The path.
    pub path: String,
    /// Why.
    pub reason: String,
}

/// A path the undo failed on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathMessage {
    /// The path.
    pub path: String,
    /// What went wrong.
    pub message: String,
}

/// `UndoReport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoReportDto {
    /// The operation.
    pub op_id: u64,
    /// Its mode.
    pub mode: OutputMode,
    /// Move and in place: files back at their original path.
    pub restored: usize,
    /// Copy: copies removed.
    pub removed: usize,
    /// Left as they are.
    pub refused: Vec<PathReason>,
    /// Errors.
    pub failed: Vec<PathMessage>,
    /// Files of this operation still not undone.
    pub remaining: usize,
    /// Output operations `undo_output` can undo now.
    pub history_depth: usize,
}

/// `AppInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    /// The app version.
    pub version: String,
    /// The vector cache file.
    pub cache_path: String,
    /// The settings file.
    pub settings_path: String,
    /// The history folder.
    pub history_path: String,
}

// ---- thumbnails ----------------------------------------------------------

/// A thumbnail response, ready to be turned into HTTP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbReply {
    /// The HTTP status.
    pub status: u16,
    /// The `Content-Type`.
    pub content_type: &'static str,
    /// The body.
    pub body: Vec<u8>,
    /// True for an image (`Cache-Control: max-age=31536000, immutable`);
    /// false for an error (`no-store`).
    pub immutable: bool,
}

impl ThumbReply {
    fn image(t: &Thumbnail) -> Self {
        Self {
            status: 200,
            content_type: t.mime,
            body: t.bytes.clone(),
            immutable: true,
        }
    }

    fn error(status: u16, text: &str) -> Self {
        Self {
            status,
            content_type: "text/plain; charset=utf-8",
            body: text.as_bytes().to_vec(),
            immutable: false,
        }
    }

    /// 404.
    pub fn not_found() -> Self {
        Self::error(404, "not found")
    }

    /// 415, an undecodable file.
    pub fn unsupported() -> Self {
        Self::error(415, "undecodable image")
    }
}

/// What to do with a thumbnail request.
pub enum ThumbPlan {
    /// Answer at once (an error, or a cached thumbnail).
    Ready(ThumbReply),
    /// Render it on the thumbnail pool with [`RenderJob::run`].
    Render(RenderJob),
}

/// A thumbnail that has to be rendered.
pub struct RenderJob {
    path: PathBuf,
    file_id: u32,
    bucket: u32,
    cache: Arc<ThumbCache>,
}

impl RenderJob {
    /// Renders, stores the result in the cache of the analysis it belongs
    /// to, and gives the reply. Never panics.
    pub fn run(self) -> ThumbReply {
        let r = catch_unwind(AssertUnwindSafe(|| {
            igimg::render_thumbnail(&self.path, self.bucket)
        }));
        match r {
            Ok(Ok(t)) => {
                let t = Arc::new(t);
                self.cache.insert(self.file_id, self.bucket, Arc::clone(&t));
                ThumbReply::image(&t)
            }
            Ok(Err(ThumbError::Undecodable)) => ThumbReply::unsupported(),
            Ok(Err(ThumbError::NotFound | ThumbError::Io(_))) => ThumbReply::not_found(),
            Err(_) => ThumbReply::error(500, "thumbnail renderer failed"),
        }
    }
}

// ---- state ---------------------------------------------------------------

/// The last completed analysis and its arrangement.
struct Current {
    scan_id: u64,
    folders: Vec<String>,
    /// Paths change after a move or an in-place output (copy on write: a
    /// running output keeps the table it planned with).
    files: Arc<FileTable>,
    store: Arc<Store>,
    errors: Vec<ScanError>,
    error_count: u64,
    scanned: u64,
    cached: u64,
    failed: u64,
    skipped: u64,
    elapsed_ms: u64,
    /// The level the engine grouped at.
    similarity: u32,
    capped: bool,
    arrangement: Arrangement,
    /// Encoded thumbnails of this analysis. A new analysis gets a new
    /// cache, so a render that finishes after the switch can only land in
    /// the old one.
    thumbs: Arc<ThumbCache>,
}

impl Current {
    fn oracle(&self) -> EngineOracle<'_> {
        EngineOracle {
            store: &self.store,
            files: &self.files,
        }
    }
}

struct RunningScan {
    id: u64,
    cancel: Arc<AtomicBool>,
    /// Kept so the thread is owned; dropping it detaches the thread.
    _handle: Option<JoinHandle<()>>,
}

struct RunningOutput {
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    scan: Option<RunningScan>,
    current: Option<Current>,
    output: Option<RunningOutput>,
    /// `undo_output` runs.
    undoing: bool,
    /// Counts `set_similarity` calls; only the newest one stores its result.
    regroup_generation: u64,
    /// `set_similarity` calls still working out their groups.
    regrouping: usize,
    /// Output operation id → the analysis it wrote from, for the outputs
    /// of this launch: the undo of such an operation makes its files of the
    /// current arrangement not written again.
    ops: HashMap<u64, u64>,
}

impl State {
    /// Why a grouping, edit, output or undo command cannot run now.
    fn busy(&self) -> Option<&'static str> {
        if self.scan.is_some() {
            Some(SCAN_RUNNING)
        } else if self.output.is_some() {
            Some(OUTPUT_RUNNING)
        } else if self.undoing {
            Some(UNDO_RUNNING)
        } else {
            None
        }
    }
}

const SCAN_RUNNING: &str = "An analysis is running. Wait until it has finished.";
const OUTPUT_RUNNING: &str = "An output is running. Wait until it has finished.";
const UNDO_RUNNING: &str = "An undo of an output is running. Wait until it has finished.";
const REGROUPING: &str = "The groups are being worked out again. Try again in a moment.";
const NO_RESULT: &str = "There is no analysis yet.";
/// The exact rejection of `set_similarity` for an edited arrangement.
pub const EDITED: &str = "edited";
/// Samples in an `OutputPlan`.
const SAMPLES: usize = 6;
/// Least time between two throttled progress events.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
/// `attach_loners` joins a group at `similarity − ATTACH_MARGIN`.
const ATTACH_MARGIN: f64 = 10.0;

fn panic_text(e: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = e.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = e.downcast_ref::<String>() {
        s.clone()
    } else {
        "internal error".to_string()
    }
}

fn path_text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Parses a `MoveTarget`: `{ "group": n }`, `"new"`, `"loners"` or
/// `"excluded"`.
pub fn parse_move_target(v: &Value) -> Result<MoveTarget, String> {
    match v {
        Value::String(s) => match s.as_str() {
            "new" => Ok(MoveTarget::New),
            "loners" => Ok(MoveTarget::Loners),
            "excluded" => Ok(MoveTarget::Excluded),
            _ => Err(format!("Unknown move target \"{s}\".")),
        },
        Value::Object(o) => o
            .get("group")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .map(MoveTarget::Group)
            .ok_or_else(|| "The move target names no group.".to_string()),
        _ => Err("The move target is not valid.".into()),
    }
}

/// Parses an `OutputRequest` (camelCase JSON).
pub fn parse_output_request(v: &Value) -> Result<OutputRequest, String> {
    let mode = v
        .get("mode")
        .and_then(Value::as_str)
        .and_then(OutputMode::parse)
        .ok_or_else(|| "The output mode is not valid.".to_string())?;
    let destination = v
        .get("destination")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(PathBuf::from);
    let subfolders = v
        .get("subfolders")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let file_ids = match v.get("fileIds") {
        None | Some(Value::Null) => None,
        Some(Value::Array(a)) => Some(
            a.iter()
                .map(|x| x.as_u64().and_then(|n| u32::try_from(n).ok()))
                .collect::<Option<Vec<u32>>>()
                .ok_or_else(|| "The list of images to write is not valid.".to_string())?,
        ),
        Some(_) => return Err("The list of images to write is not valid.".into()),
    };
    Ok(OutputRequest {
        mode,
        destination,
        subfolders,
        file_ids,
        seed: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0),
    })
}

fn kind_text(k: GroupKind) -> &'static str {
    match k {
        GroupKind::Group => "group",
        GroupKind::Single => "single",
        GroupKind::Loners => "loners",
    }
}

/// The `Arrangement` of `c`.
fn arrangement_dto(c: &Current, history_depth: usize) -> ArrangementDto {
    let view: View = c.arrangement.view(&c.oracle());
    let files = c
        .files
        .iter()
        .map(|r| FileEntry {
            id: r.id,
            path: path_text(&r.path),
            name: r.name(),
            folder: r.folder(),
            root: path_text(&r.root),
            size: r.size,
            modified: r.modified_ms(),
            width: r.width,
            height: r.height,
            format: r.format.clone(),
        })
        .collect();
    let real: Vec<_> = view
        .groups
        .iter()
        .filter(|g| g.kind == GroupKind::Group)
        .collect();
    let summary = Summary {
        scanned: c.scanned,
        cached: c.cached,
        failed: c.failed,
        skipped: c.skipped,
        groups: real.len() as u64,
        grouped: real.iter().map(|g| g.members.len() as u64).sum(),
        loners: view.loners.len() as u64,
        excluded: view.excluded.len() as u64,
        written: view.written.len() as u64,
        elapsed_ms: c.elapsed_ms,
    };
    let groups = view
        .groups
        .iter()
        .map(|g| Group {
            id: g.id,
            kind: kind_text(g.kind),
            name: g.name.clone(),
            folder_name: g.folder_name.clone(),
            custom: g.custom,
            members: g
                .members
                .iter()
                .map(|m| Member {
                    file_id: m.file_id,
                    exemplar: m.exemplar,
                    match_pct: m.match_pct,
                    new_name: m.new_name.clone(),
                })
                .collect(),
            cohesion: g.cohesion,
            edited: g.edited,
            written: g.written,
        })
        .collect();
    ArrangementDto {
        scan_id: c.scan_id,
        folders: c.folders.clone(),
        similarity: c.similarity,
        loners: view.rule,
        files,
        groups,
        excluded: view.excluded.clone(),
        omitted: view.omitted.clone(),
        written: view.written.clone(),
        summary,
        errors: c.errors.clone(),
        error_count: c.error_count,
        capped: c.capped,
        edited: view.edited,
        edit_undo_depth: view.undo_depth,
        edit_redo_depth: view.redo_depth,
        history_depth,
    }
}

fn plan_dto(plan: &OutputPlan) -> OutputPlanDto {
    OutputPlanDto {
        mode: plan.mode,
        files: plan.file_count(),
        unchanged: plan.unchanged(),
        left_out: plan.left_out,
        folders_to_create: plan.mkdirs.len(),
        renamed_for_collision: plan.renamed_for_collision,
        samples: plan
            .samples(SAMPLES)
            .into_iter()
            .map(|s| PlanSampleDto {
                file_id: s.file_id,
                from: path_text(&s.from),
                to: path_text(&s.to),
            })
            .collect(),
        bytes: plan.bytes,
        blocked: plan.blocked.clone(),
        warnings: plan.warnings.clone(),
    }
}

/// The engine's arrangement of `store` at `similarity`: the clusters, then
/// every other file a loner.
fn engine_arrangement(
    store: &Store,
    files: &FileTable,
    similarity: u32,
    rule: LonerRule,
) -> (Arrangement, bool) {
    let g = group(store, f64::from(similarity));
    let all: Vec<FileId> = (0..files.len() as FileId).collect();
    let oracle = EngineOracle { store, files };
    (
        Arrangement::from_clusters(g.clusters, &all, rule, &oracle),
        g.capped,
    )
}

// ---- the backend ---------------------------------------------------------

/// The app backend: every IPC command as a plain method.
pub struct Backend {
    paths: AppPaths,
    settings: Mutex<Settings>,
    cache: Option<Arc<Cache>>,
    history: Mutex<History>,
    embed: EmbedFactory,
    state: Mutex<State>,
    next_scan_id: AtomicU64,
    thumb_budget: usize,
}

impl Backend {
    /// A backend over the files in `paths`, embedding with the model.
    pub fn new(paths: AppPaths) -> Backend {
        Self::with_embedder(paths, model_factory())
    }

    /// A backend with another embedder factory (tests).
    pub fn with_embedder(paths: AppPaths, embed: EmbedFactory) -> Backend {
        let settings = Settings::load(&paths.settings);
        let cache = Cache::open(&paths.cache, igembed::ALGO_VERSION);
        let cache = cache.is_available().then(|| Arc::new(cache));
        let history = History::open(&paths.history);
        // Scan ids start at this launch's clock in ms, so a thumbnail URL
        // (immutable for a year) is never reused by a later launch, whose
        // WebView may still hold the old image in its HTTP cache.
        let first_id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(1)
            .max(1);
        Backend {
            paths,
            settings: Mutex::new(settings),
            cache,
            history: Mutex::new(history),
            embed,
            state: Mutex::new(State::default()),
            next_scan_id: AtomicU64::new(first_id),
            thumb_budget: igimg::DEFAULT_THUMB_BUDGET,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn lock_settings(&self) -> MutexGuard<'_, Settings> {
        self.settings.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn lock_history(&self) -> MutexGuard<'_, History> {
        self.history.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The app's file paths.
    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    /// False when the vector cache could not be opened.
    pub fn cache_available(&self) -> bool {
        self.cache.is_some()
    }

    // ---- settings ----------------------------------------------------

    /// `get_settings`.
    pub fn settings(&self) -> Settings {
        self.lock_settings().clone()
    }

    /// `get_settings` as JSON.
    pub fn settings_json(&self) -> Value {
        self.settings().to_value()
    }

    /// `set_settings`: parsed field by field (a bad field keeps its
    /// default), sanitised, saved atomically; returns what was stored.
    /// Does not regroup.
    pub fn set_settings(&self, value: &Value) -> Result<Settings, String> {
        let wanted = Settings::from_value(value);
        let mut g = self.lock_settings();
        let stored = wanted
            .save(&self.paths.settings)
            .map_err(|e| format!("The settings could not be saved: {e}"))?;
        *g = stored.clone();
        Ok(stored)
    }

    /// Changes stored settings; a failed save keeps them for this session.
    fn update_settings(&self, f: impl FnOnce(&mut Settings)) {
        let mut g = self.lock_settings();
        let mut next = g.clone();
        f(&mut next);
        *g = next.save(&self.paths.settings).unwrap_or(next);
    }

    // ---- analysis ----------------------------------------------------

    /// `start_scan`. Rejects while an analysis, an output or an output undo
    /// runs, and when no folder is given. Events go to `events`;
    /// `scan-finished` comes exactly once, after the result is stored.
    pub fn start_scan(
        self: &Arc<Self>,
        request: ScanRequest,
        events: Arc<dyn ScanEvents>,
    ) -> Result<ScanStarted, String> {
        let folders: Vec<String> = request
            .folders
            .iter()
            .map(|f| f.trim().to_string())
            .filter(|f| !f.is_empty())
            .collect();
        if folders.is_empty() {
            return Err("Add at least one folder to analyse.".into());
        }
        let request = ScanRequest { folders, ..request };
        let id;
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut st = self.lock();
            if st.scan.is_some() {
                return Err("An analysis is already running.".into());
            }
            if let Some(why) = st.busy() {
                return Err(why.into());
            }
            id = self.next_scan_id.fetch_add(1, Ordering::SeqCst);
            st.scan = Some(RunningScan {
                id,
                cancel: Arc::clone(&cancel),
                _handle: None,
            });
        }
        self.update_settings(|s| {
            s.recursive = request.recursive;
            s.use_cache = request.use_cache;
        });
        let me = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name(format!("scan-{id}"))
            .spawn(move || me.scan_thread(id, request, cancel, events));
        match spawned {
            Ok(handle) => {
                let mut st = self.lock();
                if let Some(s) = st.scan.as_mut().filter(|s| s.id == id) {
                    s._handle = Some(handle);
                }
                Ok(ScanStarted { scan_id: id })
            }
            Err(e) => {
                self.lock().scan = None;
                Err(format!("The analysis could not start: {e}"))
            }
        }
    }

    fn scan_thread(
        self: Arc<Self>,
        id: u64,
        request: ScanRequest,
        cancel: Arc<AtomicBool>,
        events: Arc<dyn ScanEvents>,
    ) {
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            self.run_analysis(id, &request, &cancel, events.as_ref())
        }))
        .unwrap_or_else(|e| Err(panic_text(e.as_ref())));
        let finished = match outcome {
            Ok(Some(current)) => {
                let old = {
                    let mut st = self.lock();
                    if st.scan.as_ref().is_some_and(|s| s.id == id) {
                        st.scan = None;
                    }
                    st.regroup_generation += 1;
                    st.current.replace(current)
                };
                drop(old); // a large result is freed outside the lock
                ScanFinished {
                    scan_id: id,
                    status: ScanStatus::Completed,
                    message: None,
                }
            }
            Ok(None) => {
                self.end_scan(id);
                ScanFinished {
                    scan_id: id,
                    status: ScanStatus::Cancelled,
                    message: None,
                }
            }
            Err(message) => {
                self.end_scan(id);
                ScanFinished {
                    scan_id: id,
                    status: ScanStatus::Failed,
                    message: Some(message),
                }
            }
        };
        events.finished(&finished);
    }

    fn end_scan(&self, id: u64) {
        let mut st = self.lock();
        if st.scan.as_ref().is_some_and(|s| s.id == id) {
            st.scan = None;
        }
    }

    /// The analysis and its grouping. `Ok(None)` when cancelled.
    fn run_analysis(
        &self,
        id: u64,
        request: &ScanRequest,
        cancel: &AtomicBool,
        events: &dyn ScanEvents,
    ) -> Result<Option<Current>, String> {
        // threads: None, the global rayon pool. igimg keeps one COM init and
        // one WIC factory per worker thread; a pool per analysis would leak
        // a COM init on every thread that exits.
        let options = ScanOptions::from_request(id, request);
        let embedder = (self.embed)()?;
        let outcome = scan(
            &options,
            embedder.as_ref(),
            self.cache.as_deref(),
            &mut |p| events.progress(&p),
            cancel,
        );
        drop(embedder); // frees the model sessions
        let analysis = match outcome {
            ScanOutcome::Completed(a) => a,
            ScanOutcome::Cancelled => return Ok(None),
            ScanOutcome::Failed(m) => return Err(m),
        };
        if cancel.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let n = analysis.files.len() as u64;
        events.progress(&ScanProgress {
            scan_id: id,
            phase: Phase::Grouping,
            done: 0,
            total: Some(n),
            cached: analysis.cached,
            failed: analysis.failed,
            skipped: analysis.skipped,
            rate: 0.0,
            eta_seconds: None,
            current: None,
        });
        let (similarity, rule) = {
            let s = self.lock_settings();
            (s.similarity, s.loners)
        };
        let a = *analysis;
        let (arrangement, capped) = engine_arrangement(&a.store, &a.files, similarity, rule);
        events.progress(&ScanProgress {
            scan_id: id,
            phase: Phase::Grouping,
            done: n,
            total: Some(n),
            cached: a.cached,
            failed: a.failed,
            skipped: a.skipped,
            rate: 0.0,
            eta_seconds: None,
            current: None,
        });
        if cancel.load(Ordering::SeqCst) {
            return Ok(None);
        }
        Ok(Some(Current {
            scan_id: id,
            folders: a.folders,
            files: Arc::new(a.files),
            store: Arc::new(a.store),
            errors: a.errors,
            error_count: a.error_count,
            scanned: a.scanned,
            cached: a.cached,
            failed: a.failed,
            skipped: a.skipped,
            elapsed_ms: a.elapsed_ms,
            similarity,
            capped,
            arrangement,
            thumbs: Arc::new(ThumbCache::new(self.thumb_budget)),
        }))
    }

    /// `cancel_scan`: sets the cancel flag; a no-op when idle.
    pub fn cancel_scan(&self) {
        if let Some(s) = &self.lock().scan {
            s.cancel.store(true, Ordering::SeqCst);
        }
    }

    /// True while an analysis runs.
    pub fn is_scanning(&self) -> bool {
        self.lock().scan.is_some()
    }

    /// True while an output runs.
    pub fn is_writing(&self) -> bool {
        self.lock().output.is_some()
    }

    // ---- arrangement -------------------------------------------------

    fn history_depth(&self) -> usize {
        self.lock_history().depth()
    }

    /// `get_results`: the arrangement of the last completed analysis.
    pub fn results(&self) -> Option<ArrangementDto> {
        let depth = self.history_depth();
        let st = self.lock();
        st.current.as_ref().map(|c| arrangement_dto(c, depth))
    }

    /// Runs an edit on the arrangement and returns the new one. Rejects
    /// when there is no arrangement, while something runs, and while a
    /// regroup works.
    fn edit(
        &self,
        f: impl FnOnce(&mut Arrangement, &EngineOracle<'_>, &Current) -> Result<(), String>,
    ) -> Result<ArrangementDto, String> {
        let depth = self.history_depth();
        let mut st = self.lock();
        if let Some(why) = st.busy() {
            return Err(why.into());
        }
        if st.regrouping > 0 {
            return Err(REGROUPING.into());
        }
        let c = st.current.as_mut().ok_or(NO_RESULT)?;
        let store = Arc::clone(&c.store);
        let files = Arc::clone(&c.files);
        let oracle = EngineOracle {
            store: &store,
            files: &files,
        };
        let mut arrangement = std::mem::replace(
            &mut c.arrangement,
            Arrangement::from_clusters(Vec::new(), &[], LonerRule::Own, &oracle),
        );
        let r = f(&mut arrangement, &oracle, c);
        c.arrangement = arrangement;
        r?;
        Ok(arrangement_dto(c, depth))
    }

    /// `set_similarity`: groups again from the vectors in memory. Rejects
    /// with [`EDITED`] for an edited arrangement unless `discard_edits`.
    /// Clears the edit history; the level is stored in the settings. When a
    /// newer call (or a new analysis) has replaced this one by the time its
    /// groups are ready, its result is dropped and the current arrangement
    /// is returned.
    pub fn set_similarity(
        &self,
        similarity: u32,
        discard_edits: bool,
    ) -> Result<ArrangementDto, String> {
        let similarity = similarity.clamp(MIN_SIMILARITY, MAX_SIMILARITY);
        let (generation, scan_id, store, remaining) = {
            let mut st = self.lock();
            if let Some(why) = st.busy() {
                return Err(why.into());
            }
            let regrouping = st.regrouping;
            let c = st.current.as_ref().ok_or(NO_RESULT)?;
            if regrouping == 0 && c.arrangement.is_edited() && !discard_edits {
                return Err(EDITED.into());
            }
            let parts = (c.scan_id, Arc::clone(&c.store), c.arrangement.remaining());
            st.regroup_generation += 1;
            st.regrouping += 1;
            (st.regroup_generation, parts.0, parts.1, parts.2)
        };
        self.update_settings(|s| s.similarity = similarity);
        // Only the files that are not written are grouped again.
        let built = catch_unwind(AssertUnwindSafe(|| {
            group_subset(&store, &remaining, f64::from(similarity))
        }));
        let depth = self.history_depth();
        let mut st = self.lock();
        st.regrouping = st.regrouping.saturating_sub(1);
        let grouping = built.map_err(|e| panic_text(e.as_ref()))?;
        let newest = st.regroup_generation == generation;
        let c = st.current.as_mut().ok_or(NO_RESULT)?;
        if newest && c.scan_id == scan_id {
            let store = Arc::clone(&c.store);
            let files = Arc::clone(&c.files);
            let oracle = EngineOracle {
                store: &store,
                files: &files,
            };
            c.arrangement.regroup(grouping.clusters, &oracle);
            c.similarity = similarity;
            c.capped = grouping.capped;
        }
        Ok(arrangement_dto(c, depth))
    }

    /// `set_loners`: keeps the edits; stored in the settings.
    pub fn set_loners(&self, rule: LonerRule) -> Result<ArrangementDto, String> {
        let r = self.edit(|a, _, _| a.set_loner_rule(rule).map_err(|e| e.0))?;
        self.update_settings(|s| s.loners = rule);
        Ok(r)
    }

    /// `move_files`.
    pub fn move_files(&self, ids: &[u32], target: MoveTarget) -> Result<ArrangementDto, String> {
        self.edit(|a, o, _| a.move_files(ids, target, o).map_err(|e| e.0))
    }

    /// `merge_groups`.
    pub fn merge_groups(&self, ids: &[u32]) -> Result<ArrangementDto, String> {
        self.edit(|a, o, _| a.merge_groups(ids, o).map_err(|e| e.0))
    }

    /// `split_group`.
    pub fn split_group(&self, id: u32) -> Result<ArrangementDto, String> {
        self.edit(|a, o, _| a.split_group(id, o, o).map_err(|e| e.0))
    }

    /// `attach_loners`: at `similarity − 10`.
    pub fn attach_loners(&self) -> Result<ArrangementDto, String> {
        self.edit(|a, o, c| {
            let attacher = EngineAttacher {
                store: o.store,
                min_pct: f64::from(c.similarity) - ATTACH_MARGIN,
            };
            a.attach_loners(&attacher, o).map_err(|e| e.0)
        })
    }

    /// `dissolve_group`.
    pub fn dissolve_group(&self, id: u32) -> Result<ArrangementDto, String> {
        self.edit(|a, _, _| a.dissolve_group(id).map_err(|e| e.0))
    }

    /// `rename_group`.
    pub fn rename_group(&self, id: u32, name: &str) -> Result<ArrangementDto, String> {
        self.edit(|a, _, _| a.rename_group(id, name).map_err(|e| e.0))
    }

    /// `undo_edit`.
    pub fn undo_edit(&self) -> Result<ArrangementDto, String> {
        self.edit(|a, o, _| a.undo(o).map_err(|e| e.0))
    }

    /// `redo_edit`.
    pub fn redo_edit(&self) -> Result<ArrangementDto, String> {
        self.edit(|a, o, _| a.redo(o).map_err(|e| e.0))
    }

    // ---- output ------------------------------------------------------

    /// The plan of `request` against the disk now, and what the output
    /// needs to run it: the file table and the view it was planned from
    /// (the names that the written files keep).
    fn plan(&self, request: &OutputRequest) -> Result<(OutputPlan, Arc<FileTable>, View), String> {
        let st = self.lock();
        if let Some(why) = st.busy() {
            return Err(why.into());
        }
        if st.regrouping > 0 {
            return Err(REGROUPING.into());
        }
        let c = st.current.as_ref().ok_or(NO_RESULT)?;
        let view = c.arrangement.view(&c.oracle());
        let files = Arc::clone(&c.files);
        drop(st);
        let plan = plan_output(&view, &files, request, &RealFs);
        Ok((plan, files, view))
    }

    /// `preview_output`: changes nothing.
    pub fn preview_output(&self, request: &OutputRequest) -> Result<OutputPlanDto, String> {
        Ok(plan_dto(&self.plan(request)?.0))
    }

    /// `apply_output`: starts the output in the background. Rejects when
    /// the plan is blocked, when nothing is to do, or while something runs.
    pub fn apply_output(
        self: &Arc<Self>,
        request: &OutputRequest,
        events: Arc<dyn OutputEvents>,
    ) -> Result<OutputStarted, String> {
        let (plan, files, view) = self.plan(request)?;
        if let Some(why) = &plan.blocked {
            return Err(why.clone());
        }
        if plan.file_count() == 0 {
            return Err("Nothing to do: every file already has its new name and place.".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let scan_id = {
            let mut st = self.lock();
            if let Some(why) = st.busy() {
                return Err(why.into());
            }
            let Some(c) = st.current.as_ref() else {
                return Err(NO_RESULT.into());
            };
            let id = c.scan_id;
            st.output = Some(RunningOutput {
                cancel: Arc::clone(&cancel),
            });
            id
        };
        let journal =
            self.lock_history()
                .begin(plan.mode, plan.destination.as_deref(), &plan.source_folders);
        let journal = match journal {
            Ok(j) => j,
            Err(e) => {
                self.lock().output = None;
                return Err(format!("The output history could not be written: {e}"));
            }
        };
        let op_id = journal.op_id();
        self.lock().ops.insert(op_id, scan_id);
        if let Some(d) = &plan.destination {
            let d = path_text(d);
            self.update_settings(|s| {
                s.destination = d;
                s.output_mode = plan.mode;
                s.subfolders = request.subfolders;
            });
        } else {
            self.update_settings(|s| {
                s.output_mode = plan.mode;
                s.subfolders = request.subfolders;
            });
        }
        let me = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name(format!("output-{op_id}"))
            .spawn(move || me.output_thread(scan_id, plan, files, &view, journal, cancel, events));
        match spawned {
            Ok(_) => Ok(OutputStarted { op_id }),
            Err(e) => {
                self.lock().output = None;
                Err(format!("The output could not start: {e}"))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn output_thread(
        &self,
        scan_id: u64,
        plan: OutputPlan,
        files: Arc<FileTable>,
        view: &View,
        mut journal: igcore::journal::JournalWriter,
        cancel: Arc<AtomicBool>,
        events: Arc<dyn OutputEvents>,
    ) {
        let op_id = journal.op_id();
        let expected = |id: FileId| files.get(id).map(|r| (r.size, r.mtime_ns));
        let last = Mutex::new(None::<Instant>);
        let progress = |done: usize, total: usize, current: &Path| {
            let now = Instant::now();
            let mut l = last.lock().unwrap_or_else(|p| p.into_inner());
            if done < total && l.is_some_and(|t| now.duration_since(t) < PROGRESS_INTERVAL) {
                return;
            }
            *l = Some(now);
            events.progress(&OutputProgress {
                op_id,
                done,
                total,
                current: Some(path_text(current)),
            });
        };
        let run = catch_unwind(AssertUnwindSafe(|| {
            igcore::exec::execute(&plan, &expected, &mut journal, &progress, &cancel)
        }));
        drop(journal);
        let mut report = OutputReportDto {
            op_id,
            mode: plan.mode,
            destination: plan.destination.as_deref().map(path_text),
            done: 0,
            unchanged: plan.unchanged(),
            skipped: Vec::new(),
            failed: Vec::new(),
            cancelled: false,
            history_depth: 0,
        };
        let mut renames: Vec<(PathBuf, PathBuf)> = Vec::new();
        match run {
            Ok(Ok(r)) => {
                report.done = r.done;
                report.unchanged = r.unchanged;
                report.cancelled = r.cancelled || r.journal_error.is_some();
                report.skipped = r
                    .skipped
                    .iter()
                    .map(|(f, s)| FileReason {
                        file_id: *f,
                        reason: s.clone(),
                    })
                    .collect();
                report.failed = r
                    .failed
                    .iter()
                    .map(|(f, s)| FileMessage {
                        file_id: *f,
                        message: s.clone(),
                    })
                    .collect();
                if let Some(e) = &r.journal_error {
                    // The run stopped at once; the report has no general
                    // message, so the error goes with the first file.
                    report.failed.push(FileMessage {
                        file_id: plan
                            .files
                            .iter()
                            .find(|f| !f.unchanged)
                            .map_or(0, |f| f.file_id),
                        message: format!(
                            "The output stopped: its history could not be written: {e}"
                        ),
                    });
                }
                // Move and in place: the file table follows the files. The
                // files written leave the arrangement, with their names.
                let mut st = self.lock();
                if let Some(c) = st.current.as_mut().filter(|c| c.scan_id == scan_id) {
                    let table = Arc::make_mut(&mut c.files);
                    for (id, to) in &r.new_paths {
                        if let Some(old) = table.get(*id).map(|f| f.path.clone()) {
                            renames.push((old, to.clone()));
                            table.set_path(*id, to.clone());
                        }
                    }
                    let store = Arc::clone(&c.store);
                    let table = Arc::clone(&c.files);
                    let oracle = EngineOracle {
                        store: &store,
                        files: &table,
                    };
                    c.arrangement
                        .mark_written(view, &r.written_ids(&plan), op_id, &oracle);
                } else {
                    for (id, to) in &r.new_paths {
                        if let Some(old) = files.get(*id).map(|f| f.path.clone()) {
                            renames.push((old, to.clone()));
                        }
                    }
                }
            }
            Ok(Err(why)) => report.failed.push(FileMessage {
                file_id: plan.files.first().map_or(0, |f| f.file_id),
                message: why,
            }),
            Err(e) => report.failed.push(FileMessage {
                file_id: plan.files.first().map_or(0, |f| f.file_id),
                message: format!("internal error: {}", panic_text(e.as_ref())),
            }),
        }
        if let Some(c) = &self.cache
            && !renames.is_empty()
        {
            c.rename(&renames);
        }
        report.history_depth = self.history_depth();
        self.lock().output = None;
        events.finished(&report);
    }

    /// `cancel_output`: stops after the file in hand; a no-op when idle.
    pub fn cancel_output(&self) {
        if let Some(o) = &self.lock().output {
            o.cancel.store(true, Ordering::SeqCst);
        }
    }

    /// `get_history`: newest first, at most 50.
    pub fn history(&self) -> Vec<HistoryEntryDto> {
        self.lock_history()
            .entries()
            .into_iter()
            .map(|e| HistoryEntryDto {
                op_id: e.op_id,
                mode: e.mode,
                when: e.when,
                destination: e.destination.as_deref().map(path_text),
                folders: e.folders.iter().map(|f| path_text(f)).collect(),
                files: e.files,
                remaining: e.remaining,
                can_undo: e.can_undo,
            })
            .collect()
    }

    /// `undo_output`: undoes the newest operation with files left to undo.
    /// The files of the current analysis that went back get their paths
    /// back (matched by the recorded path), and so do their cache rows.
    pub fn undo_output(&self) -> Result<UndoReportDto, String> {
        {
            let mut st = self.lock();
            if let Some(why) = st.busy() {
                return Err(why.into());
            }
            st.undoing = true;
        }
        let run = catch_unwind(AssertUnwindSafe(|| self.lock_history().undo_latest()));
        let result = match run {
            Ok(r) => r,
            Err(e) => Err(format!("internal error: {}", panic_text(e.as_ref()))),
        };
        let report = match result {
            Ok(r) => r,
            Err(e) => {
                self.lock().undoing = false;
                return Err(e);
            }
        };
        {
            let mut st = self.lock();
            let of_current = st.ops.get(&report.op_id).copied();
            if let Some(c) = st.current.as_mut() {
                Arc::make_mut(&mut c.files).apply_moves(&report.reversed);
                // The files of an output of this arrangement that the undo
                // put back are no longer written.
                if of_current == Some(c.scan_id) {
                    let store = Arc::clone(&c.store);
                    let table = Arc::clone(&c.files);
                    let oracle = EngineOracle {
                        store: &store,
                        files: &table,
                    };
                    c.arrangement
                        .unwrite(&report.put_back, report.op_id, &oracle);
                }
            }
            st.undoing = false;
        }
        if let Some(c) = &self.cache
            && !report.reversed.is_empty()
        {
            c.rename(&report.reversed);
        }
        Ok(UndoReportDto {
            op_id: report.op_id,
            mode: report.mode,
            restored: report.restored,
            removed: report.removed,
            refused: report
                .refused
                .iter()
                .map(|(p, r)| PathReason {
                    path: path_text(p),
                    reason: r.clone(),
                })
                .collect(),
            failed: report
                .failed
                .iter()
                .map(|(p, m)| PathMessage {
                    path: path_text(p),
                    message: m.clone(),
                })
                .collect(),
            remaining: report.remaining,
            history_depth: self.history_depth(),
        })
    }

    /// `clear_history`: forgets every entry; the files are not touched.
    pub fn clear_history(&self) -> Result<(), String> {
        if let Some(why) = self.lock().busy() {
            return Err(why.into());
        }
        self.lock_history().clear();
        Ok(())
    }

    // ---- shell -------------------------------------------------------

    /// The path of a file of the current analysis now.
    pub fn file_path(&self, file_id: u32) -> Result<PathBuf, String> {
        let st = self.lock();
        st.current
            .as_ref()
            .and_then(|c| c.files.get(file_id))
            .map(|f| f.path.clone())
            .ok_or_else(|| "That image is not in the analysis.".to_string())
    }

    /// `open_file`.
    #[cfg(windows)]
    pub fn open_file(&self, file_id: u32) -> Result<(), String> {
        crate::shell::open(&self.file_path(file_id)?)
    }

    /// `reveal_file`.
    #[cfg(windows)]
    pub fn reveal_file(&self, file_id: u32) -> Result<(), String> {
        crate::shell::reveal(&self.file_path(file_id)?)
    }

    /// `open_folder`.
    #[cfg(windows)]
    pub fn open_folder(&self, path: &str) -> Result<(), String> {
        let p = Path::new(path.trim());
        if !p.is_dir() {
            return Err(format!("The folder was not found: {}", p.display()));
        }
        crate::shell::open(p)
    }

    // ---- cache and info ----------------------------------------------

    /// `cache_info`.
    pub fn cache_info(&self) -> CacheInfo {
        match &self.cache {
            Some(c) => c.info(),
            None => CacheInfo {
                entries: 0,
                bytes: 0,
                path: path_text(&self.paths.cache),
            },
        }
    }

    /// `clear_cache`. Rejects while an analysis runs.
    pub fn clear_cache(&self) -> Result<(), String> {
        if self.is_scanning() {
            return Err(SCAN_RUNNING.into());
        }
        if let Some(c) = &self.cache {
            c.clear();
        }
        Ok(())
    }

    /// `app_info`.
    pub fn app_info(&self) -> AppInfo {
        AppInfo {
            version: env!("CARGO_PKG_VERSION").to_string(),
            cache_path: path_text(&self.paths.cache),
            settings_path: path_text(&self.paths.settings),
            history_path: path_text(&self.paths.history),
        }
    }

    // ---- thumbnails --------------------------------------------------

    /// A `thumb` protocol request, from the URL's path and query: 404 for
    /// a bad URL, another analysis or an unknown file, the cached image, or
    /// a job to render. The file's path is looked up now, so a file id
    /// keeps working after its file moved.
    pub fn thumb(&self, path: &str, query: Option<&str>) -> ThumbPlan {
        let Some(req) = thumbproto::parse(path, query) else {
            return ThumbPlan::Ready(ThumbReply::not_found());
        };
        let bucket = igimg::bucket(req.w);
        let found = {
            let st = self.lock();
            st.current
                .as_ref()
                .filter(|c| c.scan_id == req.scan_id)
                .and_then(|c| {
                    c.files
                        .get(req.file_id)
                        .map(|f| (f.path.clone(), Arc::clone(&c.thumbs)))
                })
        };
        let Some((file, thumbs)) = found else {
            return ThumbPlan::Ready(ThumbReply::not_found());
        };
        if let Some(t) = thumbs.get(req.file_id, bucket) {
            return ThumbPlan::Ready(ThumbReply::image(&t));
        }
        ThumbPlan::Render(RenderJob {
            path: file,
            file_id: req.file_id,
            bucket,
            cache: thumbs,
        })
    }

    /// [`Self::thumb`], rendering on the calling thread (tests).
    pub fn thumb_now(&self, path: &str, query: Option<&str>) -> ThumbReply {
        match self.thumb(path, query) {
            ThumbPlan::Ready(r) => r,
            ThumbPlan::Render(job) => job.run(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn move_targets_parse() {
        assert_eq!(
            parse_move_target(&json!({"group": 7})).unwrap(),
            MoveTarget::Group(7)
        );
        assert_eq!(parse_move_target(&json!("new")).unwrap(), MoveTarget::New);
        assert_eq!(
            parse_move_target(&json!("loners")).unwrap(),
            MoveTarget::Loners
        );
        assert_eq!(
            parse_move_target(&json!("excluded")).unwrap(),
            MoveTarget::Excluded
        );
        assert!(parse_move_target(&json!("other")).is_err());
        assert!(parse_move_target(&json!({"group": -1})).is_err());
        assert!(parse_move_target(&json!(3)).is_err());
    }

    #[test]
    fn output_requests_parse() {
        let r = parse_output_request(
            &json!({"mode": "inPlace", "destination": null, "subfolders": true}),
        )
        .unwrap();
        assert_eq!(r.mode, OutputMode::InPlace);
        assert_eq!(r.destination, None);
        assert!(r.subfolders);
        let r = parse_output_request(
            &json!({"mode": "copy", "destination": "  ", "subfolders": false}),
        )
        .unwrap();
        assert_eq!(r.destination, None);
        assert_eq!(r.file_ids, None);
        assert!(parse_output_request(&json!({"mode": "delete"})).is_err());
        let r = parse_output_request(&json!({"mode": "copy", "fileIds": [3, 1]})).unwrap();
        assert_eq!(r.file_ids, Some(vec![3, 1]));
        let r = parse_output_request(&json!({"mode": "copy", "fileIds": null})).unwrap();
        assert_eq!(r.file_ids, None);
        assert!(parse_output_request(&json!({"mode": "copy", "fileIds": [-1]})).is_err());
        assert!(parse_output_request(&json!({"mode": "copy", "fileIds": "1"})).is_err());
    }

    #[test]
    fn dto_json_is_camel_case() {
        let m = Member {
            file_id: 1,
            exemplar: true,
            match_pct: 100.0,
            new_name: "1_1.jpg".into(),
        };
        assert_eq!(
            serde_json::to_value(&m).unwrap(),
            json!({"fileId": 1, "exemplar": true, "match": 100.0, "newName": "1_1.jpg"})
        );
        let f = ScanFinished {
            scan_id: 3,
            status: ScanStatus::Cancelled,
            message: None,
        };
        assert_eq!(
            serde_json::to_value(&f).unwrap(),
            json!({"scanId": 3, "status": "cancelled", "message": null})
        );
        let p = OutputPlanDto {
            mode: OutputMode::InPlace,
            files: 1,
            unchanged: 0,
            left_out: 0,
            folders_to_create: 0,
            renamed_for_collision: 0,
            samples: vec![],
            bytes: 5,
            blocked: None,
            warnings: vec![],
        };
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["mode"], "inPlace");
        assert!(v.get("foldersToCreate").is_some());
        assert!(v.get("leftOut").is_some());
        assert!(v.get("renamedForCollision").is_some());
    }
}
