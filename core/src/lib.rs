//! igcore: the GUI-free engine of ImageGrouper.
//!
//! - [`vector`]: the 384-d vectors, the [`vector::Store`] and the similarity
//!   scale of the slider.
//! - [`search`]: every pair above a cosine, exact, blocked and parallel.
//! - [`cluster`]: complete-linkage grouping, split, exemplar, nearest group.
//! - [`discover`], [`cache`], [`settings`], [`scan`], [`files`]: an analysis.
//! - [`arrange`]: the editable arrangement (moves, merge, split, rename, undo).
//! - [`plan`], [`exec`], [`journal`]: the output, its journal and its undo.
//!
//! No image decoding, no model, no UI here: the vectors come through the
//! [`scan::Embed`] trait.

pub mod arrange;
pub mod cache;
pub mod cluster;
pub mod discover;
pub mod exec;
pub mod files;
pub mod fsops;
pub mod journal;
pub mod model;
pub mod plan;
pub mod scan;
pub mod search;
pub mod settings;
pub mod vector;

#[cfg(test)]
pub(crate) mod testutil;

/// The id of a file within one analysis (its index in the file table and
/// in the [`vector::Store`]).
pub type FileId = u32;
