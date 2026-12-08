# UI ↔ backend contract (IPC)

The frontend (`ui/`) talks to the Tauri backend (`app/`) only through what
is listed here. Both sides implement exactly this; a change goes into this
file first. JSON field names are camelCase. Tauri is configured with
`app.withGlobalTauri = true`, so the frontend uses:

```js
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
```

Every command returns a Promise; on failure it rejects with a plain string
message (show it to the user). If `window.__TAURI__` is undefined outside
the app (any origin but `tauri.localhost`), the frontend runs against its
own mock backend (`ui/js/mock.js`), which implements this whole contract
with fake data, so the UI can be developed and reviewed in an ordinary
browser. Inside the app the mock loads only with `?mock` in the URL;
otherwise a missing backend shows an error page, never fake results.

## The model in one paragraph

An **analysis** reads the folders and gives every image a feature vector.
The **arrangement** is how those images are put into groups: first by the
engine at the current similarity, then changed by the user (move files,
merge, split, rename). The **output** writes the arrangement, or a
selected part of it, to disk in one of three modes, and every output
operation is recorded in a **history** so that it can be undone, also after
a restart. Files that an output wrote are **written**: they leave the
window, so the user can go on grouping the rest (see "Writing part of the
arrangement").

## Types

```ts
type Theme = "dark" | "light" | "system";
type LonerRule = "own" | "together" | "omit";
type OutputMode = "copy" | "move" | "inPlace";

type Settings = {
  recursive: boolean;        // default true
  similarity: number;        // integer 30..95, default 60
  useCache: boolean;         // default true
  loners: LonerRule;         // images that match nothing; default "own"
  outputMode: OutputMode;    // default "copy"
  destination: string;       // last destination folder, "" when none
  subfolders: boolean;       // a subfolder per group; default false
  thumbSize: number;         // integer 120..360, default 180 (CSS px, tile width)
  theme: Theme;              // default "dark"
};

type ScanRequest = {
  folders: string[];         // absolute folder paths, 1..n
  recursive: boolean;
  useCache: boolean;
};

type Phase = "discovering" | "embedding" | "grouping";

type ScanProgress = {
  scanId: number;
  phase: Phase;
  done: number;
  total: number | null;      // null while unknown (discovering)
  cached: number;            // vectors reused from the cache so far
  failed: number;            // unreadable files so far
  skipped: number;           // online-only (cloud placeholder) files skipped
  rate: number;              // items per second in this phase (0 if unknown)
  etaSeconds: number | null;
  current: string | null;    // a path being worked on, for display only
};

type ScanFinished = {
  scanId: number;
  status: "completed" | "cancelled" | "failed";
  message: string | null;    // the error text when failed
};

type FileEntry = {
  id: number;                // unique within one analysis
  path: string;              // full path now (it changes after a move or an in-place output), no \\?\ prefix
  name: string;              // file name now
  folder: string;            // containing folder now
  root: string;              // the scanned folder this file was found under
  size: number;              // bytes
  modified: number;          // Unix epoch milliseconds
  width: number;
  height: number;
  format: string;            // "JPEG", "PNG", "HEIC", …
};

type Member = {
  fileId: number;
  exemplar: boolean;         // true for exactly one member, listed first: the most typical image of the group
  match: number;             // 0..100, one decimal: similarity to the exemplar (exemplar: 100)
  newName: string;           // the file name the output gives it, e.g. "3_2.jpg" or "Beach_2.jpg"
};

type GroupKind = "group"     // 2 or more images that belong together
               | "single"    // one image that matches nothing (LonerRule "own": it is written as a group of one)
               | "loners";   // every image that matches nothing, as one last group (LonerRule "together")

type Group = {
  id: number;                // stable for the life of the arrangement: it survives edits and renumbering
  kind: GroupKind;
  name: string;              // the prefix of the new names: the group's number ("3") unless the user named it
  folderName: string;        // the subfolder used when Settings.subfolders is on: "group_3", or the user's name
  custom: boolean;           // true when the user typed the name
  members: Member[];         // exemplar first, then match descending, then path
  cohesion: number;          // 0..100, one decimal: the mean match of the members (a single: 100)
  edited: boolean;           // the user changed its members
  written: number;           // files already written under this group's name in this arrangement (not in `members`); 0 when none
};

type Summary = {
  scanned: number;           // image files with a vector
  cached: number;
  failed: number;
  skipped: number;
  groups: number;            // groups of kind "group"
  grouped: number;           // images inside them
  loners: number;            // images that match nothing
  excluded: number;          // images the user left out
  written: number;           // images already written by an output of this arrangement
  elapsedMs: number;         // of the analysis
};

type ScanError = { path: string; message: string };

type Arrangement = {
  scanId: number;
  folders: string[];
  similarity: number;        // the level the engine grouped at
  loners: LonerRule;
  files: FileEntry[];        // every image with a vector
  groups: Group[];           // kind "group" first (largest first, then the tighter one), then "single" (or the one "loners" group)
  excluded: number[];        // file ids the user left out of the output
  omitted: number[];         // LonerRule "omit": the images that match nothing (shown under "Matches nothing", written nowhere); else []
  written: number[];         // file ids already written by an output of this arrangement: in no group, not shown
  summary: Summary;
  errors: ScanError[];       // at most 2,000 entries
  errorCount: number;
  capped: boolean;           // the engine hit its pair limit: the images are too alike at this similarity and the groups are incomplete. The UI shows a notice: "Raise the similarity."
  edited: boolean;           // the user changed groups by hand since the engine grouped
  editUndoDepth: number;     // edit steps that undo_edit can take back
  editRedoDepth: number;
  historyDepth: number;      // output operations that undo_output can undo now
};

type MoveTarget = { group: number }      // into that group
                | "new"                   // into one new group
                | "loners"                // back to "matches nothing"
                | "excluded";             // left out of the output

type OutputRequest = {
  mode: OutputMode;
  destination: string | null; // required for "copy" and "move"; ignored for "inPlace"
  subfolders: boolean;
  fileIds: number[] | null;   // null: every file the arrangement would write; an array: only these (see "Writing part of the arrangement")
};

type PlanSample = { fileId: number; from: string; to: string };

type OutputPlan = {
  mode: OutputMode;
  files: number;              // files that will be copied, moved or renamed
  unchanged: number;          // inPlace: files that already have their new name and place
  leftOut: number;            // fileIds that cannot be written and are not in the plan: excluded, omitted, already written or unknown; 0 for fileIds null
  foldersToCreate: number;
  renamedForCollision: number;// files that get " (2)", " (3)" … because the name is taken
  samples: PlanSample[];      // at most 6, for the confirm dialog
  bytes: number;              // total size of the files
  blocked: string | null;     // why the output cannot run (e.g. "the destination is inside a source folder"); null when it can
  warnings: string[];         // shown in the confirm dialog
};

type OutputProgress = { opId: number; done: number; total: number; current: string | null };

type OutputReport = {
  opId: number;
  mode: OutputMode;
  destination: string | null;
  done: number;                                     // files copied, moved or renamed
  unchanged: number;
  skipped: { fileId: number; reason: string }[];    // not touched: "changed since the analysis", "not found", …
  failed: { fileId: number; message: string }[];    // not touched: an error
  cancelled: boolean;
  historyDepth: number;
};

type HistoryEntry = {
  opId: number;
  mode: OutputMode;
  when: number;               // Unix epoch milliseconds
  destination: string | null; // copy/move: the destination; inPlace: null
  folders: string[];          // the source folders
  files: number;              // files it copied, moved or renamed
  remaining: number;          // of those, files that an undo has not yet put back (0 = fully undone)
  canUndo: boolean;           // true for the newest entry with remaining > 0 only
};

type UndoReport = {
  opId: number;
  mode: OutputMode;
  restored: number;           // move/inPlace: files back at their original path
  removed: number;            // copy: copies removed
  refused: { path: string; reason: string }[];  // left as they are: "changed since", "the original is gone", "the original path is taken"
  failed: { path: string; message: string }[];
  remaining: number;          // files of this operation still not undone
  historyDepth: number;
};

type CacheInfo = { entries: number; bytes: number; path: string };
type AppInfo = { version: string; cachePath: string; settingsPath: string; historyPath: string };
```

## Commands (`invoke(name, args)`)

Argument objects use the camelCase key names shown.

### Settings, folders, analysis

| Command | Args | Returns | Notes |
|---|---|---|---|
| `get_settings` | – | `Settings` | |
| `set_settings` | `{ settings: Settings }` | `Settings` | Sanitised and saved; returns what was stored. Does not regroup: use `set_similarity` and `set_loners` for that. |
| `set_window_theme` | `{ theme: Theme }` | `null` | Title bar and window theme. |
| `pick_folders` | – | `string[]` | Native multi-select folder dialog; `[]` on cancel. |
| `pick_destination` | – | `string \| null` | Native single folder dialog; `null` on cancel. |
| `resolve_drop` | `{ paths: string[] }` | `string[]` | Dropped items → folders: a folder stays, a file becomes its folder, missing paths are dropped, duplicates (case-insensitive) removed. |
| `start_scan` | `{ request: ScanRequest }` | `{ scanId: number }` | Rejects if an analysis or an output runs, or `folders` is empty. Progress events may arrive before this resolves. |
| `cancel_scan` | – | `null` | No-op when idle. A `scan-finished` with `cancelled` follows. |
| `get_results` | – | `Arrangement \| null` | The arrangement of the last **completed** analysis. A cancelled or failed analysis changes nothing. A completed analysis replaces the arrangement and clears the edit history (not the output history). |

### Grouping and edits

Every command here returns the new `Arrangement` and rejects when there is
no arrangement or while an analysis or an output runs. Each one that
changes groups by hand is one step for `undo_edit`.

| Command | Args | Notes |
|---|---|---|
| `set_similarity` | `{ similarity: number, discardEdits: boolean }` | Groups again from the vectors in memory; reads no file. Only the files that are not written are regrouped. When the arrangement is `edited` and `discardEdits` is false it rejects with the exact message `edited`: the UI then asks, and calls again with `true`. Clears the edit history. Also stored in `Settings`. |
| `set_loners` | `{ rule: LonerRule }` | Changes only how images that match nothing are shown and written. Keeps edits. Also stored in `Settings`. |
| `move_files` | `{ fileIds: number[], target: MoveTarget }` | Moves the files to the target. A group left with one image becomes a loner; a group left empty disappears. Moving a loner or an excluded file into a group is the way to add it. |
| `merge_groups` | `{ groupIds: number[] }` | 2 or more groups become one: the first id keeps its name and identity. |
| `split_group` | `{ groupId: number }` | Splits a group of kind "group" in two at its weakest internal link (the last merge of complete linkage inside the group). Rejects for a group of fewer than 2 images. |
| `attach_loners` | – | Each image that matches nothing joins the group it is nearest to (the mean direction of the group), when that similarity is at least `similarity − 10`. Groups of kind "group" only; excluded files stay out. One edit step. Rejects with a message when no image can be attached. |
| `dissolve_group` | `{ groupId: number }` | Every member goes back to "matches nothing". |
| `rename_group` | `{ groupId: number, name: string }` | Sets the prefix (and subfolder) name. Leading and trailing spaces and dots are trimmed. `""` returns the group to its number. Rejects a name that is not a valid Windows file name part (`\ / : * ? " < > \|`, control characters, a reserved device name) or is longer than 80 characters, and a name that another group already uses (compared without case). A name made only of digits is rejected: numbers belong to the automatic numbering. |
| `undo_edit` | – | Takes back the last edit step. Rejects when there is none. |
| `redo_edit` | – | |

### Output and history

| Command | Args | Returns | Notes |
|---|---|---|---|
| `preview_output` | `{ request: OutputRequest }` | `OutputPlan` | Works out the plan against the disk as it is now and changes nothing. The UI shows it in the confirm dialog. |
| `apply_output` | `{ request: OutputRequest }` | `{ opId: number }` | Starts the output in the background: `output-progress` events, then one `output-finished`. Rejects when the plan is `blocked`, when nothing is to do, or while an analysis or another output runs. The plan is worked out again here; it must match what `preview_output` showed for the same request on an unchanged disk. The UI calls it only after the confirm dialog (for "move" and "inPlace": the warning dialog). |
| `cancel_output` | – | `null` | Stops after the file in hand. What was done stays done and is in the history. |
| `get_history` | – | `HistoryEntry[]` | Newest first, at most 50. Survives a restart. |
| `undo_output` | – | `UndoReport` | Undoes the newest operation that has files left to undo (see "Undo"). Rejects when there is none, or while an analysis or an output runs. Can take seconds for thousands of files: show a busy state. |
| `clear_history` | – | `null` | Forgets every entry (the files on disk are not touched). After it nothing can be undone. |

### Shell and misc

| Command | Args | Returns | Notes |
|---|---|---|---|
| `open_file` | `{ fileId: number }` | `null` | Default app. |
| `reveal_file` | `{ fileId: number }` | `null` | Explorer with the file selected. |
| `open_folder` | `{ path: string }` | `null` | Explorer on that folder (the destination, after an output). |
| `copy_text` | `{ text: string }` | `null` | Clipboard. |
| `cache_info` | – | `CacheInfo` | |
| `clear_cache` | – | `null` | Rejects while an analysis runs. |
| `app_info` | – | `AppInfo` | |

## New names

- Groups of kind "group" are numbered 1, 2, 3 … in the order of
  `Arrangement.groups`; with `LonerRule` "own" the singles continue the
  numbering; with "together" the loners group gets the next number; with
  "omit" the loners are in `omitted` and get no name.
- The order is worked out again after every edit: groups of kind "group"
  by size (largest first), then cohesion (tighter first), then lowest
  file id. So a group can change its number after an edit; its `id` does
  not change.
- A member's new name is `<group name>_<n><.ext>`: `n` counts from 1 in the
  member order, and the extension is the file's own, unchanged.
- A group the user named keeps that name and takes no number: the numbered
  groups count on without a gap (except over numbers that have written
  files; see "Writing part of the arrangement", which also changes `n` for
  a group with written files).
- `Member.newName` is the name the output asks for. When that name is taken
  at the destination, the output writes `<group name>_<n> (2)<.ext>` (then
  `(3)` …) and never overwrites; `OutputPlan.renamedForCollision` counts
  those.

## Output modes

| Mode | What happens to each file | Where it goes |
|---|---|---|
| `copy` | Copied; the source is only read. | `<destination>\<newName>`, or `<destination>\<folderName>\<newName>` with `subfolders`. |
| `move` | Moved out of its folder. | As for `copy`. |
| `inPlace` | Renamed where it is. | `<its own folder>\<newName>`; with `subfolders`: `<root>\<folderName>\<newName>`, where `root` is the scanned folder the file was found under. |

- `copy` and `move`: the destination must not be a source folder, inside
  one, or contain one (`blocked` says so).
- No mode ever overwrites or deletes a file that the plan does not own. A
  name taken by a file that the same plan moves away is free (the engine
  goes through a temporary name); any other existing file makes the new
  file take a ` (2)` name.
- A file whose size or modified time changed since the analysis, or that is
  gone, is skipped ("changed since the analysis", "not found").
- After `move` and `inPlace`, `FileEntry.path`, `name` and `folder` of the
  files that moved are the new ones; call `get_results` again.
- Every file the output copied, moved or renamed, and with `inPlace` every
  file that was `unchanged`, becomes **written** (see below) and leaves
  the groups. Skipped and failed files stay where they were.
- The UI shows a warning dialog before `move` and `inPlace` (the source
  folders change; other programs that point at these files lose them), with
  the plan's numbers and samples, focus on Cancel.

## Writing part of the arrangement

The user can write a selection, take those files out of the way, and go on
grouping the rest; a later output of the rest must fit with what was
written before.

- `OutputRequest.fileIds` names the files to write. The plan holds only
  those of them that the arrangement would write (in a group, a single or
  the loners group, not excluded, not omitted, not written yet); the
  others are counted in `OutputPlan.leftOut`. When none is left, the plan
  is `blocked` ("None of the selected images can be written."). `null`
  writes everything that is not written yet, as before.
- The UI's selection for this: the selected tiles plus every member of the
  groups whose header is ticked.
- A written file is in `Arrangement.written`, in no group and in no other
  list, and the page does not show it. `Summary.written` counts them and
  `Group.written` counts those of each group.
- **Names stay unique across outputs.** Within one arrangement, every
  written file keeps the name prefix and the index `n` it was written with:
  - A group with written files keeps its name: its number is pinned and no
    longer follows the size order, and the remaining members count on
    after the highest index written under that name (`1_1`…`1_3` written,
    the rest become `1_4`, `1_5` …). The same holds for a name the user
    typed.
  - A numbered group never takes a number that has written files under it,
    unless it is the group that holds them: numbering skips those numbers.
    This holds also after `set_similarity`, which regroups the remaining
    files only (the written ones keep their names and stay out).
  - Renaming a group to a name that has written files under it counts on
    after them; `rename_group` does not reject it.
  - `folderName` follows the name, so with `subfolders` the rest of a group
    lands in the same subfolder as its first part.
  - A group with written files stays a group (kind "group") even when one
    image or none is left on the page: one remaining image does not become
    a loner, and a group with none left is kept, hidden (not in
    `Arrangement.groups`), so that an undo can put its files back into it
    and new images can still be moved into it by name. It disappears only
    when its written files are all undone and it is empty, or on
    `set_similarity` (new group ids; its names stay reserved).
  - A new analysis starts a new arrangement with nothing written; files
    already on disk are then handled by the collision rule (` (2)`).
- `undo_edit` and `redo_edit` never bring a written file back, and never
  change the names of written files.
- `undo_output` of an operation of this arrangement makes the files it put
  back (restored or, for copy, whose copy was removed) not written again:
  each one returns to the group it was written from if that group still
  exists, else to "matches nothing". Its index is free again. Files that
  the undo refused stay written.

## Undo

`undo_output` reverses the newest operation in the history, file by file,
in the reverse order of the recorded steps:

- `move` / `inPlace`: a file goes back to its original path when the file
  at the new path still has the size and modified time that were recorded
  after the move, and the original path is free. Otherwise it is left where
  it is and listed in `refused`.
- `copy`: a copy is removed when it still has the recorded size and
  modified time **and** its original still exists; otherwise it is kept and
  listed in `refused`.
- Folders that the operation created are removed when they are empty.
- Files in `refused` or `failed` stay in the entry (`remaining`), so the
  undo can be tried again; an entry with `remaining` 0 can no longer be
  undone.
- When the undone files belong to the current arrangement, their
  `FileEntry` paths go back too, and they are no longer written (see
  "Writing part of the arrangement"); call `get_results` again.
- There is no redo: run the output again.

## Events (`listen(name, e => e.payload)`)

| Event | Payload | When |
|---|---|---|
| `scan-progress` | `ScanProgress` | At most ~10 per second, and at each phase change. |
| `scan-finished` | `ScanFinished` | Once per analysis. On `completed`, call `get_results`. |
| `output-progress` | `OutputProgress` | At most ~10 per second. |
| `output-finished` | `OutputReport` | Once per `apply_output`. Then call `get_results` and `get_history`. |

Folder drag and drop uses Tauri's native drag-drop events (OS file drops
do not reach HTML5 `drop` handlers):
`window.__TAURI__.webview.getCurrentWebview().onDragDropEvent(e => …)`,
where `e.payload.type` is `"enter" | "over" | "drop" | "leave"` and
`e.payload.paths` holds the paths on `drop`. Pass them to `resolve_drop`.
Dragging tiles between groups inside the page uses pointer events (the
native drag-drop handling swallows HTML5 drag events) and ends in
`move_files`.

## Thumbnails

```
http://thumb.localhost/<scanId>/<fileId>?w=<devicePixels>
```

- Returns `image/jpeg`, or `image/png` for images with transparency, fitted
  inside a w×w box with orientation applied. The backend snaps `w` up to a
  bucket (160, 256, 384, 512, 768, 1024, 1600, 2560). Request
  `Math.round(cssBox × devicePixelRatio)`; the large viewer asks for up to
  2560.
- 404 for an unknown id, 415 for an undecodable file: show a placeholder
  tile with the format name.
- Responses are immutable (`Cache-Control: max-age=31536000, immutable`).
  A file id keeps its picture when the file is moved or renamed by an
  output, so the URL stays valid.
- Build every URL through one helper, `thumbUrl(scanId, fileId, w)`.
- Scan ids are seeded from the launch time, so an immutable URL from an
  earlier launch never hits the WebView cache for a new analysis.
