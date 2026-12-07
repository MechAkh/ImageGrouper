//! Shared types that map one to one onto `docs\IPC.md` (camelCase JSON).

use serde::{Deserialize, Serialize};

/// `Theme`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    /// Dark (the default).
    #[default]
    Dark,
    /// Light.
    Light,
    /// Follow the system.
    System,
}

/// `LonerRule`: what happens to images that match nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LonerRule {
    /// Each one is written as a group of one (kind "single").
    #[default]
    Own,
    /// All of them as one last group (kind "loners").
    Together,
    /// Left out of the output (reported as `omitted`).
    Omit,
}

/// `OutputMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputMode {
    /// Copied to the destination.
    #[default]
    Copy,
    /// Moved to the destination.
    Move,
    /// Renamed where it is.
    InPlace,
}

impl OutputMode {
    /// The JSON text of the mode.
    pub fn as_str(self) -> &'static str {
        match self {
            OutputMode::Copy => "copy",
            OutputMode::Move => "move",
            OutputMode::InPlace => "inPlace",
        }
    }

    /// Parses the JSON text of a mode.
    pub fn parse(s: &str) -> Option<OutputMode> {
        match s {
            "copy" => Some(OutputMode::Copy),
            "move" => Some(OutputMode::Move),
            "inPlace" => Some(OutputMode::InPlace),
            _ => None,
        }
    }
}

/// `Phase` of an analysis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    /// Walking the folders.
    Discovering,
    /// Computing the vectors.
    Embedding,
    /// Searching and clustering (emitted by the app, which groups).
    Grouping,
}

/// `ScanProgress`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    /// The analysis.
    pub scan_id: u64,
    /// The phase.
    pub phase: Phase,
    /// Items done in this phase.
    pub done: u64,
    /// Items in this phase; `None` while unknown.
    pub total: Option<u64>,
    /// Vectors reused from the cache so far.
    pub cached: u64,
    /// Unreadable files so far.
    pub failed: u64,
    /// Online-only files skipped.
    pub skipped: u64,
    /// Items per second in this phase (0 if unknown).
    pub rate: f64,
    /// Seconds left, when known.
    pub eta_seconds: Option<f64>,
    /// A path being worked on, for display only.
    pub current: Option<String>,
}

/// `ScanError`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanError {
    /// The file or folder.
    pub path: String,
    /// What went wrong.
    pub message: String,
}

/// `ScanRequest`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanRequest {
    /// Absolute folder paths.
    pub folders: Vec<String>,
    /// Scan sub-folders.
    pub recursive: bool,
    /// Use the vector cache.
    pub use_cache: bool,
}

/// `CacheInfo`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheInfo {
    /// Rows.
    pub entries: u64,
    /// Bytes on disk (database plus WAL).
    pub bytes: u64,
    /// The database path.
    pub path: String,
}
