# CLAUDE.md

This file guides Claude Code when working in this repository.

> Image Grouper (Rust + Tauri 2, version 3.0.0), a remake of the Python app
> (1.0.0 to 2.2.0, tag `v2.2.0`). The UI is shared with Duplicate Image
> Finder and Duplicate Video Finder (see "App family").

## Commands

The toolchain is Rust (rustup) with the MSVC target and the Visual Studio
C++ build tools. Node is not needed: the UI is static HTML/CSS/JS with no
build step. Run all commands from the project root.

```bat
:: Release build: cargo build --release -p imagegrouper --bin ImageGrouper
:: with CARGO_TARGET_DIR=target and CARGO_BUILD_JOBS=4 unless set, then
:: copies the exe to dist\. Ends with a pause.
build.bat
```

```powershell
# Tests: 175 pass, 4 ignored
cargo test --workspace
cargo test -p igcore        # 84 tests, 2 ignored benchmarks
cargo test -p igembed       # 8 tests
cargo test -p igimg         # 31 tests
cargo test -p imagegrouper  # app library 26, tests\backend.rs 13,
                            # tests\embed_glue.rs 3, tests\probe.rs 2 ignored

# Lint and format
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all

# UI without the backend (mock backend)
py -3 -m http.server 5181 --directory ui
# then open http://127.0.0.1:5181/?mock=results
```

- Mock switches in the query string: `?mock=results,large,slow,none,fail,errors,cmderr,edited,history,blocked,collide,noattach,capped,written,refuse`
  and `groups=N`. Inside the app the mock loads only with `?mock`; without
  the backend the app shows an error page.
- `ImageGrouper.exe --window-pos=X,Y` places the window (a test aid; the
  window state is then neither restored nor saved).
- No test opens a window, uses the network or touches files outside
  temporary folders. Keep it so.

## Architecture

```
Cargo.toml        workspace: core, img, embed, app (version 3.0.0, edition 2024)
build.bat         release build → dist\ImageGrouper.exe
core\   igcore    engine, no GUI: discover, vector store and similarity
                  scale, search (all pairs), cluster (complete linkage),
                  arrange (the editable arrangement), plan (output plan),
                  exec (never-overwrite execution), journal (history and
                  undo), fsops, files, cache (SQLite), settings, scan
img\    igimg     decode (jpeg-decoder, image, WIC), EXIF orientation,
                  preprocess (the model input), thumbnails
embed\  igembed   the DINOv2-small model (embed\model\, compiled in) on
                  onnxruntime through the ort crate; a pool of sessions
app\    imagegrouper   Tauri 2 app: backend.rs (all logic, no Tauri
                  types), main.rs (commands, events, window), embed.rs
                  (glue igimg → igembed → igcore::Embed), thumbproto.rs,
                  paths.rs (data folder), shell.rs, args.rs, crash.rs;
                  tests\backend.rs, tests\embed_glue.rs, tests\probe.rs
ui\               static frontend: index.html, css\tokens.css, css\app.css,
                  js\ (api, mock, main, sidebar, panels, results, grouplist,
                  tile, layout, viewer, output, confirm, dom, state, format,
                  contextmenu, dialogs, keyboard), assets\app-icon.svg
docs\             DESIGN.md, IPC.md
tools\make_icons\ renders ui\assets\app-icon.svg to app\icons\ (own workspace)
```

- **igimg and igembed do not depend on each other or on igcore.** The app
  glues them in `app\src\embed.rs` (igimg → igembed → `igcore::Embed`), and
  `tests\embed_glue.rs` pins the glue.
- imagegrouper is thin glue. `backend.rs` holds the logic and has no Tauri
  types, so `tests\backend.rs` can test it end to end.
- **`docs\IPC.md` is the UI↔backend contract.** Change it first, then both
  sides (`app\` and `ui\`, including `ui\js\mock.js`).
- **`docs\DESIGN.md` is the design authority**, with the measured
  constants. When code and DESIGN.md disagree, fix one of them on purpose.
- The model: DINOv2-small, uint8-quantised ONNX (22 MB), CPU, `ort`
  2.0.0-rc.15 with static onnxruntime 1.31, loaded from memory. Input
  3×224×224 (longer side to 224 with a port of Pillow's bicubic, ImageNet
  normalisation, zero padding to a square after normalisation); the vector
  is the L2-normalised CLS token, 384 f32. A pool of sessions with 1
  intra-op thread each, default `min(logical cores, 8)`.
- The similarity scale: `COSINE_FLOOR = 0.30` (`core\src\vector.rs`);
  similarity % = (cos − 0.30) / 0.70 × 100, clamped. Slider 30..95, default
  60.

## App family

Image Grouper shares the UI code, the layout and the neutral tokens with
Duplicate Image Finder (teal,
https://github.com/MechAkh/DuplicateImageFinder) and Duplicate Video Finder
(indigo, https://github.com/MechAkh/DuplicateVideoFinder). Only the accent,
the name, the icon glyph and the media-specific parts differ. This app's
`ui\` is a port of Duplicate Image Finder's. The accent here is orchid (dark
`#E7A1ED`, light `#9E3BA5`).

- Files identical to Duplicate Image Finder's: `ui\js\state.js`,
  `format.js`, `contextmenu.js`, `dialogs.js`, `keyboard.js`.
- `tokens.css`: the accent set only. `app.css`: the shared part (the first
  292 lines) unchanged, then a section "Image grouper only".
- Media-specific here: `index.html`, `api.js`, `mock.js`, `main.js`,
  `sidebar.js`, `panels.js`, `results.js`, `grouplist.js`, `tile.js`,
  `layout.js`, `viewer.js`, `dom.js`, and the new `output.js`,
  `confirm.js`.
- Known differences:
  - No delete path at all here. The app never deletes a user's file; the
    only removal is the undo of its own copies.
  - Tiles are dragged with pointer events, because Tauri's drag-drop
    handling swallows HTML5 drag events.
  - The output bar, the history dialog and the group edit commands exist
    only here.
- A change to a shared file is ported to the siblings in the same piece of
  work, or recorded as a known difference in the CLAUDE.md files.

## Rules that must hold

- **Logic stays out of the GUI.** Engine logic goes in igcore (GUI-free,
  tested with synthetic data); app logic goes in `backend.rs` (no Tauri
  types, tested by `tests\backend.rs`). `main.rs` and `ui\` are checked by
  hand only, so logic put there goes untested.
- **Every fast path keeps its brute-force cross-check test.**
  - Search (blocked, parallel all-pairs) against a naive loop.
  - Clustering (greedy complete linkage over the sparse pair list) against
    a textbook O(n³) implementation.
  - Output plan against a naive simulator.

  The search cross-check carries a guard that the fixture really produced
  pairs; an earlier cross-check passed by comparing two empty sets. Do not
  weaken or delete these tests or the guard.
- **One image per model run.** The quantised model makes a vector depend on
  the other images of its batch (batch-1 against batch-16 cosine: min 0.87,
  mean 0.976). A test pins it. Do not batch.
- **Any change to the vector bumps `igembed::ALGO_VERSION`** (now 1,
  `embed\src\lib.rs`). It names model + preprocessing + onnxruntime
  version; bump it when any of the three changes. The cache rejects rows of
  another version; without the bump it serves stale vectors.
- **The constants come from measurements** (DESIGN.md): `COSINE_FLOOR`, the
  default similarity 60 (peak pairwise F1 0.579), complete linkage, the
  attach rule (similarity − 10), pad-not-crop, 224 px (fixed by the graph).
  These variants were measured and rejected: mean of the patch tokens, CLS +
  mean patch, flip test-time augmentation, neighbour smoothing, mean-centring,
  centroid linkage, average linkage, approximate search. Do not add one again
  without a new measurement, and update DESIGN.md with the new numbers. When
  a measurement contradicts a design, the measurement wins.
- **Never overwrite, never delete a user's file.** Execution uses
  `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` (with
  `MOVEFILE_COPY_ALLOWED` for another volume) and `CopyFileExW` with
  `COPY_FILE_FAIL_IF_EXISTS`. A taken name gets ` (2)`, ` (3)` …; a name
  taken by a file of the same plan goes through a temporary name
  `.<hex>.igtmp<ext>` in the same folder. A source whose size or modified
  time changed since the analysis is skipped. No attribute is changed. A
  cancel never leaves a temporary name behind. The only removal is the
  undo of a copy the app made.
- **Undo restores exactly the recorded steps and refuses a changed file.**
  The journal (one JSON-lines file per operation in `<data folder>\history`)
  appends and flushes each step before the next one, so it records exactly
  what was done. Undo walks the records backwards: a moved file goes back
  only when it still has the recorded size and modified time and the
  original path is free; a copy is removed only when it is unchanged and
  its original still exists with the same size; created folders are
  removed only when empty. Refused files stay in the entry. No redo.
- **It is not a duplicate finder.** Similarity is about picture content.
  File size, resolution and metadata are never a similarity signal; size
  and modified time exist for the cache, the output checks and display.
  EXIF orientation is honoured, because it decides how the picture looks.
  Do not import the duplicate finders' descriptors or their stricter
  behaviour.
- **Results are a contact sheet that wraps, never a horizontal strip.** A
  large group is read by scrolling down.
- **`docs\IPC.md` first.** Every change to a command, an event, a type or
  user-visible behaviour starts there.
- **The cache and settings degrade silently.** A broken cache means "no
  cache", never a failed analysis. Settings are parsed field by field and
  written atomically.
- **The data folder carries the marker `app-data.json`.** At start-up,
  `AppPaths::prepare` renames a folder `ImageGrouper` without the marker
  (the Python app's data) to `ImageGrouper.python-backup` (`-2`, `-3` …
  when taken), and never deletes it. If the rename fails, the run uses
  `ImageGrouper.pending`. Its tests use temporary folders only.
- **Every code change ends with `build.bat` rebuilt.** Give the path of
  `dist\ImageGrouper.exe` in the report.

## Traps

- The first `build.bat` (or any first build in a new target dir) downloads
  the prebuilt onnxruntime static library, about 360 MB, hash-checked by
  the `ort` build script.
- The exe imports `MSVCP140.dll` (the Visual C++ 2015-2022 x64 runtime) and
  `DirectML.dll` (in Windows 10 1903 and later). A PC without the VC++
  runtime is not tested.
- `std::fs::rename` and `std::fs::copy` replace an existing target on
  Windows. Do not use them for an output step; use the `fsops` calls
  above.
- Tauri's drag-drop handling swallows HTML5 drag events in the page. Folder
  drops come through Tauri's native drag-drop events; tile drags use pointer
  events.
- The search is capped at 6 million pairs (`MAX_PAIRS`,
  `core\src\search.rs`); `Arrangement.capped` tells the UI. At the cap (for
  example 5,000 very alike images at a low similarity) clustering takes
  about 9 s.
- The 2 ignored tests in `tests\probe.rs` need `IG_PROBE_DIR` set to a
  folder of images.
- `tools\make_icons` is its own cargo workspace with its own lock file.
- A process started from a packaged desktop app may see a redirected
  (MSIX-virtualised) `%APPDATA%` or `%LOCALAPPDATA%`. That is expected; do
  not "fix" it in code.
