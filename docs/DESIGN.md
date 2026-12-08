# Image Grouper: design

Image Grouper is a Tauri 2 app: a GUI-free Rust engine, a decoding crate, a
model crate, a thin Tauri shell, and a static HTML/CSS/JS UI in WebView2.
The UI ↔ backend contract is in [IPC.md](IPC.md). This file is the
authority for behaviour and holds the measured constants; when code and
this file disagree, fix one of them on purpose. Version 3.0.0 is a remake
of the Python/tkinter app (versions 1.0.0 to 2.2.0, still in the git
history and under the tag `v2.2.0`), called "the Python app" below, where
that comparison explains a design choice.

Image Grouper answers an album question, not a duplicate question: which
pictures belong together by what is in them. File size, resolution and
metadata are never a similarity signal. EXIF orientation is honoured,
because it decides how the picture looks. The sibling apps
([Duplicate Image Finder](https://github.com/MechAkh/DuplicateImageFinder),
[Duplicate Video Finder](https://github.com/MechAkh/DuplicateVideoFinder))
answer the duplicate question; do not import their descriptor.

## 1. Layout

```
ImageGrouper/
├── Cargo.toml            workspace: core, img, embed, app (version 3.0.0, edition 2024)
├── core/   (igcore)      the engine, no GUI, no pixels, no model: discovery,
│                         the vector store and the similarity scale, search
│                         (all pairs), cluster (complete linkage), arrange
│                         (the editable arrangement), plan (the output plan),
│                         exec (never-overwrite execution), journal (history
│                         and undo), fsops, files, cache (SQLite), settings,
│                         scan. The vectors come through the `scan::Embed`
│                         trait; the tests use a fake.
├── img/    (igimg)       pixels: decode (jpeg-decoder, image, WIC), EXIF
│                         orientation, preprocess (the model input),
│                         thumbnails and their LRU.
├── embed/  (igembed)     the DINOv2-small model (embed/model/, compiled in)
│                         on onnxruntime through the `ort` crate; a pool of
│                         sessions. Knows nothing about files or images.
├── app/    (imagegrouper) Tauri 2 shell: backend.rs (all logic, no Tauri
│                         types), main.rs (commands, events, window),
│                         embed.rs (the glue igimg → igembed → igcore::Embed),
│                         thumbproto.rs, paths.rs (data folder), shell.rs,
│                         args.rs, crash.rs; tests/backend.rs,
│                         tests/embed_glue.rs, tests/probe.rs.
├── ui/                   static frontend (no npm, no build step), plus a
│                         mock backend so it runs in a plain browser.
├── docs/                 DESIGN.md, IPC.md
├── tools/make_icons/     renders ui/assets/app-icon.svg to app/icons/ (own workspace)
└── build.bat             one-command release build → dist\ImageGrouper.exe
```

- igimg and igembed do not depend on each other or on igcore. The app
  glues them in `app/src/embed.rs`, the only place they meet, and
  `tests/embed_glue.rs` pins the glue.
- `backend.rs` holds one `Mutex<State>` (the analysis, the arrangement and
  what runs), one `Mutex<Settings>` and one `Mutex<History>` (the output
  journals). No lock is held across an analysis, a regroup, an output, an
  undo or a thumbnail render: a command takes what it needs under the lock,
  works without it, and stores its result under the lock again. The history
  lock is never taken while the state lock is held.
- State rules: one analysis at a time; grouping, edit, output and undo
  commands reject while an analysis, an output or an output undo runs; a
  completed analysis replaces the arrangement and its edit history, never
  the output history.
- The probes behind the measured numbers in this file are not in the
  repository (`probe/` is ignored by git). Where a number can be
  reproduced from the repository, the section names the test.

House conventions apply: logic lives in the GUI-free crates and is what the
tests cover; every fast path has a brute-force cross-check test; the app
never deletes a user's file; the cache degrades silently to a no-op;
settings are parsed field by field and written atomically.

## 2. Discovery (`core::discover`)

Ported from Duplicate Image Finder.

1. Roots: make each folder absolute; a folder that does not exist or is not
   a directory is reported as a scan error. Canonicalise once per root
   (`dunce::canonicalize`, no `\\?\` prefix). Drop duplicate roots
   (compared lower-cased) and, when recursive, roots nested inside another
   root.
2. Walk with `walkdir`, `follow_links(false)`, so junctions and symlinks
   are not followed and loops are impossible. Without "recursive" only the
   top level is read. Directories named `$RECYCLE.BIN` and
   `System Volume Information` (case-insensitive) are never walked into.
3. Size and modified time (ns since the Unix epoch) come from the directory
   entry; on Windows `walkdir` keeps the enumeration data, so this costs no
   extra syscall.
4. Cloud placeholders: a file with `FILE_ATTRIBUTE_OFFLINE` (0x1000),
   `FILE_ATTRIBUTE_RECALL_ON_OPEN` (0x40000) or
   `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS` (0x400000) is skipped and counted
   as "online-only": reading it would make the cloud client download it.
5. Extensions (case-insensitive):
   - native decoders: jpg jpeg jpe jfif png apng gif bmp dib tif tiff webp
     tga ppm pgm pbm pnm ico qoi
   - WIC fallback (decodes only when a Windows codec is installed): heic
     heif hif avif jxl jxr wdp hdp dng cr2 cr3 nef nrw arw srf sr2 orf rw2
     raf pef srw x3f erf mrw 3fr rwl iiq
6. Unreadable directories and entries are scan errors; the walk continues.
   Cancel is polled for every entry.
7. Each file is tagged with the root it was found under (the `inPlace`
   output with subfolders needs it, section 9). The output is sorted by the
   lower-cased path and deduplicated, so results never depend on walk order
   or thread count.

`resolve_drop` turns dropped items into folders: a folder stays, a file
becomes its folder, missing paths are dropped, duplicates (case-insensitive)
are removed, and the first occurrence keeps its place.

## 3. Descriptor (`igimg::preprocess`, `igembed`), `ALGO_VERSION = 1`

Every image becomes one unit-length 384-d vector (f32) from DINOv2-small.

### 3.1 The model

- DINOv2-small, uint8-quantised ONNX graph (22 MB), compiled into the
  binary and run on the CPU.
- The vector is the CLS token (token 0) of `last_hidden_state`
  (1×257×384), L2-normalised.
- The input is 224×224 and fixed: the graph bakes in 257 position
  embeddings (16×16 patches of 14 px plus CLS). Any other size fails.

### 3.2 Preprocessing (`igimg::preprocess`)

The recipe of the Python app, step for step:

1. **Decode.** A JPEG is decoded at a reduced DCT scale by Pillow's `draft`
   rule for a 448×448 box (`DRAFT`, two model tiles, so the decode never
   undershoots the target); every other format at full size. Decoders:
   the `image` crate for the native formats, `jpeg-decoder` for JPEG with
   IDCT scaling, and WIC as the fallback (COM initialised MTA once per
   thread, the imaging factory kept in a thread-local and reused). Files
   above 512 MB are decoded from the path, never read into memory whole.
2. **EXIF orientation**, applied exactly once. The HEIF family is the
   exception: its WIC decoder applies the container's own rotation, so
   EXIF orientation is not applied again.
3. **RGB**: grey is copied to three channels; alpha is dropped, not
   composited, as Pillow does it.
4. **Resize**: the longer side to 224 with Pillow's bicubic filter, through
   a port of Pillow's `Resample.c` (`pil_resize_rgb`). It gives tensors
   bit-identical to the Python app on the same decoded pixels. Do not swap
   in another resizer.
5. **Normalise**: `(v / 255 − mean) / std` with the ImageNet mean
   (0.485, 0.456, 0.406) and std (0.229, 0.224, 0.225).
6. **Pad** with zeros to 224×224, centred, **after** normalisation, so the
   border is exactly zero (the dataset mean). Never a crop: a centre crop
   discards 44% of a 16:9 frame. Never a squash. Channels first (CHW).

### 3.3 One image per run

The Python app ran the model in batches of 16. The quantised model makes a
vector depend on the other images of its batch: the cosine between the
batch-1 and the batch-16 vector of one image was min 0.87, mean 0.976. So
the same picture got a different vector in another folder or another
order. This app runs **one image per run**, so a picture always gets the
same vector. A test pins it.

### 3.4 Runtime, sessions and memory

`ort` 2.0.0-rc.15 with a statically linked onnxruntime 1.31. The model is
loaded from memory, telemetry is off, the graph optimisation level is All.
`Embedder` holds a pool of sessions, each with 1 intra-op thread and no
inter-op parallelism, so N scan threads embed N images at once. The
default pool is `min(logical cores, 8)`.

Measured on a 16-thread PC:

| Sessions | Working set | Images/s |
|---|---|---|
| 1 | 104 MB | 9.4 |
| 4 | 237 MB | 30.3 |
| 8 | 423 MB | 44.4 |
| 16 | 803 MB | 44.2 |

About 47 MB per session (each holds its own optimised graph and working
memory). 8 and 16 sessions embed equally fast, so 8 is the cap: more only
costs memory. The Python app ran at 20-24 images/s on the same files.

### 3.5 Parity with the Python app

Over the 234 benchmark files, the cosine between this app's vectors and the
Python app's batch-1 vectors is min 0.9855, mean 0.9933. The difference
comes from the onnxruntime version (1.31 against 1.28: about 0.005) and the
JPEG decoder.

### 3.6 `ALGO_VERSION`

`igembed::ALGO_VERSION` (now 1) names the whole vector recipe: the model
file, the preprocessing (decode, orientation, resize, normalisation,
padding) and the onnxruntime version. It is stored with every cached
vector, and the cache rejects rows of another version (section 12). Bump it
when any of the three changes: a cache that mixes vectors of two recipes
groups by a mixture of two feature spaces.

## 4. Similarity scale and calibration (`core::vector`)

### 4.1 The floor

Similarity is the cosine of two vectors, rescaled so that the slider spans
a range that is actually reachable (the Python app's scale, ported
exactly):

```text
similarity % = clamp((cos − COSINE_FLOOR) / (1 − COSINE_FLOOR), 0, 1) × 100
COSINE_FLOOR = 0.30
```

The floor is measured, not chosen. With this app's vectors, the median
cosine of same-album pairs is 0.845 and of different-album pairs 0.273, so
0.30 puts unrelated pairs near 0%. Tests pin that the scale has no ceiling
below 100%: the version before the Python app had a near-constant block in
its distance that capped any two distinct pictures at 65%.

`min_cosine(pct)` is the inverse: the lowest cosine whose similarity is at
least `pct`. The search and the clustering work in cosine; the UI shows
percent with one decimal.

The dot product uses eight independent lanes reduced in a fixed order, so
the same two vectors give the same bits on every call and in any thread.
That makes the search and the clustering deterministic.

### 4.2 Calibration

The benchmark: 39 albums × 6 images (234 images), scored on held-out
halves. Pairwise F1 of complete linkage (section 6) with this app's
vectors, by similarity:

| Similarity | Pairwise F1 |
|---|---|
| 45 | 0.525 |
| 50 | 0.526 |
| 55 | 0.563 |
| **60** | **0.579** (precision 0.508, recall 0.672) |
| 62.5 | 0.576 |
| 65 | 0.558 |
| 70 | 0.507 |
| 80 | 0.397 |
| 90 | 0.333 |

The `calibration_table` test of the app crate prints the table.

### 4.3 The default

The slider runs 30..95 (integers); the default is **60**, the peak of the
table. The Python app's default was 70 (its peak with average linkage and
its own vectors).

## 5. Search (`core::search`)

Input: the vector store and a similarity. Output: every pair `(i, j, cos)`
with `i < j` and `cos ≥ min_cosine(similarity)`, sorted by `(i, j)`. It
must be exactly the set that a naive loop finds.

- **Exact all pairs.** The rows are cut into blocks of 32 (`BLOCK_ROWS`);
  a block is compared with every later vector by a 4-row dot-product
  kernel (bit-identical to four single dot products). The blocks run in
  parallel with rayon, one batch of blocks at a time. Memory is bounded by
  the batch, never by n²: only the pairs that pass are kept.
- **The cap.** At most 6,000,000 pairs (`MAX_PAIRS`, 12 bytes a pair:
  about 72 MB). The list is trimmed inside a block as well as between
  batches, because a small collection is one single batch. When the cap is
  reached, the list holds the first pairs in `(i, j)` order,
  `Arrangement.capped` is true and the UI asks the user to raise the
  similarity.
- **Cross-check.** A test compares the search against a naive loop, with a
  guard that the fixture really produced pairs (an earlier cross-check in
  the Python app passed by comparing two empty sets).
- **No approximate search.** The Python app measured a projection-bounded
  search on 2,400 real images: it was correct and slower at every radius
  tried (0.1×, 0.6×, 0.5×), because its window does not stay narrow as the
  collection grows. Do not add one, or an LSH index, without a new
  measurement.
- Measured: 20,000 vectors at similarity 50 in 0.31 s.

## 6. Grouping (`core::cluster`): complete linkage

The analysis does not group. The app groups the result (phase `grouping`)
from the vectors in memory, so moving the slider regroups without reading
a file.

### 6.1 The rule

Complete linkage over the pair list of section 5: the similarity of two
clusters is the **lowest** similarity of any pair across them. Clusters
merge greedily from the most similar pair down, until no two clusters reach
the threshold. A pair missing from the list is below the threshold and
forbids the merge, so the sparse list is exact: two clusters merge only when
every cross pair is in the list.

Deterministic: ties go to the lower pair of (lowest member, lowest member),
and the input order of the pairs does not matter. Every cluster of 2 or
more images is a group; the rest are loners ("matches nothing").

Complete linkage cannot chain: a ladder of images, each close to the next,
does not collapse into one group.

### 6.2 Why

The Python app used average linkage. On held-out halves, complete linkage
beat it in both directions: F1 +0.118 / +0.026 on clean data, +0.017 /
+0.032 with distractors. On the Python vectors its peak pairwise F1 was
0.569 against 0.535 for average linkage; with this app's vectors the peak
is 0.579 at similarity 60 (section 4.2).

### 6.3 The cross-check

A test compares `complete_linkage` with a textbook O(n³) implementation.

Measured regroup times (planted albums): 5,000 vectors 0.135 s, 20,000
vectors 1.79 s. Known weak spot: at the pair cap (5,000 very alike images
at a low similarity) the clustering takes about 9 s.

### 6.4 Split in two

`split_group` runs complete linkage on the group's members alone, with no
threshold; the two halves are the two clusters of the last merge (the
group's weakest internal link). It uses the nearest-neighbour chain on a
dense matrix: complete linkage is reducible, so the chain builds the same
tree as the greedy order. Above 4,000 members (`SPLIT_DENSE_MAX`) the dense
matrix would pass 64 MB: then an evenly spaced sample of 4,000 members is
split, and every other member joins the half whose mean direction is
nearer (ties: the first half). The half with the lowest id comes first.
Deterministic.

### 6.5 Exemplar, matches and cohesion

- The **exemplar** is the member nearest the group's mean direction,
  computed in f64 and compared after rounding to 1e-9; ties go to the
  lowest id. In a two-image group both members are equidistant from the
  mean mathematically, and in f32 the two distances differ by an ulp:
  enough to let rounding noise, not the images, decide which file becomes
  `<n>_1`.
- A member's **match** is its similarity to the exemplar, one decimal (the
  exemplar: 100). Members are ordered exemplar first, then match
  descending, then path.
- The **cohesion** is the mean match of the other members (a single: 100).

### 6.6 Attach to nearest groups

`attach_loners`: each loner joins the group (kind "group" only) whose mean
direction is nearest, when that similarity is at least similarity − 10
(`ATTACH_MARGIN`). The means are those before any loner is attached.
Excluded files stay out. It is one edit step.

It helped on clean data and not with distractors, so it is a button the
user presses, not part of the automatic grouping.

## 7. What was measured and rejected

Measured on the album benchmark (39 albums × 6 images, held-out halves;
mAP baseline 0.6935 over all 234 images). Do not add any of these again
without a new measurement.

| Idea | Result | Why rejected |
|---|---|---|
| Mean of the patch tokens instead of CLS | mAP 0.587 | Hurts. |
| CLS + mean patch | mAP 0.658 | Hurts. |
| Flip test-time augmentation | mAP 0.6945 | No gain; doubles the model time. |
| Neighbour smoothing of the vectors | mAP about 0.72 | Unsafe: in a two-image collection an unrelated pair moves from 34% to 72% similarity, and it over-groups a real collection. |
| Mean-centring (from the Python notes) | | The gain vanished on held-out albums, and a two-image collection scores 0%. |
| Centroid linkage | F1 0.431 | Hurts. |
| Average linkage (the Python app's rule) | F1 0.535 against 0.569 (Python vectors) | Section 6.2. |
| Approximate (projection-bounded) search | Slower at every radius | Section 5. |
| Batched model runs | Cosine down to 0.87 for one image | Section 3.3. |

## 8. The arrangement and its edits (`core::arrange`)

The arrangement is how the images are put into groups: first by the
engine, then by the user. It knows no vectors: the exemplar, the matches
and the cohesion come from an `Oracle`, the split from a `Splitter`, and
the attachment from an `Attacher` (the engine's are in `core::cluster`).

It holds:

- **Groups** with stable ids. An id survives edits and renumbering;
  singles and the one loners group use reserved id ranges.
- **Loners** (images that match nothing) and the **loner rule**: `own`
  (each loner is written as a group of one, kind "single"), `together`
  (all loners as one last group, kind "loners"), or `omit` (listed in
  `omitted`, written nowhere). Changing the rule keeps the edits.
- **Excluded** files: left out of the output by the user.
- **Custom names**: at most 80 characters, a valid Windows file name part,
  not a reserved device name, not only digits (numbers belong to the
  automatic numbering), and not used by another group (compared without
  case). Leading and trailing spaces and dots are trimmed; `""` returns the
  group to its number. IPC.md `rename_group` has the full rule.
- **Undo and redo stacks** of whole states, 100 steps each (`MAX_UNDO`).

The edits (IPC.md "Grouping and edits"): move files to a group, to a new
group, back to the loners or to excluded (by drag, menu or keys); merge
(the first id keeps its name and identity); split in two (section 6.4);
dissolve (every member goes back to the loners); rename; attach the loners
to their nearest groups (section 6.6). A group left with one image becomes
a loner; a group left empty disappears (unless it holds written files,
section 8.1). Each edit is one undo step.

`set_similarity` regroups from the vectors in memory and clears the edit
history. When the arrangement is edited, it rejects with the exact message
`edited` until the UI has asked the user and calls again with
`discardEdits`.

### 8.1 Written files

An output can write a selection (IPC.md "Writing part of the
arrangement"). Files it wrote are **written**: they leave every list and
are not shown, so the user can go on grouping the rest.

- The arrangement keeps a map file id → (the view id of the group it was
  written from, the name prefix, the index `n`, the folder name, the op
  id). The map is outside the undo and redo snapshots: marking files
  written, or not written again, is no edit step.
- A snapshot that `undo_edit` or `redo_edit` makes current again is
  normalised against the map: written files are taken out; a file that an
  undo of an output brought back and that the snapshot does not hold goes
  to the loners. So an edit undo never brings a written file back. Group
  ids keep counting up across undo, so an id is never given twice.
- A group that holds written files stays a group with one image left, and
  stays (not shown, no edit can name it) with none, so an undo of the
  output puts the files back into the same group id. It goes away when
  its written files are all undone and it is empty, or on
  `set_similarity`.
- The app marks the files when the output finishes, from the executor's
  report: the files done, and with `inPlace` the unchanged ones; skipped
  and failed files stay. It uses the view the output was planned from, so
  every file keeps exactly the name it was written with.
- The undo of an output of the current arrangement (the app keeps op id →
  analysis) makes the files the undo put back (`UndoReport.put_back`: a
  moved file restored, a copy removed) not written again: each returns to
  the group it was written from if that group still exists, else to the
  loners. A refused file stays written. A group of one that holds no
  written file any more follows the usual rule (a loner).
- `set_similarity` groups only the files that are not written
  (`cluster::group_subset`: the written vectors take no part in the search
  or the linkage); the new groups take ids after every id used so far, and
  the written map stays, so their names stay reserved.
- A written file cannot be moved; the selection of an output counts it in
  `leftOut`.

In the UI, tiles are dragged with pointer events, not HTML5 drag and drop:
Tauri's drag-drop handling swallows HTML5 drag events in the WebView.

## 9. New names and the output plan (`core::plan`)

### 9.1 New names

IPC.md "New names" is the contract. In short:

- Groups of kind "group" are ordered by size (largest first), then cohesion
  (tighter first), then lowest file id, and numbered 1, 2, 3 … in that
  order. With `own` the singles continue the numbering; with `together` the
  loners group takes the next number; with `omit` the loners get no name.
- The order is worked out again after every edit, so a group's number can
  change; its id does not.
- A group the user named keeps its name and takes no number; the numbered
  groups count on without a gap.
- A member's new name is `<group name>_<n><.ext>`, `n` from 1 in the member
  order, the extension the file's own: `1_1.jpg`, `1_2.jpg`, `2_1.png`,
  `Beach_1.jpg`.
- The subfolder name is `group_<n>`, or the user's name.

With written files (section 8.1) the names stay unique across outputs of
one arrangement; every comparison is without case:

- A numbered group that holds written files under a number is pinned to
  it (the lowest, if there are several); it no longer follows the size
  order. If two groups claim one number, the first in view order gets it.
- Every other numbered group, single or loners group takes the next number
  that has no written files under it: numbering skips those numbers.
- Each name counts on after the highest index written under it:
  `1_1`…`1_3` written, the rest become `1_4`, `1_5` …; the same for a
  custom name, also one given by a rename to a name with written files
  under it (`rename_group` compares only with the groups shown).
- When an undo of an output shows a hidden group again whose custom name
  another group has taken since, it returns to the numbering.
- `Group.written` counts the written files under the group's name now.

### 9.2 Output modes

| Mode | What happens to each file | Where it goes |
|---|---|---|
| `copy` | Copied; the source is only read. | `<destination>\<newName>`, or `<destination>\<folderName>\<newName>` with subfolders. |
| `move` | Moved out of its folder. | As for `copy`. |
| `inPlace` | Renamed where it is. | `<its own folder>\<newName>`; with subfolders `<root>\<folderName>\<newName>`, where root is the scanned folder it was found under. |

For `copy` and `move` the destination must not be a source folder, inside
one, or contain one; the plan is then `blocked`. The UI shows a warning
dialog before `move` and `inPlace`, focus on Cancel.

### 9.3 The plan

`preview_output` builds the plan against the disk as it is now and changes
nothing. The plan:

1. Works out each file's target.
2. Resolves collisions. A name taken by a file that the same plan moves
   away is free. Any other existing file makes the new file take
   ` (2)`, ` (3)` … (`<stem> (2)<ext>`); `OutputPlan.renamedForCollision`
   counts them.
3. Orders the steps so that executing them one after the other never finds
   an occupied target: a chain of files that take each other's names runs
   from its free end; a cycle is broken by parking one file under a
   temporary name `.<hex>.igtmp<ext>` in the same folder. A rename that
   changes only the case of a name also goes through a temporary name.
4. Counts `files`, `unchanged` (inPlace: already at their new name and
   place), `foldersToCreate` and `bytes`, and keeps at most 6 samples for
   the confirm dialog.

With `fileIds` the plan holds only the selected files that the view writes
(members of a group, a single or the loners group); the other selected ids
(excluded, omitted, written, unknown; doubles count once) are `leftOut`.
When none is left the plan is blocked ("None of the selected images can be
written."). The collision handling does not change: a name written earlier
is on disk, and with the reserved names it is normally never asked for
again.

The plan is deterministic for the same inputs (the temporary names take a
seed). A test cross-checks it against a naive simulator.

## 10. Execution (`core::exec`, `core::fsops`)

`std::fs::rename` and `std::fs::copy` replace an existing target on
Windows, so the output never uses them for a file. It uses:

- **Move**: `MoveFileExW` **without** `MOVEFILE_REPLACE_EXISTING`, with
  `MOVEFILE_COPY_ALLOWED` for another volume.
- **Copy**: `CopyFileExW` with `COPY_FILE_FAIL_IF_EXISTS`.

Both fail atomically when the target exists, so a file that appears between
the plan and the step is never replaced. Long paths are supported.

- A source whose size or modified time changed since the analysis, or that
  is gone, is skipped ("changed since the analysis", "not found").
- No attribute is changed.
- Each step is journalled before the next one runs (section 11).
- A cancel is honoured only between units: a chain or a cycle runs to its
  end, so a cancel never leaves a temporary name behind. What was done
  stays done and is in the history.
- After `move` and `inPlace` the file table holds the new paths. The files
  the output wrote become written (section 8.1); the report lists them
  (`done_ids`, plus the plan's unchanged files).

The app has no delete path. The only removal is the undo of its own
copies (section 11).

## 11. Journal, history and undo (`core::journal`)

### 11.1 Journal

One JSON-lines file per operation: `<data folder>\history\<opId>.jsonl`.
Line 1 is the header (format version 1, op id, mode, time, destination,
source folders). Then one line per completed step:

```text
{"kind":"mkdir","path":…}
{"kind":"copy","fileId":…,"from":…,"to":…,"size":…,"mtime":…}
{"kind":"move","fileId":…,"from":…,"to":…,"size":…,"mtime":…,"hop":true?}
{"kind":"undone","index":…}        (appended by an undo)
```

- `size` and `mtime` (ns) are those of the file at `to` right after the
  step.
- `hop` marks a move into a temporary name and the move that puts a parked
  file back: such moves are reversed like any other, but they do not count
  as files of the operation.
- A record is appended and flushed after each step, before the next one
  runs (not fsync'd), so a crash or a kill leaves a journal of exactly what
  was done.
- A torn last line is ignored. A file with any other line that does not
  parse is renamed `*.corrupt` and ignored.
- The 50 newest operations are kept (`MAX_ENTRIES`). The history survives a
  restart.

### 11.2 Undo

`undo_output` reverses the newest operation that has files left to undo,
walking its records backwards:

- **Moved or renamed file**: goes back when the file at the new path still
  has the recorded size and modified time **and** the original path is
  free.
- **Copy**: removed when it is unchanged (recorded size and modified time)
  **and** its original still exists with the same size.
- **Created folders**: removed when empty.
- A file that fails a check is left where it is and listed in `refused`
  ("changed since", "the original is gone", "the original path is taken").
  Refused and failed files stay in the entry (`remaining`), so the undo can
  be retried.
- When the undone files belong to the current arrangement, their paths go
  back too, and the files the undo put back are no longer written
  (section 8.1).
- There is no redo: run the output again.

## 12. Cache (`core::cache`)

SQLite (`rusqlite`), WAL mode, `vectors.sqlite3` in the data folder.

- Key: the display path lower-cased. Paths that are not valid Unicode are
  never cached.
- Columns: key, size, mtime_ns, algo_version, width, height, format,
  vector, used_at.
- The vector is stored as 384 f16 (768 bytes). f16 moves a cosine by well
  under 0.001.
- A hit requires equal size, mtime_ns and `algo_version`
  (`igembed::ALGO_VERSION`, section 3.6). Rows of another `algo_version`
  are dropped, and so is a database of another schema version (`PRAGMA
  user_version`, now 1): a vector of another recipe is not merely stale,
  it describes the image in a representation that no longer exists.
- Rows follow a file through a move or a rename by an output, and through
  its undo, so a second analysis of the new place is served from the cache.
- Lookups go in chunks of 500 keys; writes in transactions of 1,000 rows.
- Prune: rows unused for 180 days; cap 1,000,000 rows.
- Every failure degrades to "no cache", never a failed analysis. A file
  that is not a database is renamed `*.corrupt` and recreated.

## 13. Settings and the data folder

### 13.1 Settings (`core::settings`)

`settings.json` in the data folder, parsed field by field: a missing,
wrong-typed or out-of-range field keeps its default; unknown keys are kept
and written back. Written atomically (temp file, then rename). Every
function takes the path, so tests never touch the real data folder. Fields
and defaults are in IPC.md (`Settings`): recursive, similarity (30..95,
default 60), useCache, loners, outputMode, destination, subfolders,
thumbSize (120..360, default 180), theme. Window size and position are
saved by Tauri's window-state plugin; with `--window-pos=X,Y` (a test aid)
the window state is neither restored nor saved.

### 13.2 Data folder (`app/src/paths.rs`)

The app's files live in `%LOCALAPPDATA%\ImageGrouper`: `settings.json`,
`vectors.sqlite3`, `history\` and `crash.log`. The folder holds the marker
file `app-data.json` (`{"app": "ImageGrouper", "format": 1}`). Tauri keeps
two more folders, named by the identifier `local.imagegrouper`: the WebView2
profile in `%LOCALAPPDATA%\local.imagegrouper` and the window state in
`%APPDATA%\local.imagegrouper\.window-state.json`.

The Python app used `%LOCALAPPDATA%\ImageGrouper` itself, with files in
another format, and never wrote the marker. So once at start-up, before
anything opens a file there (`AppPaths::prepare`):

1. A folder `ImageGrouper` without the marker is the Python app's data. It
   is renamed, never deleted, to `ImageGrouper.python-backup` (`-2`, `-3` …
   up to `-999` when taken).
2. The folder is created if needed and the marker is written.

Every step is best effort and never stops the app. When the rename fails (a
file in the folder is held open), this start uses `ImageGrouper.pending`
and the next start tries again. The decision is a pure function, tested
with temporary folders, never with the real `%LOCALAPPDATA%`.

The panic hook (`crash.rs`) appends every panic to `crash.log`, because the
release exe has no console. Decoder panics that are caught per file pass
through it too, so a line there is not always a crash. The log stops
growing at 1 MB.

## 14. Thumbnails and shell

### 14.1 Thumbnails (`igimg::thumbs`, `app/src/thumbproto.rs`)

As in Duplicate Image Finder: `http://thumb.localhost/<scanId>/<fileId>?w=<px>`.

- Same decode and orientation as section 3.2, fitted inside a w×w box,
  JPEG at quality 85, or PNG for an image with transparency.
- `w` snaps up to a bucket: 160, 256, 384, 512, 768, 1024, 1600, 2560.
- The app keeps an LRU of encoded thumbnails, byte-budgeted at 192 MB, and
  renders on its own 3-thread LIFO pool, not the scan pool, so the newest
  request (the tile in view) goes first.
- 404 for an unknown id, 415 for an undecodable file.
- Responses are immutable. A file id keeps its picture when an output
  moves or renames the file, so the URL stays valid. Scan ids are seeded
  from the launch time, so a URL from an earlier launch never hits the
  WebView cache for a new analysis.

### 14.2 Shell (`app/src/shell.rs`)

Ported from Duplicate Image Finder's shell crate, without its delete path.
The COM work runs on one single-threaded-apartment thread that the module
owns, so the calls work from any thread.

- **Reveal**: `SHOpenFolderAndSelectItems` first. The fallback starts
  `explorer.exe` with one raw command-line string
  `explorer.exe /select,"<path>"`, never an argument list: an argument list
  quotes the whole `/select,…` argument for any path with a space, and
  Explorer then opens the Documents folder. Windows forbids `"` in a path,
  so nothing in the path can end the quoted string. A test pins the
  string. Explorer's exit code is ignored (it returns 1 on success).
- **Open**: the default application of a file or a folder.

## 15. Tests and benchmarks

`cargo test --workspace`: 175 tests pass, 4 ignored.

| Crate / target | Tests |
|---|---|
| igcore | 84, plus 2 ignored benchmarks |
| igembed | 8 |
| igimg | 31 |
| app library | 26 |
| app `tests/backend.rs` | 13 |
| app `tests/embed_glue.rs` | 3 |
| app `tests/probe.rs` | 2 ignored (need `IG_PROBE_DIR`) |

The tests that guard a design choice:

- Search against a naive loop, with the guard that the fixture produced
  pairs (section 5).
- Complete linkage against a textbook O(n³) implementation (section 6.3).
- The output plan against a naive simulator (section 9.3).
- One image per run: a batched run must not be used (section 3.3).
- The glue igimg → igembed → igcore (`tests/embed_glue.rs`).
- The similarity scale has no ceiling below 100% (section 4.1).
- The Explorer fallback command line (section 14.2).
- The data-folder start-up with temporary folders (section 13.2).
- `calibration_table` prints the F1 table of section 4.2.

No test opens a window, uses the network or touches files outside
temporary folders. Lint: `cargo clippy --workspace --all-targets -- -D
warnings`; format: `cargo fmt --all`.

The measured numbers in sections 3 to 7 come from the album benchmark
(39 albums × 6 images) and from timing runs on a 16-thread PC. The
benchmark images and the probe scripts are not in the repository.

## 16. Known limits and what is not verified

- **The pair cap.** When the search reaches 6,000,000 pairs the groups are
  incomplete (`capped`), and at the cap the clustering takes about 9 s
  (5,000 very alike images at a low similarity). The remedy is a higher
  similarity.
- **Grouping quality.** The peak pairwise F1 on the benchmark is 0.579
  (precision 0.508, recall 0.672): about half of the pairs the app puts
  together belong to different albums of the benchmark, and about a third
  of the true pairs are missed. The edit commands exist for this.
- **Parity.** This app's vectors are not identical to the Python app's
  (cosine min 0.9855, section 3.5), so a collection can group slightly
  differently than in the Python app.
- **Formats.** HEIC, AVIF, JPEG XL and RAW decode only when the matching
  Windows codec (a Store extension) is installed.
- **Runtime.** The exe needs the WebView2 runtime and the Microsoft Visual
  C++ 2015-2022 x64 runtime (it imports `MSVCP140.dll`). It also imports
  `DirectML.dll`, which ships with Windows 10 1903 and later.
- **Not verified at the time of writing:**
  - the running exe: the UI in WebView2, the dialogs, drag and drop from
    Explorer;
  - the migration of real Python app data (section 13.2 is tested with
    temporary folders only);
  - a PC without the Visual C++ runtime.
