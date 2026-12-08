# Image Grouper

Point it at folders of images. It works out which pictures belong together,
shows the groups, lets you correct them, and writes them out renamed
`<group>_<n>.<ext>`: `1_1.jpg`, `1_2.jpg`, `2_1.png`, or `Beach_1.jpg` for a
group you named.

Windows 10/11 (x64) · version 3.0.0 · MIT licence

## What it does

- **Groups by picture content.** A vision model (DINOv2-small, inside the
  exe) compares what is in the pictures. This is an album question, not a
  duplicate question: file size, resolution and metadata are never used.
- **You correct the groups before anything is written.** Move images
  between groups, make a new group, merge, split in two, dissolve, rename a
  group, leave images out. These edits have their own Undo and Redo.
- **Three output modes.** Copy to a folder, move to a folder, or rename in
  place. Move and rename in place come with a warning dialog.
- **Undo of an output, also after a restart.** Every output is recorded in a
  history of the last 50 operations.
- **Never overwrites, never deletes.** A name that is taken gets ` (2)`,
  ` (3)` and so on. The only removal is the undo of the app's own copies.
- **Many formats.** HEIC, AVIF and other formats work through Windows' own
  codecs when the matching Store extension is installed.

## Install

Download `ImageGrouper.exe` from the
[latest release](https://github.com/MechAkh/ImageGrouper/releases/latest).

- The exe is a single file of about 62 MB; the vision model is inside. Put it
  anywhere and double-click it. It needs no installer.
- It needs the **Microsoft Edge WebView2 Runtime**. Windows 11 includes it.
- It needs the **Microsoft Visual C++ 2015-2022 x64 runtime**. Most PCs
  have it. The app is not tested on a PC without it.
- It uses `DirectML.dll`, which ships with Windows 10 1903 and later.
- The app uses no network at run time.
- The exe is unsigned, so SmartScreen may warn about an unknown publisher.
  Choose **More info**, then **Run anyway**.

You can also build the exe yourself; see [Build from source](#build-from-source).

## How to use it

1. **Add folders.** Click **Add folders** in the sidebar, or drag folders or
   files from Explorer onto the window (a file adds its folder).
   **Include subfolders** and **Reuse cached analysis** are under Options.
2. **Analyse.** Click **Analyse**. The app reads every image once and gives
   it a feature vector. The progress shows the phase, the counts and the time
   left.
3. **Set the similarity.** The **Similarity** slider goes from 30 % (looser)
   to 95 % (stricter); the default is 60 %. Moving it groups again from the
   vectors in memory, without reading any file. If you already corrected
   groups by hand, the app asks first, because a new grouping discards those
   edits. If the images are too alike for the chosen level, a notice asks you
   to raise the similarity: the groups are then incomplete.
4. **Correct the groups.** Select images and use **Move to group…**
   (<kbd>M</kbd>), **New group** (<kbd>N</kbd>), **Remove from group**
   (<kbd>Delete</kbd>; this deletes no file) or **Leave out** (the output does
   not write them). You can also drag tiles between groups. A group can be
   merged with others, split in two at its weakest link, dissolved, or
   renamed. **Undo** and **Redo** in the toolbar take back these edits.
5. **Decide on the images that match nothing.** Under **Images that match
   nothing**, choose **Each in a group of its own**, **All in one group** or
   **Leave them out**. "Attach to nearest groups" lets each such image join
   the group it is nearest to, when that similarity is at least the slider
   value minus 10. It is a command you choose, not part of the automatic
   grouping.
6. **Write the output.** Choose a mode in the output bar, a destination
   folder for copy and move, and optionally **A subfolder per group**. A
   confirm dialog shows what will happen first.

### The three output modes

| Mode | What happens to each file | Where it goes |
|---|---|---|
| **Copy to folder** | Copied; the source is only read. | `<destination>\<new name>`, or `<destination>\<group folder>\<new name>` with subfolders |
| **Move to folder** | Moved out of its folder. | As for copy |
| **Rename in place** | Renamed where it is. | Its own folder, or `<scanned folder>\<group folder>\<new name>` with subfolders |

- For copy and move, the destination must not be a source folder, inside
  one, or contain one.
- **Move and rename in place change your source folders.** Other programs
  that point at these files lose them. A warning dialog comes first, with the
  numbers and some sample names, and the focus is on Cancel.
- A file whose size or modified time changed since the analysis, or that is
  gone, is skipped and listed.
- **Cancel** stops after the file in hand. What was done stays done and is in
  the history.

### Writing part of the groups

Switch the output bar from **All** to **Selection** to write only the
selected images and the groups whose header is ticked (or use **Write
selected…** on a tile's menu or a ticked group header; <kbd>Ctrl</kbd>+<kbd>Enter</kbd>
starts the output). Written images leave the window, so you can go on
grouping the rest and write it later.

- Names stay unique across these outputs: a group that is partly written
  keeps its number and the rest counts on (`1_1`…`1_3` written, then
  `1_4`, `1_5` …), and other groups skip the numbers already used, also
  after you change the similarity. Later outputs into the same folder fit
  in without ` (2)` names.
- The summary shows how many images are written, and a group shows
  "+3 written".
- Undoing an output brings its images back into the group they came from.

### Undo and history

**History** lists the outputs, newest first, at most 50. The list survives a
restart. Undo reverses the newest operation that has files left to undo:

- A moved or renamed file goes back to its original path when it still has
  the size and modified time recorded after the move, and the original path
  is free.
- A copy is removed when it is unchanged and its original still exists.
- Folders that the operation created are removed when they are empty.
- A file that does not meet these conditions is left as it is and listed as
  refused. It stays in the history entry, so you can try the undo again.
- There is no redo: run the output again.

### New names and collisions

- Groups are numbered 1, 2, 3 … from the largest group down. With "Each in a
  group of its own", the single images continue the numbering; with "All in
  one group", that group gets the next number.
- A member's new name is `<group name>_<n><ext>`, counted from 1, with the
  file's own extension.
- A group you named keeps that name and takes no number. A name may not be
  only digits, may not contain a character that Windows forbids in file
  names, and may not be used by another group.
- The numbers are worked out again after each edit, so a group can change
  its number.
- When a new name is already taken by another file, the output writes
  `<group name>_<n> (2)<ext>`, then `(3)` and so on. It never overwrites. A
  name held by a file that the same output moves away counts as free.

## How it works

- **The model.** Each image is resized so that its longer side is 224 px,
  padded to a square (never cropped, never squashed), and run through
  DINOv2-small, a uint8-quantised ONNX model on the CPU. The result is one
  384-number vector per image. The app runs one image per model run, so a
  picture always gets the same vector.
- **Complete linkage.** Two images are similar when their vectors point the
  same way. A group only forms when every member is at least as similar to
  every other member as the slider says, so a group cannot grow by a chain
  of small steps. On held-out test albums this rule beat the average linkage
  of the Python version.
- **Why not file size or metadata.** These say nothing about what is in the
  picture, and they change when an image is resized or re-encoded. EXIF
  orientation is the one exception: it is honoured, because it decides how
  the picture looks.

[docs/DESIGN.md](docs/DESIGN.md) has the details and the measurements.

## What changed since 2.2.0

Versions 1.0.0 to 2.2.0 were a Python/tkinter app. They are in the git
history and under the tag `v2.2.0`. Version 3.0.0 is a remake in Rust and
Tauri 2:

- Three output modes (copy, move, rename in place) instead of copy only.
- Undo of an output, kept across restarts.
- Groups can be corrected before they are written, with undo and redo of the
  edits.
- Complete linkage instead of average linkage. Measured on held-out albums:
  peak pairwise F1 0.569 against 0.535 on the Python vectors. With the new
  vectors the peak is 0.579 at similarity 60, the new default.
- A fix: the Python app ran the model on 16 images at a time, and with the
  quantised model a vector then depended on the other images of the batch.
  The new app runs one image at a time, so a picture always gets the same
  vector.
- Faster analysis: about 44 images/s on a 16-thread PC, against 20-24 for the
  Python app on the same files.
- More formats through Windows' own codecs.
- A dark and a light theme, shared with the duplicate finders.

At the first start, version 3.0.0 renames the Python app's data folder to
`ImageGrouper.python-backup` and does not delete it (see
[Data and privacy](#data-and-privacy)).

## Build from source

You need:

- Rust (rustup) with the MSVC target;
- the Visual Studio C++ build tools.

Node is not needed. The UI is static HTML, CSS and JavaScript with no build
step.

Double-click `build.bat`, or run it from a Command Prompt in the project root:

```bat
build.bat
```

It runs this command with `CARGO_TARGET_DIR=target` (and `CARGO_BUILD_JOBS=4`
unless it is set), then copies the exe to `dist\ImageGrouper.exe`:

```bat
cargo build --release -p imagegrouper --bin ImageGrouper
```

The first build downloads the prebuilt onnxruntime static library (about
360 MB). The `ort` build script checks its hash. The script ends with a
`pause`, so the window stays open until you press a key.

## Tests

From the project root:

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

`cargo test --workspace` runs 175 tests; 4 are ignored (2 benchmarks, and 2
probe tests that need `IG_PROBE_DIR`). No test opens a window, uses the
network or touches files outside temporary folders.

To work on the UI without the backend, serve `ui\` with any static server and
open it with `?mock` in the query string:

```powershell
py -3 -m http.server 5181 --directory ui
```

Then open `http://127.0.0.1:5181/?mock=results`.

## Project layout

| Folder              | Contents                                                        |
|---------------------|-----------------------------------------------------------------|
| `core\`             | `igcore`: the engine, no GUI (discover, vectors, search, clustering, arrangement, output plan, execution, history and undo, cache, settings) |
| `img\`              | `igimg`: decoding, EXIF orientation, model input, thumbnails    |
| `embed\`            | `igembed`: the DINOv2-small model on onnxruntime                |
| `app\`              | `imagegrouper`: the Tauri 2 app and its backend                 |
| `ui\`               | Static frontend (HTML, CSS, JavaScript)                         |
| `docs\`             | [DESIGN.md](docs/DESIGN.md) (design and measurements), [IPC.md](docs/IPC.md) (UI and backend contract) |
| `tools\make_icons\` | Renders the app icon                                            |

## Data and privacy

The app keeps its data in `%LOCALAPPDATA%\ImageGrouper\`:

| File or folder    | Contents                                       |
|-------------------|------------------------------------------------|
| `app-data.json`   | Marks the folder as this app's                 |
| `settings.json`   | Settings                                       |
| `vectors.sqlite3` | Vector cache                                   |
| `history\`        | One record per output operation, for Undo      |
| `crash.log`       | Crash log, written only on a crash             |

- The cache is keyed by path, size and modified time, so a new analysis
  runs the model only on the files that changed. It is safe to delete: a missing or
  broken cache only makes the next analysis slower. **Clear** under Options
  empties it, and **Reuse cached analysis** turns it off.
- The Python versions used a folder of the same name. At start-up, a folder
  without `app-data.json` is renamed to `ImageGrouper.python-backup` (`-2`,
  `-3` … when that name is taken). Nothing is deleted.
- Nothing leaves the PC. The model runs locally and the app uses no network.

## Sibling apps

[Duplicate Image Finder](https://github.com/MechAkh/DuplicateImageFinder)
and [Duplicate Video Finder](https://github.com/MechAkh/DuplicateVideoFinder)
share the UI of this app. Those two find copies of the same file; this one
finds pictures that belong in the same album.

## Licence

[MIT](LICENSE).
