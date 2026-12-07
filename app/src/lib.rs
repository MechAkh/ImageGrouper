//! imagegrouper: the logic of the Tauri shell.
//!
//! Nothing here uses Tauri types, so the tests drive it without a window.
//! `main.rs` only wraps [`backend::Backend`] in commands, events and the
//! `thumb` protocol.
//!
//! - [`backend`]: the app state and every IPC command (docs/IPC.md).
//! - [`embed`]: igcore's `Embed`, implemented with igimg and igembed.
//! - [`thumbproto`]: thumbnail URL parsing and the LIFO render pool.
//! - [`paths`]: where the settings, the cache, the history and the crash
//!   log live.
//! - [`shell`]: open a file, show it in Explorer.
//! - [`args`]: the hidden command-line options.
//! - [`crash`]: the panic hook that writes the crash log.

#![warn(missing_docs)]

pub mod args;
pub mod backend;
pub mod crash;
pub mod embed;
pub mod paths;
pub mod shell;
pub mod thumbproto;
