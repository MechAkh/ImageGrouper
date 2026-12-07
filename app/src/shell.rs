//! Open a file with its default application, open a folder, and show a file
//! selected in Explorer. Ported from DuplicateImageFinder's shell crate
//! (this app has no delete path at all).
//!
//! The COM work runs on one single-threaded-apartment thread that this
//! module owns, so the calls work from any thread.

use std::path::Path;

/// The raw arguments that make `explorer.exe` select `path`:
/// `/select,"<path>"`.
///
/// Explorer does not parse its command line the way the C runtime does. The
/// quotes must go around the path only; quoting the whole argument
/// (`"/select,C:\a b\c.jpg"`, which an argument list produces for any path
/// with a space) makes Explorer open the Documents folder instead. Pass this
/// string with `CommandExt::raw_arg`, never as a normal argument. Windows
/// forbids `"` in a path, so nothing in `path` can end the quoted string.
pub fn reveal_args(path: &Path) -> String {
    format!("/select,\"{}\"", path.display())
}

/// The whole command line of the fallback reveal, as one string:
/// `explorer.exe /select,"<path>"`.
pub fn reveal_command(path: &Path) -> String {
    format!("explorer.exe {}", reveal_args(path))
}

#[cfg(windows)]
pub use win::{open, reveal};

#[cfg(windows)]
mod win {
    use std::os::windows::process::CommandExt;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::OnceLock;
    use std::sync::mpsc::{Sender, channel, sync_channel};

    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        ILFree, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHOpenFolderAndSelectItems,
        SHParseDisplayName, ShellExecuteExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, PCWSTR, w};

    use super::reveal_args;

    type Job = Box<dyn FnOnce() + Send>;

    /// A thread that initialised COM as an STA and runs jobs one at a time.
    struct Sta {
        tx: Sender<Job>,
    }

    impl Sta {
        fn start(name: &str) -> Result<Sta, String> {
            let (tx, rx) = channel::<Job>();
            let (init_tx, init_rx) = sync_channel::<Result<(), String>>(1);
            std::thread::Builder::new()
                .name(name.to_owned())
                .spawn(move || {
                    // SAFETY: called once at the start of this thread, which
                    // never uninitialises COM because it lives for the process.
                    let hr = unsafe {
                        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
                    };
                    if hr.is_err() {
                        let _ = init_tx.send(Err(format!(
                            "CoInitializeEx failed: {}",
                            windows::core::Error::from(hr)
                        )));
                        return;
                    }
                    let _ = init_tx.send(Ok(()));
                    while let Ok(job) = rx.recv() {
                        job();
                    }
                })
                .map_err(|e| format!("cannot start the {name} thread: {e}"))?;
            init_rx
                .recv()
                .map_err(|_| format!("the {name} thread ended during start-up"))??;
            Ok(Sta { tx })
        }

        /// Runs `f` on this thread and waits for its result. A panic in `f`
        /// is caught and returned as an error; the thread keeps running.
        fn run<R, F>(&self, f: F) -> Result<R, String>
        where
            R: Send + 'static,
            F: FnOnce() -> R + Send + 'static,
        {
            let (rtx, rrx) = channel::<Result<R, String>>();
            let job: Job = Box::new(move || {
                let r = catch_unwind(AssertUnwindSafe(f))
                    .map_err(|_| "internal error (panic) in the shell thread".to_owned());
                let _ = rtx.send(r);
            });
            self.tx
                .send(job)
                .map_err(|_| "the shell thread has stopped".to_owned())?;
            rrx.recv()
                .map_err(|_| "the shell thread has stopped".to_owned())?
        }
    }

    fn ui_worker() -> Result<&'static Sta, String> {
        static W: OnceLock<Result<Sta, String>> = OnceLock::new();
        W.get_or_init(|| Sta::start("shell-ui"))
            .as_ref()
            .map_err(Clone::clone)
    }

    fn existing_absolute(path: &Path) -> Result<PathBuf, String> {
        let full = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
        match std::fs::symlink_metadata(&full) {
            Ok(_) => Ok(full),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(format!("not found: {}", full.display()))
            }
            Err(e) => Err(format!("{}: {e}", full.display())),
        }
    }

    /// Opens an Explorer window on the folder of `path`, with `path`
    /// selected.
    ///
    /// Uses `SHOpenFolderAndSelectItems`; if that fails, starts
    /// `explorer.exe` with [`reveal_args`] as its raw command line.
    /// Explorer's exit code is ignored (it returns 1 on success). Returns an
    /// error if `path` does not exist or both ways fail.
    pub fn reveal(path: &Path) -> Result<(), String> {
        let full = existing_absolute(path)?;
        let for_shell = full.clone();
        let shell = ui_worker()?.run(move || select_in_folder(&for_shell))?;
        if shell.is_ok() {
            return Ok(());
        }
        Command::new("explorer.exe")
            .raw_arg(reveal_args(&full))
            .spawn()
            .map(drop)
            .map_err(|e| {
                format!(
                    "cannot reveal {}: {} ; explorer.exe: {e}",
                    full.display(),
                    shell.err().unwrap_or_default()
                )
            })
    }

    fn select_in_folder(path: &Path) -> Result<(), String> {
        let name = HSTRING::from(path.as_os_str());
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        // SAFETY: `name` outlives the call; `pidl` is freed below on every path.
        unsafe {
            SHParseDisplayName(&name, None, &mut pidl, 0, None)
                .map_err(|e| format!("SHParseDisplayName: {e}"))?;
            let r = SHOpenFolderAndSelectItems(pidl, None, 0)
                .map_err(|e| format!("SHOpenFolderAndSelectItems: {e}"));
            ILFree(Some(pidl));
            r
        }
    }

    /// Opens `path` (a file or a folder) with its default application
    /// (`ShellExecuteExW`, verb "open"). Returns an error if `path` does not
    /// exist or the shell fails.
    pub fn open(path: &Path) -> Result<(), String> {
        let full = existing_absolute(path)?;
        ui_worker()?.run(move || {
            let file = HSTRING::from(full.as_os_str());
            let mut info = SHELLEXECUTEINFOW {
                cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOASYNC,
                lpVerb: w!("open"),
                lpFile: PCWSTR(file.as_ptr()),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            // SAFETY: `info` and the strings it points to live across the call.
            unsafe { ShellExecuteExW(&mut info) }
                .map_err(|e| format!("cannot open {}: {e}", full.display()))
        })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_path_is_quoted_but_the_switch_is_not() {
        let line = reveal_args(Path::new(r"C:\Some Folder\a b.jpg"));
        assert_eq!(line, r#"/select,"C:\Some Folder\a b.jpg""#);
        assert_eq!(
            reveal_command(Path::new(r"C:\Some Folder\a b.jpg")),
            r#"explorer.exe /select,"C:\Some Folder\a b.jpg""#
        );
    }

    #[test]
    fn a_path_without_spaces_is_quoted_the_same_way() {
        let line = reveal_args(Path::new(r"C:\pics\a.jpg"));
        assert_eq!(line, r#"/select,"C:\pics\a.jpg""#);
    }

    #[test]
    fn the_whole_argument_is_never_quoted() {
        // The house bug: an argument list quotes `/select,<path>` as a whole
        // because it contains a space, and Explorer opens Documents.
        let line = reveal_args(Path::new(r"C:\Some Folder\a b.jpg"));
        assert!(!line.starts_with('"'));
        assert_ne!(line, r#""/select,C:\Some Folder\a b.jpg""#);
        assert!(!reveal_command(Path::new(r"C:\Some Folder\a b.jpg")).contains("\"/select"));
    }

    #[cfg(windows)]
    #[test]
    fn missing_paths_are_errors_without_starting_anything() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("nope.jpg");
        assert!(open(&missing).unwrap_err().contains("not found"));
        assert!(reveal(&missing).unwrap_err().contains("not found"));
    }
}
